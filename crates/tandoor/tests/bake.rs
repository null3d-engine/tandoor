//! The public bake operation: option checks, cancellation, progress and traces.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use tandoor::{
    BakeError, BakeOptions, CancellationToken, DiagnosticOptions, DirectionOutput, FootprintStatus,
    OutputTarget, PageCheck, PageSelection, Progress, RowRange, TraceMode, bake, devices,
};
use tandoor_core::bake::{BakeDescription, DirectionSpec, LightGroup, LightMode, MaterialOverride};
use tandoor_core::scene::Scene;

fn demo_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo")
}

fn description_path() -> PathBuf {
    demo_dir().join("demo-room.bake.json")
}

fn options() -> BakeOptions {
    BakeOptions {
        scene: demo_dir().join("demo-room.glb"),
        bake: description_path(),
        page: PageSelection::Index(0),
        shipped_size: Some(2048),
        sampled_sizes: Vec::new(),
        samples: Some(1),
        software: false,
        output: None,
        force: false,
        max_outside_chart_share: None,
        direction: tandoor::DirectionOutput::Description,
        footprint_distance: None,
        diagnostics: None,
        rows: None,
    }
}

fn temp_json(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    std::env::temp_dir().join(format!(
        "tandoor-facade-{tag}-{}-{}.json",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ))
}

fn write_description(description: &BakeDescription, tag: &str) -> PathBuf {
    let path = temp_json(tag);
    std::fs::write(&path, serde_json::to_string(description).expect("json")).expect("write");
    path
}

/// A copy of the demo description with a small page, so a test traces quickly.
fn small_description() -> PathBuf {
    let mut description = BakeDescription::load(description_path()).expect("bake");
    description.pages[0].width = 512;
    description.pages[0].height = 512;
    description.scene.file = demo_dir().join("demo-room.glb").display().to_string();
    description
        .sources
        .insert("fixture".to_owned(), "fixture-hash".to_owned());
    write_description(&description, "small")
}

fn ray_query_available() -> bool {
    devices().iter().any(|device| device.ray_query)
}

fn analytic_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/analytic")
}

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tandoor-facade-dir-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).expect("temp folder");
    dir
}

/// A copy of the demo scene with the specular share removed from every
/// material, keeping the diffuse albedo that the diffuse-only mode sees.
///
/// A dielectric keeps its base colour, which is its full diffuse albedo when
/// no specular share is present. A metal has no diffuse albedo, and the exact
/// F82 conductor Fresnel still reflects at grazing with a black F0, so its
/// base colour is black and its metallic factor is zero. A metallic-roughness
/// texture is allowed only on a fully metal material, where the black base
/// colour and zero metallic factor remove the diffuse share and both lobes; a
/// textured dielectric could vary its metalness in a way that the material
/// factors alone do not describe.
fn specular_free_demo_scene(tag: &str) -> PathBuf {
    let description = BakeDescription::load(description_path()).expect("bake");
    let loaded = Scene::load(demo_dir().join("demo-room.glb"), &description.pages[0])
        .expect("the demo scene");
    let bytes = std::fs::read(demo_dir().join("demo-room.glb")).expect("the demo glb");
    assert_eq!(&bytes[0..4], b"glTF", "a binary glTF");
    let json_length = u32::from_le_bytes(bytes[12..16].try_into().expect("json length")) as usize;
    assert_eq!(&bytes[16..20], b"JSON");
    let mut value: serde_json::Value =
        serde_json::from_slice(&bytes[20..20 + json_length]).expect("the glb json");
    let used = value["extensionsUsed"]
        .as_array_mut()
        .expect("extensionsUsed");
    if !used.iter().any(|name| name == "KHR_materials_specular") {
        used.push(serde_json::json!("KHR_materials_specular"));
    }
    for (material_index, material) in value["materials"]
        .as_array_mut()
        .expect("materials")
        .iter_mut()
        .enumerate()
    {
        let object = material.as_object_mut().expect("a material");
        let name = object
            .get("name")
            .and_then(|name| name.as_str())
            .unwrap_or("material");
        let parameters = object
            .get("pbrMetallicRoughness")
            .and_then(|parameters| parameters.as_object());
        let metallic = parameters
            .and_then(|parameters| parameters.get("metallicFactor"))
            .and_then(|factor| factor.as_f64())
            .unwrap_or(1.0);
        if parameters
            .and_then(|parameters| parameters.get("metallicRoughnessTexture"))
            .is_some()
        {
            let texture = loaded.materials[material_index]
                .metallic_roughness_texture
                .expect("the loaded metallic-roughness texture");
            let image = &loaded.images[texture.image as usize];
            let metallic_texels_one = image
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|texel| texel[2] == u8::MAX);
            assert!(
                metallic >= 1.0 && metallic_texels_one,
                "material `{name}` has a metallic-roughness texture and is not fully metal \
                 (metallic factor {metallic}, every metallic texel is one: {metallic_texels_one}); \
                 the specular-free scene reads factors only and needs a textured \
                 metallic-roughness material to be fully metal so its diffuse albedo is zero"
            );
        }
        if metallic >= 0.5 {
            let parameters = object
                .entry("pbrMetallicRoughness")
                .or_insert_with(|| serde_json::json!({}));
            parameters["baseColorFactor"] = serde_json::json!([0.0, 0.0, 0.0, 1.0]);
            parameters["metallicFactor"] = serde_json::json!(0.0);
        }
        // The diffuse-only proof compares a specular-free copy of the demo
        // scene: clear every non-diffuse closure extension and emission so the
        // copy keeps only the base colour and opacity.
        if let Some(extensions) = object
            .get_mut("extensions")
            .and_then(|value| value.as_object_mut())
        {
            for key in [
                "KHR_materials_transmission",
                "KHR_materials_clearcoat",
                "KHR_materials_sheen",
                "KHR_materials_emissive_strength",
                "KHR_materials_iridescence",
                "KHR_materials_anisotropy",
                "KHR_materials_dispersion",
            ] {
                extensions.remove(key);
            }
        }
        let extensions = object
            .entry("extensions")
            .or_insert_with(|| serde_json::json!({}));
        extensions["KHR_materials_specular"] = serde_json::json!({ "specularFactor": 0.0 });
        object.insert(
            "emissiveFactor".to_owned(),
            serde_json::json!([0.0, 0.0, 0.0]),
        );
    }
    let mut json = serde_json::to_vec(&value).expect("the glb json");
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let bin = &bytes[20 + json_length..];
    let mut out = Vec::with_capacity(20 + json.len() + bin.len());
    out.extend_from_slice(&bytes[0..12]);
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json);
    out.extend_from_slice(bin);
    let total = out.len() as u32;
    out[8..12].copy_from_slice(&total.to_le_bytes());
    let path = temp_dir(tag).join("demo-room-specular-free.glb");
    std::fs::write(&path, out).expect("write the glb");
    path
}

/// A copy of the analytic glTF whose only node is scaled. The unit scale
/// multiplies the mesh again, so a half-size copy at unit scale 2 bakes the
/// same world as the untouched copy at unit scale 1.
fn scaled_analytic_scene(scale: f32, tag: &str) -> PathBuf {
    let dir = temp_dir(tag);
    let text = std::fs::read_to_string(analytic_dir().join("analytic.gltf")).expect("gltf");
    let mut value: serde_json::Value = serde_json::from_str(&text).expect("gltf json");
    value["nodes"][0]["scale"] = serde_json::json!([scale, scale, scale]);
    std::fs::write(
        dir.join("analytic.gltf"),
        serde_json::to_string(&value).expect("gltf json"),
    )
    .expect("write gltf");
    std::fs::copy(
        analytic_dir().join("analytic.bin"),
        dir.join("analytic.bin"),
    )
    .expect("copy bin");
    dir.join("analytic.gltf")
}

fn scaled_description(scene: &std::path::Path, unit_scale: f32, divide: f32, tag: &str) -> PathBuf {
    let mut description =
        BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("bake");
    description.scene.file = scene.display().to_string();
    description.scene.unit_scale = unit_scale;
    description.pages[0].width = 32;
    description.pages[0].height = 32;
    description.settings.samples = 1;
    description.settings.bounces = 0;
    description.settings.diffuse_bounces = 0;
    description.settings.glossy_bounces = 0;
    description.settings.indirect_clamp = 0.0;
    let light = &mut description.lights[0];
    light.position = Some([0.8 / divide, 1.5 / divide, 0.8 / divide]);
    light.radius = 0.1 / divide;
    light.range = Some(4.0 / divide);
    write_description(&description, tag)
}

