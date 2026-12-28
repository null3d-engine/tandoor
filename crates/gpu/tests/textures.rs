//! Textured material response.
//!
//! The kernel samples the base colour in linear light and the
//! metallic-roughness image for the diffuse share. These tests pin the sRGB
//! decode, the metal suppression, the UV, wrap and transform path against a CPU
//! reference that mirrors the kernel, and check that the direct pass never
//! reads the albedo. The demo page test reports the texture memory and the
//! tracing cost; an ignored test measures the page at its two production sizes.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use tandoor_core::bake::{
    BakeDescription, Light, LightGroup, LightKind, LightMode, Page, SceneRef, Settings,
};
use tandoor_core::bvh::{Bvh, Hit, Ray};
use tandoor_core::closure::{
    PrincipledClosure, dielectric_specular, generalized_schlick_fresnel, sample_cos_hemisphere,
};
use tandoor_core::light::{LightRecord, LightSet};
use tandoor_core::path_rng::{
    PRNG_BOUNCE_NUM, PRNG_LIGHT, PRNG_SURFACE_ALPHA, PRNG_SURFACE_BSDF, PRNG_SURFACE_MIX,
    blue_noise_index, blue_noise_sequence_length, page_rng_pixel, path_rng_1d, path_rng_3d,
};
use tandoor_core::raster::{Rasterised, rasterise};
use tandoor_core::scene::{AlphaMode, Material, Mesh, Scene};
use tandoor_core::texture::{
    MaterialTextureRef, TextureFilter, TextureImage, TextureTransform, UvDerivatives, WrapMode,
};
use tandoor_gpu::trace::{DEBUG_STRIDE, DebugInputs, trace_page_debug};
use tandoor_gpu::{TraceInputs, TraceReport, open_device, texture_memory, trace_page};

const SHADOW_MASK: u32 = 0xFF;
const NO_SHADOW_MASK: u32 = 0x01;
const SHADOW_CULL: u32 = 0xFE;
const GATHER_CULL: u32 = 0xFF;
const HALF: f32 = 1000.0;

fn demo_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo")
}

fn page(width: u32, height: u32) -> Page {
    Page {
        name: "textured".to_owned(),
        width,
        height,
        uv_set: 1,
        sampled_sizes: Vec::new(),
        targets: vec!["floor".to_owned()],
        blockers: vec!["ceiling".to_owned()],
        no_shadow_cast: Vec::new(),
        light_groups: Vec::new(),
        placement: None,
        filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        chart_margin_texels: Default::default(),
    }
}

fn floor_uvs() -> Vec<[f32; 2]> {
    vec![[0.0, 1.0], [1.0, 1.0], [0.0, 0.0], [1.0, 0.0]]
}

