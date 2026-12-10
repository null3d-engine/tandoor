//! Compare the hardware ray-query hits with the software hierarchy traversal.
//!
//! The test traces the same sample of rays through both paths of the production
//! kernel and requires the same triangle and barycentrics. It skips when the
//! machine has no adapter with ray queries, because the hardware path is one
//! side of the comparison; the software path itself needs no ray-query feature.

use std::path::PathBuf;

use tandoor_core::bake::BakeDescription;
use tandoor_core::raster::rasterise;
use tandoor_core::scene::Scene;
use tandoor_gpu::{ProbeHit, ProbeRay, TraceInputs, probe_ray_hits};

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
        lights: &lights,
    };
    let software_inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        lights: &lights,
    };

    let rays = sample_rays(&raster);
    assert_eq!(rays.len(), RAYS);

    for cull_mask in [GATHER_CULL, SHADOW_CULL] {
        let hardware = probe_ray_hits(&device, &queue, &hardware_inputs, false, cull_mask, &rays)
            .expect("hardware hits");
        let software = probe_ray_hits(&device, &queue, &software_inputs, true, cull_mask, &rays)
            .expect("software hits");
        assert_hits_match(cull_mask, &hardware, &software);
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

fn assert_hits_match(cull_mask: u32, hardware: &[ProbeHit], software: &[ProbeHit]) {
    assert_eq!(hardware.len(), RAYS, "one hit record for each ray");
    assert_eq!(software.len(), RAYS, "one hit record for each ray");
    let mut hits = 0;
    for (index, (hardware, software)) in hardware.iter().zip(software).enumerate() {
        assert_eq!(
            hardware.triangle, software.triangle,
            "ray {index} with cull mask {cull_mask:#04x}: triangle"
        );
        assert_eq!(
            hardware.front_face, software.front_face,
            "ray {index} with cull mask {cull_mask:#04x}: front face"
        );
        if hardware.triangle == u32::MAX {
            continue;
        }
        hits += 1;
        for axis in 0..2 {
            let difference = (hardware.bary[axis] - software.bary[axis]).abs();
            assert!(
                difference <= 1e-3,
                "ray {index} with cull mask {cull_mask:#04x}: barycentric {axis} differs by {difference}"
            );
        }
    }
    assert!(hits > 0, "no sample ray hit the scene");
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