fn scale_options(
    scene: &std::path::Path,
    bake: &std::path::Path,
    output: &std::path::Path,
) -> BakeOptions {
    BakeOptions {
        scene: scene.to_path_buf(),
        bake: bake.to_path_buf(),
        page: PageSelection::Index(0),
        shipped_size: Some(32),
        sampled_sizes: vec![32],
        samples: Some(1),
        software: true,
        output: Some(OutputTarget::Folder(output.to_path_buf())),
        force: false,
        max_outside_chart_share: None,
        direction: tandoor::DirectionOutput::Description,
        footprint_distance: None,
        diagnostics: None,
        rows: None,
    }
}

fn read_radiance(path: &std::path::Path, width: usize, height: usize) -> Vec<[f32; 3]> {
    use exr::prelude::{ReadChannels, ReadLayers, ReadSpecificChannel};

    let image = exr::prelude::read()
        .no_deep_data()
        .largest_resolution_level()
        .specific_channels()
        .required("R")
        .required("G")
        .required("B")
        .collect_pixels(
            |resolution, _| vec![vec![[0.0_f32; 3]; resolution.width()]; resolution.height()],
            |pixels, position, (red, green, blue): (f32, f32, f32)| {
                pixels[position.y()][position.x()] = [red, green, blue];
            },
        )
        .all_layers()
        .all_attributes()
        .from_file(path)
        .expect("read the radiance");
    let layer = image.layer_data.first().expect("one layer");
    let mut values = Vec::with_capacity(width * height);
    for row in layer.channel_data.pixels.iter().take(height) {
        for pixel in row.iter().take(width) {
            values.push(*pixel);
        }
    }
    values
}

#[test]
fn zero_samples_is_refused() {
    let mut options = options();
    options.samples = Some(0);
    let mut progress = |_: Progress| {};
    let result = bake(&options, &CancellationToken::new(), &mut progress);
    assert!(matches!(result, Err(BakeError::ZeroSamples)));
}

#[test]
fn a_direction_choice_without_a_request_is_refused() {
    // The description carries the light set, so asking for a direction map on
    // one that has none is a named error before the device opens.
    let path = small_description();
    let mut options = options();
    options.bake = path.clone();
    options.direction = tandoor::DirectionOutput::Default;

    let result = bake(&options, &CancellationToken::new(), |_| {});
    assert!(matches!(result, Err(BakeError::NoDirectionSpec)));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_zero_size_is_refused() {
    let mut options = options();
    options.shipped_size = Some(0);
    let result = bake(&options, &CancellationToken::new(), |_| {});
    assert!(matches!(
        result,
        Err(BakeError::InvalidSize {
            field: "the shipped size"
        })
    ));

    options.shipped_size = Some(2048);
    options.sampled_sizes = vec![0];
    let result = bake(&options, &CancellationToken::new(), |_| {});
    assert!(matches!(
        result,
        Err(BakeError::InvalidSize {
            field: "a sampled size"
        })
    ));
}

#[test]
fn a_row_range_must_be_non_empty_and_fit_the_page() {
    let mut options = options();
    options.rows = Some(RowRange { start: 5, end: 5 });
    let error = bake(&options, &CancellationToken::new(), |_| {}).expect_err("an empty range");
    assert!(matches!(error, BakeError::InvalidRows { .. }), "{error}");

    options.rows = Some(RowRange {
        start: 0,
        end: 2049,
    });
    let error = bake(&options, &CancellationToken::new(), |_| {}).expect_err("past the page");
    assert!(
        matches!(
            error,
            BakeError::RowsOutOfRange {
                height: 2048,
                start: 0,
                end: 2049,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn a_missing_page_is_refused() {
    let mut options = options();
    options.page = PageSelection::Index(99);
    let mut progress = |_: Progress| {};
    let result = bake(&options, &CancellationToken::new(), &mut progress);
    assert!(matches!(
        result,
        Err(BakeError::PageOutOfRange { index: 99, .. })
    ));
}

#[test]
fn a_cancelled_token_stops_before_the_gpu() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let mut progress = |_: Progress| {};
    let result = bake(&options(), &cancel, &mut progress);
    assert!(matches!(result, Err(BakeError::Cancelled)));
}

/// The demo description with its one emissive surface switched off.
fn description_without_emission() -> BakeDescription {
    let mut description = BakeDescription::load(description_path()).expect("bake");
    description.materials.insert(
        "emissive".to_owned(),
        MaterialOverride {
            emission_strength: Some(0.0),
            ..MaterialOverride::default()
        },
    );
    description.scene.file = demo_dir().join("demo-room.glb").display().to_string();
    description
}

#[test]
fn a_description_without_lights_is_refused() {
    let mut description = description_without_emission();
    description.lights.clear();
    description.direction = None;
    let path = write_description(&description, "nolights");
    let mut options = options();
    options.bake = path.clone();

    let result = bake(&options, &CancellationToken::new(), |_| {});
    assert!(
        matches!(result, Err(BakeError::NoLights { .. })),
        "{:?}",
        result.err()
    );

    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_page_that_selects_no_lights_is_refused() {
    let mut description = description_without_emission();
    description.groups.push(LightGroup {
        name: "empty".to_owned(),
        mode: LightMode::Indirect,
    });
    description.pages[0].light_groups = vec!["empty".to_owned()];
    let path = write_description(&description, "emptygroups");
    let mut options = options();
    options.bake = path.clone();

    let result = bake(&options, &CancellationToken::new(), |_| {});
    assert!(
        matches!(result, Err(BakeError::PageHasNoLights { .. })),
        "{:?}",
        result.err()
    );

    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_scene_that_the_description_does_not_name_is_refused() {
    let mut options = options();
    options.scene = description_path();
    let result = bake(&options, &CancellationToken::new(), |_| {});
    assert!(matches!(result, Err(BakeError::SceneFileMismatch { .. })));
}

#[test]
fn a_gpu_bake_reports_the_traced_settings() {
    if !ray_query_available() {
        tandoor_gpu::skip_without_ray_query_device(
            "the facade bake: no adapter with experimental ray queries is available",
        );
        return;
    }

    let description = small_description();
    let mut options = options();
    options.bake = description.clone();
    options.samples = Some(2);
    let output = description.with_extension("out");
    options.output = Some(OutputTarget::Folder(output.clone()));

    let expected_bounces = {
        let settings = BakeDescription::load(&description).expect("bake").settings;
        settings.diffuse_bounces.min(settings.bounces)
    };
    let expected_glossy = {
        let settings = BakeDescription::load(&description).expect("bake").settings;
        settings.glossy_bounces
    };
    let mut events = Vec::new();
    let report = bake(&options, &CancellationToken::new(), |progress| {
        events.push(progress)
    })
    .expect("bake");

    assert_eq!(report.mode, TraceMode::Hardware);
    assert_eq!(report.diffuse_bounces, expected_bounces);
    assert_eq!(report.glossy_bounces, expected_glossy);
    assert_eq!(report.samples, 2, "the override is the traced count");
    assert!(report.texels.valid_texels > 0);
    assert!(!report.adapter.name.is_empty());
    assert!(report.timings.structures.is_some());
    assert!(report.timings.bvh.is_none());
    assert!(report.timings.setup >= 0.0);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Progress::Band(_)))
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Progress::Adapter(_)))
    );

    let paths = report.output.expect("an output folder was given");
    assert!(paths.radiance.is_file());
    assert!(paths.manifest.is_file());
    let manifest = std::fs::read_to_string(&paths.manifest).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["trace"]["mode"], "hardware");
    assert_eq!(value["trace"]["diffuseBounces"], expected_bounces);
    assert_eq!(value["settings"]["diffuseBounces"], expected_bounces);
    assert_eq!(value["settings"]["glossyBounces"], expected_glossy);
    assert_eq!(value["trace"]["samples"], 2);
    assert_eq!(value["trace"]["bvhNodes"], 0);
    assert!(value["timings"]["structures"].is_number());
    assert!(value["timings"]["bvh"].is_null());
    assert!(value["timings"]["setup"].is_number());
    assert_eq!(value["page"]["name"], "demo");
    assert_eq!(value["page"]["uvSet"], 1);
    assert_eq!(value["page"]["width"], 512);
    assert_eq!(
        value["page"]["lightRig"]["groups"],
        serde_json::json!([
            { "name": "room", "mode": "indirect" },
            { "name": "spill", "mode": "direct-indirect" },
            { "name": "daylight", "mode": "direct-indirect" }
        ])
    );
    assert_eq!(value["page"]["lightRig"]["lightCount"], 14);
    assert_eq!(
        value["page"]["lightRig"]["lights"]
            .as_array()
            .expect("rig lights")
            .len(),
        14
    );
    assert_eq!(
        value["page"]["lightRig"]["lights"][11],
        serde_json::json!({ "name": "sun", "group": "daylight", "mode": "direct-indirect" })
    );
    assert_eq!(
        value["page"]["lightRig"]["lights"][12],
        serde_json::json!({ "name": "window_sky", "group": "daylight", "mode": "direct-indirect" })
    );
    assert_eq!(
        value["page"]["lightRig"]["lights"][13],
        serde_json::json!({ "name": "spill", "group": "spill", "mode": "direct-indirect" })
    );
    assert_eq!(value["page"]["lightRig"]["directIndirect"], 3);
    assert_eq!(value["page"]["lightRig"]["indirect"], 11);
    assert_eq!(
        value["page"]["lightRig"]["excludedUngrouped"],
        serde_json::json!([])
    );
    assert!(report.texels.charts > 0);
    assert_eq!(value["audit"]["shippedSize"], 2048);
    assert_eq!(value["audit"]["bakeSize"], 512);
    assert_eq!(value["audit"]["sampledSizes"], serde_json::json!([2048]));
    assert_eq!(value["audit"]["coarsestSize"], 2048);
    assert_eq!(value["audit"]["marginTexels"], 8.0);
    assert_eq!(value["audit"]["chartOverlaps"], 0);
    assert_eq!(value["audit"]["zeroAreaTriangles"], 0);
    assert_eq!(value["audit"]["textureUvSetConflicts"], 0);
    assert_eq!(value["audit"]["marginConflicts"], 0);
    assert_eq!(value["audit"]["sizes"][0]["size"], 2048);
    assert_eq!(
        value["audit"]["sizes"][0]["charts"].as_u64(),
        Some(report.texels.charts)
    );
    assert_eq!(value["audit"]["sizes"][0]["chartOverlaps"], 0);
    assert_eq!(value["audit"]["sizes"][0]["marginConflicts"], 0);
    assert_eq!(value["audit"]["sizes"][0]["marginTexels"], 8.0);
    assert!(
        value["audit"]["models"]
            .as_array()
            .expect("models")
            .iter()
            .any(|model| model["density"].as_f64().unwrap() > 0.0)
    );
    assert!(
        (value["calibration"]["nearBlackRadiance"]
            .as_f64()
            .expect("near-black line")
            - tandoor::NEAR_BLACK_RADIANCE)
            .abs()
            < 1e-12
    );
    assert!(value["calibration"]["nearBlackTexels"].is_number());
    assert!(value["calibration"]["nearBlackShare"].is_number());
    assert_eq!(
        value["calibration"]["intensityConvention"],
        "map scale times material intensity"
    );
    assert_eq!(value["calibration"]["unitScale"], 1.0);
    assert_eq!(
        value["texels"]["mirroredTriangles"].as_u64(),
        Some(report.texels.mirrored_triangles)
    );
    assert!(
        value["texels"]["mirroredTriangles"]
            .as_u64()
            .expect("mirrored triangles")
            > 0
    );
    let checked_hits = value["footprint"]["checkedHits"]
        .as_u64()
        .expect("checked hits");
    let outside_hits = value["footprint"]["outsideChartHits"]
        .as_u64()
        .expect("outside-chart hits");
    assert!(checked_hits > 0, "the indirect paths shade target surfaces");
    assert!(outside_hits <= checked_hits);
    // The hit count lives only in the footprint record, not in the texel
    // counts where it would carry a misleading name.
    assert!(value["texels"].get("outsideChart").is_none());
    let targets = value["footprint"]["targets"]
        .as_array()
        .expect("the target records");
    assert_eq!(targets.len(), 36, "the demo page has 36 targets");
    assert_eq!(targets.len(), report.footprint.targets.len());
    assert_eq!(targets[0]["name"], report.footprint.targets[0].name);
    assert_eq!(targets[0]["mesh"], report.footprint.targets[0].mesh);
    assert!(
        targets.iter().all(|target| target["status"] == "passed"),
        "every demo target passes its own rule"
    );
    assert!(
        targets
            .iter()
            .any(|target| target["checkedHits"].as_u64().unwrap_or(0) > 0)
    );
    let share = value["footprint"]["outsideChartShare"]
        .as_f64()
        .expect("the outside-chart share");
    assert!((share - outside_hits as f64 / checked_hits as f64).abs() < 1e-12);
    assert_eq!(value["footprint"]["status"], "passed");
    assert_eq!(
        value["footprint"]["pageCheck"], "checked",
        "a zero page epsilon is exact and needs no floor"
    );
    let limit = value["footprint"]["maxOutsideChartShare"]
        .as_f64()
        .expect("the limit");
    assert!((limit - 0.01).abs() < 1e-9, "{limit}");
    assert_eq!(
        value["footprint"]["chartMaskBytes"].as_u64(),
        Some(512 * 512 / 8)
    );
    assert!(
        value["footprint"]["pageCoveredShare"]
            .as_f64()
            .expect("covered share")
            > 0.0
    );
    let written_limit = value["settings"]["maxOutsideChartShare"]
        .as_f64()
        .expect("the written limit");
    assert!((written_limit - 0.01).abs() < 1e-9, "{written_limit}");
    assert_eq!(value["inputs"]["fixture"], "fixture-hash");
    assert!(value["inputs"]["scene"].is_string());
    assert!(value["inputs"]["bake"].is_string());

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&description);
}