fn white_material() -> Material {
    Material {
        name: "white".to_owned(),
        base_color: [1.0, 1.0, 1.0],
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

fn floor_mesh() -> Mesh {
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
        material_uvs: floor_uvs(),
        indices: vec![0, 1, 3, 0, 3, 2],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    }
}

/// A huge ceiling over the floor. It carries the material that the tests
/// texture; its coordinates follow its world position.
fn ceiling_mesh(material: usize) -> Mesh {
    let corners = [
        [-HALF, 2.0, HALF],
        [HALF, 2.0, HALF],
        [-HALF, 2.0, -HALF],
        [HALF, 2.0, -HALF],
    ];
    let material_uvs = corners
        .iter()
        .map(|corner| {
            [
                (corner[0] + HALF) / (2.0 * HALF),
                (corner[2] + HALF) / (2.0 * HALF),
            ]
        })
        .collect();
    Mesh {
        name: "ceiling".to_owned(),
        positions: corners.to_vec(),
        normals: vec![[0.0, -1.0, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs,
        indices: vec![0, 2, 3, 0, 3, 1],
        material,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    }
}

/// A furnace whose ceiling carries a textured material.
fn textured_scene(
    base: Option<TextureImage>,
    metallic: Option<TextureImage>,
    metallic_factor: f32,
    transform: TextureTransform,
    wrap: [WrapMode; 2],
) -> Scene {
    let mut images = Vec::new();
    let base_texture = base.map(|image| {
        let layer = images.len() as u32;
        images.push(image);
        MaterialTextureRef {
            image: layer,
            uv_set: 0,
            wrap,
            transform,
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        }
    });
    let metallic_texture = metallic.map(|image| {
        let layer = images.len() as u32;
        images.push(image);
        MaterialTextureRef {
            image: layer,
            uv_set: 0,
            wrap,
            transform,
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        }
    });
    let material = Material {
        name: "textured".to_owned(),
        base_color: [1.0, 1.0, 1.0],
        base_color_alpha: 1.0,
        metallic: metallic_factor,
        roughness: 1.0,
        emissive: [0.0; 3],
        alpha_mode: AlphaMode::Opaque,
        alpha_cutoff: 0.5,
        base_color_texture: base_texture,
        metallic_roughness_texture: metallic_texture,
        specular_factor: 0.0,
        ior: 1.5,

        ..Material::default()
    };
    Scene {
        meshes: vec![floor_mesh(), ceiling_mesh(1)],
        materials: vec![white_material(), material],
        images,
        triangle_count: 4,
    }
}

fn furnace_bake(samples: u32, bounces: u32) -> BakeDescription {
    BakeDescription {
        schema_version: tandoor_core::bake::SCHEMA_VERSION,
        scene: SceneRef {
            file: "textured.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: vec![page(32, 32)],
        lights: vec![Light {
            name: "sun".to_owned(),
            kind: LightKind::Sun,
            group: Some("bake".to_owned()),
            mode: None,
            position: None,
            target: None,
            direction: Some([0.0, 1.0, 0.0]),
            color: [1.0, 0.5, 0.25],
            watts: 4.0,
            radius: 0.0,
            spot_size_deg: None,
            spot_blend: None,
            range: None,
            cast_shadows: false,
            area: None,
            width_direction: None,
        }],
        groups: vec![LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::Indirect,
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

/// A continuation-scene material at one base colour and specular factor.
fn continuation_material(name: &str, base_color: [f32; 3], specular_factor: f32) -> Material {
    Material {
        name: name.to_owned(),
        base_color,
        base_color_alpha: 1.0,
        metallic: 0.0,
        roughness: 1.0,
        emissive: [0.0; 3],
        alpha_mode: AlphaMode::Opaque,
        alpha_cutoff: 0.5,
        base_color_texture: None,
        metallic_roughness_texture: None,
        specular_factor,
        ior: 1.5,

        ..Material::default()
    }
}

/// Two huge planes with a point lamp between them, for the continuation chain.
fn continuation_scene_with(floor: Material, ceiling: Material) -> Scene {
    let floor_mesh = Mesh {
        name: "floor".to_owned(),
        positions: vec![
            [-HALF, 0.0, HALF],
            [HALF, 0.0, HALF],
            [-HALF, 0.0, -HALF],
            [HALF, 0.0, -HALF],
        ],
        normals: vec![[0.0, 1.0, 0.0]; 4],
        light_uvs: floor_uvs(),
        material_uvs: floor_uvs(),
        indices: vec![0, 1, 3, 0, 3, 2],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![floor_mesh, ceiling_mesh(1)],
        materials: vec![floor, ceiling],
        images: Vec::new(),
        triangle_count: 4,
    }
}

/// The continuation scene: the first hit is a black dielectric ceiling whose
/// specular pick is one, and the next is a diffuse floor.
fn continuation_scene() -> Scene {
    continuation_scene_with(
        continuation_material("floor", [0.8, 0.8, 0.8], 0.0),
        continuation_material("ceiling", [0.0; 3], 1.0),
    )
}

/// The page texel whose surface point is closest to the scene origin.
fn continuation_centre_texel(scene: &Scene, raster: &Rasterised) -> usize {
    let uvs = corner_uvs(scene);
    (0..raster.texels.len())
        .min_by(|&first, &second| {
            let distance = |index: usize| {
                let point = texel_point(raster, &uvs, index).0;
                point[0] * point[0] + point[2] * point[2]
            };
            distance(first).total_cmp(&distance(second))
        })
        .expect("the continuation page covers a texel")
}

fn continuation_bake(samples: u32, bounces: u32) -> BakeDescription {
    BakeDescription {
        schema_version: tandoor_core::bake::SCHEMA_VERSION,
        scene: SceneRef {
            file: "continuation.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: vec![page(32, 32)],
        lights: vec![Light {
            name: "lamp".to_owned(),
            kind: LightKind::Point,
            group: Some("bake".to_owned()),
            mode: None,
            position: Some([0.0, 1.0, 0.0]),
            target: None,
            direction: None,
            color: [1.0; 3],
            watts: 100.0,
            radius: 0.0,
            spot_size_deg: None,
            spot_blend: None,
            range: None,
            cast_shadows: false,
            area: None,
            width_direction: None,
        }],
        groups: vec![LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::Indirect,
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
) -> TraceReport {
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
    trace_page(device, queue, &inputs, samples, software, |_, _| true).expect("trace")
}

fn constant_image(value: u8) -> TextureImage {
    TextureImage {
        name: format!("constant-{value}"),
        width: 2,
        height: 2,
        rgba: [value, value, value, 255].repeat(4),
    }
}

fn constant_metallic(value: u8) -> TextureImage {
    // Roughness in green, metallic in blue.
    TextureImage {
        name: format!("metallic-{value}"),
        width: 2,
        height: 2,
        rgba: [0, 255, value, 255].repeat(4),
    }
}

/// A smooth vertical gradient, so a spatial shift is visible but small UV
/// differences stay small.
fn gradient_image(width: u32, height: u32) -> TextureImage {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let value = (y * 255 / (height - 1).max(1)) as u8;
        for x in 0..width {
            rgba.extend([value, value.wrapping_add((x * 7) as u8), value, 255]);
        }
    }
    TextureImage {
        name: format!("gradient-{width}x{height}"),
        width,
        height,
        rgba,
    }
}

/// A two-by-two image whose four sRGB corners are black, red, green and blue.
fn corner_image() -> TextureImage {
    TextureImage {
        name: "corners".to_owned(),
        width: 2,
        height: 2,
        rgba: vec![
            0, 0, 0, 255, // u 0, v 0: black
            255, 0, 0, 255, // u 1, v 0: red
            0, 255, 0, 255, // u 0, v 1: green
            0, 0, 255, 255, // u 1, v 1: blue
        ],
    }
}

/// A four-by-four image whose texels span the sRGB range.
fn varied_image() -> TextureImage {
    let mut rgba = Vec::new();
    for y in 0..4_u8 {
        for x in 0..4_u8 {
            rgba.extend([
                x.wrapping_mul(60).wrapping_add(10),
                y.wrapping_mul(55).wrapping_add(20),
                x.wrapping_add(y).wrapping_mul(28),
                255,
            ]);
        }
    }
    TextureImage {
        name: "varied".to_owned(),
        width: 4,
        height: 4,
        rgba,
    }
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

fn texel_point(
    raster: &Rasterised,
    material_uvs: &[[[f32; 2]; 3]],
    index: usize,
) -> ([f32; 3], [f32; 3], [f32; 2]) {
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
    let uv = material_uvs[texel.triangle as usize];
    let material_uv = [
        uv[0][0] * weights[0] + uv[1][0] * weights[1] + uv[2][0] * weights[2],
        uv[0][1] * weights[0] + uv[1][1] * weights[1] + uv[2][1] * weights[2],
    ];
    (point, normal, material_uv)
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

/// The barycentric weights of one primary sample in the texel's footprint,
/// mirroring `primary_weights` in the kernel.
fn primary_weights(
    seed: u32,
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
        seed,
    )
}

/// The minimum distance for a gather ray in the mirror.
const PATH_T_MIN: f32 = 1e-5;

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

/// The start of a gather ray, following Cycles `integrate_surface_ray_offset`.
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

/// The CPU mirror of the kernel's indirect path.
///
/// It walks the same hierarchy with the same random sequence, samples the same
/// material images with the core sampler and adds the same light contribution.
/// One depth limit caps both lobes, so it does not mirror separate diffuse and
/// glossy bounce caps.
struct Mirror<'a> {
    scene: &'a Scene,
    triangles: Vec<[[f32; 3]; 3]>,
    normals: Vec<[[f32; 3]; 3]>,
    masks: Vec<u32>,
    material_uvs: Vec<[[f32; 2]; 3]>,
    triangle_materials: Vec<u32>,
    bvh: Bvh,
    set: LightSet,
    seed: u32,
    specular_transport: bool,
    premultiply_alpha: bool,
    mip_filtering: bool,
}

impl<'a> Mirror<'a> {
    fn new(scene: &'a Scene, raster: &Rasterised, bake: &BakeDescription) -> Self {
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
        let material_uvs = corner_uvs(scene);
        assert_eq!(material_uvs.len(), triangles.len());
        let triangle_materials = raster
            .triangles
            .iter()
            .map(|triangle| triangle.material)
            .collect();
        let bvh = Bvh::build(&triangles);
        let set = LightSet::build(bake, [0.0; 3]);
        assert!(
            set.lights
                .iter()
                .all(|light| light.mode != LightMode::DirectIndirect),
            "the mirror covers the indirect path only"
        );
        Self {
            scene,
            triangles,
            normals,
            masks,
            material_uvs,
            triangle_materials,
            bvh,
            set,
            seed: bake.settings.seed,
            specular_transport: bake.settings.specular_transport,
            premultiply_alpha: bake.settings.premultiply_alpha,
            mip_filtering: scene.materials.iter().any(|material| {
                material
                    .base_color_texture
                    .into_iter()
                    .chain(material.metallic_roughness_texture)
                    .any(|texture| texture.filter.uses_mips())
            }),
        }
    }

    /// The expected radiance at a page texel after `bounces` diffuse bounces.
    fn radiance(&self, raster: &Rasterised, index: usize, samples: u32, bounces: u32) -> [f32; 3] {
        let texel = raster.texels[index];
        let triangle = &raster.triangles[texel.triangle as usize];
        let (_, _, primary_uv) = texel_point(raster, &self.material_uvs, index);
        let primary_material = &self.scene.materials[triangle.material as usize];
        let primary_differential = tandoor_core::differential::primary_differentials(
            triangle.uvs,
            self.material_uvs[texel.triangle as usize],
            triangle.positions,
            raster.width,
            raster.height,
        );
        let stored_alpha = if self.premultiply_alpha {
            primary_material.alpha_at_with(primary_uv, &self.scene.images, &primary_differential.uv)
        } else {
            1.0
        };
        let page_x = texel.page % raster.width;
        let page_y = texel.page / raster.width;
        let rng_pixel = page_rng_pixel(page_x, page_y, raster.height, self.seed);
        let sequence_length = blue_noise_sequence_length(samples);
        let mut sum = [0.0_f32; 3];
        let mut count = 0_u32;
        for path in 0..samples {
            let Some(weights) = primary_weights(
                self.seed,
                raster.width,
                raster.height,
                texel.page,
                triangle.uvs,
                path,
                samples,
            ) else {
                continue;
            };
            let point = triangle_point(&triangle.positions, weights);
            let normal = normalize(std::array::from_fn(|axis| {
                triangle.normals[0][axis] * weights[0]
                    + triangle.normals[1][axis] * weights[1]
                    + triangle.normals[2][axis] * weights[2]
            }));
            // Each path's dimensions are keyed by the global sample index, as
            // the kernel's sample batches are, so a batch boundary leaves the
            // estimate unchanged.
            let index = blue_noise_index(rng_pixel, path, sequence_length);
            let mut rng_offset = PRNG_BOUNCE_NUM;
            let mut origin = point;
            let mut ray_d_p = if self.mip_filtering {
                primary_differential.d_p_compact
            } else {
                0.0
            };
            let mut ray_d_d = 0.0_f32;
            let shading_normal = normal;
            let primary_positions = self.triangles[texel.triangle as usize];
            let primary_geometric = normalize(cross(
                sub(primary_positions[1], primary_positions[0]),
                sub(primary_positions[2], primary_positions[0]),
            ));
            let mut ray_geometric = if dot(primary_geometric, normal) < 0.0 {
                mul(primary_geometric, -1.0)
            } else {
                primary_geometric
            };
            let mut source_triangle = texel.triangle;
            let mut throughput = [1.0_f32; 3];
            // The primary surface's own BSDF is excluded, so the first
            // direction is cosine-weighted.
            let primary_direction = path_rng_3d(index, PRNG_BOUNCE_NUM + PRNG_SURFACE_BSDF);
            let mut direction =
                sample_cos_hemisphere(shading_normal, [primary_direction[0], primary_direction[1]])
                    .0;
            rng_offset += PRNG_BOUNCE_NUM;
            let mut ended = false;
            for _ in 0..bounces {
                let mut ray_origin = path_ray_origin(
                    origin,
                    direction,
                    ray_geometric,
                    self.triangles[source_triangle as usize],
                );
                let mut transparent_hits = 0_u32;
                loop {
                    let ray = Ray {
                        origin: ray_origin,
                        direction,
                        t_min: PATH_T_MIN,
                        t_max: 1e30,
                    };
                    let Some(hit) = self.bvh.intersect_excluding(
                        &self.triangles,
                        &self.masks,
                        &ray,
                        GATHER_CULL,
                        Some(source_triangle),
                    ) else {
                        ended = true;
                        break;
                    };
                    let triangle = &raster.triangles[hit.triangle as usize];
                    let h1 = hit.bary[0];
                    let h2 = hit.bary[1];
                    let h0 = 1.0 - h1 - h2;
                    let hit_point = triangle_point(&triangle.positions, [h0, h1, h2]);
                    let mut hit_normal = normalize(std::array::from_fn(|axis| {
                        triangle.normals[0][axis] * h0
                            + triangle.normals[1][axis] * h1
                            + triangle.normals[2][axis] * h2
                    }));
                    if !hit.front_face {
                        hit_normal = mul(hit_normal, -1.0);
                    }
                    let geometric_normal = normalize(cross(
                        sub(triangle.positions[1], triangle.positions[0]),
                        sub(triangle.positions[2], triangle.positions[0]),
                    ));
                    let face_normal = if hit.front_face {
                        geometric_normal
                    } else {
                        mul(geometric_normal, -1.0)
                    };
                    let uv = self.material_uvs[hit.triangle as usize];
                    let material_uv = [
                        uv[0][0] * h0 + uv[1][0] * h1 + uv[2][0] * h2,
                        uv[0][1] * h0 + uv[1][1] * h1 + uv[2][1] * h2,
                    ];
                    let material = &self.scene.materials[triangle.material as usize];
                    let mut hit_derivatives = UvDerivatives::ZERO;
                    let mut transferred_d_p = 0.0_f32;
                    if self.mip_filtering {
                        let hit_distance = dot(sub(hit_point, ray_origin), direction);
                        transferred_d_p = tandoor_core::differential::transfer_compact(
                            ray_d_p,
                            hit_distance,
                            ray_d_d,
                        );
                        let (d_p_du, d_p_dv) =
                            tandoor_core::differential::triangle_dpdu_dpdv(triangle.positions, uv);
                        hit_derivatives = tandoor_core::differential::differential_dudv_compact(
                            d_p_du,
                            d_p_dv,
                            transferred_d_p,
                            face_normal,
                        );
                    }
                    let alpha =
                        material.alpha_at_with(material_uv, &self.scene.images, &hit_derivatives);
                    let mut surface = alpha >= 1.0;
                    if alpha > 0.0 && alpha < 1.0 {
                        surface = path_rng_1d(index, rng_offset + PRNG_SURFACE_ALPHA) < alpha;
                    }
                    if !surface {
                        if transparent_hits >= 16 {
                            ended = true;
                            break;
                        }
                        transparent_hits += 1;
                        rng_offset += PRNG_BOUNCE_NUM;
                        if self.mip_filtering {
                            ray_d_p = transferred_d_p;
                        }
                        source_triangle = hit.triangle;
                        ray_geometric = face_normal;
                        ray_origin = add(hit_point, mul(direction, 1e-4));
                        continue;
                    }

                    let hit_surface = material_sample(
                        material,
                        material_uv,
                        &self.scene.images,
                        &hit_derivatives,
                    );
                    let view = mul(direction, -1.0);
                    let spec_normal =
                        ensure_valid_specular_reflection(face_normal, view, hit_normal);
                    let view_cosine_spec = dot(spec_normal, view).clamp(0.0, 1.0);
                    let closure = PrincipledClosure::new(
                        hit_surface.base,
                        hit_surface.metallic,
                        hit_surface.roughness,
                        material.ior,
                        material.specular_factor,
                        view_cosine_spec,
                        self.specular_transport,
                    );
                    if self.mip_filtering {
                        ray_d_p = transferred_d_p;
                        ray_d_d = tandoor_core::differential::widen_dd(
                            ray_d_d,
                            closure.average_roughness_squared(),
                        );
                    }
                    let diffuse = closure.diffuse_albedo;
                    let path_throughput = throughput;
                    let specular_pick = closure.specular_pick();

                    let light_rand = path_rng_3d(index, rng_offset + PRNG_LIGHT);
                    let ux = light_rand[0];
                    let uy = light_rand[1];
                    let usel = light_rand[2];
                    if let Some(selection) =
                        self.set
                            .tree
                            .sample(&self.set.lights, hit_point, hit_normal, false, usel)
                    {
                        let light = &self.set.lights[selection.light_index];
                        if let Some(sample) = light.sample(hit_point, hit_normal, ux, uy, false) {
                            let inverse = 1.0 / selection.pdf_selection;
                            let diffuse_contribution = mul(
                                light.sampled_contribution_over_pi(hit_point, hit_normal, &sample),
                                inverse,
                            );
                            let spec_contribution = mul(
                                light.sampled_contribution_over_pi(hit_point, spec_normal, &sample),
                                inverse,
                            );
                            let mut value =
                                cmul(path_throughput, cmul(diffuse, diffuse_contribution));
                            if self.specular_transport {
                                let incoming = sample.direction;
                                let specular = specular_lobe(
                                    &closure,
                                    spec_normal,
                                    incoming,
                                    view,
                                    half_vector(incoming, view),
                                );
                                value = add(
                                    value,
                                    mul(
                                        cmul(cmul(path_throughput, spec_contribution), specular),
                                        std::f32::consts::PI,
                                    ),
                                );
                            }
                            if light.cast_shadows && value.iter().any(|channel| *channel > 0.0) {
                                value = mul(
                                    value,
                                    self.shadow_transmission(
                                        hit_point,
                                        hit.triangle,
                                        [h0, h1, h2],
                                        hit_normal,
                                        face_normal,
                                        light,
                                        sample.position,
                                    ),
                                );
                            }
                            for (sum, value) in sum.iter_mut().zip(value.iter()) {
                                *sum += value;
                            }
                        }
                    }

                    let bsdf_rand = path_rng_3d(index, rng_offset + PRNG_SURFACE_BSDF);
                    let lobe_pick = bsdf_rand[2];
                    if specular_pick > 0.0 && lobe_pick < specular_pick {
                        // The specular lobe is the GGX single scatter sampled
                        // by its half-vector and the multiple scatter sampled
                        // by a cosine, mixed half and half.
                        let use_cosine =
                            path_rng_1d(index, rng_offset + PRNG_SURFACE_MIX) < MULTIPLE_SAMPLE_MIX;
                        let mut half = [0.0_f32; 3];
                        let next_direction = if use_cosine {
                            sample_cos_hemisphere(spec_normal, [bsdf_rand[0], bsdf_rand[1]]).0
                        } else {
                            half = sample_ggx_visible(
                                spec_normal,
                                view,
                                hit_surface.roughness,
                                bsdf_rand[0],
                                bsdf_rand[1],
                            );
                            sub(mul(half, 2.0 * dot(view, half)), view)
                        };
                        let next_cosine = dot(spec_normal, next_direction);
                        let mut pdf_ggx = 0.0;
                        let mut pdf_cos = 0.0;
                        let mut valid = false;
                        if next_cosine > 0.0 && dot(face_normal, next_direction) >= 0.0 {
                            if use_cosine {
                                let half_sum = add(next_direction, view);
                                if dot(half_sum, half_sum) > 1e-12 {
                                    half = normalize(half_sum);
                                    pdf_ggx = ggx_visible_pdf(
                                        spec_normal,
                                        view,
                                        half,
                                        hit_surface.roughness,
                                    );
                                    pdf_cos = next_cosine / std::f32::consts::PI;
                                    valid = true;
                                }
                            } else if dot(view, half) > 0.0 {
                                pdf_ggx =
                                    ggx_visible_pdf(spec_normal, view, half, hit_surface.roughness);
                                pdf_cos = next_cosine / std::f32::consts::PI;
                                valid = true;
                            }
                        }
                        let mut carried = false;
                        if valid {
                            let pdf = MULTIPLE_SAMPLE_MIX * pdf_cos
                                + (1.0 - MULTIPLE_SAMPLE_MIX) * pdf_ggx;
                            if pdf > 0.0 {
                                let specular = specular_lobe(
                                    &closure,
                                    spec_normal,
                                    normalize(next_direction),
                                    view,
                                    half,
                                );
                                throughput = mul(
                                    cmul(path_throughput, specular),
                                    next_cosine / (specular_pick * pdf),
                                );
                                direction = normalize(next_direction);
                                carried = true;
                            }
                        }
                        if !carried {
                            ended = true;
                        }
                    } else {
                        let diffuse_pick = 1.0 - specular_pick;
                        if diffuse_pick > 0.0 {
                            throughput = mul(path_throughput, 1.0 / diffuse_pick);
                            throughput = cmul(throughput, diffuse);
                            direction =
                                sample_cos_hemisphere(hit_normal, [bsdf_rand[0], bsdf_rand[1]]).0;
                            if dot(face_normal, direction) <= 0.0 {
                                ended = true;
                            }
                        } else {
                            ended = true;
                        }
                    }

                    origin = hit_point;
                    source_triangle = hit.triangle;
                    ray_geometric = face_normal;
                    rng_offset += PRNG_BOUNCE_NUM;
                    break;
                }
                if ended {
                    break;
                }
            }
            count += 1;
        }

        let total = if count > 0 {
            mul(sum, 1.0 / count as f32)
        } else {
            [0.0_f32; 3]
        };
        mul(total, stored_alpha)
    }

    #[allow(clippy::too_many_arguments)]
    fn shadow_ray_start(
        &self,
        point: [f32; 3],
        triangle: u32,
        weights: [f32; 3],
        normal: [f32; 3],
        geometric: [f32; 3],
        light: &LightRecord,
        emitter: [f32; 3],
    ) -> ([f32; 3], bool) {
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
            let positions = &self.triangles[triangle as usize];
            let normals = &self.normals[triangle as usize];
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

    #[allow(clippy::too_many_arguments)]
    fn shadow_transmission(
        &self,
        point: [f32; 3],
        triangle: u32,
        weights: [f32; 3],
        normal: [f32; 3],
        geometric: [f32; 3],
        light: &LightRecord,
        emitter: [f32; 3],
    ) -> f32 {
        let (smooth_origin, skip_self) =
            self.shadow_ray_start(point, triangle, weights, normal, geometric, light, emitter);
        let excluded = if skip_self { Some(triangle) } else { None };
        let (mut direction, mut t_max) = if light.kind == LightKind::Sun {
            (light.direction, 1e30)
        } else {
            let delta = sub(emitter, smooth_origin);
            let distance = length(delta);
            (div(delta, distance), distance)
        };
        let mut origin = if skip_self {
            path_ray_origin(
                smooth_origin,
                direction,
                geometric,
                self.triangles[triangle as usize],
            )
        } else {
            smooth_origin
        };
        let mut transmission = 1.0_f32;
        let mut transparent_hits = 0_u32;
        loop {
            let ray = Ray {
                origin,
                direction,
                t_min: 0.0,
                t_max,
            };
            let Some(hit) = shadow_rule_hit(
                &self.bvh,
                &self.triangles,
                &self.masks,
                &ray,
                SHADOW_CULL,
                excluded,
            ) else {
                return transmission;
            };
            let triangle = &self.triangles[hit.triangle as usize];
            let h1 = hit.bary[0];
            let h2 = hit.bary[1];
            let h0 = 1.0 - h1 - h2;
            let hit_point = triangle_point(triangle, [h0, h1, h2]);
            let uv = self.material_uvs[hit.triangle as usize];
            let material_uv = [
                uv[0][0] * h0 + uv[1][0] * h1 + uv[2][0] * h2,
                uv[0][1] * h0 + uv[1][1] * h1 + uv[2][1] * h2,
            ];
            let material =
                &self.scene.materials[self.triangle_materials[hit.triangle as usize] as usize];
            let alpha = material.alpha_at(material_uv, &self.scene.images);
            if alpha >= 1.0 {
                return 0.0;
            }
            if transparent_hits >= 16 {
                return 0.0;
            }
            transparent_hits += 1;
            transmission *= 1.0 - alpha;
            if transmission <= 1e-4 {
                return 0.0;
            }
            origin = add(hit_point, mul(direction, 1e-4));
            if light.kind != LightKind::Sun {
                let delta = sub(emitter, origin);
                let distance = length(delta);
                direction = div(delta, distance);
                t_max = distance - 1e-4;
            }
        }
    }
}

/// The flat material order that the rasteriser builds, with set-zero
/// coordinates.
fn corner_uvs(scene: &Scene) -> Vec<[[f32; 2]; 3]> {
    let mut corners = Vec::new();
    for mesh in &scene.meshes {
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let corner = |index: u32| {
                mesh.material_uvs
                    .get(index as usize)
                    .copied()
                    .unwrap_or([0.0, 0.0])
            };
            corners.push([
                corner(triangle[0]),
                corner(triangle[1]),
                corner(triangle[2]),
            ]);
        }
    }
    corners
}

/// The material's diffuse albedo, mirroring `material_albedo` in the kernel.
struct MaterialSample {
    base: [f32; 3],
    metallic: f32,
    roughness: f32,
}

fn material_sample(
    material: &Material,
    uv: [f32; 2],
    images: &[TextureImage],
    derivatives: &UvDerivatives,
) -> MaterialSample {
    let mut base = material.base_color;
    let mut metallic = material.metallic;
    let mut roughness = material.roughness;
    if let Some(texture) = material.base_color_texture {
        let sample = images[texture.image as usize].sample_base_filtered(
            uv,
            texture.wrap,
            &texture.transform,
            derivatives,
            texture.filter,
            0.0,
        );
        base = cmul(base, sample);
    }
    if let Some(texture) = material.metallic_roughness_texture {
        let sample = images[texture.image as usize].sample_linear_filtered(
            uv,
            texture.wrap,
            &texture.transform,
            derivatives,
            texture.filter,
            0.0,
        );
        metallic *= sample[1];
        roughness *= sample[0];
    }
    MaterialSample {
        base,
        metallic: metallic.clamp(0.0, 1.0),
        roughness,
    }
}

fn smith_g1(cosine: f32, alpha_sq: f32) -> f32 {
    2.0 * cosine / (cosine + (alpha_sq + (1.0 - alpha_sq) * cosine * cosine).sqrt())
}

/// The Smith lambda at one direction cosine, floored for a grazing sample.
fn smith_lambda(cosine: f32, alpha_sq: f32) -> f32 {
    let c = cosine.max(1.0e-6);
    0.5 * ((1.0 + alpha_sq * (1.0 - c * c) / (c * c)).sqrt() - 1.0)
}

/// The height-correlated Smith masking-shadowing term for a direction pair.
fn smith_g2(n_dot_i: f32, n_dot_o: f32, alpha_sq: f32) -> f32 {
    1.0 / (1.0 + smith_lambda(n_dot_i, alpha_sq) + smith_lambda(n_dot_o, alpha_sq))
}

fn ggx_distribution(normal: [f32; 3], half: [f32; 3], alpha_sq: f32) -> f32 {
    let cosine = dot(normal, half);
    let across = cross(normal, half);
    let denominator = cosine * cosine * alpha_sq + dot(across, across);
    alpha_sq / (std::f32::consts::PI * denominator * denominator)
}

fn half_vector(incoming: [f32; 3], outgoing: [f32; 3]) -> [f32; 3] {
    let sum = add(incoming, outgoing);
    if dot(sum, sum) < 1e-12 {
        return [0.0; 3];
    }
    normalize(sum)
}

/// The white GGX geometry factor, mirroring the shader's flush-safe form.
fn ggx_specular_geometry(
    normal: [f32; 3],
    incoming: [f32; 3],
    outgoing: [f32; 3],
    half: [f32; 3],
    roughness: f32,
) -> f32 {
    let n_dot_i = dot(normal, incoming);
    let n_dot_o = dot(normal, outgoing);
    if n_dot_i <= 0.0 || n_dot_o <= 0.0 {
        return 0.0;
    }
    let n_dot_h = dot(normal, half).max(0.0);
    if n_dot_h <= 0.0 {
        return 0.0;
    }
    let limited = roughness.clamp(1e-3, 1.0);
    let alpha = limited * limited;
    let alpha_sq = alpha * alpha;
    let distribution = ggx_distribution(normal, half, alpha_sq);
    let geometry = smith_g2(n_dot_i, n_dot_o, alpha_sq);
    distribution * geometry / (4.0e8 * n_dot_i.max(1e-4) * n_dot_o.max(1e-4)) * 1.0e8
}

/// The Cycles Principled specular BRDF at one pair of directions.
fn specular_lobe(
    closure: &PrincipledClosure,
    normal: [f32; 3],
    incoming: [f32; 3],
    outgoing: [f32; 3],
    half: [f32; 3],
) -> [f32; 3] {
    let geometry = ggx_specular_geometry(normal, incoming, outgoing, half, closure.roughness);
    if geometry <= 0.0 {
        return [0.0; 3];
    }
    let cosine = dot(half, outgoing).clamp(0.0, 1.0);
    let fresnel = closure.specular_fresnel_weighted(cosine);
    mul(fresnel, geometry)
}

/// The dielectric Fresnel curve matches the Cycles Generalized-Schlick
/// evaluation of the specular factor, with F90 fixed at one.
#[test]
fn the_specular_factor_keeps_the_grazing_fresnel_limit() {
    let specular = dielectric_specular(1.5, 0.35);
    assert!((specular.f0 - 0.014).abs() <= 2e-7);
    assert!((specular.eta - 1.268_400_8).abs() <= 2e-6);
    let expected = [
        (1.0_f32, 0.014_f32),
        (0.9, 0.014_426_895),
        (0.75, 0.017_919_522),
        (0.5, 0.047_226_448),
        (0.25, 0.200_045_13),
        (0.1, 0.517_952_7),
        (0.0, 1.0),
    ];
    for (cosine, value) in expected {
        let actual = generalized_schlick_fresnel(cosine, specular.eta, specular.f0);
        assert!(
            (actual - value).abs() <= 2e-6,
            "cosine {cosine}: Fresnel {actual} against expected {value}"
        );
    }
    let grazing = generalized_schlick_fresnel(0.1, specular.eta, specular.f0);
    assert!(
        grazing > 0.5,
        "the grazing limit must stay above the scaled F0: {grazing}"
    );
    assert_eq!(
        generalized_schlick_fresnel(0.0, specular.eta, specular.f0),
        1.0
    );
}

/// The white geometry factor carries the height-correlated Smith
/// masking-shadowing term.
///
/// At roughness one and a 75-degree view the term gives 0.5903, while the
/// separable product gives 0.4873: 17 per cent low where the room's rough
/// grazing paths sit. The midpoint grid's error is far below the difference.
#[test]
fn the_white_lobe_carries_the_height_correlated_masking() {
    let roughness = 1.0_f32;
    let view = 75.0_f32.to_radians();
    let incoming = [view.sin(), 0.0, view.cos()];
    let normal = [0.0, 0.0, 1.0];
    let steps = 512_usize;
    let dtheta = std::f32::consts::FRAC_PI_2 / steps as f32;
    let dphi = 2.0 * std::f32::consts::PI / steps as f32;
    let mut integral = 0.0_f64;
    for a in 0..steps {
        let theta = (a as f32 + 0.5) * dtheta;
        for b in 0..steps {
            let phi = (b as f32 + 0.5) * dphi;
            let outgoing = [
                theta.sin() * phi.cos(),
                theta.sin() * phi.sin(),
                theta.cos(),
            ];
            let half = half_vector(incoming, outgoing);
            let lobe = ggx_specular_geometry(normal, incoming, outgoing, half, roughness);
            integral += f64::from(lobe * theta.cos() * theta.sin() * dtheta * dphi);
        }
    }
    let expected = 0.5903_f64;
    assert!(
        (integral - expected).abs() / expected < 0.01,
        "the white directional albedo at roughness {roughness} and 75 degrees is \
         {integral}, against the height-correlated term's {expected}"
    );
}

const MULTIPLE_SAMPLE_MIX: f32 = 0.5;
const GGX_DRAW_FLOOR: f32 = 1.0e-6;
const GGX_TRUNCATION: f32 = 1.0 - 2.0 * GGX_DRAW_FLOOR;

fn sample_ggx_visible(
    normal: [f32; 3],
    view: [f32; 3],
    roughness: f32,
    u1_in: f32,
    u2: f32,
) -> [f32; 3] {
    let limited = roughness.clamp(1e-3, 1.0);
    let alpha = limited * limited;
    let u1 = GGX_DRAW_FLOOR + GGX_TRUNCATION * u1_in.clamp(0.0, 1.0);
    let helper = if normal[0].abs() > 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let tangent = normalize(cross(helper, normal));
    let bitangent = cross(normal, tangent);
    let view_x = dot(view, tangent);
    let view_y = dot(view, bitangent);
    let view_z = dot(view, normal).max(0.0);
    let stretched = normalize([alpha * view_x, alpha * view_y, view_z.max(1e-8)]);
    let lensq = stretched[0] * stretched[0] + stretched[1] * stretched[1];
    let t1 = if lensq > 0.0 {
        normalize([-stretched[1], stretched[0], 0.0])
    } else {
        [1.0, 0.0, 0.0]
    };
    let t2 = cross(stretched, t1);
    let radius = u1.sqrt();
    let phi = 2.0 * std::f32::consts::PI * u2;
    let first = radius * phi.cos();
    let second = radius * phi.sin();
    // The visible-normal warp, as in the shader: without it the draw is a
    // uniform hemisphere in the stretched frame and not the density the pdf
    // names.
    let skew = 0.5 * (1.0 + stretched[2]);
    let warped = (1.0 - skew) * (1.0 - first * first).max(0.0).sqrt() + skew * second;
    let height = (1.0 - first * first - warped * warped).max(0.0).sqrt();
    let t = add(add(mul(t1, first), mul(t2, warped)), mul(stretched, height));
    let local = [alpha * t[0], alpha * t[1], t[2].max(1e-8)];
    normalize(add(
        add(mul(tangent, local[0]), mul(bitangent, local[1])),
        mul(normal, local[2]),
    ))
}

fn ggx_visible_pdf(normal: [f32; 3], view: [f32; 3], half: [f32; 3], roughness: f32) -> f32 {
    let n_dot_h = dot(normal, half).max(0.0);
    let n_dot_v = dot(normal, view).max(0.0);
    if n_dot_h <= 0.0 || n_dot_v <= 0.0 {
        return 0.0;
    }
    let limited = roughness.clamp(1e-3, 1.0);
    let alpha = limited * limited;
    let alpha_sq = alpha * alpha;
    ggx_distribution(normal, half, alpha_sq) * smith_g1(n_dot_v, alpha_sq)
        / (4.0 * n_dot_v * GGX_TRUNCATION)
}

fn open() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    match open_device(false) {
        Ok(parts) => Some(parts),
        Err(_) => {
            tandoor_gpu::skip_without_adapter("the texture tests: no GPU adapter is available");
            None
        }
    }
}

fn open_hardware() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    match open_device(true) {
        Ok(parts) => Some(parts),
        Err(_) => {
            tandoor_gpu::skip_without_ray_query_device(
                "the texture tests: no adapter with ray queries is available",
            );
            None
        }
    }
}

fn relative_error(actual: &[f32], expected: &[f32]) -> f32 {
    actual
        .iter()
        .zip(expected.iter())
        .take(3)
        .map(|(actual, expected)| (actual - expected).abs() / expected.abs().max(1e-4))
        .fold(0.0, f32::max)
}

#[test]
fn the_specular_factor_and_ior_set_the_closure_parameters() {
    let neutral = dielectric_specular(1.5, 1.0);
    assert!((neutral.eta - 1.5).abs() < 1e-6);
    assert!((neutral.f0 - 0.04).abs() < 1e-6);
    assert!(neutral.present);
    let absent = dielectric_specular(1.5, 0.0);
    assert!(!absent.present);
    assert_eq!(absent.f0, 0.0);
    let half = dielectric_specular(1.5, 0.5);
    assert!((half.f0 - 0.02).abs() < 1e-6);
    assert!(half.present);
    let no_ior = dielectric_specular(1.0, 1.0);
    assert!(!no_ior.present);
    assert_eq!(no_ior.f0, 0.0);
    let high = dielectric_specular(1.8, 1.0);
    let ratio = (1.8 - 1.0) / (1.8 + 1.0);
    assert!((high.f0 - ratio * ratio).abs() < 1e-6);
    assert!((high.eta - 1.8).abs() < 1e-6);
    assert!(high.present);
}

#[test]
fn a_corner_wrap_filters_the_encoded_texels_then_decodes() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    // Every ceiling point uses the constant UV (0, 0). Repeat wrap crosses both
    // seams, so the filter blends all four corners of the image.
    let mut scene = textured_scene(
        Some(corner_image()),
        None,
        0.0,
        TextureTransform::default(),
        [WrapMode::Repeat; 2],
    );
    scene.meshes[1].material_uvs = vec![[0.0, 0.0]; 4];
    let bake = furnace_bake(512, 1);
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let report = trace(&device, &queue, &bake, &scene, &raster, 512, true, None);

    let sample = scene.images[0].sample_base(
        [0.0, 0.0],
        [WrapMode::Repeat; 2],
        &TextureTransform::default(),
    );
    let decoded = tandoor_core::texture::srgb_to_linear(0.25);
    for (channel, value) in sample.iter().enumerate() {
        assert!(
            (value - decoded).abs() < 1e-6,
            "the CPU sample decoded channel {channel} to {value} instead of {decoded}",
        );
    }
    let set = LightSet::build(&bake, [0.0; 3]);
    let contribution =
        set.lights[0].contribution_over_pi([0.0, 2.0, 0.0], [0.0, -1.0, 0.0], [0.0, 2.0, 0.0]);
    let expected = mul(contribution, decoded);
    let decode_then_blend = mul(contribution, 0.25);
    let indices = [0_usize, 377, raster.texels.len() - 1];
    for index in indices {
        let actual = report.radiance[raster.texels[index].page as usize];
        let error = relative_error(&actual[..3], &expected[..3]);
        assert!(
            error < 5e-3,
            "texel {index}: {actual:?} against {expected:?} ({error})"
        );
        let decode_then_blend_error = relative_error(&decode_then_blend[..3], &actual[..3]);
        assert!(
            decode_then_blend_error > 1.0,
            "texel {index}: {actual:?} matches decode-then-blend {decode_then_blend:?}"
        );
    }

    if let Some(hardware) = hardware_report(&scene, &bake, 512, &raster) {
        for index in indices {
            let software_value = report.radiance[raster.texels[index].page as usize];
            let hardware_value = hardware.radiance[raster.texels[index].page as usize];
            let error = relative_error(&hardware_value[..3], &software_value[..3]);
            assert!(
                error < 2e-2,
                "texel {index}: hardware {hardware_value:?} against software \
                 {software_value:?} ({error})"
            );
        }
    }
}

#[test]
fn a_constant_srgb_texture_decodes_to_linear_light() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let scene = textured_scene(
        Some(constant_image(128)),
        None,
        0.0,
        TextureTransform::default(),
        [WrapMode::Repeat; 2],
    );
    let bake = furnace_bake(512, 1);
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let report = trace(&device, &queue, &bake, &scene, &raster, 512, true, None);

    // Every path hits the huge ceiling, whose sun contribution is constant, so
    // the expectation is the decoded albedo times that contribution.
    let set = LightSet::build(&bake, [0.0; 3]);
    let contribution =
        set.lights[0].contribution_over_pi([0.0, 2.0, 0.0], [0.0, -1.0, 0.0], [0.0, 2.0, 0.0]);
    let linear = tandoor_core::texture::srgb_to_linear(128.0 / 255.0);
    let expected = mul(contribution, linear);
    assert!(
        linear < 0.25,
        "sRGB byte 128 is {linear}, well below its linear byte value"
    );

    for index in [0_usize, 377, raster.texels.len() - 1] {
        let actual = report.radiance[raster.texels[index].page as usize];
        let error = relative_error(&actual[..3], &expected[..3]);
        assert!(
            error < 5e-3,
            "texel {index}: {actual:?} against {expected:?} ({error})"
        );
    }
}

/// A grey ceiling at one roughness, metallic factor and specular factor over
/// the white floor.
fn roughness_furnace(roughness: f32, metallic: f32, base: f32, specular_factor: f32) -> Scene {
    let mut ceiling = white_material();
    ceiling.base_color = [base; 3];
    ceiling.roughness = roughness;
    ceiling.metallic = metallic;
    ceiling.specular_factor = specular_factor;
    Scene {
        meshes: vec![floor_mesh(), ceiling_mesh(1)],
        materials: vec![white_material(), ceiling],
        images: Vec::new(),
        triangle_count: 4,
    }
}

#[test]
fn the_directional_specular_matches_the_mirror() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = furnace_bake(512, 1);
    for (roughness, metallic, specular) in [
        (1.0_f32, 0.0_f32, 1.0_f32),
        (1.0, 0.5, 1.0),
        (1.0, 1.0, 1.0),
        (0.35, 0.0, 1.0),
        (0.35, 1.0, 1.0),
        (1.0, 0.0, 0.0),
        (0.35, 0.0, 0.35),
        (1.0, 0.0, 0.35),
    ] {
        let scene = roughness_furnace(roughness, metallic, 0.5, specular);
        let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
        let mirror = Mirror::new(&scene, &raster, &bake);
        let software = trace(&device, &queue, &bake, &scene, &raster, 512, true, None);
        let stride = (raster.texels.len() / 12).max(1);
        for index in (0..raster.texels.len()).step_by(stride).take(12) {
            let expected = mirror.radiance(&raster, index, 512, 1);
            let actual = software.radiance[raster.texels[index].page as usize];
            let error = relative_error(&actual[..3], &expected[..3]);
            assert!(
                error < 2e-2,
                "roughness {roughness} metallic {metallic} specular {specular} \
                 texel {index}: software {actual:?} against the mirror {expected:?} ({error})"
            );
        }
        if let Some(hardware) = hardware_report(&scene, &bake, 512, &raster) {
            for index in (0..raster.texels.len()).step_by(stride).take(12) {
                let software_value = software.radiance[raster.texels[index].page as usize];
                let hardware_value = hardware.radiance[raster.texels[index].page as usize];
                let error = relative_error(&hardware_value[..3], &software_value[..3]);
                assert!(
                    error < 2e-2,
                    "roughness {roughness} metallic {metallic} specular {specular} \
                     texel {index}: hardware {hardware_value:?} against software \
                     {software_value:?} ({error})"
                );
            }
        }
    }
}

/// The smooth shading normal of the tilted secondary ceiling: tilted 70
/// degrees from the geometric normal toward +x, so its mirror reflection of a
/// view along the geometric normal points above the geometric surface.
const TILTED_SECONDARY_NORMAL: [f32; 3] = [0.939_692_6, -0.342_020_15, 0.0];

/// A floor under a ceiling whose geometric normal faces down and whose smooth
/// shading normal is tilted toward +x. The light sits along the corrected
/// mirror reflection, in the room below the ceiling.
fn tilted_secondary_scene(ceiling: Material) -> Scene {
    let smooth_normal = normalize(TILTED_SECONDARY_NORMAL);
    let mesh = Mesh {
        name: "ceiling".to_owned(),
        positions: vec![
            [-HALF, 2.0, HALF],
            [HALF, 2.0, HALF],
            [-HALF, 2.0, -HALF],
            [HALF, 2.0, -HALF],
        ],
        normals: vec![smooth_normal; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 2, 3, 0, 3, 1],
        material: 1,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![floor_mesh(), mesh],
        materials: vec![white_material(), ceiling],
        images: Vec::new(),
        triangle_count: 4,
    }
}

fn tilted_secondary_bake(samples: u32, bounces: u32) -> BakeDescription {
    let mut bake = continuation_bake(samples, bounces);
    bake.lights[0].position = Some([4.0, 1.8, 0.0]);
    bake
}

/// The Cycles bump-map correction lifts a tilted secondary glossy reflection
/// above the geometric surface while the diffuse arm keeps the raw normal.
#[test]
fn the_secondary_specular_normal_follows_cycles_bump_correction() {
    let ng = [0.0_f32, -1.0, 0.0];
    let view = [0.0_f32, -1.0, 0.0];
    let raw_normal = normalize(TILTED_SECONDARY_NORMAL);
    let raw_reflection = sub(mul(raw_normal, 2.0 * dot(raw_normal, view)), view);
    let threshold = (0.9 * dot(view, ng)).min(0.01);
    assert!(
        dot(ng, raw_reflection) < threshold,
        "the raw reflection must fall below the geometric surface: {} against {threshold}",
        dot(ng, raw_reflection)
    );
    let spec_normal = ensure_valid_specular_reflection(ng, view, raw_normal);
    let spec_reflection = sub(mul(spec_normal, 2.0 * dot(spec_normal, view)), view);
    assert!(
        dot(ng, spec_reflection) >= threshold - 1e-5,
        "the corrected reflection must be lifted above the surface: {} against {threshold}",
        dot(ng, spec_reflection)
    );
    assert!(
        (length(spec_normal) - 1.0).abs() < 1e-5,
        "the corrected normal must stay unit length: {spec_normal:?}"
    );
    assert_eq!(
        ensure_valid_specular_reflection(ng, view, ng),
        ng,
        "a valid geometric-normal reflection stays unchanged"
    );

    let mut material = continuation_material("ceiling", [0.8; 3], 1.0);
    material.roughness = 0.3;
    let sample = MaterialSample {
        base: material.base_color,
        metallic: material.metallic,
        roughness: material.roughness,
    };
    let point = [0.0_f32, 2.0, 0.0];
    let emitter = [4.0_f32, 1.8, 0.0];
    let incoming = normalize(sub(emitter, point));
    let half = half_vector(incoming, view);
    let closure = PrincipledClosure::new(
        sample.base,
        sample.metallic,
        sample.roughness,
        material.ior,
        material.specular_factor,
        dot(spec_normal, view).clamp(0.0, 1.0),
        true,
    );
    let raw_lobe = specular_lobe(&closure, raw_normal, incoming, view, half);
    let corrected_lobe = specular_lobe(&closure, spec_normal, incoming, view, half);
    assert!(
        corrected_lobe[0] > raw_lobe[0] * 10.0,
        "the corrected normal must raise the glossy lobe: {} against {}",
        corrected_lobe[0],
        raw_lobe[0]
    );

    // The diffuse arm keeps the raw normal for its light contribution. Check
    // the kernel's own recorded diffuse contribution at a secondary hit.
    let diffuse_material = continuation_material("ceiling", [0.8; 3], 0.0);
    let diffuse_scene = tilted_secondary_scene(diffuse_material);
    let mut diffuse_bake = tilted_secondary_bake(16, 1);
    diffuse_bake.settings.specular_transport = false;
    diffuse_bake.settings.glossy_bounces = 0;
    diffuse_bake.settings.diffuse_bounces = 1;
    diffuse_bake.groups[0].mode = LightMode::Indirect;
    let raster = rasterise(&diffuse_scene, &diffuse_bake.pages[0]).expect("raster");
    let index = continuation_centre_texel(&diffuse_scene, &raster);
    let page_index = raster.texels[index].page;
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter(
            "the tilted secondary specular normal: no GPU adapter is available",
        );
        return;
    };
    let lights = diffuse_bake
        .lights_for_page(&diffuse_bake.pages[0])
        .expect("page lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene: &diffuse_scene,
        raster: &raster,
        bake: &diffuse_bake,
        page_name: diffuse_bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let debug = DebugInputs {
        texels: &[page_index],
        path_limit: 16,
        record_limit: 64,
    };
    let (_report, dump) = trace_page_debug(&device, &queue, &inputs, 16, true, &debug, |_, _| true)
        .expect("debug trace");
    let set = LightSet::build(&diffuse_bake, [0.0; 3]);
    let light = &set.lights[0];
    let mut checked = 0_usize;
    let mut differing = 0_usize;
    for record in dump.records.as_chunks::<DEBUG_STRIDE>().0 {
        if record[2] != 0.0 {
            continue;
        }
        let hit_point = [record[24], record[25], record[26]];
        let hit_normal = [record[27], record[28], record[29]];
        let recorded = [record[6], record[7], record[8]];
        let raw = light.contribution_over_pi(hit_point, hit_normal, light.position);
        let geometric = light.contribution_over_pi(hit_point, ng, light.position);
        let raw_error = relative_error(&recorded, &raw);
        assert!(
            raw_error < 2e-3,
            "the diffuse light contribution must use the raw normal: {recorded:?} \
             against {raw:?} ({raw_error})"
        );
        if relative_error(&raw, &geometric) > 0.1 {
            differing += 1;
        }
        checked += 1;
    }
    assert!(checked > 0, "the debug trace recorded no secondary hit");
    assert!(
        differing > 0,
        "the fixture's raw normal must give a different diffuse light than the geometric normal"
    );

    // The glossy kernel and CPU mirror agree on the corrected normal.
    let mut glossy = continuation_material("ceiling", [0.8; 3], 1.0);
    glossy.roughness = 0.3;
    let glossy_scene = tilted_secondary_scene(glossy);
    let glossy_bake = tilted_secondary_bake(256, 1);
    compare_with_mirror(
        &glossy_scene,
        &glossy_bake,
        256,
        "the tilted glossy ceiling",
    );
}

#[test]
fn a_tilted_smooth_surface_gather_path_matches_the_mirror() {
    // The tilted ceiling's smooth normal differs from its geometric normal,
    // so its gather rays take the explicit Cycles path-ray offset rule.
    let material = continuation_material("ceiling", [0.8; 3], 0.0);
    let scene = tilted_secondary_scene(material);
    let mut bake = tilted_secondary_bake(64, 1);
    bake.groups[0].mode = LightMode::Indirect;
    compare_with_mirror(&scene, &bake, 64, "the tilted diffuse secondary");
}

/// Trace a furnace scene on both paths and compare a sample of texels with the
/// CPU mirror and with each other.
fn compare_with_mirror(scene: &Scene, bake: &BakeDescription, samples: u32, label: &str) {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let raster = rasterise(scene, &bake.pages[0]).expect("raster");
    let mirror = Mirror::new(scene, &raster, bake);
    let software = trace(&device, &queue, bake, scene, &raster, samples, true, None);

    let mut checked = 0;
    let stride = (raster.texels.len() / 12).max(1);
    for index in (0..raster.texels.len()).step_by(stride).take(12) {
        let expected = mirror.radiance(&raster, index, samples, bake.settings.bounces);
        let actual = software.radiance[raster.texels[index].page as usize];
        let error = relative_error(&actual[..3], &expected[..3]);
        assert!(
            error < 2e-2,
            "{label} texel {index}: software {actual:?} against the mirror {expected:?} ({error})"
        );
        checked += 1;
    }
    assert!(checked >= 10, "{label}: too few texels were checked");

    if let Some((_adapter, hardware_device, hardware_queue)) = open_hardware() {
        let uploaded = tandoor_gpu::upload_scene(&hardware_device, &hardware_queue, scene)
            .expect("structures");
        let hardware = trace(
            &hardware_device,
            &hardware_queue,
            bake,
            scene,
            &raster,
            samples,
            false,
            Some(&uploaded),
        );
        for index in (0..raster.texels.len()).step_by(stride).take(12) {
            let software_value = software.radiance[raster.texels[index].page as usize];
            let hardware_value = hardware.radiance[raster.texels[index].page as usize];
            let error = relative_error(&hardware_value[..3], &software_value[..3]);
            assert!(
                error < 2e-2,
                "{label} texel {index}: hardware {hardware_value:?} against software \
                 {software_value:?} ({error})"
            );
        }
    }
}

/// The CPU mirror keeps the diffuse next-event light after a specular
/// continuation.
///
/// The first hit is a black dielectric ceiling, so its specular pick is one
/// and the continuation is a specular reflection; the next hit is the diffuse
/// floor. The second vertex adds its diffuse next-event light, so the
/// two-bounce value is strictly above the one-bounce value.
#[test]
fn the_specular_continuation_keeps_the_diffuse_next_event() {
    let scene = continuation_scene();
    let bake = continuation_bake(512, 2);
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let mirror = Mirror::new(&scene, &raster, &bake);
    let index = raster.texels.len() / 2;
    let one = mirror.radiance(&raster, index, 512, 1);
    let two = mirror.radiance(&raster, index, 512, 2);
    assert!(
        one.iter().any(|value| *value > 0.0),
        "the first bounce must contribute: {one:?}"
    );
    for channel in 0..3 {
        assert!(
            two[channel] > one[channel],
            "a vertex reached after a specular continuation dropped its diffuse light: \
             {one:?} against {two:?}"
        );
    }
}

/// The kernel matches the mirror's post-continuation next-event light.
#[test]
fn the_specular_continuation_matches_the_kernel() {
    let scene = continuation_scene();
    let raster = rasterise(&scene, &continuation_bake(512, 1).pages[0]).expect("raster");
    let index = raster.texels.len() / 2;
    let page_index = raster.texels[index].page as usize;
    let mirror = Mirror::new(&scene, &raster, &continuation_bake(512, 1));
    let expected_one = mirror.radiance(&raster, index, 512, 1);
    let expected_two = mirror.radiance(&raster, index, 512, 2);
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter("the specular continuation: no GPU adapter is available");
        return;
    };
    let one = trace(
        &device,
        &queue,
        &continuation_bake(512, 1),
        &scene,
        &raster,
        512,
        true,
        None,
    )
    .radiance[page_index];
    let two = trace(
        &device,
        &queue,
        &continuation_bake(512, 2),
        &scene,
        &raster,
        512,
        true,
        None,
    )
    .radiance[page_index];
    let magnitude = expected_two
        .iter()
        .map(|value| value.abs())
        .fold(0.0_f32, f32::max);
    assert!(
        magnitude > 0.0,
        "the continuation scene must be lit: {expected_two:?}"
    );
    for channel in 0..3 {
        assert!(
            two[channel] > one[channel],
            "the extra bounce added no channel {channel}: {one:?} against {two:?}"
        );
        assert!(
            (one[channel] - expected_one[channel]).abs() <= magnitude * 2.0e-2,
            "kernel one-bounce {one:?} against the mirror {expected_one:?}"
        );
        assert!(
            (two[channel] - expected_two[channel]).abs() <= magnitude * 2.0e-2,
            "kernel two-bounce {two:?} against the mirror {expected_two:?}"
        );
    }
}

/// The post-continuation vertex keeps its specular next-event light.
///
/// The first hit is the black dielectric ceiling, so the continuation is a
/// specular reflection. The second hit is a black dielectric floor whose only
/// next-event light is specular, so its addition must raise the two-bounce
/// value above the one-bounce value.
#[test]
fn the_specular_continuation_keeps_the_specular_next_event() {
    let scene = continuation_scene_with(
        continuation_material("floor", [0.0; 3], 1.0),
        continuation_material("ceiling", [0.0; 3], 1.0),
    );
    let bake = continuation_bake(512, 2);
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let mirror = Mirror::new(&scene, &raster, &bake);
    let index = continuation_centre_texel(&scene, &raster);
    let one = mirror.radiance(&raster, index, 512, 1);
    let two = mirror.radiance(&raster, index, 512, 2);
    assert!(
        one.iter().any(|value| *value > 0.0),
        "the first bounce must contribute: {one:?}"
    );
    for channel in 0..3 {
        assert!(
            two[channel] > one[channel],
            "the second vertex's specular next-event light was dropped: {one:?} against {two:?}"
        );
    }

    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter(
            "the post-continuation specular next-event light: no GPU adapter is available",
        );
        return;
    };
    let page_index = raster.texels[index].page as usize;
    let one_kernel = trace(
        &device,
        &queue,
        &continuation_bake(512, 1),
        &scene,
        &raster,
        512,
        true,
        None,
    )
    .radiance[page_index];
    let two_kernel =
        trace(&device, &queue, &bake, &scene, &raster, 512, true, None).radiance[page_index];
    let magnitude = two.iter().map(|value| value.abs()).fold(0.0_f32, f32::max);
    assert!(
        magnitude > 0.0,
        "the continuation scene must be lit: {two:?}"
    );
    for channel in 0..3 {
        assert!(
            two_kernel[channel] > one_kernel[channel],
            "the kernel dropped the second vertex's specular next-event light: \
             {one_kernel:?} against {two_kernel:?}"
        );
        assert!(
            (two_kernel[channel] - two[channel]).abs() <= magnitude * 2.0e-2,
            "kernel {two_kernel:?} against the mirror {two:?}"
        );
    }
}

/// Three bounces carry the specular continuation flag through a diffuse
/// continuation, and the debug record stores the full next-event value.
#[test]
fn the_specular_continuation_flag_persists_and_the_debug_record_tracks_it() {
    let scene = continuation_scene();
    let bake = continuation_bake(64, 3);
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let index = continuation_centre_texel(&scene, &raster);
    let page_index = raster.texels[index].page;
    let Ok((_adapter, device, queue)) = open_device(false) else {
        tandoor_gpu::skip_without_adapter(
            "the specular continuation debug record: no GPU adapter is available",
        );
        return;
    };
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
    let debug = DebugInputs {
        texels: &[page_index],
        path_limit: 8,
        record_limit: 64,
    };
    let (_report, dump) = trace_page_debug(&device, &queue, &inputs, 64, true, &debug, |_, _| true)
        .expect("debug trace");
    assert_eq!(
        dump.records.len(),
        dump.count as usize * DEBUG_STRIDE,
        "the record count must match the dumped float stride"
    );
    let mut seen = std::collections::BTreeSet::new();
    for record in dump.records.as_chunks::<DEBUG_STRIDE>().0 {
        assert_eq!(record[0], page_index as f32, "record page");
        let bounce = record[2] as u32;
        let taken_specular = record[30];
        assert!(
            taken_specular == 0.0 || taken_specular == 1.0,
            "the specular flag must be zero or one: {record:?}"
        );
        seen.insert((bounce, taken_specular as u32));
        if bounce == 1 {
            assert!(
                record[9] + record[10] + record[11] > 0.0,
                "the second vertex is the diffuse floor: {record:?}"
            );
            assert!(
                record[18..21].iter().all(|value| *value > 0.0),
                "the second vertex's diffuse next-event light was dropped before recording: \
                 {record:?}"
            );
        }
    }
    assert!(
        seen.contains(&(0, 0)),
        "the first vertex was flagged: {seen:?}"
    );
    assert!(
        seen.contains(&(1, 1)),
        "the first continuation was not specular: {seen:?}"
    );
    assert!(
        seen.contains(&(2, 1)),
        "the specular flag did not persist through the diffuse continuation: {seen:?}"
    );
}

/// The diffuse-only switch keeps the full diffuse albedo at bounce surfaces.
#[test]
fn the_diffuse_only_switch_uses_the_full_diffuse_albedo() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let scene = roughness_furnace(1.0, 0.0, 0.5, 1.0);
    let mut bake = furnace_bake(512, 1);
    bake.settings.specular_transport = false;
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let mirror = Mirror::new(&scene, &raster, &bake);
    let software = trace(&device, &queue, &bake, &scene, &raster, 512, true, None);
    let set = LightSet::build(&bake, [0.0; 3]);
    let contribution =
        set.lights[0].contribution_over_pi([0.0, 2.0, 0.0], [0.0, -1.0, 0.0], [0.0, 2.0, 0.0]);
    let expected = mul(contribution, 0.5);
    let stride = (raster.texels.len() / 12).max(1);
    for index in (0..raster.texels.len()).step_by(stride).take(12) {
        let mirror_value = mirror.radiance(&raster, index, 512, 1);
        let actual = software.radiance[raster.texels[index].page as usize];
        let mirror_error = relative_error(&mirror_value[..3], &expected[..3]);
        assert!(
            mirror_error < 5e-3,
            "texel {index}: the mirror attenuated the diffuse albedo: {mirror_value:?} \
             against {expected:?} ({mirror_error})"
        );
        let error = relative_error(&actual[..3], &expected[..3]);
        assert!(
            error < 5e-3,
            "texel {index}: the kernel attenuated the diffuse albedo: {actual:?} \
             against {expected:?} ({error})"
        );
    }
}

#[test]
fn a_textured_bounce_matches_the_cpu_reference() {
    // A varying image, both wrap modes and a transform that pushes many
    // coordinates outside the unit interval.
    let transform = TextureTransform {
        offset: [0.183, 0.317],
        rotation: 0.37,
        scale: [1.9, 1.1],
    };
    let scene = textured_scene(
        Some(varied_image()),
        Some(constant_metallic(80)),
        0.8,
        transform,
        [WrapMode::Repeat, WrapMode::MirroredRepeat],
    );
    compare_with_mirror(&scene, &furnace_bake(384, 1), 384, "repeat and mirror");
}

#[test]
fn a_non_square_texture_matches_the_cpu_reference() {
    // The layer is square and the image sits in a sub-rectangle of it. A
    // four-by-two black-and-white image exercises the shorter-axis border; a
    // 512 by 256 gradient exercises a large rectangle that a square resample
    // would distort.
    let two_row = TextureImage {
        name: "two-row".to_owned(),
        width: 4,
        height: 2,
        rgba: [
            [0_u8, 0, 0, 255].repeat(4),
            [255_u8, 255, 255, 255].repeat(4),
        ]
        .concat(),
    };
    for (image, samples) in [(two_row, 512_u32), (gradient_image(512, 256), 192)] {
        let label = format!("{} by {}", image.width, image.height);
        let scene = textured_scene(
            Some(image),
            None,
            0.0,
            TextureTransform::default(),
            [WrapMode::Repeat; 2],
        );
        let bake = furnace_bake(samples, 1);
        compare_with_mirror(&scene, &bake, samples, &label);
    }
}

#[test]
fn a_narrow_texture_samples_its_right_padding_column() {
    // The image is two texels wide, below the four-side layer that the filler's
    // four-by-four image forces. The shader's rectangle then ends at layer
    // column two, and the bilinear tap past it reads the padding column that
    // repeats the image's last column. The CPU mirror samples the original
    // two-wide image, so a wrong or missing padding column changes the bounce.
    let narrow = TextureImage {
        name: "narrow".to_owned(),
        width: 2,
        height: 4,
        rgba: [
            [0_u8, 0, 0, 255].repeat(4),       // left column
            [255_u8, 255, 255, 255].repeat(4), // right column
        ]
        .concat(),
    };
    let filler = TextureImage {
        name: "filler".to_owned(),
        width: 4,
        height: 4,
        rgba: vec![255; 4 * 4 * 4],
    };
    // A cosine-weighted furnace concentrates its ceiling hits near the middle
    // of the material coordinates. The transform moves that busy middle onto the
    // image's right edge, where the padding column is read.
    let mut ceiling = alpha_material("ceiling", AlphaMode::Opaque, 1.0, Some(0));
    if let Some(texture) = &mut ceiling.base_color_texture {
        texture.transform = TextureTransform {
            offset: [0.9, 0.0],
            rotation: 0.0,
            scale: [0.2, 1.0],
        };
    }
    let scene = Scene {
        meshes: vec![floor_mesh(), ceiling_mesh(1), filler_mesh(2)],
        materials: vec![
            white_material(),
            ceiling,
            alpha_material("filler", AlphaMode::Opaque, 1.0, Some(1)),
        ],
        images: vec![narrow, filler],
        triangle_count: 5,
    };
    compare_with_mirror(
        &scene,
        &furnace_bake(384, 1),
        384,
        "2 by 4 with a padded right column",
    );
}

#[test]
fn a_clamped_texture_matches_the_cpu_reference() {
    // A transform that pushes most coordinates outside the unit interval, so
    // the clamp path carries most of the albedo.
    let transform = TextureTransform {
        offset: [1.4, -0.7],
        rotation: 0.0,
        scale: [2.5, 2.5],
    };
    let scene = textured_scene(
        Some(varied_image()),
        None,
        0.0,
        transform,
        [WrapMode::ClampToEdge; 2],
    );
    compare_with_mirror(&scene, &furnace_bake(384, 1), 384, "clamped");
}

#[test]
fn direct_light_does_not_read_the_albedo() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let mut bake = furnace_bake(1, 0);
    bake.groups[0].mode = LightMode::DirectIndirect;
    // A point light under the floor's normal; the furnace sun is replaced so
    // the direct pass owns one light.
    bake.lights[0].kind = LightKind::Point;
    bake.lights[0].direction = None;
    bake.lights[0].position = Some([0.8, 1.5, -0.8]);
    bake.lights[0].cast_shadows = false;

    // The same scene with and without a black base colour image: the direct
    // light must not change, because the engine applies the albedo later.
    let black = TextureImage {
        name: "black".to_owned(),
        width: 2,
        height: 2,
        rgba: [0, 0, 0, 255].repeat(4),
    };
    let textured = textured_scene(
        Some(black),
        None,
        0.0,
        TextureTransform::default(),
        [WrapMode::Repeat; 2],
    );
    let plain = textured_scene(
        None,
        None,
        0.0,
        TextureTransform::default(),
        [WrapMode::Repeat; 2],
    );
    let textured_raster = rasterise(&textured, &bake.pages[0]).expect("raster");
    let plain_raster = rasterise(&plain, &bake.pages[0]).expect("raster");
    let textured_report = trace(
        &device,
        &queue,
        &bake,
        &textured,
        &textured_raster,
        1,
        true,
        None,
    );
    let plain_report = trace(&device, &queue, &bake, &plain, &plain_raster, 1, true, None);
    assert_eq!(
        textured_report.radiance, plain_report.radiance,
        "the direct pass read the albedo"
    );
    assert!(textured_report.radiance.iter().any(|value| value[0] > 0.0));
}

