//! Compare the hardware ray-query hits with the software hierarchy traversal.
//!
//! The test traces the same sample of rays through both paths of the production
//! kernel and requires the same hit point and distance, within a tight epsilon.
//! At coincident coplanar surfaces or a shared edge, either triangle is a
//! valid nearest hit; a different triangle is accepted only when its hit point
//! coincides with the other path's, and the pair is reported as a tie. It
//! skips when the machine has no adapter with ray queries, because the
//! hardware path is one side of the comparison; the software path itself needs
//! no ray-query feature.

use std::collections::BTreeMap;
use std::path::PathBuf;

use tandoor_core::bake::{
    BakeDescription, Light, LightGroup, LightKind, LightMode, Page, SceneRef, Settings,
};
use tandoor_core::raster::{Triangle, rasterise};
use tandoor_core::scene::{AlphaMode, Material, Mesh, Scene};
use tandoor_gpu::{
    ProbeHit, ProbeRay, ProbeRayKind, TraceInputs, probe_ray_hits, probe_ray_hits_kind,
};

const GATHER_CULL: u32 = 0xFF;
const SHADOW_CULL: u32 = 0xFE;
const RAYS: usize = 64;

fn demo_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo")
}

#[test]
fn the_software_path_finds_the_same_hits_as_the_hardware_path() {
    let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
    let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
    let mut page = bake.pages[0].clone();
    page.width = 256;
    page.height = 256;
    let raster = rasterise(&scene, &page).expect("raster");
    assert!(!raster.texels.is_empty());

    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(true) else {
        tandoor_gpu::skip_without_ray_query_device(
            "the hit comparison: no adapter with experimental ray queries is available",
        );
        return;
    };
    let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let hardware_inputs = TraceInputs {
        uploaded: Some(&uploaded),
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: page.name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let software_inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: page.name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };

    let rays = sample_rays(&raster);
    assert_eq!(rays.len(), RAYS);
    let uvs = flat_uvs(&scene);
    assert_eq!(
        uvs.len(),
        raster.triangles.len(),
        "one uv set for each triangle"
    );

    for cull_mask in [GATHER_CULL, SHADOW_CULL] {
        let hardware = probe_ray_hits(&device, &queue, &hardware_inputs, false, cull_mask, &rays)
            .expect("hardware hits");
        let software = probe_ray_hits(&device, &queue, &software_inputs, true, cull_mask, &rays)
            .expect("software hits");
        let ties = compare_hits(cull_mask, &rays, &raster.triangles, &hardware, &software)
            .expect("the hit points agree");
        // Any tie beyond the pinned prefix is unexpected; measure its shading
        // so the failure names the values instead of only the count.
        let mut unexpected = Vec::new();
        for tie in ties.iter().skip(EXPECTED_TIES.len()) {
            let shading = check_tie_shading(&scene, &raster, &uvs, &rays, tie);
            unexpected.push(format!("ray {}: {shading:?}", tie.ray));
        }
        assert_eq!(
            ties.len(),
            EXPECTED_TIES.len(),
            "the demo tie set changed: expected {:?}, got {} ties; unexpected: {unexpected:#?}",
            EXPECTED_TIES.len(),
            ties.len()
        );
        let mut failures = Vec::new();
        for (tie, expected) in ties.iter().zip(&EXPECTED_TIES) {
            let first = &raster.triangles[tie.first as usize];
            let second = &raster.triangles[tie.second as usize];
            assert_eq!(tie.ray, expected.ray, "tie ray");
            assert_eq!(tie.first, expected.first, "tie first triangle");
            assert_eq!(tie.second, expected.second, "tie second triangle");
            assert_eq!(
                scene.meshes[first.mesh as usize].name, expected.first_mesh,
                "tie first mesh"
            );
            assert_eq!(
                scene.meshes[second.mesh as usize].name, expected.second_mesh,
                "tie second mesh"
            );
            assert_eq!(
                scene.materials[first.material as usize].name, expected.first_material,
                "tie first material"
            );
            assert_eq!(
                scene.materials[second.material as usize].name, expected.second_material,
                "tie second material"
            );
            assert_eq!(tie.first_front, expected.first_front, "tie first front");
            assert_eq!(tie.second_front, expected.second_front, "tie second front");
            for axis in 0..3 {
                assert!(
                    (tie.point[axis] - expected.point[axis]).abs() <= 1e-5,
                    "tie ray {} point axis {axis}: {:?} against {:?}",
                    tie.ray,
                    tie.point,
                    expected.point
                );
            }
            assert!(
                (tie.distance - expected.distance).abs() <= 1e-5,
                "tie ray {} distance {} against {}",
                tie.ray,
                tie.distance,
                expected.distance
            );
            if let Err(error) = check_tie_shading(&scene, &raster, &uvs, &rays, tie) {
                failures.push(error);
            }
        }
        assert!(
            failures.is_empty(),
            "the demo ties are not benign: {failures:#?}"
        );
    }
}

/// Build rays from texels spread across the page, in a deterministic order.
fn sample_rays(raster: &tandoor_core::raster::Rasterised) -> Vec<ProbeRay> {
    let stride = (raster.texels.len() / RAYS).max(1);
    let mut state = 0x1234_5678_u32;
    let mut rays = Vec::with_capacity(RAYS);
    for texel in raster.texels.iter().step_by(stride).take(RAYS) {
        let triangle = raster.triangles[texel.triangle as usize];
        let l1 = f32::from((texel.bary & 0xFFFF) as u16) / 65535.0;
        let l2 = f32::from((texel.bary >> 16) as u16) / 65535.0;
        let l0 = 1.0 - l1 - l2;
        let point = add(
            add(
                scale(triangle.positions[0], l0),
                scale(triangle.positions[1], l1),
            ),
            scale(triangle.positions[2], l2),
        );
        let normal = normalize(add(
            add(
                scale(triangle.normals[0], l0),
                scale(triangle.normals[1], l1),
            ),
            scale(triangle.normals[2], l2),
        ));
        let direction = cosine_hemisphere(normal, random(&mut state), random(&mut state));
        let origin = add(point, scale(normal, 1e-4));
        rays.push(ProbeRay {
            origin: [origin[0], origin[1], origin[2], 1e30],
            direction: [direction[0], direction[1], direction[2], 0.0],
        });
    }
    rays
}