/// The off-mode proof at the bake level.
///
/// A diffuse-only bake of the demo scene must equal a full-transport bake of
/// a scene whose specular share is removed: then the specular component is
/// exactly zero. The same diffuse-only input baked twice must give
/// byte-identical radiance.
#[test]
fn a_diffuse_only_bake_equals_a_specular_free_scene_and_repeats() {
    if !ray_query_available() {
        tandoor_gpu::skip_without_ray_query_device(
            "the diffuse-only bake proof: no adapter with experimental ray queries is available",
        );
        return;
    }

    let scene = demo_dir().join("demo-room.glb");
    let specular_free = specular_free_demo_scene("diffuse-only-proof");
    let mut description = BakeDescription::load(description_path()).expect("bake");
    // The specular-free copy lowers metal materials to metalness zero, so
    // their primary diffuse closure exists and the stored field is no longer
    // zeroed by the full-metal presence marker. Keep the same dielectric
    // targets in both bakes; the full-metal presence marker has its own test.
    let loaded = Scene::load(&scene, &description.pages[0]).expect("the demo scene");
    let metal_materials: Vec<usize> = loaded
        .materials
        .iter()
        .enumerate()
        .filter(|(_, material)| material.metallic >= 1.0)
        .map(|(index, _)| index)
        .collect();
    let metal_meshes: std::collections::HashSet<String> = loaded
        .meshes
        .iter()
        .filter(|mesh| metal_materials.contains(&mesh.material))
        .map(|mesh| mesh.name.clone())
        .collect();
    description.pages[0]
        .targets
        .retain(|name| !metal_meshes.contains(name));
    description.pages[0].width = 512;
    description.pages[0].height = 512;
    description.scene.file = scene.display().to_string();
    description.settings.samples = 2;
    description.settings.bounces = 2;
    description.settings.diffuse_bounces = 2;
    description.settings.glossy_bounces = 2;
    description.settings.indirect_clamp = 0.0;
    description.settings.specular_transport = false;
    // The diffuse-only switch keeps the diffuse closure stack; clear the
    // demo's non-diffuse extensions in the description so the comparison
    // isolates the specular share.
    use tandoor_core::bake::MaterialOverride;
    description.materials.insert(
        "glass".to_owned(),
        MaterialOverride {
            transmission_weight: Some(0.0),
            ..MaterialOverride::default()
        },
    );
    description.materials.insert(
        "varnish".to_owned(),
        MaterialOverride {
            coat_weight: Some(0.0),
            ..MaterialOverride::default()
        },
    );
    description.materials.insert(
        "emissive".to_owned(),
        MaterialOverride {
            emissive: Some([0.0, 0.0, 0.0]),
            emission_strength: Some(0.0),
            ..MaterialOverride::default()
        },
    );
    let diffuse_path = write_description(&description, "diffuse-only-proof");

    let mut options = options();
    options.bake = diffuse_path;
    options.scene = scene;
    options.samples = Some(2);
    options.software = false;

    let first_folder = temp_dir("diffuse-only-first");
    options.output = Some(OutputTarget::Folder(first_folder.clone()));
    let first = bake(&options, &CancellationToken::new(), |_| {}).expect("first diffuse-only bake");
    let second_folder = temp_dir("diffuse-only-second");
    options.output = Some(OutputTarget::Folder(second_folder.clone()));
    let second =
        bake(&options, &CancellationToken::new(), |_| {}).expect("second diffuse-only bake");
    let first_bytes =
        std::fs::read(&first.output.expect("first output").radiance).expect("the first radiance");
    let second_bytes = std::fs::read(&second.output.expect("second output").radiance)
        .expect("the second radiance");
    assert_eq!(
        first_bytes, second_bytes,
        "two diffuse-only runs must repeat byte for byte"
    );

    description.scene.file = specular_free.display().to_string();
    description.settings.specular_transport = true;
    let full_path = write_description(&description, "specular-free-proof");
    options.bake = full_path;
    options.scene = specular_free;
    let free_folder = temp_dir("specular-free");
    options.output = Some(OutputTarget::Folder(free_folder.clone()));
    let free = bake(&options, &CancellationToken::new(), |_| {}).expect("the specular-free bake");
    let free_bytes = std::fs::read(&free.output.expect("free output").radiance)
        .expect("the specular-free radiance");
    assert_eq!(
        first_bytes, free_bytes,
        "the diffuse-only output must equal a specular-free scene, so the specular component is zero"
    );

    let _ = std::fs::remove_dir_all(&first_folder);
    let _ = std::fs::remove_dir_all(&second_folder);
    let _ = std::fs::remove_dir_all(&free_folder);
}