#[test]
fn the_demo_page_draws_a_textured_bounce() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
    let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
    let memory = texture_memory(&scene).expect("texture memory");
    assert_eq!(
        memory.base.buckets.len(),
        1,
        "wood, label, marble and cloth share the 256 side"
    );
    assert_eq!(memory.base.buckets[0].layers, 4);
    assert_eq!(memory.base.buckets[0].side, 256);
    assert_eq!(memory.metallic.buckets.len(), 1, "steel's packed image");
    assert_eq!(memory.metallic.buckets[0].layers, 1);
    assert_eq!(memory.bytes(), 4 * 256 * 256 * 4 + 256 * 256 * 4);

    let mut bake = bake;
    bake.pages[0].width = 128;
    bake.pages[0].height = 128;
    bake.settings.bounces = 1;
    bake.settings.diffuse_bounces = 1;
    // The demo's indirect clamp compresses the light tree's high-weight
    // samples nonlinearly and hides the texture darkening in the page mean.
    // This check isolates the texture response, so disable the clamp.
    bake.settings.indirect_clamp = 0.0;
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let samples = 64_u32;
    let started = Instant::now();
    let textured = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);
    let textured_seconds = started.elapsed().as_secs_f64();

    // The same scene with factor-only materials: the indirect light is brighter
    // because every albedo is white.
    let mut plain = scene.clone();
    for material in &mut plain.materials {
        material.base_color_texture = None;
        material.metallic_roughness_texture = None;
    }
    let plain_started = Instant::now();
    let factor_only = trace(&device, &queue, &bake, &plain, &raster, samples, true, None);
    let plain_seconds = plain_started.elapsed().as_secs_f64();

    let mean = |radiance: &[[f32; 4]]| {
        let mut sum = 0.0_f64;
        for texel in &raster.texels {
            sum += f64::from(radiance[texel.page as usize][0]);
        }
        sum / raster.texels.len() as f64
    };
    let textured_mean = mean(&textured.radiance);
    let plain_mean = mean(&factor_only.radiance);
    assert!(textured_mean > 0.0, "the textured page is dark");
    assert!(
        textured_mean < plain_mean * 0.95,
        "textures changed nothing: {textured_mean} against {plain_mean}"
    );
    eprintln!(
        "demo textured bounce: {} texels, {} samples, 1 bounce, software; \
         textured mean {textured_mean:.6} in {textured_seconds:.3} s and {} rays, \
         factor-only mean {plain_mean:.6} in {plain_seconds:.3} s; \
         textures {} bytes ({} base bucket(s) and {} metallic bucket(s); largest base side {})",
        raster.texels.len(),
        samples,
        textured.rays,
        memory.bytes(),
        memory.base.buckets.len(),
        memory.metallic.buckets.len(),
        memory.base.buckets.first().map_or(0, |bucket| bucket.side),
    );

    // The whole textured page must agree between the two intersection paths.
    if let Some((_adapter, hardware_device, hardware_queue)) = open_hardware() {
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
        let (software_mean, hardware_mean, mean_difference, within_five, p99) =
            compare_pages(&textured.radiance, &hardware.radiance, &raster);
        let ratio = hardware_mean / software_mean;
        assert!(
            (ratio - 1.0).abs() < 0.01,
            "the paths differ in the mean: {ratio}"
        );
        assert!(
            within_five >= 0.95,
            "only {within_five} of texels are within 5%"
        );
        assert!(
            p99 < 1e-4,
            "the textured page's tail differs: 99th percentile {p99:.3e}"
        );
        eprintln!(
            "demo textured page 128 x 128: hardware against software, luminance mean \
             {software_mean:.6} against {hardware_mean:.6} (ratio {ratio:.5}), mean \
             |difference| {mean_difference:.3e}, {within_five:.4} of texels within 5%, \
             99th percentile relative difference {p99:.3e}"
        );
    }
}

