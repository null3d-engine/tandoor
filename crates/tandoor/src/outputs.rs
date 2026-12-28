//! The files that a run writes: their names, and how they reach their place.
//!
//! A run writes its files as one set. Each file is complete under a temporary
//! name before any of them takes its final name, and the names change under a
//! lock on every folder involved, after a last check of who owns them. So a set
//! never mixes two runs, and a run never takes another page's file.

use std::path::{Path, PathBuf};

use tandoor_core::bake::Page;
use tandoor_core::hash::{sha256_bytes, sha256_file};

use crate::claims::{LOCK_NAME, Locking, MANIFEST_SUFFIX, OutputFolders};
use crate::paths::{
    folder_of, is_stream, relative_name, temporary_path, write_stream, written_file,
};
use crate::{BakeError, CancellationToken, DirectionOutput, OutputTarget, write_file};

/// The output files the collision guard sees: the planned bake files and the
/// distance histogram the caller writes.
pub(crate) fn planned_output_paths<'a>(
    planned: Option<&'a PlannedOutput>,
    footprint_distance: Option<&'a Path>,
) -> Vec<(&'static str, &'a Path)> {
    let mut paths = Vec::new();
    if let Some(planned) = planned {
        paths.push(("the radiance file", planned.radiance.as_path()));
        paths.push(("the manifest", planned.manifest.as_path()));
        if let Some(direction) = &planned.direction {
            paths.push(("the direction file", direction.as_path()));
        }
    }
    if let Some(path) = footprint_distance {
        paths.push(("the footprint distance file", path));
    }
    paths
}

fn output_stem(page: &str) -> String {
    let stem: String = page
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect();
    if stem.trim_matches('-').is_empty() {
        "radiance".to_owned()
    } else {
        stem
    }
}

/// The output files that a bake will write.
pub(crate) struct PlannedOutput {
    pub(crate) folder: PathBuf,
    pub(crate) radiance: PathBuf,
    pub(crate) manifest: PathBuf,
    pub(crate) radiance_name: String,
    /// The direction EXR, when the bake makes one.
    pub(crate) direction: Option<PathBuf>,
    /// The direction file's name from the manifest's folder.
    pub(crate) direction_name: Option<String>,
}

impl PlannedOutput {
    pub(crate) fn paths(&self) -> Vec<&Path> {
        let mut paths = vec![self.radiance.as_path(), self.manifest.as_path()];
        paths.extend(self.direction.as_deref());
        paths
    }
}

/// Plan the radiance, direction and manifest paths for a target.
pub(crate) fn plan_output(
    target: &OutputTarget,
    page: &Page,
    direction_size: Option<u32>,
    direction_output: &DirectionOutput,
) -> Result<PlannedOutput, BakeError> {
    let (folder, radiance, radiance_name) = match target {
        OutputTarget::Folder(folder) => {
            let radiance_name = format!("{}.exr", output_stem(&page.name));
            let radiance = folder.join(&radiance_name);
            (folder.clone(), radiance, radiance_name)
        }
        OutputTarget::File(file) => {
            let radiance_name = file
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| BakeError::OutputName {
                    path: file.display().to_string(),
                })?
                .to_owned();
            (folder_of(file).to_path_buf(), file.clone(), radiance_name)
        }
    };
    let manifest = folder.join(format!(
        "{}{MANIFEST_SUFFIX}",
        radiance_stem(&radiance_name)
    ));
    let (direction, direction_name) = match (direction_size, direction_output) {
        (Some(_), DirectionOutput::File(file)) => {
            let name = relative_name(&folder, file)?;
            (Some(file.clone()), Some(name))
        }
        (Some(_), _) => {
            let name = format!("{}-direction.exr", radiance_stem(&radiance_name));
            (Some(folder.join(&name)), Some(name))
        }
        (None, _) => (None, None),
    };
    Ok(PlannedOutput {
        folder,
        radiance,
        manifest,
        radiance_name,
        direction,
        direction_name,
    })
}

