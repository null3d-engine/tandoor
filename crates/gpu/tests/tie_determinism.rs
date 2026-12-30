//! Deterministic surface choice at tied hit distances.
//!
//! Each scene pairs a tiny blocker mesh of tied triangles with a target floor
//! that keeps the page rasterisable. A probe ray meets the tie; the hardware
//! path, the software path, and a second hardware upload with the tie triangles
//! in reversed order must all report the same hit point and distance. The
//! hardware tests skip when the machine has no adapter with ray queries.

use std::collections::BTreeMap;

use tandoor_core::bake::{
    BakeDescription, Light, LightGroup, LightKind, LightMode, Page, SceneRef, Settings,
};
use tandoor_core::raster::{Triangle, rasterise};
use tandoor_core::scene::{Material, Mesh, Scene};
use tandoor_gpu::{ProbeHit, ProbeRay, TraceInputs, probe_ray_hits, skip_without_ray_query_device};

const GATHER_CULL: u32 = 0xFF;
const HIT_EPSILON: f32 = 1e-6;

fn page() -> Page {
    Page {
        name: "ties".to_owned(),
        width: 8,
        height: 8,
        uv_set: 1,
        sampled_sizes: Vec::new(),
        targets: vec!["floor".to_owned()],
        blockers: Vec::new(),
        no_shadow_cast: Vec::new(),
        light_groups: Vec::new(),
        placement: None,
        filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        chart_margin_texels: Default::default(),
    }
}

