//! The checks and the loading that every operation on a scene shares.
//!
//! [`bake`](crate::bake), [`mask`](crate::mask) and
//! [`validate`](crate::validate) read a scene through this module, so a
//! description that validates is one that the other two accept.

use std::path::{Path, PathBuf};

use tandoor_core::bake::{BakeDescription, Page, PageLights};
use tandoor_core::scene::{Scene, SceneSource};

use crate::warning::unknown_fields;
use crate::{BakeError, Warning};

/// Read a description, with a warning for each member that nothing reads.
pub(crate) fn load_description(path: &Path) -> Result<(BakeDescription, Vec<Warning>), BakeError> {
    let (description, unknown) = BakeDescription::read(path).map_err(BakeError::description)?;
    Ok((description, unknown_fields(&unknown)))
}

/// The scene file that a description names, beside the description.
pub(crate) fn described_scene(description_path: &Path, named: &str) -> Result<PathBuf, BakeError> {
    let base = description_path.parent().unwrap_or_else(|| Path::new("."));
    let path = base.join(named);
    std::fs::canonicalize(&path).map_err(|source| BakeError::SceneFile {
        path: path.display().to_string(),
        source,
    })
}

/// The described scene file, which must be the caller's file.
pub(crate) fn resolve_scene(
    description_path: &Path,
    named: &str,
    provided: &Path,
) -> Result<PathBuf, BakeError> {
    let named = described_scene(description_path, named)?;
    let provided = std::fs::canonicalize(provided).map_err(|source| BakeError::Read {
        path: provided.display().to_string(),
        source,
    })?;
    if named != provided {
        return Err(BakeError::SceneFileMismatch {
            description: named.display().to_string(),
            provided: provided.display().to_string(),
        });
    }
    Ok(provided)
}

/// Read a scene and check every name that the description uses in it.
///
/// `pages` are the pages whose names count.
pub(crate) fn open_scene(
    path: &Path,
    description: &BakeDescription,
    pages: &[Page],
) -> Result<SceneSource, BakeError> {
    let source = SceneSource::open(path).map_err(BakeError::scene)?;
    source
        .check_names(pages, &description.materials)
        .map_err(BakeError::scene)?;
    Ok(source)
}

/// Flatten a scene for one page, in metres and with the description's
/// materials.
pub(crate) fn page_scene(
    source: &SceneSource,
    description: &BakeDescription,
    page: &Page,
) -> Result<Scene, BakeError> {
    let mut scene =
        Scene::from_source(source, page, &description.materials).map_err(BakeError::scene)?;
    scene.scale(description.scene.unit_scale);
    Ok(scene)
}

/// The lights that a page selects from its description. There may be none, when
/// the page's scene lights it ([`ensure_lit`]).
pub(crate) fn page_lights<'a>(
    description: &'a BakeDescription,
    page: &Page,
) -> Result<PageLights<'a>, BakeError> {
    description
        .lights_for_page(page)
        .map_err(BakeError::description)
}

/// Refuse a page that neither a selected light nor an emissive surface lights.
pub(crate) fn ensure_lit(
    description: &BakeDescription,
    page: &Page,
    lights: &PageLights<'_>,
    scene: &Scene,
) -> Result<(), BakeError> {
    if !lights.is_empty() || description.emission_lights(scene) {
        return Ok(());
    }
    let page = page.name.clone();
    Err(if description.lights.is_empty() {
        BakeError::NoLights { page }
    } else {
        BakeError::PageHasNoLights { page }
    })
}
