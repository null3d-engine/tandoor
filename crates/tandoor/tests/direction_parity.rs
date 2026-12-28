//! Direction parity against the Null3D direction tool.
//!
//! The tool is the independent reference. This test is manual because it runs
//! the tool, which lives outside the workspace:
//!
//! ```sh
//! NULL3D_CLI=/path/to/null3d/packages/cli/bin/null3d.js \
//! TANDOOR_PARITY_GLB=/path/to/demo-with-degenerate-blocker-uvs.glb \
//!   cargo test --release -p tandoor --test direction_parity -- --ignored --nocapture
//! ```
//!
//! `NULL3D_CLI` names the tool's entry script; `bun` runs it.
//! `TANDOOR_PARITY_GLB` names a copy of the demo whose four blocker meshes keep
//! their geometry but carry no light-map area. The demo's blockers are not bake
//! targets, so their light-map coordinates span the whole atlas; the tool would
//! otherwise overwrite target texels with blocker surfaces.
//!
//! The tool has two visibility limitations: it has no shadowless-light flag,
//! and it treats every surface as opaque. The 1/5 degree gate therefore runs on
//! the configuration where both models agree: shadow-casting lights only, on a
//! copy whose materials are opaque. The other configurations report where and
//! how far the tool differs, and do not gate.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use tandoor::{
    BakeOptions, CancellationToken, DirectionOutput, OutputTarget, PageSelection, bake, devices,
};
use tandoor_core::bake::{BakeDescription, DirectionSpec, Light, LightKind};
use tandoor_core::light::area_width_axis;

fn demo_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo")
}

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!(
        "tandoor-direction-parity-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).expect("temp folder");
    dir
}

