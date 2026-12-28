//! The device-free checks of a description and of the scene it names.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};
use tandoor::{BakeError, ErrorReport, validate, validate_description};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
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
        validate(self.bake()).expect_err("a fault").into()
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
    let report = validate(case.bake()).expect("a sound description");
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
    let report = validate(case.bake()).expect("a sound description");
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
        second_page(bake, |page| page["targets"] = json!(["flor"]));
    });
    let report = case.error();
    assert_eq!(report.code, "unknown_name");
    assert_eq!(report.nodes, ["flour", "flor"]);
    assert_eq!(report.materials, ["whit"]);
    assert_eq!(report.page, None, "the names are on two pages");
    assert_eq!(
        report.fix.as_deref(),
        Some("use floor in place of flour; use floor in place of flor; use white in place of whit")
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
        validate(dark.bake()).expect_err("no lights"),
        BakeError::NoLights
    ));
}

#[test]
fn the_demo_reports_its_normal_maps() {
    let report = validate(fixtures().join("demo/demo-room.bake.json")).expect("the demo is sound");
    let normal_maps: Vec<_> = report
        .warnings
        .iter()
        .filter(|warning| warning.code == "ignored_normal_texture")
        .collect();
    assert_eq!(normal_maps.len(), 3, "{:?}", report.warnings);
    assert!(normal_maps.iter().all(|warning| !warning.nodes.is_empty()));
}