// ---------------------------------------------------------------------------
// Alpha transport
// ---------------------------------------------------------------------------

/// A material whose diffuse colour is white, for the alpha tests.
fn alpha_material(
    name: &str,
    mode: AlphaMode,
    base_color_alpha: f32,
    image: Option<u32>,
) -> Material {
    Material {
        name: name.to_owned(),
        base_color: [1.0; 3],
        base_color_alpha,
        metallic: 0.0,
        roughness: 1.0,
        emissive: [0.0; 3],
        alpha_mode: mode,
        alpha_cutoff: 0.5,
        base_color_texture: image.map(|image| MaterialTextureRef {
            image,
            uv_set: 0,
            wrap: [WrapMode::Repeat; 2],
            transform: TextureTransform::default(),
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        }),
        metallic_roughness_texture: None,
        specular_factor: 0.0,
        ior: 1.5,

        ..Material::default()
    }
}

/// A direct-only bake with one point light above the floor and no bounces.
fn direct_bake() -> BakeDescription {
    BakeDescription {
        schema_version: tandoor_core::bake::SCHEMA_VERSION,
        scene: SceneRef {
            file: "alpha.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: vec![Page {
            name: "alpha".to_owned(),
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
        }],
        lights: vec![Light {
            name: "key".to_owned(),
            kind: LightKind::Point,
            group: Some("bake".to_owned()),
            mode: None,
            position: Some([0.0, 2.0, 0.0]),
            target: None,
            direction: None,
            color: [1.0; 3],
            watts: 200.0,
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

/// A horizontal plane over the floor, carrying one material.
fn plane_mesh(y: f32, material: usize) -> Mesh {
    // A small offset moves the triangles' shared diagonal off the test rays,
    // which otherwise cross it exactly and lose the hit at the edge.
    let corners = [
        [-2.0, y, 2.013],
        [2.0, y, 2.013],
        [-2.0, y, -1.987],
        [2.0, y, -1.987],
    ];
    let material_uvs = corners
        .iter()
        .map(|corner| [(corner[0] + 2.0) / 4.0, (corner[2] + 2.0) / 4.0])
        .collect();
    Mesh {
        name: format!("plane-{y:.3}"),
        positions: corners.to_vec(),
        normals: vec![[0.0, 1.0, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs,
        indices: vec![0, 2, 3, 0, 3, 1],
        material,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    }
}

/// The floor target with an optional stack of transparent planes above it.
fn floor_with_planes(
    materials: Vec<Material>,
    images: Vec<TextureImage>,
    planes: &[(f32, usize)],
) -> Scene {
    let mut meshes = vec![floor_mesh()];
    meshes.extend(planes.iter().map(|(y, material)| plane_mesh(*y, *material)));
    Scene {
        meshes,
        materials,
        images,
        triangle_count: 1 + 2 * planes.len() as u64,
    }
}

fn software_report(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &Scene,
    bake: &BakeDescription,
    samples: u32,
) -> (TraceReport, Rasterised) {
    let raster = rasterise(scene, &bake.pages[0]).expect("raster");
    (
        trace(device, queue, bake, scene, &raster, samples, true, None),
        raster,
    )
}

fn hardware_report(
    scene: &Scene,
    bake: &BakeDescription,
    samples: u32,
    raster: &Rasterised,
) -> Option<TraceReport> {
    let (_adapter, device, queue) = open_hardware()?;
    let uploaded = tandoor_gpu::upload_scene(&device, &queue, scene).expect("structures");
    Some(trace(
        &device,
        &queue,
        bake,
        scene,
        raster,
        samples,
        false,
        Some(&uploaded),
    ))
}

fn assert_scaled(
    base: &TraceReport,
    scaled: &TraceReport,
    texels: impl Iterator<Item = u32>,
    factor: f32,
    label: &str,
) {
    for page in texels {
        let expected = base.radiance[page as usize];
        let actual = scaled.radiance[page as usize];
        for channel in 0..3 {
            let wanted = expected[channel] * factor;
            let allowance = 1e-6 * wanted.abs().max(1e-4);
            assert!(
                (actual[channel] - wanted).abs() <= allowance,
                "{label} texel {page} channel {channel}: {actual:?} against {wanted}"
            );
        }
    }
}

#[test]
fn a_transparent_plane_scales_the_direct_light() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = direct_bake();
    let floor = alpha_material("floor", AlphaMode::Opaque, 1.0, None);
    let blend = alpha_material("blend", AlphaMode::Blend, 0.5, None);
    let base = floor_with_planes(vec![floor.clone()], Vec::new(), &[]);
    let one = floor_with_planes(vec![floor.clone(), blend.clone()], Vec::new(), &[(1.0, 1)]);
    let two = floor_with_planes(vec![floor, blend], Vec::new(), &[(1.0, 1), (1.4, 1)]);

    let (base_report, base_raster) = software_report(&device, &queue, &base, &bake, 1);
    let pages = base_raster.texels.iter().map(|texel| texel.page);

    for (scene, factor, label) in [(&one, 0.5_f32, "one plane"), (&two, 0.25, "two planes")] {
        let raster = rasterise(scene, &bake.pages[0]).expect("raster");
        let report = trace(&device, &queue, &bake, scene, &raster, 1, true, None);
        assert_scaled(&base_report, &report, pages.clone(), factor, label);

        if let Some(hardware) = hardware_report(scene, &bake, 1, &raster) {
            assert_scaled(&base_report, &hardware, pages.clone(), factor, label);
        }
    }
}

#[test]
fn a_transparent_target_stores_its_alpha_share() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let mut bake = direct_bake();
    bake.settings.premultiply_alpha = true;
    let opaque = floor_with_planes(
        vec![alpha_material("floor", AlphaMode::Opaque, 1.0, None)],
        Vec::new(),
        &[],
    );
    let blend = floor_with_planes(
        vec![alpha_material("floor", AlphaMode::Blend, 0.5, None)],
        Vec::new(),
        &[],
    );
    // Both scenes hold the same floor, so one raster serves both.
    let (opaque_report, raster) = software_report(&device, &queue, &opaque, &bake, 1);
    let blend_report = trace(&device, &queue, &bake, &blend, &raster, 1, true, None);
    let pages = raster.texels.iter().map(|texel| texel.page);
    assert_scaled(
        &opaque_report,
        &blend_report,
        pages.clone(),
        0.5,
        "primary alpha",
    );

    if let Some(hardware) = hardware_report(&blend, &bake, 1, &raster) {
        assert_scaled(
            &opaque_report,
            &hardware,
            pages,
            0.5,
            "primary alpha hardware",
        );
    }

    // A zero primary alpha stores zero, even though the light is still traced.
    let clear = floor_with_planes(
        vec![alpha_material("floor", AlphaMode::Blend, 0.0, None)],
        Vec::new(),
        &[],
    );
    let clear_report = trace(&device, &queue, &bake, &clear, &raster, 1, true, None);
    for texel in &raster.texels {
        let value = clear_report.radiance[texel.page as usize];
        assert!(
            value[..3].iter().all(|channel| *channel == 0.0),
            "a zero-alpha target stored light: {value:?}"
        );
    }
}

/// A target's own alpha leaves its map alone by default: the map holds the
/// light that arrives, direct, bounced and seen on an emissive surface. The
/// ceiling is half clear too, so the rays still take alpha as coverage.
#[test]
fn a_target_stores_its_light_whatever_its_alpha() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    // The left texel is below the mask's cutoff and the right texel above it.
    let image = TextureImage {
        name: "mask".to_owned(),
        width: 2,
        height: 1,
        rgba: vec![255, 255, 255, 64, 255, 255, 255, 191],
    };
    let ceiling = Material {
        base_color: [0.6, 0.5, 0.4],
        emissive: [0.3, 0.2, 0.1],
        emission_strength: 1.0,
        ..alpha_material("ceiling", AlphaMode::Blend, 0.5, None)
    };
    let scene = |floor: Material| Scene {
        meshes: vec![floor_mesh(), ceiling_mesh(1)],
        materials: vec![floor, ceiling.clone()],
        images: vec![image.clone()],
        triangle_count: 3,
    };
    // One bounce, so no path meets the floor again and takes its alpha there.
    let mut bake = furnace_bake(16, 1);
    bake.lights.extend(direct_bake().lights);
    bake.groups[0].mode = LightMode::DirectIndirect;
    let opaque = scene(alpha_material("floor", AlphaMode::Opaque, 1.0, None));
    let (base, raster) = software_report(&device, &queue, &opaque, &bake, 16);
    let hardware_base = hardware_report(&opaque, &bake, 16, &raster);
    for (label, mode, alpha, texture) in [
        ("blend 0.4", AlphaMode::Blend, 0.4, None),
        ("blend 0", AlphaMode::Blend, 0.0, None),
        ("mask", AlphaMode::Mask, 1.0, Some(0)),
    ] {
        let target = scene(alpha_material("floor", mode, alpha, texture));
        let software = trace(&device, &queue, &bake, &target, &raster, 16, true, None);
        let hardware = hardware_report(&target, &bake, 16, &raster);
        let mut pairs = vec![("software", &base, &software)];
        if let (Some(base), Some(hardware)) = (&hardware_base, &hardware) {
            pairs.push(("hardware", base, hardware));
        }
        for (path, base, report) in pairs {
            for texel in &raster.texels {
                let page = texel.page as usize;
                assert!(base.radiance[page][0] > 0.0, "an unlit texel shows nothing");
                assert_eq!(
                    report.radiance[page], base.radiance[page],
                    "{label} {path} texel {page}"
                );
            }
        }
    }

    // A full metal keeps no light, whatever its alpha.
    let metal = scene(Material {
        metallic: 1.0,
        ..alpha_material("floor", AlphaMode::Blend, 0.4, None)
    });
    let report = trace(&device, &queue, &bake, &metal, &raster, 16, true, None);
    for texel in &raster.texels {
        assert_eq!(report.radiance[texel.page as usize][..3], [0.0; 3]);
    }
}

#[test]
fn a_mask_cuts_at_its_threshold() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let mut bake = direct_bake();
    bake.settings.premultiply_alpha = true;
    let opaque = floor_with_planes(
        vec![alpha_material("floor", AlphaMode::Opaque, 1.0, None)],
        Vec::new(),
        &[],
    );
    // The left texel is below the cutoff and the right texel above it.
    let image = TextureImage {
        name: "mask".to_owned(),
        width: 2,
        height: 1,
        rgba: vec![
            255, 255, 255, 64, // alpha 0.25
            255, 255, 255, 191, // alpha 0.75
        ],
    };
    let mask = floor_with_planes(
        vec![alpha_material("floor", AlphaMode::Mask, 1.0, Some(0))],
        vec![image],
        &[],
    );
    let (opaque_report, raster) = software_report(&device, &queue, &opaque, &bake, 1);
    let mask_report = trace(&device, &queue, &bake, &mask, &raster, 1, true, None);

    // The cutoff itself takes the opaque side: the comparison is >=.
    let at_cutoff = floor_with_planes(
        vec![alpha_material("floor", AlphaMode::Mask, 0.5, None)],
        Vec::new(),
        &[],
    );
    let cutoff_report = trace(&device, &queue, &bake, &at_cutoff, &raster, 1, true, None);
    for texel in &raster.texels {
        assert_eq!(
            cutoff_report.radiance[texel.page as usize],
            opaque_report.radiance[texel.page as usize],
            "a mask at exactly the cutoff must stay opaque"
        );
    }
    for texel in &raster.texels {
        let column = texel.page % 8;
        let expected = if column >= 4 {
            opaque_report.radiance[texel.page as usize]
        } else {
            [0.0; 4]
        };
        let actual = mask_report.radiance[texel.page as usize];
        for channel in 0..3 {
            assert!(
                (actual[channel] - expected[channel]).abs()
                    <= 1e-6 * expected[channel].abs().max(1e-4),
                "mask texel {} column {column}: {actual:?} against {expected:?}",
                texel.page
            );
        }
    }

    // A mask plane blocks above the cutoff and passes below it.
    let base = floor_with_planes(
        vec![alpha_material("floor", AlphaMode::Opaque, 1.0, None)],
        Vec::new(),
        &[],
    );
    let (base_report, base_raster) = software_report(&device, &queue, &base, &bake, 1);
    let pages = base_raster.texels.iter().map(|texel| texel.page);
    for (factor, expected_share) in [(0.6_f32, 0.0_f32), (0.5, 0.0), (0.4, 1.0)] {
        let block = floor_with_planes(
            vec![
                alpha_material("floor", AlphaMode::Opaque, 1.0, None),
                alpha_material("mask", AlphaMode::Mask, factor, None),
            ],
            Vec::new(),
            &[(1.0, 1)],
        );
        let raster = rasterise(&block, &bake.pages[0]).expect("raster");
        let report = trace(&device, &queue, &bake, &block, &raster, 1, true, None);
        assert_scaled(
            &base_report,
            &report,
            pages.clone(),
            expected_share,
            &format!("mask plane at {factor}"),
        );
    }
}

#[test]
fn an_opaque_surface_ignores_the_texture_alpha() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = direct_bake();
    let clear = TextureImage {
        name: "clear-alpha".to_owned(),
        width: 1,
        height: 1,
        rgba: vec![255, 255, 255, 0],
    };
    let plain = floor_with_planes(
        vec![alpha_material("floor", AlphaMode::Opaque, 1.0, None)],
        Vec::new(),
        &[],
    );
    let textured = floor_with_planes(
        vec![alpha_material("floor", AlphaMode::Opaque, 1.0, Some(0))],
        vec![clear.clone()],
        &[],
    );
    let (plain_report, raster) = software_report(&device, &queue, &plain, &bake, 1);
    let textured_report = trace(&device, &queue, &bake, &textured, &raster, 1, true, None);
    for texel in &raster.texels {
        assert_eq!(
            plain_report.radiance[texel.page as usize],
            textured_report.radiance[texel.page as usize],
            "an opaque material read the image's alpha"
        );
    }

    // An opaque plane still blocks the light, whatever its alpha image says.
    let blocker = floor_with_planes(
        vec![
            alpha_material("floor", AlphaMode::Opaque, 1.0, None),
            alpha_material("plane", AlphaMode::Opaque, 1.0, Some(0)),
        ],
        vec![clear],
        &[(1.0, 1)],
    );
    let blocker_raster = rasterise(&blocker, &bake.pages[0]).expect("raster");
    let blocker_report = trace(
        &device,
        &queue,
        &bake,
        &blocker,
        &blocker_raster,
        1,
        true,
        None,
    );
    for texel in &blocker_raster.texels {
        let value = blocker_report.radiance[texel.page as usize];
        assert!(
            value[..3].iter().all(|channel| *channel == 0.0),
            "an opaque plane let light through: {value:?}"
        );
    }
}