#[test]
fn a_file_target_writes_the_named_exr_and_the_manifest_beside_it() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the file target: no GPU adapter is available");
        return;
    }

    let description = small_description();
    let output = temp_dir("file-target");
    let file = output.join("room.exr");
    let mut options = options();
    options.bake = description.clone();
    options.software = true;
    options.samples = Some(1);
    options.max_outside_chart_share = Some(0.5);
    options.output = Some(OutputTarget::File(file.clone()));

    let report = bake(&options, &CancellationToken::new(), |_| {}).expect("the file target bake");
    assert!(
        (f64::from(report.footprint.max_outside_chart_share) - 0.5).abs() < 1e-6,
        "the report records the override"
    );
    let paths = report.output.expect("an output file");
    assert_eq!(paths.radiance, file);
    assert_eq!(paths.manifest, output.join("room.manifest.json"));
    assert!(file.is_file());
    assert!(output.join("room.manifest.json").is_file());
    assert!(
        !output.join("demo.exr").exists(),
        "the exact-file target leaves no page-named intermediate"
    );
    let manifest = std::fs::read_to_string(&paths.manifest).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["outputs"][0]["file"], "room.exr");
    assert_eq!(value["page"]["name"], "demo");
    assert!(
        (value["settings"]["maxOutsideChartShare"]
            .as_f64()
            .expect("the written limit")
            - 0.5)
            .abs()
            < 1e-6,
        "the manifest records the override"
    );

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&description);
}

#[test]
fn a_forced_bake_replaces_the_manifest() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the forced manifest: no GPU adapter is available");
        return;
    }

    let description = small_description();
    let output = temp_dir("forced-manifest");
    let manifest = output.join("demo.manifest.json");
    std::fs::write(&manifest, b"old").expect("write the old manifest");
    let mut options = options();
    options.bake = description.clone();
    options.software = true;
    options.samples = Some(1);
    options.output = Some(OutputTarget::Folder(output.clone()));
    options.force = true;

    bake(&options, &CancellationToken::new(), |_| {}).expect("the forced bake");
    let text = std::fs::read_to_string(&manifest).expect("read the manifest");
    assert!(
        text.contains("\"format\""),
        "the manifest was replaced: {text}"
    );
    assert!(!text.contains("old"), "the old manifest is gone");

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&description);
}

/// A description of the analytic scene with one page for each name.
fn analytic_pages(names: &[&str]) -> PathBuf {
    let mut description =
        BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("bake");
    description.scene.file = analytic_dir().join("analytic.gltf").display().to_string();
    let page = description.pages[0].clone();
    description.pages = names
        .iter()
        .map(|name| tandoor_core::bake::Page {
            name: (*name).to_owned(),
            ..page.clone()
        })
        .collect();
    write_description(&description, "pages")
}

#[test]
fn each_page_in_a_folder_keeps_its_own_manifest() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the page manifests: no GPU adapter is available");
        return;
    }

    let description = analytic_pages(&["hall", "wall east", "wall-east"]);
    let output = temp_dir("page-manifests");
    let mut options = BakeOptions::new(analytic_dir().join("analytic.gltf"), &description);
    options.software = true;
    options.samples = Some(1);
    options.output = Some(OutputTarget::Folder(output.clone()));
    let cancel = CancellationToken::new();
    for (index, stem) in [(0, "hall"), (1, "wall-east")] {
        options.page = PageSelection::Index(index);
        let report = bake(&options, &cancel, |_| {}).expect("a page in the shared folder");
        assert_eq!((report.page.index, report.page.count), (index, 3));
        let manifest = report.output.expect("the outputs").manifest;
        assert_eq!(manifest, output.join(format!("{stem}.manifest.json")));
    }
    let owner = |stem: &str| {
        let text = std::fs::read_to_string(output.join(format!("{stem}.manifest.json")))
            .expect("the manifest");
        let value: serde_json::Value = serde_json::from_str(&text).expect("manifest json");
        value["page"]["name"].as_str().expect("a page").to_owned()
    };
    assert_eq!(owner("hall"), "hall", "the second page kept the first");
    assert_eq!(owner("wall-east"), "wall east");

    // The third page's name has the second page's file stem.
    options.page = PageSelection::Index(2);
    for force in [false, true] {
        options.force = force;
        let error = bake(&options, &cancel, |_| {}).expect_err("another page's files");
        assert!(
            matches!(&error, BakeError::OutputOfAnotherPage { owner, .. } if owner == "wall east"),
            "force {force}: {error}"
        );
    }
    assert_eq!(owner("wall-east"), "wall east", "the files did not change");

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&description);
}

/// Options for a quick software bake of one page of [`analytic_pages`].
fn quick_page(description: &Path, index: usize, output: &Path) -> BakeOptions {
    let mut options = BakeOptions::new(analytic_dir().join("analytic.gltf"), description);
    options.software = true;
    options.samples = Some(1);
    options.page = PageSelection::Index(index);
    options.output = Some(OutputTarget::Folder(output.to_path_buf()));
    options
}

fn direction_from(light: &str) -> DirectionSpec {
    DirectionSpec {
        lights: vec![light.to_owned()],
        weighting: "luminance".to_owned(),
        size: None,
        range_cut: true,
    }
}

fn manifest_json(path: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(path).expect("the manifest");
    serde_json::from_str(&text).expect("manifest json")
}

