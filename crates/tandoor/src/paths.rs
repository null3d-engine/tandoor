//! Which file a path names, and how one file's folder names another file.

use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::BakeError;

/// The most links that a path may go through.
const MAX_LINKS: usize = 8;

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

/// Follow at most [`MAX_LINKS`] links. A longer or cyclic chain is refused, because its
/// final target cannot be known and the write must not follow it.
fn comparable_path_within(path: &Path, follows: usize) -> Result<PathBuf, BakeError> {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Ok(canonical);
    }
    if let Ok(target) = std::fs::read_link(path) {
        if follows >= MAX_LINKS {
            return Err(BakeError::OutputSymlinkChain {
                path: path.display().to_string(),
                max: MAX_LINKS,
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

/// The file that a write to `path` changes: the target of a link, or the path
/// itself.
pub(crate) fn written_file(path: &Path) -> Result<PathBuf, BakeError> {
    if path.is_symlink() {
        comparable_path(path)
    } else {
        Ok(path.to_path_buf())
    }
}

/// True for a path that takes bytes in order and is no file of its own: a
/// device, a pipe, or an open file of this program such as `/dev/stdout`.
///
/// A shell can point an open file at a regular file. The path is a stream all
/// the same: the program that opened the file owns it.
pub(crate) fn is_stream(path: &Path) -> bool {
    open_file(path).is_some()
        || std::fs::metadata(path).is_ok_and(|data| !data.is_file() && !data.is_dir())
}

/// Send bytes to a stream, after the bytes that it already holds.
pub(crate) fn write_stream(path: &Path, bytes: &[u8]) -> Result<(), BakeError> {
    fn send(mut stream: impl Write, bytes: &[u8]) -> std::io::Result<()> {
        stream.write_all(bytes)?;
        stream.flush()
    }
    // The standard streams keep their own place in a file. A second handle
    // would write over what the program prints later.
    match open_file(path) {
        Some(1) => send(std::io::stdout(), bytes),
        Some(2) => send(std::io::stderr(), bytes),
        _ => std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .and_then(|file| send(file, bytes)),
    }
    .map_err(|source| BakeError::Write {
        path: path.display().to_string(),
        source,
    })
}

/// The number of this program's open file that a path names, through any
/// links, as `/dev/stdout` and `/dev/fd/3` do.
fn open_file(path: &Path) -> Option<u32> {
    let own = ["/proc/self/fd", "/proc/thread-self/fd", "/dev/fd"]
        .map(|folder| std::fs::canonicalize(folder).ok());
    let mut path = path.to_path_buf();
    for _ in 0..=MAX_LINKS {
        let folder = std::fs::canonicalize(folder_of(&path)).ok()?;
        let number = path
            .file_name()?
            .to_str()
            .and_then(|name| name.parse().ok());
        if number.is_some() && own.iter().flatten().any(|own| *own == folder) {
            return number;
        }
        path = folder.join(std::fs::read_link(&path).ok()?);
    }
    None
}

/// A unique temporary path in the final file's folder.
///
/// A file can stay under this name after its run, and a container gives the
/// same process number to each run. So the name holds the time as well.
pub(crate) fn temporary_path(final_path: &Path) -> PathBuf {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let name = final_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    final_path.with_file_name(format!(
        ".{name}.{}.{time}.{sequence}.tandoor-tmp",
        std::process::id()
    ))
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

    /// Only the time tells apart two runs with one process number.
    #[test]
    fn a_temporary_name_holds_the_time() {
        let field = |path: PathBuf| -> u128 {
            let name = path.file_name().expect("a name").to_string_lossy();
            let fields: Vec<&str> = name.rsplit('.').collect();
            fields[2].parse().expect("the time")
        };
        let first = field(temporary_path(Path::new("a.exr")));
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(field(temporary_path(Path::new("a.exr"))) > first);
    }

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

    /// An open file is a stream although its path leads to a regular file.
    #[cfg(unix)]
    #[test]
    fn an_open_file_is_a_stream_through_any_link() {
        use std::os::fd::AsRawFd;

        let root = test_folder("open");
        let regular = root.join("log");
        std::fs::write(&regular, b"before ").expect("the file");
        // As a shell's `>>` opens it. macOS gives the path the access of the
        // open file, so one opened for reading takes no bytes.
        let file = std::fs::OpenOptions::new()
            .append(true)
            .open(&regular)
            .expect("open the file");
        let opened = PathBuf::from(format!("/dev/fd/{}", file.as_raw_fd()));
        let link = root.join("link");
        std::os::unix::fs::symlink(&opened, &link).expect("the link");
        for path in [&opened, &link] {
            assert_eq!(open_file(path), u32::try_from(file.as_raw_fd()).ok());
            assert!(is_stream(path));
        }
        for (name, number) in [("/dev/stdout", 1), ("/dev/stderr", 2)] {
            assert_eq!(open_file(Path::new(name)), Some(number));
        }
        write_stream(&link, b"after").expect("write to the stream");
        assert_eq!(std::fs::read(&regular).expect("the file"), b"before after");

        std::fs::write(root.join("1"), b"").expect("a file with a number for a name");
        assert!(!is_stream(&root.join("1")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_write_to_a_link_changes_its_target() {
        use std::os::unix::fs::symlink;

        let root = std::fs::canonicalize(test_folder("target")).expect("the folder");
        std::fs::write(root.join("real"), b"").expect("a file");
        symlink("real", root.join("link")).expect("a link");
        symlink("gone", root.join("dangling")).expect("a link");
        symlink("loop", root.join("loop")).expect("a link");
        let target = |name: &str| written_file(&root.join(name));
        for (name, file) in [("link", "real"), ("dangling", "gone"), ("real", "real")] {
            assert_eq!(target(name).expect("the target"), root.join(file));
        }
        assert!(matches!(
            target("loop"),
            Err(BakeError::OutputSymlinkChain { .. })
        ));
        let _ = std::fs::remove_dir_all(&root);
    }
}