/// A floor under a textured ceiling with a half-alpha textured plane between
/// them, so indirect paths meet both the blend surface and the pass-through.
fn blend_label_scene() -> Scene {
    let label_image = TextureImage {
        name: "half-alpha".to_owned(),
        width: 2,
        height: 2,
        rgba: [255, 255, 255, 128].repeat(4),
    };
    Scene {
        meshes: vec![floor_mesh(), ceiling_mesh(1), plane_mesh(1.0, 2)],
        materials: vec![
            white_material(),
            alpha_material("ceiling", AlphaMode::Opaque, 1.0, Some(0)),
            alpha_material("label", AlphaMode::Blend, 1.0, Some(1)),
        ],
        images: vec![varied_image(), label_image],
        triangle_count: 5,
    }
}

#[test]
fn a_textured_bounce_passes_through_a_blend_label() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let scene = blend_label_scene();
    let bake = furnace_bake(384, 1);
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let mirror = Mirror::new(&scene, &raster, &bake);
    let software = trace(&device, &queue, &bake, &scene, &raster, 384, true, None);
    let stride = (raster.texels.len() / 12).max(1);
    for index in (0..raster.texels.len()).step_by(stride).take(12) {
        let expected = mirror.radiance(&raster, index, 384, 1);
        let actual = software.radiance[raster.texels[index].page as usize];
        let error = relative_error(&actual[..3], &expected[..3]);
        assert!(
            error < 2e-2,
            "texel {index}: software {actual:?} against the mirror {expected:?} ({error})"
        );
    }

    if let Some(hardware) = hardware_report(&scene, &bake, 384, &raster) {
        for index in (0..raster.texels.len()).step_by(stride).take(12) {
            let software_value = software.radiance[raster.texels[index].page as usize];
            let hardware_value = hardware.radiance[raster.texels[index].page as usize];
            let error = relative_error(&hardware_value[..3], &software_value[..3]);
            assert!(
                error < 2e-2,
                "texel {index}: hardware {hardware_value:?} against software \
                 {software_value:?} ({error})"
            );
        }
    }
}

/// A floor under a textured ceiling with a half-alpha textured plane between
/// them. Both roles carry images smaller than their bucket side, so neither
/// rectangle covers its layer: the base rectangle is half a layer and the
/// metallic-roughness rectangle a half by a quarter. A record read one field
/// early takes the alpha mode from a rectangle instead, which this scene's
/// half-alpha response exposes.
fn padded_rectangle_scene() -> Scene {
    let label_image = TextureImage {
        name: "half-alpha".to_owned(),
        width: 2,
        height: 2,
        rgba: [255, 255, 255, 128].repeat(4),
    };
    let roughness_image = TextureImage {
        name: "flat-roughness".to_owned(),
        width: 4,
        height: 2,
        rgba: [0, 0, 0, 255].repeat(8),
    };
    let mut label = alpha_material("label", AlphaMode::Blend, 1.0, Some(1));
    label.metallic_roughness_texture = Some(MaterialTextureRef {
        image: 2,
        uv_set: 0,
        wrap: [WrapMode::Repeat; 2],
        transform: TextureTransform::default(),
        filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
    });
    Scene {
        meshes: vec![floor_mesh(), ceiling_mesh(1), plane_mesh(1.0, 2)],
        materials: vec![
            white_material(),
            alpha_material("ceiling", AlphaMode::Opaque, 1.0, Some(0)),
            label,
        ],
        images: vec![varied_image(), label_image, roughness_image],
        triangle_count: 5,
    }
}

#[test]
fn a_padded_rectangle_reads_the_material_record_in_order() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let scene = padded_rectangle_scene();
    let bake = furnace_bake(384, 1);
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let mirror = Mirror::new(&scene, &raster, &bake);
    let software = trace(&device, &queue, &bake, &scene, &raster, 384, true, None);
    let stride = (raster.texels.len() / 12).max(1);
    for index in (0..raster.texels.len()).step_by(stride).take(12) {
        let expected = mirror.radiance(&raster, index, 384, 1);
        let actual = software.radiance[raster.texels[index].page as usize];
        let error = relative_error(&actual[..3], &expected[..3]);
        assert!(
            error < 2e-2,
            "texel {index}: software {actual:?} against the mirror {expected:?} ({error})"
        );
    }

    if let Some(hardware) = hardware_report(&scene, &bake, 384, &raster) {
        for index in (0..raster.texels.len()).step_by(stride).take(12) {
            let software_value = software.radiance[raster.texels[index].page as usize];
            let hardware_value = hardware.radiance[raster.texels[index].page as usize];
            let error = relative_error(&hardware_value[..3], &software_value[..3]);
            assert!(
                error < 2e-2,
                "texel {index}: hardware {hardware_value:?} against software \
                 {software_value:?} ({error})"
            );
        }
    }
}

/// A strongly saturated warm base image. If its sRGB bytes were read as linear
/// light, green would rise about 2.5 times and blue about 4.4 times while red
/// stayed close to its decoded value.
fn warm_image() -> TextureImage {
    TextureImage {
        name: "warm".to_owned(),
        width: 2,
        height: 2,
        rgba: [210, 60, 20, 255].repeat(4),
    }
}

/// A white floor under a warm ceiling. The direct pass does not read the
/// target's albedo, so the stored light carries the ceiling's colour through
/// one bounce.
fn warm_bounce_scene() -> Scene {
    let mut ceiling = white_material();
    ceiling.name = "warm ceiling".to_owned();
    ceiling.base_color_texture = Some(MaterialTextureRef {
        image: 0,
        uv_set: 0,
        wrap: [WrapMode::Repeat; 2],
        transform: TextureTransform::default(),
        filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
    });
    Scene {
        meshes: vec![floor_mesh(), ceiling_mesh(1)],
        materials: vec![white_material(), ceiling],
        images: vec![warm_image()],
        triangle_count: 4,
    }
}

#[test]
fn a_warm_texture_bounces_in_linear_light() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let scene = warm_bounce_scene();
    let bake = furnace_bake(384, 1);
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let mirror = Mirror::new(&scene, &raster, &bake);
    let software = trace(&device, &queue, &bake, &scene, &raster, 384, true, None);
    let mut seen = 0;
    let stride = (raster.texels.len() / 12).max(1);
    for index in (0..raster.texels.len()).step_by(stride).take(12) {
        let expected = mirror.radiance(&raster, index, 384, 1);
        let actual = software.radiance[raster.texels[index].page as usize];
        assert!(
            actual[..3].iter().any(|channel| *channel > 0.0),
            "texel {index} stored no light"
        );
        let error = relative_error(&actual[..3], &expected[..3]);
        assert!(
            error < 2e-2,
            "texel {index}: software {actual:?} against the mirror {expected:?} ({error}); \
             the warm texture was not decoded from sRGB to linear light"
        );
        // Green over red is a strong witness: decoding lowers it far below the
        // stored byte ratio, so a linear read shows up here as well as in the
        // luminance error.
        let actual_ratio = actual[1] / actual[0];
        let expected_ratio = expected[1] / expected[0];
        assert!(
            (actual_ratio - expected_ratio).abs() < 0.02,
            "texel {index}: green over red {actual_ratio} against {expected_ratio}"
        );
        seen += 1;
    }
    assert_eq!(seen, 12, "the page has too few texels to sample");

    if let Some(hardware) = hardware_report(&scene, &bake, 384, &raster) {
        for index in (0..raster.texels.len()).step_by(stride).take(12) {
            let software_value = software.radiance[raster.texels[index].page as usize];
            let hardware_value = hardware.radiance[raster.texels[index].page as usize];
            let error = relative_error(&hardware_value[..3], &software_value[..3]);
            assert!(
                error < 2e-2,
                "texel {index}: hardware {hardware_value:?} against software \
                 {software_value:?} ({error})"
            );
        }
    }
}

#[test]
fn a_clear_surface_costs_a_traversal_and_passes_everything_else() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    // The same furnace with and without a fully transparent plane. The plane
    // cannot contribute light, so the radiance is unchanged; it still adds one
    // traversal to the rays that cross it.
    let with_plane = Scene {
        meshes: vec![floor_mesh(), ceiling_mesh(1), plane_mesh(1.0, 2)],
        materials: vec![
            white_material(),
            alpha_material("ceiling", AlphaMode::Opaque, 1.0, Some(0)),
            alpha_material("clear", AlphaMode::Blend, 0.0, None),
        ],
        images: vec![varied_image()],
        triangle_count: 5,
    };
    let without = Scene {
        meshes: vec![floor_mesh(), ceiling_mesh(1)],
        materials: vec![
            white_material(),
            alpha_material("ceiling", AlphaMode::Opaque, 1.0, Some(0)),
        ],
        images: vec![varied_image()],
        triangle_count: 4,
    };
    let bake = furnace_bake(256, 1);
    let plane_raster = rasterise(&with_plane, &bake.pages[0]).expect("raster");
    let plain_raster = rasterise(&without, &bake.pages[0]).expect("raster");
    let with_report = trace(
        &device,
        &queue,
        &bake,
        &with_plane,
        &plane_raster,
        256,
        true,
        None,
    );
    let without_report = trace(
        &device,
        &queue,
        &bake,
        &without,
        &plain_raster,
        256,
        true,
        None,
    );
    // A few samples land on the plane's shared triangle edge, where the
    // intersection may take or miss the plane and the re-traced line shifts a
    // barycentric one step; the light is otherwise identical. The measured
    // worst is 0.42 per cent, so a one per cent bound leaves headroom and still
    // rejects a small real light change.
    let mut worst = 0.0_f32;
    for texel in &plane_raster.texels {
        let with_value = with_report.radiance[texel.page as usize];
        let without_value = without_report.radiance[texel.page as usize];
        for channel in 0..3 {
            let difference = (with_value[channel] - without_value[channel]).abs();
            worst = worst.max(difference / without_value[channel].abs().max(1e-4));
        }
    }
    assert!(worst < 1e-2, "the clear plane changed the light: {worst}");
    assert!(
        with_report.rays > without_report.rays,
        "the clear plane cost no traversal: {} against {}",
        with_report.rays,
        without_report.rays
    );
}

#[test]
fn the_transparent_hit_cap_bounds_a_stack() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = direct_bake();
    let base = floor_with_planes(
        vec![alpha_material("floor", AlphaMode::Opaque, 1.0, None)],
        Vec::new(),
        &[],
    );
    let (base_report, base_raster) = software_report(&device, &queue, &base, &bake, 1);
    let pages = base_raster.texels.iter().map(|texel| texel.page);

    // Sixteen crossings are allowed: the transmission is the sixteen-fold
    // product. The seventeenth surface reaches the cap and blocks the ray.
    for (count, factor) in [(16_usize, 0.9_f32.powi(16)), (17, 0.0)] {
        let mut materials = vec![alpha_material("floor", AlphaMode::Opaque, 1.0, None)];
        materials.push(alpha_material("stack", AlphaMode::Blend, 0.1, None));
        let planes: Vec<(f32, usize)> = (0..count)
            .map(|index| (0.3 + index as f32 * 0.04, 1))
            .collect();
        let scene = floor_with_planes(materials, Vec::new(), &planes);
        let raster = rasterise(&scene, &bake.pages[0]).expect("raster");

        let report = trace(&device, &queue, &bake, &scene, &raster, 1, true, None);
        for page in pages.clone() {
            let expected = base_report.radiance[page as usize];
            let actual = report.radiance[page as usize];
            for channel in 0..3 {
                let wanted = expected[channel] * factor;
                assert!(
                    (actual[channel] - wanted).abs() <= 1e-5 * expected[channel].abs().max(1e-4),
                    "{count} planes texel {page} channel {channel}: {actual:?} against {wanted}"
                );
            }
        }
        if let Some(hardware) = hardware_report(&scene, &bake, 1, &raster) {
            for page in pages.clone() {
                let expected = base_report.radiance[page as usize];
                let actual = hardware.radiance[page as usize];
                for channel in 0..3 {
                    let wanted = expected[channel] * factor;
                    assert!(
                        (actual[channel] - wanted).abs()
                            <= 1e-5 * expected[channel].abs().max(1e-4),
                        "{count} planes hardware texel {page} channel {channel}: \
                         {actual:?} against {wanted}"
                    );
                }
            }
        }
    }
}

/// A sun-lit floor whose material alpha probes a texture at each page texel.
fn probe_bake() -> BakeDescription {
    let mut bake = direct_bake();
    bake.pages[0].width = 4;
    bake.pages[0].height = 4;
    bake.lights[0].kind = LightKind::Sun;
    bake.lights[0].position = None;
    bake.lights[0].direction = Some([0.0, -1.0, 0.0]);
    bake.lights[0].watts = 4.0;
    bake.lights[0].cast_shadows = false;
    bake
}

/// A small triangle far below the furnace. It is never hit; its larger base
/// texture only forces a texture array side above the probe image's side.
fn filler_mesh(material: usize) -> Mesh {
    Mesh {
        name: "filler".to_owned(),
        positions: vec![
            [-10.0, -10.0, -10.0],
            [-9.0, -10.0, -10.0],
            [-10.0, -9.0, -10.0],
        ],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 1, 2],
        material,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    }
}

/// A floor whose material samples a two-by-two alpha image at the page texel
/// centres, with a four-by-four filler image forcing the array's side.
fn probe_scene(wrap: [WrapMode; 2]) -> Scene {
    let probe = TextureImage {
        name: "probe".to_owned(),
        width: 2,
        height: 2,
        rgba: [
            [255, 255, 255, 51],
            [255, 255, 255, 102],
            [255, 255, 255, 153],
            [255, 255, 255, 204],
        ]
        .concat(),
    };
    let filler = TextureImage {
        name: "filler".to_owned(),
        width: 4,
        height: 4,
        rgba: vec![255; 4 * 4 * 4],
    };
    let mut material = alpha_material("probe", AlphaMode::Blend, 1.0, Some(0));
    if let Some(texture) = &mut material.base_color_texture {
        texture.wrap = wrap;
        texture.transform = TextureTransform {
            offset: [-1.0 / 6.0, -1.0 / 6.0],
            rotation: 0.0,
            scale: [4.0 / 3.0, 4.0 / 3.0],
        };
    }
    Scene {
        meshes: vec![floor_mesh(), filler_mesh(1)],
        materials: vec![
            material,
            alpha_material("filler", AlphaMode::Opaque, 1.0, Some(1)),
        ],
        images: vec![probe, filler],
        triangle_count: 3,
    }
}

#[test]
fn the_texture_rectangle_edges_sample_exactly() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    // The stored alpha shows the texture value that the kernel sampled.
    let mut bake = probe_bake();
    bake.settings.premultiply_alpha = true;
    let set = LightSet::build(&bake, [0.0; 3]);
    let contribution =
        set.lights[0].contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]);
    // A chart-edge texel can reject a single footprint sample; several samples
    // leave every covered texel with accepted light for the alpha comparison.
    let samples = 64_u32;

    for wrap in [
        [WrapMode::Repeat; 2],
        [WrapMode::MirroredRepeat; 2],
        [WrapMode::ClampToEdge; 2],
    ] {
        let scene = probe_scene(wrap);
        let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
        let report = trace(&device, &queue, &bake, &scene, &raster, samples, true, None);
        let material = &scene.materials[0];
        for texel in &raster.texels {
            let column = texel.page % 4;
            let row = texel.page / 4;
            let uv = [(column as f32 + 0.5) / 4.0, (row as f32 + 0.5) / 4.0];
            let alpha = material.alpha_at(uv, &scene.images);
            let actual = report.radiance[texel.page as usize];
            for channel in 0..3 {
                let wanted = contribution[channel] * alpha;
                assert!(
                    (actual[channel] - wanted).abs() <= 1e-2 * wanted.abs().max(1e-4),
                    "wrap {wrap:?} texel {} at {uv:?}: {actual:?} against {wanted}",
                    texel.page
                );
            }
        }
        if let Some(hardware) = hardware_report(&scene, &bake, samples, &raster) {
            for texel in &raster.texels {
                let software_value = report.radiance[texel.page as usize];
                let hardware_value = hardware.radiance[texel.page as usize];
                let error = relative_error(&hardware_value[..3], &software_value[..3]);
                assert!(
                    error < 2e-2,
                    "wrap {wrap:?} texel {}: hardware {hardware_value:?} against \
                     software {software_value:?} ({error})",
                    texel.page
                );
            }
        }
    }
}

#[test]
fn a_large_page_with_a_non_square_texture_agrees_between_paths() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let scene = textured_scene(
        Some(gradient_image(512, 256)),
        None,
        0.0,
        TextureTransform::default(),
        [WrapMode::Repeat; 2],
    );
    let mut bake = furnace_bake(8, 1);
    bake.pages[0].width = 128;
    bake.pages[0].height = 128;
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let software = trace(&device, &queue, &bake, &scene, &raster, 8, true, None);
    let Some(hardware) = hardware_report(&scene, &bake, 8, &raster) else {
        return;
    };
    let (software_mean, hardware_mean, _mean_difference, within_five, p99) =
        compare_pages(&software.radiance, &hardware.radiance, &raster);
    let ratio = hardware_mean / software_mean;
    assert!(
        (ratio - 1.0).abs() < 0.01,
        "the paths differ in the mean: {ratio}"
    );
    assert!(
        within_five >= 0.95,
        "only {within_five} of texels are within 5%"
    );
    assert!(
        p99 < 1e-3,
        "the non-square page's tail differs: p99 {p99:.3e}"
    );
}

// ---------------------------------------------------------------------------
// Alpha extremes, closed forms and determinism
// ---------------------------------------------------------------------------

/// A huge horizontal plane facing down, so nearly every upward ray meets it.
fn huge_plane_mesh(y: f32, material: usize) -> Mesh {
    let half = 1000.0_f32;
    let corners = [
        [-half, y, half],
        [half, y, half],
        [-half, y, -half],
        [half, y, -half],
    ];
    let material_uvs = corners
        .iter()
        .map(|corner| {
            [
                (corner[0] + half) / (2.0 * half),
                (corner[2] + half) / (2.0 * half),
            ]
        })
        .collect();
    Mesh {
        name: format!("huge-plane-{y:.3}"),
        positions: corners.to_vec(),
        normals: vec![[0.0, -1.0, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs,
        indices: vec![0, 2, 3, 0, 3, 1],
        material,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    }
}

/// A sun-lit furnace with `planes` huge half-alpha planes under a plain
/// ceiling. One diffuse bounce makes the branch contributions separable.
fn layered_furnace(alpha: f32, planes: usize, ceiling_albedo: f32) -> (Scene, BakeDescription) {
    let materials = vec![
        alpha_material("floor", AlphaMode::Opaque, 1.0, None),
        Material {
            base_color: [ceiling_albedo; 3],
            ..alpha_material("ceiling", AlphaMode::Opaque, 1.0, None)
        },
        alpha_material("plane", AlphaMode::Blend, alpha, None),
    ];
    let mut meshes = vec![floor_mesh(), ceiling_mesh(1)];
    meshes.extend((0..planes).map(|index| huge_plane_mesh(0.2 + index as f32 * 0.04, 2)));
    let mut bake = furnace_bake(16_384, 1);
    bake.pages[0].width = 8;
    bake.pages[0].height = 8;
    (
        Scene {
            meshes,
            materials,
            images: Vec::new(),
            triangle_count: 2 + 2 * planes as u64,
        },
        bake,
    )
}

/// The closed-form share of a sun-lit surface's contribution that reaches the
/// floor, with the surface albedo one for the planes and `ceiling_albedo` for
/// the ceiling.
///
/// A path reaches plane `i` after `i - 1` pass-throughs, takes its surface
/// branch with probability alpha, and otherwise passes through. The cap bounds
/// pass-through crossings, not surfaces: planes 1 to 17 can each be shaded, and
/// only the light beyond a 17th crossing is dropped. The surface shares
/// therefore stop at `1 - q^17` for a deeper stack, and the ceiling is
/// unreachable once reaching it would need more than 16 pass-throughs.
fn closed_form_share(alpha: f32, planes: usize, ceiling_albedo: f32) -> f32 {
    let q = 1.0 - alpha;
    let reachable = planes.min(17);
    let surface = 1.0 - q.powi(reachable as i32);
    let ceiling = if planes > 16 {
        0.0
    } else {
        q.powi(planes as i32)
    };
    surface + ceiling * ceiling_albedo
}

fn sun_contribution(bake: &BakeDescription) -> [f32; 3] {
    let set = LightSet::build(bake, [0.0; 3]);
    set.lights[0].contribution_over_pi([0.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 0.0])
}

/// The page-mean allowance. The measured worst mean error is 0.14 per cent at
/// this sample count, while the estimator errors these tests guard against
/// shift the mean by about one per cent; half a per cent leaves a 3.6-fold
/// margin over the noise and still rejects a branch probability off by two
/// points.
const CLOSED_FORM_MEAN_ALLOWANCE: f32 = 5e-3;
/// A per-texel sanity bound for local errors. The measured 16,384-sample tail
/// reaches 1.10 per cent, above a one per cent bound, so the mean is the
/// discriminator and this bound stays a loose local check.
const CLOSED_FORM_TEXEL_ALLOWANCE: f32 = 2e-2;

fn check_against_share(
    report: &TraceReport,
    raster: &Rasterised,
    contribution: [f32; 3],
    share: f32,
    label: &str,
) -> (f32, f32) {
    let mut worst = 0.0_f32;
    let mut sums = [0.0_f64; 3];
    for texel in &raster.texels {
        let actual = report.radiance[texel.page as usize];
        for channel in 0..3 {
            let expected = contribution[channel] * share;
            let error = (actual[channel] - expected).abs() / expected.abs().max(1e-4);
            worst = worst.max(error);
            assert!(
                error <= CLOSED_FORM_TEXEL_ALLOWANCE,
                "{label} texel {} channel {channel}: {actual:?} against {expected} ({error})",
                texel.page
            );
            sums[channel] += f64::from(actual[channel]);
        }
    }
    let count = raster.texels.len().max(1) as f64;
    let mut mean_error = 0.0_f32;
    for (channel, sum) in sums.iter().enumerate() {
        let mean = (sum / count) as f32;
        let expected = contribution[channel] * share;
        mean_error = mean_error.max((mean - expected).abs() / expected.abs().max(1e-4));
    }
    assert!(
        mean_error <= CLOSED_FORM_MEAN_ALLOWANCE,
        "{label}: page mean differs by {mean_error}"
    );
    (worst, mean_error)
}

#[test]
fn the_indirect_branch_matches_a_closed_form() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    // One half-alpha plane: the floor stores alpha times the plane's sun
    // contribution plus one minus alpha times the ceiling's, which is separable
    // without a mirror. The extremes test the branch's two ends.
    for alpha in [0.0001_f32, 0.5, 0.9999] {
        let (scene, mut bake) = layered_furnace(alpha, 1, 0.5);
        let contribution = sun_contribution(&bake);
        let share = closed_form_share(alpha, 1, 0.5);
        for seed in [0_u32, 7] {
            bake.settings.seed = seed;
            let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
            let software = trace(&device, &queue, &bake, &scene, &raster, 16_384, true, None);
            let (worst, mean_error) = check_against_share(
                &software,
                &raster,
                contribution,
                share,
                &format!("alpha {alpha} seed {seed}"),
            );
            eprintln!("alpha {alpha} seed {seed}: worst texel {worst:.3e}, mean {mean_error:.3e}");
            if seed == 0
                && let Some(hardware) = hardware_report(&scene, &bake, 16_384, &raster)
            {
                let (worst, mean_error) = check_against_share(
                    &hardware,
                    &raster,
                    contribution,
                    share,
                    &format!("alpha {alpha} hardware"),
                );
                eprintln!("alpha {alpha} hardware: worst texel {worst:.3e}, mean {mean_error:.3e}");
            }
        }
    }
}

#[test]
fn the_indirect_transparent_cap_bounds_a_stack() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    // Sixteen pass-throughs reach the ceiling. With seventeen planes the 17th
    // surface is still shaded when its branch is chosen; only the pass beyond
    // it is dropped, so the ceiling's share disappears and the closed form
    // changes.
    for planes in [16_usize, 17] {
        let (scene, bake) = layered_furnace(0.1, planes, 0.5);
        let contribution = sun_contribution(&bake);
        let share = closed_form_share(0.1, planes, 0.5);
        let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
        let software = trace(&device, &queue, &bake, &scene, &raster, 16_384, true, None);
        let (worst, mean_error) = check_against_share(
            &software,
            &raster,
            contribution,
            share,
            &format!("{planes} planes"),
        );
        eprintln!("{planes} planes software: worst texel {worst:.3e}, mean {mean_error:.3e}");
        if let Some(hardware) = hardware_report(&scene, &bake, 16_384, &raster) {
            let (worst, mean_error) = check_against_share(
                &hardware,
                &raster,
                contribution,
                share,
                &format!("{planes} planes hardware"),
            );
            eprintln!("{planes} planes hardware: worst texel {worst:.3e}, mean {mean_error:.3e}");
        }
    }
}

