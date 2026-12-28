//! What a bake does with its inputs that the caller may not expect.

use std::path::PathBuf;

use serde::Serialize;
use tandoor_core::RowRange;
use tandoor_core::bake::{BakeDescription, Page, PageLights, Settings};
use tandoor_core::document::UnknownField;
use tandoor_core::ignored::ignored_inputs;
use tandoor_core::scene::{Scene, SceneSource};

/// One finding that does not stop a bake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    /// A stable name for the kind of finding.
    pub code: &'static str,
    /// The finding, for people.
    pub message: String,
    /// The page it concerns. None concerns the whole scene.
    pub page: Option<String>,
    /// The nodes it concerns.
    pub nodes: Vec<String>,
    /// The materials it concerns.
    pub materials: Vec<String>,
}

/// The members of a description that nothing reads.
pub(crate) fn unknown_fields(fields: &[UnknownField]) -> Vec<Warning> {
    fields
        .iter()
        .map(|field| Warning {
            code: "unknown_field",
            message: format!("{field}; the bake does not read it"),
            page: None,
            nodes: Vec::new(),
            materials: Vec::new(),
        })
        .collect()
}

/// The findings about one page that need no device.
pub(crate) fn page_warnings(
    source: &SceneSource,
    scene: &Scene,
    description: &BakeDescription,
    page: &Page,
    lights: &PageLights<'_>,
) -> Vec<Warning> {
    let mut warnings: Vec<Warning> = ignored_inputs(source, scene, description)
        .into_iter()
        .map(|input| Warning {
            code: input.code,
            message: input.message,
            page: None,
            nodes: input.nodes,
            materials: input.materials,
        })
        .collect();
    warnings.extend(no_denoiser(&description.settings));
    warnings.extend(full_metals(scene, page));
    warnings.extend(ungrouped_lights(page, lights));
    warnings
}

/// The bake has no denoiser, so a request for one changes nothing.
pub(crate) fn no_denoiser(settings: &Settings) -> Option<Warning> {
    settings.denoise.then(|| Warning {
        code: "ignored_denoise",
        message: "settings.denoise is true, but there is no denoiser; the map keeps its sampling noise, which more samples reduce".to_owned(),
        page: None,
        nodes: Vec::new(),
        materials: Vec::new(),
    })
}

/// The targets whose material is a full metal with no metallic-roughness
/// image.
///
/// glTF's `metallicFactor` defaults to one, so a material that omits it is a
/// full metal. Such a target's texels store zero by the map's convention, and
/// the engine supplies the metal response live. The warning names each target
/// so an unexpected empty map has a stated cause.
pub(crate) fn full_metals(scene: &Scene, page: &Page) -> Vec<Warning> {
    scene
        .meshes
        .iter()
        .filter(|mesh| mesh.target)
        .filter_map(|mesh| {
            let material = &scene.materials[mesh.material];
            (material.metallic >= 1.0 && material.metallic_roughness_texture.is_none()).then(|| {
                Warning {
                    code: "full_metal_target",
                    message: format!(
                        "target {} is a full metal with no metallic-roughness image; its texels store zero and the engine supplies the metal response live",
                        mesh.name
                    ),
                    page: Some(page.name.clone()),
                    nodes: vec![scene.node_name(mesh).to_owned()],
                    materials: vec![material.name.clone()],
                }
            })
        })
        .collect()
}

/// The lights that a page leaves out because it names groups and they have
/// none.
pub(crate) fn ungrouped_lights(page: &Page, lights: &PageLights<'_>) -> Option<Warning> {
    (!lights.excluded_ungrouped.is_empty()).then(|| Warning {
        code: "ungrouped_lights",
        message: format!(
            "page {} names groups and leaves {} ungrouped light(s) out: {}",
            page.name,
            lights.excluded_ungrouped.len(),
            lights.excluded_ungrouped.join(", ")
        ),
        page: Some(page.name.clone()),
        nodes: Vec::new(),
        materials: Vec::new(),
    })
}

