//! The public bake operation: option checks, cancellation, progress and traces.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use tandoor::{BakeError, BakeOptions, CancellationToken, Progress, TraceMode, bake, devices};
use tandoor_core::bake::{BakeDescription, DirectionSpec, LightGroup, LightMode};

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
        page: 0,
        shipped_size: Some(2048),
        sampled_sizes: Vec::new(),
        samples: Some(1),
        software: false,
        output: None,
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
        page: 0,
        shipped_size: Some(32),
        sampled_sizes: vec![32],
        samples: Some(1),
        software: true,
        output: Some(output.to_path_buf()),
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
fn a_direction_request_is_refused() {
    let mut description = BakeDescription::load(description_path()).expect("bake");
    description.direction = Some(DirectionSpec {
        lights: vec!["key".to_owned()],
        weighting: "luminance".to_owned(),
        size: 64,
    });
    let path = write_description(&description, "direction");
    let mut options = options();
    options.bake = path.clone();

    let result = bake(&options, &CancellationToken::new(), |_| {});
    assert!(matches!(result, Err(BakeError::DirectionUnsupported)));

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
fn a_missing_page_is_refused() {
    let mut options = options();
    options.page = 99;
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

#[test]
fn a_description_without_lights_is_refused() {
    let mut description = BakeDescription::load(description_path()).expect("bake");
    description.lights.clear();
    description.direction = None;
    let path = write_description(&description, "nolights");
    let mut options = options();
    options.bake = path.clone();

    let result = bake(&options, &CancellationToken::new(), |_| {});
    assert!(matches!(result, Err(BakeError::NoLights)));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_page_that_selects_no_lights_is_refused() {
    let mut description = BakeDescription::load(description_path()).expect("bake");
    description.groups.push(LightGroup {
        name: "empty".to_owned(),
        mode: LightMode::Indirect,
    });
    description.pages[0].light_groups = vec!["empty".to_owned()];
    let path = write_description(&description, "emptygroups");
    let mut options = options();
    options.bake = path.clone();

    let result = bake(&options, &CancellationToken::new(), |_| {});
    assert!(matches!(result, Err(BakeError::PageHasNoLights { .. })));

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
    options.output = Some(output.clone());

    let expected_bounces = {
        let settings = BakeDescription::load(&description).expect("bake").settings;
        settings.diffuse_bounces.min(settings.bounces)
    };
    let mut events = Vec::new();
    let report = bake(&options, &CancellationToken::new(), |progress| {
        events.push(progress)
    })
    .expect("bake");

    assert_eq!(report.mode, TraceMode::Hardware);
    assert_eq!(report.diffuse_bounces, expected_bounces);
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
            { "name": "spill", "mode": "direct-indirect" }
        ])
    );
    assert_eq!(value["page"]["lightRig"]["lightCount"], 13);
    assert_eq!(
        value["page"]["lightRig"]["lights"]
            .as_array()
            .expect("rig lights")
            .len(),
        13
    );
    assert_eq!(
        value["page"]["lightRig"]["lights"][12],
        serde_json::json!({ "name": "spill", "group": "spill", "mode": "direct-indirect" })
    );
    assert_eq!(value["page"]["lightRig"]["directIndirect"], 1);
    assert_eq!(value["page"]["lightRig"]["indirect"], 12);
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
    assert_eq!(value["footprint"]["status"], "notChecked");
    assert_eq!(value["footprint"]["checkedTexels"], 0);
    assert_eq!(value["inputs"]["fixture"], "fixture-hash");
    assert!(value["inputs"]["scene"].is_string());
    assert!(value["inputs"]["bake"].is_string());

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
    options.output = Some(output.clone());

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
    options.samples = Some(1);
    let output = path.with_extension("out");
    options.output = Some(output.clone());

    bake(&options, &CancellationToken::new(), |_| {}).expect("subset bake");

    let manifest = std::fs::read_to_string(output.join("manifest.json")).expect("manifest");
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
    options.output = Some(output.clone());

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
    let path = write_description(&description, "page-sampled");
    let output = temp_dir("page-sampled-out");

    let options = BakeOptions {
        scene: scene.clone(),
        bake: path.clone(),
        page: 0,
        shipped_size: None,
        sampled_sizes: Vec::new(),
        samples: Some(1),
        software: true,
        output: Some(output.clone()),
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
    for event in &events {
        match event {
            Progress::Scene(_) => {
                assert!(!saw_adapter, "the scene comes before the adapter");
                saw_scene = true;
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
