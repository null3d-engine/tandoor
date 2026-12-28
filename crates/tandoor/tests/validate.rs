//! The device-free checks of a description and of the scene it names.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};
use tandoor::{
    BakeError, CancellationToken, ErrorReport, Progress, ValidationReport, validate,
    validate_description,
};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn checked(bake: impl AsRef<Path>) -> Result<ValidationReport, BakeError> {
    validate(bake, &CancellationToken::new(), |_| {})
}

/// The analytic scene and description after an edit of each. The guard's
/// folder goes when it drops.
struct Case {
    folder: PathBuf,
}

impl Case {
    fn new(edit_scene: impl FnOnce(&mut Value), edit_description: impl FnOnce(&mut Value)) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let folder = std::env::temp_dir().join(format!(
            "tandoor-validate-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&folder).expect("the folder");
        let analytic = fixtures().join("analytic");
        std::fs::copy(analytic.join("analytic.bin"), folder.join("analytic.bin"))
            .expect("copy the buffer");
        let copy = |name: &str, edit: Box<dyn FnOnce(&mut Value) + '_>| {
            let text = std::fs::read_to_string(analytic.join(name)).expect("the fixture");
            let mut value: Value = serde_json::from_str(&text).expect("the fixture's JSON");
            edit(&mut value);
            std::fs::write(folder.join(name), value.to_string()).expect("write the copy");
        };
        copy("analytic.gltf", Box::new(edit_scene));
        copy("analytic.bake.json", Box::new(edit_description));
        Self { folder }
    }

    fn bake(&self) -> PathBuf {
        self.folder.join("analytic.bake.json")
    }