#[test]
fn a_file_outside_the_pages_folder_belongs_to_its_page() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the outside files: no GPU adapter is available");
        return;
    }

    let root = temp_dir("outside-files");
    let (pages, outside) = (root.join("pages"), root.join("diag"));
    std::fs::create_dir_all(&outside).expect("the folder");
    let mask = outside.join("m.bin");
    let direction = outside.join("d.exr");
    let names = analytic_pages(&["hall", "kitchen"]);
    let mut description = BakeDescription::load(&names).expect("the pages");
    description.direction = Some(direction_from(&description.lights[0].name));
    let path = write_description(&description, "outside");
    let diagnostics = |file: &Path| {
        Some(DiagnosticOptions {
            mask: Some(file.to_path_buf()),
            raster_record: None,
        })
    };
    let cancel = CancellationToken::new();

    let mut kitchen = quick_page(&path, 1, &pages);
    kitchen.diagnostics = diagnostics(&mask);
    kitchen.direction = DirectionOutput::File(direction.clone());
    bake(&kitchen, &cancel, |_| {}).expect("the kitchen");
    let manifest = manifest_json(&pages.join("kitchen.manifest.json"));
    assert_eq!(manifest["diagnostics"]["mask"]["file"], "../diag/m.bin");
    assert_eq!(manifest["direction"]["file"], "../diag/d.exr");
    for output in manifest["outputs"].as_array().expect("the outputs") {
        let file = pages.join(output["file"].as_str().expect("a file"));
        let hash = tandoor_core::hash::sha256_file(&file).expect("the output");
        assert_eq!(output["sha256"], hash, "{}", file.display());
    }

    // Neither file has a manifest beside it, and both are still refused.
    let mut hall = quick_page(&path, 0, &pages);
    hall.force = true;
    let mut with_mask = hall.clone();
    with_mask.diagnostics = diagnostics(&mask);
    let mut with_direction = hall.clone();
    with_direction.direction = DirectionOutput::File(direction.clone());
    let mut with_table = hall.clone();
    with_table.footprint_distance = Some(mask.clone());
    for options in [with_mask, with_direction, with_table] {
        let error = bake(&options, &cancel, |_| {}).expect_err("the kitchen's file");
        assert!(
            matches!(&error, BakeError::OutputOfAnotherPage { owner, .. } if owner == "kitchen"),
            "{error}"
        );
    }

    // The kitchen's file in the other folder does not claim its name here.
    hall.diagnostics = diagnostics(&pages.join("m.bin"));
    for _ in 0..2 {
        bake(&hall, &cancel, |_| {}).expect("the hall's own mask");
    }

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_file(&names);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_file_that_a_new_bake_leaves_behind_is_named() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the stale files: no GPU adapter is available");
        return;
    }

    let output = temp_dir("stale-files");
    let description = analytic_pages(&["hall"]);
    let mask = output.join("hall-mask.bin");
    let cancel = CancellationToken::new();
    let mut options = quick_page(&description, 0, &output);
    options.force = true;
    options.diagnostics = Some(DiagnosticOptions {
        mask: Some(mask.clone()),
        raster_record: None,
    });
    let first = bake(&options, &cancel, |_| {}).expect("the first bake");
    assert_eq!(first.warnings, []);

    options.diagnostics = None;
    let second = bake(&options, &cancel, |_| {}).expect("the second bake");
    let codes: Vec<&str> = second.warnings.iter().map(|warning| warning.code).collect();
    assert_eq!(codes, ["stale_output"]);
    let message = &second.warnings[0].message;
    assert!(message.contains("hall-mask.bin"), "{message}");
    assert!(mask.is_file(), "the bake deletes nothing");
    let manifest = manifest_json(&output.join("hall.manifest.json"));
    assert_eq!(manifest["warnings"][1], *message);

    let third = bake(&options, &cancel, |_| {}).expect("the third bake");
    assert_eq!(third.warnings, [], "no manifest names the file any more");

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&description);
}

#[test]
fn an_unknown_field_is_in_the_report_and_the_manifest() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the unknown field: no GPU adapter is available");
        return;
    }

    let output = temp_dir("unknown-field");
    let path = analytic_pages(&["hall"]);
    let mut value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("the description"))
            .expect("json");
    value["blokers"] = serde_json::json!(["a"]);
    std::fs::write(&path, value.to_string()).expect("write the description");
    let mut shown = Vec::new();
    let report = bake(
        &quick_page(&path, 0, &output),
        &CancellationToken::new(),
        |progress| {
            if let Progress::Warning(warning) = progress {
                shown.push(warning);
            }
        },
    )
    .expect("the bake");
    assert_eq!(shown, report.warnings);
    assert_eq!(report.warnings.len(), 1, "{shown:?}");
    assert_eq!(report.warnings[0].code, "unknown_field");
    let manifest = manifest_json(&output.join("hall.manifest.json"));
    assert_eq!(manifest["warnings"][1], report.warnings[0].message);

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn the_manifest_records_the_reported_warnings() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the warnings: no GPU adapter is available");
        return;
    }

    let mut description =
        BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("bake");
    description.scene.file = analytic_dir().join("analytic.gltf").display().to_string();
    description.settings.denoise = true;
    let path = write_description(&description, "denoise");
    let output = temp_dir("warnings");
    let mut options = BakeOptions::new(analytic_dir().join("analytic.gltf"), &path);
    options.software = true;
    options.samples = Some(1);
    options.output = Some(OutputTarget::Folder(output.clone()));
    let report = bake(&options, &CancellationToken::new(), |_| {}).expect("bake");
    let codes: Vec<&str> = report.warnings.iter().map(|warning| warning.code).collect();
    assert_eq!(codes, ["ignored_denoise"]);
    let text = std::fs::read_to_string(output.join("analytic.manifest.json")).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&text).expect("manifest json");
    assert_eq!(value["warnings"][1], report.warnings[0].message);

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&path);
}

/// The analytic floor under a stack of partly clear panes, all below its lamp.
fn floor_under_panes(count: usize, tag: &str) -> PathBuf {
    let scene = scaled_analytic_scene(1.0, tag);
    let text = std::fs::read_to_string(&scene).expect("gltf");
    let mut value: serde_json::Value = serde_json::from_str(&text).expect("gltf json");
    let mut material = value["materials"][0].clone();
    material["name"] = "clear".into();
    material["alphaMode"] = "BLEND".into();
    material["pbrMetallicRoughness"]["baseColorFactor"][3] = 0.1.into();
    let mut mesh = value["meshes"][0].clone();
    mesh["primitives"][0]["material"] = 1.into();
    value["materials"]
        .as_array_mut()
        .expect("materials")
        .push(material);
    value["meshes"].as_array_mut().expect("meshes").push(mesh);
    for index in 0..count {
        let node = index + 1;
        value["nodes"]
            .as_array_mut()
            .expect("nodes")
            .push(serde_json::json!({
                "name": format!("pane-{node}"),
                "mesh": 1,
                "translation": [0.0, 0.05 * node as f32, 0.0],
            }));
        value["scenes"][0]["nodes"]
            .as_array_mut()
            .expect("the scene's nodes")
            .push(node.into());
    }
    std::fs::write(&scene, value.to_string()).expect("write gltf");
    scene
}

#[test]
fn a_bake_warns_when_the_crossing_limit_ends_its_rays() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the crossing limit: no GPU adapter is available");
        return;
    }

    for (count, expected) in [(16_usize, &[][..]), (17, &["crossing_limit"][..])] {
        let scene = floor_under_panes(count, "panes");
        let folder = scene.parent().expect("a folder").to_path_buf();
        let mut description =
            BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("bake");
        description.scene.file = scene.display().to_string();
        description.pages[0].blockers = (1..=count).map(|node| format!("pane-{node}")).collect();
        let path = write_description(&description, "panes");
        let output = folder.join("out");
        let mut options = BakeOptions::new(&scene, &path);
        options.software = true;
        options.samples = Some(1);
        options.output = Some(OutputTarget::Folder(output.clone()));
        let mut shown = Vec::new();
        let report = bake(&options, &CancellationToken::new(), |progress| {
            if let Progress::Warning(warning) = progress {
                shown.push(warning);
            }
        })
        .expect("bake");
        let codes: Vec<&str> = report.warnings.iter().map(|warning| warning.code).collect();
        assert_eq!(codes, expected, "{count} panes: {:?}", report.warnings);
        assert_eq!(shown, report.warnings, "{count} panes");
        let text =
            std::fs::read_to_string(output.join("analytic.manifest.json")).expect("manifest");
        assert_eq!(
            text.contains("16 transparent crossings"),
            count == 17,
            "{text}"
        );

        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_file(&path);
    }
}