/// A row-band run leaves the rest of its page empty.
pub(crate) fn row_band(page: &Page, rows: RowRange, traced: (u32, u32)) -> Warning {
    Warning {
        code: "row_band",
        message: format!(
            "diagnostic row-band trace: requested rows {}..{}, traced full-width bands cover rows {}..{}; rows outside the traced bands are zero and the audit, footprint and coverage checks are diagnostic",
            rows.start, rows.end, traced.0, traced.1
        ),
        page: Some(page.name.clone()),
        nodes: Vec::new(),
        materials: Vec::new(),
    }
}

/// The rays that the limit of transparent crossings ended, so the page lacks
/// the light beyond it.
///
/// `radiance` and `direction` are the counts of the two passes.
pub(crate) fn crossing_limit(page: &Page, radiance: u64, direction: u64) -> Option<Warning> {
    let passes: Vec<String> = [(radiance, "radiance"), (direction, "direction")]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, pass)| format!("{count} {pass} ray(s)"))
        .collect();
    (!passes.is_empty()).then(|| Warning {
        code: "crossing_limit",
        message: format!(
            "page {}: the limit of 16 transparent crossings ended {} that still carried light, so the light beyond is missing; put fewer transparent surfaces behind each other",
            page.name,
            passes.join(" and ")
        ),
        page: Some(page.name.clone()),
        nodes: Vec::new(),
        materials: Vec::new(),
    })
}

/// The output folders whose disk has no file locks.
pub(crate) fn folder_not_locked(folders: &[PathBuf]) -> Option<Warning> {
    (!folders.is_empty()).then(|| {
        let names: Vec<String> = folders
            .iter()
            .map(|folder| folder.display().to_string())
            .collect();
        Warning {
            code: "folder_not_locked",
            message: format!(
                "the disk of {} has no file locks, so two runs that write there at the same time can overwrite each other's files",
                names.join(", ")
            ),
            page: None,
            nodes: Vec::new(),
            materials: Vec::new(),
        }
    })
}