/// How close two hit points must be to count as the same intersection.
const HIT_POINT_EPSILON: f32 = 1e-4;

/// The demo's deterministic tie set: ray, triangles, meshes, materials,
/// front flags, hit point and distance.
struct ExpectedTie {
    ray: usize,
    first: u32,
    second: u32,
    first_mesh: &'static str,
    second_mesh: &'static str,
    first_material: &'static str,
    second_material: &'static str,
    first_front: u32,
    second_front: u32,
    point: [f32; 3],
    distance: f32,
}

const EXPECTED_TIES: [ExpectedTie; 0] = [];

/// One ray whose two paths chose different triangles at the same hit point.
#[derive(Debug, Clone)]
struct HitTie {
    ray: usize,
    first: u32,
    second: u32,
    point: [f32; 3],
    distance: f32,
    first_front: u32,
    second_front: u32,
    first_bary: [f32; 2],
    second_bary: [f32; 2],
}

fn hit_point(triangle: &Triangle, bary: [f32; 2]) -> [f32; 3] {
    let h1 = bary[0];
    let h2 = bary[1];
    add(
        triangle.positions[0],
        add(
            scale(sub(triangle.positions[1], triangle.positions[0]), h1),
            scale(sub(triangle.positions[2], triangle.positions[0]), h2),
        ),
    )
}

fn distance_along(ray: &ProbeRay, point: [f32; 3]) -> f32 {
    let origin = [ray.origin[0], ray.origin[1], ray.origin[2]];
    length(sub(point, origin))
}

fn compare_hits(
    cull_mask: u32,
    rays: &[ProbeRay],
    triangles: &[Triangle],
    hardware: &[ProbeHit],
    software: &[ProbeHit],
) -> Result<Vec<HitTie>, String> {
    if hardware.len() != rays.len() || software.len() != rays.len() {
        return Err("the hit lists do not cover every ray".to_owned());
    }
    let mut ties = Vec::new();
    let mut hits = 0;
    let bary_bound = bary_epsilon(triangles);
    for (index, ((hardware, software), ray)) in hardware.iter().zip(software).zip(rays).enumerate()
    {
        if hardware.triangle == u32::MAX || software.triangle == u32::MAX {
            if hardware.triangle != software.triangle {
                return Err(format!(
                    "ray {index} with cull mask {cull_mask:#04x}: one path missed and the other hit triangle {} / {}",
                    hardware.triangle, software.triangle
                ));
            }
            continue;
        }
        hits += 1;
        let first = &triangles[hardware.triangle as usize];
        let second = &triangles[software.triangle as usize];
        let first_point = hit_point(first, hardware.bary);
        let second_point = hit_point(second, software.bary);
        let separation = length(sub(first_point, second_point));
        let first_distance = distance_along(ray, first_point);
        let second_distance = distance_along(ray, second_point);
        if separation > HIT_POINT_EPSILON
            || (first_distance - second_distance).abs() > HIT_POINT_EPSILON
        {
            return Err(format!(
                "ray {index} with cull mask {cull_mask:#04x}: hit points differ by {separation:.3e} m                  at distances {first_distance:.6} and {second_distance:.6}; triangles {} and {}",
                hardware.triangle, software.triangle
            ));
        }
        if hardware.triangle == software.triangle {
            if hardware.front_face != software.front_face {
                return Err(format!(
                    "ray {index} with cull mask {cull_mask:#04x}: front face differs"
                ));
            }
            for axis in 0..2 {
                let difference = (hardware.bary[axis] - software.bary[axis]).abs();
                if difference > bary_bound {
                    return Err(format!(
                        "ray {index} with cull mask {cull_mask:#04x}: barycentric {axis} differs by {difference}, above {bary_bound:.3e}"
                    ));
                }
            }
        } else {
            // Different triangles are a tie only because the hit points agree;
            // the two faces may face opposite ways, so their front flags differ.
            ties.push(HitTie {
                ray: index,
                first: hardware.triangle,
                second: software.triangle,
                point: first_point,
                distance: first_distance,
                first_front: hardware.front_face,
                second_front: software.front_face,
                first_bary: hardware.bary,
                second_bary: software.bary,
            });
        }
    }
    if hits == 0 {
        return Err("no sample ray hit the scene".to_owned());
    }
    Ok(ties)
}

/// The largest barycentric shift whose point displacement stays inside the hit
/// point epsilon. A shift in two axes moves the point by at most twice the
/// barycentric difference times the triangle's longest edge, so the bound is
/// `epsilon / (2 * max_edge)`, capped at 1e-5 m for small triangles.
fn bary_epsilon(triangles: &[Triangle]) -> f32 {
    let max_edge = triangles
        .iter()
        .flat_map(|triangle| {
            (0..3).map(move |index| {
                let next = (index + 1) % 3;
                length(sub(triangle.positions[next], triangle.positions[index]))
            })
        })
        .fold(0.0_f32, f32::max);
    if max_edge <= 0.0 {
        return 1e-3;
    }
    (HIT_POINT_EPSILON / (2.0 * max_edge)).min(1e-5)
}

/// The material and light-map coordinates of each flat triangle.
type FlatUvs = ([[f32; 2]; 3], [[f32; 2]; 3]);

