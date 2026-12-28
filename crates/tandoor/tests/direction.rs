//! The direction map: the analytic fixture's vectors, both trace paths and
//! the manifest.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use tandoor::{
    BakeError, BakeOptions, CancellationToken, DirectionOutput, OutputTarget, PageSelection,
    TraceMode, bake as run_bake, devices,
};
use tandoor_core::bake::{
    BakeDescription, DirectionSpec, Light, LightKind, MaterialOverride, Page, SCHEMA_VERSION,
    SceneRef, Settings,
};
use tandoor_core::direction::{DirectionLight, direction_sum, lights_for, unit_or_zero};

fn analytic_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/analytic")
}

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tandoor-direction-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).expect("temp folder");
    dir
}

fn temp_json(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    std::env::temp_dir().join(format!(
        "tandoor-direction-{tag}-{}-{}.json",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ))
}

/// The analytic description with a direction request, an absolute scene path
/// and a one-sample direct-only trace.
fn description(
    size: Option<u32>,
    range_cut: bool,
    lamp_range: Option<f32>,
    tag: &str,
) -> (PathBuf, BakeDescription) {
    let scene = analytic_dir().join("analytic.gltf");
    let mut description =
        BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("bake");
    description.scene.file = scene.display().to_string();
    description.settings.samples = 1;
    description.settings.bounces = 0;
    description.settings.diffuse_bounces = 0;
    description.settings.glossy_bounces = 0;
    description.lights[0].range = lamp_range;
    description.direction = Some(DirectionSpec {
        lights: vec!["lamp".to_owned()],
        weighting: "luminance".to_owned(),
        size,
        range_cut,
    });
    let path = temp_json(tag);
    std::fs::write(&path, serde_json::to_string(&description).expect("json")).expect("write");
    (path, description)
}

fn options(bake: &std::path::Path, output: &std::path::Path, software: bool) -> BakeOptions {
    BakeOptions {
        scene: analytic_dir().join("analytic.gltf"),
        bake: bake.to_path_buf(),
        page: PageSelection::Index(0),
        shipped_size: Some(32),
        sampled_sizes: Vec::new(),
        samples: Some(1),
        software,
        output: Some(OutputTarget::Folder(output.to_path_buf())),
        force: true,
        max_outside_chart_share: None,
        direction: DirectionOutput::Description,
        footprint_distance: None,
        diagnostics: None,
        rows: None,
    }
}

fn read_direction(path: &std::path::Path, width: usize, height: usize) -> Vec<[f32; 3]> {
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
        .expect("read the direction");
    let layer = image.layer_data.first().expect("one layer");
    let mut values = Vec::with_capacity(width * height);
    for row in layer.channel_data.pixels.iter().take(height) {
        for pixel in row.iter().take(width) {
            values.push(*pixel);
        }
    }
    values
}

fn skip() -> bool {
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the direction tests: no GPU adapter is available");
        return true;
    }
    false
}

/// The surface point and normal of one texel, as the kernel derives them.
fn texel_surface(
    raster: &tandoor_core::raster::Rasterised,
    texel: &tandoor_core::raster::Texel,
) -> ([f32; 3], [f32; 3]) {
    let triangle = raster.triangles[texel.triangle as usize];
    let page_x = texel.page % raster.width;
    let page_y = texel.page / raster.width;
    let centre = [
        (page_x as f32 + 0.5) / raster.width as f32,
        (page_y as f32 + 0.5) / raster.height as f32,
    ];
    let weight = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        let first = [b[0] - a[0], b[1] - a[1]];
        let second = [c[0] - a[0], c[1] - a[1]];
        let offset = [centre[0] - a[0], centre[1] - a[1]];
        let denominator = first[0] * second[1] - second[0] * first[1];
        if denominator.abs() < 1e-20 {
            return -1.0;
        }
        let l1 = (offset[0] * second[1] - second[0] * offset[1]) / denominator;
        let l2 = (first[0] * offset[1] - offset[0] * first[1]) / denominator;
        1.0 - l1 - l2
    };
    let l1 = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        let first = [b[0] - a[0], b[1] - a[1]];
        let second = [c[0] - a[0], c[1] - a[1]];
        let offset = [centre[0] - a[0], centre[1] - a[1]];
        let denominator = first[0] * second[1] - second[0] * first[1];
        (offset[0] * second[1] - second[0] * offset[1]) / denominator
    };
    let l2 = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        let first = [b[0] - a[0], b[1] - a[1]];
        let second = [c[0] - a[0], c[1] - a[1]];
        let offset = [centre[0] - a[0], centre[1] - a[1]];
        let denominator = first[0] * second[1] - second[0] * first[1];
        (first[0] * offset[1] - offset[0] * first[1]) / denominator
    };
    let mut weights = [
        weight(triangle.uvs[0], triangle.uvs[1], triangle.uvs[2]),
        l1(triangle.uvs[0], triangle.uvs[1], triangle.uvs[2]),
        l2(triangle.uvs[0], triangle.uvs[1], triangle.uvs[2]),
    ];
    if weights.iter().any(|value| *value < -1e-6) {
        let low = (texel.bary & 0xFFFF) as f32 / 65535.0;
        let high = (texel.bary >> 16) as f32 / 65535.0;
        weights = [1.0 - low - high, low, high];
    } else {
        let sum: f32 = weights.iter().sum();
        weights = [weights[0] / sum, weights[1] / sum, weights[2] / sum];
    }
    let point = std::array::from_fn(|axis| {
        triangle.positions[0][axis]
            + weights[1] * (triangle.positions[1][axis] - triangle.positions[0][axis])
            + weights[2] * (triangle.positions[2][axis] - triangle.positions[0][axis])
    });
    let mut normal = [
        triangle.normals[0][0] * weights[0]
            + triangle.normals[1][0] * weights[1]
            + triangle.normals[2][0] * weights[2],
        triangle.normals[0][1] * weights[0]
            + triangle.normals[1][1] * weights[1]
            + triangle.normals[2][1] * weights[2],
        triangle.normals[0][2] * weights[0]
            + triangle.normals[1][2] * weights[1]
            + triangle.normals[2][2] * weights[2],
    ];
    let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    if length > 0.0 {
        normal = [normal[0] / length, normal[1] / length, normal[2] / length];
    }
    (point, normal)
}

fn angle(left: [f32; 3], right: [f32; 3]) -> f32 {
    // Read the vectors in double precision: acos of a unit vector's dot with
    // itself in single precision reads as a large angle near one.
    let dot: f64 = (0..3)
        .map(|axis| f64::from(left[axis]) * f64::from(right[axis]))
        .sum();
    let cross = [
        f64::from(left[1]) * f64::from(right[2]) - f64::from(left[2]) * f64::from(right[1]),
        f64::from(left[2]) * f64::from(right[0]) - f64::from(left[0]) * f64::from(right[2]),
        f64::from(left[0]) * f64::from(right[1]) - f64::from(left[1]) * f64::from(right[0]),
    ];
    let sine = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
    sine.atan2(dot).to_degrees() as f32
}