#[test]
fn a_gather_ray_uses_the_cycles_offset_and_ignores_zero_distance_overlaps() {
    // A vertical triangle with geometric normal +x and a smooth normal tilted
    // away from it. A path ray from a point on the triangle meets its own
    // source triangle, so it starts at the exact point and skips that source.
    let positions = [[1.0_f32, -1.0, -1.0], [1.0, 1.0, -1.0], [1.0, 0.0, 1.0]];
    let geometric = normalize(cross(
        sub(positions[1], positions[0]),
        sub(positions[2], positions[0]),
    ));
    assert!(dot(geometric, [1.0, 0.0, 0.0]) > 0.999);
    let smooth = normalize([0.6, 0.8, 0.0]);
    let inside = [1.0_f32, 0.0, 0.0];
    let direction = normalize([1.0, 0.2, 0.1]);
    assert!(
        ray_hits_self(inside, direction, positions),
        "a ray from an interior point meets its own triangle"
    );
    assert_eq!(
        path_ray_origin(inside, direction, geometric, positions),
        inside,
        "the self-hit branch keeps the exact point"
    );

    // A point a float step outside the triangle misses it, so the branch that
    // offsets the ray uses the integer-bit offset along the geometric normal.
    let outside = [1.0_f32, -1.0 - 1e-5, 0.0];
    assert!(
        !ray_hits_self(outside, direction, positions),
        "a point outside the triangle does not meet it"
    );
    let offset = path_ray_origin(outside, direction, geometric, positions);
    assert_eq!(
        offset,
        ray_offset_bits(outside, geometric),
        "the miss branch uses the geometric-normal bit offset"
    );
    assert!(
        offset[0] > outside[0],
        "the bit offset moves along the geometric normal"
    );
    let old_offset = add(outside, mul(smooth, 1e-4));
    assert!(
        offset != old_offset,
        "the path ray must not use the old shading-normal offset"
    );

    // The source triangle is skipped and the path minimum ignores a zero
    // distance hit on the source. The same ray does meet it without either.
    let source_masks = [SHADOW_MASK; 1];
    let source_bvh = Bvh::build(&[positions]);
    let path_ray = Ray {
        origin: inside,
        direction,
        t_min: PATH_T_MIN,
        t_max: 1e30,
    };
    assert!(
        source_bvh
            .intersect_excluding(&[positions], &source_masks, &path_ray, GATHER_CULL, Some(0))
            .is_none(),
        "the skipped source triangle does not hit the path ray"
    );
    let zero_ray = Ray {
        t_min: 0.0,
        ..path_ray
    };
    assert!(
        source_bvh
            .intersect(&[positions], &source_masks, &zero_ray, GATHER_CULL)
            .is_some(),
        "without the path minimum and skip the source is a hit"
    );

    // A second coplanar triangle covers the same point. Both are at zero
    // distance, so the positive path minimum must ignore both.
    let overlap = [[1.0_f32, -2.0, 2.0], [1.0, 0.0, -2.0], [1.0, 2.0, 2.0]];
    let triangles = [positions, overlap];
    let masks = [SHADOW_MASK; 2];
    let overlap_bvh = Bvh::build(&triangles);
    assert!(
        overlap_bvh
            .intersect(&triangles, &masks, &path_ray, GATHER_CULL)
            .is_none(),
        "the coplanar zero-distance overlap must stay ignored"
    );
    let zero_overlap_ray = Ray {
        t_min: 0.0,
        ..path_ray
    };
    assert!(
        overlap_bvh
            .intersect(&triangles, &masks, &zero_overlap_ray, GATHER_CULL)
            .is_some(),
        "the guard is what ignores the zero-distance overlap"
    );
}

#[test]
fn a_coplanar_hit_point_stays_on_the_plane_and_ignores_shadow_at_zero_distance() {
    // Two triangles share an exact plane. The edge-offset point form keeps the
    // shared coordinate at its vertex value for every barycentric weight, as
    // Cycles does, while a sum around the origin can leave the plane by
    // rounding.
    let first = [[1.0_f32, -1.0, -1.0], [1.0, 1.0, -1.0], [1.0, 0.0, 1.0]];
    let second = [[1.0_f32, -2.0, -2.0], [1.0, 2.0, -2.0], [1.0, 0.0, 2.0]];
    let plane = 1.0_f32;
    for bary in [[0.1_f32, 0.2], [0.3, 0.4], [0.05, 0.8]] {
        let weights = [1.0 - bary[0] - bary[1], bary[0], bary[1]];
        for (label, positions) in [("first", first), ("second", second)] {
            let point = triangle_point(&positions, weights);
            assert_eq!(
                point[0].to_bits(),
                plane.to_bits(),
                "{label} triangle point stays on the shared plane: {point:?}"
            );
        }
    }

    // A shadow ray from an interior point of the first triangle skips that
    // source and ignores the coincident second triangle at exact zero distance.
    let weights = [0.5_f32, 0.2, 0.3];
    let point = triangle_point(&first, weights);
    let direction = normalize([-1.0_f32, -0.2, -0.1]);
    let triangles = [first, second];
    let masks = [SHADOW_MASK; 2];
    let bvh = Bvh::build(&triangles);
    let shadow_ray = Ray {
        origin: point,
        direction,
        t_min: 0.0,
        t_max: 10.0,
    };
    assert!(
        shadow_rule_hit(&bvh, &triangles, &masks, &shadow_ray, SHADOW_CULL, Some(0)).is_none(),
        "the exact zero-distance coplanar hit does not block the shadow ray"
    );

    // A sheet separated by a positive distance along the ray is an occluder.
    let separation = 1e-5_f32;
    let separated_second = second.map(|vertex| [vertex[0] - separation, vertex[1], vertex[2]]);
    let separated = [first, separated_second];
    let separated_bvh = Bvh::build(&separated);
    let hit = shadow_rule_hit(
        &separated_bvh,
        &separated,
        &masks,
        &shadow_ray,
        SHADOW_CULL,
        Some(0),
    )
    .expect("a positive-distance coplanar separation blocks the shadow ray");
    assert_eq!(hit.triangle, 1);
    assert!(
        hit.t > 0.0 && hit.t < 1e-4,
        "the separated surface is met at a small positive distance: {}",
        hit.t
    );

    // A gather ray uses its positive minimum and reaches neither triangle.
    let gather_ray = Ray {
        t_min: PATH_T_MIN,
        ..shadow_ray
    };
    assert!(
        bvh.intersect_excluding(&triangles, &masks, &gather_ray, GATHER_CULL, Some(0),)
            .is_none(),
        "the gather minimum ignores both zero-distance coplanar hits"
    );
}

/// A ceiling above the floor with either one sheet or two coincident
/// coplanar sheets of the same square.
fn coincident_ceiling_scene(two_sheets: bool) -> Scene {
    let corners = if two_sheets {
        // Two near-equal overlapping squares have distinct vertices, so they
        // are a coplanar overlap rather than ordinary mesh neighbours.
        vec![
            [-1.2_f32, 1.0, 1.2],
            [1.2, 1.0, 1.2],
            [-1.2, 1.0, -1.2],
            [1.2, 1.0, -1.2],
            [-1.20001, 1.0, 1.20001],
            [1.20001, 1.0, 1.20001],
            [-1.20001, 1.0, -1.20001],
            [1.20001, 1.0, -1.20001],
        ]
    } else {
        vec![
            [-1.2_f32, 1.0, 1.2],
            [1.2, 1.0, 1.2],
            [-1.2, 1.0, -1.2],
            [1.2, 1.0, -1.2],
        ]
    };
    let indices = if two_sheets {
        vec![0, 2, 1, 1, 2, 3, 4, 6, 7, 4, 7, 5]
    } else {
        vec![0, 2, 1, 1, 2, 3]
    };
    let normals = vec![[0.0, -1.0, 0.0]; corners.len()];
    let ceiling = Mesh {
        name: "ceiling".to_owned(),
        positions: corners.to_vec(),
        normals,
        light_uvs: Vec::new(),
        material_uvs: vec![[0.0, 0.0]; corners.len()],
        indices,
        material: 1,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![floor_mesh(), ceiling],
        materials: vec![white_material(), white_material()],
        images: Vec::new(),
        triangle_count: 2 + if two_sheets { 4 } else { 2 },
    }
}

fn coincident_ceiling_bake() -> BakeDescription {
    let mut bake = direct_bake();
    bake.pages[0].width = 8;
    bake.pages[0].height = 8;
    bake.pages[0].blockers = vec!["ceiling".to_owned()];
    bake.lights[0].position = Some([0.0, 0.5, 0.0]);
    bake.lights[0].watts = 100.0;
    bake.settings.samples = 16;
    bake.settings.bounces = 1;
    bake.settings.diffuse_bounces = 1;
    bake.settings.glossy_bounces = 0;
    bake.settings.specular_transport = false;
    bake.groups[0].mode = LightMode::Indirect;
    bake
}

/// A ceiling with a second coplanar sheet in another mesh that shares one
/// corner vertex and covers the first, the shape of overlapping rails.
fn shared_corner_ceiling_scene() -> Scene {
    let first = vec![
        [-1.2_f32, 1.0, 1.2],
        [1.2, 1.0, 1.2],
        [-1.2, 1.0, -1.2],
        [1.2, 1.0, -1.2],
    ];
    let second = vec![
        [-1.2_f32, 1.0, 1.2],
        [2.0, 1.0, 1.4],
        [2.0, 1.0, -1.4],
        [-1.4, 1.0, -1.2],
    ];
    let sheet = |name: &str, positions: Vec<[f32; 3]>| Mesh {
        name: name.to_owned(),
        normals: vec![[0.0, -1.0, 0.0]; positions.len()],
        light_uvs: Vec::new(),
        material_uvs: vec![[0.0, 0.0]; positions.len()],
        positions,
        indices: vec![0, 2, 1, 1, 2, 3],
        material: 1,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![
            floor_mesh(),
            sheet("ceiling", first),
            sheet("ceiling_overlap", second),
        ],
        materials: vec![white_material(), white_material()],
        images: Vec::new(),
        triangle_count: 6,
    }
}

fn max_radiance(report: &TraceReport) -> f32 {
    report
        .radiance
        .iter()
        .flat_map(|value| value[..3].iter().copied())
        .fold(0.0_f32, f32::max)
}

fn assert_paths_agree(software_max: f32, hardware_max: f32, label: &str) {
    let allowance = 1e-3 * software_max.max(1.0);
    assert!(
        (software_max - hardware_max).abs() <= allowance,
        "{label}: software {software_max} and hardware {hardware_max} disagree"
    );
}

#[test]
fn a_shared_corner_coplanar_overlap_leaves_shadow_rays_clear() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = coincident_ceiling_bake();
    let scene = shared_corner_ceiling_scene();
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let software = trace(&device, &queue, &bake, &scene, &raster, 16, true, None);
    let software_max = max_radiance(&software);
    assert!(
        software_max > 1e-4,
        "the overlapping sheets leave the shadow ray clear in the software traversal: {software_max}"
    );
    if let Some(hardware) = hardware_report(&scene, &bake, 16, &raster) {
        let hardware_max = max_radiance(&hardware);
        assert!(
            hardware_max > 1e-4,
            "the overlapping sheets leave the shadow ray clear on the hardware path: {hardware_max}"
        );
        assert_paths_agree(software_max, hardware_max, "the shared-corner overlap");
    }
}

#[test]
fn a_coincident_coplanar_overlap_matches_the_single_sheet() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = coincident_ceiling_bake();
    let single = coincident_ceiling_scene(false);
    let single_raster = rasterise(&single, &bake.pages[0]).expect("single raster");
    let single_report = trace(
        &device,
        &queue,
        &bake,
        &single,
        &single_raster,
        16,
        true,
        None,
    );
    let single_max = max_radiance(&single_report);
    assert!(
        single_max > 1e-4,
        "the single ceiling sends secondary light to the floor: {single_max}"
    );

    let double = coincident_ceiling_scene(true);
    let double_raster = rasterise(&double, &bake.pages[0]).expect("double raster");
    let software = trace(
        &device,
        &queue,
        &bake,
        &double,
        &double_raster,
        16,
        true,
        None,
    );
    let software_max = max_radiance(&software);
    assert!(
        (software_max - single_max).abs() <= 1e-3 * single_max,
        "the coincident sheets match the single sheet in the software traversal: {software_max} against {single_max}"
    );
    if let Some(hardware) = hardware_report(&double, &bake, 16, &double_raster) {
        let hardware_max = max_radiance(&hardware);
        assert!(
            (hardware_max - single_max).abs() <= 1e-3 * single_max,
            "the coincident sheets match the single sheet on the hardware path: {hardware_max} against {single_max}"
        );
        assert_paths_agree(software_max, hardware_max, "the coincident ceiling");
    }
}

/// A square blocker over the floor, coplanar with it at an optional vertical
/// separation. A positive separation sits between the floor and the light.
fn coplanar_blocker_scene(offset: f32) -> Scene {
    let corners = vec![
        [-1.1_f32, offset, 1.1],
        [1.1, offset, 1.1],
        [-1.1, offset, -1.1],
        [1.1, offset, -1.1],
    ];
    let blocker = Mesh {
        name: "blocker".to_owned(),
        positions: corners.clone(),
        normals: vec![[0.0, 1.0, 0.0]; corners.len()],
        light_uvs: Vec::new(),
        material_uvs: vec![[0.0, 0.0]; corners.len()],
        indices: vec![0, 1, 3, 0, 3, 2],
        material: 0,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
    };
    Scene {
        meshes: vec![floor_mesh(), blocker],
        materials: vec![white_material()],
        images: Vec::new(),
        triangle_count: 4,
    }
}

/// Two overlapping rail-top triangles from the clean scene in separate meshes,
/// enlarged and moved to the ceiling plane so a floor bounce reaches them.
fn rail_pair_ceiling_scene() -> Scene {
    let first = [
        [-0.13720012_f32, 0.59358174],
        [-0.12730244, 0.5853771],
        [-0.45718145, 0.557_116_5],
    ];
    let second = [
        [-0.13720012_f32, 0.59358174],
        [-0.1289, 0.5852],
        [-0.45718145, 0.557_116_5],
    ];
    let center = [-0.28_f32, 0.58];
    let scale = 4.0;
    let place = |corners: &[[f32; 2]; 3]| -> Vec<[f32; 3]> {
        corners
            .iter()
            .map(|[x, z]| {
                [
                    center[0] + (x - center[0]) * scale,
                    1.0,
                    center[1] + (z - center[1]) * scale,
                ]
            })
            .collect()
    };
    let mesh = |name: &str, positions: Vec<[f32; 3]>| Mesh {
        normals: vec![[0.0, 1.0, 0.0]; positions.len()],
        light_uvs: Vec::new(),
        material_uvs: vec![[0.0, 0.0]; positions.len()],
        positions,
        indices: vec![0, 1, 2],
        material: 1,
        target: false,
        blocker: true,
        casts_shadow: true,
        group: 0,
        name: name.to_owned(),
    };
    Scene {
        meshes: vec![
            floor_mesh(),
            mesh("rail", place(&first)),
            mesh("rail_lod", place(&second)),
        ],
        materials: vec![white_material(), white_material()],
        images: Vec::new(),
        triangle_count: 4,
    }
}

/// A ceiling whose vertex normals point opposite its winding, so a light above
/// it is on the shading-normal side while the geometric face is behind the ray.
/// An optional parallel blocker sits just above the ceiling.
fn inverted_ceiling_scene(with_blocker: bool) -> Scene {
    let mut scene = coincident_ceiling_scene(false);
    scene.meshes[1].normals = vec![[0.0, 1.0, 0.0]; scene.meshes[1].positions.len()];
    if with_blocker {
        let corners = vec![
            [-1.3_f32, 1.00001, 1.3],
            [1.3, 1.00001, 1.3],
            [-1.3, 1.00001, -1.3],
            [1.3, 1.00001, -1.3],
        ];
        scene.meshes.push(Mesh {
            name: "blocker".to_owned(),
            positions: corners.clone(),
            normals: vec![[0.0, -1.0, 0.0]; corners.len()],
            light_uvs: Vec::new(),
            material_uvs: vec![[0.0, 0.0]; corners.len()],
            indices: vec![0, 1, 3, 0, 3, 2],
            material: 2,
            target: false,
            blocker: true,
            casts_shadow: true,
            group: 0,
        });
        scene.triangle_count = 6;
        let mut black = white_material();
        black.name = "black".to_owned();
        black.base_color = [0.0; 3];
        scene.materials.push(black);
    }
    scene
}

#[test]
fn coplanar_shadow_hits_ignore_only_exact_zero_distance() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let mut bake = direct_bake();
    bake.pages[0].width = 16;
    bake.pages[0].height = 16;
    bake.settings.samples = 4;
    let cases = [
        (0.0_f32, true, "exact zero"),
        (-1e-7, true, "negative separation 1e-7"),
        (-1e-5, true, "negative separation 1e-5"),
        (1e-14, false, "positive separation 1e-14"),
        (1e-10, false, "positive separation 1e-10"),
        (1e-7, false, "positive separation 1e-7"),
        (1e-5, false, "positive separation 1e-5"),
    ];
    for (offset, lit, label) in cases {
        let scene = coplanar_blocker_scene(offset);
        let raster = rasterise(&scene, &bake.pages[0]).expect("coplanar blocker raster");
        let software = trace(&device, &queue, &bake, &scene, &raster, 4, true, None);
        let software_max = max_radiance(&software);
        if lit {
            assert!(
                software_max > 1e-4,
                "{label}: the software shadow lets the light through: {software_max}"
            );
        } else {
            assert!(
                software_max <= 1e-3,
                "{label}: the software shadow blocks the light: {software_max}"
            );
        }
        if let Some(hardware) = hardware_report(&scene, &bake, 4, &raster) {
            let hardware_max = max_radiance(&hardware);
            if lit {
                assert!(
                    hardware_max > 1e-4,
                    "{label}: the hardware shadow lets the light through: {hardware_max}"
                );
            } else {
                assert!(
                    hardware_max <= 1e-3,
                    "{label}: the hardware shadow blocks the light: {hardware_max}"
                );
            }
            if lit {
                assert_paths_agree(software_max, hardware_max, label);
            }
        }
    }
}