/// The stem of a radiance file's name, without its extension.
fn radiance_stem(radiance_name: &str) -> String {
    Path::new(radiance_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("radiance")
        .to_owned()
}

/// Refuse outputs that this run may not write.
///
/// A file of another page is refused whatever `force` says, so it is named
/// first. This is the early answer, before the work: [`publish`] asks again
/// when it holds the locks. A stream belongs to its reader, so nothing here
/// concerns it.
///
/// The answer is the folders on a disk without file locks, for a warning.
pub(crate) fn ensure_writable(
    outputs: &[&Path],
    owner: Owner<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<PathBuf>, BakeError> {
    let outputs: Vec<&Path> = outputs
        .iter()
        .copied()
        .filter(|path| !is_stream(path))
        .collect();
    for path in &outputs {
        if written_file(path)?
            .file_name()
            .is_some_and(|name| name == LOCK_NAME)
        {
            return Err(BakeError::ReservedOutputName {
                path: path.display().to_string(),
            });
        }
        if path.is_dir() {
            return Err(BakeError::Write {
                path: path.display().to_string(),
                source: std::io::ErrorKind::IsADirectory.into(),
            });
        }
    }
    let folders = OutputFolders::existing(&outputs, cancel, Locking::SYSTEM)?;
    folders.ensure_unclaimed(&outputs, owner.page)?;
    ensure_free(&outputs, owner.force)?;
    Ok(folders.into_unlocked())
}

/// Refuse to replace existing files unless the caller asked.
pub(crate) fn ensure_free(paths: &[&Path], force: bool) -> Result<(), BakeError> {
    if force {
        return Ok(());
    }
    let existing: Vec<String> = paths
        .iter()
        .filter(|path| path.exists())
        .map(|path| path.display().to_string())
        .collect();
    if existing.is_empty() {
        return Ok(());
    }
    Err(BakeError::OutputExists {
        paths: existing.join(", "),
    })
}

/// The page that a set of files belongs to, and what the set may replace.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Owner<'a> {
    pub(crate) page: &'a str,
    /// Whether the set may replace the page's own files.
    pub(crate) force: bool,
}

/// Write a set of files and move them into place together.
///
/// `fill` writes each file to the stage. The files take their final names in
/// that order, so the manifest goes last. A failure before the first rename
/// leaves the earlier files unchanged. A failure after it reports the files
/// that are in place, so a mixed set is never reported as success. Every
/// failure removes the temporary files, and names one that it cannot remove.
/// The exception is a lock that the run does not get: the files are finished,
/// so they stay under the temporary names that the error gives.
///
/// Unix rename replaces an existing destination atomically. A platform that
/// refuses to rename over an existing file fails here instead of removing the
/// old file first, so the error names the files that survived.
pub(crate) fn publish<T>(
    owner: Owner<'_>,
    cancel: &CancellationToken,
    fill: impl FnOnce(&mut Stage) -> Result<T, BakeError>,
) -> Result<T, BakeError> {
    publish_with(owner, cancel, Locking::SYSTEM, fill)
}

fn publish_with<T>(
    owner: Owner<'_>,
    cancel: &CancellationToken,
    locking: Locking,
    fill: impl FnOnce(&mut Stage) -> Result<T, BakeError>,
) -> Result<T, BakeError> {
    let mut stage = Stage::default();
    let result =
        fill(&mut stage).and_then(|value| stage.commit(owner, cancel, locking).map(|()| value));
    result.map_err(|error| match error {
        BakeError::OutputKept { .. } => error,
        error => with_cleanup(error, stage.remove_temporaries()),
    })
}

/// The files of a set that wait under temporary names.
#[derive(Debug, Default)]
pub(crate) struct Stage {
    files: Vec<StagedFile>,
    manifest: Option<PathBuf>,
}

#[derive(Debug)]
struct StagedFile {
    /// What the file is, for a message.
    role: &'static str,
    /// The path that the caller gave.
    path: PathBuf,
    /// The file that takes the bytes, which is the target when `path` is a
    /// link.
    file: PathBuf,
    /// The bytes' own file until then, beside `file`.
    temporary: PathBuf,
}

impl StagedFile {
    fn label(&self) -> String {
        format!("{} {}", self.role, self.path.display())
    }
}

impl Stage {
    /// Write a file through a function that takes its temporary path, and
    /// return the file's SHA-256.
    ///
    /// A stream takes the finished bytes at once.
    pub(crate) fn image(
        &mut self,
        role: &'static str,
        path: &Path,
        write: impl FnOnce(&Path) -> Result<(), tandoor_core::exr::ExrError>,
    ) -> Result<String, BakeError> {
        let read_error = |path: &Path, source| BakeError::Read {
            path: path.display().to_string(),
            source,
        };
        if is_stream(path) {
            // The writer goes back to its header, which a stream cannot do.
            let scratch = temporary_path(&std::env::temp_dir().join("tandoor.exr"));
            let bytes = write(&scratch)
                .map_err(BakeError::exr)
                .and_then(|()| std::fs::read(&scratch).map_err(|e| read_error(&scratch, e)));
            let _ = std::fs::remove_file(&scratch);
            return self.bytes(role, path, &bytes?);
        }
        let temporary = self.add(role, path)?;
        write(&temporary).map_err(BakeError::exr)?;
        sha256_file(&temporary).map_err(|source| read_error(&temporary, source))
    }

    /// Write a file's bytes and return their SHA-256.
    ///
    /// A stream takes the bytes at once.
    pub(crate) fn bytes(
        &mut self,
        role: &'static str,
        path: &Path,
        bytes: &[u8],
    ) -> Result<String, BakeError> {
        if is_stream(path) {
            write_stream(path, bytes)?;
        } else {
            let temporary = self.add(role, path)?;
            write_file(&temporary, bytes)?;
        }
        Ok(sha256_bytes(bytes))
    }

    /// Write the manifest that names the set's other files.
    pub(crate) fn manifest(&mut self, path: &Path, text: &str) -> Result<(), BakeError> {
        self.bytes("the manifest", path, text.as_bytes())?;
        self.manifest = Some(path.to_path_buf());
        Ok(())
    }

    /// Plan a file's temporary place, in its folder, which this creates.
    fn add(&mut self, role: &'static str, path: &Path) -> Result<PathBuf, BakeError> {
        let file = written_file(path)?;
        let folder = folder_of(&file);
        std::fs::create_dir_all(folder).map_err(|source| BakeError::Write {
            path: folder.display().to_string(),
            source,
        })?;
        let temporary = temporary_path(&file);
        self.files.push(StagedFile {
            role,
            path: path.to_path_buf(),
            file,
            temporary: temporary.clone(),
        });
        Ok(temporary)
    }

    fn commit(
        &self,
        owner: Owner<'_>,
        cancel: &CancellationToken,
        locking: Locking,
    ) -> Result<(), BakeError> {
        let outputs: Vec<&Path> = self.files.iter().map(|file| file.path.as_path()).collect();
        // The locks last until the end of this function.
        let mut folders =
            OutputFolders::for_writing(&outputs, cancel, locking).map_err(|error| match error {
                BakeError::Cancelled => error,
                error => self.kept(error),
            })?;
        folders.ensure_unclaimed(&outputs, owner.page)?;
        ensure_free(&outputs, owner.force)?;
        if let Some(manifest) = &self.manifest {
            folders
                .list_manifest(manifest)
                .map_err(|error| self.kept(error))?;
        }
        for (index, file) in self.files.iter().enumerate() {
            if let Err(source) = std::fs::rename(&file.temporary, &file.file) {
                return Err(partial(&self.files[..index], file, source));
            }
        }
        Ok(())
    }

    /// The error that leaves the finished files under their temporary names.
    fn kept(&self, original: BakeError) -> BakeError {
        let files: Vec<String> = self
            .files
            .iter()
            .map(|file| format!("{} as {}", file.label(), file.temporary.display()))
            .collect();
        BakeError::OutputKept {
            original: Box::new(original),
            files: files.join("; "),
        }
    }

    fn remove_temporaries(&self) -> Vec<String> {
        let mut problems = Vec::new();
        for file in &self.files {
            remove_temporary(&file.temporary, &mut problems);
        }
        problems
    }
}

/// The failure to move a file into place after others took theirs.
fn partial(written: &[StagedFile], failed: &StagedFile, source: std::io::Error) -> BakeError {
    let names: Vec<String> = written.iter().map(StagedFile::label).collect();
    let verb = match names.len() {
        0 => {
            return BakeError::Write {
                path: failed.path.display().to_string(),
                source,
            };
        }
        1 => "was",
        _ => "were",
    };
    BakeError::OutputPartial {
        message: format!(
            "{} {verb} written, but {} was not replaced; the previous manifest, if any, is unchanged: {source}",
            names.join(" and "),
            failed.label()
        ),
    }
}

/// Write one file that belongs to a page but that no manifest names, such as a
/// table of measurements.
///
/// It replaces an earlier file of its name, but never one that another page's
/// manifest describes.
pub fn write_page_file(
    path: &Path,
    page: &str,
    contents: impl AsRef<[u8]>,
    cancel: &CancellationToken,
) -> Result<(), BakeError> {
    let owner = Owner { page, force: true };
    publish(owner, cancel, |stage| {
        stage.bytes("the file", path, contents.as_ref()).map(|_| ())
    })
}

/// Remove a temporary file and record any failure other than its absence.
fn remove_temporary(path: &Path, problems: &mut Vec<String>) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) => {}
        Err(error) => problems.push(format!(
            "could not remove the temporary {}: {error}",
            path.display()
        )),
    }
}

