//! The checks that need no device.

use std::path::Path;

use serde::Serialize;
use tandoor_core::bake::BakeDescription;

use crate::bake::{direction_size, page_summary, rasterise_page};
use crate::prepare::{described_scene, open_scene, page_lights, page_scene};
use crate::warning::page_warnings;
use crate::{BakeError, DirectionOutput, PageSummary, SceneSummary, TexelCounts, Warning};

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
    fn counts(description: &BakeDescription) -> Self {
        Self {
            pages: description.pages.len(),
            lights: description.lights.len(),
            groups: description.groups.len(),
            audits: None,
            warnings: Vec::new(),
        }
    }
}

/// Read and check a bake description alone.
///
/// The scene that it names is not opened, so its names are not checked.
pub fn validate_description(path: impl AsRef<Path>) -> Result<ValidationReport, BakeError> {
    let description = BakeDescription::load(path).map_err(BakeError::description)?;
    Ok(ValidationReport::counts(&description))
}

/// Check a bake description against the scene that it names.
///
/// Every page is checked as [`bake`](crate::bake) checks it before the device
/// opens: the names, the lights, the UV sets and the input audit at the page's
/// own sizes. The first page with a fault stops the run.
pub fn validate(path: impl AsRef<Path>) -> Result<ValidationReport, BakeError> {
    let path = path.as_ref();
    let description = BakeDescription::load(path).map_err(BakeError::description)?;
    let mut report = ValidationReport::counts(&description);
    let scene_path = described_scene(path, &description.scene.file)?;
    let source = open_scene(&scene_path, &description, &description.pages)?;
    let mut audits = Vec::with_capacity(description.pages.len());
    for (index, page) in description.pages.iter().enumerate() {
        let lights = page_lights(&description, page)?;
        let shipped_size = page.width.max(page.height);
        let direction_size = direction_size(
            &DirectionOutput::Description,
            description.direction.as_ref(),
            shipped_size,
        )?;
        let scene = page_scene(&source, &description, page)?;
        let prepared = rasterise_page(&scene, page, &[], shipped_size, direction_size, false)?;
        // A finding about the scene is the same for every page.
        for warning in page_warnings(&source, &scene, &description, page, &lights) {
            if !report.warnings.contains(&warning) {
                report.warnings.push(warning);
            }
        }
        audits.push(PageValidation {
            page: page_summary(&description, index),
            scene: SceneSummary::of(&scene),
            texels: prepared.texel_counts(shipped_size),
        });
    }
    report.audits = Some(audits);
    Ok(report)
}
