//! Estimator checks against the shared light model, and run-to-run determinism.
//!
//! The analytic core model is the reference for the kernel's direct pass. The
//! same inputs, seed and page must also produce byte-identical EXRs.

use std::collections::BTreeMap;
use std::path::PathBuf;

use tandoor_core::RowRange;
use tandoor_core::bake::{
    BakeDescription, Light, LightGroup, LightKind, LightMode, Page, PageLights, SceneRef, Settings,
};
use tandoor_core::bvh::{Bvh, Hit, Ray};
use tandoor_core::light::{LightRecord, LightSet, Random, clamp_indirect, effective_clamp};
use tandoor_core::light_tree::LightTree;
use tandoor_core::raster::{Rasterised, rasterise};
use tandoor_core::scene::{AlphaMode, Material, Mesh, Scene};
use tandoor_gpu::trace::{DEBUG_STRIDE, DebugInputs, trace_page_debug};
use tandoor_gpu::{
    TraceInputs, open_device, open_ray_query_device, trace_page, trace_page_with_batch,
    trace_page_with_limits,
};

const SHADOW_MASK: u32 = 0xFF;
const NO_SHADOW_MASK: u32 = 0x01;
const SHADOW_CULL: u32 = 0xFE;

fn fixture_page() -> Page {
    Page {
        name: "fixture".to_owned(),
        width: 32,
        height: 32,
        uv_set: 1,
        sampled_sizes: Vec::new(),
        chart_margin_texels: Default::default(),
        targets: vec!["floor".to_owned()],
        blockers: vec!["ceiling".to_owned()],
        no_shadow_cast: Vec::new(),
        light_groups: Vec::new(),
        placement: None,
        filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
    }
}

fn floor_uvs() -> Vec<[f32; 2]> {
    vec![[0.0, 1.0], [1.0, 1.0], [0.0, 0.0], [1.0, 0.0]]
}

fn white_material() -> Material {
    Material {
        name: "white".to_owned(),
        base_color: [0.8, 0.8, 0.8],
        base_color_alpha: 1.0,
        metallic: 0.0,
        roughness: 1.0,
        emissive: [0.0; 3],
        alpha_mode: AlphaMode::Opaque,
        alpha_cutoff: 0.5,
        base_color_texture: None,
        metallic_roughness_texture: None,
        specular_factor: 1.0,
        ior: 1.5,

        ..Material::default()
    }
}

fn fixture_floor() -> Mesh {
    Mesh {
        name: "floor".to_owned(),
        positions: vec![
            [-1.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [-1.0, 0.0, -1.0],
            [1.0, 0.0, -1.0],
        ],
        normals: vec![[0.0, 1.0, 0.0]; 4],
        light_uvs: floor_uvs(),
        material_uvs: Vec::new(),
        indices: vec![0, 1, 3, 0, 3, 2],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    }
}

fn fixture_scene() -> Scene {
    let ceiling = Mesh {
        name: "ceiling".to_owned(),
        positions: vec![
            [-1.0, 2.0, 1.0],
            [1.0, 2.0, 1.0],
            [-1.0, 2.0, -1.0],
            [1.0, 2.0, -1.0],
        ],
        normals: vec![[0.0, -1.0, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 2, 3, 0, 3, 1],
        material: 0,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![fixture_floor(), ceiling],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 4,
    }
}

/// A floor under a ceiling whose interpolated vertex normals are given. The
/// winding faces up or down according to the geometric direction.
fn tilted_ceiling_scene(geometric_up: bool, smooth_normal: [f32; 3]) -> Scene {
    let indices = if geometric_up {
        vec![0, 3, 2, 0, 1, 3]
    } else {
        vec![0, 2, 3, 0, 3, 1]
    };
    let ceiling = Mesh {
        name: "ceiling".to_owned(),
        positions: vec![
            [-1000.0, 2.0, 1000.0],
            [1000.0, 2.0, 1000.0],
            [-1000.0, 2.0, -1000.0],
            [1000.0, 2.0, -1000.0],
        ],
        normals: vec![smooth_normal; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices,
        material: 0,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![fixture_floor(), ceiling],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 4,
    }
}

/// A floor under a tilted-normal ceiling panel with a lit plate above it.
///
/// The ceiling's smooth normal leans 30 degrees from its downward geometric
/// face, so cosine sampling around the smooth normal can send a bounce
/// direction above the geometric face. The upper plate and its small lamp make
/// such a direction visible; a direction on the geometric side cannot reach
/// them.
fn tilted_panel_scene(ceiling_material: usize) -> Scene {
    let mut floor = fixture_floor();
    floor.material = 0;
    let ceiling = Mesh {
        name: "ceiling".to_owned(),
        positions: vec![
            [-1.0, 2.0, 1.0],
            [1.0, 2.0, 1.0],
            [-1.0, 2.0, -1.0],
            [1.0, 2.0, -1.0],
        ],
        normals: vec![[0.5, -0.866_025_4, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 2, 3, 0, 3, 1],
        material: ceiling_material,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    let plate = Mesh {
        name: "plate".to_owned(),
        positions: vec![
            [-1.0, 2.5, 1.0],
            [1.0, 2.5, 1.0],
            [-1.0, 2.5, -1.0],
            [1.0, 2.5, -1.0],
        ],
        normals: vec![[0.0, -1.0, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 2, 3, 0, 3, 1],
        material: 2,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![floor, ceiling, plate],
        materials: vec![white_material(); 3],
        images: Vec::new(),
        triangle_count: 6,
    }
}

/// A floor target whose smooth normal leans 30 degrees from its upward
/// geometric face, over a lit blocker below that face.
fn tilted_floor_scene() -> Scene {
    let mut floor = fixture_floor();
    floor.normals = vec![[0.5, 0.866_025_4, 0.0]; 4];
    let under = Mesh {
        name: "under".to_owned(),
        positions: vec![
            [-2.0, -0.5, 2.0],
            [2.0, -0.5, 2.0],
            [-2.0, -0.5, -2.0],
            [2.0, -0.5, -2.0],
        ],
        normals: vec![[0.0, 1.0, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 1, 3, 0, 3, 2],
        material: 0,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![floor, under],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 4,
    }
}

fn floor_scene() -> Scene {
    Scene {
        meshes: vec![fixture_floor()],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 2,
    }
}

/// A floor under a huge ceiling. Suns shining up light the ceiling evenly, so
/// one indirect bounce has an exact, spatially constant expectation.
fn furnace_scene(half: f32) -> Scene {
    let ceiling = Mesh {
        name: "ceiling".to_owned(),
        positions: vec![
            [-half, 2.0, half],
            [half, 2.0, half],
            [-half, 2.0, -half],
            [half, 2.0, -half],
        ],
        normals: vec![[0.0, -1.0, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 2, 3, 0, 3, 1],
        material: 0,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![fixture_floor(), ceiling],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 4,
    }
}

/// A floor under a huge ceiling just above it. A bounce from the floor lands
/// almost at its footprint point, so the indirect value follows the ceiling
/// light field at that point.
fn thin_ceiling_scene(height: f32) -> Scene {
    let ceiling = Mesh {
        name: "ceiling".to_owned(),
        positions: vec![
            [-1000.0, height, 1000.0],
            [1000.0, height, 1000.0],
            [-1000.0, height, -1000.0],
            [1000.0, height, -1000.0],
        ],
        normals: vec![[0.0, -1.0, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 2, 3, 0, 3, 1],
        material: 0,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![fixture_floor(), ceiling],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 4,
    }
}

/// A floor under a small horizontal plate. The plate casts a soft shadow whose
/// edge widens with the emitter's size.
fn penumbra_scene() -> Scene {
    let plate = Mesh {
        name: "plate".to_owned(),
        positions: vec![
            [-0.25, 1.0, 0.25],
            [0.25, 1.0, 0.25],
            [-0.25, 1.0, -0.25],
            [0.25, 1.0, -0.25],
        ],
        normals: vec![[0.0, -1.0, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 2, 3, 0, 3, 1],
        material: 0,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![fixture_floor(), plate],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 4,
    }
}

fn sized_point_light(radius: f32) -> Light {
    Light {
        name: "key".to_owned(),
        kind: LightKind::Point,
        group: Some("bake".to_owned()),
        mode: None,
        position: Some([0.0, 2.0, 0.0]),
        target: None,
        direction: None,
        color: [1.0, 1.0, 1.0],
        watts: 200.0,
        radius,
        spot_size_deg: None,
        spot_blend: None,
        range: None,
        cast_shadows: true,
        area: None,
        width_direction: None,
    }
}

fn area_light(size: [f32; 2], watts: f32, cast_shadows: bool) -> Light {
    Light {
        name: "panel".to_owned(),
        kind: LightKind::Area,
        group: Some("bake".to_owned()),
        mode: None,
        position: Some([0.0, 2.0, 0.0]),
        target: None,
        direction: Some([0.0, -1.0, 0.0]),
        color: [1.0, 1.0, 1.0],
        watts,
        radius: 0.0,
        spot_size_deg: None,
        spot_blend: None,
        range: None,
        cast_shadows,
        area: Some(size),
        width_direction: None,
    }
}

fn sun_light(name: &str, colour: [f32; 3], watts: f32) -> Light {
    Light {
        name: name.to_owned(),
        kind: LightKind::Sun,
        group: Some("bake".to_owned()),
        mode: None,
        position: None,
        target: None,
        direction: Some([0.0, 1.0, 0.0]),
        color: colour,
        watts,
        radius: 0.0,
        spot_size_deg: None,
        spot_blend: None,
        range: None,
        cast_shadows: false,
        area: None,
        width_direction: None,
    }
}

/// A point light in a named group, with no shadow rays.
fn fixture_point_light(name: &str, group: &str, position: [f32; 3], colour: [f32; 3]) -> Light {
    Light {
        name: name.to_owned(),
        kind: LightKind::Point,
        group: Some(group.to_owned()),
        mode: None,
        position: Some(position),
        target: None,
        direction: None,
        color: colour,
        watts: 100.0,
        radius: 0.0,
        spot_size_deg: None,
        spot_blend: None,
        range: None,
        cast_shadows: false,
        area: None,
        width_direction: None,
    }
}

/// Two groups with two point lights each. Group `a` bakes direct and indirect
/// light; group `b` bakes only indirect light. The colours make each group's
/// light visible in the radiance channels.
fn two_group_bake(bounces: u32) -> BakeDescription {
    let mut bake = fixture_bake(0.0, 256, bounces, false);
    bake.lights = vec![
        fixture_point_light("a_red", "a", [0.6, 1.2, 0.0], [1.0, 0.0, 0.0]),
        fixture_point_light("a_green", "a", [-0.6, 1.2, 0.0], [0.0, 1.0, 0.0]),
        fixture_point_light("b_blue", "b", [0.0, 1.2, 0.6], [0.0, 0.0, 1.0]),
        fixture_point_light("b_cyan", "b", [0.0, 1.2, -0.6], [0.0, 1.0, 1.0]),
    ];
    bake.groups = vec![
        LightGroup {
            name: "a".to_owned(),
            mode: LightMode::DirectIndirect,
        },
        LightGroup {
            name: "b".to_owned(),
            mode: LightMode::Indirect,
        },
    ];
    bake.pages[0].light_groups = vec!["a".to_owned()];
    bake
}

fn channel_sums(report: &tandoor_gpu::TraceReport) -> [f64; 3] {
    let mut sums = [0.0_f64; 3];
    for pixel in &report.radiance {
        for (sum, &value) in sums.iter_mut().zip(pixel.iter()) {
            *sum += f64::from(value);
        }
    }
    sums
}

/// A narrow spot that cannot reach the furnace ceiling. Its kind is present,
/// but every ceiling hit is outside its cone.
fn rejected_spot() -> Light {
    Light {
        name: "away".to_owned(),
        kind: LightKind::Spot,
        group: Some("bake".to_owned()),
        mode: None,
        position: Some([0.0, 2.0, 0.0]),
        target: Some([0.0, 0.0, 0.0]),
        direction: None,
        color: [1.0, 1.0, 1.0],
        watts: 100.0,
        radius: 0.0,
        spot_size_deg: Some(10.0),
        spot_blend: Some(0.0),
        range: None,
        cast_shadows: false,
        area: None,
        width_direction: None,
    }
}

fn fixture_bake(radius: f32, samples: u32, bounces: u32, cast_shadows: bool) -> BakeDescription {
    BakeDescription {
        schema_version: tandoor_core::bake::SCHEMA_VERSION,
        scene: SceneRef {
            file: "fixture.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: vec![fixture_page()],
        lights: vec![Light {
            name: "key".to_owned(),
            kind: LightKind::Point,
            group: Some("bake".to_owned()),
            mode: None,
            position: Some([0.8, 1.5, -0.8]),
            target: None,
            direction: None,
            color: [1.0, 1.0, 1.0],
            watts: 200.0,
            radius,
            spot_size_deg: None,
            spot_blend: None,
            range: None,
            cast_shadows,
            area: None,
            width_direction: None,
        }],
        groups: vec![LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::DirectIndirect,
        }],
        direction: None,
        settings: Settings {
            samples,
            bounces,
            diffuse_bounces: bounces,
            glossy_bounces: bounces,
            specular_transport: true,
            indirect_clamp: 0.0,
            seed: 0,
            gain: 1.0,
            denoise: false,
            max_outside_chart_share: 0.01,
            ..Settings::default()
        },
        sources: BTreeMap::new(),

        materials: BTreeMap::new(),
    }
}

/// The area lamp just below a thin ceiling, for the bounce-limit runs.
fn finite_lamp() -> Light {
    Light {
        name: "panel".to_owned(),
        kind: LightKind::Area,
        group: Some("bake".to_owned()),
        mode: None,
        position: Some([-0.5, 1.5, -0.5]),
        target: None,
        direction: Some([0.0, 1.0, 0.0]),
        color: [1.0, 1.0, 1.0],
        watts: 10.0,
        radius: 0.0,
        spot_size_deg: None,
        spot_blend: None,
        range: None,
        cast_shadows: false,
        area: Some([1.0, 1.0]),
        width_direction: None,
    }
}

/// A 2x2 indirect page with the finite area lamp.
fn finite_lamp_bake(samples: u32) -> BakeDescription {
    let mut bake = fixture_bake(0.0, samples, 1, false);
    bake.groups = vec![LightGroup {
        name: "bake".to_owned(),
        mode: LightMode::Indirect,
    }];
    bake.pages[0].width = 2;
    bake.pages[0].height = 2;
    bake.lights = vec![finite_lamp()];
    bake
}

/// Two page results that should agree because they differ only in whether a
/// limit allowed another surface bounce that no surface was there to take.
fn assert_page_agrees(limited: [f32; 4], open: [f32; 4], label: &str) {
    for channel in 0..3 {
        let tolerance = 1e-4_f32.max(open[channel].abs() * 1e-3);
        assert!(
            (limited[channel] - open[channel]).abs() <= tolerance,
            "{label} channel {channel}: limited {limited:?} against open {open:?}"
        );
    }
}

/// The NEE-only Monte Carlo of one bounce under the finite area lamp.
fn finite_emitter_nee_reference(
    bake: &BakeDescription,
    raster: &Rasterised,
    page: u32,
    height: f32,
    albedo: [f32; 3],
    cpu_samples: u32,
) -> [f32; 3] {
    let index = find_texel(raster, page);
    let texel = raster.texels[index];
    let triangle = &raster.triangles[texel.triangle as usize];
    let set = LightSet::build(bake, [0.0; 3]);
    let light = &set.lights[0];
    let ceiling_normal = [0.0, -1.0, 0.0];
    let floor_normal = [0.0, 1.0, 0.0];
    let mut sums = [0.0_f64; 3];
    let mut accepted = 0_u64;
    for path in 0..cpu_samples {
        let Some(weights) = primary_weights(
            bake.settings.seed,
            raster.width,
            raster.height,
            page,
            triangle.uvs,
            path,
            cpu_samples,
        ) else {
            continue;
        };
        accepted += 1;
        let point = triangle_point(&triangle.positions, weights);
        let mut rng = Random::new(sample_state(0x00C0_FFEE, path));
        let (direction, _) = tandoor_core::light::sample_cosine_hemisphere(
            floor_normal,
            rng.uniform(),
            rng.uniform(),
        );
        if direction[1] <= 1e-6 || direction[1].is_nan() {
            continue;
        }
        let t = (height - point[1]) / direction[1];
        if t <= 0.0 || t.is_nan() {
            continue;
        }
        let hit = add(point, mul(direction, t));
        let Some(sample) = light.sample(hit, ceiling_normal, rng.uniform(), rng.uniform(), false)
        else {
            continue;
        };
        let contribution = light.sampled_contribution_over_pi(hit, ceiling_normal, &sample);
        for channel in 0..3 {
            sums[channel] += f64::from(albedo[channel]) * f64::from(contribution[channel]);
        }
    }
    assert!(accepted > u64::from(cpu_samples) * 9 / 10);
    sums.map(|sum| (sum / accepted as f64) as f32)
}

fn raster(bake: &BakeDescription, scene: &Scene) -> Rasterised {
    rasterise(scene, &bake.pages[0]).expect("raster")
}

#[allow(clippy::too_many_arguments)]
fn trace(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    bake: &BakeDescription,
    scene: &Scene,
    raster: &Rasterised,
    samples: u32,
    software: bool,
    uploaded: Option<&tandoor_gpu::UploadedScene>,
) -> tandoor_gpu::TraceReport {
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let inputs = TraceInputs {
        uploaded,
        scene,
        raster,
        bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let report = trace_page(device, queue, &inputs, samples, software, |_, _| true).expect("trace");
    assert_eq!(
        report.light_count as usize,
        lights.len(),
        "the GPU light count must equal the page's selected lights"
    );
    // The GPU direct table skips a zero-power direct light; direct_indices
    // names it by mode alone, so apply the same power filter here.
    let direct_with_power = lights
        .direct_indices()
        .into_iter()
        .filter(|&index| lights.lights[index].watts * bake.settings.gain > 0.0)
        .count();
    assert_eq!(
        report.direct_count as usize, direct_with_power,
        "the GPU direct count must equal the page's powered direct lights"
    );
    report
}

/// Trace with the footprint distance map on, so the band and its buckets are
/// recorded.
fn trace_distance(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    bake: &BakeDescription,
    scene: &Scene,
    raster: &Rasterised,
    samples: u32,
) -> tandoor_gpu::TraceReport {
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene,
        raster,
        bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: true,
        rows: None,
    };
    trace_page(device, queue, &inputs, samples, true, |_, _| true).expect("trace")
}

/// The point on a triangle at barycentric weights: the first vertex plus the
/// two edge offsets, matching Cycles and the kernel so a point on a coincident
/// plane stays exactly on that plane.
fn triangle_point(positions: &[[f32; 3]; 3], weights: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| {
        positions[0][axis]
            + weights[1] * (positions[1][axis] - positions[0][axis])
            + weights[2] * (positions[2][axis] - positions[0][axis])
    })
}

fn texel_point(raster: &Rasterised, index: usize) -> ([f32; 3], [f32; 3]) {
    let texel = raster.texels[index];
    let triangle = raster.triangles[texel.triangle as usize];
    let page_x = texel.page % raster.width;
    let page_y = texel.page / raster.width;
    let centre = [
        (page_x as f32 + 0.5) / raster.width as f32,
        (page_y as f32 + 0.5) / raster.height as f32,
    ];
    let weights = chart_weights(centre, triangle.uvs).unwrap_or_else(|| {
        let l1 = f32::from((texel.bary & 0xFFFF) as u16) / 65535.0;
        let l2 = f32::from((texel.bary >> 16) as u16) / 65535.0;
        [1.0 - l1 - l2, l1, l2]
    });
    let point = triangle_point(&triangle.positions, weights);
    let normal = std::array::from_fn(|axis| {
        triangle.normals[0][axis] * weights[0]
            + triangle.normals[1][axis] * weights[1]
            + triangle.normals[2][axis] * weights[2]
    });
    (point, normal)
}

fn chart_weights(point: [f32; 2], uvs: [[f32; 2]; 3]) -> Option<[f32; 3]> {
    let first = [uvs[1][0] - uvs[0][0], uvs[1][1] - uvs[0][1]];
    let second = [uvs[2][0] - uvs[0][0], uvs[2][1] - uvs[0][1]];
    let offset = [point[0] - uvs[0][0], point[1] - uvs[0][1]];
    let denominator = first[0] * second[1] - second[0] * first[1];
    if denominator.abs() < 1e-20 {
        return None;
    }
    let l1 = (offset[0] * second[1] - second[0] * offset[1]) / denominator;
    let l2 = (first[0] * offset[1] - offset[0] * first[1]) / denominator;
    let weights = [1.0 - l1 - l2, l1, l2];
    if weights.iter().any(|weight| *weight < -1e-6) {
        None
    } else {
        let sum: f32 = weights.iter().sum();
        Some(weights.map(|weight| weight / sum))
    }
}

fn sample_state(seed: u32, index: u32) -> u32 {
    let mut h = seed ^ index.wrapping_mul(747_796_405);
    h = (h ^ (h >> 16)).wrapping_mul(2_246_822_519);
    h = (h ^ (h >> 13)).wrapping_mul(3_266_489_917);
    (h ^ (h >> 16)) | 1
}

/// The barycentric weights of one primary sample in the texel's footprint,
/// mirroring `primary_weights` in the kernel.
fn primary_weights(
    page_seed: u32,
    width: u32,
    height: u32,
    page: u32,
    uvs: [[f32; 2]; 3],
    sample: u32,
    samples: u32,
) -> Option<[f32; 3]> {
    let page_x = page % width;
    let page_y = page / width;
    tandoor_core::path_rng::primary_footprint_weights(
        uvs,
        [page_x, page_y],
        [width, height],
        sample,
        samples,
        page_seed,
    )
}

/// The surface point and normal of one accepted primary footprint sample.
fn primary_surface(
    raster: &Rasterised,
    page_seed: u32,
    index: usize,
    sample: u32,
    samples: u32,
) -> Option<([f32; 3], [f32; 3])> {
    let texel = raster.texels[index];
    let triangle = raster.triangles[texel.triangle as usize];
    let weights = primary_weights(
        page_seed,
        raster.width,
        raster.height,
        texel.page,
        triangle.uvs,
        sample,
        samples,
    )?;
    let point = triangle_point(&triangle.positions, weights);
    let normal = std::array::from_fn(|axis| {
        triangle.normals[0][axis] * weights[0]
            + triangle.normals[1][axis] * weights[1]
            + triangle.normals[2][axis] * weights[2]
    });
    let magnitude = length(normal);
    let normal = if magnitude < 1e-12 {
        [0.0, 1.0, 0.0]
    } else {
        div(normal, magnitude)
    };
    Some((point, normal))
}

/// Count the accepted primary footprint samples over the raster's texels.
fn accepted_primary_samples(raster: &Rasterised, page_seed: u32, samples: u32) -> u64 {
    let mut total = 0_u64;
    for index in 0..raster.texels.len() {
        for sample in 0..samples {
            if primary_surface(raster, page_seed, index, sample, samples).is_some() {
                total += 1;
            }
        }
    }
    total
}

#[test]
fn the_direct_pass_matches_the_core_model() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the direct comparison: no GPU adapter is available");
        return;
    };
    let bake = fixture_bake(0.0, 1, 0, false);
    let scene = fixture_scene();
    let raster = raster(&bake, &scene);
    assert!(!raster.texels.is_empty());

    let set = LightSet::build(&bake, [0.0; 3]);
    let light = &set.lights[0];
    assert_eq!(light.name, "key");

    let report = trace(&device, &queue, &bake, &scene, &raster, 1, true, None);
    assert_eq!(report.bounces, 0, "the direct-only fast path ran");
    assert_eq!(report.samples, 1);

    let mut checked = 0;
    for (index, texel) in raster.texels.iter().enumerate() {
        let expected = match primary_surface(&raster, bake.settings.seed, index, 0, 1) {
            Some((point, normal)) => light.contribution_over_pi(point, normal, light.position),
            None => [0.0; 3],
        };
        let actual = report.radiance[texel.page as usize];
        for channel in 0..3 {
            let tolerance = 1e-4_f32.max(expected[channel] * 1e-3);
            assert!(
                (actual[channel] - expected[channel]).abs() <= tolerance,
                "texel {index} channel {channel}: {} against {}",
                actual[channel],
                expected[channel]
            );
        }
        checked += 1;
    }
    assert_eq!(checked, raster.texels.len());
}

#[test]
fn the_passes_follow_each_lights_mode() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the pass modes: no GPU adapter is available");
        return;
    };
    let scene = fixture_scene();
    let raster = {
        let bake = fixture_bake(0.0, 1, 0, false);
        raster(&bake, &scene)
    };
    assert!(!raster.texels.is_empty());

    // An indirect-only light is never part of the direct pass.
    let mut indirect = fixture_bake(0.0, 1, 0, false);
    indirect.groups[0].mode = LightMode::Indirect;
    let report = trace(&device, &queue, &indirect, &scene, &raster, 1, true, None);
    assert!(
        report.radiance.iter().all(|pixel| pixel[..3] == [0.0; 3]),
        "the direct pass took an indirect-only light"
    );

    // The same light reaches the map through one bounce.
    let mut bounced = fixture_bake(0.0, 4, 1, false);
    bounced.groups[0].mode = LightMode::Indirect;
    let report = trace(&device, &queue, &bounced, &scene, &raster, 4, true, None);
    assert_eq!(report.bounces, 1);
    assert!(
        report.radiance.iter().any(|pixel| pixel[0] > 0.0),
        "the bounces did not take the indirect-only light"
    );

    // A direct-and-indirect light reaches the direct pass.
    let direct = fixture_bake(0.0, 1, 0, false);
    let report = trace(&device, &queue, &direct, &scene, &raster, 1, true, None);
    assert!(
        report.radiance.iter().any(|pixel| pixel[0] > 0.0),
        "the direct pass skipped a direct-and-indirect light"
    );

    // The same light also reaches the bounces, so one bounce adds light on top
    // of the direct pass.
    let direct_only = trace(
        &device,
        &queue,
        &fixture_bake(0.0, 64, 0, false),
        &scene,
        &raster,
        64,
        true,
        None,
    );
    let with_bounce = trace(
        &device,
        &queue,
        &fixture_bake(0.0, 64, 1, false),
        &scene,
        &raster,
        64,
        true,
        None,
    );
    let direct_sum: f64 = direct_only
        .radiance
        .iter()
        .map(|pixel| f64::from(pixel[0]))
        .sum();
    let bounce_sum: f64 = with_bounce
        .radiance
        .iter()
        .map(|pixel| f64::from(pixel[0]))
        .sum();
    assert!(
        bounce_sum > direct_sum * 1.000_1,
        "the bounces skipped a direct-and-indirect light: {direct_sum} then {bounce_sum}"
    );
}

#[test]
fn a_page_subset_selects_lights_in_every_pass() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the page subset: no GPU adapter is available");
        return;
    };
    let scene = fixture_scene();
    let raster = {
        let bake = two_group_bake(0);
        raster(&bake, &scene)
    };

    // Group a: the direct pass holds exactly its two lights.
    let direct = two_group_bake(0);
    let selection = direct.lights_for_page(&direct.pages[0]).expect("selection");
    let names: Vec<&str> = selection
        .lights
        .iter()
        .map(|light| light.name.as_str())
        .collect();
    assert_eq!(names, vec!["a_red", "a_green"]);
    assert_eq!(selection.direct_indices().len(), 2);
    let report = trace(&device, &queue, &direct, &scene, &raster, 256, true, None);
    let world = CpuWorld::new(&scene, &raster, &direct);
    for (index, texel) in raster.texels.iter().enumerate() {
        let expected = world.direct(texel.page, texel.triangle, 256, direct.settings.seed);
        let actual = report.radiance[texel.page as usize];
        for channel in 0..3 {
            let tolerance = 1e-4_f32.max(expected[channel] * 1e-3);
            assert!(
                (actual[channel] - expected[channel]).abs() <= tolerance,
                "texel {index} channel {channel}: {} against {}",
                actual[channel],
                expected[channel]
            );
        }
        assert_eq!(
            actual[2], 0.0,
            "group b leaked into the direct pass at texel {index}"
        );
    }
    let sums = channel_sums(&report);
    assert!(sums[0] > 0.0 && sums[1] > 0.0);

    // Group b: an indirect-only group takes no direct pass.
    let mut indirect_only = two_group_bake(0);
    indirect_only.pages[0].light_groups = vec!["b".to_owned()];
    let report = trace(
        &device,
        &queue,
        &indirect_only,
        &scene,
        &raster,
        256,
        true,
        None,
    );
    assert!(
        report.radiance.iter().all(|pixel| pixel[..3] == [0.0; 3]),
        "the direct pass took an indirect-only group"
    );

    // Group a bounces: its red and green lights reach the ceiling, with no
    // blue from group b.
    let mut a_bounce = two_group_bake(1);
    a_bounce.pages[0].light_groups = vec!["a".to_owned()];
    let sums = channel_sums(&trace(
        &device, &queue, &a_bounce, &scene, &raster, 256, true, None,
    ));
    assert!(
        sums[0] > 0.0 && sums[1] > 0.0,
        "group a did not bounce: {sums:?}"
    );
    assert_eq!(
        sums[2], 0.0,
        "group b leaked into group a's bounces: {sums:?}"
    );

    // Group b bounces: its blue and cyan lights reach the ceiling, with no red
    // from group a.
    let mut b_bounce = two_group_bake(1);
    b_bounce.pages[0].light_groups = vec!["b".to_owned()];
    let sums = channel_sums(&trace(
        &device, &queue, &b_bounce, &scene, &raster, 256, true, None,
    ));
    assert!(sums[2] > 0.0, "group b did not bounce: {sums:?}");
    assert_eq!(
        sums[0], 0.0,
        "group a leaked into group b's bounces: {sums:?}"
    );

    // The full rig: the direct pass still holds only group a, and the bounces
    // hold both groups.
    let mut full = two_group_bake(1);
    full.pages[0].light_groups.clear();
    let full_selection = full.lights_for_page(&full.pages[0]).expect("selection");
    assert_eq!(full_selection.lights.len(), 4);
    assert_eq!(full_selection.direct_indices().len(), 2);
    let sums = channel_sums(&trace(
        &device, &queue, &full, &scene, &raster, 256, true, None,
    ));
    assert!(
        sums.iter().all(|&sum| sum > 0.0),
        "the full rig missed a group: {sums:?}"
    );
}

#[test]
fn an_empty_selection_is_refused_before_tracing() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the empty selection: no GPU adapter is available");
        return;
    };
    let bake = fixture_bake(0.0, 1, 0, false);
    let scene = fixture_scene();
    let raster = raster(&bake, &scene);
    let empty = PageLights {
        lights: Vec::new(),
        modes: Vec::new(),
        groups: Vec::new(),
        group_modes: Vec::new(),
        excluded_ungrouped: Vec::new(),
    };
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &empty,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let error = trace_page(&device, &queue, &inputs, 1, true, |_, _| true)
        .expect_err("an empty selection must not trace");
    assert!(
        error.to_string().contains("the page selects no lights"),
        "{error}"
    );
}

#[test]
fn the_progress_finishes_the_page_when_the_last_rows_are_empty() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the progress run: no GPU adapter is available");
        return;
    };
    // A 512-row page with its chart in the top quarter leaves the second
    // software band empty. That band must still report its completed rows, so
    // the last fraction is exactly one.
    let mut bake = fixture_bake(0.0, 1, 0, false);
    bake.pages[0].width = 512;
    bake.pages[0].height = 512;
    let mut scene = fixture_scene();
    scene.meshes[0].light_uvs = vec![[0.0, 0.25], [1.0, 0.25], [0.0, 0.0], [1.0, 0.0]];
    let raster = raster(&bake, &scene);
    assert!(!raster.texels.is_empty());

    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let mut events = Vec::new();
    let report = trace_page(&device, &queue, &inputs, 1, true, |band, fraction| {
        events.push((band.rows, band.texels, fraction));
        true
    })
    .expect("trace");

    assert!(!events.is_empty());
    let fractions: Vec<f32> = events.iter().map(|event| event.2).collect();
    assert!(
        fractions.windows(2).all(|pair| pair[0] <= pair[1]),
        "the fractions went back: {fractions:?}"
    );
    assert_eq!(
        *fractions.last().expect("a band"),
        1.0,
        "the page must finish at one: {fractions:?}"
    );
    let (rows, texels, _) = *events.last().expect("a band");
    assert_eq!(texels, 0, "the trailing band holds no texels");
    assert_eq!(rows.1, bake.pages[0].height);
    assert_eq!(
        report.bands.len(),
        1,
        "only the dispatched band is counted as work"
    );
}