#[test]
fn the_direction_map_matches_the_light_model_at_every_texel() {
    if skip() {
        return;
    }
    let (bake, description) = description(Some(16), true, None, "model");
    let output = temp_dir("model-out");
    let report = run_bake(
        &options(&bake, &output, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("the direction bake");
    assert_eq!(report.mode, TraceMode::Software);
    let direction = report.direction.as_ref().expect("a direction map");
    assert_eq!((direction.width, direction.height), (16, 16));
    assert_eq!(direction.lights, vec!["lamp"]);
    assert!(direction.range_cut);
    assert_eq!(direction.covered_texels, 16 * 16);
    assert_eq!(direction.rays, 16 * 16, "one ray for each light and texel");

    // The CPU model reads the same world and the same ligths, so every vector
    // must agree. Nothing blocks the floor's view of the lamp.
    let scene = tandoor_core::scene::Scene::load(
        analytic_dir().join("analytic.gltf"),
        &description.pages[0],
    )
    .expect("scene");
    let mut page = description.pages[0].clone();
    page.width = 16;
    page.height = 16;
    let raster = tandoor_core::raster::rasterise(&scene, &page).expect("raster");
    let lights: Vec<DirectionLight> = lights_for(&description, true).expect("lights");
    let stored = read_direction(
        &report
            .output
            .as_ref()
            .expect("an output folder")
            .direction
            .clone()
            .expect("a direction file"),
        16,
        16,
    );
    let mut worst = 0.0_f32;
    for texel in &raster.texels {
        let (point, normal) = texel_surface(&raster, texel);
        // The analytic floor is opaque and the lamp is clear of it, so the
        // visibility share is one at every texel.
        let expected = unit_or_zero(direction_sum(point, normal, &lights, |_, _, _| 1.0));
        let actual = stored[texel.page as usize];
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() < 1e-5,
                "texel {} axis {axis}: {actual:?} against {expected:?}",
                texel.page
            );
        }
        let texel_angle = angle(actual, expected);
        if texel_angle > 1e-3 {
            eprintln!(
                "texel {}: actual {actual:?} expected {expected:?} angle {texel_angle}",
                texel.page
            );
        }
        worst = worst.max(texel_angle);
    }
    assert!(worst < 1e-3, "the worst angle is {worst} degrees");

    let _ = std::fs::remove_file(&bake);
    let _ = std::fs::remove_dir_all(&output);
}