fn read_direction(path: &Path, width: usize, height: usize) -> Vec<[f32; 3]> {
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

fn angle(left: [f32; 3], right: [f32; 3]) -> f32 {
    let dot = f64::from(left[0]) * f64::from(right[0])
        + f64::from(left[1]) * f64::from(right[1])
        + f64::from(left[2]) * f64::from(right[2]);
    let cross = [
        f64::from(left[1]) * f64::from(right[2]) - f64::from(left[2]) * f64::from(right[1]),
        f64::from(left[2]) * f64::from(right[0]) - f64::from(left[0]) * f64::from(right[2]),
        f64::from(left[0]) * f64::from(right[1]) - f64::from(left[1]) * f64::from(right[0]),
    ];
    let sine = (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt();
    sine.atan2(dot).to_degrees() as f32
}

fn normalize(value: [f32; 3]) -> [f32; 3] {
    let length = (value[0] * value[0] + value[1] * value[1] + value[2] * value[2]).sqrt();
    if length > 0.0 {
        [value[0] / length, value[1] / length, value[2] / length]
    } else {
        [0.0; 3]
    }
}

/// A rectangle's width and height as the tool lays them out.
///
/// The tool takes no roll. Its width runs along z for a lamp that points
/// straight up or down, and is horizontal for any other.
fn tool_area(area: [f32; 2], direction: [f32; 3], width_axis: [f32; 3]) -> [f32; 2] {
    let axis = normalize(direction);
    let width = if axis[1].abs() < 0.99 {
        normalize([-axis[2], 0.0, axis[0]])
    } else {
        [0.0, 0.0, 1.0]
    };
    let along: f32 = (0..3).map(|part| width[part] * width_axis[part]).sum();
    match along.abs() {
        along if along > 0.999 => area,
        along if along < 0.001 => [area[1], area[0]],
        along => panic!("the tool cannot turn a lamp's sides: {along}"),
    }
}

/// The tool's light record for one description light.
fn tool_light(light: &Light) -> serde_json::Value {
    let position = light.position.unwrap_or([0.0; 3]);
    let mut record = serde_json::json!({
        "type": match light.kind {
            LightKind::Point => "point",
            LightKind::Spot => "spot",
            LightKind::Sun => "directional",
            LightKind::Area => "area",
        },
        "position": position,
        "color": light.color,
        "intensity": light.watts,
    });
    if let Some(range) = light.range {
        record["range"] = serde_json::json!(range);
    }
    match light.kind {
        LightKind::Sun => {
            record["direction"] = serde_json::json!(light.direction.unwrap_or([0.0, -1.0, 0.0]));
        }
        LightKind::Spot => {
            let target = light.target.unwrap_or(position);
            let axis = normalize([
                target[0] - position[0],
                target[1] - position[1],
                target[2] - position[2],
            ]);
            let half = (light.spot_size_deg.unwrap_or(0.0) * 0.5).to_radians();
            let blend = light.spot_blend.unwrap_or(0.0);
            record["direction"] = serde_json::json!(axis);
            record["innerConeAngle"] = serde_json::json!(half * (1.0 - blend));
            record["outerConeAngle"] = serde_json::json!(half);
        }
        LightKind::Area => {
            let direction = light.direction.unwrap_or([0.0, -1.0, 0.0]);
            let area = tool_area(
                light.area.unwrap_or([1.0, 1.0]),
                direction,
                area_width_axis(direction, light.width_direction),
            );
            record["direction"] = serde_json::json!(direction);
            record["width"] = serde_json::json!(area[0]);
            record["height"] = serde_json::json!(area[1]);
            record["samples"] = serde_json::json!(2);
        }
        LightKind::Point => {}
    }
    record
}

/// Write a copy of a GLB whose materials are all opaque.
///
/// The tool treats every surface as opaque for its direction shadow rays.
/// Removing the base colour's transparency makes the Tandoor visibility model
/// match, so the gate can test the weighting alone.
fn opaque_copy(source: &Path, destination: &Path) {
    let data = std::fs::read(source).expect("the parity scene");
    assert_eq!(
        u32::from_le_bytes(data[0..4].try_into().expect("magic")),
        0x4654_6C67,
        "a GLB"
    );
    let json_length = u32::from_le_bytes(data[12..16].try_into().expect("length")) as usize;
    let json = &data[20..20 + json_length];
    let bin_header = 20 + json_length;
    let bin_length =
        u32::from_le_bytes(data[bin_header..bin_header + 4].try_into().expect("length")) as usize;
    let bin = &data[bin_header + 8..bin_header + 8 + bin_length];

    let mut document: serde_json::Value = serde_json::from_slice(json).expect("the GLB's JSON");
    if let Some(materials) = document["materials"].as_array_mut() {
        for material in materials {
            material["alphaMode"] = serde_json::json!("OPAQUE");
            if let Some(factor) = material
                .pointer_mut("/pbrMetallicRoughness/baseColorFactor")
                .and_then(serde_json::Value::as_array_mut)
                && factor.len() == 4
            {
                factor[3] = serde_json::json!(1.0);
            }
        }
    }
    let mut json_bytes = serde_json::to_vec(&document).expect("the JSON");
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut bin_bytes = bin.to_vec();
    while !bin_bytes.len().is_multiple_of(4) {
        bin_bytes.push(0);
    }
    let total = 12 + 8 + json_bytes.len() + 8 + bin_bytes.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&0x4654_6C67_u32.to_le_bytes());
    out.extend_from_slice(&2_u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534A_u32.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942_u32.to_le_bytes());
    out.extend_from_slice(&bin_bytes);
    std::fs::write(destination, out).expect("write the opaque scene");
}

/// One comparison's angles and zero-pattern counts.
struct Comparison {
    angles: Vec<f32>,
    ours_zero_tool_lit: u64,
    ours_lit_tool_zero: u64,
    both_zero: u64,
}

impl Comparison {
    fn percentile(&self, fraction: f64) -> f32 {
        if self.angles.is_empty() {
            return 0.0;
        }
        let rank =
            ((fraction * self.angles.len() as f64).ceil() as usize).clamp(1, self.angles.len()) - 1;
        self.angles[rank]
    }

    fn median(&self) -> f32 {
        if self.angles.is_empty() {
            0.0
        } else {
            self.angles[self.angles.len() / 2]
        }
    }

    fn worst(&self) -> f32 {
        self.angles.last().copied().unwrap_or(0.0)
    }
}

fn compare(tandoor: &Path, tool_json: &Path, size: u32) -> Comparison {
    let metadata: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(tool_json).expect("the tool's JSON"))
            .expect("the tool's metadata");
    let payload = tool_json
        .parent()
        .expect("a folder")
        .join(metadata["file"].as_str().expect("the payload file name"));
    let bytes = std::fs::read(&payload).expect("the payload");
    let width = size as usize;
    let height = size as usize;
    assert_eq!(bytes.len(), width * height * 3, "the payload size");

    let ours = read_direction(tandoor, width, height);
    let mut comparison = Comparison {
        angles: Vec::new(),
        ours_zero_tool_lit: 0,
        ours_lit_tool_zero: 0,
        both_zero: 0,
    };
    for texel in 0..width * height {
        let tool = [
            f32::from(i8::from_ne_bytes([bytes[texel * 3]])) / 127.0,
            f32::from(i8::from_ne_bytes([bytes[texel * 3 + 1]])) / 127.0,
            f32::from(i8::from_ne_bytes([bytes[texel * 3 + 2]])) / 127.0,
        ];
        let tool_lit = tool != [0.0; 3];
        let ours_lit = ours[texel] != [0.0; 3];
        match (tool_lit, ours_lit) {
            (true, true) => comparison.angles.push(angle(ours[texel], tool)),
            (true, false) => comparison.ours_zero_tool_lit += 1,
            (false, true) => comparison.ours_lit_tool_zero += 1,
            (false, false) => comparison.both_zero += 1,
        }
    }
    comparison.angles.sort_by(f32::total_cmp);
    comparison
}