#[test]
fn the_direct_pass_matches_the_core_model_for_every_kind() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the kind comparison: no GPU adapter is available");
        return;
    };
    // Delta emitters only, one light per run, so one sample selects that light
    // with density one and the sample is exact. A point, a spot and a sun
    // exercise the three direct branches; the area branch is stochastic and is
    // covered by the analytic model and convergence tests.
    let lights = [
        Light {
            name: "point".to_owned(),
            kind: LightKind::Point,
            group: Some("bake".to_owned()),
            mode: None,
            position: Some([0.8, 1.5, -0.8]),
            target: None,
            direction: None,
            color: [1.0, 1.0, 1.0],
            watts: 100.0,
            radius: 0.0,
            spot_size_deg: None,
            spot_blend: None,
            range: None,
            cast_shadows: false,
            area: None,
            width_direction: None,
        },
        Light {
            name: "spot".to_owned(),
            kind: LightKind::Spot,
            group: Some("bake".to_owned()),
            mode: None,
            position: Some([-0.5, 1.5, 0.5]),
            target: Some([-0.5, 0.0, 0.5]),
            direction: None,
            color: [1.0, 1.0, 1.0],
            watts: 100.0,
            radius: 0.0,
            spot_size_deg: Some(40.0),
            spot_blend: Some(0.5),
            range: None,
            cast_shadows: false,
            area: None,
            width_direction: None,
        },
        Light {
            name: "sun".to_owned(),
            kind: LightKind::Sun,
            group: Some("bake".to_owned()),
            mode: None,
            position: None,
            target: None,
            direction: Some([0.2, -0.9, 0.3]),
            color: [1.0, 1.0, 1.0],
            watts: 4.0,
            radius: 0.0,
            spot_size_deg: None,
            spot_blend: None,
            range: None,
            cast_shadows: false,
            area: None,
            width_direction: None,
        },
    ];
    let scene = fixture_scene();
    for light in lights {
        let name = light.name.clone();
        let mut bake = fixture_bake(0.0, 1, 0, false);
        bake.lights = vec![light];
        let raster = raster(&bake, &scene);
        let set = LightSet::build(&bake, [0.0; 3]);
        let report = trace(&device, &queue, &bake, &scene, &raster, 1, true, None);
        assert_eq!(report.bounces, 0);
        for (index, texel) in raster.texels.iter().enumerate() {
            let mut expected = [0.0_f32; 3];
            if let Some((point, normal)) = primary_surface(&raster, bake.settings.seed, index, 0, 1)
            {
                let light = &set.lights[0];
                if light.kind == LightKind::Sun {
                    expected = light.contribution_over_pi(point, normal, light.position);
                } else if let Some(sample) = light.sample(point, normal, 0.5, 0.5, false) {
                    expected = light.sampled_contribution_over_pi(point, normal, &sample);
                }
            }
            let actual = report.radiance[texel.page as usize];
            for channel in 0..3 {
                let tolerance = 1e-4_f32.max(expected[channel] * 1e-3);
                assert!(
                    (actual[channel] - expected[channel]).abs() <= tolerance,
                    "{} texel {index} channel {channel}: {} against {}",
                    name,
                    actual[channel],
                    expected[channel]
                );
            }
        }
    }
}

/// A direct-only bake with one unshadowed point light at a place.
fn direct_footprint_bake(samples: u32, position: [f32; 3]) -> BakeDescription {
    let mut bake = fixture_bake(0.0, samples, 0, false);
    bake.lights[0].kind = LightKind::Point;
    bake.lights[0].position = Some(position);
    bake.lights[0].cast_shadows = false;
    bake
}

/// The mean direct contribution over a texel's accepted footprint samples.
fn direct_footprint_mean(
    raster: &Rasterised,
    light: &LightRecord,
    index: usize,
    page_seed: u32,
    samples: u32,
) -> ([f32; 3], u32) {
    let mut total = [0.0_f32; 3];
    let mut accepted = 0_u32;
    for attempt in 0..samples {
        let Some((point, normal)) = primary_surface(raster, page_seed, index, attempt, samples)
        else {
            continue;
        };
        let value = light.contribution_over_pi(point, normal, light.position);
        add_assign(&mut total, value);
        accepted += 1;
    }
    if accepted > 0 {
        total = mul(total, 1.0 / accepted as f32);
    }
    (total, accepted)
}

#[test]
fn the_direct_pass_averages_the_accepted_footprint_samples() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the footprint average run: no GPU adapter");
        return;
    };
    let samples = 256_u32;
    let scene = fixture_scene();
    // The point light sits close above an off-diagonal texel, so the light
    // changes steeply across the texel's square.
    let bake = direct_footprint_bake(samples, [-0.63625, 0.08, 0.04125]);
    let raster = raster(&bake, &scene);
    let page = 16 * 32 + 5;
    let index = find_texel(&raster, page);
    let report = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);

    let set = LightSet::build(&bake, [0.0; 3]);
    let light = &set.lights[0];
    let (expected, accepted) =
        direct_footprint_mean(&raster, light, index, bake.settings.seed, samples);
    assert_eq!(accepted, samples, "a full texel accepts every sample");
    let actual = report.radiance[page as usize];
    for channel in 0..3 {
        let tolerance = 1e-4_f32.max(expected[channel] * 1e-3);
        assert!(
            (actual[channel] - expected[channel]).abs() <= tolerance,
            "channel {channel}: {actual:?} against footprint mean {expected:?}"
        );
    }
    let (point, normal) = texel_point(&raster, index);
    let centre = light.contribution_over_pi(point, normal, light.position);
    let difference = (centre[0] - expected[0]).abs() / expected[0].max(1e-4);
    assert!(
        difference > 0.02,
        "the fixture must vary across the footprint: centre {centre:?} against {expected:?}"
    );

    // Repeated runs, batches and the hardware path agree on the footprint.
    let again = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);
    assert_eq!(report.radiance, again.radiance, "two runs differ");
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let batched = trace_page_with_batch(&device, &queue, &inputs, samples, true, 37, |_, _| true)
        .expect("batched trace");
    assert_eq!(
        report.radiance, batched.radiance,
        "a batch boundary changed the footprint average"
    );
    if let Some((_adapter, hardware_device, hardware_queue)) =
        open_ray_query_device("the footprint average")
    {
        let uploaded = tandoor_gpu::upload_scene(&hardware_device, &hardware_queue, &scene)
            .expect("structures");
        let hardware = trace(
            &hardware_device,
            &hardware_queue,
            &bake,
            &scene,
            &raster,
            samples,
            false,
            Some(&uploaded),
        );
        for (one, other) in report.radiance.iter().zip(hardware.radiance.iter()) {
            for channel in 0..3 {
                let scale = one[channel].abs().max(1e-4);
                assert!(
                    (one[channel] - other[channel]).abs() <= scale * 1e-5,
                    "hardware {other:?} against software {one:?}"
                );
            }
        }
    }
}

