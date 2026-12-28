//! Which file a path names, and how one file's folder names another file.

use std::path::{Component, Path, PathBuf};

use crate::BakeError;

/// The path with its identity resolved as far as it exists.
///
/// A file that exists is canonicalised in full, so a symlink compares equal to
/// its target. A dangling symlink still names its target, so its link is
/// followed against the link's parent. Otherwise the parent is canonicalised
/// and the file name kept, so a symlinked directory or a `..` component still
/// compares equal. A parent that does not exist stays as written; the write
/// reports it.
fn comparable_path(path: &Path) -> Result<PathBuf, BakeError> {
    comparable_path_within(path, 0)
}

/// Follow at most eight links. A longer or cyclic chain is refused, because its
/// final target cannot be known and the write must not follow it.
fn comparable_path_within(path: &Path, follows: usize) -> Result<PathBuf, BakeError> {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Ok(canonical);
    }
    if let Ok(target) = std::fs::read_link(path) {
        if follows >= 8 {
            return Err(BakeError::OutputSymlinkChain {
                path: path.display().to_string(),
                max: 8,
            });
        }
        let resolved = if target.is_absolute() {
            target
        } else {
            match path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                Some(parent) => parent.join(target),
                None => target,
            }
        };
        return comparable_path_within(&resolved, follows + 1);
    }
    let Some(name) = path.file_name() else {
        return Ok(path.to_path_buf());
    };
    Ok(
        match path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            Some(parent) => match std::fs::canonicalize(parent) {
                Ok(canonical) => canonical.join(name),
                Err(_) => path.to_path_buf(),
            },
            None => std::env::current_dir()
                .map(|current| current.join(name))
                .unwrap_or_else(|_| PathBuf::from(name)),
        },
    )
}

/// True when two paths name the same file, including through a file or parent
/// symlink, a `..` component, or a case difference on a filesystem that
/// ignores case.
pub(crate) fn same_path(first: &Path, second: &Path) -> Result<bool, BakeError> {
    let first = comparable_path(first)?;
    let second = comparable_path(second)?;
    if first == second {
        return Ok(true);
    }
    Ok(cfg!(any(target_os = "macos", target_os = "windows"))
        && first.to_string_lossy().to_lowercase() == second.to_string_lossy().to_lowercase())
}

/// The folder that holds a file.
pub(crate) fn folder_of(file: &Path) -> &Path {
    file.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// True for a path that names a device or a pipe, such as `/dev/stdout`.
///
/// Such a path takes bytes and holds none, so it is written in place.
pub(crate) fn is_stream(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|data| !data.is_file() && !data.is_dir())
}

/// The path of `file` from `folder`, with forward slashes.
///
/// It is the bare name for a file inside the folder. Two paths with no common
/// root, such as two Windows drives, give the file's absolute path. Neither
/// path has to exist.
pub(crate) fn relative_name(folder: &Path, file: &Path) -> Result<String, BakeError> {
    let unusable = || BakeError::OutputName {
        path: file.display().to_string(),
    };
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(unusable)?;
    let holder = resolved(folder_of(file)).ok_or_else(unusable)?;
    let folder = resolved(folder).ok_or_else(unusable)?;
    let (from, to): (Vec<Component<'_>>, Vec<Component<'_>>) =
        (folder.components().collect(), holder.components().collect());
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    if shared == 0 {
        return Ok(holder
            .join(name)
            .to_str()
            .ok_or_else(unusable)?
            .replace('\\', "/"));
    }
    let mut parts = vec![".."; from.len() - shared];
    for component in &to[shared..] {
        parts.push(component.as_os_str().to_str().ok_or_else(unusable)?);
    }
    parts.push(name);
    Ok(parts.join("/"))
}

/// The absolute folder with its links resolved as far as it exists.
fn resolved(folder: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(folder).ok()?;
    absolute.ancestors().find_map(|ancestor| {
        let real = std::fs::canonicalize(ancestor).ok()?;
        Some(real.join(absolute.strip_prefix(ancestor).ok()?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_folder;

    #[test]
    fn a_file_is_named_from_a_folder() {
        let root = test_folder("relative");
        let page = root.join("page");
        std::fs::create_dir_all(&page).expect("the folder");
        let name = |file: PathBuf| relative_name(&page, &file).expect("a name");
        assert_eq!(name(page.join("a.exr")), "a.exr");
        assert_eq!(name(page.join("deep/a.bin")), "deep/a.bin");
        assert_eq!(name(root.join("a.bin")), "../a.bin");
        assert_eq!(name(root.join("diag/a.bin")), "../diag/a.bin");
        assert_eq!(name(page.join("../page/a.bin")), "a.bin");
        relative_name(&page, Path::new("/")).expect_err("no file name");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_folder_is_the_folder_it_links_to() {
        let root = test_folder("linked");
        std::fs::create_dir_all(root.join("real")).expect("the folder");
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).expect("the link");
        let name = relative_name(&root.join("real"), &root.join("link/a.exr")).expect("a name");
        assert_eq!(name, "a.exr");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_device_is_a_stream_and_a_file_is_not() {
        let root = test_folder("stream");
        std::fs::write(root.join("a"), b"").expect("a file");
        assert!(is_stream(Path::new("/dev/null")));
        assert!(!is_stream(&root));
        assert!(!is_stream(&root.join("a")));
        assert!(!is_stream(&root.join("missing")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