fn flat_uvs(scene: &Scene) -> Vec<FlatUvs> {
    let mut out = Vec::new();
    for mesh in &scene.meshes {
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let corner = |index: u32, values: &[[f32; 2]]| {
                values.get(index as usize).copied().unwrap_or([0.0, 0.0])
            };
            out.push((
                [
                    corner(triangle[0], &mesh.material_uvs),
                    corner(triangle[1], &mesh.material_uvs),
                    corner(triangle[2], &mesh.material_uvs),
                ],
                [
                    corner(triangle[0], &mesh.light_uvs),
                    corner(triangle[1], &mesh.light_uvs),
                    corner(triangle[2], &mesh.light_uvs),
                ],
            ));
        }
    }
    out
}

fn interpolate_uv(values: [[f32; 2]; 3], bary: [f32; 2]) -> [f32; 2] {
    let h1 = bary[0];
    let h2 = bary[1];
    let h0 = 1.0 - h1 - h2;
    [
        values[0][0] * h0 + values[1][0] * h1 + values[2][0] * h2,
        values[0][1] * h0 + values[1][1] * h1 + values[2][1] * h2,
    ]
}

fn interpolate_normal(triangle: &Triangle, bary: [f32; 2], direction: [f32; 3]) -> [f32; 3] {
    let h1 = bary[0];
    let h2 = bary[1];
    let h0 = 1.0 - h1 - h2;
    let mut normal = normalize(add(
        add(
            scale(triangle.normals[0], h0),
            scale(triangle.normals[1], h1),
        ),
        scale(triangle.normals[2], h2),
    ));
    if dot(normal, direction) > 0.0 {
        normal = scale(normal, -1.0);
    }
    normal
}

fn sampled_material(scene: &Scene, material: &Material, uv: [f32; 2]) -> ([f32; 3], f32, [f32; 3]) {
    let mut base = material.base_color;
    let mut metallic = material.metallic;
    let mut sample = [0.0_f32; 3];
    if let Some(texture) = &material.base_color_texture {
        let value =
            scene.images[texture.image as usize].sample_base(uv, texture.wrap, &texture.transform);
        base = [base[0] * value[0], base[1] * value[1], base[2] * value[2]];
    }
    if let Some(texture) = &material.metallic_roughness_texture {
        sample =
            scene.images[texture.image as usize].sample_base(uv, texture.wrap, &texture.transform);
        metallic *= sample[2];
    }
    let diffuse = 1.0 - metallic.clamp(0.0, 1.0);
    (
        [base[0] * diffuse, base[1] * diffuse, base[2] * diffuse],
        metallic,
        sample,
    )
}

fn chart_at(raster: &tandoor_core::raster::Rasterised, uv: [f32; 2]) -> Option<u32> {
    let x = ((uv[0] * raster.width as f32).floor() as i64).clamp(0, raster.width as i64 - 1) as u32;
    let y =
        ((uv[1] * raster.height as f32).floor() as i64).clamp(0, raster.height as i64 - 1) as u32;
    let owner = raster.owners[(y * raster.width + x) as usize];
    if owner == u32::MAX {
        None
    } else {
        raster.islands.get(owner as usize).copied()
    }
}

const SHADING_EPSILON: f32 = 1e-4;

fn max_difference(first: [f32; 3], second: [f32; 3]) -> f32 {
    (0..3)
        .map(|axis| (first[axis] - second[axis]).abs())
        .fold(0.0, f32::max)
}

fn uv_difference(first: [f32; 2], second: [f32; 2]) -> f32 {
    (first[0] - second[0])
        .abs()
        .max((first[1] - second[1]).abs())
}

/// Check that a tie shades the same at the hit through both triangles.
fn check_tie_shading(
    scene: &Scene,
    raster: &tandoor_core::raster::Rasterised,
    uvs: &[FlatUvs],
    rays: &[ProbeRay],
    tie: &HitTie,
) -> Result<(), String> {
    let first = &raster.triangles[tie.first as usize];
    let second = &raster.triangles[tie.second as usize];
    let direction = [
        rays[tie.ray].direction[0],
        rays[tie.ray].direction[1],
        rays[tie.ray].direction[2],
    ];
    let first_uv = interpolate_uv(uvs[tie.first as usize].0, tie.first_bary);
    let second_uv = interpolate_uv(uvs[tie.second as usize].0, tie.second_bary);
    let first_light = interpolate_uv(uvs[tie.first as usize].1, tie.first_bary);
    let second_light = interpolate_uv(uvs[tie.second as usize].1, tie.second_bary);
    let first_material = &scene.materials[first.material as usize];
    let second_material = &scene.materials[second.material as usize];
    let (first_albedo, first_metallic, first_mr) =
        sampled_material(scene, first_material, first_uv);
    let (second_albedo, second_metallic, second_mr) =
        sampled_material(scene, second_material, second_uv);
    let first_normal = interpolate_normal(first, tie.first_bary, direction);
    let second_normal = interpolate_normal(second, tie.second_bary, direction);
    let first_chart = chart_at(raster, first_light);
    let second_chart = chart_at(raster, second_light);
    println!(
        "tie shading ray {}: meshes {} / {}, materials {} / {}, material uv {:?} / {:?}, albedo {:?} / {:?}, metallic {:.6} / {:.6}, mr sample {:?} / {:?}, normal {:?} / {:?}, light uv {:?} / {:?}, chart {:?} / {:?}",
        tie.ray,
        scene.meshes[first.mesh as usize].name,
        scene.meshes[second.mesh as usize].name,
        first_material.name,
        second_material.name,
        first_uv,
        second_uv,
        first_albedo,
        second_albedo,
        first_metallic,
        second_metallic,
        first_mr,
        second_mr,
        first_normal,
        second_normal,
        first_light,
        second_light,
        first_chart,
        second_chart
    );
    let mut problems = Vec::new();
    if uv_difference(first_uv, second_uv) > SHADING_EPSILON {
        problems.push(format!(
            "material uv differs by {:.3e}",
            uv_difference(first_uv, second_uv)
        ));
    }
    if max_difference(first_albedo, second_albedo) > SHADING_EPSILON {
        problems.push(format!(
            "albedo differs by {:.3e}",
            max_difference(first_albedo, second_albedo)
        ));
    }
    if (first_metallic - second_metallic).abs() > SHADING_EPSILON {
        problems.push(format!(
            "metallic differs by {:.3e}",
            (first_metallic - second_metallic).abs()
        ));
    }
    if max_difference(first_normal, second_normal) > SHADING_EPSILON {
        problems.push(format!(
            "shading normal differs by {:.3e}",
            max_difference(first_normal, second_normal)
        ));
    }
    if uv_difference(first_light, second_light) > SHADING_EPSILON {
        problems.push(format!(
            "light-map uv differs by {:.3e}",
            uv_difference(first_light, second_light)
        ));
    }
    if first_chart != second_chart {
        problems.push(format!(
            "light-map charts differ: {first_chart:?} and {second_chart:?}"
        ));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("ray {}: {}", tie.ray, problems.join("; ")))
    }
}