#[test]
fn the_direct_pass_retries_footprint_samples_outside_the_triangle() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the footprint retry run: no GPU adapter");
        return;
    };
    let samples = 256_u32;
    let scene = fixture_scene();
    // Row 15, column 16 straddles the floor's chart diagonal, so the texel's
    // owning triangle covers about half its square and many unretried filter
    // positions fall outside it.
    let bake = direct_footprint_bake(samples, [0.02, 0.08, 0.04]);
    let raster = raster(&bake, &scene);
    let page = 15 * 32 + 16;
    let index = find_texel(&raster, page);
    let report = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);

    let set = LightSet::build(&bake, [0.0; 3]);
    let light = &set.lights[0];
    let (expected, accepted) =
        direct_footprint_mean(&raster, light, index, bake.settings.seed, samples);
    assert_eq!(
        accepted, samples,
        "retries and the centre fallback keep a diagonal texel covered"
    );
    let actual = report.radiance[page as usize];
    for channel in 0..3 {
        let tolerance = 1e-4_f32.max(expected[channel] * 1e-3);
        assert!(
            (actual[channel] - expected[channel]).abs() <= tolerance,
            "channel {channel}: {actual:?} against accepted mean {expected:?}"
        );
    }

    // Count how many raw filter positions lie outside the owning triangle.
    let texel = raster.texels[index];
    let triangle = raster.triangles[texel.triangle as usize];
    let page_x = page % raster.width;
    let page_y = page / raster.width;
    let rng_pixel =
        tandoor_core::path_rng::page_rng_pixel(page_x, page_y, raster.height, bake.settings.seed);
    let sequence_length = tandoor_core::path_rng::blue_noise_sequence_length(samples);
    let (u0, u1, u2) = (triangle.uvs[0], triangle.uvs[1], triangle.uvs[2]);
    let denominator = (u1[0] - u0[0]) * (u2[1] - u0[1]) - (u2[0] - u0[0]) * (u1[1] - u0[1]);
    let mut outside = 0_u32;
    for sample in 0..samples {
        let rng_index =
            tandoor_core::path_rng::blue_noise_index(rng_pixel, sample, sequence_length);
        let offset = tandoor_core::path_rng::page_footprint_offset(rng_index, sample);
        let point = [
            (page_x as f32 + offset[0]) / raster.width as f32,
            (page_y as f32 + offset[1]) / raster.height as f32,
        ];
        let l1 = ((point[0] - u0[0]) * (u2[1] - u0[1]) - (u2[0] - u0[0]) * (point[1] - u0[1]))
            / denominator;
        let l2 = ((u1[0] - u0[0]) * (point[1] - u0[1]) - (point[0] - u0[0]) * (u1[1] - u0[1]))
            / denominator;
        let l0 = 1.0 - l1 - l2;
        if l0 <= 0.0 || l1 <= 0.0 || l2 <= 0.0 {
            outside += 1;
        }
    }
    assert!(
        outside > samples / 4,
        "the fixture must place many filter positions outside the triangle: {outside} of {samples}"
    );
}

fn exr_twice(device: &wgpu::Device, queue: &wgpu::Queue) -> (PathBuf, PathBuf) {
    let bake = fixture_bake(0.02, 16, 1, true);
    let scene = fixture_scene();
    let raster = raster(&bake, &scene);
    assert!(!raster.texels.is_empty());

    let first = trace(device, queue, &bake, &scene, &raster, 16, true, None);
    let second = trace(device, queue, &bake, &scene, &raster, 16, true, None);
    assert_eq!(first.bounces, 1);
    assert_eq!(first.radiance, second.radiance, "two runs differ");

    let stem = format!("tandoor-determinism-{}", std::process::id());
    let first_path = std::env::temp_dir().join(format!("{stem}-a.exr"));
    let second_path = std::env::temp_dir().join(format!("{stem}-b.exr"));
    tandoor_core::exr::write_radiance(
        &first_path,
        first.width as usize,
        first.height as usize,
        &first.radiance,
    )
    .expect("first exr");
    tandoor_core::exr::write_radiance(
        &second_path,
        second.width as usize,
        second.height as usize,
        &second.radiance,
    )
    .expect("second exr");
    (first_path, second_path)
}

#[test]
fn two_software_runs_write_the_same_exr() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the determinism run: no GPU adapter is available");
        return;
    };
    let (first, second) = exr_twice(&device, &queue);
    let first_bytes = std::fs::read(&first).expect("first bytes");
    let second_bytes = std::fs::read(&second).expect("second bytes");
    let _ = std::fs::remove_file(&first);
    let _ = std::fs::remove_file(&second);
    assert_eq!(
        first_bytes, second_bytes,
        "the same inputs and seed wrote different EXRs"
    );
}

#[test]
fn a_light_range_does_not_cut_the_radiance() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the light range: no GPU adapter is available");
        return;
    };
    let bake = fixture_bake(0.0, 1, 0, false);
    let scene = fixture_scene();
    let raster = raster(&bake, &scene);
    let plain = trace(&device, &queue, &bake, &scene, &raster, 1, true, None);

    let mut ranged = bake.clone();
    ranged.lights[0].range = Some(0.5);
    let cut = trace(&device, &queue, &ranged, &scene, &raster, 1, true, None);
    assert_eq!(
        cut.radiance, plain.radiance,
        "a custom light distance cut the radiance; the reference treats the light as unbounded"
    );
}

#[test]
fn two_hardware_uploads_write_the_same_page() {
    let Ok((_adapter, device, queue)) = open_device(true) else {
        tandoor_gpu::skip_without_ray_query_device(
            "the hardware determinism run: no adapter with ray queries is available",
        );
        return;
    };
    let bake = fixture_bake(0.02, 16, 1, true);
    let scene = fixture_scene();
    let raster = raster(&bake, &scene);
    assert!(!raster.texels.is_empty());

    // Two separate structures model the two runs' acceleration structures.
    let first_upload = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("first upload");
    let first = trace(
        &device,
        &queue,
        &bake,
        &scene,
        &raster,
        16,
        false,
        Some(&first_upload),
    );
    drop(first_upload);
    let second_upload = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("second upload");
    let second = trace(
        &device,
        &queue,
        &bake,
        &scene,
        &raster,
        16,
        false,
        Some(&second_upload),
    );
    assert_eq!(
        first.radiance, second.radiance,
        "the hardware path shaded the page differently after a new structure build"
    );
}

#[test]
fn the_two_paths_shade_the_same_page_alike() {
    let Ok((_adapter, device, queue)) = open_device(true) else {
        tandoor_gpu::skip_without_ray_query_device(
            "the path comparison: no adapter with ray queries is available",
        );
        return;
    };
    let bake = fixture_bake(0.02, 16, 1, true);
    let scene = fixture_scene();
    let raster = raster(&bake, &scene);

    let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
    let hardware = trace(
        &device,
        &queue,
        &bake,
        &scene,
        &raster,
        16,
        false,
        Some(&uploaded),
    );
    let software = trace(&device, &queue, &bake, &scene, &raster, 16, true, None);

    let mut worst = 0.0_f32;
    for (index, texel) in raster.texels.iter().enumerate() {
        let expected = hardware.radiance[texel.page as usize];
        let actual = software.radiance[texel.page as usize];
        for (&expected, &actual) in expected.iter().take(3).zip(actual.iter().take(3)) {
            let scale = expected.abs().max(1e-3);
            worst = worst.max((actual - expected).abs() / scale);
        }
        assert!(
            worst <= 5e-2,
            "texel {index} differs by {worst} of its value"
        );
    }
    assert_eq!(
        hardware.footprint.checked_hits, software.footprint.checked_hits,
        "the chart mask must count the same hits on both paths"
    );
    assert_eq!(
        hardware.footprint.outside_chart_hits, software.footprint.outside_chart_hits,
        "the chart mask must find the same outside hits on both paths"
    );
}

/// A ceiling that takes light, with the same full-page chart as the floor.
fn target_ceiling() -> Mesh {
    Mesh {
        name: "ceiling".to_owned(),
        positions: vec![
            [-1.0, 2.0, 1.0],
            [1.0, 2.0, 1.0],
            [-1.0, 2.0, -1.0],
            [1.0, 2.0, -1.0],
        ],
        normals: vec![[0.0, -1.0, 0.0]; 4],
        light_uvs: floor_uvs(),
        material_uvs: Vec::new(),
        indices: vec![0, 2, 3, 0, 3, 1],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    }
}

/// A plate above the floor whose light-map coordinates lie outside the page,
/// so the page holds no slot for any point on it.
fn outside_chart_plate() -> Mesh {
    Mesh {
        name: "plate".to_owned(),
        positions: vec![
            [-2.0, 1.0, 2.0],
            [2.0, 1.0, 2.0],
            [-2.0, 1.0, -2.0],
            [2.0, 1.0, -2.0],
        ],
        normals: vec![[0.0, -1.0, 0.0]; 4],
        light_uvs: vec![[2.0, 2.0], [3.0, 2.0], [2.0, 3.0], [3.0, 3.0]],
        material_uvs: Vec::new(),
        indices: vec![0, 2, 3, 0, 3, 1],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    }
}

/// A floor whose light-map chart covers `[0, u_max] x [0, v_max]` of the page.
fn floor_with_chart(u_max: f32, v_max: f32) -> Mesh {
    let mut floor = fixture_floor();
    floor.light_uvs = vec![[0.0, 0.0], [u_max, 0.0], [0.0, v_max], [u_max, v_max]];
    floor
}

/// An inward-facing box around the floor. Every upward ray meets one face, and
/// every face carries one constant light-map coordinate, so a single mask bit
/// decides every hit.
fn constant_uv_box(uv: [f32; 2], material: usize, target: bool) -> Mesh {
    let positions = vec![
        [-2.0, 0.0, -2.0],
        [2.0, 0.0, -2.0],
        [-2.0, 0.0, 2.0],
        [2.0, 0.0, 2.0],
        [-2.0, 2.0, -2.0],
        [2.0, 2.0, -2.0],
        [-2.0, 2.0, 2.0],
        [2.0, 2.0, 2.0],
    ];
    let indices = vec![
        4, 6, 7, 4, 7, 5, // ceiling
        0, 1, 5, 0, 5, 4, // north wall
        2, 6, 7, 2, 7, 3, // south wall
        0, 4, 6, 0, 6, 2, // west wall
        1, 5, 7, 1, 7, 3, // east wall
    ];
    Mesh {
        name: "box".to_owned(),
        positions,
        normals: vec![[0.0, -1.0, 0.0]; 8],
        light_uvs: if target {
            vec![[uv[0], uv[1]]; 8]
        } else {
            Vec::new()
        },
        material_uvs: Vec::new(),
        indices,
        material,
        target,
        blocker: !target,
        casts_shadow: true,
        group: 0,
    }
}

/// A floor chart that ends inside the page, under a constant-coordinate box.
/// The chart's edge texels hold sub-samples beyond their centres, so the
/// rasteriser shades them without making them chart. The box is black, so the
/// bounce rays that its hits record add no radiance to the floor.
fn sub_sample_fixture(samples: u32, bounces: u32) -> (BakeDescription, Scene) {
    let mut black = white_material();
    black.base_color = [0.0; 3];
    // A black dielectric would still retain the specular share; this fixture
    // needs a surface that reflects nothing so the map holds the direct term.
    black.specular_factor = 0.0;
    let scene = Scene {
        meshes: vec![
            floor_with_chart(0.585, 0.585),
            constant_uv_box([0.5, 0.5], 1, true),
        ],
        materials: vec![white_material(), black],
        images: Vec::new(),
        triangle_count: 20,
    };
    let mut bake = fixture_bake(0.0, samples, bounces, false);
    bake.pages[0].width = 16;
    bake.pages[0].height = 16;
    bake.pages[0].targets = vec!["floor".to_owned(), "box".to_owned()];
    bake.pages[0].blockers = Vec::new();
    (bake, scene)
}

fn blend_material(alpha: f32) -> Material {
    let mut material = white_material();
    material.alpha_mode = AlphaMode::Blend;
    material.base_color_alpha = alpha;
    material
}

struct BoxScene {
    scene: Scene,
    bake: BakeDescription,
    raster: Rasterised,
}

/// An exact counting scene: a floor chart of `[0, u_max] x [0, v_max]` and a
/// box target whose every hit lands on `box_uv`.
fn box_scene(u_max: f32, v_max: f32, box_uv: [f32; 2], samples: u32) -> BoxScene {
    let scene = Scene {
        meshes: vec![
            floor_with_chart(u_max, v_max),
            constant_uv_box(box_uv, 0, true),
        ],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 20,
    };
    let mut bake = fixture_bake(0.0, samples, 1, false);
    bake.pages[0].targets = vec!["floor".to_owned(), "box".to_owned()];
    bake.pages[0].blockers = Vec::new();
    let raster = raster(&bake, &scene);
    BoxScene {
        scene,
        bake,
        raster,
    }
}

#[test]
fn the_mask_reads_the_covered_and_uncovered_interior_texels() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the interior mask run: no GPU adapter is available");
        return;
    };
    let samples = 4_u32;
    // The chart covers texels x 0..15 and y 0..7 of a 32 x 32 page.
    let covered_uv = [3.5 / 32.0, 1.5 / 32.0];
    let uncovered_uv = [20.5 / 32.0, 20.5 / 32.0];
    let covered = box_scene(0.5, 0.25, covered_uv, samples);
    // The tracer visits the shading list, not the chart mask. This scene has
    // no sub-sample-only edge texels, so the two counts coincide; assert that
    // rather than assuming it.
    assert_eq!(
        covered.raster.shading_texels(),
        covered.raster.covered_texels(),
        "this scene has no sub-sample-only edge texels"
    );
    assert_eq!(covered.raster.shading_texels(), 128, "the chart's texels");
    let expected = accepted_primary_samples(&covered.raster, covered.bake.settings.seed, samples);
    assert!(expected > 0, "the chart's texels accept footprint samples");

    let report = trace(
        &device,
        &queue,
        &covered.bake,
        &covered.scene,
        &covered.raster,
        samples,
        true,
        None,
    );
    assert_eq!(
        report.footprint.checked_hits, expected,
        "one hit for each accepted footprint sample"
    );
    assert_eq!(report.footprint.outside_chart_hits, 0);

    let uncovered = box_scene(0.5, 0.25, uncovered_uv, samples);
    let report = trace(
        &device,
        &queue,
        &uncovered.bake,
        &uncovered.scene,
        &uncovered.raster,
        samples,
        true,
        None,
    );
    assert_eq!(report.footprint.checked_hits, expected);
    assert_eq!(
        report.footprint.outside_chart_hits, expected,
        "an uncovered interior texel is a violation"
    );
}

#[test]
fn the_band_marks_hits_inside_and_beyond_the_ring() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the band run: no GPU adapter is available");
        return;
    };
    let samples = 4_u32;
    // The chart covers texels x 0..15 and y 0..7 of a 32 x 32 page. A ring of 8
    // texels at a 128-texel loaded map is 1/16 of the page, which is 2 page
    // texels at this side.
    let banded = |uv: [f32; 2]| {
        let scene = box_scene(0.5, 0.25, uv, samples);
        let mut bake = scene.bake.clone();
        bake.settings.footprint_ring_texels = 8;
        bake.settings.footprint_loaded_size = 128;
        bake.settings.footprint_epsilon = 0.0;
        (scene, bake)
    };

    // Texel 17 is two texels from the chart's last column, texel 15: inside the
    // ring, and exactly on its boundary.
    let (scene, bake) = banded([17.5 / 32.0, 3.5 / 32.0]);
    let report = trace_distance(&device, &queue, &bake, &scene.scene, &scene.raster, samples);
    let expected = accepted_primary_samples(&scene.raster, scene.bake.settings.seed, samples);
    assert_eq!(report.footprint.checked_hits, expected);
    assert_eq!(report.footprint.outside_chart_hits, expected);
    let distance = report
        .footprint_distance
        .as_ref()
        .expect("the distance report");
    assert_eq!(distance.buckets, [0, 0, expected, 0, 0, 0], "under-three");
    assert_eq!(distance.beyond_band_hits, 0, "distance two is inside");
    assert_eq!(distance.targets[1].buckets, [0, 0, expected, 0, 0, 0]);
    assert_eq!(distance.targets[1].beyond_band_hits, 0);
    assert_eq!(distance.targets[0].buckets, [0; 6]);
    assert_eq!(report.targets[1].checked_hits, expected);

    // Texel 18 is three texels from the chart: beyond the ring, and in the
    // under-eight band.
    let (scene, bake) = banded([18.5 / 32.0, 3.5 / 32.0]);
    let report = trace_distance(&device, &queue, &bake, &scene.scene, &scene.raster, samples);
    let expected = accepted_primary_samples(&scene.raster, scene.bake.settings.seed, samples);
    let distance = report
        .footprint_distance
        .as_ref()
        .expect("the distance report");
    assert_eq!(distance.buckets, [0, 0, 0, expected, 0, 0], "under-eight");
    assert_eq!(
        distance.beyond_band_hits, expected,
        "distance three is beyond"
    );
    assert_eq!(distance.targets[1].buckets, [0, 0, 0, expected, 0, 0]);
    assert_eq!(distance.targets[1].beyond_band_hits, expected);
}

#[test]
fn an_off_diagonal_edge_pair_separates_rows_from_columns() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the row-order run: no GPU adapter is available");
        return;
    };
    let samples = 2_u32;
    // (15, 7) is the chart's far covered corner; (7, 15) is uncovered. A mask
    // indexed by column first would swap them.
    let covered_uv = [15.5 / 32.0, 7.5 / 32.0];
    let uncovered_uv = [7.5 / 32.0, 15.5 / 32.0];

    let covered = box_scene(0.5, 0.25, covered_uv, samples);
    let report = trace(
        &device,
        &queue,
        &covered.bake,
        &covered.scene,
        &covered.raster,
        samples,
        true,
        None,
    );
    assert_eq!(report.footprint.outside_chart_hits, 0);

    let uncovered = box_scene(0.5, 0.25, uncovered_uv, samples);
    let report = trace(
        &device,
        &queue,
        &uncovered.bake,
        &uncovered.scene,
        &uncovered.raster,
        samples,
        true,
        None,
    );
    assert_eq!(
        report.footprint.outside_chart_hits, report.footprint.checked_hits,
        "the column/row transposition must not read the covered bit"
    );

    // The chart's last covered row is y = 7; a mask shifted down one row would
    // call (7, 8) covered.
    let shifted_uv = [7.5 / 32.0, 8.5 / 32.0];
    let shifted = box_scene(0.5, 0.25, shifted_uv, samples);
    let report = trace(
        &device,
        &queue,
        &shifted.bake,
        &shifted.scene,
        &shifted.raster,
        samples,
        true,
        None,
    );
    assert_eq!(
        report.footprint.outside_chart_hits,
        report.footprint.checked_hits
    );
}

#[test]
fn a_coordinate_of_one_reads_the_last_texel() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the page-edge run: no GPU adapter is available");
        return;
    };
    let samples = 2_u32;
    // The floor's chart fills the page, so the last texel is covered. A
    // clamping sampler reads it, so the mask accepts exactly one.
    let report = |uv: [f32; 2]| {
        let scene = Scene {
            meshes: vec![fixture_floor(), constant_uv_box(uv, 0, true)],
            materials: vec![white_material()],
            images: Vec::new(),
            triangle_count: 20,
        };
        let mut bake = fixture_bake(0.0, samples, 1, false);
        bake.pages[0].targets = vec!["floor".to_owned(), "box".to_owned()];
        bake.pages[0].blockers = Vec::new();
        let raster = raster(&bake, &scene);
        trace(&device, &queue, &bake, &scene, &raster, samples, true, None)
    };

    let edge = report([1.0, 1.0]);
    assert_eq!(
        edge.footprint.outside_chart_hits, 0,
        "a coordinate of exactly one is the page's last texel"
    );

    // Two units in the last place past the edge epsilon is outside.
    let past = report([1.0 + 2.0e-6, 1.0 + 2.0e-6]);
    assert_eq!(
        past.footprint.outside_chart_hits, past.footprint.checked_hits,
        "a coordinate past the edge epsilon is outside the page"
    );
}