    fn error(&self) -> ErrorReport {
        checked(self.bake()).expect_err("a fault").into()
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn unchanged(_: &mut Value) {}

/// Append a copy of the first page under a new name, then edit it.
fn second_page(value: &mut Value, edit: impl FnOnce(&mut Value)) {
    let mut page = value["pages"][0].clone();
    page["name"] = json!("second");
    edit(&mut page);
    value["pages"].as_array_mut().expect("the pages").push(page);
}

#[test]
fn a_sound_scene_reports_every_page() {
    let case = Case::new(unchanged, |bake| second_page(bake, |_| {}));
    let report = checked(case.bake()).expect("a sound description");
    assert_eq!((report.pages, report.lights, report.groups), (2, 1, 1));
    let audits = report.audits.expect("the audits");
    assert_eq!(audits.len(), 2);
    assert_eq!(audits[1].page.name, "second");
    assert_eq!((audits[1].page.index, audits[1].page.count), (1, 2));
    assert_eq!(audits[1].scene.targets, 1);
    assert_eq!(audits[1].texels.page_texels, 32 * 32);
    assert!(audits[1].texels.valid_texels > 0);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
}

#[test]
fn a_scene_warning_is_reported_once_for_all_pages() {
    let case = Case::new(
        |scene| {
            scene["images"] = json!([{ "uri": "bumps.png" }]);
            scene["textures"] = json!([{ "source": 0 }]);
            scene["materials"][0]["normalTexture"] = json!({ "index": 0 });
        },
        |bake| second_page(bake, |_| {}),
    );
    let report = checked(case.bake()).expect("a sound description");
    let codes: Vec<&str> = report.warnings.iter().map(|warning| warning.code).collect();
    assert_eq!(codes, ["ignored_normal_texture"]);
}

#[test]
fn a_missing_scene_file_is_named() {
    let case = Case::new(unchanged, |bake| bake["scene"]["file"] = json!("gone.glb"));
    let report = case.error();
    assert_eq!(report.code, "scene_unreadable");
    assert!(report.message.contains("gone.glb"), "{}", report.message);
    assert_eq!(
        report.fix.as_deref(),
        Some("correct scene.file in the bake description")
    );
}

#[test]
fn a_file_that_is_not_a_scene_is_named() {
    let case = Case::new(unchanged, |bake| {
        bake["scene"]["file"] = json!("analytic.bin");
    });
    let report = case.error();
    assert_eq!(report.code, "scene_unreadable");
    assert!(
        report.message.contains("analytic.bin"),
        "{}",
        report.message
    );
}

#[test]
fn every_misspelt_name_is_reported_with_the_nearest_one() {
    let case = Case::new(unchanged, |bake| {
        bake["pages"][0]["blockers"] = json!(["flour"]);
        bake["materials"] = json!({ "whit": { "roughness": 0.5 } });
        second_page(bake, |page| {
            page["targets"] = json!(["flor"]);
            page["blockers"] = json!([]);
        });
    });
    let report = case.error();
    assert_eq!(report.code, "unknown_name");
    assert_eq!(report.nodes, ["flour", "flor"]);
    assert_eq!(report.materials, ["whit"]);
    assert_eq!(report.page, None, "the names are on two pages");
    assert_eq!(
        report.fix.as_deref(),
        Some("use floor in place of flor; use white in place of whit"),
        "the first page already has floor as a target"
    );

    let description = validate_description(case.bake()).expect("the description alone is sound");
    assert!(description.audits.is_none(), "the scene was not read");
}

#[test]
fn a_target_without_the_light_map_uv_set_is_named() {
    let case = Case::new(
        |scene| {
            scene["meshes"][0]["primitives"][0]["attributes"]
                .as_object_mut()
                .expect("the attributes")
                .remove("TEXCOORD_1");
        },
        unchanged,
    );
    let report = case.error();
    assert_eq!(report.code, "missing_light_uv");
    assert_eq!(report.nodes, ["floor"]);
    assert!(report.message.contains("TEXCOORD_1"), "{}", report.message);
}

#[test]
fn a_page_that_fails_the_audit_names_its_nodes() {
    let case = Case::new(
        |scene| {
            scene["nodes"] = json!([
                { "name": "floor", "mesh": 0 },
                { "name": "wall", "mesh": 0, "translation": [0.0, 1.0, 0.0] }
            ]);
            scene["scenes"][0]["nodes"] = json!([0, 1]);
        },
        |bake| second_page(bake, |page| page["targets"] = json!(["floor", "wall"])),
    );
    let report = case.error();
    assert_eq!(report.code, "audit_failed");
    assert_eq!(report.page.as_deref(), Some("second"));
    assert_eq!(report.nodes, ["floor", "wall"]);
    assert_eq!(report.materials, ["white"]);
    assert!(
        report
            .message
            .contains("floor (material white) and wall (material white) overlap;"),
        "{}",
        report.message
    );
}

#[test]
fn a_page_without_lights_is_named() {
    let case = Case::new(unchanged, |bake| {
        bake["groups"]
            .as_array_mut()
            .expect("the groups")
            .push(json!({ "name": "empty", "mode": "indirect" }));
        second_page(bake, |page| page["lightGroups"] = json!(["empty"]));
    });
    let report = case.error();
    assert_eq!(report.code, "no_lights");
    assert_eq!(report.page.as_deref(), Some("second"));

    let dark = Case::new(unchanged, |bake| bake["lights"] = json!([]));
    assert!(matches!(
        checked(dark.bake()).expect_err("no lights"),
        BakeError::NoLights { .. }
    ));
}

#[test]
fn an_emissive_surface_stands_in_for_a_light() {
    let glowing = |bounces: u32| {
        Case::new(
            |scene| scene["materials"][0]["emissiveFactor"] = json!([1.0, 0.5, 0.0]),
            |bake| {
                bake["lights"] = json!([]);
                bake["direction"] = json!({});
                bake["settings"]["bounces"] = json!(bounces);
                bake["settings"]["diffuseBounces"] = json!(bounces);
            },
        )
    };
    let report = checked(glowing(1).bake()).expect("a page that its surfaces light");
    assert_eq!(report.lights, 0);
    assert_eq!(report.audits.expect("the audits").len(), 1);
    // No texel sees the emission without a bounce.
    assert_eq!(glowing(0).error().code, "no_lights");
}

#[test]
fn the_demo_reports_its_normal_maps() {
    let report = checked(fixtures().join("demo/demo-room.bake.json")).expect("the demo is sound");
    let normal_maps: Vec<_> = report
        .warnings
        .iter()
        .filter(|warning| warning.code == "ignored_normal_texture")
        .collect();
    assert_eq!(normal_maps.len(), 3, "{:?}", report.warnings);
    assert!(normal_maps.iter().all(|warning| !warning.nodes.is_empty()));
}

#[test]
fn a_misspelt_target_beside_its_own_name_has_no_fix() {
    let case = Case::new(
        |scene| {
            scene["nodes"] = json!([
                { "name": "wall_1", "mesh": 0 },
                { "name": "a", "mesh": 0, "translation": [0.0, 1.0, 0.0] }
            ]);
            scene["scenes"][0]["nodes"] = json!([0, 1]);
        },
        |bake| bake["pages"][0]["targets"] = json!(["wall_1", "wall_10", "b"]),
    );
    let report = case.error();
    assert_eq!(report.nodes, ["wall_10", "b"]);
    assert_eq!(report.fix, None, "{}", report.message);
    assert!(
        !report.message.contains("did you mean"),
        "{}",
        report.message
    );
}

#[test]
fn an_unknown_field_is_a_warning_even_when_the_run_then_fails() {
    let case = Case::new(unchanged, |bake| {
        bake["note"] = json!("kept by a pipeline");
        bake["settings"]["denoise"] = json!(true);
    });
    let codes = |report: &ValidationReport| {
        report
            .warnings
            .iter()
            .map(|warning| warning.code)
            .collect::<Vec<_>>()
    };
    let expected = ["unknown_field", "ignored_denoise"];
    assert_eq!(
        codes(&checked(case.bake()).expect("a sound bake")),
        expected
    );
    let alone = validate_description(case.bake()).expect("a sound description");
    assert_eq!(codes(&alone), expected);

    let broken = Case::new(unchanged, |bake| {
        bake["note"] = json!("kept by a pipeline");
        bake["pages"][0]["targets"] = json!(["roof"]);
    });
    let mut shown = Vec::new();
    validate(broken.bake(), &CancellationToken::new(), |progress| {
        if let Progress::Warning(warning) = progress {
            shown.push(warning.code);
        }
    })
    .expect_err("an unknown target");
    assert_eq!(shown, ["unknown_field"]);
}

#[test]
fn a_cancelled_validation_stops() {
    let cancel = CancellationToken::new();
    let case = Case::new(unchanged, |bake| {
        bake["note"] = json!(1);
        second_page(bake, |_| {});
    });
    // The first warning comes before the scene is read.
    let error = validate(case.bake(), &cancel, |_| cancel.cancel()).expect_err("a cancelled run");
    assert!(matches!(error, BakeError::Cancelled), "{error}");
    let error = validate(case.bake(), &cancel, |_| {}).expect_err("a cancelled run");
    assert!(matches!(error, BakeError::Cancelled), "{error}");
}

#[test]
fn a_broken_scene_is_an_error_that_names_its_node() {
    type Edit = fn(&mut Value);
    let cases: [(Edit, &str, &[&str]); 5] = [
        (
            |scene| scene["accessors"][0]["count"] = json!(3),
            "scene_invalid",
            &["floor"],
        ),
        (
            |scene| scene["accessors"][3]["count"] = json!(2),
            "scene_invalid",
            &["floor"],
        ),
        (
            |scene| scene["nodes"][0]["children"] = json!([0]),
            "scene_invalid",
            &["floor"],
        ),
        (
            |scene| scene["buffers"][0]["uri"] = json!("gone.bin"),
            "scene_unreadable",
            &[],
        ),
        (
            |scene| {
                let mut second = scene["meshes"][0]["primitives"][0].clone();
                second["material"] = json!(1);
                second["attributes"]
                    .as_object_mut()
                    .expect("the attributes")
                    .remove("TEXCOORD_0");
                scene["meshes"][0]["primitives"]
                    .as_array_mut()
                    .expect("the primitives")
                    .push(second);
                let mut cloth = scene["materials"][0].clone();
                cloth["name"] = json!("cloth");
                cloth["pbrMetallicRoughness"]["baseColorTexture"] = json!({ "index": 0 });
                scene["materials"]
                    .as_array_mut()
                    .expect("the materials")
                    .push(cloth);
                scene["textures"] = json!([{ "source": 0 }]);
                scene["images"] = json!([{ "uri": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==" }]);
            },
            "missing_material_uv",
            &["floor"],
        ),
    ];
    for (edit, code, nodes) in cases {
        let report = Case::new(edit, unchanged).error();
        assert_eq!(
            (report.code, &report.nodes[..]),
            (
                code,
                &nodes
                    .iter()
                    .map(|node| (*node).to_owned())
                    .collect::<Vec<_>>()[..]
            ),
            "{}",
            report.message
        );
    }
}
