//! The bake description's checks and its omitted-field defaults.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

use tandoor_core::bake::{
    BakeDescription, BakeError, DirectionSpec, Light, LightGroup, LightKind, LightMode, Page,
    SCHEMA_VERSION, SceneRef, Settings,
};
use tandoor_core::document::UnknownField;

fn point_light(name: &str) -> Light {
    Light {
        name: name.to_owned(),
        kind: LightKind::Point,
        group: None,
        mode: None,
        position: Some([0.0, 1.0, 0.0]),
        target: None,
        direction: None,
        color: [1.0, 1.0, 1.0],
        watts: 100.0,
        radius: 0.0,
        spot_size_deg: None,
        spot_blend: None,
        range: None,
        cast_shadows: true,
        area: None,
        width_direction: None,
    }
}

fn minimal() -> BakeDescription {
    BakeDescription {
        schema_version: SCHEMA_VERSION,
        scene: SceneRef {
            file: "demo.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: vec![Page {
            name: "demo".to_owned(),
            width: 256,
            height: 256,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: Default::default(),
            targets: vec!["floor".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        }],
        lights: vec![point_light("key")],
        groups: Vec::new(),
        direction: None,
        settings: Settings::default(),
        sources: BTreeMap::new(),

        materials: BTreeMap::new(),
    }
}

fn assert_problem(value: &BakeDescription, needle: &str) {
    let error = value.validate().expect_err("the description is invalid");
    let message = error.to_string();
    assert!(
        message.contains(needle),
        "{message:?} does not contain {needle:?}"
    );
}

#[test]
fn a_minimal_description_is_valid() {
    minimal().validate().expect("valid");
}

#[test]
fn the_schema_version_must_match() {
    let mut value = minimal();
    value.schema_version = SCHEMA_VERSION + 1;
    assert_problem(&value, "schemaVersion is 1, but this baker reads 0");
}

#[test]
fn the_scene_reference_must_be_usable() {
    let mut value = minimal();
    value.scene.file = "  ".to_owned();
    assert_problem(&value, "scene.file is empty");

    for factor in [0.0, -1.0, f32::NAN] {
        let mut value = minimal();
        value.scene.unit_scale = factor;
        assert_problem(&value, "scene.unitScale must be finite and above 0");
    }
}

#[test]
fn a_description_needs_a_page() {
    let mut value = minimal();
    value.pages.clear();
    assert_problem(&value, "pages is empty");
}

#[test]
fn light_names_and_group_names_are_unique() {
    let mut value = minimal();
    value.lights.push(point_light("key"));
    assert_problem(&value, "light name key is repeated");

    let mut value = minimal();
    value.groups = vec![
        LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::Indirect,
        },
        LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::DirectIndirect,
        },
    ];
    assert_problem(&value, "light group name bake is repeated");
}

#[test]
fn a_page_must_have_a_name_side_uv_set_and_targets() {
    let mut value = minimal();
    value.pages[0].name = " ".to_owned();
    assert_problem(&value, "a page has no name");

    let mut value = minimal();
    value.pages[0].height = 0;
    assert_problem(&value, "page demo has a zero side");

    let mut value = minimal();
    value.pages[0].width = 8192;
    assert_problem(&value, "page demo is larger than 4096 x 4096");

    let mut value = minimal();
    value.pages[0].uv_set = 2;
    assert_problem(&value, "page demo names uvSet 2, but only 0 and 1 exist");

    let mut value = minimal();
    value.pages[0].targets.clear();
    assert_problem(&value, "page demo has no targets");

    let mut value = minimal();
    value.pages[0].targets = vec![" ".to_owned()];
    assert_problem(&value, "page demo has an empty target name");
}

#[test]
fn a_page_side_may_be_4096_and_not_more() {
    let mut value = minimal();
    value.pages[0].width = 4096;
    value.pages[0].height = 4096;
    value.validate().expect("4096 is the limit, not above it");

    for (width, height) in [(4097, 4096), (4096, 4097)] {
        let mut value = minimal();
        value.pages[0].width = width;
        value.pages[0].height = height;
        assert_problem(&value, "page demo is larger than 4096 x 4096");
    }
}