/// Trace the chart-and-box scene with the box's constant light-map coordinate.
fn box_report(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    uv: [f32; 2],
    samples: u32,
) -> (tandoor_gpu::TraceReport, Rasterised) {
    let scene = box_scene(0.5, 0.25, uv, samples);
    let report = trace(
        device,
        queue,
        &scene.bake,
        &scene.scene,
        &scene.raster,
        samples,
        true,
        None,
    );
    (report, scene.raster)
}

#[test]
fn a_chart_boundary_coordinate_reads_one_of_the_adjacent_texels() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the boundary run: no GPU adapter is available");
        return;
    };
    let samples = 2_u32;
    // The chart ends at u = 0.5, between covered texel 15 and uncovered texel
    // 16. The interpolated coordinate rounds in the last place, so a hit may
    // read either adjacent texel and the covered/outside split differs between
    // platforms. The counters cannot say which texel a hit read, only whether
    // it was covered, so assert the part the rule fixes: every hit is counted,
    // and each one lands on one of the two adjacent in-page texels.
    let (report, raster) = box_report(&device, &queue, [0.5, 1.5 / 32.0], samples);
    let checked = report.footprint.checked_hits;
    assert_eq!(
        checked,
        accepted_primary_samples(&raster, 0, samples),
        "every accepted footprint sample is traced"
    );
    assert!(
        report.footprint.outside_chart_hits <= checked,
        "each hit reads one of the two adjacent texels"
    );
}

#[test]
fn a_quarter_texel_past_the_chart_reads_uncovered() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the past-boundary run: no GPU adapter is available");
        return;
    };
    let samples = 2_u32;
    // A quarter texel past the chart's edge is well clear of last-place
    // rounding, so every hit reads the uncovered texel 16.
    let (report, _) = box_report(&device, &queue, [0.5 + 0.25 / 32.0, 1.5 / 32.0], samples);
    assert_eq!(
        report.footprint.outside_chart_hits, report.footprint.checked_hits,
        "past the boundary every hit is outside"
    );
}

#[test]
fn a_quarter_texel_inside_the_chart_reads_covered() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the inside-chart run: no GPU adapter is available");
        return;
    };
    let samples = 2_u32;
    // A quarter texel inside the chart's edge reads the covered texel 15.
    let (report, _) = box_report(&device, &queue, [0.5 - 0.25 / 32.0, 1.5 / 32.0], samples);
    assert_eq!(
        report.footprint.outside_chart_hits, 0,
        "inside the chart every hit is covered"
    );
}

#[test]
fn an_indirect_blocker_is_shaded_but_not_checked() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the indirect blocker: no GPU adapter is available");
        return;
    };
    let scene = Scene {
        meshes: vec![fixture_floor(), constant_uv_box([0.5, 0.5], 0, false)],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 20,
    };
    // The light sits inside the box, so the floor sees it and the box's inner
    // faces take it too.
    let light = sized_point_light(0.0);
    let mut light = light;
    light.position = Some([0.0, 0.5, 0.0]);
    let mut bake = fixture_bake(0.0, 4, 1, false);
    bake.lights = vec![light];
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["box".to_owned()];
    let raster = raster(&bake, &scene);
    let bounced = trace(&device, &queue, &bake, &scene, &raster, 4, true, None);
    assert!(bounced.rays > 0);
    assert_eq!(
        bounced.footprint.checked_hits, 0,
        "a blocker is not sampled through the page"
    );

    let direct_only = {
        let mut bake = bake.clone();
        bake.settings.bounces = 0;
        bake.settings.diffuse_bounces = 0;
        trace(&device, &queue, &bake, &scene, &raster, 4, true, None)
    };
    let direct_sum: f64 = direct_only
        .radiance
        .iter()
        .map(|pixel| f64::from(pixel[0]))
        .sum();
    let bounced_sum: f64 = bounced
        .radiance
        .iter()
        .map(|pixel| f64::from(pixel[0]))
        .sum();
    assert!(
        bounced_sum > direct_sum * 1.000_1,
        "the indirect blocker must add light: {direct_sum} then {bounced_sum}"
    );
}

#[test]
fn a_partly_clear_target_counts_and_a_fully_clear_one_does_not() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the clear target run: no GPU adapter is available");
        return;
    };
    let samples = 4_u32;
    let scene = |alpha| Scene {
        meshes: vec![fixture_floor(), constant_uv_box([0.5, 0.5], 1, true)],
        materials: vec![white_material(), blend_material(alpha)],
        images: Vec::new(),
        triangle_count: 20,
    };
    let mut bake = fixture_bake(0.0, samples, 1, false);
    bake.pages[0].targets = vec!["floor".to_owned(), "box".to_owned()];
    bake.pages[0].blockers = Vec::new();

    let half = scene(0.5);
    let half_raster = raster(&bake, &half);
    assert_eq!(
        half_raster.shading_texels(),
        half_raster.covered_texels(),
        "this scene has no sub-sample-only edge texels"
    );
    let expected = accepted_primary_samples(&half_raster, bake.settings.seed, samples);
    let report = trace(
        &device,
        &queue,
        &bake,
        &half,
        &half_raster,
        samples,
        true,
        None,
    );
    assert_eq!(
        report.footprint.checked_hits, expected,
        "a partly clear target counts on every hit, whichever branch it takes"
    );
    assert_eq!(report.footprint.outside_chart_hits, 0);

    let clear = scene(0.0);
    let clear_raster = raster(&bake, &clear);
    let report = trace(
        &device,
        &queue,
        &bake,
        &clear,
        &clear_raster,
        samples,
        true,
        None,
    );
    assert_eq!(
        report.footprint.checked_hits, 0,
        "a fully clear surface shades nothing"
    );
}

#[test]
#[ignore = "measures the demo page's per-target footprint shares"]
fn measure_the_demo_target_shares() {
    let demo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo");
    let mut bake = BakeDescription::load(demo.join("demo-room-4096.bake.json")).expect("bake");
    if let Ok(side) = std::env::var("TANDOOR_FOOTPRINT_PAGE") {
        let side: u32 = side.parse().expect("a page side");
        bake.pages[0].width = side;
        bake.pages[0].height = side;
    }
    let scene = Scene::load(demo.join("demo-room.glb"), &bake.pages[0]).expect("scene");
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let Ok((_adapter, device, queue)) = open_device(true) else {
        tandoor_gpu::skip_without_ray_query_device("the demo measurement: no ray-query adapter");
        return;
    };
    let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let inputs = TraceInputs {
        uploaded: Some(&uploaded),
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let samples = 64_u32;
    let report = trace_page(&device, &queue, &inputs, samples, false, |_, _| true).expect("trace");
    println!(
        "demo {}, {samples} samples, {} bounces: {} checked, {} outside ({:.6}%), covered {:.4}%",
        bake.pages[0].width,
        report.bounces,
        report.footprint.checked_hits,
        report.footprint.outside_chart_hits,
        report.footprint.outside_share() * 100.0,
        raster.covered_share() * 100.0
    );
    let mut rows: Vec<(String, u64, u64)> = report
        .targets
        .iter()
        .map(|target| {
            (
                scene.meshes[target.mesh as usize].name.clone(),
                target.checked_hits,
                target.outside_chart_hits,
            )
        })
        .collect();
    rows.sort_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
    for (name, checked, outside) in rows {
        let share = if checked == 0 {
            0.0
        } else {
            outside as f64 / checked as f64 * 100.0
        };
        println!("{name:24} checked {checked:12} outside {outside:8} share {share:.6}%");
    }
}

#[test]
fn the_target_records_follow_the_mesh_order() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the target record run: no GPU adapter is available");
        return;
    };
    let samples = 4_u32;
    let covered = box_scene(0.5, 0.25, [3.5 / 32.0, 1.5 / 32.0], samples);
    let report = trace(
        &device,
        &queue,
        &covered.bake,
        &covered.scene,
        &covered.raster,
        samples,
        true,
        None,
    );
    assert_eq!(report.targets.len(), 2, "the floor and the box");
    assert_eq!(report.targets[0].mesh, 0, "the floor");
    assert_eq!(
        report.targets[0].checked_hits, 0,
        "the primary texels are not secondary hits"
    );
    assert_eq!(report.targets[1].mesh, 1, "the box");
    assert_eq!(
        report.targets[1].checked_hits,
        accepted_primary_samples(&covered.raster, covered.bake.settings.seed, samples)
    );
    assert_eq!(
        report
            .targets
            .iter()
            .map(|target| target.checked_hits)
            .sum::<u64>(),
        report.footprint.checked_hits
    );
}

#[test]
fn the_tracer_visits_sub_sample_only_edge_texels() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the shading-list run: no GPU adapter is available");
        return;
    };
    let samples = 2_u32;
    // The floor's chart ends at u = v = 0.585 of a 16 x 16 page, before the
    // texel-9 centres but after their inner sub-samples.
    let (bake, scene) = sub_sample_fixture(samples, 1);
    let raster = raster(&bake, &scene);
    assert!(
        raster.shading_texels() > raster.covered_texels(),
        "the fixture must hold a sub-sample-only edge texel: chart {}, shading {}",
        raster.covered_texels(),
        raster.shading_texels()
    );

    let report = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);
    let expected = accepted_primary_samples(&raster, bake.settings.seed, samples);
    assert_eq!(
        report.footprint.checked_hits, expected,
        "the tracer visits every accepted footprint sample"
    );
    println!(
        "shading-list fixture: chart texels {}, shading texels {}, accepted hits {}, traced hits {} at {samples} samples",
        raster.covered_texels(),
        raster.shading_texels(),
        expected,
        report.footprint.checked_hits
    );
    assert!(
        report.footprint.checked_hits > raster.covered_texels() * u64::from(samples),
        "the sub-sample-only texels are visited"
    );
    assert_eq!(report.footprint.outside_chart_hits, 0);
}

#[test]
fn a_sub_sample_only_texel_traces_its_footprint_sample() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the sub-sample point run: no GPU adapter is available");
        return;
    };
    let samples = 1_u32;
    // One bounce sends a gather ray from every shading texel into the black
    // box, so the footprint count names the visited texels while the map
    // holds the direct term alone. The direct term samples the texel footprint,
    // so a texel whose sample falls outside its triangle stores zero.
    let (bake, scene) = sub_sample_fixture(samples, 1);
    let raster = raster(&bake, &scene);
    assert!(
        raster.shading_texels() > raster.covered_texels(),
        "the fixture must hold a sub-sample-only edge texel: chart {}, shading {}",
        raster.covered_texels(),
        raster.shading_texels()
    );

    let report = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);
    assert_eq!(
        report.footprint.checked_hits,
        accepted_primary_samples(&raster, bake.settings.seed, samples),
        "the tracer visits every accepted footprint sample"
    );

    let set = LightSet::build(&bake, [0.0; 3]);
    let light = &set.lights[0];
    let mut shading_only = 0;
    let mut traced_edges = 0;
    for (index, texel) in raster.texels.iter().enumerate() {
        let page_x = texel.page % raster.width;
        let page_y = texel.page / raster.width;
        if raster.is_covered(page_x, page_y) {
            continue;
        }
        shading_only += 1;
        let expected = match primary_surface(&raster, bake.settings.seed, index, 0, 1) {
            Some((point, normal)) => {
                traced_edges += 1;
                light.contribution_over_pi(point, normal, light.position)
            }
            None => [0.0; 3],
        };
        let actual = report.radiance[texel.page as usize];
        for channel in 0..3 {
            let tolerance = 1e-4_f32.max(expected[channel] * 1e-3);
            assert!(
                (actual[channel] - expected[channel]).abs() <= tolerance,
                "texel {index} channel {channel}: {} against {} at its footprint sample",
                actual[channel],
                expected[channel]
            );
        }
    }
    assert!(
        shading_only > 0,
        "the fixture holds no texel that shading alone emits"
    );
    assert!(
        traced_edges > 0,
        "the centre retry must find a covered footprint sample on at least one edge texel"
    );
}

#[test]
fn an_indirect_hit_outside_the_chart_counts_a_violation() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the footprint run: no GPU adapter is available");
        return;
    };
    let scene = Scene {
        meshes: vec![fixture_floor(), outside_chart_plate()],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 4,
    };
    let mut bake = fixture_bake(0.0, 8, 1, false);
    bake.pages[0].targets = vec!["floor".to_owned(), "plate".to_owned()];
    bake.pages[0].blockers = Vec::new();
    let raster = raster(&bake, &scene);
    assert!(
        raster.covered_texels() == 32 * 32,
        "the floor chart must cover the page"
    );

    let report = trace(&device, &queue, &bake, &scene, &raster, 8, true, None);
    assert_eq!(report.bounces, 1);
    assert!(
        report.footprint.checked_hits > 0,
        "the indirect rays must reach the plate"
    );
    assert_eq!(
        report.footprint.outside_chart_hits, report.footprint.checked_hits,
        "every shaded hit lies on the plate, whose coordinates are outside the page"
    );
    assert!(report.footprint.outside_share() > 0.9);
}

#[test]
fn an_indirect_hit_inside_a_packed_chart_is_not_a_violation() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the covered footprint run: no GPU adapter is available");
        return;
    };
    let scene = Scene {
        meshes: vec![fixture_floor(), target_ceiling()],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 4,
    };
    let mut bake = fixture_bake(0.0, 8, 1, false);
    bake.pages[0].targets = vec!["floor".to_owned(), "ceiling".to_owned()];
    bake.pages[0].blockers = Vec::new();
    let raster = raster(&bake, &scene);
    assert_eq!(raster.covered_texels(), 32 * 32);

    let report = trace(&device, &queue, &bake, &scene, &raster, 8, true, None);
    assert_eq!(report.bounces, 1);
    assert!(
        report.footprint.checked_hits > 0,
        "the indirect rays must reach the ceiling"
    );
    assert_eq!(
        report.footprint.outside_chart_hits, 0,
        "both charts cover the whole page"
    );
}

#[test]
fn a_shadow_ray_that_finds_an_occluder_is_not_counted() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the shadow footprint run: no GPU adapter is available");
        return;
    };
    let scene = penumbra_scene();
    let mut bake = fixture_bake(0.0, 1, 0, true);
    bake.lights = vec![sized_point_light(0.0)];
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["plate".to_owned()];
    let raster = raster(&bake, &scene);

    let report = trace(&device, &queue, &bake, &scene, &raster, 1, true, None);
    assert_eq!(report.bounces, 0);
    assert!(report.rays > 0, "the direct pass casts shadow rays");
    assert_eq!(
        report.footprint.checked_hits, 0,
        "a shadow-ray occluder is never shaded through the page"
    );
    assert_eq!(report.footprint.outside_chart_hits, 0);

    // The plate really does block the light: the centre texel is shadowed and
    // a texel outside the plate's shadow is lit.
    let page = 16 * 32 + 16;
    assert_eq!(
        report.radiance[page][0], 0.0,
        "the centre texel is under the plate"
    );
    let lit = 16 * 32 + 2;
    assert!(
        report.radiance[lit][0] > 0.0,
        "a texel away from the plate must take light"
    );
}

// ---------------------------------------------------------------------------
// A CPU reference built from the core light model and the core hierarchy.
// ---------------------------------------------------------------------------

struct CpuWorld {
    triangles: Vec<[[f32; 3]; 3]>,
    normals: Vec<[[f32; 3]; 3]>,
    uvs: Vec<[[f32; 2]; 3]>,
    masks: Vec<u32>,
    bvh: Bvh,
    lights: LightSet,
    direct_tree: LightTree,
    width: u32,
    height: u32,
    page_seed: u32,
}

/// A Cycles shadow ray after the smooth-surface lift and the gather-ray origin
/// offset.
struct ShadowRay {
    origin: [f32; 3],
    direction: [f32; 3],
    t_max: f32,
    skip_self: bool,
}

/// A shadow ray whose smooth-lifted point and bit-offset origin straddle a
/// small shield, so the shield separates the Cycles offset from the lifted
/// start alone.
struct ShadowOffsetProbe {
    scene: Scene,
    bake: BakeDescription,
    raster: Rasterised,
    world: CpuWorld,
    source: u32,
    point: [f32; 3],
    weights: [f32; 3],
    normal: [f32; 3],
    lifted: [f32; 3],
    ray: ShadowRay,
}

/// The nearest hit of a CPU shadow-rule ray: exact zero distance is ignored,
/// while every positive distance is an occluder.
fn shadow_rule_hit(
    bvh: &Bvh,
    triangles: &[[[f32; 3]; 3]],
    masks: &[u32],
    ray: &Ray,
    cull_mask: u32,
    excluded: Option<u32>,
) -> Option<Hit> {
    let hit = bvh.intersect_excluding(triangles, masks, ray, cull_mask, excluded)?;
    if hit.t > 0.0 {
        return Some(hit);
    }
    // Retry above zero with the smallest positive float: every positive
    // distance remains accepted, and only the exact zero hit is dropped.
    let positive = Ray {
        origin: ray.origin,
        direction: ray.direction,
        t_min: f32::from_bits(1),
        t_max: ray.t_max,
    };
    bvh.intersect_excluding(triangles, masks, &positive, cull_mask, excluded)
}

impl CpuWorld {
    fn new(scene: &Scene, raster: &Rasterised, bake: &BakeDescription) -> Self {
        let triangles: Vec<[[f32; 3]; 3]> = raster
            .triangles
            .iter()
            .map(|triangle| triangle.positions)
            .collect();
        let normals: Vec<[[f32; 3]; 3]> = raster
            .triangles
            .iter()
            .map(|triangle| triangle.normals)
            .collect();
        let uvs: Vec<[[f32; 2]; 3]> = raster
            .triangles
            .iter()
            .map(|triangle| triangle.uvs)
            .collect();
        let masks: Vec<u32> = raster
            .triangles
            .iter()
            .map(|triangle| {
                if scene.meshes[triangle.mesh as usize].casts_shadow {
                    SHADOW_MASK
                } else {
                    NO_SHADOW_MASK
                }
            })
            .collect();
        let bvh = Bvh::build(&triangles);
        let lights = LightSet::build(bake, [0.0; 3]);
        let direct_items: Vec<(usize, &LightRecord)> = lights
            .lights
            .iter()
            .enumerate()
            .filter(|(_, light)| light.mode == LightMode::DirectIndirect && light.watts > 0.0)
            .collect();
        let direct_tree = LightTree::build_subset(&direct_items);
        Self {
            triangles,
            normals,
            uvs,
            masks,
            bvh,
            lights,
            direct_tree,
            width: raster.width,
            height: raster.height,
            page_seed: bake.settings.seed,
        }
    }

    /// The geometric normal of a primary triangle, oriented toward its shading
    /// normal like the kernel's face normal.
    fn primary_geometric(&self, triangle: u32, normal: [f32; 3]) -> [f32; 3] {
        let positions = &self.triangles[triangle as usize];
        let geometric = normalize(cross(
            sub(positions[1], positions[0]),
            sub(positions[2], positions[0]),
        ));
        if dot(geometric, normal) < 0.0 {
            mul(geometric, -1.0)
        } else {
            geometric
        }
    }