fn bake() -> BakeDescription {
    BakeDescription {
        schema_version: tandoor_core::bake::SCHEMA_VERSION,
        scene: SceneRef {
            file: "ties.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: vec![page()],
        lights: vec![Light {
            name: "key".to_owned(),
            kind: LightKind::Point,
            group: Some("bake".to_owned()),
            mode: None,
            position: Some([0.0, 2.0, 0.0]),
            target: None,
            direction: None,
            color: [1.0; 3],
            watts: 100.0,
            radius: 0.0,
            spot_size_deg: None,
            spot_blend: None,
            range: None,
            cast_shadows: true,
            area: None,
            width_direction: None,
        }],
        groups: vec![LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::DirectIndirect,
        }],
        direction: None,
        settings: Settings {
            samples: 1,
            bounces: 0,
            diffuse_bounces: 0,
            glossy_bounces: 0,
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

fn white_material() -> Material {
    Material {
        name: "white".to_owned(),
        base_color: [1.0; 3],
        base_color_alpha: 1.0,
        metallic: 0.0,
        roughness: 1.0,
        emissive: [0.0; 3],
        alpha_mode: tandoor_core::scene::AlphaMode::Opaque,
        alpha_cutoff: 0.5,
        specular_factor: 1.0,
        ior: 1.5,
        ..Material::default()
    }
}

/// A target plane at a height that the probe rays along z do not meet. Its
/// extent sets the scene bounds used by the tie scanner.
fn floor_mesh() -> Mesh {
    let corners = [
        [-1.0_f32, 1.5, 1.0],
        [1.0, 1.5, 1.0],
        [-1.0, 1.5, -1.0],
        [1.0, 1.5, -1.0],
    ];
    Mesh {
        name: "floor".to_owned(),
        positions: corners.to_vec(),
        normals: vec![[0.0, 1.0, 0.0]; 4],
        light_uvs: vec![[0.0, 1.0], [1.0, 1.0], [0.0, 0.0], [1.0, 0.0]],
        material_uvs: vec![[0.0, 0.0]; 4],
        indices: vec![0, 1, 3, 0, 3, 2],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    }
}

fn tie_scene(triangles: Vec<[[f32; 3]; 3]>) -> Scene {
    let positions: Vec<[f32; 3]> = triangles.iter().flatten().copied().collect();
    let normals = vec![[0.0, 0.0, 1.0]; positions.len()];
    let material_uvs = vec![[0.0, 0.0]; positions.len()];
    let indices: Vec<u32> = (0..positions.len() as u32).collect();
    let ties = Mesh {
        name: "ties".to_owned(),
        positions,
        normals,
        light_uvs: Vec::new(),
        material_uvs,
        indices,
        material: 1,
        target: false,
        blocker: false,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![floor_mesh(), ties],
        materials: vec![white_material(), white_material()],
        images: Vec::new(),
        triangle_count: (2 + triangles.len()) as u64,
    }
}

struct Hits {
    triangles: Vec<Triangle>,
    hardware: ProbeHit,
    software: ProbeHit,
}

fn probe(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    bake: &BakeDescription,
    scene: &Scene,
    ray: ProbeRay,
) -> Hits {
    let raster = rasterise(scene, &bake.pages[0]).expect("raster");
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let uploaded = tandoor_gpu::upload_scene(device, queue, scene).expect("structures");
    let rays = [ray];
    let hardware_inputs = TraceInputs {
        uploaded: Some(&uploaded),
        scene,
        raster: &raster,
        bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let software_inputs = TraceInputs {
        uploaded: None,
        ..hardware_inputs
    };
    let hardware = probe_ray_hits(device, queue, &hardware_inputs, false, GATHER_CULL, &rays)
        .expect("hardware hits")[0];
    let software = probe_ray_hits(device, queue, &software_inputs, true, GATHER_CULL, &rays)
        .expect("software hits")[0];
    Hits {
        triangles: raster.triangles,
        hardware,
        software,
    }
}

fn hit_point(triangle: &Triangle, bary: [f32; 2]) -> [f32; 3] {
    std::array::from_fn(|axis| {
        triangle.positions[0][axis]
            + bary[0] * (triangle.positions[1][axis] - triangle.positions[0][axis])
            + bary[1] * (triangle.positions[2][axis] - triangle.positions[0][axis])
    })
}

fn point_of(hit: &ProbeHit, triangles: &[Triangle]) -> Option<[f32; 3]> {
    (hit.triangle != u32::MAX).then(|| hit_point(&triangles[hit.triangle as usize], hit.bary))
}

fn assert_same_hit(label: &str, left: &Hits, right: &Hits) {
    let first = point_of(&left.hardware, &left.triangles);
    match (
        first,
        point_of(&right.hardware, &right.triangles),
        point_of(&left.software, &left.triangles),
        point_of(&right.software, &right.triangles),
    ) {
        (Some(a), Some(b), Some(c), Some(d)) => {
            for (name, other) in [
                ("reversed hardware", b),
                ("software", c),
                ("reversed software", d),
            ] {
                let separation = ((a[0] - other[0]).powi(2)
                    + (a[1] - other[1]).powi(2)
                    + (a[2] - other[2]).powi(2))
                .sqrt();
                assert!(
                    separation <= HIT_EPSILON,
                    "{label}: {name} hit differs by {separation}: {a:?} against {other:?}"
                );
            }
        }
        (None, None, None, None) => {}
        _ => panic!("{label}: the paths disagree on a hit against a miss"),
    }
    for (order, hits) in [("forward", left), ("reversed", right)] {
        assert_eq!(
            hits.hardware.triangle, hits.software.triangle,
            "{label}: {order} hardware and software chose different triangles"
        );
    }
}

fn ray(origin: [f32; 3], direction: [f32; 3]) -> ProbeRay {
    ProbeRay {
        origin: [origin[0], origin[1], origin[2], 1e30],
        direction: [direction[0], direction[1], direction[2], 0.0],
    }
}

fn forward_and_reversed(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    triangles: Vec<[[f32; 3]; 3]>,
    probe_ray: ProbeRay,
) -> (Hits, Hits) {
    let bake = bake();
    let forward = probe(
        device,
        queue,
        &bake,
        &tie_scene(triangles.clone()),
        probe_ray,
    );
    let mut reversed_triangles = triangles;
    reversed_triangles.reverse();
    let reversed = probe(
        device,
        queue,
        &bake,
        &tie_scene(reversed_triangles),
        probe_ray,
    );
    (forward, reversed)
}

#[test]
fn duplicate_triangles_keep_the_first_surface() {
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(true) else {
        skip_without_ray_query_device("tie determinism: no adapter with ray queries is available");
        return;
    };
    let triangle = [[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let (forward, reversed) = forward_and_reversed(
        &device,
        &queue,
        vec![triangle, triangle],
        ray([0.25, 0.25, 1.0], [0.0, 0.0, -1.0]),
    );
    assert_same_hit("duplicate triangles", &forward, &reversed);
    for (label, hits) in [("forward", &forward), ("reversed", &reversed)] {
        assert_eq!(
            hits.hardware.triangle, 2,
            "{label}: the first copy is the surface that remains"
        );
        assert_eq!(
            hits.software.triangle, 2,
            "{label}: the software path also keeps the first copy"
        );
    }
}

#[test]
fn sub_threshold_coplanar_overlap_resolves_to_one_surface() {
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(true) else {
        skip_without_ray_query_device("tie determinism: no adapter with ray queries is available");
        return;
    };
    // The second triangle cuts a sliver of about 7e-15 square metres from the
    // first, below the scanner's overlap floor, so only the tie window sees it.
    let c = 1.2e-7_f32;
    let first = [[0.0_f32, 0.0, 0.0], [0.05, 0.0, 0.0], [0.0, 0.05, 0.0]];
    let second = [
        [0.05_f32, -0.05, 0.0],
        [-0.05, -0.05, 0.0],
        [-0.05, 0.05 + 2.0 * c, 0.0],
    ];
    let point = [0.3 * c, 0.2 * c, 0.0];
    let probe_ray = ray([point[0], point[1], 1.0], [0.0, 0.0, -1.0]);
    let (forward, reversed) = forward_and_reversed(&device, &queue, vec![first, second], probe_ray);
    assert_same_hit("sub-threshold coplanar overlap", &forward, &reversed);
    assert!(
        forward.hardware.triangle != u32::MAX && forward.software.triangle != u32::MAX,
        "both paths hit the overlapping sliver"
    );
}

#[test]
fn near_corner_crossing_resolves_to_one_surface() {
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(true) else {
        skip_without_ray_query_device("tie determinism: no adapter with ray queries is available");
        return;
    };
    // The second triangle shares the origin corner and crosses the first
    // inside the corner tolerance, so the scanner leaves the pair unflagged.
    let first = [[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let second = [[0.0_f32, 0.0, 0.0], [1e-6, 1e-6, 1.0], [1e-6, -1e-6, -1.0]];
    let probe_ray = ray([1e-6, 0.0, 3.0], [0.0, 0.0, -1.0]);
    let (forward, reversed) = forward_and_reversed(&device, &queue, vec![first, second], probe_ray);
    assert_same_hit("near-corner crossing", &forward, &reversed);
    assert!(
        forward.hardware.triangle != u32::MAX && forward.software.triangle != u32::MAX,
        "both paths hit the crossing line"
    );
}

#[test]
fn shared_edge_hit_resolves_to_one_surface() {
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(true) else {
        skip_without_ray_query_device("tie determinism: no adapter with ray queries is available");
        return;
    };
    // Two coplanar neighbours share the x-axis edge. The ray meets the shared
    // edge, where the boundary margin hands the choice to the hierarchy.
    let first = [[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let second = [[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, -1.0, 0.0]];
    let probe_ray = ray([0.5, 0.0, 1.0], [0.0, 0.0, -1.0]);
    let (forward, reversed) = forward_and_reversed(&device, &queue, vec![first, second], probe_ray);
    assert_same_hit("shared edge hit", &forward, &reversed);
    assert!(
        forward.hardware.triangle != u32::MAX && forward.software.triangle != u32::MAX,
        "both paths hit the shared edge"
    );
}

/// Every corner of a wall of tiles lies on the edge of the boxes around it. A
/// ray along an axis runs inside those box faces for its whole length, so it
/// may not slip between two boxes, whichever way it goes.
#[test]
fn a_ray_along_an_axis_meets_a_wall_at_every_tile_corner() {
    const TILES: usize = 5;
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(false) else {
        tandoor_gpu::skip_without_adapter("the wall of tiles: no GPU adapter is available");
        return;
    };
    let bake = bake();
    for axis in 0..3 {
        // The wall is five metres from the origin and square to the axis.
        let at = |column: usize, row: usize| {
            let mut point = [5.0; 3];
            point[(axis + 1) % 3] = 6.0 + 0.25 * column as f32;
            point[(axis + 2) % 3] = 7.0 + 0.5 * row as f32;
            point
        };
        let mut triangles = Vec::new();
        let mut rays = Vec::new();
        for row in 0..=TILES {
            for column in 0..=TILES {
                if row < TILES && column < TILES {
                    let [a, b] = [at(column, row), at(column + 1, row)];
                    let [c, d] = [at(column, row + 1), at(column + 1, row + 1)];
                    triangles.extend([[a, b, c], [b, d, c]]);
                }
                for side in [1.0, -1.0] {
                    let mut origin = at(column, row);
                    origin[axis] -= side;
                    let mut direction = [0.0; 3];
                    direction[axis] = side;
                    rays.push(ray(origin, direction));
                }
            }
        }
        let scene = tie_scene(triangles);
        let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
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
        let hits = probe_ray_hits(&device, &queue, &inputs, true, GATHER_CULL, &rays)
            .expect("software hits");
        let missed: Vec<_> = rays
            .iter()
            .zip(&hits)
            .filter(|(_, hit)| hit.triangle == u32::MAX || hit.triangle < 2)
            .map(|(ray, _)| (ray.origin, ray.direction))
            .collect();
        assert!(
            missed.is_empty(),
            "axis {axis}: {} of {} rays pass the wall: {missed:?}",
            missed.len(),
            rays.len()
        );
    }
}

/// The box of a flat triangle has no thickness, and its distance and the
/// triangle's come from different arithmetic. Neither may lose a hit, or give a
/// tie to another triangle than the first.
#[test]
fn rounding_never_hides_the_nearest_triangle() {
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(false) else {
        tandoor_gpu::skip_without_adapter("the stairs and floors: no GPU adapter is available");
        return;
    };
    let square = |[a, b, c, d]: [[f32; 3]; 4]| [[a, b, c], [a, c, d]];
    let tile = |x: [f32; 2], y: f32, z: [f32; 2]| {
        square([
            [x[0], y, z[0]],
            [x[1], y, z[0]],
            [x[1], y, z[1]],
            [x[0], y, z[1]],
        ])
    };
    // One large tile comes first and covers many small ones in its plane. Its
    // centre lies to one side, so the hierarchy meets it after the small ones.
    let mut floors = tile([-10.0, 6.0], 0.1, [-10.0, 6.0]).to_vec();
    let mut stairs = Vec::new();
    for column in 0..16_u8 {
        for row in 0..16_u8 {
            // Neighbours share the same corners to the last bit.
            let [x, z] = [column, row].map(|step| [step, step + 1].map(f32::from));
            let half = |steps: [f32; 2]| steps.map(|step| step * 0.5 - 2.0);
            floors.extend(tile(half(x), 0.1, half(z)));
            let [low, high] = x.map(|step| step * 0.17);
            let [[_, edge], [near, far]] = [x, z].map(|steps| steps.map(|step| step * 0.3));
            stairs.extend(tile(x.map(|step| step * 0.3), low, [near, far]));
            stairs.extend(square([
                [edge, low, near],
                [edge, high, near],
                [edge, high, far],
                [edge, low, far],
            ]));
        }
    }
    let mut random = tandoor_core::light::Random::new(7);
    let mut between = |low: f32, high: f32| low + (high - low) * random.uniform();
    // Every ray goes down onto a place well inside both scenes. Many of them aim
    // at a corner of a tread.
    let mut rays = vec![
        ray(
            [0.239_478_59, 2.824_591, 0.450_000_02],
            [0.134_575_13, -0.990_903_4, 0.0],
        ),
        ray(
            [0.184_209_88, 3.817_651_3, 2.85],
            [0.799_208, -0.601_054_67, 0.0],
        ),
    ];
    for index in 0..4000_u32 {
        // A third of the rays start far away, where the distances to a box round
        // by more than its size.
        let reach = if index % 3 == 2 { 100.0 } else { 1.0 };
        let origin = [between(1.0, 3.0), between(3.5, 5.0), between(1.0, 3.0)];
        let origin = origin.map(|place| place * reach);
        let step = between(3.0, 8.0).floor();
        let aim = if index.is_multiple_of(2) {
            [step * 0.3, step * 0.17, between(3.0, 8.0).floor() * 0.3]
        } else {
            [between(1.0, 2.0), 0.1, between(1.0, 2.0)]
        };
        let toward: [f32; 3] = std::array::from_fn(|axis| aim[axis] - origin[axis]);
        let length = toward.iter().map(|part| part * part).sum::<f32>().sqrt();
        rays.push(ray(origin, toward.map(|part| part / length)));
    }
    let bake = bake();
    for (name, triangles) in [("floors", floors), ("stairs", stairs)] {
        let mut scene = tie_scene(triangles);
        // The page's own floor stays out of the way, and out of their boxes.
        for place in &mut scene.meshes[0].positions {
            place[0] += 50.0;
        }
        let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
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
        let hits = probe_ray_hits(&device, &queue, &inputs, true, GATHER_CULL, &rays)
            .expect("software hits");
        for (ray, hit) in rays.iter().zip(&hits) {
            // The page's own floor has the first two triangles, and the large
            // tile of the floors the next two.
            let is_first = name == "stairs" || hit.triangle < 4;
            let is_met = hit.triangle != u32::MAX && hit.triangle >= 2;
            assert!(is_met && is_first, "{name}: {ray:?} meets {hit:?}");
        }
    }
}