#[test]
fn a_sampled_page_side_is_from_1_to_4096() {
    let mut value = minimal();
    value.pages[0].sampled_sizes = vec![1, 4096];
    value.validate().expect("the ends of the range are valid");

    for size in [0, 4097] {
        let mut value = minimal();
        value.pages[0].sampled_sizes = vec![size];
        assert_problem(
            &value,
            &format!("page demo has sampled size {size}, outside 1 to 4096"),
        );
    }
}

#[test]
fn a_light_must_have_a_valid_power_radius_and_group() {
    let mut value = minimal();
    value.lights[0].watts = -1.0;
    assert_problem(&value, "light key has an invalid power");

    let mut value = minimal();
    value.lights[0].watts = f32::INFINITY;
    assert_problem(&value, "light key has an invalid power");

    let mut value = minimal();
    value.lights[0].radius = -1.0;
    assert_problem(&value, "light key has an invalid radius");

    let mut value = minimal();
    value.lights[0].group = Some("missing".to_owned());
    assert_problem(
        &value,
        "light key names group missing, which is not declared",
    );
}

#[test]
fn a_light_must_name_the_position_or_direction_its_kind_reads() {
    for kind in [LightKind::Point, LightKind::Spot, LightKind::Area] {
        let mut value = minimal();
        value.lights[0].kind = kind;
        value.lights[0].position = None;
        assert_problem(&value, "light key has no position");
    }

    let mut value = minimal();
    value.lights[0].kind = LightKind::Sun;
    value.lights[0].direction = None;
    assert_problem(&value, "light key has no direction");
}

#[test]
fn a_spot_needs_a_cone_a_blend_and_a_target() {
    let mut value = minimal();
    value.lights[0].kind = LightKind::Spot;
    assert_problem(&value, "spot light key needs spotSizeDeg and spotBlend");
    assert_problem(&value, "spot light key has no target");

    // One missing field is enough to refuse the light.
    for (size, blend) in [(Some(30.0), None), (None, Some(0.2))] {
        let mut value = minimal();
        value.lights[0].kind = LightKind::Spot;
        value.lights[0].spot_size_deg = size;
        value.lights[0].spot_blend = blend;
        value.lights[0].target = Some([0.0, 0.0, 0.0]);
        assert_problem(&value, "spot light key needs spotSizeDeg and spotBlend");
    }

    let mut value = minimal();
    value.lights[0].kind = LightKind::Spot;
    value.lights[0].spot_size_deg = Some(30.0);
    value.lights[0].spot_blend = Some(0.2);
    value.lights[0].target = Some([0.0, 0.0, 0.0]);
    value.validate().expect("a complete spot is valid");
}

#[test]
fn an_area_light_needs_an_area() {
    let mut value = minimal();
    value.lights[0].kind = LightKind::Area;
    assert_problem(&value, "area light key has no area");
}

#[test]
fn a_direction_spec_must_name_lights_and_use_known_values() {
    let mut value = minimal();
    value.direction = Some(DirectionSpec {
        lights: Vec::new(),
        weighting: "luminance".to_owned(),
        size: Some(128),
        range_cut: true,
    });
    value
        .validate()
        .expect("an empty set derives from the page's rig");

    let mut value = minimal();
    value.direction = Some(DirectionSpec {
        lights: vec!["missing".to_owned()],
        weighting: "luminance".to_owned(),
        size: Some(128),
        range_cut: true,
    });
    assert_problem(
        &value,
        "direction names light missing, which is not declared",
    );

    let mut value = minimal();
    value.direction = Some(DirectionSpec {
        lights: vec!["key".to_owned()],
        weighting: "uniform".to_owned(),
        size: Some(128),
        range_cut: true,
    });
    assert_problem(
        &value,
        "direction.weighting uniform is not known; use luminance",
    );

    for size in [1, 4096] {
        let mut value = minimal();
        value.direction = Some(DirectionSpec {
            lights: vec!["key".to_owned()],
            weighting: "luminance".to_owned(),
            size: Some(size),
            range_cut: true,
        });
        value
            .validate()
            .expect("the ends of the size range are valid");
    }

    for size in [0, 4097] {
        let mut value = minimal();
        value.direction = Some(DirectionSpec {
            lights: vec!["key".to_owned()],
            weighting: "luminance".to_owned(),
            size: Some(size),
            range_cut: true,
        });
        assert_problem(&value, "direction.size must be from 1 to 4096");
    }
}

