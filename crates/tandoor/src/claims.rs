//! Which page the files in an output folder belong to.
//!
//! Each manifest names its page and its files. A run reads the manifests that
//! name files in its output folders, so it never replaces a file that another
//! page's manifest describes. Permission to overwrite covers a page's own files
//! only.
//!
//! A run holds a lock on every folder it writes to, from this check until its
//! last file is in place, so two runs cannot both find a name free. The lock is
//! the operating system's: it ends with the run, however the run ends. The lock
//! file stays, because it also lists the manifests in other folders that name
//! files in this one.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::BakeError;
use crate::paths::{folder_of, is_stream, relative_name, same_path};

/// The end of every manifest's file name, after the radiance file's stem.
pub(crate) const MANIFEST_SUFFIX: &str = ".manifest.json";

/// The one manifest of a folder that an earlier version wrote.
const FOLDER_MANIFEST: &str = "manifest.json";

/// The file that a run locks in each folder it writes to.
pub(crate) const LOCK_NAME: &str = ".tandoor.lock";

/// The longest wait for another run's lock. A run holds it only while it
/// renames its files.
const LOCK_WAIT: Duration = Duration::from_secs(60);

/// The time between two tries for a lock.
const LOCK_RETRY: Duration = Duration::from_millis(10);

/// The folders of a run's outputs, locked against other runs.
#[derive(Debug)]
pub(crate) struct OutputFolders {
    folders: Vec<OutputFolder>,
}

#[derive(Debug)]
struct OutputFolder {
    path: PathBuf,
    /// The locked file, which lists the manifests elsewhere that name files
    /// here, one JSON string to a line. None when no run has written here.
    lock: Option<File>,
}

impl OutputFolders {
    /// Lock the output folders that exist, without adding a file to them.
    pub(crate) fn existing(outputs: &[&Path]) -> Result<Self, BakeError> {
        Self::lock(outputs, false, LOCK_WAIT)
    }

    /// Lock every output folder. Each must exist.
    pub(crate) fn for_writing(outputs: &[&Path]) -> Result<Self, BakeError> {
        Self::lock(outputs, true, LOCK_WAIT)
    }

    fn lock(outputs: &[&Path], create: bool, wait: Duration) -> Result<Self, BakeError> {
        let mut paths = Vec::new();
        for folder in outputs
            .iter()
            .filter(|output| !is_stream(output))
            .map(|output| folder_of(output))
        {
            match std::fs::canonicalize(folder) {
                Ok(path) => paths.push(path),
                // The run creates its folder later, or its write fails there.
                Err(_) if !create => {}
                Err(source) => return Err(write_error(folder, source)),
            }
        }
        // Every run takes the locks in one order, so no two runs wait for each
        // other.
        paths.sort();
        paths.dedup();
        let folders = paths
            .into_iter()
            .map(|path| {
                let lock = lock_folder(&path, create, wait)?;
                Ok(OutputFolder { path, lock })
            })
            .collect::<Result<_, BakeError>>()?;
        Ok(Self { folders })
    }

    /// Refuse outputs that another page's manifest describes.
    ///
    /// A file that this page's manifest also describes is this page's own: a
    /// manifest of an earlier version gives a file of another folder by its
    /// bare name, so its claim here can be a mistake.
    pub(crate) fn ensure_unclaimed(&self, outputs: &[&Path], page: &str) -> Result<(), BakeError> {
        let mut claims = Vec::new();
        for folder in &self.folders {
            claims.extend(folder.claims()?);
        }
        for output in outputs.iter().filter(|output| output.exists()) {
            let mut other = None;
            let mut own = false;
            for claim in &claims {
                if claim.names(output)? {
                    own |= claim.page == page;
                    other = other.or((claim.page != page).then_some(claim));
                }
            }
            if let Some(claim) = other.filter(|_| !own) {
                return Err(BakeError::OutputOfAnotherPage {
                    path: output.display().to_string(),
                    owner: claim.page.clone(),
                });
            }
        }
        Ok(())
    }

    /// List a manifest in the locked folders other than its own, so that their
    /// next run finds what it names there.
    pub(crate) fn list_manifest(&mut self, manifest: &Path) -> Result<(), BakeError> {
        let home = std::fs::canonicalize(folder_of(manifest))
            .map_err(|source| write_error(manifest, source))?;
        for folder in self.folders.iter_mut().filter(|folder| folder.path != home) {
            folder.list(&relative_name(&folder.path, manifest)?)?;
        }
        Ok(())
    }
}

