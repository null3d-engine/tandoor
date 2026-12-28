//! Which page the files in an output folder belong to.
//!
//! Each manifest names its page and its files. A bake reads the manifests
//! beside its own outputs, so it never replaces a file that another page's
//! manifest describes. Permission to overwrite covers a page's own files only.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::BakeError;
use crate::diagnostics::same_path;

/// The end of every manifest's file name, after the radiance file's stem.
pub(crate) const MANIFEST_SUFFIX: &str = ".manifest.json";

/// Refuse outputs that another page's manifest describes.
pub(crate) fn ensure_unclaimed(outputs: &[&Path], page: &str) -> Result<(), BakeError> {
    let mut folders: Vec<&Path> = Vec::new();
    for output in outputs {
        let folder = output.parent().unwrap_or_else(|| Path::new(""));
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    for folder in folders {
        for (owner, claimed) in claims(folder)? {
            if owner == page {
                continue;
            }
            for output in outputs {
                for path in &claimed {
                    if path.exists() && same_path(path, output)? {
                        return Err(BakeError::OutputOfAnotherPage {
                            path: output.display().to_string(),
                            owner,
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

/// The page and the files of each manifest in a folder, by manifest name.
///
/// A file that is not a tandoor manifest claims nothing.
fn claims(folder: &Path) -> Result<Vec<(String, Vec<PathBuf>)>, BakeError> {
    let listed = if folder.as_os_str().is_empty() {
        Path::new(".")
    } else {
        folder
    };
    let read_error = |path: &Path, source| BakeError::Read {
        path: path.display().to_string(),
        source,
    };
    let entries = match std::fs::read_dir(listed) {
        Ok(entries) => entries,
        // The bake creates its folder later. A path that is not a folder fails
        // there with the write's own error.
        Err(_) if !listed.is_dir() => return Ok(Vec::new()),
        Err(source) => return Err(read_error(listed, source)),
    };
    let mut manifests = Vec::new();
    for entry in entries {
        let name = entry
            .map_err(|source| read_error(listed, source))?
            .file_name();
        if name.to_string_lossy().ends_with(MANIFEST_SUFFIX) {
            manifests.push(folder.join(name));
        }
    }
    manifests.sort();
    let mut found = Vec::new();
    for manifest in manifests {
        let bytes = std::fs::read(&manifest).map_err(|source| read_error(&manifest, source))?;
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let Some(owner) = value["page"]["name"].as_str() else {
            continue;
        };
        let outputs = value["outputs"].as_array().into_iter().flatten();
        let diagnostics = ["mask", "rasterRecord"].map(|kind| &value["diagnostics"][kind]);
        let mut files: Vec<PathBuf> = outputs
            .chain(diagnostics)
            .filter_map(|record| record["file"].as_str())
            .map(|file| folder.join(file))
            .collect();
        files.push(manifest);
        found.push((owner.to_owned(), files));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use serde_json::json;

    use super::*;

    /// A folder with the files of a baked page `kitchen`.
    fn kitchen(tag: &str) -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let folder = std::env::temp_dir().join(format!(
            "tandoor-claims-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&folder).expect("the folder");
        let manifest = json!({
            "page": { "name": "kitchen" },
            "outputs": [
                { "file": "kitchen.exr" },
                { "file": "kitchen-direction.exr" }
            ],
            "diagnostics": { "mask": { "file": "kitchen-mask.bin" } }
        });
        std::fs::write(folder.join("kitchen.manifest.json"), manifest.to_string())
            .expect("the manifest");
        for file in ["kitchen.exr", "kitchen-direction.exr", "kitchen-mask.bin"] {
            std::fs::write(folder.join(file), b"kept").expect("an output");
        }
        folder
    }

    #[test]
    fn another_page_may_not_take_any_recorded_file() {
        let folder = kitchen("taken");
        for file in [
            "kitchen.manifest.json",
            "kitchen.exr",
            "kitchen-direction.exr",
            "kitchen-mask.bin",
        ] {
            let path = folder.join(file);
            let error = ensure_unclaimed(&[&path], "hall").expect_err("another page's file");
            assert!(
                matches!(&error, BakeError::OutputOfAnotherPage { owner, .. } if owner == "kitchen"),
                "{file}: {error:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_page_may_take_its_own_files_and_free_names() {
        let folder = kitchen("free");
        ensure_unclaimed(&[&folder.join("kitchen.exr")], "kitchen").expect("its own file");
        ensure_unclaimed(&[&folder.join("hall.exr")], "hall").expect("a free name");
        std::fs::remove_file(folder.join("kitchen-mask.bin")).expect("remove the mask");
        ensure_unclaimed(&[&folder.join("kitchen-mask.bin")], "hall")
            .expect("a recorded file that is gone");
        ensure_unclaimed(&[&folder.join("missing/hall.exr")], "hall").expect("a new folder");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_file_that_is_not_a_manifest_claims_nothing() {
        let folder = kitchen("foreign");
        std::fs::write(folder.join("broken.manifest.json"), b"{").expect("a broken file");
        std::fs::write(folder.join("other.manifest.json"), b"{}").expect("another program's file");
        ensure_unclaimed(&[&folder.join("other.manifest.json")], "hall").expect("no claim");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