#[test]
fn the_tracing_settings_must_be_sane() {
    let mut value = minimal();
    value.settings.samples = 0;
    assert_problem(&value, "settings.samples must be above 0");

    let mut value = minimal();
    value.settings.bounces = 2;
    value.settings.diffuse_bounces = 2;
    value.settings.glossy_bounces = 2;
    value.validate().expect("equal bounce counts are allowed");

    let mut value = minimal();
    value.settings.bounces = 2;
    value.settings.diffuse_bounces = 3;
    value.settings.glossy_bounces = 2;
    assert_problem(&value, "settings.diffuseBounces is above settings.bounces");

    let mut value = minimal();
    value.settings.bounces = 2;
    value.settings.diffuse_bounces = 2;
    value.settings.glossy_bounces = 3;
    assert_problem(&value, "settings.glossyBounces is above settings.bounces");

    for clamp in [0.0, 1.0] {
        let mut value = minimal();
        value.settings.indirect_clamp = clamp;
        value.validate().expect("a clamp at or above zero is valid");
    }
    for clamp in [-1.0, f32::NAN, f32::INFINITY] {
        let mut value = minimal();
        value.settings.indirect_clamp = clamp;
        assert_problem(
            &value,
            "settings.indirectClamp must be finite and 0 or more",
        );
    }

    for gain in [0.0, 1.0] {
        let mut value = minimal();
        value.settings.gain = gain;
        value.validate().expect("a gain at or above zero is valid");
    }
    for gain in [-1.0, f32::NAN, f32::INFINITY] {
        let mut value = minimal();
        value.settings.gain = gain;
        assert_problem(&value, "settings.gain must be finite and 0 or more");
    }
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn temp_path(tag: &str) -> std::path::PathBuf {
    let count = COUNTER.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "tandoor-validation-{tag}-{}-{count}.json",
        std::process::id()
    ))
}

#[test]
fn load_names_the_file_it_cannot_read_or_parse() {
    let missing = temp_path("missing");
    let error = BakeDescription::load(&missing).expect_err("a missing file");
    assert!(matches!(error, BakeError::Read { .. }));

    let malformed = temp_path("malformed");
    std::fs::write(&malformed, "{ not a description").expect("write");
    let error = BakeDescription::load(&malformed).expect_err("malformed JSON");
    let _ = std::fs::remove_file(&malformed);
    match error {
        BakeError::Parse { path, .. } => {
            assert!(path.ends_with(&format!("{}", malformed.display())))
        }
        other => panic!("expected a parse error, got {other:?}"),
    }
}

#[test]
fn a_page_may_name_only_declared_groups_once() {
    let mut value = minimal();
    value.groups = vec![LightGroup {
        name: "room".to_owned(),
        mode: LightMode::Indirect,
    }];
    value.pages[0].light_groups = vec!["room".to_owned()];
    value.validate().expect("a declared group is valid");

    let mut value = minimal();
    value.groups = vec![LightGroup {
        name: "room".to_owned(),
        mode: LightMode::Indirect,
    }];
    value.pages[0].light_groups = vec!["missing".to_owned()];
    assert_problem(
        &value,
        "page demo names group missing, which is not declared",
    );

    let mut value = minimal();
    value.groups = vec![LightGroup {
        name: "room".to_owned(),
        mode: LightMode::Indirect,
    }];
    value.pages[0].light_groups = vec!["room".to_owned(), "room".to_owned()];
    assert_problem(&value, "page demo names group room twice");

    let mut value = minimal();
    value.groups = vec![LightGroup {
        name: "room".to_owned(),
        mode: LightMode::Indirect,
    }];
    value.pages[0].light_groups = vec![" ".to_owned()];
    assert_problem(&value, "page demo has an empty light group name");
}