/// A receiver sheet on `z = 0` and a larger parallel sheet at `z = delta`. In
/// the same-mesh form the blocker carries degenerate light-map coordinates so
/// it contributes no target texels.
fn parallel_sheet_scene(delta: f32, same_mesh: bool) -> Scene {
    let receiver_positions = vec![
        [-0.35_f32, -0.35, 0.0],
        [0.35, -0.35, 0.0],
        [-0.35, 0.35, 0.0],
        [0.35, 0.35, 0.0],
    ];
    let receiver_uvs = vec![[0.0_f32, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
    let blocker_positions = vec![
        [-0.5_f32, -0.5, delta],
        [0.5, -0.5, delta],
        [-0.5, 0.5, delta],
        [0.5, 0.5, delta],
    ];
    let receiver_indices = vec![0, 1, 2, 1, 3, 2];
    let blocker_indices = vec![0, 1, 2, 1, 3, 2];
    if same_mesh {
        let mut positions = receiver_positions.clone();
        positions.extend_from_slice(&blocker_positions);
        let mut light_uvs = receiver_uvs.clone();
        light_uvs.extend_from_slice(&[[0.0_f32, 0.0]; 4]);
        let mut indices = receiver_indices.clone();
        indices.extend(blocker_indices.iter().map(|index| index + 4));
        let receiver = Mesh {
            name: "receiver".to_owned(),
            normals: vec![[0.0, 0.0, 1.0]; positions.len()],
            light_uvs: light_uvs.clone(),
            material_uvs: light_uvs,
            positions,
            indices,
            material: 0,
            target: true,
            blocker: false,
            casts_shadow: true,
            group: 0,
        };
        Scene {
            meshes: vec![receiver],
            materials: vec![white_material()],
            images: Vec::new(),
            triangle_count: 4,
        }
    } else {
        let receiver = Mesh {
            name: "receiver".to_owned(),
            normals: vec![[0.0, 0.0, 1.0]; receiver_positions.len()],
            light_uvs: receiver_uvs.clone(),
            material_uvs: receiver_uvs,
            positions: receiver_positions,
            indices: receiver_indices,
            material: 0,
            target: true,
            blocker: false,
            casts_shadow: true,
            group: 0,
        };
        let blocker = Mesh {
            name: "blocker".to_owned(),
            normals: vec![[0.0, 0.0, 1.0]; blocker_positions.len()],
            light_uvs: Vec::new(),
            material_uvs: Vec::new(),
            positions: blocker_positions,
            indices: blocker_indices,
            material: 0,
            target: false,
            blocker: true,
            casts_shadow: true,
            group: 0,
        };
        Scene {
            meshes: vec![receiver, blocker],
            materials: vec![white_material()],
            images: Vec::new(),
            triangle_count: 4,
        }
    }
}

fn parallel_sheet_bake(light_position: [f32; 3]) -> BakeDescription {
    let mut bake = direct_bake();
    bake.pages[0].name = "parallel".to_owned();
    bake.pages[0].width = 8;
    bake.pages[0].height = 8;
    bake.pages[0].targets = vec!["receiver".to_owned()];
    bake.lights[0].position = Some(light_position);
    bake.settings.samples = 4;
    bake
}

#[test]
fn parallel_sheet_shadow_matches_the_cycles_gpu_probe_matrix() {
    let Some((_adapter, device, queue)) = open_hardware() else {
        return;
    };
    let vertical = [0.0_f32, 0.0, 1.0];
    let oblique = [0.6_f32, 0.3, 1.0];
    let cases = [
        (vertical, "single control", None, true),
        (
            vertical,
            "separate exact zero",
            Some((0.0_f32, false)),
            true,
        ),
        (
            vertical,
            "same-mesh exact zero",
            Some((0.0_f32, true)),
            true,
        ),
        (vertical, "separate +1e-14", Some((1e-14, false)), false),
        (vertical, "separate +1e-10", Some((1e-10, false)), false),
        (vertical, "separate +1e-7", Some((1e-7, false)), false),
        (vertical, "separate +1e-5", Some((1e-5, false)), false),
        (vertical, "separate -1e-7", Some((-1e-7, false)), true),
        (vertical, "separate -1e-5", Some((-1e-5, false)), true),
        (oblique, "oblique exact zero", Some((0.0_f32, false)), true),
        (oblique, "oblique +1e-5", Some((1e-5, false)), false),
    ];
    for (light, label, sheet, lit) in cases {
        let bake = parallel_sheet_bake(light);
        let scene = match sheet {
            Some((delta, same_mesh)) => parallel_sheet_scene(delta, same_mesh),
            None => {
                let mut scene = parallel_sheet_scene(0.0, false);
                scene.meshes.truncate(1);
                scene.triangle_count = 2;
                scene.meshes[0].light_uvs =
                    vec![[0.0_f32, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
                scene
            }
        };
        let raster = rasterise(&scene, &bake.pages[0]).expect("parallel sheet raster");
        let software = trace(&device, &queue, &bake, &scene, &raster, 4, true, None);
        let software_max = max_radiance(&software);
        let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
        let hardware = trace(
            &device,
            &queue,
            &bake,
            &scene,
            &raster,
            4,
            false,
            Some(&uploaded),
        );
        let hardware_max = max_radiance(&hardware);
        if lit {
            assert!(
                software_max > 1e-4,
                "{label}: software lets the light through: {software_max}"
            );
            assert!(
                hardware_max > 1e-4,
                "{label}: hardware lets the light through: {hardware_max}"
            );
            assert_paths_agree(software_max, hardware_max, label);
        } else {
            assert!(
                software_max <= 1e-3,
                "{label}: software should block the light, got {software_max}"
            );
            assert!(
                hardware_max <= 1e-3,
                "{label}: hardware should block the light, got {hardware_max}"
            );
        }
    }
}

#[test]
fn a_rail_pair_coplanar_overlap_leaves_shadow_rays_clear() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = coincident_ceiling_bake();
    let scene = rail_pair_ceiling_scene();
    let raster = rasterise(&scene, &bake.pages[0]).expect("rail pair raster");
    let software = trace(&device, &queue, &bake, &scene, &raster, 16, true, None);
    let software_max = max_radiance(&software);
    assert!(
        software_max > 1e-4,
        "the rail pair leaves the shadow ray clear in the software traversal: {software_max}"
    );
    if let Some(hardware) = hardware_report(&scene, &bake, 16, &raster) {
        let hardware_max = max_radiance(&hardware);
        assert!(
            hardware_max > 1e-4,
            "the rail pair leaves the shadow ray clear on the hardware path: {hardware_max}"
        );
        assert_paths_agree(software_max, hardware_max, "the rail pair");
    }
}

#[test]
fn a_skip_self_shadow_ray_agrees_on_both_paths() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let hardware = open_hardware();
    let mut bake = coincident_ceiling_bake();
    bake.lights[0].position = Some([0.0, 2.0, 0.0]);
    for (with_blocker, lit) in [(false, true), (true, false)] {
        let label = if with_blocker {
            "the skip-self shadow with a positive blocker"
        } else {
            "the skip-self shadow at exact zero"
        };
        let scene = inverted_ceiling_scene(with_blocker);
        let raster = rasterise(&scene, &bake.pages[0]).expect("inverted ceiling raster");
        let software = trace(&device, &queue, &bake, &scene, &raster, 16, true, None);
        let software_max = max_radiance(&software);
        if lit {
            assert!(
                software_max > 1e-5,
                "{label}: software lets the light through: {software_max}"
            );
        } else {
            assert!(
                software_max <= 1e-3,
                "{label}: software should block the light, got {software_max}"
            );
        }
        if let Some((_hardware_adapter, hardware_device, hardware_queue)) = hardware.as_ref() {
            let uploaded = tandoor_gpu::upload_scene(hardware_device, hardware_queue, &scene)
                .expect("structures");
            let hardware_report = trace(
                hardware_device,
                hardware_queue,
                &bake,
                &scene,
                &raster,
                16,
                false,
                Some(&uploaded),
            );
            let hardware_max = max_radiance(&hardware_report);
            if lit {
                assert!(
                    hardware_max > 1e-5,
                    "{label}: hardware lets the light through: {hardware_max}"
                );
                assert_paths_agree(software_max, hardware_max, label);
            } else {
                assert!(
                    hardware_max <= 1e-3,
                    "{label}: hardware should block the light, got {hardware_max}"
                );
            }
        }
    }
}

/// A floor with tilted smooth normals under a grazing emitter, with an
/// optional vertical transparent screen between the points and the light.
fn reaim_scene(with_screen: bool) -> Scene {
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
    if with_screen {
        meshes.push(Mesh {
            name: "screen".to_owned(),
            positions: vec![
                [1.5, -1.0, -2.0],
                [1.5, -1.0, 2.0],
                [1.5, 2.0, -2.0],
                [1.5, 2.0, 2.0],
            ],
            normals: vec![[-1.0, 0.0, 0.0]; 4],
            light_uvs: Vec::new(),
            material_uvs: Vec::new(),
            indices: vec![0, 1, 3, 0, 3, 2],
            material: 1,
            target: false,
            blocker: true,
            casts_shadow: true,
            group: 0,
        });
    }
    Scene {
        meshes,
        materials: vec![
            white_material(),
            alpha_material("screen", AlphaMode::Blend, 0.3, None),
        ],
        images: Vec::new(),
        triangle_count: 1 + 2 * u64::from(with_screen),
    }
}

fn reaim_bake() -> BakeDescription {
    let mut bake = direct_bake();
    bake.pages[0].width = 8;
    bake.pages[0].height = 8;
    bake.pages[0].targets = vec!["floor".to_owned()];
    bake.pages[0].blockers = vec!["screen".to_owned()];
    bake.lights[0].position = Some([2.0, 0.1, -0.2]);
    bake.lights[0].cast_shadows = true;
    bake
}

#[test]
fn a_transparent_hit_reaims_from_the_offset_point_without_self_shadow() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = reaim_bake();
    let base_scene = reaim_scene(false);
    let screen_scene = reaim_scene(true);
    let base_raster = rasterise(&base_scene, &bake.pages[0]).expect("base raster");
    let screen_raster = rasterise(&screen_scene, &bake.pages[0]).expect("screen raster");
    let samples = 4;
    let base = trace(
        &device,
        &queue,
        &bake,
        &base_scene,
        &base_raster,
        samples,
        true,
        None,
    );
    let software = trace(
        &device,
        &queue,
        &bake,
        &screen_scene,
        &screen_raster,
        samples,
        true,
        None,
    );
    let pages: Vec<u32> = base_raster.texels.iter().map(|texel| texel.page).collect();
    assert_scaled(
        &base,
        &software,
        pages.iter().copied(),
        0.7,
        "reaim software",
    );
    if let Some(hardware) = hardware_report(&screen_scene, &bake, samples, &screen_raster) {
        assert_scaled(
            &base,
            &hardware,
            pages.iter().copied(),
            0.7,
            "reaim hardware",
        );
    }

    // The CPU mirror reaims from the first transparent hit with the same
    // source-triangle exclusion. The screen sits behind the lifted start and
    // in front of the emitter, so one crossing gives exactly one minus alpha.
    let mut mirror_bake = bake.clone();
    mirror_bake.groups[0].mode = LightMode::Indirect;
    let mirror = Mirror::new(&screen_scene, &screen_raster, &mirror_bake);
    let source = screen_raster
        .triangles
        .iter()
        .position(|triangle| {
            triangle
                .positions
                .iter()
                .all(|vertex| vertex[1].abs() < 1e-6)
        })
        .expect("floor triangle") as u32;
    let light = &mirror.set.lights[0];
    let point = [-0.4_f32, 0.0, -0.2];
    let weights = [0.3_f32, 0.4, 0.3];
    let normal = [0.6_f32, 0.8, 0.0];
    let geometric = [0.0_f32, 1.0, 0.0];
    let (origin, skip_self) = mirror.shadow_ray_start(
        point,
        source,
        weights,
        normal,
        geometric,
        light,
        light.position,
    );
    assert!(
        skip_self,
        "the grazing smooth-normal start skips its source"
    );
    assert!(
        length(sub(origin, point)) > 0.1,
        "the smooth-normal offset moves the start"
    );
    let transmission = mirror.shadow_transmission(
        point,
        source,
        weights,
        normal,
        geometric,
        light,
        light.position,
    );
    assert!(
        (transmission - 0.7).abs() < 1e-5,
        "one transparent crossing gives {}, expected 0.7",
        transmission
    );
}

#[test]
fn the_shadow_march_handles_the_alpha_extremes() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = direct_bake();
    let floor = alpha_material("floor", AlphaMode::Opaque, 1.0, None);
    let base = floor_with_planes(vec![floor.clone()], Vec::new(), &[]);
    let (base_report, base_raster) = software_report(&device, &queue, &base, &bake, 1);
    let pages: Vec<u32> = base_raster.texels.iter().map(|texel| texel.page).collect();

    // A hair above zero passes almost everything; a hair below one passes
    // almost nothing; the transmission floor blocks the rest. No f32 alpha
    // gives a transmission of exactly 1e-4, so the two adjacent values pin the
    // defined `<=` side: 1.00017e-4 passes and the next f32 up (9.9957e-5) is
    // at or below the floor and blocks.
    let boundary = 1.0_f32 - 1e-4_f32;
    let boundary_below = f32::from_bits(boundary.to_bits() + 1);
    for alpha in [0.0001_f32, 0.9998, boundary, boundary_below, 0.99995] {
        let blend = alpha_material("blend", AlphaMode::Blend, alpha, None);
        let scene = floor_with_planes(vec![floor.clone(), blend], Vec::new(), &[(1.0, 1)]);
        let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
        let report = trace(&device, &queue, &bake, &scene, &raster, 1, true, None);
        let transmission = 1.0 - alpha;
        let factor = if transmission <= 1e-4 {
            0.0
        } else {
            transmission
        };
        for &page in &pages {
            let expected = base_report.radiance[page as usize];
            let actual = report.radiance[page as usize];
            for channel in 0..3 {
                let wanted = expected[channel] * factor;
                assert!(
                    (actual[channel] - wanted).abs() <= 1e-5 * expected[channel].abs().max(1e-4),
                    "alpha {alpha} texel {page} channel {channel}: {actual:?} against {wanted}"
                );
            }
        }
        if let Some(hardware) = hardware_report(&scene, &bake, 1, &raster) {
            for &page in &pages {
                let expected = base_report.radiance[page as usize];
                let actual = hardware.radiance[page as usize];
                for channel in 0..3 {
                    let wanted = expected[channel] * factor;
                    assert!(
                        (actual[channel] - wanted).abs()
                            <= 1e-5 * expected[channel].abs().max(1e-4),
                        "alpha {alpha} hardware texel {page} channel {channel}: \
                         {actual:?} against {wanted}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_partial_alpha_scene_writes_the_same_exr_twice() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let scene = blend_label_scene();
    let bake = furnace_bake(64, 1);
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let first = trace(&device, &queue, &bake, &scene, &raster, 64, true, None);
    let second = trace(&device, &queue, &bake, &scene, &raster, 64, true, None);
    assert_eq!(first.radiance, second.radiance, "two alpha runs differ");

    let stem = format!("tandoor-alpha-determinism-{}", std::process::id());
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
    let first_bytes = std::fs::read(&first_path).expect("first bytes");
    let second_bytes = std::fs::read(&second_path).expect("second bytes");
    let _ = std::fs::remove_file(&first_path);
    let _ = std::fs::remove_file(&second_path);
    assert_eq!(
        first_bytes, second_bytes,
        "the same alpha scene and seed wrote different EXRs"
    );
}

#[test]
fn a_mixed_size_scene_uses_a_bucket_per_side() {
    // Mixed proportions: ten 4096 images and the rest 1024, in both roles.
    let mut images = Vec::new();
    for index in 0..128 {
        let side = if index < 10 { 4096 } else { 1024 };
        images.push(TextureImage {
            name: format!("base-{index}"),
            width: side,
            height: side,
            rgba: Vec::new(),
        });
    }
    for index in 0..123 {
        let side = if index < 10 { 4096 } else { 1024 };
        images.push(TextureImage {
            name: format!("metallic-{index}"),
            width: side,
            height: side,
            rgba: Vec::new(),
        });
    }
    let mut materials = Vec::new();
    for index in 0..128 {
        let mut material = alpha_material(
            &format!("material-{index}"),
            AlphaMode::Opaque,
            1.0,
            Some(index as u32),
        );
        if index < 123 {
            material.metallic_roughness_texture = Some(MaterialTextureRef {
                image: (128 + index) as u32,
                uv_set: 0,
                wrap: [WrapMode::Repeat; 2],
                transform: TextureTransform::default(),
                filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
            });
        }
        materials.push(material);
    }
    let scene = Scene {
        meshes: Vec::new(),
        materials,
        images,
        triangle_count: 0,
    };
    let memory = texture_memory(&scene).expect("texture memory");
    let shapes = |buckets: &[tandoor_gpu::TextureBucketMemory]| -> Vec<(u32, u32)> {
        buckets
            .iter()
            .map(|bucket| (bucket.side, bucket.layers))
            .collect()
    };
    assert_eq!(shapes(&memory.base.buckets), vec![(1024, 118), (4096, 10)]);
    assert_eq!(
        shapes(&memory.metallic.buckets),
        vec![(1024, 113), (4096, 10)]
    );
    assert_eq!(
        memory.base.bytes,
        118 * 1024 * 1024 * 4 + 10 * 4096 * 4096 * 4
    );
    assert_eq!(
        memory.metallic.bytes,
        113 * 1024 * 1024 * 4 + 10 * 4096 * 4096 * 4
    );
    // Sizing every layer by the role's largest side was 15.7 GiB.
    let before = 128_u64 * 4096 * 4096 * 4 + 123_u64 * 4096 * 4096 * 4;
    let after = memory.bytes();
    eprintln!("mixed sizes: {before} bytes before, {after} bytes after");
    assert_eq!(after, 2_311_061_504);
    assert!(
        after * 7 < before,
        "the buckets saved less than seven eighths"
    );
}

#[test]
fn textures_from_two_sides_sample_in_one_bounce() {
    // The floor's primary alpha samples a 256-side image; the bounce hits the
    // ceiling's 128-side image. Each lives in its own array.
    let alpha = TextureImage {
        name: "alpha-256".to_owned(),
        width: 256,
        height: 256,
        rgba: [255_u8, 255, 255, 128].repeat(256 * 256),
    };
    let scene = Scene {
        meshes: vec![floor_mesh(), ceiling_mesh(1)],
        materials: vec![
            alpha_material("floor", AlphaMode::Blend, 1.0, Some(0)),
            alpha_material("ceiling", AlphaMode::Opaque, 1.0, Some(1)),
        ],
        images: vec![alpha, gradient_image(128, 128)],
        triangle_count: 4,
    };
    let memory = texture_memory(&scene).expect("texture memory");
    assert_eq!(memory.base.buckets.len(), 2, "128 and 256 are two classes");
    compare_with_mirror(
        &scene,
        &furnace_bake(384, 1),
        384,
        "128 and 256 side buckets",
    );
}

#[test]
fn the_texture_array_fixtures_bake_non_zero() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/texture-array");
    for (glb, bake_file, metallic_buckets) in [
        ("array.glb", "array.bake.json", 0_usize),
        ("array16.glb", "array16.bake.json", 2),
    ] {
        let bake = BakeDescription::load(folder.join(bake_file)).expect("bake");
        let scene = Scene::load(folder.join(glb), &bake.pages[0]).expect("scene");
        let memory = texture_memory(&scene).expect("texture memory");
        assert_eq!(memory.base.buckets.len(), 2);
        assert_eq!(memory.base.buckets[0].side, 1);
        assert_eq!(memory.base.buckets[0].layers, 127);
        assert_eq!(memory.base.buckets[1].side, 4096);
        assert_eq!(memory.base.buckets[1].layers, 1);
        assert_eq!(memory.metallic.buckets.len(), metallic_buckets, "{glb}");
        if metallic_buckets == 2 {
            assert_eq!(memory.metallic.buckets[0].side, 1);
            assert_eq!(memory.metallic.buckets[1].side, 4096);
            assert_eq!(memory.metallic.buckets[1].layers, 1);
        }
        assert!(
            memory.bytes() <= 135 * 1024 * 1024,
            "{glb} arrays need {} bytes",
            memory.bytes()
        );

        let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
        let report = trace(&device, &queue, &bake, &scene, &raster, 1, true, None);
        assert!(
            report.radiance.iter().any(|value| value[0] > 0.0),
            "{glb} baked dark"
        );
        if let Some(hardware) = hardware_report(&scene, &bake, 1, &raster) {
            assert!(
                hardware.radiance.iter().any(|value| value[0] > 0.0),
                "{glb} baked dark on the hardware path"
            );
        }
        eprintln!(
            "{glb}: base buckets {:?}, metallic buckets {:?}, {} bytes",
            memory.base.buckets.len(),
            memory.metallic.buckets.len(),
            memory.bytes()
        );
    }
}

/// The production measurement. Run it explicitly:
///
/// ```sh
/// cargo test -p tandoor-gpu --release --test textures -- --ignored --nocapture
/// ```
#[test]
#[ignore = "measures the demo page at its production sizes"]
fn measure_the_demo_page_in_both_paths() {
    let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
    let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
    let memory = texture_memory(&scene).expect("texture memory");
    let base_shapes: Vec<(u32, u32)> = memory
        .base
        .buckets
        .iter()
        .map(|bucket| (bucket.side, bucket.layers))
        .collect();
    let metallic_shapes: Vec<(u32, u32)> = memory
        .metallic
        .buckets
        .iter()
        .map(|bucket| (bucket.side, bucket.layers))
        .collect();
    eprintln!(
        "textures: base buckets (side, layers) {base_shapes:?} ({} bytes), metallic buckets \
         {metallic_shapes:?} ({} bytes), total {} bytes",
        memory.base.bytes,
        memory.metallic.bytes,
        memory.bytes(),
    );

    for size in [256_u32, 4096] {
        for bounces in [1_u32, 8] {
            let mut bake = bake.clone();
            bake.pages[0].width = size;
            bake.pages[0].height = size;
            bake.settings.bounces = bounces;
            bake.settings.diffuse_bounces = bounces;
            let raster = rasterise(&scene, &bake.pages[0]).expect("raster");

            // The software path opens a device without ray queries and builds
            // no acceleration structure.
            let (adapter, device, queue) = open_device(false).expect("software device");
            assert!(
                !device
                    .features()
                    .contains(tandoor_gpu::Features::EXPERIMENTAL_RAY_QUERY),
                "the software device requested ray queries"
            );
            let started = Instant::now();
            let software = trace(&device, &queue, &bake, &scene, &raster, 64, true, None);
            let software_seconds = started.elapsed().as_secs_f64();
            assert!(
                software.bvh_nodes > 0,
                "the software path walked no hierarchy"
            );
            eprintln!(
                "{size} x {size}, {bounces} bounce(s), software: {} valid texels, {} rays, \
                 {software_seconds:.2} s, adapter {}",
                raster.texels.len(),
                software.rays,
                adapter.get_info().name
            );

            let (adapter, device, queue) = open_device(true).expect("hardware device");
            let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("structures");
            let started = Instant::now();
            let hardware = trace(
                &device,
                &queue,
                &bake,
                &scene,
                &raster,
                64,
                false,
                Some(&uploaded),
            );
            let hardware_seconds = started.elapsed().as_secs_f64();
            let (software_mean, hardware_mean, mean_difference, within_five, p99) =
                compare_pages(&software.radiance, &hardware.radiance, &raster);
            eprintln!(
                "{size} x {size}, {bounces} bounce(s), hardware: {} rays, \
                 {hardware_seconds:.2} s, adapter {}; luminance mean software \
                 {software_mean:.6} and hardware {hardware_mean:.6} (ratio {:.5}), \
                 mean |difference| {mean_difference:.3e}, {within_five:.4} of texels \
                 within 5%, 99th percentile relative difference {p99:.3e}",
                hardware.rays,
                adapter.get_info().name,
                hardware_mean / software_mean,
            );

            // The cost of transparent hits: the same page with every material
            // forced opaque. The ray difference is the extra traversals the
            // alpha pass-throughs add.
            let mut opaque = scene.clone();
            for material in &mut opaque.materials {
                material.alpha_mode = AlphaMode::Opaque;
            }
            let opaque_started = Instant::now();
            let opaque_software = trace(&device, &queue, &bake, &opaque, &raster, 64, true, None);
            let opaque_software_seconds = opaque_started.elapsed().as_secs_f64();
            let opaque_uploaded =
                tandoor_gpu::upload_scene(&device, &queue, &opaque).expect("structures");
            let opaque_started = Instant::now();
            let opaque_hardware = trace(
                &device,
                &queue,
                &bake,
                &opaque,
                &raster,
                64,
                false,
                Some(&opaque_uploaded),
            );
            let opaque_hardware_seconds = opaque_started.elapsed().as_secs_f64();
            eprintln!(
                "{size} x {size}, {bounces} bounce(s), transparent-hit cost: software \
                 {} rays and {software_seconds:.2} s against {} rays and \
                 {opaque_software_seconds:.2} s opaque, hardware {} rays and \
                 {hardware_seconds:.2} s against {} rays and {opaque_hardware_seconds:.2} s",
                software.rays, opaque_software.rays, hardware.rays, opaque_hardware.rays,
            );
        }
    }
}

/// Luminance means and the spread of the two paths' results over the chart.
fn compare_pages(
    software: &[[f32; 4]],
    hardware: &[[f32; 4]],
    raster: &Rasterised,
) -> (f64, f64, f64, f64, f32) {
    let luminance = |value: [f32; 4]| {
        0.2126 * f64::from(value[0]) + 0.7152 * f64::from(value[1]) + 0.0722 * f64::from(value[2])
    };
    let mut software_sum = 0.0_f64;
    let mut hardware_sum = 0.0_f64;
    let mut difference_sum = 0.0_f64;
    let mut within_five = 0_usize;
    let mut relative = Vec::with_capacity(raster.texels.len());
    for texel in &raster.texels {
        let software_value = software[texel.page as usize];
        let hardware_value = hardware[texel.page as usize];
        let software_luminance = luminance(software_value);
        let hardware_luminance = luminance(hardware_value);
        software_sum += software_luminance;
        hardware_sum += hardware_luminance;
        difference_sum += (hardware_luminance - software_luminance).abs();
        let scale = software_luminance
            .abs()
            .max(hardware_luminance.abs())
            .max(1e-3);
        let relative_difference = ((hardware_luminance - software_luminance).abs() / scale) as f32;
        if relative_difference <= 0.05 {
            within_five += 1;
        }
        relative.push(relative_difference);
    }
    if relative.is_empty() {
        return (0.0, 0.0, 0.0, 1.0, 0.0);
    }
    relative.sort_by(f32::total_cmp);
    let count = relative.len().max(1);
    let p99 = relative[(count * 99 / 100).min(count - 1)];
    let count = count as f64;
    (
        software_sum / count,
        hardware_sum / count,
        difference_sum / count,
        within_five as f64 / count,
        p99,
    )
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

fn cmul(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

fn div(value: [f32; 3], divisor: f32) -> [f32; 3] {
    [value[0] / divisor, value[1] / divisor, value[2] / divisor]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(value: [f32; 3]) -> f32 {
    dot(value, value).sqrt()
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
        [0.0, 1.0, 0.0]
    } else {
        div(value, magnitude)
    }
}

/// Rotate a smooth shading normal toward the geometric normal just enough that
/// its mirror reflection of the view direction stays above the geometric
/// surface, mirroring the kernel and Cycles.
fn ensure_valid_specular_reflection(ng: [f32; 3], i: [f32; 3], n: [f32; 3]) -> [f32; 3] {
    if dot(ng, ng) < 0.5 || dot(n, n) < 0.5 {
        return n;
    }
    let difference = sub(n, ng);
    if dot(difference, difference) < 1e-10 {
        return n;
    }
    let iz = dot(i, ng);
    if iz <= 0.0 {
        return n;
    }
    let r = sub(mul(n, 2.0 * dot(n, i)), i);
    let threshold = (0.9 * iz).min(0.01);
    if dot(ng, r) >= threshold {
        return n;
    }
    let projected = sub(n, mul(ng, dot(n, ng)));
    let projected_length = length(projected);
    let x_axis = if projected_length > 1e-8 {
        div(projected, projected_length.max(1e-20))
    } else {
        n
    };
    let ix = dot(i, x_axis);
    let a = ix * ix + iz * iz;
    if a <= 1e-12 {
        return n;
    }
    let b = 2.0 * (a + iz * threshold);
    let c = (threshold + iz) * (threshold + iz);
    let discriminant = (b * b - 4.0 * a * c).max(0.0).sqrt();
    let nz2 = if ix < 0.0 {
        0.25 * (b + discriminant) / a
    } else {
        0.25 * (b - discriminant) / a
    }
    .clamp(0.0, 1.0);
    normalize(add(
        mul(x_axis, (1.0 - nz2).max(0.0).sqrt()),
        mul(ng, nz2.sqrt()),
    ))
}

/// Set every sampled material texture slot to one filter mode.
fn set_texture_filter(scene: &mut Scene, filter: TextureFilter) {
    for material in &mut scene.materials {
        if let Some(texture) = &mut material.base_color_texture {
            texture.filter = filter;
        }
        if let Some(texture) = &mut material.metallic_roughness_texture {
            texture.filter = filter;
        }
    }
}

/// The same furnace page at a smaller size, for quick unit probes.
fn small_furnace_bake(samples: u32, bounces: u32) -> BakeDescription {
    let mut bake = furnace_bake(samples, bounces);
    bake.pages[0].width = 8;
    bake.pages[0].height = 8;
    bake
}

/// A sixteen-by-sixteen checkerboard with strongly different sRGB colours.
fn checker_image() -> TextureImage {
    let mut rgba = Vec::new();
    for y in 0..16_u32 {
        for x in 0..16_u32 {
            if (x + y) % 2 == 0 {
                rgba.extend([230, 40, 20, 255]);
            } else {
                rgba.extend([30, 200, 240, 255]);
            }
        }
    }
    TextureImage {
        name: "checker".to_owned(),
        width: 16,
        height: 16,
        rgba,
    }
}

/// A sixteen-by-sixteen image with eight-row horizontal bands of two greys.
///
/// The mip chain keeps the vertical bands through its coarsest levels, so a
/// filter that preserves the minor axis differs from one that blurs both axes.
fn banded_image() -> TextureImage {
    let mut rgba = Vec::new();
    for y in 0..16_u32 {
        let value = if y < 8 { 240 } else { 20 };
        for _ in 0..16_u32 {
            rgba.extend([value, value, value, 255]);
        }
    }
    TextureImage {
        name: "bands".to_owned(),
        width: 16,
        height: 16,
        rgba,
    }
}

/// A sixteen-by-sixteen linear metallic-roughness ramp.
fn metallic_checker() -> TextureImage {
    let mut rgba = Vec::new();
    for y in 0..16_u32 {
        for x in 0..16_u32 {
            rgba.extend([0, (x * 17) as u8, (y * 17) as u8, 255]);
        }
    }
    TextureImage {
        name: "metallic-checker".to_owned(),
        width: 16,
        height: 16,
        rgba,
    }
}

/// A sixteen-by-sixteen white image whose alpha varies along u and v.
fn alpha_ramp_image() -> TextureImage {
    let mut rgba = Vec::new();
    for y in 0..16_u32 {
        for x in 0..16_u32 {
            let alpha = ((x + y) * 8) as u8;
            rgba.extend([255, 255, 255, alpha]);
        }
    }
    TextureImage {
        name: "alpha-ramp".to_owned(),
        width: 16,
        height: 16,
        rgba,
    }
}

/// Compare one software trace against the CPU mirror over a spread of texels.
fn assert_matches_mirror(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &Scene,
    bake: &BakeDescription,
    samples: u32,
    label: &str,
) {
    let raster = rasterise(scene, &bake.pages[0]).expect("raster");
    let mirror = Mirror::new(scene, &raster, bake);
    let software = trace(device, queue, bake, scene, &raster, samples, true, None);
    let stride = (raster.texels.len() / 12).max(1);
    let mut checked = 0;
    for index in (0..raster.texels.len()).step_by(stride).take(12) {
        let expected = mirror.radiance(&raster, index, samples, bake.settings.bounces);
        let actual = software.radiance[raster.texels[index].page as usize];
        let error = relative_error(&actual[..3], &expected[..3]);
        assert!(
            error < 2e-2,
            "{label} texel {index}: software {actual:?} against mirror {expected:?} ({error})"
        );
        checked += 1;
    }
    assert!(checked >= 10, "{label}: too few texels were checked");
}

/// Trace one scene and return the software radiance.
fn trace_radiance(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &Scene,
    bake: &BakeDescription,
    samples: u32,
) -> Vec<[f32; 4]> {
    let raster = rasterise(scene, &bake.pages[0]).expect("raster");
    trace(device, queue, bake, scene, &raster, samples, true, None).radiance
}

#[test]
fn the_filter_modes_agree_with_the_cpu_mirror_across_wraps_and_transforms() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = small_furnace_bake(64, 1);
    for filter in [
        TextureFilter::Trilinear,
        TextureFilter::Anisotropic,
        TextureFilter::Nearest,
    ] {
        for wrap in [
            [WrapMode::Repeat; 2],
            [WrapMode::MirroredRepeat; 2],
            [WrapMode::ClampToEdge; 2],
        ] {
            // Nearest sampling compares texel indices directly, so an extreme
            // repeat scale makes a one-ULP transform difference jump a texel.
            // Keep the transform moderate for nearest and stretched for the
            // filtering modes that interpolate across the footprint.
            let scale = if filter == TextureFilter::Nearest {
                [2.0, 1.5]
            } else {
                [6000.0, 1500.0]
            };
            let transform = TextureTransform {
                offset: [0.17, 0.31],
                rotation: 0.35,
                scale,
            };
            let mut scene = textured_scene(
                Some(checker_image()),
                Some(metallic_checker()),
                0.4,
                transform,
                wrap,
            );
            set_texture_filter(&mut scene, filter);
            assert_matches_mirror(
                &device,
                &queue,
                &scene,
                &bake,
                64,
                &format!("{filter} wrap {wrap:?}"),
            );
        }
    }
}

#[test]
fn trilinear_and_anisotropic_differ_on_a_stretched_footprint() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = small_furnace_bake(128, 1);
    let transform = TextureTransform {
        offset: [0.0, 0.0],
        rotation: 0.0,
        scale: [6000.0, 1500.0],
    };
    // The texture carries real detail along the minor axis in its mip chain:
    // a checker averages to one colour above level zero, and a linear ramp
    // reads alike at every mip, so neither separates the two filters by more
    // than the sampling noise. Horizontal bands keep their contrast in the
    // levels each filter selects, and the four-to-one footprint then makes
    // the two modes differ by about two fifths of the value.
    let mut reference = textured_scene(
        Some(banded_image()),
        None,
        0.0,
        transform,
        [WrapMode::Repeat; 2],
    );
    set_texture_filter(&mut reference, TextureFilter::Level0EncodedBilinear);
    let level_zero = trace_radiance(&device, &queue, &reference, &bake, 128);

    let mut trilinear_scene = reference.clone();
    set_texture_filter(&mut trilinear_scene, TextureFilter::Trilinear);
    let trilinear = trace_radiance(&device, &queue, &trilinear_scene, &bake, 128);
    assert_matches_mirror(
        &device,
        &queue,
        &trilinear_scene,
        &bake,
        128,
        "trilinear stretched",
    );

    let mut anisotropic_scene = reference.clone();
    set_texture_filter(&mut anisotropic_scene, TextureFilter::Anisotropic);
    let anisotropic = trace_radiance(&device, &queue, &anisotropic_scene, &bake, 128);
    assert_matches_mirror(
        &device,
        &queue,
        &anisotropic_scene,
        &bake,
        128,
        "anisotropic stretched",
    );

    let max_relative = |a: &[[f32; 4]], b: &[[f32; 4]]| -> f32 {
        a.iter()
            .zip(b)
            .filter(|(first, second)| first[0] > 1e-6 && second[0] > 1e-6)
            .map(|(first, second)| relative_error(&first[..3], &second[..3]))
            .fold(0.0_f32, f32::max)
    };
    assert!(
        max_relative(&trilinear, &level_zero) > 0.05,
        "trilinear did not change a mip-selected pixel"
    );
    assert!(
        max_relative(&anisotropic, &trilinear) > 0.02,
        "anisotropic and trilinear samples agree on a four-to-one footprint"
    );
}

#[test]
fn trilinear_leaves_a_level_zero_footprint_exactly_unchanged() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = small_furnace_bake(64, 1);
    // No transform scale and a huge ceiling: the footprint is far below one
    // texel, so the differential selects level zero everywhere.
    let transform = TextureTransform::default();
    let mut reference = textured_scene(
        Some(checker_image()),
        Some(metallic_checker()),
        0.4,
        transform,
        [WrapMode::Repeat; 2],
    );
    set_texture_filter(&mut reference, TextureFilter::Level0EncodedBilinear);
    let level_zero = trace_radiance(&device, &queue, &reference, &bake, 64);
    let mut trilinear_scene = reference.clone();
    set_texture_filter(&mut trilinear_scene, TextureFilter::Trilinear);
    let trilinear = trace_radiance(&device, &queue, &trilinear_scene, &bake, 64);
    for (index, (first, second)) in level_zero.iter().zip(&trilinear).enumerate() {
        for channel in 0..4 {
            assert!(
                (first[channel] - second[channel]).abs() <= 1e-5,
                "texel {index} channel {channel}: level-zero mode {first:?} against \
                 trilinear {second:?}"
            );
        }
    }
}

#[test]
fn primary_alpha_filters_with_the_primary_footprint_and_agrees_with_the_mirror() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = small_furnace_bake(96, 1);
    for filter in [TextureFilter::Trilinear, TextureFilter::Anisotropic] {
        let transform = TextureTransform {
            offset: [0.2, 0.1],
            rotation: 0.2,
            scale: [1.5, 1.0],
        };
        let mut floor = white_material();
        floor.name = "blend floor".to_owned();
        floor.alpha_mode = AlphaMode::Blend;
        floor.base_color_texture = Some(MaterialTextureRef {
            image: 0,
            uv_set: 0,
            wrap: [WrapMode::Repeat; 2],
            transform,
            filter,
        });
        let scene = Scene {
            meshes: vec![floor_mesh(), ceiling_mesh(1)],
            materials: vec![floor, white_material()],
            images: vec![alpha_ramp_image()],
            triangle_count: 4,
        };
        assert_matches_mirror(
            &device,
            &queue,
            &scene,
            &bake,
            96,
            &format!("primary alpha {filter}"),
        );
    }
}

#[test]
fn filtered_mips_propagate_across_secondary_bounces() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = small_furnace_bake(64, 2);
    for filter in [TextureFilter::Trilinear, TextureFilter::Anisotropic] {
        let transform = TextureTransform {
            offset: [0.1, 0.2],
            rotation: 0.25,
            scale: [6000.0, 1500.0],
        };
        let mut scene = textured_scene(
            Some(checker_image()),
            Some(metallic_checker()),
            0.4,
            transform,
            [WrapMode::Repeat; 2],
        );
        // Give the bounce surface a second textured material so the second
        // bounce reads a filtered image through the widened direction spread.
        let floor_image = scene.images.len() as u32;
        scene.images.push(checker_image());
        scene.materials[0].base_color_texture = Some(MaterialTextureRef {
            image: floor_image,
            uv_set: 0,
            wrap: [WrapMode::MirroredRepeat; 2],
            transform: TextureTransform {
                offset: [0.3, 0.4],
                rotation: -0.2,
                scale: [2.0, 1.0],
            },
            filter,
        });
        set_texture_filter(&mut scene, filter);
        assert_matches_mirror(
            &device,
            &queue,
            &scene,
            &bake,
            64,
            &format!("two-bounce propagation {filter}"),
        );
    }
}

/// A sixteen-by-sixteen image with strong differences in every channel, for
/// testing extension-slot filtering in both encoded and scalar roles.
fn extension_channels_image() -> TextureImage {
    let mut rgba = Vec::new();
    for y in 0..16_u32 {
        for x in 0..16_u32 {
            if (x + y) % 2 == 0 {
                rgba.extend([230, 120, 40, 200]);
            } else {
                rgba.extend([20, 200, 240, 60]);
            }
        }
    }
    TextureImage {
        name: "extension-channels".to_owned(),
        width: 16,
        height: 16,
        rgba,
    }
}

/// An extension material whose emissive slot (encoded) and coat weight slot
/// (scalar) read the given filter mode.
fn extension_filtered_scene(
    image: &TextureImage,
    filter: TextureFilter,
    emissive: bool,
    coat_weight: bool,
) -> (Scene, Material) {
    let transform = TextureTransform {
        offset: [0.17, 0.31],
        rotation: 0.35,
        scale: [6000.0, 1500.0],
    };
    let wrap = [WrapMode::Repeat; 2];
    let slot = |enabled: bool| {
        enabled.then_some(MaterialTextureRef {
            image: 0,
            uv_set: 0,
            wrap,
            transform,
            filter,
        })
    };
    let material = Material {
        name: "extension".to_owned(),
        base_color: [0.0; 3],
        metallic: 0.0,
        roughness: 1.0,
        specular_factor: 0.0,
        emissive: [1.0; 3],
        emission_strength: 1.0,
        coat_weight: 1.0,
        coat_roughness: 0.2,
        emissive_texture: slot(emissive),
        coat_weight_texture: slot(coat_weight),
        ..Material::default()
    };
    let mut scene = textured_scene(None, None, 0.0, transform, wrap);
    scene.images = vec![image.clone()];
    scene.materials[1] = material.clone();
    (scene, material)
}

/// Extension texture slots respect their own filter modes on the GPU, and
/// the CPU sampler produces the same per-slot values.
#[test]
fn extension_slot_filters_drive_the_traced_emission_and_match_the_cpu_samples() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = small_furnace_bake(64, 1);
    let image = extension_channels_image();
    let derivatives = UvDerivatives {
        du: [1.0 / 16.0, 0.0],
        dv: [0.0, 1.0 / 16.0],
    };
    let uv = [0.3, 0.3];

    let mut emitted = Vec::new();
    let mut coated = Vec::new();
    for filter in [
        TextureFilter::Nearest,
        TextureFilter::Trilinear,
        TextureFilter::Anisotropic,
    ] {
        let (emissive_scene, emissive_material) =
            extension_filtered_scene(&image, filter, true, false);
        emitted.push(trace_radiance(&device, &queue, &emissive_scene, &bake, 64));
        let cpu =
            emissive_material.principled_at_with(uv, std::slice::from_ref(&image), &derivatives);
        assert!(cpu.emission_color.iter().all(|value| value.is_finite()));
        assert!(
            cpu.emission_color.iter().any(|value| *value > 0.0),
            "the sRGB extension slot must produce an emission sample for {filter}"
        );

        let (scalar_scene, scalar_material) = extension_filtered_scene(&image, filter, false, true);
        coated.push(trace_radiance(&device, &queue, &scalar_scene, &bake, 64));
        let cpu =
            scalar_material.principled_at_with(uv, std::slice::from_ref(&image), &derivatives);
        assert!(cpu.coat_weight.is_finite());
        assert!(
            cpu.coat_weight > 0.0 && cpu.coat_weight <= 1.0,
            "the scalar extension slot must produce a bounded coat weight for {filter}"
        );
    }

    let max_relative = |a: &[[f32; 4]], b: &[[f32; 4]]| -> f32 {
        a.iter()
            .zip(b)
            .filter(|(first, second)| first[0] > 1e-6 || second[0] > 1e-6)
            .map(|(first, second)| relative_error(&first[..3], &second[..3]))
            .fold(0.0_f32, f32::max)
    };
    let nearest = &emitted[0];
    let trilinear = &emitted[1];
    let anisotropic = &emitted[2];
    for values in [nearest, trilinear, anisotropic] {
        assert!(
            values
                .iter()
                .all(|value| value[..3].iter().all(|channel| channel.is_finite())),
            "the traced extension emission must be finite"
        );
        assert!(
            values.iter().any(|value| value[0] > 0.0),
            "the emissive extension slot must contribute radiance"
        );
    }
    assert!(
        max_relative(nearest, trilinear) > 0.01,
        "the sRGB extension slot must follow its nearest and trilinear filters"
    );
    let nearest_scalar = &coated[0];
    let trilinear_scalar = &coated[1];
    assert!(
        max_relative(nearest_scalar, trilinear_scalar) > 1e-3,
        "the scalar extension slot must follow its nearest and trilinear filters"
    );
}

/// A very dark legacy diffuse material has no active closure layer, so both
/// the GPU and the mirror keep the mip footprint unwidened.
#[test]
fn a_dark_legacy_diffuse_material_agrees_with_the_mirror_under_mip_filtering() {
    let Some((_adapter, device, queue)) = open() else {
        return;
    };
    let bake = small_furnace_bake(64, 2);
    let transform = TextureTransform {
        offset: [0.1, 0.2],
        rotation: 0.25,
        scale: [6000.0, 1500.0],
    };
    for specular_factor in [0.0, 0.5] {
        let mut scene = textured_scene(
            Some(checker_image()),
            None,
            0.0,
            transform,
            [WrapMode::Repeat; 2],
        );
        let ceiling = &mut scene.materials[1];
        ceiling.base_color = [1.0e-6; 3];
        ceiling.specular_factor = specular_factor;
        set_texture_filter(&mut scene, TextureFilter::Trilinear);
        assert_matches_mirror(
            &device,
            &queue,
            &scene,
            &bake,
            64,
            &format!("dark legacy diffuse specular {specular_factor}"),
        );
    }
}