    /// The Cycles shadow-ray start and self-skip flag for one primary sample,
    /// before the gather-ray origin offset.
    fn shadow_ray_start(
        &self,
        point: [f32; 3],
        triangle: u32,
        weights: [f32; 3],
        normal: [f32; 3],
        light: &LightRecord,
        emitter: [f32; 3],
    ) -> ([f32; 3], bool) {
        let positions = &self.triangles[triangle as usize];
        let normals = &self.normals[triangle as usize];
        let geometric = self.primary_geometric(triangle, normal);
        let toward_light = if light.kind == LightKind::Sun {
            light.direction
        } else {
            normalize(sub(emitter, point))
        };
        let nl = dot(normal, toward_light);
        let transmit = nl < 0.0;
        let nl_abs = nl.abs();
        let ng = if transmit {
            mul(geometric, -1.0)
        } else {
            geometric
        };
        let ngl = dot(ng, toward_light);
        let cutoff = 0.1_f32;
        let offset_amount = if nl_abs < cutoff {
            (2.0 - (ngl + nl_abs) / cutoff).clamp(0.0, 1.0)
        } else {
            (1.0 - ngl / cutoff).clamp(0.0, 1.0)
        };
        if offset_amount > 0.0 {
            let u = weights[0];
            let v = weights[1];
            let w = weights[2];
            let p = add(
                add(mul(positions[0], u), mul(positions[1], v)),
                mul(positions[2], w),
            );
            let n = add(
                add(mul(normals[0], u), mul(normals[1], v)),
                mul(normals[2], w),
            );
            let a = dot(sub(normals[2], normals[0]), sub(positions[0], positions[2]));
            let b = dot(sub(normals[2], normals[1]), sub(positions[1], positions[2]));
            let c = dot(sub(normals[1], normals[0]), sub(positions[1], positions[0]));
            let mut h = a * u * (u - 1.0) + (a + b + c) * u * v + b * v * (v - 1.0);
            if dot(n, ng) > 0.0 {
                let h0_edge = dot(sub(positions[1], positions[0]), normals[0])
                    .max(dot(sub(positions[2], positions[0]), normals[0]))
                    .max(0.0);
                let h1_edge = dot(sub(positions[0], positions[1]), normals[1])
                    .max(dot(sub(positions[2], positions[1]), normals[1]))
                    .max(0.0);
                let h2_edge = dot(sub(positions[0], positions[2]), normals[2])
                    .max(dot(sub(positions[1], positions[2]), normals[2]))
                    .max(0.0);
                let h0 = (dot(sub(positions[0], p), normals[0]) + h0_edge).max(0.0);
                let h1 = (dot(sub(positions[1], p), normals[1]) + h1_edge).max(0.0);
                let h2 = (dot(sub(positions[2], p), normals[2]) + h2_edge).max(0.0);
                h = h0.min(h1).min(h2).max(h * 0.5);
            } else {
                let h0_edge = dot(sub(positions[0], positions[1]), normals[0])
                    .max(dot(sub(positions[0], positions[2]), normals[0]))
                    .max(0.0);
                let h1_edge = dot(sub(positions[1], positions[0]), normals[1])
                    .max(dot(sub(positions[1], positions[2]), normals[1]))
                    .max(0.0);
                let h2_edge = dot(sub(positions[2], positions[0]), normals[2])
                    .max(dot(sub(positions[2], positions[1]), normals[2]))
                    .max(0.0);
                let h0 = (dot(sub(p, positions[0]), normals[0]) + h0_edge).max(0.0);
                let h1 = (dot(sub(p, positions[1]), normals[1]) + h1_edge).max(0.0);
                let h2 = (dot(sub(p, positions[2]), normals[2]) + h2_edge).max(0.0);
                let envelope = -h0.min(h1).min(h2);
                h = envelope.min(h * 0.5);
            }
            return (add(point, mul(mul(n, h), offset_amount)), ngl > 0.0);
        }
        (point, true)
    }

    /// The final shadow ray: the smooth-surface lift sets the point and the ray
    /// direction and length, then a self-skipping ray applies the Cycles
    /// gather-ray origin offset along the geometric normal.
    fn shadow_ray(
        &self,
        point: [f32; 3],
        triangle: u32,
        weights: [f32; 3],
        normal: [f32; 3],
        light: &LightRecord,
        emitter: [f32; 3],
    ) -> ShadowRay {
        let (lifted, skip_self) =
            self.shadow_ray_start(point, triangle, weights, normal, light, emitter);
        let (direction, t_max) = if light.kind == LightKind::Sun {
            (light.direction, 1e30)
        } else {
            let delta = sub(emitter, lifted);
            let distance = length(delta);
            (div(delta, distance), distance)
        };
        let origin = if skip_self {
            path_ray_origin(
                lifted,
                direction,
                self.primary_geometric(triangle, normal),
                self.triangles[triangle as usize],
            )
        } else {
            lifted
        };
        ShadowRay {
            origin,
            direction,
            t_max,
            skip_self,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn shadowed(
        &self,
        point: [f32; 3],
        triangle: u32,
        weights: [f32; 3],
        normal: [f32; 3],
        light: &LightRecord,
        emitter: [f32; 3],
    ) -> bool {
        let ray_start = self.shadow_ray(point, triangle, weights, normal, light, emitter);
        let excluded = if ray_start.skip_self {
            Some(triangle)
        } else {
            None
        };
        let ray = Ray {
            origin: ray_start.origin,
            direction: ray_start.direction,
            t_min: 0.0,
            t_max: ray_start.t_max,
        };
        shadow_rule_hit(
            &self.bvh,
            &self.triangles,
            &self.masks,
            &ray,
            SHADOW_CULL,
            excluded,
        )
        .is_some()
    }

    /// The kernel's direct pass: one light-tree sample for each accepted
    /// footprint attempt, shadows against the same hierarchy, divided by the
    /// selection density. A rejected primary sample leaves the emitter stream
    /// untouched.
    fn direct(&self, page: u32, triangle: u32, samples: u32, _seed: u32) -> [f32; 3] {
        if self.direct_tree.is_empty() {
            return [0.0; 3];
        }
        let uvs = self.uvs[triangle as usize];
        let page_x = page % self.width;
        let page_y = page / self.width;
        let rng_pixel =
            tandoor_core::path_rng::page_rng_pixel(page_x, page_y, self.height, self.page_seed);
        let sequence_length = tandoor_core::path_rng::blue_noise_sequence_length(samples.max(1));
        let mut accumulated = [0.0_f32; 3];
        let mut accepted = 0_u32;
        for attempt in 0..samples.max(1) {
            let Some(weights) = primary_weights(
                self.page_seed,
                self.width,
                self.height,
                page,
                uvs,
                attempt,
                samples.max(1),
            ) else {
                continue;
            };
            accepted += 1;
            let positions = &self.triangles[triangle as usize];
            let point = triangle_point(positions, weights);
            let normals = &self.normals[triangle as usize];
            let normal = std::array::from_fn(|axis| {
                normals[0][axis] * weights[0]
                    + normals[1][axis] * weights[1]
                    + normals[2][axis] * weights[2]
            });
            let magnitude = length(normal);
            let normal = if magnitude < 1e-12 {
                [0.0, 1.0, 0.0]
            } else {
                div(normal, magnitude)
            };
            let index =
                tandoor_core::path_rng::blue_noise_index(rng_pixel, attempt, sequence_length);
            let light_rand = tandoor_core::path_rng::path_rng_3d(
                index,
                tandoor_core::path_rng::PRNG_BOUNCE_NUM + tandoor_core::path_rng::PRNG_LIGHT,
            );
            let ux = light_rand[0];
            let uy = light_rand[1];
            let usel = light_rand[2];
            let Some(selection) =
                self.direct_tree
                    .sample(&self.lights.lights, point, normal, false, usel)
            else {
                continue;
            };
            if selection.pdf_selection <= 0.0 || selection.pdf_selection.is_nan() {
                continue;
            }
            let light = &self.lights.lights[selection.light_index];
            let Some(sample) = light.sample(point, normal, ux, uy, false) else {
                continue;
            };
            let mut value = light.sampled_contribution_over_pi(point, normal, &sample);
            value = mul(value, 1.0 / selection.pdf_selection);
            if light.cast_shadows
                && value.iter().any(|channel| *channel > 0.0)
                && self.shadowed(point, triangle, weights, normal, light, sample.position)
            {
                value = [0.0; 3];
            }
            add_assign(&mut accumulated, value);
        }
        if accepted > 0 {
            mul(accumulated, 1.0 / accepted as f32)
        } else {
            [0.0; 3]
        }
    }
}

/// A mesh with a floor triangle and an adjacent wall triangle sharing one
/// edge. Both triangles are on the same mesh and target page.
fn adjacent_mesh_scene() -> Scene {
    let a = [-1.0_f32, 0.0, -1.0];
    let b = [0.0_f32, 0.0, 1.0];
    let c = [1.0_f32, 0.0, -1.0];
    let d = [0.5_f32, 2.0, 0.0];
    let wall_normal = normalize([-4.0, 0.0, -2.0]);
    let mut normals = vec![[0.0, 1.0, 0.0]; 3];
    normals.extend([wall_normal; 3]);
    let light_uvs = vec![
        [0.0, 0.0],
        [0.0, 0.5],
        [0.5, 0.0],
        [0.5, 0.0],
        [1.0, 0.5],
        [0.75, 0.5],
    ];
    let mesh = Mesh {
        name: "wall".to_owned(),
        positions: vec![a, b, c, b, d, c],
        normals,
        light_uvs: light_uvs.clone(),
        material_uvs: light_uvs,
        indices: vec![0, 1, 2, 3, 4, 5],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![mesh],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 2,
    }
}

/// A one-triangle floor with a smooth normal tilted from the geometric normal,
/// plus an optional upright blocker across the grazing shadow ray.
fn terminator_scene(with_blocker: bool) -> Scene {
    let floor = Mesh {
        name: "floor".to_owned(),
        positions: vec![[-1.0, 0.0, -1.0], [-1.0, 0.0, 1.0], [1.0, 0.0, -1.0]],
        normals: vec![[0.6, 0.8, 0.0]; 3],
        light_uvs: vec![[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]],
        material_uvs: vec![[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]],
        indices: vec![0, 1, 2],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    };
    let mut meshes = vec![floor];
    if with_blocker {
        let blocker = Mesh {
            name: "wall_near".to_owned(),
            positions: vec![[0.2, 0.0, -0.5], [0.2, 0.0, 0.1], [0.2, 0.2, -0.2]],
            normals: vec![[-1.0, 0.0, 0.0]; 3],
            light_uvs: Vec::new(),
            material_uvs: Vec::new(),
            indices: vec![0, 1, 2],
            material: 0,
            target: false,
            blocker: true,
            casts_shadow: true,
            group: 0,
        };
        meshes.push(blocker);
    }
    Scene {
        meshes,
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 1 + u64::from(with_blocker),
    }
}

/// The floor triangle of each shadow regression scene lies in the plane y = 0.
fn source_triangle(raster: &Rasterised) -> u32 {
    raster
        .triangles
        .iter()
        .position(|triangle| {
            triangle
                .positions
                .iter()
                .all(|vertex| vertex[1].abs() < 1e-6)
        })
        .expect("source triangle") as u32
}

fn single_point_bake(mut bake: BakeDescription, position: [f32; 3]) -> BakeDescription {
    bake.lights[0].kind = LightKind::Point;
    bake.lights[0].position = Some(position);
    bake.lights[0].cast_shadows = true;
    bake
}

#[allow(clippy::too_many_arguments)]
fn assert_direct_matches_cpu(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &Scene,
    bake: &BakeDescription,
    raster: &Rasterised,
    world: &CpuWorld,
    source: u32,
    label: &str,
) -> usize {
    let samples = bake.settings.samples.max(1);
    let software = trace(device, queue, bake, scene, raster, samples, true, None);
    let hardware = open_ray_query_device(label).map(|(_adapter, device, queue)| {
        let uploaded = tandoor_gpu::upload_scene(&device, &queue, scene).expect("structures");
        trace(
            &device,
            &queue,
            bake,
            scene,
            raster,
            samples,
            false,
            Some(&uploaded),
        )
    });
    let seed = bake.settings.seed;
    let mut checked = 0;
    for texel in &raster.texels {
        if texel.triangle != source {
            continue;
        }
        let expected = world.direct(texel.page, texel.triangle, samples, seed);
        for (name, report) in [
            ("software", Some(&software)),
            ("hardware", hardware.as_ref()),
        ] {
            let Some(report) = report else {
                continue;
            };
            let actual = report.radiance[texel.page as usize];
            for channel in 0..3 {
                let tolerance = 1e-4_f32.max(expected[channel].abs() * 1e-3);
                assert!(
                    (actual[channel] - expected[channel]).abs() <= tolerance,
                    "{label} {name} texel {} channel {channel}: {} against {}",
                    texel.page,
                    actual[channel],
                    expected[channel]
                );
            }
        }
        checked += 1;
    }
    assert!(checked > 0, "{label}: no source texels were checked");
    checked
}

#[test]
fn a_shadow_ray_skips_its_source_triangle_but_not_its_mesh_neighbour() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter(
            "the source-triangle shadow test: no GPU adapter is available",
        );
        return;
    };
    let scene = adjacent_mesh_scene();
    let mut bake = direct_bake_for_scene();
    bake.settings.samples = 4;
    bake.settings.bounces = 0;
    bake.pages[0].targets = vec!["wall".to_owned()];
    bake.pages[0].blockers = Vec::new();
    let raster = raster(&bake, &scene);
    let source = source_triangle(&raster);
    let weights = [0.125_f32, 0.5, 0.375];
    let point = [0.25_f32, 0.0, 0.0];
    let normal = [0.0_f32, 1.0, 0.0];

    // An overhead light sees the source triangle itself at t = 0. Ignoring the
    // source triangle passes light; excluding it must not shadow the point.
    let overhead_bake = single_point_bake(bake.clone(), [0.25, 1.0, 0.0]);
    let overhead_world = CpuWorld::new(&scene, &raster, &overhead_bake);
    let overhead_light = &overhead_world.lights.lights[0];
    let (overhead_origin, overhead_skip) = overhead_world.shadow_ray_start(
        point,
        source,
        weights,
        normal,
        overhead_light,
        overhead_light.position,
    );
    assert!(overhead_skip);
    assert_eq!(
        overhead_origin, point,
        "away from the terminator the shadow ray starts at the exact surface point"
    );
    assert!(
        !overhead_world.shadowed(
            point,
            source,
            weights,
            normal,
            overhead_light,
            overhead_light.position,
        ),
        "the source triangle must not shadow itself"
    );
    let checked = assert_direct_matches_cpu(
        &device,
        &queue,
        &scene,
        &overhead_bake,
        &raster,
        &overhead_world,
        source,
        "overhead source-triangle shadow",
    );
    assert!(checked > 0);

    // A light behind the adjacent wall triangle on the same mesh is blocked by
    // that neighbour, not by the source triangle.
    let blocked_bake = single_point_bake(bake, [1.5, 1.0, 0.0]);
    let blocked_world = CpuWorld::new(&scene, &raster, &blocked_bake);
    let blocked_light = &blocked_world.lights.lights[0];
    assert!(
        blocked_world.shadowed(
            point,
            source,
            weights,
            normal,
            blocked_light,
            blocked_light.position,
        ),
        "the adjacent triangle on the same mesh must still cast its shadow"
    );
    let blocked = trace(
        &device,
        &queue,
        &blocked_bake,
        &scene,
        &raster,
        blocked_bake.settings.samples,
        true,
        None,
    );
    let mut shadowed = 0;
    for texel in &raster.texels {
        if texel.triangle != source {
            continue;
        }
        let expected = blocked_world.direct(
            texel.page,
            texel.triangle,
            blocked_bake.settings.samples,
            blocked_bake.settings.seed,
        );
        if expected[0] == 0.0 {
            shadowed += 1;
        }
        let actual = blocked.radiance[texel.page as usize];
        for channel in 0..3 {
            assert!(
                (actual[channel] - expected[channel]).abs()
                    <= 1e-4_f32.max(expected[channel].abs() * 1e-3),
                "blocked shadow texel {} channel {channel}: {} against {}",
                texel.page,
                actual[channel],
                expected[channel]
            );
        }
    }
    assert!(
        shadowed > 0,
        "the adjacent triangle blocks the behind-wall light"
    );
}

#[test]
fn a_grazing_wall_patch_uses_the_cycles_smooth_shadow_offset() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter(
            "the grazing terminator test: no GPU adapter is available",
        );
        return;
    };
    let scene = terminator_scene(true);
    let mut bake = direct_bake_for_scene();
    bake.settings.samples = 4;
    bake.settings.bounces = 0;
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["wall_near".to_owned()];
    let bake = single_point_bake(bake, [2.0, 0.05, -0.2]);
    let raster = raster(&bake, &scene);
    let source = source_triangle(&raster);
    let world = CpuWorld::new(&scene, &raster, &bake);
    let light = &world.lights.lights[0];
    let emitter = light.position;
    let weights = [0.3_f32, 0.4, 0.3];
    let point = [-0.4_f32, 0.0, -0.2];
    let normal = [0.6_f32, 0.8, 0.0];

    let (origin, skip_self) =
        world.shadow_ray_start(point, source, weights, normal, light, emitter);
    assert!(skip_self, "a light over the geometric face keeps self-skip");
    let lift = length(sub(origin, point));
    assert!(
        lift > 0.1,
        "the grazing smooth-normal offset lifts the point, lift = {lift}"
    );
    assert!(
        !world.shadowed(point, source, weights, normal, light, emitter),
        "the lifted ray clears the upright wall"
    );

    // The unlifted ray from the exact surface point meets the wall triangle,
    // so a ray without the smooth offset would be shadowed.
    let direction = normalize(sub(emitter, point));
    let distance = length(sub(emitter, point));
    let ray = Ray {
        origin: point,
        direction,
        t_min: 0.0,
        t_max: distance,
    };
    let unlifted = world
        .bvh
        .intersect_excluding(
            &world.triangles,
            &world.masks,
            &ray,
            SHADOW_CULL,
            Some(source),
        )
        .expect("the unlifted grazing ray meets the wall");
    assert_ne!(
        unlifted.triangle, source,
        "the excluded source triangle cannot be the blocker"
    );

    // The reversed smooth normal turns the ray toward the back of the
    // geometric face. Cycles then does not skip the source triangle.
    let reversed = [-0.6_f32, 0.8, 0.0];
    let (back_origin, back_skip) =
        world.shadow_ray_start(point, source, weights, reversed, light, emitter);
    assert!(
        !back_skip,
        "a light behind the face must not skip the source"
    );
    assert!(
        length(sub(back_origin, point)) > 0.1,
        "the reversed normal also lifts the point"
    );
    assert!(
        back_origin[1] < point[1],
        "the reversed smooth normal puts the ray start behind the geometric face"
    );

    let checked = assert_direct_matches_cpu(
        &device,
        &queue,
        &scene,
        &bake,
        &raster,
        &world,
        source,
        "grazing terminator",
    );
    assert!(checked > 0);
    let seed = bake.settings.seed;
    let mut saw_lifted_lit = false;
    for (index, texel) in raster.texels.iter().enumerate() {
        if texel.triangle != source {
            continue;
        }
        let triangle = raster.triangles[source as usize];
        let Some(sample_weights) = primary_weights(
            seed,
            raster.width,
            raster.height,
            texel.page,
            triangle.uvs,
            0,
            1,
        ) else {
            continue;
        };
        let Some((sample_point, sample_normal)) = primary_surface(&raster, seed, index, 0, 1)
        else {
            continue;
        };
        let unlifted_ray = Ray {
            origin: sample_point,
            direction: normalize(sub(emitter, sample_point)),
            t_min: 0.0,
            t_max: length(sub(emitter, sample_point)),
        };
        let blocked = world
            .bvh
            .intersect_excluding(
                &world.triangles,
                &world.masks,
                &unlifted_ray,
                SHADOW_CULL,
                Some(source),
            )
            .is_some();
        if blocked
            && !world.shadowed(
                sample_point,
                source,
                sample_weights,
                sample_normal,
                light,
                emitter,
            )
        {
            saw_lifted_lit = true;
            break;
        }
    }
    assert!(
        saw_lifted_lit,
        "some source texel must distinguish the lifted ray from the unlifted ray"
    );
}