struct Run<'a> {
    label: &'a str,
    scene: &'a Path,
    lights: &'a [String],
    range_cut: bool,
}

fn run_configuration(
    cli: &std::ffi::OsStr,
    scratch: &Path,
    description: &BakeDescription,
    size: u32,
    run: Run<'_>,
) -> Comparison {
    let folder = scratch.join(run.label);
    let scene = run.scene;
    let light_names = run.lights;
    let range_cut = run.range_cut;
    std::fs::create_dir_all(&folder).expect("the configuration folder");
    let mut bake_description = description.clone();
    bake_description.scene.file = scene.display().to_string();
    bake_description.direction = Some(DirectionSpec {
        lights: light_names.to_vec(),
        weighting: "luminance".to_owned(),
        size: Some(size),
        range_cut,
    });
    let bake_path = folder.join("bake.json");
    std::fs::write(
        &bake_path,
        serde_json::to_string(&bake_description).expect("json"),
    )
    .expect("write the bake");
    let lights = serde_json::json!({
        "lights": bake_description
            .lights
            .iter()
            .filter(|light| light_names.contains(&light.name))
            .map(tool_light)
            .collect::<Vec<_>>(),
    });
    let lights_path = folder.join("lights.json");
    std::fs::write(&lights_path, serde_json::to_string(&lights).expect("json"))
        .expect("write the lights");

    let output = folder.join("out");
    let options = BakeOptions {
        scene: scene.to_path_buf(),
        bake: bake_path,
        page: PageSelection::Index(0),
        shipped_size: Some(2048),
        sampled_sizes: Vec::new(),
        samples: Some(1),
        software: false,
        output: Some(OutputTarget::Folder(output.clone())),
        force: true,
        max_outside_chart_share: None,
        direction: DirectionOutput::Description,
        footprint_distance: None,
        diagnostics: None,
        rows: None,
    };
    let report =
        bake(&options, &CancellationToken::new(), |_| {}).expect("the demo direction bake");
    let tandoor = report
        .output
        .as_ref()
        .expect("an output folder")
        .direction
        .clone()
        .expect("a direction file");

    let tool_json = folder.join("tool.json");
    let mut command = std::process::Command::new("bun");
    command
        .arg(cli)
        .args(["assets", "lightmap", "direction"])
        .arg(scene)
        .arg(&tool_json)
        .args(["--uv", "1", "--size", &size.to_string(), "--lights"])
        .arg(&lights_path);
    if !range_cut {
        command.arg("--no-range-cut");
    }
    let status = command.status().expect("run the Null3D direction tool");
    assert!(status.success(), "the tool failed");

    compare(&tandoor, &tool_json, size)
}

fn report(label: &str, comparison: &Comparison) {
    println!(
        "{label}: {} shared lit texels; median {:.4} deg, p99 {:.4} deg, worst {:.4} deg; ours zero and tool lit {}, ours lit and tool zero {}, both zero {}",
        comparison.angles.len(),
        comparison.median(),
        comparison.percentile(0.99),
        comparison.worst(),
        comparison.ours_zero_tool_lit,
        comparison.ours_lit_tool_zero,
        comparison.both_zero
    );
}