impl OutputFolder {
    /// What each manifest says about this folder's files, by manifest path.
    fn claims(&self) -> Result<Vec<Claim>, BakeError> {
        let read_error = |source| BakeError::Read {
            path: self.path.display().to_string(),
            source,
        };
        let mut manifests = vec![self.path.join(FOLDER_MANIFEST)];
        for entry in std::fs::read_dir(&self.path).map_err(read_error)? {
            let name = entry.map_err(read_error)?.file_name();
            if name.to_string_lossy().ends_with(MANIFEST_SUFFIX) {
                manifests.push(self.path.join(name));
            }
        }
        for name in self.listed()? {
            manifests.push(self.path.join(name));
        }
        manifests.sort();
        Ok(manifests
            .iter()
            .filter_map(|path| Claim::read(path))
            .collect())
    }

    /// The manifests of other folders that the lock file lists.
    ///
    /// A line that a crash cut short names nothing. Its run had not moved a
    /// file into this folder yet.
    fn listed(&self) -> Result<Vec<String>, BakeError> {
        let Some(mut lock) = self.lock.as_ref() else {
            return Ok(Vec::new());
        };
        let mut bytes = Vec::new();
        lock.seek(SeekFrom::Start(0))
            .and_then(|_| lock.read_to_end(&mut bytes))
            .map_err(|source| BakeError::Read {
                path: self.lock_path().display().to_string(),
                source,
            })?;
        Ok(String::from_utf8_lossy(&bytes)
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect())
    }

    fn list(&mut self, manifest: &str) -> Result<(), BakeError> {
        if self.listed()?.iter().any(|listed| listed == manifest) {
            return Ok(());
        }
        let path = self.lock_path();
        // The new line begins the text, so a line that a crash cut short ends
        // here.
        let line = format!("\n{}\n", Value::from(manifest));
        // The lock may be held through a file opened for reading only.
        OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| {
                file.write_all(line.as_bytes())?;
                file.sync_data()
            })
            .map_err(|source| write_error(&path, source))
    }

    fn lock_path(&self) -> PathBuf {
        self.path.join(LOCK_NAME)
    }
}

fn write_error(path: &Path, source: std::io::Error) -> BakeError {
    BakeError::Write {
        path: path.display().to_string(),
        source,
    }
}

/// Lock one folder, and wait for a run that holds it.
fn lock_folder(folder: &Path, create: bool, wait: Duration) -> Result<Option<File>, BakeError> {
    let path = folder.join(LOCK_NAME);
    let opened = OpenOptions::new()
        .read(true)
        .append(true)
        .create(create)
        .open(&path);
    let file = match opened {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound && !create => return Ok(None),
        // Another user's lock file can be locked without writing to it.
        Err(error) if error.kind() == ErrorKind::PermissionDenied => match File::open(&path) {
            Ok(file) => file,
            Err(_) => return Err(write_error(&path, error)),
        },
        Err(error) => return Err(write_error(&path, error)),
    };
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if started.elapsed() < wait => {
                std::thread::sleep(LOCK_RETRY);
            }
            Err(TryLockError::WouldBlock) => {
                return Err(BakeError::OutputLocked {
                    folder: folder.display().to_string(),
                });
            }
            Err(TryLockError::Error(source)) => return Err(write_error(&path, source)),
        }
    }
}

/// The files that one manifest says are its page's.
#[derive(Debug)]
struct Claim {
    page: String,
    /// The recorded files, then the manifest itself.
    files: Vec<PathBuf>,
}

impl Claim {
    /// Read a manifest. A file that is not a readable tandoor manifest claims
    /// nothing.
    fn read(manifest: &Path) -> Option<Self> {
        let value: Value = serde_json::from_slice(&std::fs::read(manifest).ok()?).ok()?;
        if value["format"] != tandoor_core::manifest::FORMAT {
            return None;
        }
        let page = value["page"]["name"].as_str()?.to_owned();
        let folder = folder_of(manifest);
        let outputs = value["outputs"].as_array().into_iter().flatten();
        let diagnostics = ["mask", "rasterRecord"].map(|kind| &value["diagnostics"][kind]);
        let mut files: Vec<PathBuf> = outputs
            .chain(diagnostics)
            .filter_map(|record| record["file"].as_str())
            .map(|file| folder.join(file))
            .collect();
        files.push(manifest.to_path_buf());
        Some(Self { page, files })
    }