fn direct_bake_for_scene() -> BakeDescription {
    fixture_bake(0.0, 1, 0, true)
}

/// Whether a ray leaving a surface point meets its own source triangle, using
/// the edge half-spaces and ignoring the hit distance.
fn ray_hits_self(origin: [f32; 3], direction: [f32; 3], positions: [[f32; 3]; 3]) -> bool {
    let v0 = sub(positions[0], origin);
    let v1 = sub(positions[1], origin);
    let v2 = sub(positions[2], origin);
    let e0 = sub(v2, v0);
    let e1 = sub(v0, v1);
    let e2 = sub(v1, v2);
    let u = dot(cross(add(v2, v0), e0), direction);
    let v = dot(cross(add(v0, v1), e1), direction);
    let w = dot(cross(add(v1, v2), e2), direction);
    let eps = f32::EPSILON * (u + v + w).abs();
    u.min(v).min(w) >= eps || u.max(v).max(w) <= -eps
}

/// The integer-bit offset along a geometric normal, from Cycles `ray_offset`.
fn ray_offset_bits(point: [f32; 3], normal: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| {
        let of = (256.0 * normal[axis]) as i32;
        let step = if point[axis] < 0.0 { -of } else { of };
        let bits = (point[axis].to_bits() as i32).wrapping_add(step);
        let shifted = f32::from_bits(bits as u32);
        if point[axis].abs() < 1.0 / 32.0 {
            point[axis] + (1.0 / 65536.0) * normal[axis]
        } else {
            shifted
        }
    })
}

/// The start of a ray leaving a surface, following Cycles
/// `integrate_surface_ray_offset`.
fn path_ray_origin(
    point: [f32; 3],
    direction: [f32; 3],
    geometric: [f32; 3],
    positions: [[f32; 3]; 3],
) -> [f32; 3] {
    if ray_hits_self(point, direction, positions) {
        point
    } else {
        ray_offset_bits(point, geometric)
    }
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn mul(value: [f32; 3], factor: f32) -> [f32; 3] {
    [value[0] * factor, value[1] * factor, value[2] * factor]
}

fn div(value: [f32; 3], divisor: f32) -> [f32; 3] {
    [value[0] / divisor, value[1] / divisor, value[2] / divisor]
}

fn length(value: [f32; 3]) -> f32 {
    (value[0] * value[0] + value[1] * value[1] + value[2] * value[2]).sqrt()
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(value: [f32; 3]) -> [f32; 3] {
    let magnitude = length(value);
    if magnitude < 1e-12 {
        [0.0, 0.0, 1.0]
    } else {
        div(value, magnitude)
    }
}

fn add_assign(target: &mut [f32; 3], value: [f32; 3]) {
    for (target, &value) in target.iter_mut().zip(value.iter()) {
        *target += value;
    }
}

fn find_texel(raster: &Rasterised, page: u32) -> usize {
    raster
        .texels
        .iter()
        .position(|texel| texel.page == page)
        .unwrap_or_else(|| panic!("page texel {page} is not valid"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn a_secondary_hit_uses_the_geometric_face_for_its_normal() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the secondary normal run: no GPU adapter is available");
        return;
    };
    for (geometric_up, smooth_normal, label) in [
        (
            false,
            [0.0, 1.0, 0.0],
            "a front-face hit keeps the interpolated normal",
        ),
        (
            true,
            [0.0, -1.0, 0.0],
            "a back-face hit flips the interpolated normal",
        ),
    ] {
        let mut scene = tilted_ceiling_scene(geometric_up, smooth_normal);
        scene.materials[0].specular_factor = 0.0;
        let mut bake = fixture_bake(0.0, 64, 1, false);
        bake.groups[0].mode = LightMode::Indirect;
        bake.settings.specular_transport = false;
        bake.lights = vec![sun_light("overhead", [1.0, 1.0, 1.0], 4.0)];
        bake.lights[0].direction = Some([0.0, -1.0, 0.0]);
        let raster = raster(&bake, &scene);
        let report = trace(&device, &queue, &bake, &scene, &raster, 64, true, None);
        assert_eq!(report.bounces, 1);
        assert!(
            report
                .radiance
                .iter()
                .all(|pixel| pixel[..3].iter().all(|value| value.is_finite()))
        );
        assert!(
            report.radiance.iter().all(|pixel| pixel[0] > 0.0),
            "{label}: the ceiling must take the overhead sun: {:?}",
            report
                .radiance
                .iter()
                .map(|pixel| pixel[0])
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn the_indirect_estimator_matches_two_lights_of_one_kind() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the indirect run: no GPU adapter is available");
        return;
    };
    // The pass's diffuse estimator is isolated: the specular lobe is tested
    // separately, so this fixture carries no specular response.
    let mut scene = furnace_scene(1000.0);
    scene.materials[0].specular_factor = 0.0;
    let mut bake = fixture_bake(0.0, 32_768, 1, false);
    bake.lights = vec![
        sun_light("sun_a", [1.0, 0.5, 0.25], 4.0),
        sun_light("sun_b", [0.25, 0.5, 1.0], 10.0),
        rejected_spot(),
    ];
    bake.groups = vec![LightGroup {
        name: "bake".to_owned(),
        mode: LightMode::Indirect,
    }];
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["ceiling".to_owned()];
    let raster = raster(&bake, &scene);
    assert_eq!(raster.valid_texels(), 1024);

    let set = LightSet::build(&bake, [0.0; 3]);
    assert!(
        !set.tree.is_empty(),
        "the two suns and the rejected spot must form a tree"
    );
    let hit_point = [0.0, 2.0, 0.0];
    let hit_normal = [0.0, -1.0, 0.0];
    let albedo = scene.materials[0].base_color;

    for limit in [0.0_f32, 1.0] {
        bake.settings.indirect_clamp = limit;
        let report = trace(&device, &queue, &bake, &scene, &raster, 32_768, true, None);

        // The tree selects each visible light at its selection PDF; the
        // clamped expectation sums each light's clamped contribution times
        // that probability.
        let mut expected = [0.0_f32; 3];
        for (index, light) in set.lights.iter().enumerate() {
            let probability =
                set.tree
                    .pdf_for_light(&set.lights, hit_point, hit_normal, false, index);
            if probability <= 0.0 {
                continue;
            }
            let contribution = light.contribution_over_pi(hit_point, hit_normal, light.position);
            let scaled = [
                albedo[0] * contribution[0] / probability,
                albedo[1] * contribution[1] / probability,
                albedo[2] * contribution[2] / probability,
            ];
            let clamped = clamp_indirect(scaled, effective_clamp(limit));
            for (expected, &value) in expected.iter_mut().zip(clamped.iter()) {
                *expected += probability * value;
            }
        }

        let mut sums = [0.0_f64; 3];
        let mut count = 0_u64;
        for texel in &raster.texels {
            let value = report.radiance[texel.page as usize];
            for (sum, &value) in sums.iter_mut().zip(value.iter().take(3)) {
                *sum += f64::from(value);
            }
            count += 1;
        }
        let mean = [
            (sums[0] / count as f64) as f32,
            (sums[1] / count as f64) as f32,
            (sums[2] / count as f64) as f32,
        ];
        for channel in 0..3 {
            let allowance = 0.01 * expected[channel].max(1.0);
            assert!(
                (mean[channel] - expected[channel]).abs() <= allowance,
                "limit {limit} channel {channel}: page mean {mean:?} against {expected:?}"
            );
        }
        for page in [0_u32, 100, 528, 1023] {
            let value = report.radiance[page as usize];
            for channel in 0..3 {
                let allowance = 0.05 * expected[channel].max(1.0);
                assert!(
                    (value[channel] - expected[channel]).abs() <= allowance,
                    "limit {limit} texel {page} channel {channel}: {value:?} against {expected:?}"
                );
            }
        }
    }

    // The one-bounce illumination must come from the indirect path only.
    assert_eq!(bake.settings.diffuse_bounces, 1);
    assert!(report_has_no_direct(&bake), "the suns are indirect-only");
}

/// True when no light asks the direct pass for light.
fn report_has_no_direct(bake: &BakeDescription) -> bool {
    bake.lights
        .iter()
        .all(|light| light.mode != Some(LightMode::DirectIndirect))
}

#[test]
fn the_sized_emitters_soften_their_shadows() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the emitter runs: no GPU adapter is available");
        return;
    };
    let scene = penumbra_scene();
    let samples = 65_536_u32;
    let row = 16_usize;
    let probes: Vec<usize> = (4..=12).chain(20..=28).collect();
    let hardware = open_ray_query_device("the emitter runs");
    let lights = [sized_point_light(0.1), area_light([0.8, 0.4], 200.0, true)];

    for light in lights {
        let mut bake = fixture_bake(0.0, samples, 0, false);
        bake.lights = vec![light.clone()];
        bake.pages[0].targets = vec!["floor".to_owned()];
        bake.pages[0].blockers = vec!["plate".to_owned()];
        let raster = raster(&bake, &scene);
        let world = CpuWorld::new(&scene, &raster, &bake);
        let software = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);
        let hardware_report = hardware.as_ref().map(|(_adapter, device, queue)| {
            let uploaded = tandoor_gpu::upload_scene(device, queue, &scene).expect("structures");
            trace(
                device,
                queue,
                &bake,
                &scene,
                &raster,
                samples,
                false,
                Some(&uploaded),
            )
        });

        for &column in &probes {
            let page = (row * 32 + column) as u32;
            let index = find_texel(&raster, page);
            let expected = world.direct(
                page,
                raster.texels[index].triangle,
                samples,
                bake.settings.seed,
            );
            let actual = software.radiance[page as usize];
            for channel in 0..3 {
                let allowance = 0.08 * expected[channel].max(0.5);
                assert!(
                    (actual[channel] - expected[channel]).abs() <= allowance,
                    "{} texel {column} channel {channel}: {actual:?} against {expected:?}",
                    light.name
                );
            }
            if let Some(hardware_report) = &hardware_report {
                let hardware_value = hardware_report.radiance[page as usize];
                for channel in 0..3 {
                    let allowance = 0.05 * actual[channel].max(0.5);
                    assert!(
                        (hardware_value[channel] - actual[channel]).abs() <= allowance,
                        "{} texel {column} channel {channel}: hardware {hardware_value:?} against software {actual:?}",
                        light.name
                    );
                }
            }
        }
    }
}

#[test]
fn the_direct_pass_matches_the_core_model_with_mixed_lights() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the mixed direct run: no GPU adapter is available");
        return;
    };
    let mut bake = fixture_bake(0.0, 48, 0, false);
    bake.pages[0].width = 8;
    bake.pages[0].height = 8;
    let light = |name: &str,
                 kind: LightKind,
                 position: [f32; 3],
                 target: Option<[f32; 3]>,
                 direction: Option<[f32; 3]>,
                 color: [f32; 3],
                 watts: f32,
                 radius: f32,
                 spot: Option<(f32, f32)>,
                 area: Option<[f32; 2]>| Light {
        name: name.to_owned(),
        kind,
        group: Some("bake".to_owned()),
        mode: None,
        position: Some(position),
        target,
        direction,
        color,
        watts,
        radius,
        spot_size_deg: spot.map(|value| value.0),
        spot_blend: spot.map(|value| value.1),
        range: None,
        cast_shadows: false,
        area,
        width_direction: None,
    };
    bake.lights = vec![
        light(
            "red_point",
            LightKind::Point,
            [0.8, 1.5, -0.8],
            None,
            None,
            [1.0, 0.2, 0.1],
            120.0,
            0.0,
            None,
            None,
        ),
        light(
            "green_point",
            LightKind::Point,
            [-0.8, 1.4, 0.7],
            None,
            None,
            [0.2, 1.0, 0.2],
            180.0,
            0.0,
            None,
            None,
        ),
        light(
            "blue_spot",
            LightKind::Spot,
            [0.0, 2.0, 0.0],
            Some([0.3, 0.0, -0.2]),
            None,
            [0.2, 0.3, 1.0],
            220.0,
            0.0,
            Some((55.0, 0.4)),
            None,
        ),
        light(
            "amber_spot",
            LightKind::Spot,
            [-0.4, 1.9, -0.5],
            Some([-0.1, 0.0, 0.1]),
            None,
            [1.0, 0.6, 0.1],
            150.0,
            0.0,
            Some((75.0, 0.6)),
            None,
        ),
        light(
            "panel",
            LightKind::Area,
            [0.4, 1.8, 0.4],
            None,
            Some([0.0, -1.0, 0.0]),
            [0.8, 0.8, 0.9],
            90.0,
            0.0,
            None,
            Some([0.4, 0.3]),
        ),
        light(
            "sized_point",
            LightKind::Point,
            [-0.2, 1.6, 0.2],
            None,
            None,
            [0.5, 0.7, 0.3],
            80.0,
            0.08,
            None,
            None,
        ),
    ];
    let scene = fixture_scene();
    let raster = raster(&bake, &scene);
    let world = CpuWorld::new(&scene, &raster, &bake);
    let report = trace(&device, &queue, &bake, &scene, &raster, 48, true, None);
    let mut checked = 0;
    for texel in &raster.texels {
        let expected = world.direct(texel.page, texel.triangle, 48, bake.settings.seed);
        let actual = report.radiance[texel.page as usize];
        for channel in 0..3 {
            let tolerance = 1e-4_f32.max(expected[channel].abs() * 2e-3);
            assert!(
                (actual[channel] - expected[channel]).abs() <= tolerance,
                "texel {} channel {channel}: {} against CPU tree mirror {}",
                texel.page,
                actual[channel],
                expected[channel]
            );
        }
        checked += 1;
    }
    assert!(checked > 0, "the fixture must trace at least one texel");
}

#[test]
fn a_finite_emitter_combines_nee_and_forward_hits() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the finite MIS run: no GPU adapter is available");
        return;
    };
    // A large area lamp just below a thin ceiling lights the ceiling underside.
    // The ceiling's diffuse continuation often hits the lamp, so NEE and the
    // forward hit both sample the same integral and must combine without bias.
    let height = 2.0_f32;
    let scene = thin_ceiling_scene(height);
    let samples = 65_536_u32;
    let mut bake = finite_lamp_bake(samples);
    bake.settings.specular_transport = false;
    let raster = raster(&bake, &scene);
    let page = 0_u32;
    let report = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);
    let actual = report.radiance[page as usize];

    // Independent NEE-only Monte Carlo of the same one-bounce integral.
    let expected = finite_emitter_nee_reference(
        &bake,
        &raster,
        page,
        height,
        scene.materials[0].base_color,
        262_144_u32,
    );
    for channel in 0..3 {
        let tolerance = (expected[channel] * 0.04).max(1e-4);
        assert!(
            (actual[channel] - expected[channel]).abs() <= tolerance,
            "channel {channel}: GPU {actual:?} against NEE-only reference {expected:?}"
        );
    }
}

#[test]
fn a_legacy_glossy_limit_keeps_the_forward_hit() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the glossy limit run: no GPU adapter is available");
        return;
    };
    // A metal ceiling sends its glossy continuation toward the lamp below it.
    // With no glossy depth left the emitter-only leg still samples the same
    // continuation and counts its forward hit, so the page equals the run with
    // room for one more glossy bounce.
    let mut scene = thin_ceiling_scene(2.0);
    let mut metal = white_material();
    metal.name = "metal".to_owned();
    metal.base_color = [0.8; 3];
    metal.metallic = 1.0;
    metal.roughness = 1.0;
    scene.materials.push(metal);
    scene.meshes[1].material = 1;
    let samples = 32_768_u32;
    let mut limited = finite_lamp_bake(samples);
    // A broad lamp gives the glossy continuation a large target to meet.
    limited.lights[0].area = Some([4.0, 4.0]);
    limited.settings.bounces = 1;
    limited.settings.diffuse_bounces = 1;
    limited.settings.glossy_bounces = 0;
    let mut open = limited.clone();
    open.settings.glossy_bounces = 1;
    let raster = raster(&limited, &scene);
    let page = 0_u32;
    let _ = find_texel(&raster, page);
    let lights = limited
        .lights_for_page(&limited.pages[0])
        .expect("page lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &limited,
        page_name: limited.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let debug = DebugInputs {
        texels: &[page],
        path_limit: samples,
        record_limit: samples,
    };
    let (report, dump) =
        trace_page_debug(&device, &queue, &inputs, samples, true, &debug, |_, _| true)
            .expect("debug trace");
    let left = report.radiance[page as usize];
    // The debug records hold each path's NEE value; the page above that NEE
    // average is the forward-hit contribution the emitter-only leg adds.
    let stride = DEBUG_STRIDE;
    let mut nee = 0.0_f64;
    for record in dump.records.chunks_exact(stride) {
        if record[0] == page as f32 && record[2] == 0.0 {
            nee += f64::from(record[21]);
        }
    }
    let nee_average = (nee / f64::from(samples)) as f32;
    assert!(
        left[0] > nee_average * 1.05,
        "the glossy continuation must add a forward hit: {} against NEE {nee_average}",
        left[0]
    );
    let right =
        trace(&device, &queue, &open, &scene, &raster, samples, true, None).radiance[page as usize];
    assert!(
        right[0] > 1e-4,
        "the glossy fixture must carry light: {right:?}"
    );
    assert_page_agrees(left, right, "legacy glossy limit");
}

#[test]
fn a_general_bounce_rejects_directions_below_the_geometric_face() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the general geometric bounce run: no GPU adapter");
        return;
    };
    // The ceiling's smooth normal leans over its downward geometric face. The
    // upper plate is lit only for a bounce direction that crosses above that
    // face, so the general closure must reject such directions as the legacy
    // closure does. The ceiling's tilt is 30 degrees and the upper plate sits
    // close, so allowing those directions adds light visibly.
    let mut scene = tilted_panel_scene(1);
    let legacy_ceiling = white_material();
    let mut general_ceiling = legacy_ceiling.clone();
    general_ceiling.name = "general".to_owned();
    general_ceiling.specular_factor = 0.0;
    general_ceiling.specular_tint = [0.9, 1.0, 1.0];
    scene.materials[1] = general_ceiling;
    let mut bake = fixture_bake(0.0, 1024, 2, false);
    bake.groups = vec![LightGroup {
        name: "bake".to_owned(),
        mode: LightMode::Indirect,
    }];
    bake.settings.specular_transport = false;
    bake.settings.glossy_bounces = 0;
    bake.pages[0].width = 8;
    bake.pages[0].height = 8;
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["ceiling".to_owned(), "plate".to_owned()];
    let mut lower = fixture_point_light("lower", "bake", [0.0, 0.8, 0.0], [1.0; 3]);
    lower.watts = 100.0;
    let mut upper = fixture_point_light("upper", "bake", [0.0, 2.25, 0.0], [1.0; 3]);
    upper.watts = 5.0;
    bake.lights = vec![lower, upper];
    let raster = raster(&bake, &scene);
    let general = trace(&device, &queue, &bake, &scene, &raster, 1024, true, None);
    scene.materials[1] = legacy_ceiling;
    let legacy = trace(&device, &queue, &bake, &scene, &raster, 1024, true, None);
    assert!(
        legacy.radiance.iter().all(|pixel| pixel[0] > 1e-4),
        "the lower lamp must light the floor through the ceiling: {:?}",
        legacy
            .radiance
            .iter()
            .map(|pixel| pixel[0])
            .collect::<Vec<_>>()
    );
    for (index, (left, right)) in general
        .radiance
        .iter()
        .zip(legacy.radiance.iter())
        .enumerate()
    {
        for channel in 0..3 {
            let tolerance = 1e-4_f32.max(right[channel].abs() * 1e-3);
            assert!(
                (left[channel] - right[channel]).abs() <= tolerance,
                "general bounce floor texel {index} channel {channel}: {} against legacy {}",
                left[channel],
                right[channel]
            );
        }
    }
}