/// Keep the original failure and add the cleanup failures to its message.
fn with_cleanup(error: BakeError, problems: Vec<String>) -> BakeError {
    if problems.is_empty() {
        error
    } else {
        BakeError::OutputCleanup {
            original: Box::new(error),
            cleanup: problems.join("; "),
        }
    }
}

#[cfg(test)]
mod tests {
    use tandoor_core::bake::BakeDescription;
    use tandoor_core::manifest::Manifest;

    use super::*;
    use crate::diagnostics::check_diagnostic_paths;
    use crate::test_folder;

    /// The page `demo`.
    fn page() -> Page {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/analytic/analytic.bake.json");
        let mut page = BakeDescription::load(path).expect("the description").pages[0].clone();
        page.name = "demo".to_owned();
        page
    }

    /// Publish a bake's files for the page `demo`, replacing earlier ones.
    fn write_outputs(
        planned: &PlannedOutput,
        manifest: &Manifest,
        radiance: &[[f32; 4]],
        width: usize,
        height: usize,
        direction: Option<(&[[f32; 4]], usize, usize)>,
    ) -> Result<(), BakeError> {
        let owner = Owner {
            page: "demo",
            force: true,
        };
        publish(owner, &CancellationToken::new(), |stage| {
            stage.image("the radiance file", &planned.radiance, |path| {
                tandoor_core::exr::write_radiance(path, width, height, radiance)
            })?;
            if let (Some(file), Some((data, width, height))) = (&planned.direction, direction) {
                stage.image("the direction file", file, |path| {
                    tandoor_core::exr::write_direction(path, width, height, data)
                })?;
            }
            let text = serde_json::to_string_pretty(manifest).expect("the manifest");
            stage.manifest(&planned.manifest, &text)
        })
    }

