//! The checks that need no device.

use std::path::Path;

use serde::Serialize;
use tandoor_core::bake::BakeDescription;

use crate::bake::{direction_size, page_summary, rasterise_page};
use crate::prepare::{
    described_scene, ensure_lit, load_description, open_scene, page_lights, page_scene,
};
use crate::warning::{no_denoiser, page_warnings};
use crate::{
    BakeError, CancellationToken, DirectionOutput, PageSummary, Progress, SceneSummary,
    TexelCounts, Warning, ensure_running,
};

/// What a valid bake description declares, and what its scene holds.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationReport {
    pub pages: usize,
    pub lights: usize,
    pub groups: usize,
    /// Each page's result in the description's order. None when only the
    /// description was read.
    pub audits: Option<Vec<PageValidation>>,
    /// What a bake would do that the description may not expect. The
    /// serialised report leaves them out, as [`BakeReport`](crate::BakeReport)
    /// does.
    #[serde(skip)]
    pub warnings: Vec<Warning>,
}

/// One page that passed the input audit.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageValidation {
    pub page: PageSummary,
    pub scene: SceneSummary,
    pub texels: TexelCounts,
}

impl ValidationReport {
    fn new(description: &BakeDescription, warnings: Vec<Warning>) -> Self {
        Self {
            pages: description.pages.len(),
            lights: description.lights.len(),
            groups: description.groups.len(),
            audits: None,
            warnings,
        }
    }
}

/// Read and check a bake description alone.
///
/// The scene that it names is not opened, so its names are not checked.
pub fn validate_description(path: impl AsRef<Path>) -> Result<ValidationReport, BakeError> {
    let (description, mut warnings) = load_description(path.as_ref())?;
    warnings.extend(no_denoiser(&description.settings));
    Ok(ValidationReport::new(&description, warnings))
}

/// Check a bake description against the scene that it names.
///
/// Every page is checked as [`bake`](crate::bake) checks it before the device
/// opens: the names, the lights, the UV sets and the input audit at the page's
/// own sizes. The first page with a fault stops the run. `progress` gets each
/// warning as the run finds it, so a run that then fails has still given it.
pub fn validate(
    path: impl AsRef<Path>,
    cancel: &CancellationToken,
    mut progress: impl FnMut(Progress),
) -> Result<ValidationReport, BakeError> {
    let path = path.as_ref();
    ensure_running(cancel)?;
    let (description, found) = load_description(path)?;
    let mut report = ValidationReport::new(&description, Vec::new());
    let mut warn = |found: Vec<Warning>, warnings: &mut Vec<Warning>| {
        for warning in found {
            // A finding about the scene is the same for every page.
            if !warnings.contains(&warning) {
                progress(Progress::Warning(warning.clone()));
                warnings.push(warning);
            }
        }
    };
    warn(found, &mut report.warnings);
    ensure_running(cancel)?;
    let scene_path = described_scene(path, &description.scene.file)?;
    let source = open_scene(&scene_path, &description, &description.pages)?;
    let mut audits = Vec::with_capacity(description.pages.len());
    for (index, page) in description.pages.iter().enumerate() {
        ensure_running(cancel)?;
        let lights = page_lights(&description, page)?;
        let shipped_size = page.width.max(page.height);
        let direction_size = direction_size(
            &DirectionOutput::Description,
            description.direction.as_ref(),
            shipped_size,
        )?;
        let scene = page_scene(&source, &description, page)?;
        ensure_lit(&description, page, &lights, &scene)?;
        warn(
            page_warnings(&source, &scene, &description, page, &lights),
            &mut report.warnings,
        );
        let prepared = rasterise_page(
            &scene,
            page,
            &[],
            shipped_size,
            direction_size,
            false,
            cancel,
        )?;
        audits.push(PageValidation {
            page: page_summary(&description, index),
            scene: SceneSummary::of(&scene),
            texels: prepared.texel_counts(shipped_size),
        });
    }
    report.audits = Some(audits);
    Ok(report)
}