#[test]
fn empty_names_are_refused_in_every_name_field() {
    let mut value = minimal();
    value.lights[0].name = " ".to_owned();
    assert_problem(&value, "light 0 has an empty name");

    let mut value = minimal();
    value.groups = vec![LightGroup {
        name: " ".to_owned(),
        mode: LightMode::Indirect,
    }];
    assert_problem(&value, "light group 0 has an empty name");

    let mut value = minimal();
    value.groups = vec![LightGroup {
        name: "room".to_owned(),
        mode: LightMode::Indirect,
    }];
    value.lights[0].group = Some(" ".to_owned());
    assert_problem(&value, "light key has an empty group name");

    let mut value = minimal();
    value.pages[0].blockers = vec![" ".to_owned()];
    assert_problem(&value, "page demo has an empty blocker name");

    let mut value = minimal();
    value.pages[0].no_shadow_cast = vec![" ".to_owned()];
    assert_problem(&value, "page demo has an empty no-shadow-cast name");

    let mut value = minimal();
    value.direction = Some(DirectionSpec {
        lights: vec![" ".to_owned()],
        weighting: "luminance".to_owned(),
        size: Some(128),
        range_cut: true,
    });
    assert_problem(&value, "direction has an empty light name");
}

#[test]
fn a_light_mode_must_agree_with_its_group() {
    let mut value = minimal();
    value.groups = vec![LightGroup {
        name: "room".to_owned(),
        mode: LightMode::Indirect,
    }];
    value.lights[0].group = Some("room".to_owned());
    value.lights[0].mode = Some(LightMode::DirectIndirect);
    assert_problem(
        &value,
        "light key has mode direct-indirect, but group room is indirect",
    );

    value.lights[0].mode = Some(LightMode::Indirect);
    value
        .validate()
        .expect("a light that agrees with its group is valid");
}

#[test]
fn omitted_fields_take_their_defaults() {
    let document = serde_json::json!({
        "schemaVersion": 0,
        "scene": { "file": "demo.glb" },
        "pages": [{
            "name": "demo",
            "width": 8,
            "height": 8,
            "targets": ["floor"]
        }],
        "lights": [{
            "name": "key",
            "kind": "point",
            "watts": 100.0,
            "position": [0.0, 1.0, 0.0]
        }],
        "direction": { "lights": ["key"] },
        "settings": {}
    });
    let value: BakeDescription = serde_json::from_value(document).expect("the defaults apply");
    value
        .validate()
        .expect("the defaulted description is valid");

    assert_eq!(value.scene.unit_scale, 1.0);
    assert_eq!(value.pages[0].uv_set, 1);
    assert!(value.pages[0].light_groups.is_empty());
    assert!(value.pages[0].placement.is_none());
    assert!(value.lights[0].cast_shadows);
    assert_eq!(value.lights[0].color, [1.0, 1.0, 1.0]);
    let direction = value.direction.as_ref().expect("a direction spec");
    assert_eq!(direction.weighting, "luminance");
    assert_eq!(direction.size, None, "omitted uses half the shipped side");
    assert_eq!(direction.resolved_size(2048), 1024);
    assert!(direction.range_cut, "range cuts on by default");
    assert_eq!(value.settings.samples, 1024);
    assert_eq!(value.settings.bounces, 10);
    assert_eq!(value.settings.diffuse_bounces, 8);
    assert_eq!(value.settings.glossy_bounces, 0, "the one-specular mode");
    assert!(value.settings.specular_transport, "the caustics-on default");
    assert_eq!(
        value.settings.indirect_clamp, 0.0,
        "the clamp is off by default"
    );
    assert_eq!(value.settings.seed, 0);
    assert_eq!(value.settings.gain, 1.0);
    assert_eq!(value.settings.max_outside_chart_share, 0.01);
    assert_eq!(value.settings.footprint_ring_texels, 8);
    assert_eq!(value.settings.footprint_loaded_size, 2048);
    assert_eq!(value.settings.footprint_epsilon, 0.000002);
    assert_eq!(value.settings.footprint_target_epsilon, 0.001);
}

#[test]
fn the_glossy_bounce_count_round_trips() {
    let settings: Settings =
        serde_json::from_value(serde_json::json!({})).expect("the omitted setting defaults");
    assert_eq!(
        settings.glossy_bounces, 0,
        "the default is the one-specular mode"
    );

    let settings: Settings = serde_json::from_value(serde_json::json!({ "glossyBounces": 3 }))
        .expect("the camel-case setting");
    assert_eq!(settings.glossy_bounces, 3);

    let text = serde_json::to_string(&settings).expect("the settings serialize");
    assert!(text.contains("\"glossyBounces\":3"), "{text}");
    let back: Settings = serde_json::from_str(&text).expect("the settings parse again");
    assert_eq!(back.glossy_bounces, 3);
}