/// The hardware and software paths share the weight arithmetic, so they can
/// differ only where a shadow ray's edge rounds differently. The comparison
/// keeps every component within f32 rounding and reports the worst angle.
#[test]
fn the_hardware_and_software_paths_agree() {
    if skip() {
        return;
    }
    if !devices().iter().any(|device| device.ray_query) {
        tandoor_gpu::skip_without_ray_queries("no adapter with ray queries");
        return;
    }
    let (bake, _) = description(Some(32), true, None, "both");
    let software_out = temp_dir("both-software");
    let hardware_out = temp_dir("both-hardware");
    let software = run_bake(
        &options(&bake, &software_out, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("software direction");
    let hardware = run_bake(
        &options(&bake, &hardware_out, false),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("hardware direction");
    assert_eq!(software.mode, TraceMode::Software);
    assert_eq!(hardware.mode, TraceMode::Hardware);

    let software_path = software
        .output
        .as_ref()
        .expect("software output")
        .direction
        .clone()
        .expect("software direction file");
    let hardware_path = hardware
        .output
        .as_ref()
        .expect("hardware output")
        .direction
        .clone()
        .expect("hardware direction file");
    let software_values = read_direction(&software_path, 32, 32);
    let hardware_values = read_direction(&hardware_path, 32, 32);
    let mut worst = 0.0_f32;
    for (index, (left, right)) in software_values.iter().zip(&hardware_values).enumerate() {
        for axis in 0..3 {
            assert!(
                (left[axis] - right[axis]).abs() < 1e-5,
                "texel {index} axis {axis}: {left:?} against {right:?}"
            );
        }
        worst = worst.max(angle(*left, *right));
    }
    assert!(worst < 1e-3, "the worst hardware/software angle is {worst}");

    let _ = std::fs::remove_file(&bake);
    let _ = std::fs::remove_dir_all(&software_out);
    let _ = std::fs::remove_dir_all(&hardware_out);
}

#[test]
fn a_second_bake_writes_the_same_file() {
    if skip() {
        return;
    }
    let (bake, _) = description(Some(8), true, None, "twice");
    let first_out = temp_dir("twice-first");
    let second_out = temp_dir("twice-second");
    let first = run_bake(
        &options(&bake, &first_out, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("the first bake");
    let second = run_bake(
        &options(&bake, &second_out, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("the second bake");
    let first_path = first
        .output
        .as_ref()
        .expect("the first output")
        .direction
        .clone()
        .expect("a direction file");
    let second_path = second
        .output
        .as_ref()
        .expect("the second output")
        .direction
        .clone()
        .expect("a direction file");
    assert_eq!(
        std::fs::read(&first_path).expect("the first file"),
        std::fs::read(&second_path).expect("the second file"),
        "the same inputs must write the same direction file"
    );

    let _ = std::fs::remove_file(&bake);
    let _ = std::fs::remove_dir_all(&first_out);
    let _ = std::fs::remove_dir_all(&second_out);
}

#[test]
fn the_range_cut_and_its_absence_change_a_texel() {
    if skip() {
        return;
    }
    // The lamp sits about 1.9 m from the floor, beyond a one-metre range.
    let (cut_bake, _) = description(Some(8), true, Some(1.0), "cut");
    let (open_bake, _) = description(Some(8), false, Some(1.0), "open");
    let cut_out = temp_dir("cut-out");
    let open_out = temp_dir("open-out");
    let cut = run_bake(
        &options(&cut_bake, &cut_out, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("the cut bake");
    let open = run_bake(
        &options(&open_bake, &open_out, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("the open bake");

    let cut_direction = cut.direction.as_ref().expect("the cut map");
    let open_direction = open.direction.as_ref().expect("the open map");
    assert!(cut_direction.range_cut);
    assert!(!open_direction.range_cut);
    assert_eq!(
        cut_direction.zero_vectors, cut_direction.covered_texels,
        "no light reaches the floor inside the cut"
    );
    assert_eq!(open_direction.zero_vectors, 0, "the unbounded lamp reaches");

    let open_path = open
        .output
        .as_ref()
        .expect("the open output")
        .direction
        .clone()
        .expect("a direction file");
    let values = read_direction(&open_path, 8, 8);
    assert!(
        values.iter().all(|value| value[1] > 0.5),
        "the unbounded lamp points the floor upward: {values:?}"
    );

    let _ = std::fs::remove_file(&cut_bake);
    let _ = std::fs::remove_file(&open_bake);
    let _ = std::fs::remove_dir_all(&cut_out);
    let _ = std::fs::remove_dir_all(&open_out);
}

#[test]
fn the_default_size_is_half_the_shipped_page() {
    if skip() {
        return;
    }
    let (bake, _) = description(None, true, None, "default-size");
    let output = temp_dir("default-size-out");
    let report = run_bake(
        &options(&bake, &output, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("the default-size bake");
    let direction = report.direction.as_ref().expect("a direction map");
    assert_eq!((direction.width, direction.height), (16, 16));

    let manifest =
        std::fs::read_to_string(output.join("analytic.manifest.json")).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["direction"]["size"], 16);
    assert_eq!(value["direction"]["rangeCut"], true);
    assert_eq!(value["direction"]["lights"], serde_json::json!(["lamp"]));
    assert_eq!(value["direction"]["deterministic"], true);
    assert_eq!(value["outputs"][1]["kind"], "direction");
    assert!(
        value["outputs"][1]["file"]
            .as_str()
            .expect("a file")
            .ends_with("-direction.exr")
    );
    assert_eq!(value["audit"]["sampledSizes"], serde_json::json!([16, 32]));
    assert_eq!(value["audit"]["coarsestSize"], 16);

    let _ = std::fs::remove_file(&bake);
    let _ = std::fs::remove_dir_all(&output);
}

#[test]
fn a_direction_file_path_is_kept() {
    if skip() {
        return;
    }
    let (bake, _) = description(Some(8), true, None, "named-file");
    let output = temp_dir("named-file-out");
    let named = output.join("custom-vectors.exr");
    let mut options = options(&bake, &output, true);
    options.direction = DirectionOutput::File(named.clone());
    let report =
        run_bake(&options, &CancellationToken::new(), |_| {}).expect("the named direction");
    assert_eq!(
        report.output.as_ref().expect("an output").direction,
        Some(named.clone())
    );
    assert!(named.is_file());
    let manifest =
        std::fs::read_to_string(output.join("analytic.manifest.json")).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["direction"]["file"], "custom-vectors.exr");
    assert_eq!(value["outputs"][1]["file"], "custom-vectors.exr");

    let _ = std::fs::remove_file(&bake);
    let _ = std::fs::remove_dir_all(&output);
}

#[test]
fn a_direction_choice_without_a_request_is_named() {
    if skip() {
        return;
    }
    let scene = analytic_dir().join("analytic.gltf");
    let mut description =
        BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("bake");
    description.scene.file = scene.display().to_string();
    description.direction = None;
    let bake_path = temp_json("no-request");
    std::fs::write(
        &bake_path,
        serde_json::to_string(&description).expect("json"),
    )
    .expect("write");
    let output = temp_dir("no-request-out");
    let mut options = options(&bake_path, &output, true);
    options.direction = DirectionOutput::Default;
    let error = run_bake(&options, &CancellationToken::new(), |_| {}).expect_err("no request");
    assert!(matches!(error, BakeError::NoDirectionSpec), "{error}");

    let _ = std::fs::remove_file(&bake_path);
    let _ = std::fs::remove_dir_all(&output);
}

/// A floor with a horizontal blocker plane above its centre.
///
/// The blocker spans the rays from every floor point to a lamp two units above
/// it, and no ray from the floor to a lamp three units to the side. Its
/// material's alpha decides how much of the blocked light passes.
struct BlockedScene {
    gltf: PathBuf,
    bake: PathBuf,
    description: BakeDescription,
}

fn blocked_light(name: &str, position: [f32; 3], cast_shadows: bool) -> Light {
    Light {
        name: name.to_owned(),
        kind: LightKind::Point,
        group: None,
        mode: None,
        position: Some(position),
        target: None,
        direction: None,
        color: [1.0, 1.0, 1.0],
        watts: 100.0,
        radius: 0.0,
        spot_size_deg: None,
        spot_blend: None,
        range: None,
        cast_shadows,
        area: None,
        width_direction: None,
    }
}

/// Append three-float vectors and return their offset in the buffer.
fn push_vectors(bin: &mut Vec<u8>, values: &[[f32; 3]]) -> usize {
    let start = bin.len();
    for value in values {
        for axis in value {
            bin.extend_from_slice(&axis.to_le_bytes());
        }
    }
    start
}

/// Append two-float vectors and return their offset in the buffer.
fn push_uvs(bin: &mut Vec<u8>, values: &[[f32; 2]]) -> usize {
    let start = bin.len();
    for value in values {
        for axis in value {
            bin.extend_from_slice(&axis.to_le_bytes());
        }
    }
    start
}

/// Append 16-bit indices at a four-byte boundary and return their offset.
fn push_indices(bin: &mut Vec<u8>, values: &[u16]) -> usize {
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let start = bin.len();
    for value in values {
        bin.extend_from_slice(&value.to_le_bytes());
    }
    start
}

fn blocked_scene(alpha: f32, lights: Vec<Light>, tag: &str) -> BlockedScene {
    // One tall triangle covers the rays to the overhead lamp and clears the
    // rays to the side lamp. One triangle has no shared edge for a ray to land
    // exactly on, where the software and hardware paths may round apart.
    scene_with_barrier(
        alpha,
        [[-0.7, 1.5, -0.7], [0.7, 1.5, -0.7], [0.0, 1.5, 10.0]],
        lights,
        tag,
    )
}

fn scene_with_barrier(
    alpha: f32,
    barrier: [[f32; 3]; 3],
    lights: Vec<Light>,
    tag: &str,
) -> BlockedScene {
    scene_with_barrier_mesh(
        alpha,
        &barrier,
        &[0, 1, 2],
        [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        lights,
        tag,
    )
}

/// The floor's light-map coordinates. The default covers the whole unit
/// square; a tiny chart exercises sub-sample-only edge texels.
fn scene_with_barrier_mesh(
    alpha: f32,
    barrier: &[[f32; 3]],
    barrier_indices: &[u16],
    floor_light_uvs: [[f32; 2]; 4],
    lights: Vec<Light>,
    tag: &str,
) -> BlockedScene {
    let dir = temp_dir(tag);
    let floor_positions = [
        [-1.0, 0.0, -1.0],
        [1.0, 0.0, -1.0],
        [1.0, 0.0, 1.0],
        [-1.0, 0.0, 1.0],
    ];
    let floor_normals = [[0.0, 1.0, 0.0]; 4];
    let floor_uvs = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    let floor_indices: [u16; 6] = [0, 1, 2, 0, 2, 3];
    let barrier_normals = vec![[0.0, 1.0, 0.0]; barrier.len()];
    let mut barrier_min = barrier[0];
    let mut barrier_max = barrier[0];
    for point in barrier {
        for axis in 0..3 {
            barrier_min[axis] = barrier_min[axis].min(point[axis]);
            barrier_max[axis] = barrier_max[axis].max(point[axis]);
        }
    }

    let mut bin = Vec::new();
    let floor_position_at = push_vectors(&mut bin, &floor_positions);
    let floor_normal_at = push_vectors(&mut bin, &floor_normals);
    let floor_uv_at = push_uvs(&mut bin, &floor_uvs);
    let floor_light_uv_at = push_uvs(&mut bin, &floor_light_uvs);
    let floor_index_at = push_indices(&mut bin, &floor_indices);
    let barrier_position_at = push_vectors(&mut bin, barrier);
    let barrier_normal_at = push_vectors(&mut bin, &barrier_normals);
    let barrier_index_at = push_indices(&mut bin, barrier_indices);
    let bin_path = dir.join("scene.bin");
    std::fs::write(&bin_path, &bin).expect("write the scene buffer");

    let document = serde_json::json!({
        "asset": { "version": "2.0", "generator": "tandoor direction test" },
        "scene": 0,
        "scenes": [{ "nodes": [0, 1] }],
        "nodes": [
            { "name": "floor", "mesh": 0 },
            { "name": "blocker", "mesh": 1 },
        ],
        "meshes": [
            { "name": "floor", "primitives": [{
                "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2, "TEXCOORD_1": 3 },
                "indices": 4,
                "material": 0,
            }] },
            { "name": "blocker", "primitives": [{
                "attributes": { "POSITION": 5, "NORMAL": 6 },
                "indices": 7,
                "material": 1,
            }] },
        ],
        "materials": [
            { "name": "white", "pbrMetallicRoughness": {
                "baseColorFactor": [1.0, 1.0, 1.0, 1.0], "metallicFactor": 0.0, "roughnessFactor": 1.0,
            } },
            {
                "name": "barrier",
                "doubleSided": true,
                "alphaMode": if alpha < 1.0 { "BLEND" } else { "OPAQUE" },
                "pbrMetallicRoughness": {
                    "baseColorFactor": [1.0, 1.0, 1.0, alpha],
                    "metallicFactor": 0.0,
                    "roughnessFactor": 1.0,
                },
            },
        ],
        "buffers": [{ "uri": "scene.bin", "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": floor_position_at, "byteLength": 48, "target": 34962 },
            { "buffer": 0, "byteOffset": floor_normal_at, "byteLength": 48, "target": 34962 },
            { "buffer": 0, "byteOffset": floor_uv_at, "byteLength": 32, "target": 34962 },
            { "buffer": 0, "byteOffset": floor_light_uv_at, "byteLength": 32, "target": 34962 },
            { "buffer": 0, "byteOffset": floor_index_at, "byteLength": 12, "target": 34963 },
            { "buffer": 0, "byteOffset": barrier_position_at, "byteLength": barrier.len() * 12, "target": 34962 },
            { "buffer": 0, "byteOffset": barrier_normal_at, "byteLength": barrier.len() * 12, "target": 34962 },
            { "buffer": 0, "byteOffset": barrier_index_at, "byteLength": barrier_indices.len() * 2, "target": 34963 },
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
              "min": [-1.0, 0.0, -1.0], "max": [1.0, 0.0, 1.0] },
            { "bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2" },
            { "bufferView": 3, "componentType": 5126, "count": 4, "type": "VEC2" },
            { "bufferView": 4, "componentType": 5123, "count": 6, "type": "SCALAR" },
            { "bufferView": 5, "componentType": 5126, "count": barrier.len(), "type": "VEC3",
              "min": [barrier_min[0], barrier_min[1], barrier_min[2]],
              "max": [barrier_max[0], barrier_max[1], barrier_max[2]] },
            { "bufferView": 6, "componentType": 5126, "count": barrier.len(), "type": "VEC3" },
            { "bufferView": 7, "componentType": 5123, "count": barrier_indices.len(), "type": "SCALAR" },
        ],
    });
    let gltf = dir.join("scene.gltf");
    std::fs::write(&gltf, serde_json::to_string(&document).expect("glTF JSON"))
        .expect("write the glTF");

    let names: Vec<String> = lights.iter().map(|light| light.name.clone()).collect();
    let mut description = BakeDescription {
        schema_version: SCHEMA_VERSION,
        scene: SceneRef {
            file: gltf.display().to_string(),
            unit_scale: 1.0,
        },
        pages: vec![Page {
            name: "blocked".to_owned(),
            width: 32,
            height: 32,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            targets: vec!["floor".to_owned()],
            blockers: vec!["blocker".to_owned()],
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
            chart_margin_texels: Default::default(),
        }],
        lights,
        groups: Vec::new(),
        direction: Some(DirectionSpec {
            lights: names,
            weighting: "luminance".to_owned(),
            size: Some(32),
            range_cut: true,
        }),
        settings: Settings::default(),
        sources: BTreeMap::new(),

        materials: BTreeMap::new(),
    };
    description.settings.samples = 1;
    description.settings.bounces = 0;
    description.settings.diffuse_bounces = 0;
    description.settings.glossy_bounces = 0;
    description.settings.indirect_clamp = 0.0;
    let bake = dir.join("bake.json");
    std::fs::write(&bake, serde_json::to_string(&description).expect("json")).expect("write");

    BlockedScene {
        gltf,
        bake,
        description,
    }
}

/// A floor whose light-map chart is a thin diagonal sliver. Its edges cut
/// through texel centres at 32, so the rasteriser emits sub-sample-only edge
/// shading points that are not chart.
fn tiny_chart_scene(lights: Vec<Light>, tag: &str) -> BlockedScene {
    scene_with_barrier_mesh(
        1.0,
        &[[-0.7, 1.5, -0.7], [0.7, 1.5, -0.7], [0.0, 1.5, 10.0]],
        &[0, 1, 2],
        [[0.0, 0.0], [0.5, 0.02], [0.5, 0.0], [0.0, 0.02]],
        lights,
        tag,
    )
}

fn bake_blocked(scene: &BlockedScene, tag: &str) -> Vec<[f32; 3]> {
    bake_blocked_with(scene, tag, true)
}

fn bake_blocked_with(scene: &BlockedScene, tag: &str, software: bool) -> Vec<[f32; 3]> {
    let output = temp_dir(tag);
    let options = BakeOptions {
        scene: scene.gltf.clone(),
        bake: scene.bake.clone(),
        page: PageSelection::Index(0),
        shipped_size: Some(32),
        sampled_sizes: Vec::new(),
        samples: Some(1),
        software,
        output: Some(OutputTarget::Folder(output.clone())),
        force: true,
        max_outside_chart_share: None,
        direction: DirectionOutput::Description,
        footprint_distance: None,
        diagnostics: None,
        rows: None,
    };
    let report = run_bake(&options, &CancellationToken::new(), |_| {}).expect("the blocked bake");
    let path = report
        .output
        .as_ref()
        .expect("an output folder")
        .direction
        .clone()
        .expect("a direction file");
    read_direction(&path, 32, 32)
}

/// A page that emissive surfaces alone light needs no lamp. The direction map
/// holds lamp directions, so it is zero there.
#[test]
fn an_emissive_surface_lights_a_page_without_a_lamp() {
    if skip() {
        return;
    }
    let mut scene = blocked_scene(1.0, Vec::new(), "emission-only");
    let write = |description: &BakeDescription| {
        let text = serde_json::to_string(description).expect("json");
        std::fs::write(&scene.bake, text).expect("write");
    };
    let description = &mut scene.description;
    description.settings.samples = 64;
    description.settings.bounces = 1;
    description.settings.diffuse_bounces = 1;
    write(description);
    let output = temp_dir("emission-only-out");
    let mut options = options(&scene.bake, &output, true);
    options.scene = scene.gltf.clone();
    options.samples = None;
    let refused = |options: &BakeOptions| {
        let error = run_bake(options, &CancellationToken::new(), |_| {}).expect_err("a dark page");
        assert!(
            matches!(&error, BakeError::NoLights { page } if page == "blocked"),
            "{error}"
        );
    };
    refused(&options);

    description.materials.insert(
        "barrier".to_owned(),
        MaterialOverride {
            emissive: Some([1.0, 0.5, 0.25]),
            emission_strength: Some(4.0),
            ..MaterialOverride::default()
        },
    );
    // Without a diffuse bounce no texel sees the emission.
    description.settings.diffuse_bounces = 0;
    write(description);
    refused(&options);

    description.settings.diffuse_bounces = 1;
    write(description);
    let hardware = devices().iter().any(|device| device.ray_query);
    if !hardware {
        tandoor_gpu::skip_without_ray_queries("the emission-only bake on the hardware path");
    }
    for software in std::iter::once(true).chain(hardware.then_some(false)) {
        options.software = software;
        let report =
            run_bake(&options, &CancellationToken::new(), |_| {}).expect("the emission-only bake");
        let files = report.output.as_ref().expect("the files");
        let radiance = read_direction(&files.radiance, 32, 32);
        for channel in 0..3 {
            let mean: f32 = radiance.iter().map(|texel| texel[channel]).sum::<f32>() / 1024.0;
            let emission = 4.0 / (1 << channel) as f32;
            assert!(
                mean > 0.05 * emission && mean < emission,
                "channel {channel}: {mean}"
            );
        }
        let direction = report.direction.as_ref().expect("a direction map");
        assert!(direction.lights.is_empty());
        assert_eq!(direction.zero_vectors, 32 * 32);
        let map = files.direction.as_ref().expect("the direction file");
        assert!(
            read_direction(map, 32, 32)
                .iter()
                .all(|texel| *texel == [0.0; 3])
        );
    }
}

/// The CPU model's map for a description, given the direction visibility.
fn expected_blocked(
    description: &BakeDescription,
    visibility: impl Fn(&DirectionLight, [f32; 3], f32) -> f32,
) -> Vec<[f32; 3]> {
    let page = &description.pages[0];
    let scene =
        tandoor_core::scene::Scene::load(std::path::Path::new(&description.scene.file), page)
            .expect("the blocked scene");
    let raster = tandoor_core::raster::rasterise(&scene, page).expect("the blocked raster");
    let page_lights = description
        .lights_for_page(page)
        .expect("the page's selected lights");
    let lights = tandoor_core::direction::lights_for_page(description, &page_lights, true)
        .expect("the direction lights");
    let mut expected = vec![[0.0; 3]; (page.width * page.height) as usize];
    for texel in &raster.texels {
        let (point, normal) = texel_surface(&raster, texel);
        expected[texel.page as usize] =
            unit_or_zero(direction_sum(point, normal, &lights, &visibility));
    }
    expected
}

#[test]
fn a_shadow_casting_light_behind_a_blocker_is_stopped() {
    if skip() {
        return;
    }
    let scene = blocked_scene(
        1.0,
        vec![blocked_light("lamp", [0.0, 3.0, 0.0], true)],
        "opaque",
    );
    let stored = bake_blocked(&scene, "opaque-out");
    assert!(
        stored.iter().all(|value| *value == [0.0; 3]),
        "every texel is blocked: {:?}",
        stored.iter().find(|value| **value != [0.0; 3])
    );
}

#[test]
fn a_shadowless_light_behind_a_blocker_still_contributes() {
    if skip() {
        return;
    }
    let scene = blocked_scene(
        1.0,
        vec![blocked_light("lamp", [0.0, 3.0, 0.0], false)],
        "shadowless",
    );
    let stored = bake_blocked(&scene, "shadowless-out");
    let expected = expected_blocked(&scene.description, |_, _, _| 1.0);
    assert!(stored.iter().any(|value| *value != [0.0; 3]));
    for (texel, (actual, expected)) in stored.iter().zip(&expected).enumerate() {
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() < 1e-5,
                "texel {texel} axis {axis}: {actual:?} against {expected:?}"
            );
        }
    }
}

/// The direction map holds where a target's light comes from, so the target's
/// own alpha and the setting that stores it leave the map alone.
#[test]
fn a_targets_own_alpha_leaves_its_directions_alone() {
    if skip() {
        return;
    }
    let lights = vec![
        blocked_light("behind", [0.0, 3.0, 0.0], true),
        blocked_light("clear", [3.0, 2.0, 0.0], true),
    ];
    let mut scene = blocked_scene(0.5, lights, "own-alpha");
    let expected = bake_blocked(&scene, "own-alpha-opaque-out");
    assert!(expected.iter().any(|value| *value != [0.0; 3]));

    let text = std::fs::read_to_string(&scene.gltf).expect("the glTF");
    let mut document: serde_json::Value = serde_json::from_str(&text).expect("glTF JSON");
    let floor = &mut document["materials"][0];
    floor["alphaMode"] = "BLEND".into();
    floor["pbrMetallicRoughness"]["baseColorFactor"][3] = 0.4.into();
    std::fs::write(&scene.gltf, document.to_string()).expect("write the glTF");
    for premultiply in [false, true] {
        scene.description.settings.premultiply_alpha = premultiply;
        let text = serde_json::to_string(&scene.description).expect("json");
        std::fs::write(&scene.bake, text).expect("write");
        let stored = bake_blocked(&scene, &format!("own-alpha-{premultiply}-out"));
        assert_eq!(stored, expected, "premultiplyAlpha {premultiply}");
    }
}

#[test]
fn a_half_alpha_blocker_keeps_half_the_light() {
    if skip() {
        return;
    }
    // The "behind" lamp's rays cross the barrier; the "clear" lamp stands
    // beyond its edge. The barrier keeps half the behind lamp's weight.
    let lights = vec![
        blocked_light("behind", [0.0, 3.0, 0.0], true),
        blocked_light("clear", [3.0, 2.0, 0.0], true),
    ];
    let half = blocked_scene(0.5, lights.clone(), "half");
    let opaque = blocked_scene(1.0, lights, "half-opaque");
    let half_stored = bake_blocked(&half, "half-out");
    let opaque_stored = bake_blocked(&opaque, "half-opaque-out");

    let half_expected = expected_blocked(&half.description, |light, _, _| {
        if light.name == "behind" { 0.5 } else { 1.0 }
    });
    let opaque_expected = expected_blocked(&opaque.description, |light, _, _| {
        if light.name == "behind" { 0.0 } else { 1.0 }
    });
    for (texel, ((actual, expected), opaque)) in half_stored
        .iter()
        .zip(&half_expected)
        .zip(&opaque_stored)
        .enumerate()
    {
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() < 1e-5,
                "half-alpha texel {texel} axis {axis}: {actual:?} against {expected:?}"
            );
        }
        let _ = opaque;
    }
    assert!(half_stored.iter().any(|value| *value != [0.0; 3]));
    // The opaque barrier hides the behind lamp, so the two maps differ where
    // that lamp's light mattered.
    let differing = half_stored
        .iter()
        .zip(&opaque_stored)
        .filter(|(half, opaque)| angle(**half, **opaque) > 0.1)
        .count();
    assert!(
        differing > half_stored.len() / 2,
        "the half share must change the mix: {differing} of {} texels",
        half_stored.len()
    );
    for (texel, (actual, expected)) in opaque_stored.iter().zip(&opaque_expected).enumerate() {
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() < 1e-5,
                "opaque texel {texel} axis {axis}: {actual:?} against {expected:?}"
            );
        }
    }
}

#[test]
fn a_blocker_inside_the_reference_minimum_does_not_block() {
    if skip() {
        return;
    }
    // The reference tool starts its ray half an offset along it. The scene
    // diagonal here is about 21.3 m, so the offset is about 2.13 mm and the
    // tool's minimum about 1.07 mm. A blocker 1.16 mm above the origin lies
    // inside that minimum: it is skipped. Without the alignment the shared
    // 0.1 mm minimum would hit it and this map would be zero. It also lies
    // above the surface normal's full offset.
    let barrier = [
        [-1.2, 2.25e-3, -1.2],
        [1.2, 2.25e-3, -1.2],
        [0.0, 2.25e-3, 20.0],
    ];
    let scene = scene_with_barrier(
        1.0,
        barrier,
        vec![blocked_light("lamp", [0.0, 3.0, 0.0], true)],
        "thin",
    );
    let stored = bake_blocked(&scene, "thin-out");
    assert!(
        stored.iter().any(|value| *value != [0.0; 3]),
        "a blocker inside the reference minimum must not block"
    );
    let expected = expected_blocked(&scene.description, |_, _, _| 1.0);
    for (texel, (actual, expected)) in stored.iter().zip(&expected).enumerate() {
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() < 1e-4,
                "thin blocker texel {texel} axis {axis}: {actual:?} against {expected:?}"
            );
        }
    }
}

#[test]
fn a_light_closer_than_the_offset_is_not_self_blocked() {
    if skip() {
        return;
    }
    // A light just above the floor sits inside the normal offset and the ray's
    // far end is negative. The visibility must stay one and the direction
    // finite instead of producing a zero or a NaN.
    let scene = blocked_scene(
        1.0,
        vec![blocked_light("lamp", [0.0, 1e-4, 0.0], true)],
        "close-light",
    );
    let stored = bake_blocked(&scene, "close-light-out");
    let expected = expected_blocked(&scene.description, |_, _, _| 1.0);
    for (texel, (actual, expected)) in stored.iter().zip(&expected).enumerate() {
        for axis in 0..3 {
            assert!(actual[axis].is_finite(), "texel {texel} is not finite");
            assert!(
                (actual[axis] - expected[axis]).abs() < 1e-4,
                "close light texel {texel} axis {axis}: {actual:?} against {expected:?}"
            );
        }
    }
}

#[test]
fn an_empty_direction_set_uses_the_pages_rig() {
    if skip() {
        return;
    }
    // The page names one group; a second light sits outside it. The direction
    // request names no lights, so it reads the page's rig and must record only
    // that rig, not the whole description.
    let mut description =
        BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("bake");
    let dir = temp_dir("page-rig");
    std::fs::copy(
        analytic_dir().join("analytic.bin"),
        dir.join("analytic.bin"),
    )
    .expect("copy the scene buffer");
    let scene_path = dir.join("analytic.gltf");
    std::fs::copy(analytic_dir().join("analytic.gltf"), &scene_path).expect("copy the scene");
    description.scene.file = scene_path.display().to_string();
    description.pages[0].light_groups = vec!["bake".to_owned()];
    description.groups.push(tandoor_core::bake::LightGroup {
        name: "other".to_owned(),
        mode: tandoor_core::bake::LightMode::Indirect,
    });
    let mut extra = description.lights[0].clone();
    extra.name = "extra".to_owned();
    extra.group = Some("other".to_owned());
    extra.position = Some([2.0, 2.0, 2.0]);
    description.lights.push(extra);
    description.direction = Some(DirectionSpec {
        lights: Vec::new(),
        weighting: "luminance".to_owned(),
        size: Some(8),
        range_cut: true,
    });
    description.settings.samples = 1;
    description.settings.bounces = 0;
    description.settings.diffuse_bounces = 0;
    description.settings.glossy_bounces = 0;
    let bake_path = dir.join("bake.json");
    std::fs::write(
        &bake_path,
        serde_json::to_string(&description).expect("json"),
    )
    .expect("write");
    let output = dir.join("out");
    let mut options = options(&bake_path, &output, true);
    options.scene = scene_path;
    let report = run_bake(&options, &CancellationToken::new(), |_| {}).expect("the page-rig bake");
    let direction = report.direction.as_ref().expect("a direction map");
    assert_eq!(
        direction.lights,
        vec!["lamp"],
        "the page's rig, not the whole description"
    );
    let manifest =
        std::fs::read_to_string(output.join("analytic.manifest.json")).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["direction"]["lights"], serde_json::json!(["lamp"]));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_shared_blocker_edge_blocks_on_both_paths() {
    if skip() {
        return;
    }
    if !devices().iter().any(|device| device.ray_query) {
        tandoor_gpu::skip_without_ray_queries("no adapter with ray queries");
        return;
    }
    // The quad is split along x = z. The overhead lamp's rays from the floor's
    // diagonal texels cross that shared edge exactly, where a zero barycentric
    // test rejects both triangles and lets the light through. The software
    // variant must accept the edge, as the core hierarchy and the hardware
    // ray query do.
    let barrier = [
        [-0.6, 1.5, -0.6],
        [0.6, 1.5, -0.6],
        [0.6, 1.5, 0.6],
        [-0.6, 1.5, 0.6],
    ];
    let scene = scene_with_barrier_mesh(
        1.0,
        &barrier,
        &[0, 1, 2, 0, 2, 3],
        [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        vec![blocked_light("lamp", [0.0, 3.0, 0.0], true)],
        "shared-edge",
    );
    let software = bake_blocked_with(&scene, "shared-edge-sw", true);
    let hardware = bake_blocked_with(&scene, "shared-edge-hw", false);
    assert!(
        software.iter().all(|value| *value == [0.0; 3]),
        "the quad blocks every ray, including the shared edge"
    );
    assert_eq!(
        software, hardware,
        "the two paths agree on a shared blocker edge"
    );
}

#[test]
fn a_placement_rotates_the_direction_map_and_leaves_radiance() {
    if skip() {
        return;
    }
    let (plain_bake, _) = description(Some(16), true, None, "placement-plain");
    let (placed_bake, mut placed) = description(Some(16), true, None, "placement-rotated");
    // A quarter turn about z, a uniform scale of two and a translation. Only
    // the rotation may change a unit direction.
    placed.pages[0].placement = Some([
        [0.0, -2.0, 0.0, 5.0],
        [2.0, 0.0, 0.0, -3.0],
        [0.0, 0.0, 2.0, 7.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    std::fs::write(&placed_bake, serde_json::to_string(&placed).expect("json"))
        .expect("rewrite the placed description");

    let plain_out = temp_dir("placement-plain-out");
    let placed_out = temp_dir("placement-rotated-out");
    let plain = run_bake(
        &options(&plain_bake, &plain_out, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("the plain bake");
    let rotated = run_bake(
        &options(&placed_bake, &placed_out, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("the placed bake");

    let plain_paths = plain.output.as_ref().expect("the plain output");
    let rotated_paths = rotated.output.as_ref().expect("the placed output");
    let plain_direction = read_direction(
        &plain_paths.direction.clone().expect("a direction file"),
        16,
        16,
    );
    let rotated_direction = read_direction(
        &rotated_paths.direction.clone().expect("a direction file"),
        16,
        16,
    );
    for (texel, (plain, rotated)) in plain_direction.iter().zip(&rotated_direction).enumerate() {
        let expected = unit_or_zero([-plain[1], plain[0], plain[2]]);
        for axis in 0..3 {
            assert!(
                (rotated[axis] - expected[axis]).abs() < 1e-5,
                "texel {texel} axis {axis}: {rotated:?} against {expected:?} from {plain:?}"
            );
        }
    }

    // Radiance is UV-based and frame-independent, so the placement leaves it
    // byte-identical.
    assert_eq!(
        std::fs::read(&plain_paths.radiance).expect("the plain radiance"),
        std::fs::read(&rotated_paths.radiance).expect("the placed radiance"),
        "the placement must not touch radiance"
    );

    let manifest = std::fs::read_to_string(&rotated_paths.manifest).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(
        value["direction"]["placement"],
        serde_json::json!([
            [0.0, -2.0, 0.0, 5.0],
            [2.0, 0.0, 0.0, -3.0],
            [0.0, 0.0, 2.0, 7.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    );

    let _ = std::fs::remove_file(&plain_bake);
    let _ = std::fs::remove_file(&placed_bake);
    let _ = std::fs::remove_dir_all(&plain_out);
    let _ = std::fs::remove_dir_all(&placed_out);
}

#[test]
fn an_identity_placement_writes_the_current_map() {
    if skip() {
        return;
    }
    let (plain_bake, _) = description(Some(8), true, None, "identity-plain");
    let (identity_bake, mut identity) = description(Some(8), true, None, "identity-matrix");
    identity.pages[0].placement = Some([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    std::fs::write(
        &identity_bake,
        serde_json::to_string(&identity).expect("json"),
    )
    .expect("rewrite the identity description");

    let plain_out = temp_dir("identity-plain-out");
    let identity_out = temp_dir("identity-matrix-out");
    let plain = run_bake(
        &options(&plain_bake, &plain_out, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("the plain bake");
    let placed = run_bake(
        &options(&identity_bake, &identity_out, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect("the identity bake");

    let plain_path = plain
        .output
        .as_ref()
        .expect("the plain output")
        .direction
        .clone()
        .expect("a direction file");
    let identity_path = placed
        .output
        .as_ref()
        .expect("the identity output")
        .direction
        .clone()
        .expect("a direction file");
    assert_eq!(
        std::fs::read(&plain_path).expect("the plain file"),
        std::fs::read(&identity_path).expect("the identity file"),
        "the identity placement must write the current map"
    );

    let _ = std::fs::remove_file(&plain_bake);
    let _ = std::fs::remove_file(&identity_bake);
    let _ = std::fs::remove_dir_all(&plain_out);
    let _ = std::fs::remove_dir_all(&identity_out);
}

#[test]
fn a_sheared_placement_is_refused_before_the_device() {
    if skip() {
        return;
    }
    let (bake, mut description) = description(Some(8), true, None, "sheared-placement");
    description.pages[0].placement = Some([
        [1.0, 0.1, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    std::fs::write(&bake, serde_json::to_string(&description).expect("json"))
        .expect("rewrite the sheared description");
    let output = temp_dir("sheared-placement-out");
    let error = run_bake(
        &options(&bake, &output, true),
        &CancellationToken::new(),
        |_| {},
    )
    .expect_err("a sheared placement");
    let message = error.to_string();
    assert!(message.contains("placement"), "{message}");
    assert!(message.contains("shear"), "{message}");

    let _ = std::fs::remove_file(&bake);
    let _ = std::fs::remove_dir_all(&output);
}

/// The rotation matrix of a unit quaternion `(x, y, z, w)`.
fn quaternion_matrix([x, y, z, w]: [f32; 4]) -> [[f32; 4]; 4] {
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
            0.0,
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
            0.0,
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
            0.0,
        ],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

/// Hamilton product `left * right`.
fn multiply_quaternion(left: [f32; 4], right: [f32; 4]) -> [f32; 4] {
    let [lx, ly, lz, lw] = left;
    let [rx, ry, rz, rw] = right;
    [
        lw * rx + lx * rw + ly * rz - lz * ry,
        lw * ry - lx * rz + ly * rw + lz * rx,
        lw * rz + lx * ry - ly * rx + lz * rw,
        lw * rw - lx * rx - ly * ry - lz * rz,
    ]
}

/// Turn a vector by a unit quaternion.
fn rotate_quaternion(quaternion: [f32; 4], vector: [f32; 3]) -> [f32; 3] {
    let [x, y, z, w] = quaternion;
    let cross = |a: [f32; 3], b: [f32; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let axis = [x, y, z];
    let twice = cross(axis, vector).map(|value| 2.0 * value);
    let turned = [
        vector[0] + w * twice[0] + cross(axis, twice)[0],
        vector[1] + w * twice[1] + cross(axis, twice)[1],
        vector[2] + w * twice[2] + cross(axis, twice)[2],
    ];
    let length = (turned[0] * turned[0] + turned[1] * turned[1] + turned[2] * turned[2]).sqrt();
    [turned[0] / length, turned[1] / length, turned[2] / length]
}

/// A copy of the analytic scene whose only node carries a rotation.
fn rotated_analytic_scene(rotation: [f32; 4], tag: &str) -> PathBuf {
    let dir = temp_dir(tag);
    let text = std::fs::read_to_string(analytic_dir().join("analytic.gltf")).expect("the gltf");
    let mut value: serde_json::Value = serde_json::from_str(&text).expect("gltf json");
    value["nodes"][0]["rotation"] = serde_json::json!(rotation);
    std::fs::write(
        dir.join("analytic.gltf"),
        serde_json::to_string(&value).expect("gltf json"),
    )
    .expect("write the gltf");
    std::fs::copy(
        analytic_dir().join("analytic.bin"),
        dir.join("analytic.bin"),
    )
    .expect("copy the bin");
    dir.join("analytic.gltf")
}

/// The analytic description with a rotated scene, a rotated lamp and an
/// optional page placement.
fn composed_description(
    scene: &std::path::Path,
    rotation: [f32; 4],
    placement: Option<[[f32; 4]; 4]>,
    tag: &str,
) -> PathBuf {
    let mut description =
        BakeDescription::load(analytic_dir().join("analytic.bake.json")).expect("bake");
    description.scene.file = scene.display().to_string();
    description.settings.samples = 1;
    description.settings.bounces = 0;
    description.settings.diffuse_bounces = 0;
    description.settings.glossy_bounces = 0;
    let position = description.lights[0].position.expect("a lamp position");
    description.lights[0].position = Some(rotate_quaternion(rotation, position));
    description.direction = Some(DirectionSpec {
        lights: vec!["lamp".to_owned()],
        weighting: "luminance".to_owned(),
        size: Some(16),
        range_cut: true,
    });
    description.pages[0].placement = placement;
    let path = temp_json(tag);
    std::fs::write(&path, serde_json::to_string(&description).expect("json")).expect("write");
    path
}

#[test]
fn a_page_placement_composes_after_a_glb_prop_transform() {
    if skip() {
        return;
    }
    let root_half = std::f32::consts::FRAC_1_SQRT_2;
    // The GLB node and its lamp carry a quarter turn about Y.
    let glb_rotation = [0.0, root_half, 0.0, root_half];
    // The page placement adds a quarter turn about Z.
    let page_rotation = [0.0, 0.0, root_half, root_half];
    let both = multiply_quaternion(page_rotation, glb_rotation);

    // A: the GLB carries only the prop turn; the page placement follows.
    let scene_a = rotated_analytic_scene(glb_rotation, "compose-glb");
    let bake_a = composed_description(
        &scene_a,
        glb_rotation,
        Some(quaternion_matrix(page_rotation)),
        "compose-a",
    );
    // B: the GLB carries the composed turn and there is no page placement, so
    // the two bakes describe the same final world.
    let scene_b = rotated_analytic_scene(both, "compose-both");
    let bake_b = composed_description(&scene_b, both, None, "compose-b");

    let out_a = temp_dir("compose-a-out");
    let out_b = temp_dir("compose-b-out");
    let mut options_a = options(&bake_a, &out_a, true);
    options_a.scene = scene_a;
    let mut options_b = options(&bake_b, &out_b, true);
    options_b.scene = scene_b;
    let report_a =
        run_bake(&options_a, &CancellationToken::new(), |_| {}).expect("the placed bake");
    let report_b =
        run_bake(&options_b, &CancellationToken::new(), |_| {}).expect("the composed bake");

    let direction_a = read_direction(
        &report_a
            .output
            .as_ref()
            .expect("an output")
            .direction
            .clone()
            .expect("a direction file"),
        16,
        16,
    );
    let direction_b = read_direction(
        &report_b
            .output
            .as_ref()
            .expect("an output")
            .direction
            .clone()
            .expect("a direction file"),
        16,
        16,
    );
    for (texel, (first, second)) in direction_a.iter().zip(&direction_b).enumerate() {
        for axis in 0..3 {
            assert!(
                (first[axis] - second[axis]).abs() < 1e-4,
                "texel {texel} axis {axis}: the page placement composed after the GLB transform \
                 gives {first:?}, but the composed GLB gives {second:?}"
            );
        }
    }

    let _ = std::fs::remove_dir_all(&out_a);
    let _ = std::fs::remove_dir_all(&out_b);
}

#[test]
fn the_zero_share_counts_chart_texels() {
    if skip() {
        return;
    }
    let scene = tiny_chart_scene(
        vec![blocked_light("lamp", [0.0, 3.0, 0.0], true)],
        "zero-share",
    );
    let page = &scene.description.pages[0];
    let loaded =
        tandoor_core::scene::Scene::load(std::path::Path::new(&scene.description.scene.file), page)
            .expect("the zero-share scene");
    let raster = tandoor_core::raster::rasterise(&loaded, page).expect("the zero-share raster");
    assert!(
        raster.shading_texels() > raster.valid_texels(),
        "the case needs sub-sample-only edge texels: {} shading, {} chart",
        raster.shading_texels(),
        raster.valid_texels()
    );

    let output = temp_dir("zero-share-out");
    let options = BakeOptions {
        scene: scene.gltf.clone(),
        bake: scene.bake.clone(),
        page: PageSelection::Index(0),
        shipped_size: Some(32),
        sampled_sizes: Vec::new(),
        samples: Some(1),
        software: true,
        output: Some(OutputTarget::Folder(output.clone())),
        force: true,
        max_outside_chart_share: None,
        direction: DirectionOutput::Description,
        footprint_distance: None,
        diagnostics: None,
        rows: None,
    };
    let report =
        run_bake(&options, &CancellationToken::new(), |_| {}).expect("the zero-share bake");
    let direction = report.direction.as_ref().expect("a direction map");

    // Every chart texel is blocked, so the zero count is the chart count. The
    // sub-sample-only shading texels are not chart and must not join either
    // side of the share; the old count could divide a larger numerator by this
    // chart count and pass 1.0.
    assert_eq!(direction.covered_texels, raster.valid_texels());
    assert_eq!(
        direction.zero_vectors, direction.covered_texels,
        "every chart texel is zero"
    );
    assert_eq!(direction.zero_share, 1.0);
    assert!(direction.zero_share <= 1.0);

    let paths = report.output.expect("the written files");
    let manifest = std::fs::read_to_string(paths.manifest).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(
        value["direction"]["zeroVectors"],
        value["direction"]["coveredTexels"]
    );
    let share = value["direction"]["zeroShare"].as_f64().expect("the share");
    assert!(share <= 1.0, "the share is {share}");

    let _ = std::fs::remove_dir_all(&output);
}
