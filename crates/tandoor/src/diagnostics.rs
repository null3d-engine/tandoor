//! The opt-in chart mask and per-texel raster record.
//!
//! A parity run can prove the candidate's own chart set and owners when the
//! bake writes them. Both files are diagnostics: a bake writes neither unless
//! the caller asks, so the default output and timing are unchanged.

use std::path::{Path, PathBuf};

use tandoor_core::bake::BakeDescription;
use tandoor_core::hash::{sha256_bytes, sha256_chunks};
use tandoor_core::manifest::{DiagnosticFileRecord, DiagnosticsRecord};
use tandoor_core::raster::{Rasterised, Texel};
use tandoor_core::scene::Scene;

use crate::bake::{check_sizes, direction_size, rasterise_page, resolve_scene, select_page};
use crate::{
    BakeError, DiagnosticOptions, DirectionOutput, PageSelection, PageSummary, TexelCounts,
    write_file,
};

/// One diagnostic file that a run wrote.
#[derive(Debug, Clone)]
pub struct DiagnosticSummary {
    /// The path the caller asked for.
    pub path: PathBuf,
    /// The file's name, as the manifest records it.
    pub name: String,
    /// The file's length in bytes.
    pub bytes: u64,
    /// The file's SHA-256, as lowercase hexadecimal.
    pub sha256: String,
}

/// The chart mask, the raster record and the record's digest.
#[derive(Debug, Clone)]
pub struct DiagnosticsSummary {
    /// The chart-mask file, when the caller asked for one.
    pub mask: Option<DiagnosticSummary>,
    /// The raster-record file, when the caller asked for one.
    pub raster_record: Option<DiagnosticSummary>,
    /// The SHA-256 of the raster record's bytes, whether or not the file was
    /// written.
    pub raster_record_digest: String,
}

/// The chart mask's bytes: one byte for each page texel, 0 or 1, with row 0 at
/// v = 0 and the texels in row order.
pub fn chart_mask_bytes(raster: &Rasterised) -> Vec<u8> {
    let texels = raster.width as usize * raster.height as usize;
    let mut bytes = Vec::with_capacity(texels);
    for index in 0..texels {
        let covered = raster.covered[index / 8] & (1 << (index % 8)) != 0;
        bytes.push(u8::from(covered));
    }
    bytes
}

/// The raster record's bytes: one entry for each shading texel, in page order,
/// holding the page texel, its owner triangle and its stored barycentrics as
/// little-endian `u32` values.
pub fn raster_record_bytes(raster: &Rasterised) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(raster.texels.len() * 12);
    for texel in &raster.texels {
        bytes.extend_from_slice(&record_entry(texel));
    }
    bytes
}

/// One record entry: the page texel, the owner triangle and the packed
/// barycentrics, each a little-endian `u32`.
fn record_entry(texel: &Texel) -> [u8; 12] {
    let mut entry = [0_u8; 12];
    entry[0..4].copy_from_slice(&texel.page.to_le_bytes());
    entry[4..8].copy_from_slice(&texel.triangle.to_le_bytes());
    entry[8..12].copy_from_slice(&texel.bary.to_le_bytes());
    entry
}

/// The record's digest without holding its bytes.
fn record_digest(raster: &Rasterised) -> String {
    sha256_chunks(raster.texels.iter().map(record_entry))
}