#[test]
fn the_specular_transport_switch_round_trips() {
    let settings: Settings =
        serde_json::from_value(serde_json::json!({})).expect("the omitted setting defaults");
    assert!(
        settings.specular_transport,
        "the default carries the caustics-on reflection"
    );

    let settings: Settings =
        serde_json::from_value(serde_json::json!({ "specularTransport": false }))
            .expect("the camel-case setting");
    assert!(!settings.specular_transport);

    let text = serde_json::to_string(&settings).expect("the settings serialize");
    assert!(text.contains("\"specularTransport\":false"), "{text}");
    let back: Settings = serde_json::from_str(&text).expect("the settings parse again");
    assert!(!back.specular_transport);
}

#[test]
fn a_target_stores_its_light_without_its_alpha_by_default() {
    let settings: Settings =
        serde_json::from_value(serde_json::json!({})).expect("the omitted setting defaults");
    assert!(!settings.premultiply_alpha);
    assert!(!Settings::default().premultiply_alpha);

    let settings: Settings =
        serde_json::from_value(serde_json::json!({ "premultiplyAlpha": true }))
            .expect("the camel-case setting");
    assert!(settings.premultiply_alpha);
    let written = serde_json::to_value(&settings).expect("the settings serialize");
    assert_eq!(written["premultiplyAlpha"], true);
}

#[test]
fn an_unknown_setting_is_refused() {
    let document = serde_json::json!({
        "schemaVersion": 0,
        "scene": { "file": "demo.glb" },
        "pages": [{
            "name": "demo",
            "width": 8,
            "height": 8,
            "targets": ["floor"]
        }],
        "settings": { "footprintRingTexel": 8 }
    });
    let error = serde_json::from_value::<BakeDescription>(document)
        .expect_err("a misspelled setting must not pass");
    assert!(error.to_string().contains("unknown field"), "{error}");
}

#[test]
fn an_unknown_scene_field_is_refused() {
    let document = serde_json::json!({
        "schemaVersion": 0,
        "scene": { "file": "demo.glb", "unitScaled": 2.0 },
        "pages": [{
            "name": "demo",
            "width": 8,
            "height": 8,
            "targets": ["floor"]
        }]
    });
    let error = serde_json::from_value::<BakeDescription>(document)
        .expect_err("a misspelled scene field must not pass");
    assert!(error.to_string().contains("unknown field"), "{error}");
}

#[test]
fn the_scene_unit_scale_reads_its_camel_case_key() {
    let document = serde_json::json!({
        "schemaVersion": 0,
        "scene": { "file": "demo.glb", "unitScale": 2.5 },
        "pages": [{
            "name": "demo",
            "width": 8,
            "height": 8,
            "targets": ["floor"]
        }]
    });
    let value: BakeDescription = serde_json::from_value(document).expect("the scene unit scale");
    assert_eq!(value.scene.unit_scale, 2.5);
}

/// What reading the minimal description gives after an edit of its JSON.
fn read_edited(
    tag: &str,
    edit: impl FnOnce(&mut serde_json::Value),
) -> Result<(BakeDescription, Vec<UnknownField>), BakeError> {
    let mut document = serde_json::to_value(minimal()).expect("the description as JSON");
    edit(&mut document);
    let path = temp_path(tag);
    std::fs::write(&path, document.to_string()).expect("write the description");
    let result = BakeDescription::read(&path);
    let _ = std::fs::remove_file(&path);
    result
}

#[test]
fn an_unknown_member_is_listed_and_does_not_stop_a_read() {
    let (value, unknown) = read_edited("unknown", |document| {
        document["$schema"] = serde_json::json!("bake-description.schema.json");
        document["note"] = serde_json::json!("kept by a pipeline");
        document["lights"][0]["spotSize"] = serde_json::json!(8);
    })
    .expect("an unknown member is no error");
    assert_eq!(value.schema_version, 0);
    let named: Vec<String> = unknown.iter().map(ToString::to_string).collect();
    assert_eq!(
        named,
        ["unknown field lights[0].spotSize", "unknown field note"]
    );
}