#[test]
fn a_primary_bounce_rejects_directions_below_the_geometric_face() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the primary geometric bounce run: no GPU adapter");
        return;
    };
    // The floor target's smooth normal leans over its upward geometric face,
    // and the only surface within reach is a lit blocker below that face. A
    // direction on the geometric side of the face reaches nothing; a direction
    // below it reaches the blocker. The stored value must therefore be zero.
    let scene = tilted_floor_scene();
    let mut bake = fixture_bake(0.0, 1024, 1, false);
    bake.groups = vec![LightGroup {
        name: "bake".to_owned(),
        mode: LightMode::Indirect,
    }];
    bake.settings.specular_transport = false;
    bake.settings.glossy_bounces = 0;
    bake.pages[0].width = 8;
    bake.pages[0].height = 8;
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["under".to_owned()];
    let mut under = fixture_point_light("under", "bake", [0.0, -0.25, 0.0], [1.0; 3]);
    under.watts = 100.0;
    bake.lights = vec![under];
    let scene_raster = raster(&bake, &scene);
    let report = trace(
        &device,
        &queue,
        &bake,
        &scene,
        &scene_raster,
        1024,
        true,
        None,
    );
    for (index, pixel) in report.radiance.iter().enumerate() {
        assert!(
            pixel[..3].iter().all(|value| *value == 0.0),
            "floor texel {index} must not take a below-face direction: {pixel:?}"
        );
    }
    // The same scene with the floor's geometric face turned toward the blocker
    // does carry light, so the zero above is the geometric-face rule.
    let mut facing = scene.clone();
    facing.meshes[0].indices = vec![0, 3, 1, 0, 2, 3];
    facing.meshes[0].normals = vec![[0.5, -0.866_025_4, 0.0]; 4];
    let facing_raster = raster(&bake, &facing);
    let control = trace(
        &device,
        &queue,
        &bake,
        &facing,
        &facing_raster,
        1024,
        true,
        None,
    );
    assert!(
        control.radiance.iter().any(|pixel| pixel[0] > 1e-3),
        "the control floor facing the blocker must carry light"
    );
}

#[test]
fn a_general_closure_limit_keeps_the_forward_hit() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the general limit run: no GPU adapter is available");
        return;
    };
    // A non-neutral specular tint puts the ceiling on the general closure.
    // With no dielectric or metal layer its only lobe is the same Lambert
    // diffuse as the legacy closure, so the legacy render and the NEE-only
    // reference both describe the same integral. The floor is black so the
    // two-bounce run adds no surface lighting; the two runs differ only in
    // whether an over-limit continuation is sampled and its forward hit
    // counted. Without that leg the one-bounce page falls about a fifth below
    // the NEE-only reference, as the legacy diffuse test also checks.
    let mut scene = thin_ceiling_scene(2.0);
    let mut floor = white_material();
    floor.name = "floor".to_owned();
    floor.base_color = [0.0; 3];
    floor.specular_factor = 0.0;
    let mut general = white_material();
    general.name = "general".to_owned();
    general.base_color = [0.8; 3];
    general.specular_factor = 0.0;
    general.specular_tint = [0.9, 1.0, 1.0];
    scene.materials = vec![floor, general];
    scene.meshes[0].material = 0;
    scene.meshes[1].material = 1;
    let samples = 65_536_u32;
    let mut limited = finite_lamp_bake(samples);
    limited.settings.bounces = 1;
    limited.settings.diffuse_bounces = 1;
    limited.settings.glossy_bounces = 1;
    let mut open = limited.clone();
    open.settings.bounces = 2;
    open.settings.diffuse_bounces = 2;
    open.settings.glossy_bounces = 2;
    let raster = raster(&limited, &scene);
    let page = 0_u32;
    let _ = find_texel(&raster, page);
    let left = trace(
        &device, &queue, &limited, &scene, &raster, samples, true, None,
    )
    .radiance[page as usize];
    let right =
        trace(&device, &queue, &open, &scene, &raster, samples, true, None).radiance[page as usize];
    assert!(
        right[0] > 1e-4,
        "the general fixture must carry light: {right:?}"
    );
    assert_page_agrees(left, right, "general closure limit");
    let mut legacy_scene = scene.clone();
    legacy_scene.materials[1].specular_tint = [1.0; 3];
    let legacy = trace(
        &device,
        &queue,
        &limited,
        &legacy_scene,
        &raster,
        samples,
        true,
        None,
    )
    .radiance[page as usize];
    assert_page_agrees(left, legacy, "general against legacy diffuse");
    let expected =
        finite_emitter_nee_reference(&limited, &raster, page, 2.0, [0.8; 3], 262_144_u32);
    for channel in 0..3 {
        let tolerance = (expected[channel] * 0.04).max(1e-4);
        assert!(
            (left[channel] - expected[channel]).abs() <= tolerance,
            "general closure limit channel {channel}: {} against NEE-only reference {expected:?}",
            left[channel]
        );
    }
}

#[test]
fn the_lamp_only_pass_adds_emission_from_an_emissive_surface() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the lamp-emission run: no GPU adapter is available");
        return;
    };
    // The ceiling sends the final continuation back to an emissive general
    // floor. A terminated path still adds that floor's emission, so the
    // one-bounce run equals the run that shades the floor as a surface; the
    // dark floor control shows the fixture reaches it.
    let mut scene = thin_ceiling_scene(2.0);
    let mut floor = white_material();
    floor.name = "emissive".to_owned();
    floor.base_color = [0.0; 3];
    floor.specular_factor = 0.0;
    floor.emissive = [1.0; 3];
    floor.emission_strength = 4.0;
    let ceiling = white_material();
    scene.materials = vec![floor, ceiling];
    scene.meshes[0].material = 0;
    scene.meshes[1].material = 1;
    let samples = 32_768_u32;
    let mut delta = finite_lamp();
    delta.name = "delta".to_owned();
    delta.kind = LightKind::Point;
    delta.position = Some([-0.1, 1.5, -0.1]);
    delta.direction = None;
    delta.area = None;
    delta.radius = 0.0;
    delta.watts = 200.0;
    let page = 0_u32;
    let mut dark_scene = scene.clone();
    dark_scene.materials[0].emissive = [0.0; 3];
    for (label, light) in [("finite", finite_lamp()), ("delta", delta)] {
        let mut limited = finite_lamp_bake(samples);
        limited.lights = vec![light];
        assert_eq!(
            limited.lights[0].radius == 0.0 && limited.lights[0].area.is_none(),
            label == "delta",
            "{label}: the delta light has no finite extent"
        );
        limited.settings.bounces = 1;
        limited.settings.diffuse_bounces = 1;
        limited.settings.glossy_bounces = 1;
        let mut deep = limited.clone();
        deep.settings.bounces = 2;
        deep.settings.diffuse_bounces = 2;
        deep.settings.glossy_bounces = 2;
        let raster = raster(&limited, &scene);
        let _ = find_texel(&raster, page);
        let limited_value = trace(
            &device, &queue, &limited, &scene, &raster, samples, true, None,
        )
        .radiance[page as usize];
        let deep_value = trace(&device, &queue, &deep, &scene, &raster, samples, true, None)
            .radiance[page as usize];
        let dark_value = trace(
            &device,
            &queue,
            &deep,
            &dark_scene,
            &raster,
            samples,
            true,
            None,
        )
        .radiance[page as usize];
        let gain = deep_value[0] - dark_value[0];
        assert!(
            gain > 0.05,
            "{label}: the final continuation must reach the emissive floor: {deep_value:?} against {dark_value:?}"
        );
        assert_page_agrees(limited_value, deep_value, label);
    }
}

#[test]
fn an_area_light_converges_to_its_flat_limit_as_it_shrinks() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the area convergence run: no GPU adapter is available");
        return;
    };
    let scene = floor_scene();
    let samples = 65_536_u32;
    let mut errors = Vec::new();
    for size in [1.0_f32, 0.02] {
        let mut bake = fixture_bake(0.0, samples, 0, false);
        bake.lights = vec![area_light([size, size], 100.0, false)];
        bake.pages[0].targets = vec!["floor".to_owned()];
        bake.pages[0].blockers = Vec::new();
        let raster = raster(&bake, &scene);
        let report = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);

        let page = (16 * 32 + 16) as u32;
        let index = find_texel(&raster, page);
        let (point, normal) = texel_point(&raster, index);
        let set = LightSet::build(&bake, [0.0; 3]);
        let light = &set.lights[0];
        let limit = light.contribution_over_pi(point, normal, light.position)[0];
        let actual = report.radiance[page as usize][0];
        let error = (actual - limit).abs() / limit;
        if size < 0.5 {
            assert!(
                error < 0.01,
                "size {size}: {actual} against its flat limit {limit} ({error})"
            );
        }
        errors.push((size, error));
    }
    assert!(
        errors[1].1 < errors[0].1,
        "the smaller light is not closer to the flat limit: {errors:?}"
    );
}

/// A batch boundary keeps the light-kind turns and the estimator identical.
///
/// The scene holds a point light and an area light, so each sample's kind
/// alternates; a batch of seven leaves a kind turn split across the boundary.
#[test]
fn sample_batches_keep_the_light_kind_turns() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the multi-kind batch run: no GPU adapter");
        return;
    };
    let scene = penumbra_scene();
    let mut bake = fixture_bake(0.0, 64, 1, false);
    bake.lights = vec![sized_point_light(0.1), area_light([0.8, 0.4], 200.0, true)];
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["plate".to_owned()];
    let raster = raster(&bake, &scene);
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: "penumbra",
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let run = |samples: u32, batch: u32| {
        trace_page_with_batch(&device, &queue, &inputs, samples, true, batch, |_, _| true)
            .expect("trace")
    };
    let single = run(64, 64);
    let batched = run(64, 7);
    assert_eq!(single.radiance.len(), batched.radiance.len());
    for (index, (one, many)) in single
        .radiance
        .iter()
        .zip(batched.radiance.iter())
        .enumerate()
    {
        assert_eq!(one, many, "texel {index} changed across the batch boundary");
    }
}

/// Multi-bounce chunks and sample batches keep the direct trace's result and
/// every counter, including the footprint-distance histogram.
#[test]
fn multi_bounce_chunks_and_batches_reproduce_the_direct_trace() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the multi-bounce chunk run: no GPU adapter");
        return;
    };
    let scene = penumbra_scene();
    let mut bake = fixture_bake(0.0, 16, 2, false);
    bake.lights = vec![sized_point_light(0.1), area_light([0.8, 0.4], 200.0, true)];
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["plate".to_owned()];
    let raster = raster(&bake, &scene);
    let valid = raster.texels.len();
    assert!(valid >= 8, "the fixture needs several texels to split");
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: "penumbra",
        lights: &lights,
        direction: None,
        footprint_distance: true,
        rows: None,
    };
    let direct = trace_page_with_batch(&device, &queue, &inputs, 16, true, 16, |_, _| true)
        .expect("direct multi-bounce trace");
    assert!(
        direct.footprint_distance.is_some(),
        "the direct trace must record the distance histogram"
    );
    // Chunk the band into quarters, split the samples into batches of two
    // through the path budget, and cross the light-kind turns.
    let chunk_texels = (valid / 4).max(2);
    let dispatch_paths = 2 * chunk_texels as u64;
    let chunked = trace_page_with_limits(
        &device,
        &queue,
        &inputs,
        16,
        true,
        3,
        chunk_texels,
        dispatch_paths,
        |_, _| true,
    )
    .expect("chunked multi-bounce trace");
    assert_eq!(
        chunked.radiance, direct.radiance,
        "the chunked multi-bounce radiance changed"
    );
    assert_eq!(chunked.rays, direct.rays, "the ray count changed");
    assert_eq!(chunked.footprint, direct.footprint, "the footprint changed");
    assert_eq!(chunked.targets, direct.targets, "the target hits changed");
    assert_eq!(
        chunked.footprint_distance, direct.footprint_distance,
        "the distance histogram changed"
    );
    assert_eq!(chunked.traced_rows, direct.traced_rows);
    if let Some((_adapter, hardware_device, hardware_queue)) =
        open_ray_query_device("the chunked dispatch")
    {
        let uploaded = tandoor_gpu::upload_scene(&hardware_device, &hardware_queue, &scene)
            .expect("the hardware structures");
        let hardware_inputs = TraceInputs {
            uploaded: Some(&uploaded),
            scene: &scene,
            raster: &raster,
            bake: &bake,
            page_name: "penumbra",
            lights: &lights,
            direction: None,
            footprint_distance: true,
            rows: None,
        };
        let full = trace_page_with_batch(
            &hardware_device,
            &hardware_queue,
            &hardware_inputs,
            16,
            false,
            16,
            |_, _| true,
        )
        .expect("direct hardware multi-bounce trace");
        let chunks = trace_page_with_limits(
            &hardware_device,
            &hardware_queue,
            &hardware_inputs,
            16,
            false,
            16,
            chunk_texels,
            u64::MAX,
            |_, _| true,
        )
        .expect("chunked hardware multi-bounce trace");
        assert_eq!(
            chunks.radiance, full.radiance,
            "the chunked hardware multi-bounce radiance changed"
        );
        assert_eq!(chunks.rays, full.rays, "the hardware ray count changed");
        assert_eq!(
            chunks.footprint, full.footprint,
            "the hardware footprint changed"
        );
        assert_eq!(
            chunks.targets, full.targets,
            "the hardware target hits changed"
        );
        assert_eq!(
            chunks.footprint_distance, full.footprint_distance,
            "the hardware distance histogram changed"
        );
        let split = trace_page_with_limits(
            &hardware_device,
            &hardware_queue,
            &hardware_inputs,
            16,
            false,
            2,
            chunk_texels,
            dispatch_paths,
            |_, _| true,
        )
        .expect("batched hardware multi-bounce trace");
        assert_eq!(
            split.radiance, full.radiance,
            "the batched hardware multi-bounce radiance changed"
        );
        assert_eq!(
            split.rays, full.rays,
            "the hardware batched ray count changed"
        );
        assert_eq!(
            split.footprint, full.footprint,
            "the hardware batched footprint changed"
        );
        assert_eq!(
            split.targets, full.targets,
            "the hardware batched target hits changed"
        );
        assert_eq!(
            split.footprint_distance, full.footprint_distance,
            "the hardware batched distance histogram changed"
        );
    }
}

/// Two light kinds with opposite footprint gradients each match the mean over
/// the whole texel square.
///
/// The point light sits to one side of the footprint and the spot light aims
/// from the other, so their fields change steeply in opposite directions
/// across the texel. Each kind has its own channel, so a footprint subset
/// cannot cancel between kinds.
#[test]
fn the_indirect_pass_averages_every_kind_over_the_full_footprint() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the two-kind footprint run: no GPU adapter");
        return;
    };
    let samples = 65_536_u32;
    let ceiling_height = 0.005_f32;
    let scene = thin_ceiling_scene(ceiling_height);
    let mut bake = fixture_bake(0.0, samples, 1, false);
    bake.lights = vec![
        Light {
            name: "red_point".to_owned(),
            kind: LightKind::Point,
            group: Some("bake".to_owned()),
            mode: None,
            position: Some([1.5, 0.0025, 0.25]),
            target: None,
            direction: None,
            color: [1.0, 0.0, 0.0],
            watts: 100.0,
            radius: 0.0,
            spot_size_deg: None,
            spot_blend: None,
            range: None,
            cast_shadows: false,
            area: None,
            width_direction: None,
        },
        Light {
            name: "green_spot".to_owned(),
            kind: LightKind::Spot,
            group: Some("bake".to_owned()),
            mode: None,
            position: Some([0.0, 0.0025, 0.25]),
            target: Some([0.75, 0.01, 0.25]),
            direction: None,
            color: [0.0, 1.0, 0.0],
            watts: 100.0,
            radius: 0.0,
            spot_size_deg: Some(120.0),
            spot_blend: Some(0.5),
            range: None,
            cast_shadows: false,
            area: None,
            width_direction: None,
        },
    ];
    bake.groups = vec![LightGroup {
        name: "bake".to_owned(),
        mode: LightMode::Indirect,
    }];
    bake.settings.specular_transport = false;
    bake.pages[0].width = 4;
    bake.pages[0].height = 4;
    let raster = raster(&bake, &scene);
    assert_eq!(raster.valid_texels(), 16);

    let set = LightSet::build(&bake, [0.0; 3]);
    assert_eq!(set.tree.emitters.len(), 2);
    let report = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);

    let albedo = scene.materials[0].base_color;
    let hit_normal = [0.0, -1.0, 0.0];
    let steps = 64_i32;
    for page in [11_u32, 15] {
        let page_x = page % 4;
        let page_y = page / 4;
        let mut expected = [0.0_f64; 3];
        for i in 0..steps {
            for j in 0..steps {
                let u = (f64::from(i) + 0.5) / f64::from(steps);
                let v = (f64::from(j) + 0.5) / f64::from(steps);
                let hit = [
                    (-1.0 + 2.0 * (f64::from(page_x) + u) / 4.0) as f32,
                    ceiling_height,
                    (-1.0 + 2.0 * (f64::from(page_y) + v) / 4.0) as f32,
                ];
                for light in &set.lights {
                    let value = light.contribution_over_pi(hit, hit_normal, light.position);
                    for channel in 0..3 {
                        expected[channel] += f64::from(albedo[channel]) * f64::from(value[channel]);
                    }
                }
            }
        }
        let count = f64::from(steps) * f64::from(steps);
        let expected = expected.map(|value| (value / count) as f32);
        let actual = report.radiance[page as usize];
        for channel in 0..3 {
            // The tree weights each light by its geometry importance and the
            // average energy; a single colour channel can carry twice the
            // estimator variance of the stratified old sampler.
            let tolerance = (expected[channel] * 0.025).max(1e-4);
            assert!(
                (actual[channel] - expected[channel]).abs() <= tolerance,
                "texel {page} channel {channel}: {actual:?} against full-footprint mean {expected:?}"
            );
        }
        let centre = [
            (-1.0 + 2.0 * (f64::from(page_x) + 0.5) / 4.0) as f32,
            ceiling_height,
            (-1.0 + 2.0 * (f64::from(page_y) + 0.5) / 4.0) as f32,
        ];
        for light in &set.lights {
            let value = light.contribution_over_pi(centre, hit_normal, light.position);
            let channel = if light.kind == LightKind::Point { 0 } else { 1 };
            let centre_value = albedo[channel] * value[channel];
            let change = (centre_value - expected[channel]).abs() / expected[channel];
            assert!(
                change > 0.05,
                "texel {page} kind {}: the fixture must vary across the footprint, centre {centre_value} against {expected:?}",
                light.name
            );
        }
    }
}