/// The direction pass has a shadow ray for each texel where the radiance pass,
/// without a bounce, has none.
#[test]
fn a_bake_warns_when_only_the_direction_pass_reaches_the_crossing_limit() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the direction's limit: no GPU adapter is available");
        return;
    }

    let scene = floor_under_panes(17, "direction-panes");
    let folder = scene.parent().expect("a folder").to_path_buf();
    let mut description =
        BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("bake");
    description.scene.file = scene.display().to_string();
    description.pages[0].blockers = (1..=17).map(|node| format!("pane-{node}")).collect();
    description.settings.diffuse_bounces = 0;
    description.settings.glossy_bounces = 0;
    description.lights[0].group = None;
    description.lights[0].mode = Some(LightMode::Indirect);
    description.direction = Some(direction_from(&description.lights[0].name));
    let path = write_description(&description, "direction-panes");
    let output = folder.join("out");
    let mut options = BakeOptions::new(&scene, &path);
    options.software = true;
    options.samples = Some(1);
    options.output = Some(OutputTarget::Folder(output.clone()));
    let report = bake(&options, &CancellationToken::new(), |_| {}).expect("bake");
    let codes: Vec<&str> = report.warnings.iter().map(|warning| warning.code).collect();
    assert_eq!(codes, ["crossing_limit"], "{:?}", report.warnings);
    let message = &report.warnings[0].message;
    assert!(
        message.contains("direction ray(s)") && !message.contains("radiance ray(s)"),
        "{message}"
    );
    let manifest = manifest_json(&output.join("analytic.manifest.json"));
    assert_eq!(manifest["warnings"][1], *message);

    let _ = std::fs::remove_dir_all(&folder);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn an_out_of_range_footprint_share_is_refused() {
    let mut options = options();
    options.max_outside_chart_share = Some(2.0);
    let error = bake(&options, &CancellationToken::new(), |_| {}).expect_err("above 1");
    assert!(matches!(error, BakeError::InvalidFootprintShare), "{error}");

    options.max_outside_chart_share = Some(-0.1);
    let error = bake(&options, &CancellationToken::new(), |_| {}).expect_err("below 0");
    assert!(matches!(error, BakeError::InvalidFootprintShare), "{error}");
}

#[test]
fn an_existing_file_target_is_refused_before_the_device() {
    let description = small_description();
    let output = temp_dir("file-refusal");
    let file = output.join("room.exr");
    std::fs::write(&file, b"keep").expect("write the target");
    let mut options = options();
    options.bake = description.clone();
    options.software = true;
    options.output = Some(OutputTarget::File(file.clone()));

    let error = bake(&options, &CancellationToken::new(), |_| {}).expect_err("an existing file");
    assert!(matches!(error, BakeError::OutputExists { .. }), "{error}");
    assert!(
        error.to_string().contains("refusing to overwrite"),
        "{error}"
    );
    assert_eq!(
        std::fs::read(&file).expect("read the target"),
        b"keep",
        "the existing file must not change"
    );

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&description);
}

#[test]
fn a_page_named_target_is_refused_before_the_device() {
    let description = small_description();
    let output = temp_dir("folder-refusal");
    let manifest = output.join("demo.manifest.json");
    std::fs::write(&manifest, b"keep").expect("write the manifest");
    let mut options = options();
    options.bake = description.clone();
    options.software = true;
    options.output = Some(OutputTarget::Folder(output.clone()));

    let error = bake(&options, &CancellationToken::new(), |_| {}).expect_err("an existing file");
    assert!(matches!(error, BakeError::OutputExists { .. }), "{error}");
    assert_eq!(
        std::fs::read(&manifest).expect("read the manifest"),
        b"keep",
        "the existing manifest must not change"
    );

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&description);
}

#[test]
fn a_software_bake_needs_no_ray_queries() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the software bake: no GPU adapter is available");
        return;
    }

    let description = small_description();
    let mut options = options();
    options.bake = description.clone();
    options.software = true;
    options.samples = Some(1);
    let output = description.with_extension("out");
    options.output = Some(OutputTarget::Folder(output.clone()));

    let expected_bounces = {
        let settings = BakeDescription::load(&description).expect("bake").settings;
        settings.diffuse_bounces.min(settings.bounces)
    };
    let report = bake(&options, &CancellationToken::new(), |_| {}).expect("software bake");
    assert_eq!(report.mode, TraceMode::Software);
    assert_eq!(report.diffuse_bounces, expected_bounces);
    assert_eq!(report.samples, 1);
    assert!(
        report.structures.is_none(),
        "the software path builds no hardware structures"
    );
    assert!(report.timings.structures.is_none());
    assert!(report.timings.bvh.is_some());
    assert!(report.trace.bvh_nodes > 0);
    assert!(report.texels.valid_texels > 0);

    let paths = report.output.expect("an output folder was given");
    let manifest = std::fs::read_to_string(&paths.manifest).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["trace"]["mode"], "software");
    assert_eq!(value["trace"]["diffuseBounces"], expected_bounces);
    assert_eq!(value["trace"]["samples"], 1);
    assert_eq!(
        value["trace"]["bvhNodes"].as_u64(),
        Some(report.trace.bvh_nodes as u64)
    );
    assert!(value["timings"]["structures"].is_null());
    assert!(value["timings"]["bvh"].is_number());
    assert!(value["timings"]["setup"].is_number());
    assert!(report.texels.charts > 0);
    assert_eq!(value["audit"]["marginConflicts"], 0);
    assert_eq!(value["audit"]["marginTexels"], 8.0);
    assert_eq!(value["audit"]["sizes"][0]["marginTexels"], 8.0);
    assert_eq!(value["audit"]["shippedSize"], 2048);
    assert_eq!(value["audit"]["bakeSize"], 512);
    assert_eq!(value["audit"]["sampledSizes"], serde_json::json!([2048]));
    assert!(
        value["audit"]["models"]
            .as_array()
            .expect("models")
            .iter()
            .any(|model| model["density"].as_f64().unwrap() > 0.0)
    );
    assert_eq!(value["calibration"]["unitScale"], 1.0);

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&description);
}