    fn names(&self, output: &Path) -> Result<bool, BakeError> {
        for file in &self.files {
            if file.exists() && same_path(file, output)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The files of a page's earlier bake that its new files do not replace.
///
/// `outputs` are the new files, with the manifest among them. An earlier
/// version wrote one manifest for the folder; it is out of date once it names a
/// file that the new bake replaces.
pub(crate) fn left_behind(manifest: &Path, outputs: &[&Path]) -> Result<Vec<PathBuf>, BakeError> {
    let folder_manifest = manifest.with_file_name(FOLDER_MANIFEST);
    let mut earlier = Vec::new();
    if let Some(claim) = Claim::read(manifest) {
        earlier.extend(claim.files);
    }
    if let Some(claim) = Claim::read(&folder_manifest) {
        let mut replaced = false;
        for output in outputs {
            replaced |= claim.names(output)?;
        }
        if replaced {
            earlier.extend(claim.files);
        }
    }
    let mut left: Vec<PathBuf> = Vec::new();
    for file in earlier.into_iter().filter(|file| file.exists()) {
        let mut known = left.contains(&file);
        for output in outputs {
            known |= same_path(&file, output)?;
        }
        if !known {
            left.push(file);
        }
    }
    Ok(left)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use serde_json::json;

    use super::*;

    /// The early check of a run's outputs.
    fn ensure_unclaimed(outputs: &[&Path], page: &str) -> Result<(), BakeError> {
        OutputFolders::existing(outputs)?.ensure_unclaimed(outputs, page)
    }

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
            "format": "tandoor.manifest",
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

    /// Write a manifest of a page that names files, and those files.
    fn bake_files(folder: &Path, manifest: &str, page: &str, files: &[&str]) {
        let outputs: Vec<Value> = files.iter().map(|file| json!({ "file": file })).collect();
        let text = json!({
            "format": "tandoor.manifest",
            "page": { "name": page },
            "outputs": outputs
        });
        std::fs::write(folder.join(manifest), text.to_string()).expect("the manifest");
        for file in files {
            let path = folder.join(file);
            std::fs::create_dir_all(folder_of(&path)).expect("the folder");
            std::fs::write(path, b"kept").expect("an output");
        }
    }

    #[test]
    fn a_manifest_that_cannot_be_read_claims_nothing() {
        let folder = kitchen("unreadable");
        std::fs::create_dir(folder.join("folder.manifest.json")).expect("a folder");
        #[cfg(unix)]
        std::os::unix::fs::symlink("gone", folder.join("link.manifest.json")).expect("a link");
        ensure_unclaimed(&[&folder.join("hall.exr")], "hall").expect("a free name");
        ensure_unclaimed(&[&folder.join("kitchen.exr")], "hall").expect_err("the good manifest");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_folders_one_manifest_of_an_earlier_version_claims_its_files() {
        let folder = crate::test_folder("claims-legacy");
        bake_files(&folder, "manifest.json", "kitchen", &["shared.exr"]);
        ensure_unclaimed(&[&folder.join("shared.exr")], "hall").expect_err("the kitchen's file");
        ensure_unclaimed(&[&folder.join("shared.exr")], "kitchen").expect("its own file");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_manifest_in_another_folder_claims_the_files_it_names_here() {
        let root = crate::test_folder("claims-elsewhere");
        let (pages, diagnostics) = (root.join("pages"), root.join("diag"));
        std::fs::create_dir_all(&pages).expect("the folder");
        let mask = diagnostics.join("m.bin");
        bake_files(
            &pages,
            "kitchen.manifest.json",
            "kitchen",
            &["../diag/m.bin"],
        );
        let manifest = pages.join("kitchen.manifest.json");
        ensure_unclaimed(&[&mask], "hall").expect("nothing points to the manifest yet");
        for _ in 0..2 {
            OutputFolders::for_writing(&[&manifest, &mask])
                .and_then(|mut folders| folders.list_manifest(&manifest))
                .expect("list the manifest");
        }
        ensure_unclaimed(&[&mask], "hall").expect_err("the kitchen's file");
        ensure_unclaimed(&[&mask], "kitchen").expect("its own file");
        ensure_unclaimed(&[&diagnostics.join("other.bin")], "hall").expect("a free name");
        let lock = std::fs::read_to_string(diagnostics.join(LOCK_NAME)).expect("the lock file");
        assert_eq!(lock.matches("kitchen").count(), 1, "one entry: {lock}");

        // A run that was cut short leaves half a line. The next entry is whole.
        std::fs::write(diagnostics.join(LOCK_NAME), "\n\"../pages/kit").expect("half a line");
        ensure_unclaimed(&[&mask], "hall").expect("half a line names nothing");
        OutputFolders::for_writing(&[&manifest, &mask])
            .and_then(|mut folders| folders.list_manifest(&manifest))
            .expect("list the manifest");
        ensure_unclaimed(&[&mask], "hall").expect_err("the kitchen's file");

        std::fs::remove_file(&manifest).expect("remove the manifest");
        ensure_unclaimed(&[&mask], "hall").expect("the claim went with its manifest");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An earlier version recorded a file in another folder by its bare name.
    #[test]
    fn a_page_keeps_a_file_that_its_own_manifest_names() {
        let folder = crate::test_folder("claims-both");
        bake_files(&folder, "hall.manifest.json", "hall", &["m.bin"]);
        bake_files(&folder, "kitchen.manifest.json", "kitchen", &["m.bin"]);
        ensure_unclaimed(&[&folder.join("m.bin")], "hall").expect("its own file");
        ensure_unclaimed(&[&folder.join("m.bin")], "attic").expect_err("another page's file");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_lock_waits_for_its_holder_and_ends_with_it() {
        let folder = crate::test_folder("claims-lock");
        let output = folder.join("hall.exr");
        let outputs = [output.as_path()];
        let wait = Duration::from_millis(30);
        assert!(
            OutputFolders::existing(&outputs).expect("no lock").folders[0]
                .lock
                .is_none()
        );
        assert!(!folder.join(LOCK_NAME).exists(), "a check adds no file");

        let held = OutputFolders::for_writing(&outputs).expect("the lock");
        let error = OutputFolders::lock(&outputs, true, wait).expect_err("the lock is held");
        assert!(matches!(error, BakeError::OutputLocked { .. }), "{error:?}");
        drop(held);
        // The file stays, as it does after a crash, and holds nobody up.
        assert!(folder.join(LOCK_NAME).exists());
        OutputFolders::lock(&outputs, true, wait).expect("a free lock");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn one_folder_under_two_names_is_locked_once() {
        let folder = crate::test_folder("claims-twice");
        std::fs::create_dir(folder.join("deep")).expect("the folder");
        let (first, second) = (folder.join("a.exr"), folder.join("deep/../b.exr"));
        let folders = OutputFolders::for_writing(&[&first, &second]).expect("the lock");
        assert_eq!(folders.folders.len(), 1);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn the_files_that_a_new_bake_leaves_behind_are_found() {
        let folder = crate::test_folder("claims-left");
        let (radiance, manifest) = (folder.join("hall.exr"), folder.join("hall.manifest.json"));
        let outputs = [radiance.as_path(), manifest.as_path()];
        let left = || {
            left_behind(&manifest, &outputs)
                .expect("the files")
                .iter()
                .map(|path| {
                    path.file_name()
                        .expect("a name")
                        .to_string_lossy()
                        .into_owned()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(left(), [""; 0], "a first bake");
        bake_files(&folder, "manifest.json", "attic", &["attic.exr"]);
        assert_eq!(
            left(),
            [""; 0],
            "a manifest of other files is not out of date"
        );
        bake_files(
            &folder,
            "hall.manifest.json",
            "hall",
            &["hall.exr", "hall-direction.exr"],
        );
        bake_files(
            &folder,
            "manifest.json",
            "hall",
            &["hall.exr", "hall-direction.exr"],
        );
        assert_eq!(left(), ["hall-direction.exr", "manifest.json"]);
        std::fs::remove_file(folder.join("hall-direction.exr")).expect("remove the file");
        assert_eq!(left(), ["manifest.json"]);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