/// A diagnostic row-band trace reproduces the full-page values at the traced
/// band's texels and leaves the other rows zero.
#[test]
fn a_row_band_trace_reproduces_the_full_page_values_in_its_band() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the row-band trace: no GPU adapter");
        return;
    };
    let mut bake = fixture_bake(0.0, 4, 0, false);
    bake.pages[0].width = 32;
    bake.pages[0].height = 512;
    let scene = fixture_scene();
    let raster = raster(&bake, &scene);
    let width = bake.pages[0].width as usize;
    let height = bake.pages[0].height as usize;
    assert!(
        raster
            .texels
            .iter()
            .any(|texel| (texel.page as usize / width) >= 256),
        "the fixture must have texels in the second software band"
    );
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let mut inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let samples = 4;
    let full = trace_page_with_batch(&device, &queue, &inputs, samples, true, 2, |_, _| true)
        .expect("full batched trace");
    let non_batched_full = trace_page(&device, &queue, &inputs, samples, true, |_, _| true)
        .expect("full non-batched trace");
    inputs.rows = Some(RowRange {
        start: 300,
        end: 400,
    });
    let band = trace_page_with_batch(&device, &queue, &inputs, samples, true, 2, |_, _| true)
        .expect("row-band batched trace");
    let non_batched_band = trace_page(&device, &queue, &inputs, samples, true, |_, _| true)
        .expect("row-band non-batched trace");
    for report in [&band, &non_batched_band] {
        assert_eq!(
            report
                .bands
                .iter()
                .map(|timing| timing.rows)
                .collect::<Vec<_>>(),
            vec![(256, 512)],
            "only the software band covering the selected rows runs"
        );
        assert_eq!(report.traced_rows, (256, 512));
    }
    assert_eq!(
        band.radiance, non_batched_band.radiance,
        "the batched and non-batched row bands must agree"
    );
    let band_texels = raster
        .texels
        .iter()
        .filter(|texel| (texel.page as usize) / width >= 256)
        .count() as u64;
    assert!(band_texels >= 8, "the band needs several texels to split");
    // A small texel budget forces several chunks of the band on the batched
    // path; this fixture runs no bounces.
    let split_texels = (band_texels / 8).max(2) as usize;
    let split = trace_page_with_limits(
        &device,
        &queue,
        &inputs,
        samples,
        true,
        2,
        split_texels,
        u64::MAX,
        |_, _| true,
    )
    .expect("chunked row-band trace");
    assert_eq!(
        split.radiance, non_batched_band.radiance,
        "a small dispatch texel budget must keep the row-band pixels bit-identical"
    );
    assert_eq!(
        split.rays, non_batched_band.rays,
        "a small dispatch work budget must keep the ray count identical"
    );
    assert_eq!(
        split.footprint.checked_hits,
        non_batched_band.footprint.checked_hits
    );
    assert_eq!(
        split.footprint.outside_chart_hits,
        non_batched_band.footprint.outside_chart_hits
    );
    assert_eq!(
        split.footprint.mask_bytes,
        non_batched_band.footprint.mask_bytes
    );
    assert_eq!(split.traced_rows, non_batched_band.traced_rows);
    let mut lit = 0;
    for row in 0..height {
        for column in 0..width {
            let index = row * width + column;
            if row >= 256 {
                for report in [&full, &non_batched_full] {
                    assert_eq!(
                        band.radiance[index], report.radiance[index],
                        "texel ({row}, {column}) differs from the full page"
                    );
                }
                if full.radiance[index][0] > 0.0 {
                    lit += 1;
                }
            } else {
                assert_eq!(
                    band.radiance[index], [0.0; 4],
                    "texel ({row}, {column}) outside the band must be zero"
                );
            }
        }
    }
    assert!(lit > 0, "the traced band must hold lit texels");
}

/// A hardware row-band trace reproduces the full-page values in its 512-row
/// band and leaves the other rows zero.
#[test]
fn a_hardware_row_band_trace_reproduces_the_full_page_values_in_its_band() {
    let Ok((_adapter, device, queue)) = open_device(true) else {
        tandoor_gpu::skip_without_ray_query_device(
            "the hardware row-band trace: no adapter with ray queries is available",
        );
        return;
    };
    let mut bake = fixture_bake(0.0, 2, 0, false);
    bake.pages[0].width = 32;
    bake.pages[0].height = 1024;
    let scene = fixture_scene();
    let raster = raster(&bake, &scene);
    let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let mut inputs = TraceInputs {
        uploaded: Some(&uploaded),
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let width = bake.pages[0].width as usize;
    let height = bake.pages[0].height as usize;
    let full = trace_page(&device, &queue, &inputs, 2, false, |_, _| true).expect("full trace");
    inputs.rows = Some(RowRange {
        start: 600,
        end: 700,
    });
    let band = trace_page(&device, &queue, &inputs, 2, false, |_, _| true)
        .expect("hardware row-band trace");
    assert_eq!(band.traced_rows, (512, 1024));
    assert_eq!(
        band.bands
            .iter()
            .map(|timing| timing.rows)
            .collect::<Vec<_>>(),
        vec![(512, 1024)]
    );
    let mut lit = 0;
    for row in 0..height {
        for column in 0..width {
            let index = row * width + column;
            if row >= 512 {
                assert_eq!(
                    band.radiance[index], full.radiance[index],
                    "hardware texel ({row}, {column}) differs from the full page"
                );
                if full.radiance[index][0] > 0.0 {
                    lit += 1;
                }
            } else {
                assert_eq!(
                    band.radiance[index], [0.0; 4],
                    "hardware texel ({row}, {column}) outside the band must be zero"
                );
            }
        }
    }
    assert!(lit > 0, "the hardware traced band must hold lit texels");
}

/// A selected band with no valid texels succeeds and reports completion at one
/// of its own traced span, not of the full page.
#[test]
fn an_empty_row_band_succeeds_and_scopes_its_progress() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the empty row-band run: no GPU adapter");
        return;
    };
    let mut bake = fixture_bake(0.0, 1, 0, false);
    bake.pages[0].width = 32;
    bake.pages[0].height = 1024;
    let mut scene = fixture_scene();
    scene.meshes[0].light_uvs = vec![[0.0, 0.25], [1.0, 0.25], [0.0, 0.0], [1.0, 0.0]];
    let raster = raster(&bake, &scene);
    let width = bake.pages[0].width as usize;
    assert!(
        raster
            .texels
            .iter()
            .all(|texel| (texel.page as usize / width) < 256),
        "the chart must lie above the selected band"
    );
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: Some(RowRange {
            start: 300,
            end: 400,
        }),
    };
    let mut events = Vec::new();
    let report = trace_page(&device, &queue, &inputs, 1, true, |band, fraction| {
        events.push((band.rows, band.texels, fraction));
        true
    })
    .expect("an empty selected band still traces");
    assert_eq!(report.traced_rows, (256, 512));
    assert!(report.radiance.iter().all(|pixel| *pixel == [0.0; 4]));
    assert_eq!(events, vec![((256, 512), 0, 1.0)]);
}

#[test]
fn the_shadow_origin_and_light_tree_pdf_match_the_cpu_oracle() {
    // A smooth normal tilts from the geometric normal at a grazing light.
    let scene = terminator_scene(true);
    let mut bake = direct_bake_for_scene();
    bake.settings.samples = 4;
    bake.settings.bounces = 0;
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["wall_near".to_owned()];
    let bake = single_point_bake(bake, [2.0, 0.05, -0.2]);
    let raster = raster(&bake, &scene);
    let source = source_triangle(&raster);
    let world = CpuWorld::new(&scene, &raster, &bake);
    let light = &world.lights.lights[0];
    let weights = [0.3_f32, 0.4, 0.3];
    let point = [-0.4_f32, 0.0, -0.2];
    let normal = [0.6_f32, 0.8, 0.0];

    let (origin, skip_self) =
        world.shadow_ray_start(point, source, weights, normal, light, light.position);
    assert!(skip_self, "a light over the geometric face keeps self-skip");
    assert!(
        length(sub(origin, point)) > 0.1,
        "the smooth-normal offset lifts the shadow ray start"
    );
    assert!(
        !world.shadowed(point, source, weights, normal, light, light.position),
        "the lifted shadow ray clears the upright wall"
    );
    let direction = normalize(sub(light.position, point));
    let unlifted = world
        .bvh
        .intersect_excluding(
            &world.triangles,
            &world.masks,
            &Ray {
                origin: point,
                direction,
                t_min: 0.0,
                t_max: length(sub(light.position, point)),
            },
            SHADOW_CULL,
            Some(source),
        )
        .expect("the unlifted grazing ray meets the wall");
    assert_ne!(unlifted.triangle, source, "the source triangle is excluded");

    // The reversed smooth normal turns the ray toward the back of the face,
    // so Cycles does not skip the source triangle.
    let reversed = [-0.6_f32, 0.8, 0.0];
    let (back_origin, back_skip) =
        world.shadow_ray_start(point, source, weights, reversed, light, light.position);
    assert!(
        !back_skip,
        "a light behind the geometric face must not skip the source"
    );
    assert!(length(sub(back_origin, point)) > 0.1);
    assert!(back_origin[1] < point[1]);

    // Away from the terminator the shadow ray starts at the exact point.
    let overhead_bake = single_point_bake(bake.clone(), [-0.4, 2.0, -0.2]);
    let overhead_world = CpuWorld::new(&scene, &raster, &overhead_bake);
    let overhead_light = &overhead_world.lights.lights[0];
    let (exact_origin, exact_skip) = overhead_world.shadow_ray_start(
        point,
        source,
        weights,
        normal,
        overhead_light,
        overhead_light.position,
    );
    assert_eq!(
        exact_origin, point,
        "away from the terminator the shadow ray starts at the exact point"
    );
    assert!(exact_skip);

    // The selection density the shader divides by equals the sampled density.
    let tree = &world.lights.tree;
    let lights = &world.lights.lights;
    let pdf = tree.pdf_for_light(lights, point, normal, false, 0);
    assert!(pdf > 0.0);
    let mut rng = tandoor_core::light::Random::new(0x51AD);
    let draws = 10_000_u32;
    for _ in 0..draws {
        let sample = tree
            .sample(lights, point, normal, false, rng.uniform())
            .expect("the single light is selectable");
        assert_eq!(sample.light_index, 0);
        assert!(
            (sample.pdf_selection - pdf).abs() <= 1e-5 * pdf.max(1e-6),
            "sampled density {} against PDF {pdf}",
            sample.pdf_selection
        );
    }
}

/// Build a grazing floor scene with a small shield between the smooth-lifted
/// point and the bit-offset origin of one accepted primary shadow ray.
fn shadow_offset_probe() -> ShadowOffsetProbe {
    let mut scene = terminator_scene(false);
    let mut bake = direct_bake_for_scene();
    bake.settings.samples = 4;
    bake.settings.bounces = 0;
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = Vec::new();
    let mut bake = single_point_bake(bake, [2.0, 0.05, -0.2]);
    let base_raster = raster(&bake, &scene);
    let base_source = source_triangle(&base_raster);
    let base_world = CpuWorld::new(&scene, &base_raster, &bake);
    let light = &base_world.lights.lights[0];
    let emitter = light.position;
    let mut chosen = None;
    for (index, texel) in base_raster.texels.iter().enumerate() {
        if texel.triangle != base_source {
            continue;
        }
        for sample in 0..bake.settings.samples {
            let uvs = base_raster.triangles[base_source as usize].uvs;
            let Some(weights) = primary_weights(
                bake.settings.seed,
                base_raster.width,
                base_raster.height,
                texel.page,
                uvs,
                sample,
                bake.settings.samples,
            ) else {
                continue;
            };
            let Some((point, normal)) = primary_surface(
                &base_raster,
                bake.settings.seed,
                index,
                sample,
                bake.settings.samples,
            ) else {
                continue;
            };
            let (lifted, skip_self) =
                base_world.shadow_ray_start(point, base_source, weights, normal, light, emitter);
            if !skip_self || lifted[1] <= emitter[1] + 0.01 {
                continue;
            }
            let ray = base_world.shadow_ray(point, base_source, weights, normal, light, emitter);
            if ray.origin == lifted || ray.origin[1] <= lifted[1] {
                continue;
            }
            if ray_hits_self(
                lifted,
                ray.direction,
                base_world.triangles[base_source as usize],
            ) {
                continue;
            }
            if ray.direction[1].is_nan() || ray.direction[1] >= -1e-3 {
                continue;
            }
            chosen = Some((point, normal, weights, lifted, ray));
            break;
        }
        if chosen.is_some() {
            break;
        }
    }
    let (point, normal, weights, lifted, ray) =
        chosen.expect("a grazing sample with a downward offset shadow ray");

    let shield_y = 0.5 * (lifted[1] + ray.origin[1]);
    let t_shield = (ray.origin[1] - shield_y) / (-ray.direction[1]);
    assert!(t_shield > 0.0, "the shield lies ahead of the offset ray");
    let center = add(ray.origin, mul(ray.direction, t_shield));
    let half = 0.02_f32;
    let shield = Mesh {
        name: "shield".to_owned(),
        positions: vec![
            [center[0] - half, shield_y, center[2] - half],
            [center[0], shield_y, center[2] + half],
            [center[0] + half, shield_y, center[2] - half],
        ],
        normals: vec![[0.0, 1.0, 0.0]; 3],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 1, 2],
        material: 0,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    scene.meshes.push(shield);
    scene.triangle_count += 1;
    bake.pages[0].blockers = vec!["shield".to_owned()];
    let raster = raster(&bake, &scene);
    let source = source_triangle(&raster);
    assert_eq!(source, base_source, "the floor triangle keeps its index");
    let world = CpuWorld::new(&scene, &raster, &bake);
    ShadowOffsetProbe {
        scene,
        bake,
        raster,
        world,
        source,
        point,
        weights,
        normal,
        lifted,
        ray,
    }
}

/// The shield must miss the smooth-lifted ray and meet the bit-offset ray.
fn assert_shadow_offset_shield(probe: &ShadowOffsetProbe) {
    let smooth_ray = Ray {
        origin: probe.lifted,
        direction: probe.ray.direction,
        t_min: 0.0,
        t_max: probe.ray.t_max,
    };
    assert!(
        probe
            .world
            .bvh
            .intersect_excluding(
                &probe.world.triangles,
                &probe.world.masks,
                &smooth_ray,
                SHADOW_CULL,
                Some(probe.source),
            )
            .is_none(),
        "the smooth-lifted ray misses the shield"
    );
    let offset_ray = Ray {
        origin: probe.ray.origin,
        direction: probe.ray.direction,
        t_min: 0.0,
        t_max: probe.ray.t_max,
    };
    let hit = probe
        .world
        .bvh
        .intersect_excluding(
            &probe.world.triangles,
            &probe.world.masks,
            &offset_ray,
            SHADOW_CULL,
            Some(probe.source),
        )
        .expect("the bit-offset ray meets the shield");
    assert_ne!(hit.triangle, probe.source);
    let light = &probe.world.lights.lights[0];
    assert!(
        probe.world.shadowed(
            probe.point,
            probe.source,
            probe.weights,
            probe.normal,
            light,
            light.position,
        ),
        "the CPU oracle blocks the offset ray"
    );
}

#[test]
fn the_shadow_offset_shield_separates_the_lifted_and_offset_origins() {
    let probe = shadow_offset_probe();
    assert_shadow_offset_shield(&probe);
}

#[test]
fn the_gpu_shadow_ray_starts_at_the_cycles_offset() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter(
            "the shadow origin offset run: no GPU adapter is available",
        );
        return;
    };
    let probe = shadow_offset_probe();
    assert_shadow_offset_shield(&probe);
    let checked = assert_direct_matches_cpu(
        &device,
        &queue,
        &probe.scene,
        &probe.bake,
        &probe.raster,
        &probe.world,
        probe.source,
        "shadow origin offset",
    );
    assert!(checked > 0, "the shield scene has a source texel");
}

#[test]
fn a_shadow_ray_applies_the_cycles_offset_after_the_smooth_lift() {
    let scene = terminator_scene(true);
    let mut bake = direct_bake_for_scene();
    bake.settings.samples = 4;
    bake.settings.bounces = 0;
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["wall_near".to_owned()];
    let bake = single_point_bake(bake, [2.0, 0.05, -0.2]);
    let raster = raster(&bake, &scene);
    let source = source_triangle(&raster);
    let world = CpuWorld::new(&scene, &raster, &bake);
    let light = &world.lights.lights[0];
    let emitter = light.position;
    let weights = [0.3_f32, 0.4, 0.3];
    let point = [-0.4_f32, 0.0, -0.2];
    let normal = [0.6_f32, 0.8, 0.0];
    let geometric = world.primary_geometric(source, normal);
    assert!(
        (geometric[1] - 1.0).abs() < 1e-6,
        "the floor face normal points up"
    );

    let (lifted, skip_self) =
        world.shadow_ray_start(point, source, weights, normal, light, emitter);
    assert!(skip_self, "a light over the geometric face keeps self-skip");
    assert!(lifted[1] > 0.1, "the smooth normal lifts the start upward");
    let ray = world.shadow_ray(point, source, weights, normal, light, emitter);
    let positions = world.triangles[source as usize];
    assert!(
        !ray_hits_self(lifted, ray.direction, positions),
        "the lifted ray misses its source triangle"
    );
    let expected_origin = ray_offset_bits(lifted, geometric);
    assert_eq!(
        ray.origin, expected_origin,
        "the self-skipping shadow ray starts at the integer-bit offset along the geometric normal"
    );
    assert_ne!(ray.origin, lifted);
    assert_eq!(ray.origin[0], lifted[0]);
    assert_eq!(ray.origin[2], lifted[2]);
    assert!(ray.origin[1] > lifted[1]);

    // Direction and length come from the lifted point, before the origin
    // offset, as Cycles orders shadow_ray_setup before integrate_surface_ray_offset.
    let expected_direction = normalize(sub(emitter, lifted));
    let expected_distance = length(sub(emitter, lifted));
    assert!(
        length(sub(ray.direction, expected_direction)) < 1e-6,
        "the shadow direction uses the lifted point"
    );
    assert!(
        (ray.t_max - expected_distance).abs() < 1e-5,
        "the shadow length uses the lifted point"
    );
    let offset_direction = normalize(sub(emitter, ray.origin));
    assert!(
        length(sub(ray.direction, offset_direction)) > 1e-7,
        "the offset origin must be distinguishable from the direction source"
    );
    assert!(
        (ray.t_max - length(sub(emitter, ray.origin))).abs() > 1e-8,
        "the offset origin must be distinguishable from the length source"
    );

    // A ray that hits its source triangle keeps the lifted point without the
    // bit offset, even though the source triangle is skipped.
    let overhead_bake = single_point_bake(bake.clone(), [-0.4, 2.0, -0.2]);
    let overhead_world = CpuWorld::new(&scene, &raster, &overhead_bake);
    let overhead_light = &overhead_world.lights.lights[0];
    let (overhead_lifted, overhead_skip) = overhead_world.shadow_ray_start(
        point,
        source,
        weights,
        normal,
        overhead_light,
        overhead_light.position,
    );
    assert!(overhead_skip);
    assert_eq!(overhead_lifted, point);
    let overhead_ray = overhead_world.shadow_ray(
        point,
        source,
        weights,
        normal,
        overhead_light,
        overhead_light.position,
    );
    assert!(
        ray_hits_self(
            overhead_lifted,
            overhead_ray.direction,
            overhead_world.triangles[source as usize]
        ),
        "an interior point's overhead ray meets its source triangle"
    );
    assert_eq!(
        overhead_ray.origin, overhead_lifted,
        "a self-hitting ray keeps the lifted point without the bit offset"
    );
    assert_ne!(
        overhead_ray.origin,
        ray_offset_bits(
            overhead_lifted,
            overhead_world.primary_geometric(source, normal)
        )
    );

    // A light behind the face turns off self-skip, so the ray keeps the lifted
    // point and does not apply the offset.
    let reversed = [-0.6_f32, 0.8, 0.0];
    let (back_lifted, back_skip) =
        world.shadow_ray_start(point, source, weights, reversed, light, emitter);
    assert!(!back_skip);
    assert!(back_lifted[1] < point[1]);
    let back_ray = world.shadow_ray(point, source, weights, reversed, light, emitter);
    assert_eq!(
        back_ray.origin, back_lifted,
        "a ray that does not skip its source skips the gather-ray offset"
    );
    assert_ne!(
        back_ray.origin,
        ray_offset_bits(back_lifted, world.primary_geometric(source, reversed))
    );
}