/// The files of an earlier bake of a page that its new files do not replace.
pub(crate) fn stale_output(page: &Page, files: &[PathBuf]) -> Option<Warning> {
    (!files.is_empty()).then(|| {
        let names: Vec<String> = files
            .iter()
            .map(|file| file.display().to_string())
            .collect();
        Warning {
            code: "stale_output",
            message: format!(
                "page {}: an earlier bake wrote {}, and this bake neither replaces nor names what it left; delete what you no longer use",
                page.name,
                names.join(", ")
            ),
            page: Some(page.name.clone()),
            nodes: Vec::new(),
            materials: Vec::new(),
        }
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tandoor_core::bake::{LightGroup, LightMode};

    use super::*;
    use crate::bake::test_scene;

    fn fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/analytic")
    }

    fn description() -> BakeDescription {
        BakeDescription::load(fixture().join("analytic.bake.json")).expect("the description")
    }

    /// A fully metal target names its zero map; a partial or textured metal
    /// does not.
    #[test]
    fn a_full_metal_target_names_the_zero_map() {
        use tandoor_core::scene::{AlphaMode, Material};
        use tandoor_core::texture::{MaterialTextureRef, TextureTransform, WrapMode};

        let page = description().pages[0].clone();
        let mut scene = test_scene(&["floor", "wall"]);
        let texture = MaterialTextureRef {
            image: 0,
            uv_set: 0,
            wrap: [WrapMode::Repeat; 2],
            transform: TextureTransform::default(),
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        };
        scene.materials.push(Material {
            name: "metal".to_owned(),
            base_color: [0.5; 3],
            base_color_alpha: 1.0,
            metallic: 1.0,
            roughness: 0.5,
            emissive: [0.0; 3],
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            specular_factor: 1.0,
            ior: 1.5,
            base_color_texture: None,
            metallic_roughness_texture: None,

            ..Material::default()
        });
        let warnings = full_metals(&scene, &page);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings[0].message.contains("target floor "),
            "{warnings:?}"
        );

        scene.materials[0].metallic = 0.5;
        assert!(full_metals(&scene, &page).is_empty());

        scene.materials[0].metallic = 1.0;
        scene.materials[0].metallic_roughness_texture = Some(texture);
        assert!(full_metals(&scene, &page).is_empty());
    }

    /// The analytic scene's warnings after an edit of its description.
    fn warnings(edit: impl FnOnce(&mut BakeDescription)) -> Vec<Warning> {
        let mut description = description();
        edit(&mut description);
        let source = SceneSource::open(fixture().join("analytic.gltf")).expect("the scene");
        let page = &description.pages[0];
        let scene = Scene::from_source(&source, page, &description.materials).expect("the page");
        let lights = description.lights_for_page(page).expect("the lights");
        page_warnings(&source, &scene, &description, page, &lights)
    }

    #[test]
    fn a_full_metal_on_a_nodes_second_surface_names_the_node() {
        let mut scene = test_scene(&["floor", "floor-1"]);
        scene.meshes[1].group = 0;
        scene.meshes[1].material = 1;
        scene.materials = vec![
            tandoor_core::scene::Material {
                metallic: 0.0,
                ..Default::default()
            },
            tandoor_core::scene::Material {
                metallic: 1.0,
                ..Default::default()
            },
        ];
        let found = full_metals(&scene, &description().pages[0]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].message.starts_with("target floor-1 "));
        assert_eq!(found[0].nodes, ["floor"]);
    }

    #[test]
    fn an_unknown_field_names_its_likely_name() {
        let field = |name: &str, nearest: Option<&str>| UnknownField {
            path: format!("lights[0].{name}"),
            name: name.to_owned(),
            nearest: nearest.map(str::to_owned),
        };
        let found = unknown_fields(&[field("radus", Some("radius")), field("note", None)]);
        assert_eq!(found[0].code, "unknown_field");
        assert_eq!(
            found[0].message,
            "unknown field lights[0].radus (did you mean radius?); the bake does not read it"
        );
        assert_eq!(
            found[1].message,
            "unknown field lights[0].note; the bake does not read it"
        );
    }

    #[test]
    fn folders_without_locks_are_in_one_warning() {
        assert_eq!(folder_not_locked(&[]), None);
        let found = folder_not_locked(&["out".into(), "diag".into()]).expect("a warning");
        assert_eq!(found.code, "folder_not_locked");
        assert_eq!(
            found.message,
            "the disk of out, diag has no file locks, so two runs that write there at the same time can overwrite each other's files"
        );
    }

    #[test]
    fn a_plain_bake_has_no_warning() {
        assert_eq!(warnings(|_| {}), []);
    }

    #[test]
    fn a_denoise_request_is_reported() {
        let found = warnings(|description| description.settings.denoise = true);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, "ignored_denoise");
        assert_eq!(found[0].page, None);
    }

    #[test]
    fn a_light_without_a_group_is_reported_when_the_page_names_groups() {
        let found = warnings(|description| {
            description.groups = vec![LightGroup {
                name: "bake".to_owned(),
                mode: LightMode::DirectIndirect,
            }];
            let mut stray = description.lights[0].clone();
            stray.name = "stray".to_owned();
            stray.group = None;
            description.lights.push(stray);
            description.pages[0].light_groups = vec!["bake".to_owned()];
        });
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, "ungrouped_lights");
        assert!(found[0].message.ends_with("light(s) out: stray"));
        assert_eq!(found[0].page.as_deref(), Some("analytic"));
    }

    #[test]
    fn the_crossing_limit_is_reported_for_the_passes_it_touched() {
        let page = &description().pages[0];
        assert_eq!(crossing_limit(page, 0, 0), None);
        let message = |radiance, direction| {
            let warning = crossing_limit(page, radiance, direction).expect("a warning");
            assert_eq!(warning.code, "crossing_limit");
            assert_eq!(warning.page.as_deref(), Some("analytic"));
            warning.message
        };
        assert!(message(3, 0).contains("ended 3 radiance ray(s) that"));
        assert!(message(0, 5).contains("ended 5 direction ray(s) that"));
        assert!(message(3, 5).contains("ended 3 radiance ray(s) and 5 direction ray(s) that"));
    }

    #[test]
    fn a_warning_serialises_its_names() {
        let warning = row_band(
            &description().pages[0],
            RowRange { start: 0, end: 4 },
            (0, 32),
        );
        let value = serde_json::to_value(&warning).expect("the warning as JSON");
        assert_eq!(value["code"], "row_band");
        assert_eq!(value["page"], "analytic");
        assert_eq!(value["nodes"], serde_json::json!([]));
    }
}