#[test]
fn the_demo_page_reports_its_footprint_share() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the demo footprint: no GPU adapter is available");
        return;
    }

    // The demo's shipping page. The ring converts to bake-page texels through
    // the page side, so this page states the same UV band as any other.
    let mut description = BakeDescription::load(description_path()).expect("bake");
    description.scene.file = demo_dir().join("demo-room.glb").display().to_string();
    description.settings.bounces = 1;
    description.settings.diffuse_bounces = 1;
    description.settings.glossy_bounces = 1;
    description.settings.samples = 1;
    let path = write_description(&description, "footprint");
    let mut options = options();
    options.bake = path.clone();
    options.software = true;
    // One sample keeps the shipping-page run short. The shares are a
    // one-sample measurement, not the whole bake.
    options.samples = Some(1);
    let output = path.with_extension("out");
    options.output = Some(OutputTarget::Folder(output.clone()));

    let report = bake(&options, &CancellationToken::new(), |_| {}).expect("the demo bake");
    let footprint = &report.footprint;
    assert_eq!(footprint.basis, "paddingRing");
    assert_eq!(footprint.ring_texels, 8);
    assert_eq!(footprint.loaded_size, 2048);
    assert_eq!(footprint.epsilon, 0.0);
    assert_eq!(footprint.target_epsilon, 1e-3);
    assert!((footprint.allowed_uv_distance - 8.0 / 2048.0).abs() < 1e-12);
    assert!(
        (footprint.band_texels - 8.0).abs() < 1e-9,
        "the 2048 page turns the ring into eight page texels: {}",
        footprint.band_texels
    );
    assert!(
        footprint.checked_hits > 0,
        "one bounce must shade the demo's target surfaces"
    );
    assert!(footprint.outside_chart_hits <= footprint.checked_hits);
    assert!(footprint.beyond_band_hits <= footprint.outside_chart_hits);
    assert_eq!(
        footprint.beyond_band_hits, 0,
        "the page passes with no hit beyond"
    );
    assert_eq!(footprint.status, FootprintStatus::Passed);
    assert_eq!(footprint.page_check, PageCheck::Checked);
    assert_eq!(
        footprint.distance_buckets.total(),
        footprint.outside_chart_hits,
        "the distance bands partition the outside-chart hits"
    );
    assert!(footprint.page_covered_share > 0.0);
    assert_eq!(footprint.targets.len(), 36);
    assert!(
        footprint
            .targets
            .iter()
            .all(|target| target.beyond_band_hits == 0),
        "every demo target stays inside the ring"
    );
    assert!(
        footprint
            .targets
            .iter()
            .all(|target| target.status == FootprintStatus::Passed),
        "every demo target passes the ring: {:?}",
        footprint
            .targets
            .iter()
            .filter(|target| target.status == FootprintStatus::Failed)
            .map(|target| (
                target.name.as_str(),
                target.beyond_band_hits,
                target.checked_hits
            ))
            .collect::<Vec<_>>()
    );
    let worst = footprint
        .targets
        .iter()
        .max_by(|left, right| left.beyond_band_share.total_cmp(&right.beyond_band_share))
        .expect("a target");
    eprintln!(
        "demo footprint at the 2048 page: {} of {} checked hits outside the chart ({:.4}%), {} beyond the {:.1}-texel ring ({:.3e}); bands {:?}; page coverage {:.2}%; worst target {} at {:.3e} beyond",
        footprint.outside_chart_hits,
        footprint.checked_hits,
        footprint.outside_chart_share * 100.0,
        footprint.beyond_band_hits,
        footprint.band_texels,
        footprint.beyond_band_share,
        footprint.distance_buckets,
        footprint.page_covered_share * 100.0,
        worst.name,
        worst.beyond_band_share
    );

    let manifest = std::fs::read_to_string(output.join("demo.manifest.json")).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["footprint"]["status"], "passed");
    assert_eq!(
        value["footprint"]["pageCheck"], "checked",
        "a zero page epsilon is exact: the page check runs and no hit lies beyond"
    );
    assert_eq!(value["footprint"]["basis"], "paddingRing");
    assert_eq!(value["footprint"]["ringTexels"].as_u64(), Some(8));
    assert_eq!(value["footprint"]["loadedSize"].as_u64(), Some(2048));
    assert_eq!(value["footprint"]["epsilon"].as_f64(), Some(0.0));
    assert_eq!(value["footprint"]["targetEpsilon"].as_f64(), Some(1e-3));
    assert_eq!(
        value["footprint"]["checkedHits"].as_u64(),
        Some(footprint.checked_hits)
    );
    assert_eq!(
        value["footprint"]["outsideChartHits"].as_u64(),
        Some(footprint.outside_chart_hits)
    );
    assert_eq!(
        value["footprint"]["beyondBandHits"].as_u64(),
        Some(footprint.beyond_band_hits)
    );
    assert_eq!(
        value["footprint"]["distanceBuckets"]["underOne"].as_u64(),
        Some(footprint.distance_buckets.under_one)
    );
    assert_eq!(value["footprint"]["flatStatus"], "passed");
    let targets = value["footprint"]["targets"]
        .as_array()
        .expect("the target records");
    assert_eq!(targets.len(), 36);
    assert!(targets.iter().all(|target| target["status"] == "passed"));
    assert!(targets[0]["distanceBuckets"].is_object());
    assert!(value["texels"].get("outsideChart").is_none());

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_one_target_page_relies_on_its_target_band() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the subset footprint: no GPU adapter is available");
        return;
    }

    // The demo page cut to one target. The page check cannot run: there is no
    // cross-target aggregate. The target band decides, so the page's diluted
    // share never fails the bake.
    //
    // The one-target vase page self-shades: seven of its 2,062 checked hits
    // (3.40e-3) lie beyond the band, above the shipped target epsilon. The
    // test raises the target epsilon to 5e-3 so the residual demonstrates the
    // page/target split; a larger residual then fails the target.
    let base = BakeDescription::load(description_path()).expect("bake");
    let subset = |ring: u32, target_epsilon: f64, tag: &str| {
        let mut description = base.clone();
        description.scene.file = demo_dir().join("demo-room.glb").display().to_string();
        description.pages[0].width = 256;
        description.pages[0].height = 256;
        description.pages[0].targets = vec!["vase".to_owned()];
        description.settings.samples = 16;
        description.settings.bounces = 10;
        description.settings.diffuse_bounces = 8;
        description.settings.glossy_bounces = 8;
        description.settings.footprint_ring_texels = ring;
        description.settings.footprint_epsilon = 2e-6;
        description.settings.footprint_target_epsilon = target_epsilon;
        write_description(&description, tag)
    };
    let mut options = options();
    options.software = true;
    options.samples = Some(16);

    // These two pages use different bounce counts: the full page runs one
    // bounce so the residual is diluted, the subset runs the full path. The
    // assertions compare page-check reasons and target bands, not equal
    // residuals.
    //
    // The full page stays below the page resolution floor, so only the
    // per-target bands decide it. Seed 5 converges to about 1.3e-3
    // (1.07e-3 to 1.58e-3 over 16 to 128 samples); across the eight seeded
    // new-sampler runs the worst target spans 6.75e-4 to 1.61e-3, and the old
    // sampler reached 2.11e-3 on another seed. The fixture sets a 2e-3 target
    // band for its fixed seed while the shipped page keeps the default 1e-3.
    let mut full = base.clone();
    full.scene.file = demo_dir().join("demo-room.glb").display().to_string();
    full.pages[0].width = 256;
    full.pages[0].height = 256;
    full.settings.samples = 64;
    full.settings.bounces = 1;
    full.settings.diffuse_bounces = 1;
    full.settings.glossy_bounces = 1;
    full.settings.footprint_epsilon = 2e-6;
    full.settings.footprint_target_epsilon = 2e-3;
    full.settings.seed = 5;
    let path = write_description(&full, "subset-full");
    options.bake = path.clone();
    options.samples = Some(64);
    let report = bake(&options, &CancellationToken::new(), |_| {}).expect("the full page");
    assert_eq!(report.footprint.page_check, PageCheck::BelowResolutionFloor);
    assert_eq!(report.footprint.status, FootprintStatus::NotChecked);
    assert!(report.footprint.beyond_band_hits > 0);
    assert!(
        report
            .footprint
            .targets
            .iter()
            .all(|target| target.status != FootprintStatus::Failed)
    );
    let _ = std::fs::remove_file(&path);
    options.samples = Some(16);

    let path = subset(8, 5e-3, "subset-pass");
    options.bake = path.clone();
    let report = bake(&options, &CancellationToken::new(), |_| {}).expect("the subset bake");
    let footprint = &report.footprint;
    assert_eq!(footprint.page_check, PageCheck::SingleTarget);
    assert_eq!(footprint.status, FootprintStatus::NotChecked);
    assert!(
        footprint.beyond_band_share > 2e-6,
        "the undiluted page share is above the page epsilon: {}",
        footprint.beyond_band_share
    );
    assert!(footprint.beyond_band_hits > 0);
    assert_eq!(footprint.targets.len(), 1);
    assert_eq!(footprint.targets[0].name, "vase");
    assert_eq!(footprint.targets[0].status, FootprintStatus::Passed);
    assert!(footprint.targets[0].beyond_band_share < 5e-3);
    let _ = std::fs::remove_file(&path);

    // A larger residual fails the target's own band, through the same page
    // that is not checked.
    let path = subset(0, 5e-3, "subset-fail");
    options.bake = path.clone();
    let error = bake(&options, &CancellationToken::new(), |_| {})
        .expect_err("the larger residual fails the target");
    assert!(
        matches!(error, BakeError::FootprintTargetBand { ref target, .. } if target == "vase"),
        "{error}"
    );

    // The same description succeeds as a diagnostic row band: the footprint
    // counts stay in the report, but a band never fails its bake on them.
    options.rows = Some(RowRange { start: 0, end: 256 });
    let output = path.with_extension("rows-out");
    options.output = Some(OutputTarget::Folder(output.clone()));
    let report = bake(&options, &CancellationToken::new(), |_| {})
        .expect("the diagnostic row band skips the footprint failure");
    assert_eq!(report.footprint.status, FootprintStatus::NotChecked);
    assert_eq!(report.footprint.page_check, PageCheck::Diagnostic);
    assert!(report.footprint.beyond_band_hits > 0);
    assert_eq!(report.rows, Some(RowRange { start: 0, end: 256 }));
    assert_eq!(report.traced_rows, Some((0, 256)));
    let manifest = std::fs::read_to_string(output.join("demo.manifest.json")).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["rows"]["diagnostic"], true);
    assert_eq!(value["footprint"]["pageCheck"], "diagnostic");
    let _ = std::fs::remove_dir_all(&output);
    options.output = None;
    options.rows = None;

    let _ = std::fs::remove_file(path);
}