    #[test]
    fn the_collision_guard_sees_the_footprint_distance_file() {
        let page = page();
        let folder = test_folder("collision");
        let planned = plan_output(
            &OutputTarget::Folder(folder),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("plan the output");
        let histogram = std::env::temp_dir().join("page-footprint.txt");
        let paths = planned_output_paths(Some(&planned), Some(histogram.as_path()));
        assert!(
            paths
                .iter()
                .any(|(role, path)| *role == "the footprint distance file" && *path == histogram),
            "the histogram path is missing from {paths:?}"
        );
        let diagnostics = crate::DiagnosticOptions {
            mask: Some(histogram.clone()),
            raster_record: None,
        };
        let error = check_diagnostic_paths(Some(&diagnostics), &paths)
            .expect_err("the mask names the histogram");
        assert!(error.to_string().contains("footprint distance"), "{error}");
    }

    #[test]
    fn the_page_name_becomes_a_safe_file_stem() {
        assert_eq!(output_stem("room"), "room");
        assert_eq!(output_stem("wall east/1"), "wall-east-1");
        assert_eq!(output_stem("a_b-c"), "a_b-c");
        assert_eq!(output_stem("  "), "radiance");
        assert_eq!(output_stem("///"), "radiance");
    }

    #[test]
    fn a_folder_target_plans_the_page_file_and_manifest() {
        let page = page();
        let planned = plan_output(
            &OutputTarget::Folder(PathBuf::from("out")),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the folder plan");
        assert_eq!(planned.folder, PathBuf::from("out"));
        assert_eq!(planned.radiance, PathBuf::from("out/demo.exr"));
        assert_eq!(planned.manifest, PathBuf::from("out/demo.manifest.json"));
        assert_eq!(planned.radiance_name, "demo.exr");
    }

    #[test]
    fn a_file_target_keeps_the_requested_name() {
        let page = page();
        let planned = plan_output(
            &OutputTarget::File(PathBuf::from("out/room.exr")),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the file plan");
        assert_eq!(planned.folder, PathBuf::from("out"));
        assert_eq!(planned.radiance, PathBuf::from("out/room.exr"));
        assert_eq!(planned.manifest, PathBuf::from("out/room.manifest.json"));
        assert_eq!(planned.radiance_name, "room.exr");
    }

    #[test]
    fn a_file_without_a_folder_plans_the_working_folder() {
        let page = page();
        let planned = plan_output(
            &OutputTarget::File(PathBuf::from("room.exr")),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the file plan");
        assert_eq!(planned.folder, PathBuf::from("."));
        assert_eq!(planned.manifest, PathBuf::from("./room.manifest.json"));
    }

    #[test]
    fn existing_outputs_are_refused_without_force() {
        let folder = test_folder("output-refusal");
        let page = page();
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let radiance = folder.join("demo.exr");
        let manifest = folder.join("demo.manifest.json");
        std::fs::write(&radiance, b"keep the radiance").expect("write the radiance");
        std::fs::write(&manifest, b"keep the manifest").expect("write the manifest");

        let error = ensure_free(&planned.paths(), false).expect_err("existing outputs");
        assert_eq!(
            error.to_string(),
            format!(
                "refusing to overwrite {}, {}",
                radiance.display(),
                manifest.display()
            )
        );
        ensure_free(&planned.paths(), true).expect("force replaces");
        assert_eq!(
            std::fs::read(&radiance).expect("read the radiance"),
            b"keep the radiance"
        );
        assert_eq!(
            std::fs::read(&manifest).expect("read the manifest"),
            b"keep the manifest"
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn an_existing_file_target_is_refused() {
        let folder = test_folder("file-refusal");
        let file = folder.join("room.exr");
        std::fs::write(&file, b"keep").expect("write the file");
        let page = page();
        let planned = plan_output(
            &OutputTarget::File(file.clone()),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");

        let error = ensure_free(&planned.paths(), false).expect_err("an existing file");
        assert_eq!(
            error.to_string(),
            format!("refusing to overwrite {}", file.display())
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    fn leftovers(folder: &Path) -> Vec<String> {
        std::fs::read_dir(folder)
            .expect("read the folder")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("tandoor-tmp"))
            .collect()
    }

    #[test]
    fn the_output_pair_is_written_without_temporaries() {
        let folder = test_folder("pair");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page(),
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let manifest = Manifest::new(tandoor_core::VERSION);

        write_outputs(&planned, &manifest, &[[0.5, 0.25, 0.0, 1.0]; 4], 2, 2, None)
            .expect("the pair is written");

        assert!(planned.radiance.is_file(), "the radiance is written");
        assert!(planned.manifest.is_file(), "the manifest is written");
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_failed_manifest_rename_reports_the_written_radiance() {
        let folder = test_folder("partial");
        std::fs::create_dir_all(folder.join("demo.manifest.json")).expect("the manifest directory");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page(),
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let manifest = Manifest::new(tandoor_core::VERSION);

        let error = write_outputs(&planned, &manifest, &[[0.0; 4]; 4], 2, 2, None)
            .expect_err("the manifest rename fails");

        assert!(matches!(error, BakeError::OutputPartial { .. }), "{error}");
        assert!(planned.radiance.is_file(), "the radiance survived");
        assert!(
            folder.join("demo.manifest.json").is_dir(),
            "the manifest path was not replaced"
        );
        assert!(
            error.to_string().contains("the radiance file"),
            "the error names what survived: {error}"
        );
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    fn planned_with(folder: &Path, radiance: PathBuf, manifest: PathBuf) -> PlannedOutput {
        PlannedOutput {
            folder: folder.to_path_buf(),
            radiance,
            manifest,
            radiance_name: "demo.exr".to_owned(),
            direction: None,
            direction_name: None,
        }
    }

    fn planned_with_direction(
        folder: &Path,
        radiance: PathBuf,
        manifest: PathBuf,
        direction: PathBuf,
    ) -> PlannedOutput {
        PlannedOutput {
            folder: folder.to_path_buf(),
            radiance,
            manifest,
            radiance_name: "demo.exr".to_owned(),
            direction: Some(direction),
            direction_name: Some("demo-direction.exr".to_owned()),
        }
    }

    #[test]
    fn a_radiance_write_failure_leaves_no_temporaries() {
        let folder = test_folder("radiance-write-fail");
        let blocker = folder.join("blocker");
        std::fs::write(&blocker, b"file").expect("write the blocker");
        let planned = planned_with(
            &folder,
            blocker.join("demo.exr"),
            folder.join("demo.manifest.json"),
        );
        let manifest = Manifest::new(tandoor_core::VERSION);

        let error = write_outputs(&planned, &manifest, &[[0.0; 4]; 4], 2, 2, None)
            .expect_err("the radiance write fails");

        assert!(matches!(error, BakeError::Write { .. }), "{error}");
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_manifest_write_failure_leaves_no_temporaries() {
        let folder = test_folder("manifest-write-fail");
        let blocker = folder.join("blocker");
        std::fs::write(&blocker, b"file").expect("write the blocker");
        let planned = planned_with(
            &folder,
            folder.join("demo.exr"),
            blocker.join("demo.manifest.json"),
        );
        let manifest = Manifest::new(tandoor_core::VERSION);

        let error = write_outputs(&planned, &manifest, &[[0.0; 4]; 4], 2, 2, None)
            .expect_err("the manifest write fails");

        assert!(matches!(error, BakeError::Write { .. }), "{error}");
        assert!(
            !planned.radiance.exists(),
            "no radiance file is left behind"
        );
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_radiance_rename_failure_leaves_no_temporaries() {
        let folder = test_folder("radiance-rename-fail");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page(),
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        std::fs::create_dir_all(&planned.radiance).expect("a directory at the radiance path");
        let manifest = Manifest::new(tandoor_core::VERSION);

        let error = write_outputs(&planned, &manifest, &[[0.0; 4]; 4], 2, 2, None)
            .expect_err("the radiance rename fails");

        assert!(matches!(error, BakeError::Write { .. }), "{error}");
        assert!(planned.radiance.is_dir(), "the blocking directory stays");
        assert!(!planned.manifest.exists(), "no manifest is written");
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_manifest_rename_replaces_an_existing_file() {
        let folder = test_folder("manifest-replace");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page(),
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        std::fs::write(&planned.manifest, b"old").expect("write the old manifest");
        let manifest = Manifest::new(tandoor_core::VERSION);

        write_outputs(&planned, &manifest, &[[0.0; 4]; 4], 2, 2, None)
            .expect("the pair is written over the old manifest");

        let text = std::fs::read_to_string(&planned.manifest).expect("read the manifest");
        assert!(text.contains("\"format\""), "the manifest was replaced");
        assert!(!text.contains("old"), "the old manifest is gone");
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_cleanup_failure_is_named() {
        let folder = test_folder("cleanup-fail");
        let blocked = folder.join("blocked");
        std::fs::create_dir_all(&blocked).expect("a directory at the temporary path");

        let mut problems = Vec::new();
        remove_temporary(&blocked, &mut problems);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("could not remove the temporary"),
            "{problems:?}"
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_cleanup_failure_keeps_the_original_error() {
        let error = with_cleanup(BakeError::ZeroSamples, vec!["cleanup detail".to_owned()]);

        assert!(matches!(error, BakeError::OutputCleanup { .. }), "{error}");
        assert!(
            error
                .to_string()
                .contains("the sample count must be above 0"),
            "{error}"
        );
        assert!(error.to_string().contains("cleanup detail"), "{error}");
    }

    #[test]
    fn a_folder_target_plans_the_direction_name() {
        let page = page();
        let planned = plan_output(
            &OutputTarget::Folder(PathBuf::from("out")),
            &page,
            Some(16),
            &DirectionOutput::Description,
        )
        .expect("the folder plan");
        assert_eq!(
            planned.direction,
            Some(PathBuf::from("out/demo-direction.exr"))
        );
        assert_eq!(
            planned.direction_name.as_deref(),
            Some("demo-direction.exr")
        );
    }

    #[test]
    fn a_file_target_plans_the_direction_beside_it() {
        let page = page();
        let planned = plan_output(
            &OutputTarget::File(PathBuf::from("out/room.exr")),
            &page,
            Some(16),
            &DirectionOutput::Description,
        )
        .expect("the file plan");
        assert_eq!(
            planned.direction,
            Some(PathBuf::from("out/room-direction.exr"))
        );
    }

    #[test]
    fn a_named_direction_path_is_kept() {
        let page = page();
        let planned = plan_output(
            &OutputTarget::Folder(PathBuf::from("out")),
            &page,
            Some(16),
            &DirectionOutput::File(PathBuf::from("out/custom.exr")),
        )
        .expect("the named plan");
        assert_eq!(planned.direction, Some(PathBuf::from("out/custom.exr")));
        assert_eq!(planned.direction_name.as_deref(), Some("custom.exr"));
    }

    #[test]
    fn a_bake_without_a_direction_plans_no_direction_file() {
        let page = page();
        let planned = plan_output(
            &OutputTarget::Folder(PathBuf::from("out")),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        assert!(planned.direction.is_none());
        assert!(planned.direction_name.is_none());
    }

    #[test]
    fn an_existing_direction_file_is_refused() {
        let folder = test_folder("direction-refusal");
        let page = page();
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page,
            Some(16),
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let direction = planned.direction.clone().expect("a direction path");
        std::fs::write(&direction, b"keep").expect("write the direction");

        let error = ensure_free(&planned.paths(), false).expect_err("an existing direction");
        assert!(error.to_string().contains("demo-direction.exr"), "{error}");
        assert_eq!(
            std::fs::read(&direction).expect("read the direction"),
            b"keep"
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_direction_file_is_written_with_the_pair() {
        let folder = test_folder("direction-pair");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page(),
            Some(2),
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let direction_path = planned.direction.clone().expect("a direction path");
        let manifest = Manifest::new(tandoor_core::VERSION);
        let direction = [[0.0_f32, 1.0, 0.0, 0.0]; 4];

        write_outputs(
            &planned,
            &manifest,
            &[[0.5, 0.25, 0.0, 1.0]; 4],
            2,
            2,
            Some((&direction, 2, 2)),
        )
        .expect("the set is written");

        assert!(planned.radiance.is_file());
        assert!(direction_path.is_file());
        assert!(planned.manifest.is_file());
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_direction_write_failure_leaves_no_temporaries() {
        let folder = test_folder("direction-write-fail");
        let blocker = folder.join("blocker");
        std::fs::write(&blocker, b"file").expect("write the blocker");
        let planned = planned_with_direction(
            &folder,
            folder.join("demo.exr"),
            folder.join("demo.manifest.json"),
            blocker.join("demo-direction.exr"),
        );
        let manifest = Manifest::new(tandoor_core::VERSION);
        let direction = [[0.0_f32, 1.0, 0.0, 0.0]; 4];

        let error = write_outputs(
            &planned,
            &manifest,
            &[[0.0; 4]; 4],
            2,
            2,
            Some((&direction, 2, 2)),
        )
        .expect_err("the direction write fails");

        assert!(matches!(error, BakeError::Write { .. }), "{error}");
        assert!(!planned.radiance.exists(), "no radiance is left behind");
        assert!(!planned.manifest.exists());
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_direction_rename_failure_reports_the_radiance() {
        let folder = test_folder("direction-rename-fail");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page(),
            Some(2),
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let direction_path = planned.direction.clone().expect("a direction path");
        std::fs::create_dir_all(&direction_path).expect("a directory at the direction path");
        let manifest = Manifest::new(tandoor_core::VERSION);
        let direction = [[0.0_f32, 1.0, 0.0, 0.0]; 4];

        let error = write_outputs(
            &planned,
            &manifest,
            &[[0.0; 4]; 4],
            2,
            2,
            Some((&direction, 2, 2)),
        )
        .expect_err("the direction rename fails");

        assert!(matches!(error, BakeError::OutputPartial { .. }), "{error}");
        assert!(planned.radiance.is_file(), "the radiance survived");
        assert!(!planned.manifest.exists(), "no manifest is written");
        assert!(
            error.to_string().contains("the direction file"),
            "the error names the direction: {error}"
        );
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_manifest_rename_failure_reports_the_radiance_and_direction() {
        let folder = test_folder("direction-manifest-fail");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page(),
            Some(2),
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let direction_path = planned.direction.clone().expect("a direction path");
        std::fs::create_dir_all(&planned.manifest).expect("a directory at the manifest path");
        let manifest = Manifest::new(tandoor_core::VERSION);
        let direction = [[0.0_f32, 1.0, 0.0, 0.0]; 4];

        let error = write_outputs(
            &planned,
            &manifest,
            &[[0.0; 4]; 4],
            2,
            2,
            Some((&direction, 2, 2)),
        )
        .expect_err("the manifest rename fails");

        assert!(matches!(error, BakeError::OutputPartial { .. }), "{error}");
        assert!(planned.radiance.is_file(), "the radiance survived");
        assert!(direction_path.is_file(), "the direction survived");
        let message = error.to_string();
        assert!(message.contains("the radiance file"), "{message}");
        assert!(message.contains("the direction file"), "{message}");
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The plan of a page's files in a folder.
    fn plan(folder: &Path, name: &str) -> (Page, PlannedOutput) {
        let page = Page {
            name: name.to_owned(),
            ..page()
        };
        let target = OutputTarget::Folder(folder.to_path_buf());
        let planned =
            plan_output(&target, &page, None, &DirectionOutput::Description).expect("the plan");
        (page, planned)
    }

    /// Publish a page's files with the page's name as every file's text.
    fn publish_named(folder: &Path, name: &str, force: bool) -> Result<(), BakeError> {
        let (page, planned) = plan(folder, name);
        let mut manifest = Manifest::new(tandoor_core::VERSION);
        manifest.page = Some(
            serde_json::from_value(serde_json::json!({
                "name": page.name, "width": 2, "height": 2, "uvSet": 1
            }))
            .expect("the page record"),
        );
        manifest.outputs = serde_json::from_value(serde_json::json!([
            { "file": planned.radiance_name, "kind": "radiance" }
        ]))
        .expect("the outputs");
        let owner = Owner {
            page: &page.name,
            force,
        };
        publish(owner, &CancellationToken::new(), |stage| {
            stage.bytes("the radiance file", &planned.radiance, name.as_bytes())?;
            let text = serde_json::to_string(&manifest).expect("the manifest");
            stage.manifest(&planned.manifest, &text)
        })
    }

    /// Two runs pass the early check together. The one that finishes last finds
    /// the other's files under the lock.
    #[test]
    fn a_run_that_finishes_second_does_not_replace_the_first() {
        let folder = test_folder("second");
        for name in ["a/b", "a-b"] {
            let (page, planned) = plan(&folder, name);
            let owner = Owner {
                page: &page.name,
                force: false,
            };
            ensure_writable(&planned.paths(), owner, &CancellationToken::new())
                .expect("both find a free name");
        }
        publish_named(&folder, "a/b", false).expect("the first run");
        for force in [false, true] {
            let error = publish_named(&folder, "a-b", force).expect_err("the second run");
            assert!(
                matches!(&error, BakeError::OutputOfAnotherPage { owner, .. } if owner == "a/b"),
                "{error}"
            );
        }
        let error = publish_named(&folder, "a/b", false).expect_err("the same page again");
        assert!(matches!(error, BakeError::OutputExists { .. }), "{error}");
        assert_eq!(
            std::fs::read(folder.join("a-b.exr")).expect("the file"),
            b"a/b"
        );
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn one_of_many_runs_wins_and_its_files_match() {
        const NAMES: [&str; 6] = ["a b", "a/b", "a-b", "a.b", "a:b", "a+b"];
        for _ in 0..8 {
            let folder = test_folder("race");
            let start = std::sync::Barrier::new(NAMES.len());
            let results: Vec<bool> = std::thread::scope(|scope| {
                let runs = NAMES.map(|name| {
                    let (folder, start) = (&folder, &start);
                    scope.spawn(move || {
                        start.wait();
                        publish_named(folder, name, true).is_ok()
                    })
                });
                runs.map(|run| run.join().expect("a run")).into()
            });
            let winners: Vec<&str> = NAMES
                .into_iter()
                .zip(results)
                .filter_map(|(name, won)| won.then_some(name))
                .collect();
            assert_eq!(winners.len(), 1, "{winners:?}");
            let radiance = std::fs::read_to_string(folder.join("a-b.exr")).expect("the file");
            assert_eq!(radiance, winners[0]);
            let text =
                std::fs::read_to_string(folder.join("a-b.manifest.json")).expect("the manifest");
            assert!(text.contains(&format!("\"name\":\"{radiance}\"")), "{text}");
            let _ = std::fs::remove_dir_all(&folder);
        }
    }

    #[test]
    fn a_staged_file_has_the_hash_of_its_final_bytes() {
        let folder = test_folder("hash");
        let owner = Owner {
            page: "demo",
            force: false,
        };
        let (image, bytes) = (folder.join("a.exr"), folder.join("a.bin"));
        let hashes = publish(owner, &CancellationToken::new(), |stage| {
            let first = stage.image("the radiance file", &image, |path| {
                tandoor_core::exr::write_radiance(path, 1, 1, &[[1.0; 4]])
            })?;
            Ok([first, stage.bytes("the chart mask", &bytes, b"mask")?])
        })
        .expect("the set");
        assert_eq!(hashes[0], sha256_file(&image).expect("the image"));
        assert_eq!(hashes[1], sha256_file(&bytes).expect("the bytes"));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_page_file_replaces_its_own_name_and_not_another_pages_file() {
        let folder = test_folder("page-file");
        publish_named(&folder, "kitchen", false).expect("the kitchen");
        let error = write_page_file(
            &folder.join("kitchen.exr"),
            "hall",
            "table",
            &CancellationToken::new(),
        )
        .expect_err("the kitchen's file");
        assert!(
            matches!(error, BakeError::OutputOfAnotherPage { .. }),
            "{error}"
        );
        let table = folder.join("table.txt");
        for text in ["one", "two"] {
            write_page_file(&table, "hall", text, &CancellationToken::new()).expect("a free name");
            assert_eq!(std::fs::read_to_string(&table).expect("the table"), text);
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn a_device_takes_the_bytes_and_stays_a_device() {
        write_page_file(
            Path::new("/dev/null"),
            "hall",
            "table",
            &CancellationToken::new(),
        )
        .expect("the null device");
        assert!(is_stream(Path::new("/dev/null")));
        assert!(!Path::new("/dev").join(LOCK_NAME).exists());
    }

    /// The files are finished, so a folder without a lock does not lose them.
    #[test]
    fn a_set_that_cannot_be_locked_keeps_its_finished_files() {
        let folder = test_folder("kept");
        std::fs::create_dir(folder.join(LOCK_NAME)).expect("a folder in the lock's place");
        let error = publish_named(&folder, "hall", false).expect_err("no lock");
        assert!(matches!(error, BakeError::OutputKept { .. }), "{error}");
        let kept = leftovers(&folder);
        assert_eq!(kept.len(), 2, "{kept:?}");
        for name in &kept {
            assert!(error.to_string().contains(name.as_str()), "{name}: {error}");
        }
        let radiance = kept.iter().find(|name| name.contains("hall.exr"));
        assert_eq!(
            std::fs::read(folder.join(radiance.expect("the radiance"))).expect("the file"),
            b"hall"
        );
        assert!(!folder.join("hall.exr").exists());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_set_is_published_on_a_disk_without_locks() {
        let folder = test_folder("no-locks");
        let write = |page: &str, force: bool| {
            let owner = Owner { page, force };
            let cancel = CancellationToken::new();
            publish_with(owner, &cancel, crate::NO_LOCKS, |stage| {
                stage.bytes("the radiance file", &folder.join("a.exr"), page.as_bytes())?;
                let text = serde_json::json!({
                    "format": tandoor_core::manifest::FORMAT,
                    "page": { "name": page },
                    "outputs": [{ "file": "a.exr" }]
                });
                stage.manifest(&folder.join("a.manifest.json"), &text.to_string())
            })
        };
        write("hall", false).expect("the files");
        write("hall", true).expect("the page's own files again");
        let error = write("attic", true).expect_err("the hall's files");
        assert!(
            matches!(error, BakeError::OutputOfAnotherPage { .. }),
            "{error}"
        );
        assert_eq!(
            std::fs::read(folder.join("a.exr")).expect("the file"),
            b"hall"
        );
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Another run holds the lock for longer than the wait.
    #[test]
    fn a_set_keeps_its_finished_files_when_another_run_holds_the_lock() {
        let folder = test_folder("held");
        let held = Locking {
            try_lock: |_| Err(std::fs::TryLockError::WouldBlock),
            wait: std::time::Duration::from_millis(20),
        };
        let owner = Owner {
            page: "hall",
            force: false,
        };
        let error = publish_with(owner, &CancellationToken::new(), held, |stage| {
            stage.bytes("the chart mask", &folder.join("m.bin"), b"mask")
        })
        .expect_err("the lock is held");
        assert!(
            matches!(&error, BakeError::OutputKept { original, .. }
                if matches!(**original, BakeError::OutputLocked { .. })),
            "{error}"
        );
        assert_eq!(leftovers(&folder).len(), 1);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The lock file of the mask's folder stops taking lines after its lock.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_set_keeps_its_finished_files_when_its_manifest_cannot_be_listed() {
        use std::os::fd::AsRawFd;

        let (folder, masks) = (test_folder("unlisted"), test_folder("unlisted-masks"));
        let replaced = Locking {
            try_lock: |file| {
                let opened = format!("/proc/self/fd/{}", file.as_raw_fd());
                let path = std::fs::read_link(opened).expect("the lock's path");
                std::fs::remove_file(&path).expect("remove the lock file");
                std::fs::create_dir(&path).expect("a folder in its place");
                Ok(())
            },
            ..Locking::SYSTEM
        };
        let owner = Owner {
            page: "hall",
            force: false,
        };
        let error = publish_with(owner, &CancellationToken::new(), replaced, |stage| {
            stage.bytes("the chart mask", &masks.join("m.bin"), b"mask")?;
            stage.manifest(&folder.join("hall.manifest.json"), "{}")
        })
        .expect_err("the lock file is a folder");
        assert!(matches!(error, BakeError::OutputKept { .. }), "{error}");
        assert_eq!((leftovers(&folder).len(), leftovers(&masks).len()), (1, 1));
        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&masks);
    }

    /// A folder in a file's place would stop the set halfway through its
    /// renames, so it is refused before the work.
    #[test]
    fn a_folder_is_not_an_output_file() {
        let folder = test_folder("folder-as-file");
        let mask = folder.join("masks");
        std::fs::create_dir(&mask).expect("the folder");
        let owner = Owner {
            page: "hall",
            force: true,
        };
        let error = ensure_writable(&[&mask], owner, &CancellationToken::new())
            .expect_err("a folder in the file's place");
        assert!(
            matches!(&error, BakeError::Write { source, .. }
                if source.kind() == std::io::ErrorKind::IsADirectory),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// No folder can be made in the place of a link, even a dangling one.
    #[cfg(unix)]
    #[test]
    fn a_dangling_folder_link_is_refused_before_the_work() {
        let folder = test_folder("dangling-folder");
        std::os::unix::fs::symlink("gone", folder.join("out")).expect("the link");
        let owner = Owner {
            page: "hall",
            force: false,
        };
        for output in ["out/x.exr", "out/deep/x.exr"] {
            let error = ensure_writable(&[&folder.join(output)], owner, &CancellationToken::new())
                .expect_err("the folder cannot be made");
            assert!(matches!(error, BakeError::Write { .. }), "{error}");
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn a_write_through_a_link_keeps_the_link() {
        let folder = test_folder("through");
        let store = test_folder("through-store");
        for (link, target) in [("hall.exr", "h.exr"), ("hall.manifest.json", "h.json")] {
            std::os::unix::fs::symlink(store.join(target), folder.join(link)).expect("a link");
        }
        for force in [false, true] {
            publish_named(&folder, "hall", force).expect("through the links");
            assert_eq!(
                std::fs::read(store.join("h.exr")).expect("the target"),
                b"hall"
            );
            for link in ["hall.exr", "hall.manifest.json"] {
                assert!(folder.join(link).is_symlink(), "{link}");
            }
        }
        // The target belongs to the page as well.
        let error = write_page_file(
            &store.join("h.exr"),
            "attic",
            "table",
            &CancellationToken::new(),
        )
        .expect_err("the hall's file");
        assert!(
            matches!(error, BakeError::OutputOfAnotherPage { .. }),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&store);
    }

    /// An open file that a shell pointed at a regular file.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_image_and_bytes_go_through_an_open_file() {
        use std::os::fd::AsRawFd;

        let folder = test_folder("open-file");
        let log = folder.join("log");
        let file = std::fs::File::create(&log).expect("the file");
        let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        let owner = Owner {
            page: "hall",
            force: false,
        };
        let cancel = CancellationToken::new();
        ensure_writable(&[&path], owner, &cancel).expect("a stream needs no permission");
        let hash = publish(owner, &cancel, |stage| {
            let hash = stage.image("the direction file", &path, |path| {
                tandoor_core::exr::write_direction(path, 1, 1, &[[1.0; 4]])
            })?;
            assert_eq!(hash, sha256_file(&log).expect("the file"));
            stage.bytes("the chart mask", &path, b"mask")
        })
        .expect("the stream");
        assert_eq!(hash, sha256_bytes(b"mask"));
        assert!(std::fs::read(&log).expect("the file").ends_with(b"mask"));
        let files = std::fs::read_dir(&folder).expect("the folder").count();
        assert_eq!(files, 1, "nothing appears beside the file");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn the_lock_file_is_not_an_output() {
        let folder = test_folder("reserved");
        let owner = Owner {
            page: "hall",
            force: true,
        };
        let error = ensure_writable(&[&folder.join(LOCK_NAME)], owner, &CancellationToken::new())
            .expect_err("the lock's own file");
        assert!(
            matches!(error, BakeError::ReservedOutputName { .. }),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }
}