/// Print the texels whose angle passes a visibility-difference threshold.
fn report_affected(label: &str, comparison: &Comparison, threshold: f32) {
    let affected: Vec<f32> = comparison
        .angles
        .iter()
        .copied()
        .filter(|angle| *angle > threshold)
        .collect();
    let median = if affected.is_empty() {
        0.0
    } else {
        affected[affected.len() / 2]
    };
    let p99 = if affected.is_empty() {
        0.0
    } else {
        let rank = ((0.99 * affected.len() as f64).ceil() as usize).clamp(1, affected.len()) - 1;
        affected[rank]
    };
    let worst = affected.last().copied().unwrap_or(0.0);
    println!(
        "{label}: {} of {} texels differ by more than {threshold} deg; affected median {median:.4} deg, p99 {p99:.4} deg, worst {worst:.4} deg",
        affected.len(),
        comparison.angles.len()
    );
}

#[test]
#[ignore = "runs the Null3D direction tool; set NULL3D_CLI and TANDOOR_PARITY_GLB"]
fn the_demo_matches_the_null3d_direction_tool() {
    let Some(cli) = std::env::var_os("NULL3D_CLI") else {
        eprintln!("skipping: set NULL3D_CLI to the tool's entry script");
        return;
    };
    if devices().is_empty() {
        tandoor_gpu::skip_without_adapter("the direction parity: no GPU adapter is available");
        return;
    }
    let Some(glb) = std::env::var_os("TANDOOR_PARITY_GLB") else {
        eprintln!("skipping: set TANDOOR_PARITY_GLB to a demo copy whose blockers cover no chart");
        return;
    };
    let scene = PathBuf::from(glb);
    let size: u32 = std::env::var("TANDOOR_DIRECTION_SIZE")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(2048);
    let range_cut = std::env::var_os("TANDOOR_PARITY_NO_RANGE_CUT").is_none();
    let scratch = temp_dir("demo");
    let opaque = scratch.join("opaque.glb");
    opaque_copy(&scene, &opaque);

    let description = BakeDescription::load(demo_dir().join("demo-room.bake.json"))
        .expect("the demo bake description");
    let all_lights: Vec<String> = description
        .lights
        .iter()
        .map(|light| light.name.clone())
        .collect();
    let shadow_lights: Vec<String> = description
        .lights
        .iter()
        .filter(|light| light.cast_shadows)
        .map(|light| light.name.clone())
        .collect();
    println!(
        "{} lights build the full set; {} of them cast shadows",
        all_lights.len(),
        shadow_lights.len()
    );

    // The gate: both models shadow every light and treat every surface as
    // opaque, so only the weighting is compared.
    let agreeing = run_configuration(
        &cli,
        &scratch,
        &description,
        size,
        Run {
            label: "agree",
            scene: &opaque,
            lights: &shadow_lights,
            range_cut,
        },
    );
    report("agree (shadow-casting lights, opaque scene)", &agreeing);
    assert!(
        agreeing.median() <= 1.0,
        "the median angle is {} degrees",
        agreeing.median()
    );
    assert!(
        agreeing.percentile(0.99) <= 5.0,
        "the p99 angle is {} degrees",
        agreeing.percentile(0.99)
    );

    // The tool shadows the demo's shadowless light; Tandoor does not.
    let shadowless = run_configuration(
        &cli,
        &scratch,
        &description,
        size,
        Run {
            label: "shadowless",
            scene: &opaque,
            lights: &all_lights,
            range_cut,
        },
    );
    report("shadowless light included", &shadowless);
    report_affected("shadowless light included", &shadowless, 1.0);

    // The tool treats transparent surfaces as opaque; Tandoor passes them.
    let transparency = run_configuration(
        &cli,
        &scratch,
        &description,
        size,
        Run {
            label: "transparency",
            scene: &scene,
            lights: &shadow_lights,
            range_cut,
        },
    );
    report("transparent scene", &transparency);
    report_affected("transparent scene", &transparency, 1.0);

    // Both effects together.
    let combined = run_configuration(
        &cli,
        &scratch,
        &description,
        size,
        Run {
            label: "combined",
            scene: &scene,
            lights: &all_lights,
            range_cut,
        },
    );
    report("both tool limitations", &combined);
    report_affected("both tool limitations", &combined, 1.0);

    let _ = std::fs::remove_dir_all(&scratch);
}