#[test]
fn a_rejected_description_names_its_unknown_members() {
    let error = read_edited("invalid", |document| {
        let members = document.as_object_mut().expect("the document");
        let pages = members.remove("pages").expect("the pages");
        members.insert("page".to_owned(), pages);
    })
    .expect_err("the description has no pages");
    let text = error.to_string();
    assert!(
        text.ends_with("; it also holds unknown field page (did you mean pages?)"),
        "{text}"
    );
}

#[test]
fn a_rejected_description_without_unknown_members_gives_its_fault_alone() {
    let error = read_edited("rejected", |document| {
        document["settings"]["samples"] = serde_json::json!(0);
    })
    .expect_err("a bake needs a sample");
    assert_eq!(
        error.to_string(),
        "invalid bake description: settings.samples must be above 0"
    );
}

#[test]
fn a_closed_object_names_its_misspelt_field_and_the_nearest_one() {
    type Pick = fn(&mut serde_json::Value) -> &mut serde_json::Value;
    let cases: [(Pick, &str, &str); 4] = [
        (|document| &mut document["scene"], "unitScale", "unitScal"),
        (|document| &mut document["pages"][0], "targets", "target"),
        (|document| &mut document["settings"], "samples", "sample"),
        (
            |document| &mut document["materials"]["oak"],
            "roughness",
            "roughnes",
        ),
    ];
    for (pick, name, typo) in cases {
        let error = read_edited(typo, |document| {
            document["materials"] = serde_json::json!({ "oak": { "roughness": 0.5 } });
            let members = pick(document).as_object_mut().expect("an object");
            let value = members.remove(name).expect("the member");
            members.insert(typo.to_owned(), value);
        })
        .expect_err("a misspelt member must not pass");
        assert!(matches!(error, BakeError::Parse { .. }), "{error:?}");
        let text = error.to_string();
        assert!(
            text.contains(&format!("unknown field `{typo}`"))
                && text.ends_with(&format!("(did you mean {name}?)")),
            "{typo}: {text}"
        );
    }
    let error = read_edited("variant", |document| {
        document["lights"][0]["kind"] = serde_json::json!("spott");
    })
    .expect_err("an unknown kind");
    assert!(
        error.to_string().ends_with("(did you mean spot?)"),
        "{error}"
    );
}

#[test]
fn a_missing_required_member_names_the_misspelt_one() {
    let error = read_edited("missing", |document| {
        let light = document["lights"][0].as_object_mut().expect("the light");
        let watts = light.remove("watts").expect("the power");
        light.insert("wats".to_owned(), watts);
    })
    .expect_err("the light has no power");
    assert!(matches!(error, BakeError::Parse { .. }), "{error:?}");
    let text = error.to_string();
    assert!(text.contains("missing field `watts`"), "{text}");
    assert!(
        text.ends_with("(did you mean watts in place of wats?)"),
        "{text}"
    );
}

/// A committed description of the public demo, which its own script writes.
#[test]
fn the_sites_descriptions_still_parse() {
    let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/public/demo");
    let (_, unknown) =
        BakeDescription::read(demo.join("site-night.bake.json")).expect("the night description");
    let paths: Vec<&str> = unknown.iter().map(|field| field.path.as_str()).collect();
    assert_eq!(paths, ["nightPageNote"]);
    let (_, unknown) =
        BakeDescription::read(demo.join("site.bake.json")).expect("the day description");
    assert_eq!(unknown, []);
}

#[test]
fn the_schema_closes_the_scene_object() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas/bake-description.schema.json");
    let text = std::fs::read_to_string(path).expect("the schema file");
    let schema: serde_json::Value = serde_json::from_str(&text).expect("the schema JSON");
    assert_eq!(
        schema["properties"]["scene"]["additionalProperties"],
        serde_json::json!(false),
        "the scene object must deny unknown fields like the page and settings"
    );
}