#[test]
fn a_page_subset_bakes_and_records_its_rig() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the page subset: no GPU adapter is available");
        return;
    }

    let base = small_description();
    let mut description = BakeDescription::load(&base).expect("bake");
    description.pages[0].light_groups = vec!["spill".to_owned()];
    let path = write_description(&description, "subset");
    let _ = std::fs::remove_file(&base);

    let mut options = options();
    options.bake = path.clone();
    options.software = true;
    // One sample keeps the shipping-page run short. The shares are a
    // one-sample measurement, not the whole bake.
    options.samples = Some(1);
    let output = path.with_extension("out");
    options.output = Some(OutputTarget::Folder(output.clone()));

    bake(&options, &CancellationToken::new(), |_| {}).expect("subset bake");

    let manifest = std::fs::read_to_string(output.join("demo.manifest.json")).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(
        value["page"]["lightRig"]["groups"],
        serde_json::json!([{ "name": "spill", "mode": "direct-indirect" }])
    );
    assert_eq!(value["page"]["lightRig"]["lightCount"], 1);
    assert_eq!(
        value["page"]["lightRig"]["lights"],
        serde_json::json!([{ "name": "spill", "group": "spill", "mode": "direct-indirect" }])
    );
    assert_eq!(value["page"]["lightRig"]["directIndirect"], 1);
    assert_eq!(value["page"]["lightRig"]["indirect"], 0);

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_non_unit_scale_runs_and_records_itself() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the unit-scale bake: no GPU adapter is available");
        return;
    }

    let base = small_description();
    let mut description = BakeDescription::load(&base).expect("bake");
    description.scene.unit_scale = 2.0;
    let scaled = write_description(&description, "scaled");
    let mut options = options();
    options.bake = scaled.clone();
    options.software = true;
    options.samples = Some(1);
    let output = scaled.with_extension("out");
    options.output = Some(OutputTarget::Folder(output.clone()));

    let report = bake(&options, &CancellationToken::new(), |_| {}).expect("scaled bake");
    assert!(report.texels.valid_texels > 0);
    assert!(report.radiance.lit_texels > 0);

    let paths = report.output.expect("an output folder was given");
    let manifest = std::fs::read_to_string(&paths.manifest).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["calibration"]["unitScale"], 2.0);

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&scaled);
    let _ = std::fs::remove_file(&base);
}

#[test]
fn a_unit_scale_does_not_change_the_light_field() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the unit-scale comparison: no GPU adapter is available");
        return;
    }

    let base_scene = analytic_dir().join("analytic.gltf");
    let half_scene = scaled_analytic_scene(0.5, "half");
    let first_bake = scaled_description(&base_scene, 1.0, 1.0, "scale-one");
    let second_bake = scaled_description(&half_scene, 2.0, 2.0, "scale-two");
    let first_output = temp_dir("scale-one-out");
    let second_output = temp_dir("scale-two-out");

    let first = bake(
        &scale_options(&base_scene, &first_bake, &first_output),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("unit scale 1");
    let second = bake(
        &scale_options(&half_scene, &second_bake, &second_output),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("unit scale 2");

    assert_eq!(first.texels.valid_texels, second.texels.valid_texels);
    assert!(first.radiance.lit_texels > 0, "the page must carry light");

    let first_paths = first.output.as_ref().expect("a radiance file");
    let second_paths = second.output.as_ref().expect("a radiance file");
    let first_radiance = read_radiance(&first_paths.radiance, 32, 32);
    let second_radiance = read_radiance(&second_paths.radiance, 32, 32);
    for (index, (first, second)) in first_radiance.iter().zip(&second_radiance).enumerate() {
        for channel in 0..3 {
            let tolerance = 1e-5 * (1.0 + first[channel].abs());
            assert!(
                (first[channel] - second[channel]).abs() <= tolerance,
                "texel {index} channel {channel} is {} against {}",
                first[channel],
                second[channel]
            );
        }
    }

    let _ = std::fs::remove_dir_all(&first_output);
    let _ = std::fs::remove_dir_all(&second_output);
    let _ = std::fs::remove_file(&first_bake);
    let _ = std::fs::remove_file(&second_bake);
    if let Some(dir) = half_scene.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn a_page_sampled_size_reaches_the_manifest() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter(
            "the page sampled-size bake: no GPU adapter is available",
        );
        return;
    }

    let scene = analytic_dir().join("analytic.gltf");
    let mut description =
        BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("bake");
    description.scene.file = scene.display().to_string();
    description.pages[0].sampled_sizes = vec![16];
    description.settings.samples = 1;
    description.settings.bounces = 0;
    description.settings.diffuse_bounces = 0;
    description.settings.glossy_bounces = 0;
    let path = write_description(&description, "page-sampled");
    let output = temp_dir("page-sampled-out");

    let options = BakeOptions {
        scene: scene.clone(),
        bake: path.clone(),
        page: PageSelection::Index(0),
        shipped_size: None,
        sampled_sizes: Vec::new(),
        samples: Some(1),
        software: true,
        output: Some(OutputTarget::Folder(output.clone())),
        force: false,
        max_outside_chart_share: None,
        direction: tandoor::DirectionOutput::Description,
        footprint_distance: None,
        diagnostics: None,
        rows: None,
    };
    let report = bake(&options, &CancellationToken::new(), |_| {}).expect("page sampled sizes");
    let manifest =
        std::fs::read_to_string(&report.output.as_ref().expect("an output folder").manifest)
            .expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["audit"]["sampledSizes"], serde_json::json!([16, 32]));
    assert_eq!(value["audit"]["coarsestSize"], 16);
    assert_eq!(value["audit"]["sizes"].as_array().expect("sizes").len(), 2);

    let _ = std::fs::remove_dir_all(&output);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_band_can_cancel_the_trace() {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the band cancellation: no GPU adapter is available");
        return;
    }

    let description = small_description();
    let mut options = options();
    options.bake = description.clone();
    options.software = true;
    options.samples = Some(1);

    let token = CancellationToken::new();
    let canceller = token.clone();
    let mut saw_band = false;
    let result = bake(&options, &token, |progress| {
        if matches!(progress, Progress::Band(_)) {
            saw_band = true;
            canceller.cancel();
        }
    });

    assert!(saw_band, "the trace must report at least one band");
    assert!(matches!(result, Err(BakeError::Cancelled)));

    let _ = std::fs::remove_file(&description);
}

#[test]
fn progress_is_ordered_and_ends_at_the_page_end() {
    if !ray_query_available() {
        tandoor_gpu::skip_without_ray_query_device(
            "the progress check: no adapter with experimental ray queries is available",
        );
        return;
    }

    let description = small_description();
    let mut options = options();
    options.bake = description.clone();
    options.samples = Some(1);

    let mut events = Vec::new();
    let report = bake(&options, &CancellationToken::new(), |progress| {
        events.push(progress)
    })
    .expect("bake");

    let mut saw_scene = false;
    let mut saw_adapter = false;
    let mut saw_structures = false;
    let mut saw_raster = false;
    let mut fractions = Vec::new();
    let mut warnings = Vec::new();
    for event in &events {
        match event {
            Progress::Scene(_) => {
                assert!(!saw_adapter, "the scene comes before the adapter");
                saw_scene = true;
            }
            Progress::Warning(warning) => {
                assert!(
                    saw_scene && !saw_adapter,
                    "an input warning comes before the device opens"
                );
                warnings.push(warning.clone());
            }
            Progress::Adapter(_) => {
                assert!(saw_scene, "the adapter comes after the scene");
                saw_adapter = true;
            }
            Progress::Structures(_) => {
                assert!(saw_adapter && !saw_raster);
                saw_structures = true;
            }
            Progress::Rasterised(_) => {
                assert!(saw_adapter && !saw_raster);
                saw_raster = true;
            }
            Progress::Band(band) => {
                assert!(saw_raster, "a band comes after the raster");
                fractions.push(band.fraction);
            }
        }
    }
    assert!(saw_scene && saw_adapter && saw_structures && saw_raster);
    assert_eq!(warnings, report.warnings, "the report repeats each warning");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.code == "ignored_normal_texture"),
        "the demo room has normal maps: {warnings:?}"
    );
    assert!(!fractions.is_empty());
    assert!(
        fractions.windows(2).all(|pair| pair[0] <= pair[1]),
        "the fractions must not go back: {fractions:?}"
    );
    assert!(
        (fractions.last().copied().expect("a band") - 1.0).abs() < f32::EPSILON,
        "the last band must finish the page: {fractions:?}"
    );
    assert!(report.timings.setup >= 0.0);

    let _ = std::fs::remove_file(&description);
}