fn next_u32(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let word = ((*state >> ((*state >> 28) + 4)) ^ *state).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

fn random(state: &mut u32) -> f32 {
    next_u32(state) as f32 / 4_294_967_295.0
}

fn cosine_hemisphere(normal: [f32; 3], u1: f32, u2: f32) -> [f32; 3] {
    let radius = u1.sqrt();
    let phi = 2.0 * std::f32::consts::PI * u2;
    let x = radius * phi.cos();
    let y = radius * phi.sin();
    let z = (1.0 - u1).max(0.0).sqrt();
    let helper = if normal[0].abs() > 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let tangent = normalize(cross(helper, normal));
    let bitangent = cross(normal, tangent);
    normalize(add(
        add(scale(tangent, x), scale(bitangent, y)),
        scale(normal, z),
    ))
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: [f32; 3], factor: f32) -> [f32; 3] {
    [a[0] * factor, a[1] * factor, a[2] * factor]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(value: [f32; 3]) -> [f32; 3] {
    let length = (value[0] * value[0] + value[1] * value[1] + value[2] * value[2]).sqrt();
    [value[0] / length, value[1] / length, value[2] / length]
}

/// The blocker's corners: its two triangles share the edge from A to B.
const EDGE_A: [f32; 3] = [-1.0, -1.0, 0.0];
const EDGE_B: [f32; 3] = [-1.75, -1.0, -1.75];
const EDGE_C: [f32; 3] = [1.25, 1.5, -1.5];
/// A fourth corner across the shared edge from C, so the two triangles form a
/// continuous sheet. A watertight ray query hits a sheet at its inner edge.
const SHEET_D: [f32; 3] = [-4.0, -4.5, -0.25];
/// A fourth corner on C's side of the edge, so the edge is a fold's silhouette.
/// A ray within float rounding of it may meet both triangles or neither, and a
/// watertight ray query may report either.
const FOLD_D: [f32; 3] = [0.75, 1.5, -1.25];

/// A ray that meets the shared edge at t = 1 and a quarter of its length. In
/// exact arithmetic it passes inside both triangles of the fold, by 1e-9.
fn shared_edge_ray() -> ProbeRay {
    let direction = [0.423_044_5_f32, 0.093_039_52, -0.901_319_56];
    let point = add(EDGE_A, scale(sub(EDGE_B, EDGE_A), 0.25));
    let origin = sub(point, direction);
    ProbeRay {
        origin: [origin[0], origin[1], origin[2], 1e30],
        direction: [direction[0], direction[1], direction[2], 0.0],
    }
}

/// A floor and two triangles that share an edge.
fn shared_edge_scene(d: [f32; 3]) -> (Scene, Page) {
    let floor = Mesh {
        name: "floor".to_owned(),
        positions: vec![
            [-1.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [-1.0, 0.0, -1.0],
            [1.0, 0.0, -1.0],
        ],
        normals: vec![[0.0, 1.0, 0.0]; 4],
        light_uvs: vec![[0.0, 1.0], [1.0, 1.0], [0.0, 0.0], [1.0, 0.0]],
        material_uvs: Vec::new(),
        indices: vec![0, 1, 3, 0, 3, 2],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    };
    let blocker = Mesh {
        name: "blocker".to_owned(),
        positions: vec![EDGE_A, EDGE_B, EDGE_C, d],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 1, 2, 1, 0, 3],
        material: 0,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    let scene = Scene {
        meshes: vec![floor, blocker],
        materials: vec![Material {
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
        }],
        images: Vec::new(),
        triangle_count: 4,
    };
    let page = Page {
        name: "edge".to_owned(),
        width: 8,
        height: 8,
        uv_set: 1,
        sampled_sizes: Vec::new(),
        targets: vec!["floor".to_owned()],
        blockers: vec!["blocker".to_owned()],
        no_shadow_cast: Vec::new(),
        light_groups: Vec::new(),
        placement: None,
        filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        chart_margin_texels: Default::default(),
    };
    (scene, page)
}

fn shared_edge_bake(page: Page) -> BakeDescription {
    BakeDescription {
        schema_version: tandoor_core::bake::SCHEMA_VERSION,
        scene: SceneRef {
            file: "synthetic.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: vec![page],
        lights: vec![Light {
            name: "key".to_owned(),
            kind: LightKind::Point,
            group: Some("bake".to_owned()),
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
        }],
        groups: vec![LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::DirectIndirect,
        }],
        direction: None,
        settings: Settings::default(),
        sources: BTreeMap::new(),

        materials: BTreeMap::new(),
    }
}

#[test]
fn the_hardware_and_software_paths_agree_on_a_shared_edge() {
    let (scene, page) = shared_edge_scene(SHEET_D);
    let bake = shared_edge_bake(page.clone());
    let raster = rasterise(&scene, &page).expect("raster");
    assert_eq!(raster.texels.len(), 64);
    let lights = bake.lights_for_page(&page).expect("page lights");

    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(true) else {
        tandoor_gpu::skip_without_ray_query_device(
            "the shared-edge comparison: no adapter with experimental ray queries is available",
        );
        return;
    };
    let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
    let inputs = TraceInputs {
        uploaded: Some(&uploaded),
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: page.name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };

    let (a, b, c) = (EDGE_A, EDGE_B, EDGE_C);

    // A ray into the first blocker triangle's interior, where the hit is unique.
    let centroid = [
        (a[0] + b[0] + c[0]) / 3.0,
        (a[1] + b[1] + c[1]) / 3.0,
        (a[2] + b[2] + c[2]) / 3.0,
    ];
    let normal = normalize(cross(sub(b, a), sub(c, a)));
    let interior_origin = add(centroid, normal);
    let interior_direction = scale(normal, -1.0);

    let rays = vec![
        shared_edge_ray(),
        ProbeRay {
            origin: [
                interior_origin[0],
                interior_origin[1],
                interior_origin[2],
                1e30,
            ],
            direction: [
                interior_direction[0],
                interior_direction[1],
                interior_direction[2],
                0.0,
            ],
        },
        ProbeRay {
            origin: [10.0, 10.0, 10.0, 1e30],
            direction: [0.0, 1.0, 0.0, 0.0],
        },
    ];

    let hardware =
        probe_ray_hits(&device, &queue, &inputs, false, SHADOW_CULL, &rays).expect("hardware hits");
    let software =
        probe_ray_hits(&device, &queue, &inputs, true, SHADOW_CULL, &rays).expect("software hits");

    // The shared edge is blocked on both paths. Either triangle may claim it.
    assert_ne!(
        hardware[0].triangle,
        u32::MAX,
        "the hardware path must report the shared edge"
    );
    assert_ne!(
        software[0].triangle,
        u32::MAX,
        "the software path must report the shared edge"
    );
    assert!(
        (2..=3).contains(&hardware[0].triangle),
        "the hardware hit triangle is {}",
        hardware[0].triangle
    );
    assert!(
        (2..=3).contains(&software[0].triangle),
        "the software hit triangle is {}",
        software[0].triangle
    );

    // The interior hit is unique, so both paths must name the same triangle.
    assert_eq!(hardware[1].triangle, 2, "the hardware interior triangle");
    assert_eq!(software[1].triangle, 2, "the software interior triangle");
    assert_eq!(
        hardware[1].front_face, software[1].front_face,
        "the interior front face"
    );
    for axis in 0..2 {
        let difference = (hardware[1].bary[axis] - software[1].bary[axis]).abs();
        assert!(
            difference <= 1e-3,
            "the interior barycentric {axis} differs by {difference}"
        );
    }

    // A ray that meets nothing misses on both paths.
    assert_eq!(hardware[2].triangle, u32::MAX, "the hardware miss");
    assert_eq!(software[2].triangle, u32::MAX, "the software miss");
}

/// Probe many identical copies of one ray through the chosen ray-query kind
/// on the demo fixture. Return the software hit for the ray and the hardware
/// hits of one dispatch, or `None` when no ray-query adapter exists.
fn probe_demo_copies(
    kind: ProbeRayKind,
    cull_mask: u32,
    excluded_triangle: Option<u32>,
    ray: ProbeRay,
    copies: usize,
) -> Option<(ProbeHit, Vec<ProbeHit>)> {
    let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
    let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
    let mut page = bake.pages[0].clone();
    page.width = 256;
    page.height = 256;
    let raster = rasterise(&scene, &page).expect("raster");
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(true) else {
        tandoor_gpu::skip_without_ray_query_device(
            "the long-dispatch hit check: no adapter with experimental ray queries is available",
        );
        return None;
    };
    let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
    let lights = bake.lights_for_page(&bake.pages[0]).expect("page lights");
    let hardware_inputs = TraceInputs {
        uploaded: Some(&uploaded),
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: page.name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let software_inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: page.name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let rays = vec![ray; copies];
    let hardware = probe_ray_hits_kind(
        &device,
        &queue,
        &hardware_inputs,
        false,
        cull_mask,
        kind,
        excluded_triangle,
        &rays,
    )
    .expect("hardware hits");
    let software = probe_ray_hits_kind(
        &device,
        &queue,
        &software_inputs,
        true,
        cull_mask,
        kind,
        excluded_triangle,
        &rays[..1],
    )
    .expect("software hit");
    Some((software[0], hardware))
}

/// Require every hardware hit of an identical ray to equal the software hit.
fn assert_every_ray_hits(software: &ProbeHit, hardware: &[ProbeHit], label: &str) {
    let expected = software.triangle;
    assert_ne!(expected, u32::MAX, "{label}: the software ray must hit");
    let missed = hardware
        .iter()
        .filter(|hit| hit.triangle == u32::MAX)
        .count();
    assert_eq!(
        missed,
        0,
        "{label}: the long hardware dispatch missed {missed} of {} rays",
        hardware.len()
    );
    let wrong = hardware
        .iter()
        .filter(|hit| hit.triangle != expected)
        .count();
    assert_eq!(
        wrong, 0,
        "{label}: {wrong} rays took a triangle other than {expected}"
    );
    let reference = hardware[0];
    assert!(
        hardware.iter().all(|hit| {
            hit.triangle == reference.triangle
                && hit.front_face == reference.front_face
                && hit.bary[0].to_bits() == reference.bary[0].to_bits()
                && hit.bary[1].to_bits() == reference.bary[1].to_bits()
        }),
        "{label}: the identical rays must return identical hits"
    );
}

/// A long dispatch of one ray from the copper kettle to the floor near a
/// shared triangle edge must return that floor hit on every lane. A hardware
/// miss confirms through the deterministic hierarchy, so no lane drops it.
#[test]
fn a_long_hardware_dispatch_keeps_every_near_edge_hit() {
    // The ray targets the demo fixture's floor about a millimetre from a
    // shared triangle edge.
    let ray = ProbeRay {
        origin: [1.9687872, 0.33348238, -0.5016208, 1e30],
        direction: [-0.83523786, -0.5416084, 0.09506888, 0.0],
    };
    let Some((software, hardware)) =
        probe_demo_copies(ProbeRayKind::Primary, GATHER_CULL, None, ray, 262_144)
    else {
        return;
    };
    assert_every_ray_hits(&software, &hardware, "primary near-edge hit");
}

/// A path continuation ray that meets the floor near a shared triangle edge
/// must keep that hit in a long hardware dispatch. A hardware miss confirms
/// through the deterministic hierarchy, so no lane drops it.
#[test]
fn a_long_hardware_dispatch_keeps_every_near_edge_path_hit() {
    // The same near-edge floor ray as the primary hit check, traced through
    // the path query with the gather cull mask.
    let ray = ProbeRay {
        origin: [1.9687872, 0.33348238, -0.5016208, 1e30],
        direction: [-0.83523786, -0.5416084, 0.09506888, 0.0],
    };
    let Some((software, hardware)) =
        probe_demo_copies(ProbeRayKind::Path, GATHER_CULL, None, ray, 262_144)
    else {
        return;
    };
    assert_every_ray_hits(&software, &hardware, "path near-edge hit");
}

/// A shadow ray that leaves a candlestick texel and meets the adjacent
/// triangle at nearly zero distance must keep that hit when the hardware
/// reports no intersection. The deterministic hierarchy returns the hit on
/// every lane of a long dispatch.
#[test]
fn a_shadow_ray_at_a_surface_keeps_the_deterministic_hit() {
    // The ray starts on a candlestick texel of the demo fixture and heads
    // toward a room light.
    let ray = ProbeRay {
        origin: [0.12639862, 0.80137753, 0.17424506, 1e30],
        direction: [-0.04413901, 0.24396233, -0.96877974, 0.0],
    };
    let Some((software, hardware)) =
        probe_demo_copies(ProbeRayKind::Shadow, SHADOW_CULL, None, ray, 262_144)
    else {
        return;
    };
    assert_every_ray_hits(&software, &hardware, "shadow surface hit");
}

/// A path ray that first meets the excluded triangle near a shared edge must
/// skip it and keep the hit on the floor behind it on every lane of a long
/// dispatch.
#[test]
fn a_path_ray_skips_its_excluded_triangle_in_a_long_dispatch() {
    let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
    let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
    let direction = [-0.83523786_f32, -0.5416084, 0.09506888];
    let floor_index = scene
        .meshes
        .iter()
        .position(|mesh| mesh.name == "floor")
        .expect("floor");
    let floor = scene.meshes[floor_index].clone();
    let mut behind = floor.clone();
    behind.name = "floor-behind".to_owned();
    behind.target = false;
    for position in &mut behind.positions {
        for axis in 0..3 {
            position[axis] += direction[axis] * 0.01;
        }
    }
    let copy_start = scene.triangle_count as u32;
    let mut scene = scene;
    scene.meshes.push(behind);
    scene.triangle_count += (floor.indices.len() / 3) as u64;
    let mut page = bake.pages[0].clone();
    page.width = 256;
    page.height = 256;
    let raster = rasterise(&scene, &page).expect("raster");
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(true) else {
        tandoor_gpu::skip_without_ray_query_device(
            "the excluded path walk check: no adapter with experimental ray queries is available",
        );
        return;
    };
    let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
    let lights = bake.lights_for_page(&page).expect("page lights");
    let inputs = TraceInputs {
        uploaded: Some(&uploaded),
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: page.name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let software_inputs = TraceInputs {
        uploaded: None,
        ..inputs
    };
    let ray = ProbeRay {
        origin: [1.9687872, 0.33348238, -0.5016208, 1e30],
        direction: [direction[0], direction[1], direction[2], 0.0],
    };
    let front = probe_ray_hits_kind(
        &device,
        &queue,
        &software_inputs,
        true,
        GATHER_CULL,
        ProbeRayKind::Path,
        None,
        &[ray],
    )
    .expect("software front hit")[0]
        .triangle;
    assert!(
        front < copy_start,
        "the front hit {front} must lie on the floor"
    );
    let excluded = Some(front);
    let software = probe_ray_hits_kind(
        &device,
        &queue,
        &software_inputs,
        true,
        GATHER_CULL,
        ProbeRayKind::Path,
        excluded,
        &[ray],
    )
    .expect("software behind hit")[0];
    assert!(
        software.triangle >= copy_start && software.triangle != u32::MAX,
        "the excluded ray must reach the floor behind, not {}",
        software.triangle
    );
    let rays = vec![ray; 262_144];
    let hardware = probe_ray_hits_kind(
        &device,
        &queue,
        &inputs,
        false,
        GATHER_CULL,
        ProbeRayKind::Path,
        excluded,
        &rays,
    )
    .expect("hardware behind hits");
    assert_every_ray_hits(&software, &hardware, "excluded path walk");
}

/// The software path accepts a ray within its barycentric tolerance of an
/// edge, so a ray on a fold's silhouette is blocked there.
#[test]
fn the_software_path_blocks_a_ray_on_a_fold() {
    let (scene, page) = shared_edge_scene(FOLD_D);
    let bake = shared_edge_bake(page.clone());
    let raster = rasterise(&scene, &page).expect("raster");
    let lights = bake.lights_for_page(&page).expect("page lights");
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(false) else {
        tandoor_gpu::skip_without_adapter("the fold: no GPU adapter is available");
        return;
    };
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: page.name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let hits = probe_ray_hits(
        &device,
        &queue,
        &inputs,
        true,
        SHADOW_CULL,
        &[shared_edge_ray()],
    )
    .expect("software hits");
    assert!(
        (2..=3).contains(&hits[0].triangle),
        "the software hit triangle is {}",
        hits[0].triangle
    );
}

/// A ray passing about a micrometre from a sharp shared edge of two adjacent
/// triangles must take the deterministic path, even when the barycentric
/// margin is above the old edge threshold. Thin triangles put the same edge
/// distance on a larger barycentric weight, so the guard is world-space.
#[test]
fn a_ray_near_a_sharp_shared_edge_takes_the_deterministic_path() {
    let (mut scene, page) = shared_edge_scene(SHEET_D);
    for position in &mut scene.meshes[0].positions {
        position[1] = -100.0;
    }
    // The sharp rim of a small fitting: a cap triangle and a thin side
    // triangle sharing the edge b-c, with the ray passing about 1 um from it.
    let a = [5.4434934_f32, 3.35715, -1.243717];
    let b = [5.514922_f32, 3.3502076, -1.3423337];
    let c = [5.5274935_f32, 3.35715, -1.243717];
    let d = [5.514922_f32, 3.3622074, -1.3423337];
    scene.meshes[1].positions = vec![c, b, a, d];
    scene.meshes[1].indices = vec![1, 2, 0, 0, 1, 3];

    let bake = shared_edge_bake(page.clone());
    let raster = rasterise(&scene, &page).expect("raster");
    let lights = bake.lights_for_page(&page).expect("page lights");
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(true) else {
        tandoor_gpu::skip_without_ray_query_device(
            "the near-edge comparison: no adapter with experimental ray queries is available",
        );
        return;
    };
    let origin = [-0.06602068_f32, -0.000010254264, -2.0287545];
    let direction = [0.8514417_f32, 0.51103544, 0.117855035];
    let rays = vec![ProbeRay {
        origin: [origin[0], origin[1], origin[2], 1e30],
        direction: [direction[0], direction[1], direction[2], 0.0],
    }];
    let software_inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: page.name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let software = probe_ray_hits(&device, &queue, &software_inputs, true, GATHER_CULL, &rays)
        .expect("software hits");
    assert!(matches!(software[0].triangle, 2 | 3));
    for attempt in 0..4 {
        let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
        let hardware_inputs = TraceInputs {
            uploaded: Some(&uploaded),
            scene: &scene,
            raster: &raster,
            bake: &bake,
            page_name: page.name.as_str(),
            lights: &lights,
            direction: None,
            footprint_distance: false,
            rows: None,
        };
        let hardware = probe_ray_hits(&device, &queue, &hardware_inputs, false, GATHER_CULL, &rays)
            .expect("hardware hits");
        assert_eq!(
            hardware[0].triangle, software[0].triangle,
            "attempt {attempt}: hardware committed triangle {} instead of the deterministic {}",
            hardware[0].triangle, software[0].triangle
        );
    }
}

/// A short hit near the edge of large triangles can sit inside the old
/// barycentric guard while its world-space edge distance is beyond the
/// distance-scaled guard. Both guards must route it to the software hierarchy.
#[test]
fn a_short_hit_near_a_large_triangle_edge_takes_the_deterministic_path() {
    let (mut scene, page) = shared_edge_scene(SHEET_D);
    for position in &mut scene.meshes[0].positions {
        position[1] = -100.0;
    }
    let c = [0.0_f32, 0.0, 0.0];
    let b = [20.0_f32, 0.0, 0.0];
    let a = [10.0_f32, -8.0, 0.0];
    let d = [10.0_f32, 0.0, 8.0];
    scene.meshes[1].positions = vec![c, b, a, d];
    scene.meshes[1].indices = vec![0, 1, 2, 1, 0, 3];

    let bake = shared_edge_bake(page.clone());
    let raster = rasterise(&scene, &page).expect("raster");
    let lights = bake.lights_for_page(&page).expect("page lights");
    let Ok((_adapter, device, queue)) = tandoor_gpu::open_device(true) else {
        tandoor_gpu::skip_without_ray_query_device(
            "the large-triangle near-edge comparison: no adapter with experimental ray queries is available",
        );
        return;
    };

    // A 30 micrometre offset is a barycentric weight of 3.75e-6 on the 8 m
    // altitude, inside the old guard, while the short hit distance makes the
    // world-space guard one micrometre.
    let offset = 3e-5_f32;
    let direction = normalize([0.0, 1.0, 1.0]);
    let origin = [10.0_f32, -0.2, -0.2 + offset];
    let rays = vec![ProbeRay {
        origin: [origin[0], origin[1], origin[2], 1e30],
        direction: [direction[0], direction[1], direction[2], 0.0],
    }];
    let software_inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: page.name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let software = probe_ray_hits(&device, &queue, &software_inputs, true, GATHER_CULL, &rays)
        .expect("software hits");
    assert!(
        matches!(software[0].triangle, 2 | 3),
        "software triangle {}",
        software[0].triangle
    );
    // Prove the hit lies in the old-guard-only region: the barycentric weight
    // is inside the old guard, while the world edge distance is beyond the
    // distance-scaled guard for its short hit distance.
    let hit_bary = [
        1.0 - software[0].bary[0] - software[0].bary[1],
        software[0].bary[0],
        software[0].bary[1],
    ];
    let hit_triangle = match software[0].triangle {
        2 => [c, b, a],
        3 => [b, c, d],
        other => panic!("unexpected triangle {other}"),
    };
    let hit_point = add(
        add(
            scale(hit_triangle[0], hit_bary[0]),
            scale(hit_triangle[1], hit_bary[1]),
        ),
        scale(hit_triangle[2], hit_bary[2]),
    );
    let hit_distance = length(sub(hit_point, origin));
    let bary_smallest = hit_bary[0].min(hit_bary[1]).min(hit_bary[2]);
    assert!(
        bary_smallest.abs() < 1e-5,
        "the old barycentric guard must trigger: {bary_smallest}"
    );
    let edge_a = sub(hit_triangle[1], hit_triangle[0]);
    let edge_b = sub(hit_triangle[2], hit_triangle[0]);
    let double_area = length(cross(edge_a, edge_b));
    let edge_distance = [
        bary_smallest.abs() * double_area / length(sub(hit_triangle[2], hit_triangle[1])),
        hit_bary[1].abs() * double_area / length(sub(hit_triangle[0], hit_triangle[2])),
        hit_bary[2].abs() * double_area / length(sub(hit_triangle[1], hit_triangle[0])),
    ]
    .into_iter()
    .fold(f32::INFINITY, f32::min);
    assert!(
        hit_distance < 1.0 && edge_distance > 1e-5,
        "the world-space guard must not trigger: distance {hit_distance}, edge {edge_distance}"
    );
    for attempt in 0..4 {
        let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
        let hardware_inputs = TraceInputs {
            uploaded: Some(&uploaded),
            scene: &scene,
            raster: &raster,
            bake: &bake,
            page_name: page.name.as_str(),
            lights: &lights,
            direction: None,
            footprint_distance: false,
            rows: None,
        };
        let hardware = probe_ray_hits(&device, &queue, &hardware_inputs, false, GATHER_CULL, &rays)
            .expect("hardware hits");
        assert_eq!(
            hardware[0].triangle, software[0].triangle,
            "attempt {attempt}: hardware committed triangle {} instead of deterministic {}",
            hardware[0].triangle, software[0].triangle
        );
    }
}

#[test]
fn the_hit_comparison_enforces_its_bounds() {
    let triangles = vec![flat_triangle(0.0, 0), flat_triangle(0.0, 1)];
    let rays = vec![ProbeRay {
        origin: [0.0, 0.0, 5.0, 1e30],
        direction: [0.0, 0.0, -1.0, 0.0],
    }];
    let bound = bary_epsilon(&triangles);
    assert!((bound - 1e-5).abs() < 1e-9, "unit edges give {bound}");

    let base = ProbeHit {
        triangle: 0,
        front_face: 1,
        bary: [0.25, 0.25],
        ..Default::default()
    };
    // A barycentric shift inside the bound keeps the point within 1e-4 m.
    let inside = ProbeHit {
        triangle: 0,
        front_face: 1,
        bary: [0.25 + bound * 0.5, 0.25],
        ..Default::default()
    };
    assert!(compare_hits(0xff, &rays, &triangles, &[base], &[inside]).is_ok());

    // A shift outside the bound fails on the barycentric bound, even though its
    // point is still within 1e-4 m for a unit edge.
    let outside = ProbeHit {
        triangle: 0,
        front_face: 1,
        bary: [0.25 + bound * 2.0, 0.25],
        ..Default::default()
    };
    let error = compare_hits(0xff, &rays, &triangles, &[base], &[outside])
        .expect_err("a barycentric shift above the bound");
    assert!(error.contains("barycentric"), "{error}");

    // A shift large enough to leave the point epsilon fails on the point.
    let far_bary = ProbeHit {
        triangle: 0,
        front_face: 1,
        bary: [0.25 + 2e-4, 0.25],
        ..Default::default()
    };
    let error = compare_hits(0xff, &rays, &triangles, &[base], &[far_bary])
        .expect_err("a barycentric shift that moves the point past the epsilon");
    assert!(error.contains("hit points differ"), "{error}");

    // The same point through two triangles: 0.9e-4 m passes as a tie,
    // 1.1e-4 m fails.
    let near = vec![flat_triangle(0.0, 0), flat_triangle(0.9e-4, 1)];
    let other = ProbeHit {
        triangle: 1,
        front_face: 1,
        bary: [0.25, 0.25],
        ..Default::default()
    };
    let ties = compare_hits(0xff, &rays, &near, &[base], &[other]).expect("a tie at 0.9e-4 m");
    assert_eq!(ties.len(), 1);
    let far = vec![flat_triangle(0.0, 0), flat_triangle(1.1e-4, 1)];
    let error = compare_hits(0xff, &rays, &far, &[base], &[other])
        .expect_err("a point difference above the epsilon");
    assert!(error.contains("hit points differ"), "{error}");
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn flat_triangle(z: f32, mesh: u32) -> Triangle {
    Triangle {
        positions: [[0.0, 0.0, z], [1.0, 0.0, z], [0.0, 1.0, z]],
        normals: [[0.0, 0.0, -1.0]; 3],
        uvs: [[0.0, 0.0]; 3],
        material: 0,
        mesh,
        group: 0,
    }
}

/// A different triangle at a different hit point must fail, so the tie rule
/// cannot hide a real traversal or intersection error.
#[test]
fn the_hit_comparison_refuses_a_different_point() {
    let triangles = vec![flat_triangle(0.0, 0), flat_triangle(1.0, 1)];
    let rays = vec![ProbeRay {
        origin: [0.0, 0.0, 5.0, 1e30],
        direction: [0.0, 0.0, -1.0, 0.0],
    }];
    let hardware = vec![ProbeHit {
        triangle: 0,
        front_face: 1,
        bary: [0.25, 0.25],
        ..Default::default()
    }];
    let other_triangle = vec![ProbeHit {
        triangle: 1,
        front_face: 1,
        bary: [0.25, 0.25],
        ..Default::default()
    }];
    let error = compare_hits(0xff, &rays, &triangles, &hardware, &other_triangle)
        .expect_err("a hit one metre away is not a tie");
    assert!(error.contains("hit points differ"), "{error}");

    // The same triangle at a different barycentric point also fails.
    let shifted = vec![ProbeHit {
        triangle: 0,
        front_face: 1,
        bary: [0.5, 0.25],
        ..Default::default()
    }];
    assert!(
        compare_hits(0xff, &rays, &triangles, &hardware, &shifted).is_err(),
        "a shifted barycentric must fail"
    );

    // A miss on one side only fails.
    let missed = vec![ProbeHit {
        triangle: u32::MAX,
        front_face: 0,
        bary: [0.0, 0.0],
        ..Default::default()
    }];
    assert!(compare_hits(0xff, &rays, &triangles, &hardware, &missed).is_err());
}

fn length(a: [f32; 3]) -> f32 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