/// Refuse to replace an existing diagnostic file unless the caller asked.
pub(crate) fn ensure_diagnostics_free(
    paths: [Option<&Path>; 2],
    force: bool,
) -> Result<(), BakeError> {
    if force {
        return Ok(());
    }
    let existing: Vec<String> = paths
        .into_iter()
        .flatten()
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

/// Refuse two outputs that name the same file.
///
/// A later write would replace the file while an earlier record kept its own
/// hash, so the manifest would name a file whose contents no longer match.
pub(crate) fn check_diagnostic_paths(
    diagnostics: Option<&DiagnosticOptions>,
    planned: &[(&'static str, &Path)],
) -> Result<(), BakeError> {
    let mut named: Vec<(&str, &Path)> = planned.to_vec();
    if let Some(diagnostics) = diagnostics {
        if let Some(path) = diagnostics.mask.as_deref() {
            named.push(("the chart mask", path));
        }
        if let Some(path) = diagnostics.raster_record.as_deref() {
            named.push(("the raster record", path));
        }
    }
    for (index, (first_role, first_path)) in named.iter().enumerate() {
        for (second_role, second_path) in &named[index + 1..] {
            if same_path(first_path, second_path)? {
                return Err(BakeError::DiagnosticPathCollision {
                    first: format!("{first_role} ({})", first_path.display()),
                    second: format!("{second_role} ({})", second_path.display()),
                });
            }
        }
    }
    Ok(())
}

/// Write the mask and the record when asked, and hash the record's bytes.
pub(crate) fn write_page_diagnostics(
    raster: &Rasterised,
    options: Option<&DiagnosticOptions>,
) -> Result<Option<DiagnosticsSummary>, BakeError> {
    let Some(options) = options else {
        return Ok(None);
    };
    if options.is_empty() {
        return Ok(None);
    }
    let mask = options
        .mask
        .as_deref()
        .map(|path| write_bytes(path, &chart_mask_bytes(raster)))
        .transpose()?;
    // The record bytes are built only when the file is written. A mask-only
    // run streams the same bytes through the digest instead.
    let (raster_record, raster_record_digest) = match options.raster_record.as_deref() {
        Some(path) => {
            let record = raster_record_bytes(raster);
            let digest = sha256_bytes(&record);
            (Some(write_bytes(path, &record)?), digest)
        }
        None => (None, record_digest(raster)),
    };
    Ok(Some(DiagnosticsSummary {
        mask,
        raster_record,
        raster_record_digest,
    }))
}

fn write_bytes(path: &Path, bytes: &[u8]) -> Result<DiagnosticSummary, BakeError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| BakeError::OutputName {
            path: path.display().to_string(),
        })?
        .to_owned();
    write_file(path, bytes)?;
    Ok(DiagnosticSummary {
        path: path.to_path_buf(),
        name,
        bytes: bytes.len() as u64,
        sha256: sha256_bytes(bytes),
    })
}

/// The manifest record for the files a run wrote.
pub(crate) fn manifest_diagnostics(summary: &DiagnosticsSummary) -> DiagnosticsRecord {
    DiagnosticsRecord {
        mask: summary.mask.as_ref().map(file_record),
        raster_record: summary.raster_record.as_ref().map(file_record),
        raster_record_digest: Some(summary.raster_record_digest.clone()),
    }
}

fn file_record(summary: &DiagnosticSummary) -> DiagnosticFileRecord {
    DiagnosticFileRecord {
        file: summary.name.clone(),
        bytes: summary.bytes,
        sha256: summary.sha256.clone(),
    }
}

/// The inputs to a raster-only chart mask run.
#[derive(Debug, Clone)]
pub struct MaskOptions {
    /// The glTF scene. It must be the file that the description names.
    pub scene: PathBuf,
    /// The bake description.
    pub bake: PathBuf,
    /// The page to rasterise, by index or by name.
    pub page: PageSelection,
    /// The shipped page side for the density audit. None uses the page's side.
    pub shipped_size: Option<u32>,
    /// The page sides the audit samples. Empty uses the page's own list.
    pub sampled_sizes: Vec<u32>,
    /// Whether the audit includes the description's direction side, as a bake
    /// with the same choice would. Off leaves it out.
    pub direction: DirectionOutput,
    /// The chart-mask file.
    pub mask: PathBuf,
    /// The raster-record file, when asked.
    pub raster_record: Option<PathBuf>,
    /// Replace an existing file instead of refusing.
    pub force: bool,
}

/// What a raster-only run measured and wrote.
#[derive(Debug, Clone)]
pub struct MaskReport {
    /// The page that was rasterised.
    pub page: PageSummary,
    /// The page's texel counts and chart count.
    pub texels: TexelCounts,
    /// The files the run wrote.
    pub diagnostics: DiagnosticsSummary,
}

/// Rasterise one page and write its chart mask without tracing.
pub fn mask(options: &MaskOptions) -> Result<MaskReport, BakeError> {
    let description = BakeDescription::load(&options.bake).map_err(BakeError::description)?;
    let page = select_page(&description, &options.page)?;
    check_sizes(options.shipped_size, &options.sampled_sizes)?;
    let shipped_size = options.shipped_size.unwrap_or(page.width.max(page.height));
    let direction_size = direction_size(
        &options.direction,
        description.direction.as_ref(),
        shipped_size,
    )?;
    let requested = DiagnosticOptions {
        mask: Some(options.mask.clone()),
        raster_record: options.raster_record.clone(),
    };
    check_diagnostic_paths(Some(&requested), &[])?;
    ensure_diagnostics_free(
        [
            Some(options.mask.as_path()),
            options.raster_record.as_deref(),
        ],
        options.force,
    )?;
    let scene_path = resolve_scene(&options.bake, &description.scene.file, &options.scene)?;
    let mut scene = Scene::load(&scene_path, &page).map_err(BakeError::scene)?;
    scene.scale(description.scene.unit_scale);
    let prepared = rasterise_page(
        &scene,
        &page,
        &options.sampled_sizes,
        shipped_size,
        direction_size,
        false,
    )?;
    let diagnostics = write_page_diagnostics(&prepared.raster, Some(&requested))?
        .expect("the run asked for a mask");
    let page_texels = u64::from(page.width) * u64::from(page.height);
    Ok(MaskReport {
        page: PageSummary {
            name: page.name,
            width: page.width,
            height: page.height,
        },
        texels: TexelCounts {
            page_texels,
            valid_texels: prepared.raster.valid_texels(),
            mirrored_triangles: prepared.raster.mirrored_triangles,
            degenerate_triangles: prepared.raster.degenerate_triangles,
            charts: prepared.audit.charts(shipped_size),
        },
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use tandoor_core::bake::Page;
    use tandoor_core::raster::rasterise;
    use tandoor_core::scene::{Mesh, Scene};

    use super::*;

    fn fixture_raster() -> Rasterised {
        let page = Page {
            name: "mask".to_owned(),
            width: 4,
            height: 4,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: Default::default(),
            targets: vec!["panel".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        };
        let scene = Scene {
            meshes: vec![Mesh {
                name: "panel".to_owned(),
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                normals: vec![[0.0, 0.0, 1.0]; 3],
                light_uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                material_uvs: Vec::new(),
                indices: vec![0, 1, 2],
                material: 0,
                target: true,
                blocker: false,
                casts_shadow: true,
                group: 0,
            }],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        rasterise(&scene, &page).expect("rasterise the fixture")
    }

    fn temp_folder(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tandoor-diagnostics-{tag}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create the temporary folder");
        path
    }

    #[test]
    fn the_mask_bytes_hold_one_value_for_each_texel_in_row_order() {
        let raster = fixture_raster();
        let bytes = chart_mask_bytes(&raster);
        assert_eq!(bytes.len(), 16);
        for y in 0..4 {
            for x in 0..4 {
                assert_eq!(
                    bytes[(y * 4 + x) as usize] == 1,
                    raster.is_covered(x, y),
                    "texel ({x}, {y})"
                );
            }
        }
        // The chart reaches v = 0, the image's top row. A file written with the
        // last row first would leave these four bytes zero.
        assert_eq!(&bytes[0..4], &[1, 1, 1, 1], "row 0 is the v = 0 row");
        assert!(bytes[4..].contains(&0));
    }

    #[test]
    fn the_record_holds_each_shading_texel_in_page_order() {
        let raster = fixture_raster();
        let bytes = raster_record_bytes(&raster);
        assert_eq!(bytes.len(), raster.texels.len() * 12);
        for (index, texel) in raster.texels.iter().enumerate() {
            let entry = &bytes[index * 12..(index + 1) * 12];
            let page = u32::from_le_bytes(entry[0..4].try_into().expect("four bytes"));
            let triangle = u32::from_le_bytes(entry[4..8].try_into().expect("four bytes"));
            let bary = u32::from_le_bytes(entry[8..12].try_into().expect("four bytes"));
            assert_eq!(
                (page, triangle, bary),
                (texel.page, texel.triangle, texel.bary)
            );
        }
    }

    #[test]
    fn the_diagnostics_write_their_files_and_record_their_hashes() {
        let raster = fixture_raster();
        let folder = temp_folder("write");
        let mask_path = folder.join("page-mask.bin");
        let record_path = folder.join("page-record.bin");
        let requested = DiagnosticOptions {
            mask: Some(mask_path.clone()),
            raster_record: Some(record_path.clone()),
        };
        let summary = write_page_diagnostics(&raster, Some(&requested))
            .expect("write the diagnostics")
            .expect("the run asked for them");
        let mask = summary.mask.as_ref().expect("the mask");
        let record = summary.raster_record.as_ref().expect("the record");

        assert_eq!(
            std::fs::read(&mask_path).expect("read the mask"),
            chart_mask_bytes(&raster)
        );
        assert_eq!(
            std::fs::read(&record_path).expect("read the record"),
            raster_record_bytes(&raster)
        );
        assert_eq!(mask.name, "page-mask.bin");
        assert_eq!(record.name, "page-record.bin");
        assert_eq!(mask.bytes, mask_path.metadata().expect("the file").len());
        assert_eq!(
            record.bytes,
            record_path.metadata().expect("the file").len()
        );
        assert_eq!(
            mask.sha256,
            tandoor_core::hash::sha256_file(&mask_path).expect("hash the mask")
        );
        assert_eq!(
            record.sha256,
            tandoor_core::hash::sha256_file(&record_path).expect("hash the record")
        );
        assert_eq!(summary.raster_record_digest, record.sha256);

        let manifest = manifest_diagnostics(&summary);
        assert_eq!(
            manifest.mask.as_ref().expect("the mask record").file,
            mask.name
        );
        assert_eq!(
            manifest
                .raster_record
                .as_ref()
                .expect("the record record")
                .sha256,
            record.sha256
        );
        assert_eq!(
            manifest.raster_record_digest.as_deref(),
            Some(record.sha256.as_str())
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_mask_alone_still_records_the_record_digest() {
        let raster = fixture_raster();
        let folder = temp_folder("digest");
        let mask_path = folder.join("page-mask.bin");
        let requested = DiagnosticOptions {
            mask: Some(mask_path.clone()),
            raster_record: None,
        };
        let summary = write_page_diagnostics(&raster, Some(&requested))
            .expect("write the mask")
            .expect("the run asked for it");
        assert!(mask_path.is_file());
        assert!(summary.raster_record.is_none());
        assert_eq!(
            summary.raster_record_digest,
            sha256_bytes(&raster_record_bytes(&raster))
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn no_request_writes_nothing() {
        let raster = fixture_raster();
        assert!(
            write_page_diagnostics(&raster, None)
                .expect("no request")
                .is_none()
        );
        assert!(
            write_page_diagnostics(&raster, Some(&DiagnosticOptions::default()))
                .expect("an empty request")
                .is_none()
        );
    }

    #[test]
    fn two_outputs_that_name_one_file_are_refused() {
        let folder = temp_folder("collision");
        let shared = folder.join("shared.bin");
        let same_file = DiagnosticOptions {
            mask: Some(shared.clone()),
            raster_record: Some(shared.clone()),
        };
        let error = check_diagnostic_paths(Some(&same_file), &[]).expect_err("the same file");
        assert!(error.to_string().contains("name the same file"), "{error}");

        let planned = folder.join("page.exr");
        let on_output = DiagnosticOptions {
            mask: Some(planned.clone()),
            raster_record: None,
        };
        let error = check_diagnostic_paths(
            Some(&on_output),
            &[("the radiance file", planned.as_path())],
        )
        .expect_err("the mask is the radiance file");
        assert!(error.to_string().contains("the chart mask"), "{error}");
        assert!(error.to_string().contains("the radiance file"), "{error}");

        let distinct = DiagnosticOptions {
            mask: Some(shared),
            raster_record: Some(folder.join("record.bin")),
        };
        check_diagnostic_paths(Some(&distinct), &[("the radiance file", planned.as_path())])
            .expect("distinct paths");

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_dot_dot_component_names_the_same_file() {
        let folder = temp_folder("dotdot");
        let nested = folder.join("nested");
        std::fs::create_dir(&nested).expect("create the nested folder");
        let options = DiagnosticOptions {
            mask: Some(folder.join("page.bin")),
            raster_record: Some(nested.join("..").join("page.bin")),
        };
        let error = check_diagnostic_paths(Some(&options), &[])
            .expect_err("the same file by two spellings");
        assert!(error.to_string().contains("name the same file"), "{error}");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_symlink_names_the_same_file() {
        use std::os::unix::fs::symlink;

        let folder = temp_folder("symlink");
        let real = folder.join("real");
        std::fs::create_dir(&real).expect("create the real folder");
        let link = folder.join("link");
        if symlink(&real, &link).is_err() {
            eprintln!("skipping the symlink case: the filesystem refused a symlink");
            let _ = std::fs::remove_dir_all(&folder);
            return;
        }
        let options = DiagnosticOptions {
            mask: Some(real.join("page.bin")),
            raster_record: Some(link.join("page.bin")),
        };
        let error = check_diagnostic_paths(Some(&options), &[])
            .expect_err("a parent symlink names one file");
        assert!(error.to_string().contains("name the same file"), "{error}");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_symlink_names_the_same_file() {
        use std::os::unix::fs::symlink;

        let folder = temp_folder("file-symlink");
        let record = folder.join("record.bin");
        std::fs::write(&record, b"record").expect("write the record");
        let mask_link = folder.join("mask.bin");
        if symlink(&record, &mask_link).is_err() {
            eprintln!("skipping the file symlink case: the filesystem refused a symlink");
            let _ = std::fs::remove_dir_all(&folder);
            return;
        }
        let options = DiagnosticOptions {
            mask: Some(mask_link.clone()),
            raster_record: Some(record),
        };
        let error = check_diagnostic_paths(Some(&options), &[])
            .expect_err("the mask symlink names the record");
        assert!(error.to_string().contains("name the same file"), "{error}");

        let radiance = folder.join("page.exr");
        std::fs::write(&radiance, b"radiance").expect("write the radiance");
        let planned_link = folder.join("planned-mask.bin");
        if symlink(&radiance, &planned_link).is_err() {
            eprintln!("skipping the planned output case: the filesystem refused a symlink");
            let _ = std::fs::remove_dir_all(&folder);
            return;
        }
        let options = DiagnosticOptions {
            mask: Some(planned_link),
            raster_record: None,
        };
        let error =
            check_diagnostic_paths(Some(&options), &[("the radiance file", radiance.as_path())])
                .expect_err("the mask symlink names the radiance file");
        assert!(error.to_string().contains("name the same file"), "{error}");

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_file_symlink_names_its_target() {
        use std::os::unix::fs::symlink;

        let folder = temp_folder("dangling");
        // Neither target is written; only the links exist.
        let record = folder.join("record.bin");
        let mask_link = folder.join("mask.bin");
        if symlink(&record, &mask_link).is_err() {
            eprintln!("skipping the dangling symlink case: the filesystem refused a symlink");
            let _ = std::fs::remove_dir_all(&folder);
            return;
        }
        let options = DiagnosticOptions {
            mask: Some(mask_link),
            raster_record: Some(record),
        };
        let error = check_diagnostic_paths(Some(&options), &[])
            .expect_err("the dangling mask symlink names the record");
        assert!(error.to_string().contains("name the same file"), "{error}");

        // A relative link target resolves against the link's own folder.
        let radiance = folder.join("page.exr");
        let planned_link = folder.join("planned-mask.bin");
        if symlink("page.exr", &planned_link).is_err() {
            eprintln!("skipping the relative target case: the filesystem refused a symlink");
            let _ = std::fs::remove_dir_all(&folder);
            return;
        }
        let options = DiagnosticOptions {
            mask: Some(planned_link),
            raster_record: None,
        };
        let error =
            check_diagnostic_paths(Some(&options), &[("the radiance file", radiance.as_path())])
                .expect_err("the dangling mask symlink names the radiance file");
        assert!(error.to_string().contains("name the same file"), "{error}");

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn an_over_long_symlink_chain_is_refused() {
        use std::os::unix::fs::symlink;

        let folder = temp_folder("long-chain");
        let target = folder.join("target.bin");
        // Nine links: link0 -> link1 -> ... -> link8 -> target.bin.
        for index in 0..9 {
            let link = folder.join(format!("link{index}.bin"));
            let next = if index == 8 {
                target.clone()
            } else {
                folder.join(format!("link{}.bin", index + 1))
            };
            if symlink(&next, &link).is_err() {
                eprintln!("skipping the long chain case: the filesystem refused a symlink");
                let _ = std::fs::remove_dir_all(&folder);
                return;
            }
        }
        let options = DiagnosticOptions {
            mask: Some(folder.join("link0.bin")),
            raster_record: Some(target),
        };
        let error =
            check_diagnostic_paths(Some(&options), &[]).expect_err("the chain has nine links");
        assert!(
            error.to_string().contains("more than 8 symlinks"),
            "{error}"
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_cycle_is_refused() {
        use std::os::unix::fs::symlink;

        let folder = temp_folder("cycle");
        let first = folder.join("first.bin");
        let second = folder.join("second.bin");
        if symlink(&second, &first).is_err() || symlink(&first, &second).is_err() {
            eprintln!("skipping the cycle case: the filesystem refused a symlink");
            let _ = std::fs::remove_dir_all(&folder);
            return;
        }
        let options = DiagnosticOptions {
            mask: Some(first),
            raster_record: Some(folder.join("other.bin")),
        };
        let error = check_diagnostic_paths(Some(&options), &[]).expect_err("the chain cycles");
        assert!(
            error.to_string().contains("more than 8 symlinks"),
            "{error}"
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn a_case_difference_names_the_same_file() {
        let folder = temp_folder("case");
        let options = DiagnosticOptions {
            mask: Some(folder.join("page.bin")),
            raster_record: Some(folder.join("PAGE.BIN")),
        };
        let error = check_diagnostic_paths(Some(&options), &[])
            .expect_err("a case difference names one file here");
        assert!(error.to_string().contains("name the same file"), "{error}");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn an_existing_diagnostic_is_refused_without_force() {
        let folder = temp_folder("existing");
        let path = folder.join("page-mask.bin");
        std::fs::write(&path, b"keep").expect("write the file");
        let error = ensure_diagnostics_free([Some(path.as_path()), None], false)
            .expect_err("the file exists");
        assert!(
            error.to_string().contains("refusing to overwrite"),
            "{error}"
        );
        ensure_diagnostics_free([Some(path.as_path()), None], true).expect("force replaces");
        assert_eq!(std::fs::read(&path).expect("read"), b"keep");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