#[test]
fn the_schema_closes_the_objects_that_the_reader_closes() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas/bake-description.schema.json");
    let text = std::fs::read_to_string(path).expect("the schema file");
    let schema: serde_json::Value = serde_json::from_str(&text).expect("the schema JSON");
    assert_eq!(schema["additionalProperties"], serde_json::json!(true));
    assert_eq!(schema["properties"]["$schema"]["type"], "string");
    for (name, object) in schema["$defs"].as_object().expect("the definitions") {
        if object.get("properties").is_some() {
            let closed = ["page", "materialOverride", "settings"].contains(&name.as_str());
            assert_eq!(
                object["additionalProperties"],
                serde_json::json!(!closed),
                "{name}"
            );
        }
    }
}

#[test]
fn an_undeclared_name_suggests_the_declared_one() {
    let mut value = minimal();
    value.groups = vec![LightGroup {
        name: "room".to_owned(),
        mode: LightMode::Indirect,
    }];
    value.pages[0].light_groups = vec!["rooom".to_owned()];
    value.lights[0].group = Some("rooms".to_owned());
    value.direction = Some(DirectionSpec {
        lights: vec!["Key".to_owned()],
        weighting: "luminance".to_owned(),
        size: None,
        range_cut: true,
    });
    for needle in [
        "page demo names group rooom, which is not declared (did you mean room?)",
        "light key names group rooms, which is not declared (did you mean room?)",
        "direction names light Key, which is not declared (did you mean key?)",
    ] {
        assert_problem(&value, needle);
    }
}

#[test]
fn page_names_are_unique() {
    let mut value = minimal();
    value.pages.push(value.pages[0].clone());
    assert_problem(&value, "page name demo is repeated");
}

#[test]
fn the_footprint_rule_settings_stay_in_range() {
    let mut value = minimal();

    value.settings.footprint_ring_texels = 4096;
    value
        .validate()
        .expect("a ring as wide as the loaded map is valid");
    value.settings.footprint_ring_texels = 4097;
    assert_problem(&value, "settings.footprintRingTexels");
    value.settings.footprint_ring_texels = 8;

    value.settings.footprint_loaded_size = 1;
    value.validate().expect("a one-texel map is valid");
    value.settings.footprint_loaded_size = 0;
    assert_problem(&value, "settings.footprintLoadedSize");
    value.settings.footprint_loaded_size = 4097;
    assert_problem(&value, "settings.footprintLoadedSize");
    value.settings.footprint_loaded_size = 2048;

    value.settings.footprint_epsilon = 0.0;
    value.validate().expect("a zero epsilon is valid");
    value.settings.footprint_epsilon = 1.0;
    value.validate().expect("a whole-share epsilon is valid");
    value.settings.footprint_epsilon = 1.5;
    assert_problem(&value, "settings.footprintEpsilon");
    value.settings.footprint_epsilon = -0.1;
    assert_problem(&value, "settings.footprintEpsilon");
    value.settings.footprint_epsilon = f64::NAN;
    assert_problem(&value, "settings.footprintEpsilon");

    value.settings.footprint_epsilon = 0.000002;
    value.settings.footprint_target_epsilon = 0.0;
    value.validate().expect("a zero target epsilon is valid");
    value.settings.footprint_target_epsilon = 1.0;
    value
        .validate()
        .expect("a whole-share target epsilon is valid");
    value.settings.footprint_target_epsilon = 1.5;
    assert_problem(&value, "settings.footprintTargetEpsilon");
    value.settings.footprint_target_epsilon = -0.1;
    assert_problem(&value, "settings.footprintTargetEpsilon");
    value.settings.footprint_target_epsilon = f64::NAN;
    assert_problem(&value, "settings.footprintTargetEpsilon");
}

#[test]
fn a_non_square_page_is_refused() {
    let mut value = minimal();
    value.pages[0].width = 256;
    value.pages[0].height = 512;
    assert_problem(&value, "page demo must be square");

    value.pages[0].width = 256;
    value.pages[0].height = 256;
    value.validate().expect("a square page is valid");
}

#[test]
fn the_sample_and_bounce_counts_stay_inside_a_footprint_counter() {
    let mut value = minimal();
    value.settings.samples = 1024;
    value.settings.bounces = 8;
    value.settings.diffuse_bounces = 8;
    value.settings.glossy_bounces = 8;
    value
        .validate()
        .expect("a production setting fits one counter");

    value.settings.samples = u32::MAX;
    assert_problem(&value, "32-bit footprint counter");
}

#[test]
fn the_outside_chart_limit_lies_in_the_unit_interval() {
    let mut value = minimal();
    assert_eq!(value.settings.max_outside_chart_share, 0.01);

    value.settings.max_outside_chart_share = 0.0;
    value
        .validate()
        .expect("a zero limit refuses every outside hit");

    value.settings.max_outside_chart_share = 1.0;
    value.validate().expect("a whole-scene limit is valid");

    value.settings.max_outside_chart_share = 1.5;
    assert_problem(&value, "settings.maxOutsideChartShare");

    value.settings.max_outside_chart_share = -0.1;
    assert_problem(&value, "settings.maxOutsideChartShare");

    value.settings.max_outside_chart_share = f32::NAN;
    assert_problem(&value, "settings.maxOutsideChartShare");
}

#[test]
fn a_page_placement_must_be_a_uniformly_scaled_rotation() {
    let mut value = minimal();
    value.pages[0].placement = Some([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    value.validate().expect("the identity placement");

    // A quarter turn about z, a uniform scale of two and a translation.
    value.pages[0].placement = Some([
        [0.0, -2.0, 0.0, 5.0],
        [2.0, 0.0, 0.0, -3.0],
        [0.0, 0.0, 2.0, 7.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    value
        .validate()
        .expect("a rigid placement with a uniform scale");

    value.pages[0].placement = Some([
        [1.0, 0.1, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    assert_problem(&value, "page demo placement contains shear");

    value.pages[0].placement = Some([
        [2.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    assert_problem(
        &value,
        "page demo placement changes the scale differently along its axes",
    );

    value.pages[0].placement = Some([
        [-1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    assert_problem(&value, "page demo placement is a reflection");

    value.pages[0].placement = Some([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, f32::NAN],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    assert_problem(&value, "page demo placement has a value that is not finite");

    value.pages[0].placement = Some([
        [0.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    assert_problem(&value, "page demo placement has a zero or near-zero scale");

    value.pages[0].placement = Some([
        [2.0e19, 0.0, 0.0, 0.0],
        [0.0, 2.0e19, 0.0, 0.0],
        [0.0, 0.0, 2.0e19, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    assert_problem(
        &value,
        "page demo placement has a scale so large that its squared column length overflows a 32-bit float",
    );
}

fn panel(width_direction: [f32; 3]) -> BakeDescription {
    let mut value = minimal();
    value.lights = vec![Light {
        kind: LightKind::Area,
        area: Some([1.2, 0.4]),
        width_direction: Some(width_direction),
        ..point_light("panel")
    }];
    value
}

#[test]
fn an_area_light_states_which_way_its_width_runs() {
    for width in [[1.0, 0.0, 0.0], [0.0, 0.0, -30.0], [0.1, -1.0, 0.0]] {
        panel(width).validate().expect("a width across the lamp");
    }
    assert_problem(&panel([f32::NAN, 0.0, 0.0]), "a non-finite widthDirection");
    assert_problem(&panel([0.0; 3]), "a widthDirection of no length");
    // A lamp without a direction points down.
    for width in [[0.0, -1.0, 0.0], [0.0, 2.0, 0.0], [1e-3, -1.0, 0.0]] {
        assert_problem(&panel(width), "a widthDirection along its direction");
    }
    let mut value = panel([1.0, 0.0, 0.0]);
    value.lights[0].direction = Some([-3.0, 0.0, 0.0]);
    assert_problem(&value, "a widthDirection along its direction");
}

#[test]
fn only_an_area_light_takes_a_width_direction() {
    let mut value = minimal();
    value.lights[0].width_direction = Some([1.0, 0.0, 0.0]);
    assert_problem(&value, "which only an area light takes");
}

#[test]
fn the_width_direction_keeps_its_name_in_the_file() {
    let written = serde_json::to_value(panel([0.0, 0.0, 1.0])).expect("write");
    assert_eq!(
        written["lights"][0]["widthDirection"],
        serde_json::json!([0.0, 0.0, 1.0])
    );
    let read: BakeDescription = serde_json::from_value(written).expect("read");
    assert_eq!(read.lights[0].width_direction, Some([0.0, 0.0, 1.0]));
    let plain = serde_json::to_value(minimal()).expect("write");
    assert!(plain["lights"][0].get("widthDirection").is_none());
}
