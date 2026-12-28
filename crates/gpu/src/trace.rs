//! The tracer over the valid texels of one page.
//!
//! The page is traced in bands of rows. Each band writes its valid texels into
//! the page's full radiance buffer; a band's valid texels are a contiguous
//! range because the rasteriser sorts them by page index. The dispatch plan
//! bounds each dispatch's texels and sample paths so one command stays short.
//!
//! One shared shader source serves both intersection paths. The hardware
//! variant enables ray queries and maps the instance and primitive to the flat
//! triangle. The software variant walks a binary hierarchy over the same flat
//! triangles and needs no ray-query feature. The shading, light sampling and
//! mask test are the same source in both variants.
//!
//! The hierarchy also resolves ties from a shared contact or coplanar overlap
//! (whose build order differs between processes), and confirms a hardware
//! query that reports no hit: near-edge misses stay stable across runs, and a
//! genuine miss pays a software hierarchy walk.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::time::Instant;

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use tandoor_core::RowRange;
use tandoor_core::bake::{BakeDescription, LightMode, PageLights};
use tandoor_core::bvh::{Bvh, LEAF_FLAG};
use tandoor_core::direction::DirectionLight;
use tandoor_core::light::{Extent, LightSet, kind_index};
use tandoor_core::light_tree::{LightTree, TreeNodeKind};
use tandoor_core::parallel::{for_each_chunk_mut, worker_count};
use tandoor_core::raster::Rasterised;
use tandoor_core::scene::{Material, Scene};
use tandoor_core::texture::{MaterialTextureRef, TextureFilter, TextureImage, WrapMode};
use wgpu::util::DeviceExt;

use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingResource, BindingType, Buffer, BufferBindingType, BufferDescriptor, BufferUsages,
    CommandEncoderDescriptor, ComputePassDescriptor, ComputePipelineDescriptor, Device,
    ErrorFilter, Extent3d, Origin3d, PipelineLayoutDescriptor, PollType, Queue, SamplerBindingType,
    SamplerDescriptor, ShaderModuleDescriptor, ShaderSource, ShaderStages, TexelCopyBufferLayout,
    TexelCopyTextureInfo, TextureAspect, TextureDescriptor, TextureDimension, TextureSampleType,
    TextureUsages, TextureView, TextureViewDimension,
};

use crate::host_hash;
use crate::scene::{NO_SHADOW_MASK, SHADOW_MASK, UploadedScene, canonical_vertices};

const WORKGROUP: u32 = 64;
/// The hardware path keeps each submit well under the watchdog limit.
const HARDWARE_BAND_ROWS: u32 = 512;
/// The software path walks a hierarchy, so a band covers fewer rows.
const SOFTWARE_BAND_ROWS: u32 = 256;
const EMPTY_STORAGE_BYTES: usize = 32;
const VARIANT_MARKER: &str = "// INSERT: trace_ray";
/// The high bit of a triangle's mask marks a surface that can tie with
/// another surface at the same hit distance. The ray masks use the low
/// eight bits, so the flag never selects a surface.
const AMBIGUOUS_FLAG: u32 = 0x8000_0000;
/// The high bit below the ambiguity flag marks a surface that takes part in a
/// coplanar overlap. Its rays use the deterministic hierarchy so coincident
/// sheets resolve to one triangle in every structure build.
const COPLANAR_OVERLAP_FLAG: u32 = 0x4000_0000;
/// Marks a repeated triangle that the hardware structure collapses. The
/// software hierarchy must ignore it too, so the two paths see one surface.
const DUPLICATE_FLAG: u32 = 0x2000_0000;

/// The hardware variant enables ray queries and maps an instance hit to the
/// flat triangle index.
const HARDWARE_BODY: &str = r#"
@group(0) @binding(11) var<storage, read> triangle_starts: array<u32>;
@group(0) @binding(12) var accel: acceleration_structure;

/// A hit whose smallest barycentric weight is below this value lies on an
/// edge that another triangle may also claim.
const EDGE_TIE: f32 = 0.00001;
/// A hit within this fraction of its ray distance from a triangle edge lies
/// on an edge that another triangle may also claim. The world-space check
/// protects thin triangles as well as large ones.
const EDGE_TIE_DISTANCE: f32 = 1e-5;
/// The relative and absolute bounds of the hit-distance window whose
/// candidates are compared together. The window covers the float distance
/// rounding of a tie, so every surface that any structure build could commit
/// is compared, and the choice does not depend on the build.
const TIE_WINDOW_RELATIVE: f32 = 1e-4;
const TIE_WINDOW_ABSOLUTE: f32 = 1e-4;

/// The deterministic choice over the candidates in one tie window.
struct TieChoice {
    hit: Hit,
    t: f32,
    /// One when a candidate failed the watertight test; the caller then takes
    /// the deterministic hierarchy.
    fallback: u32,
};

fn tie_window(t: f32) -> f32 {
    return max(TIE_WINDOW_ABSOLUTE, TIE_WINDOW_RELATIVE * t);
}

fn near_edge_tie(triangle: Triangle, bary: vec2f, t: f32) -> bool {
    let edge_a = triangle.p1.xyz - triangle.p0.xyz;
    let edge_b = triangle.p2.xyz - triangle.p0.xyz;
    let double_area = length(cross(edge_a, edge_b));
    let h0 = 1.0 - bary.x - bary.y;
    let h1 = bary.x;
    let h2 = bary.y;
    let edge0 = max(length(triangle.p2.xyz - triangle.p1.xyz), 1e-20);
    let edge1 = max(length(triangle.p0.xyz - triangle.p2.xyz), 1e-20);
    let edge2 = max(length(triangle.p1.xyz - triangle.p0.xyz), 1e-20);
    let edge_distance = min(
        min(abs(h0) * double_area / edge0, abs(h1) * double_area / edge1),
        abs(h2) * double_area / edge2,
    );
    let smallest = min(h0, min(h1, h2));
    return smallest < EDGE_TIE || edge_distance < EDGE_TIE_DISTANCE * max(1.0, t);
}

/// Choose the nearest surface among every hardware candidate within the tie
/// window of the committed hit.
///
/// A hardware ray query commits one triangle when surfaces tie, and the choice
/// can differ between acceleration-structure builds. Enumerating every
/// candidate in the window and comparing the watertight hit distance, then
/// the flat triangle index, makes the choice independent of the build.
fn nearest_tied_candidate(
    origin: vec3f,
    direction: vec3f,
    t_min: f32,
    t_max: f32,
    committed_t: f32,
    mask: u32,
    excluded_triangle: u32,
) -> TieChoice {
    let window_end = min(t_max, committed_t + tie_window(committed_t));
    var query: ray_query;
    rayQueryInitialize(
        &query,
        accel,
        RayDesc(RAY_FLAG_FORCE_NO_OPAQUE, mask, t_min, window_end, origin, direction),
    );
    var best = miss();
    var best_t = window_end;
    var fallback = 0u;
    while rayQueryProceed(&query) {
        let candidate = rayQueryGetCandidateIntersection(&query);
        if candidate.kind != RAY_QUERY_INTERSECTION_TRIANGLE {
            continue;
        }
        let triangle_id =
            triangle_starts[candidate.instance_index] + candidate.primitive_index;
        if triangle_id == excluded_triangle {
            continue;
        }
        let triangle = triangles[triangle_id];
        if (triangle.info.z & mask) == 0u {
            continue;
        }
        let recomputed = intersect_triangle_from(origin, direction, triangle, t_min);
        if recomputed.hit == 0u {
            fallback = 1u;
            continue;
        }
        if !(recomputed.t <= window_end) {
            continue;
        }
        if best.hit == 0u {
            best_t = recomputed.t;
            best = Hit(1u, triangle_id, recomputed.bary, recomputed.front);
            continue;
        }
        if recomputed.t < best_t
            || (recomputed.t == best_t && triangle_id < best.triangle)
        {
            best_t = recomputed.t;
            best = Hit(1u, triangle_id, recomputed.bary, recomputed.front);
        }
    }
    return TieChoice(best, best_t, fallback);
}

fn trace_ray(origin: vec3f, direction: vec3f, t_max: f32, mask: u32) -> Hit {
    var query: ray_query;
    rayQueryInitialize(&query, accel, RayDesc(0u, mask, T_MIN, t_max, origin, direction));
    while rayQueryProceed(&query) {}
    let intersection = rayQueryGetCommittedIntersection(&query);
    if intersection.kind == RAY_QUERY_INTERSECTION_NONE {
        return software_trace_ray(origin, direction, t_max, mask);
    }
    let triangle = triangle_starts[intersection.instance_index] + intersection.primitive_index;
    // A surface that can tie with another is resolved through the
    // deterministic hierarchy, which also covers structure misses at a
    // boundary.
    if (triangles[triangle].info.z & AMBIGUOUS_FLAG) != 0u {
        return software_trace_ray(origin, direction, t_max, mask);
    }
    // The hardware's barycentrics and distance rounding are not stable between
    // structure builds, so recompute from the committed triangle with the
    // watertight test the software path uses.
    let recomputed = intersect_triangle_from(origin, direction, triangles[triangle], T_MIN);
    if recomputed.hit == 0u {
        return software_trace_ray(origin, direction, t_max, mask);
    }
    let choice = nearest_tied_candidate(
        origin,
        direction,
        T_MIN,
        t_max,
        intersection.t,
        mask,
        NO_TRIANGLE,
    );
    if choice.fallback != 0u || choice.hit.hit == 0u {
        return software_trace_ray(origin, direction, t_max, mask);
    }
    let chosen = triangles[choice.hit.triangle];
    if (chosen.info.z & AMBIGUOUS_FLAG) != 0u
        || near_edge_tie(chosen, choice.hit.bary, choice.t)
    {
        return software_trace_ray(origin, direction, t_max, mask);
    }
    return choice.hit;
}

/// A shadow ray skips the triangle it starts from, as Cycles does with
/// `ray.self.prim`. Triangles are walked as candidates so the excluded hit is
/// ignored without changing the nearest accepted hit.
fn trace_shadow_ray(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    mask: u32,
    excluded_triangle: u32,
) -> Hit {
    var query: ray_query;
    rayQueryInitialize(
        &query,
        accel,
        RayDesc(RAY_FLAG_FORCE_NO_OPAQUE, mask, 0.0, t_max, origin, direction),
    );
    while rayQueryProceed(&query) {
        let candidate = rayQueryGetCandidateIntersection(&query);
        if candidate.kind == RAY_QUERY_INTERSECTION_TRIANGLE {
            let triangle =
                triangle_starts[candidate.instance_index] + candidate.primitive_index;
            if triangle != excluded_triangle {
                rayQueryConfirmIntersection(&query);
            }
        }
    }
    let intersection = rayQueryGetCommittedIntersection(&query);
    if intersection.kind == RAY_QUERY_INTERSECTION_NONE {
        return software_trace_shadow(origin, direction, t_max, mask, excluded_triangle);
    }
    let triangle = triangle_starts[intersection.instance_index] + intersection.primitive_index;
    if triangle == excluded_triangle
        || (triangles[triangle].info.z & AMBIGUOUS_FLAG) != 0u
    {
        return software_trace_shadow(origin, direction, t_max, mask, excluded_triangle);
    }
    let recomputed = intersect_triangle_from(origin, direction, triangles[triangle], 0.0);
    // A shadow hit at exact zero distance is a coplanar surface at the ray
    // origin, including the source triangle when the ray does not skip it.
    // The hardware query can report it with a tiny rounded distance, so the
    // zero check runs on the recomputed distance and the software walk
    // resolves every candidate that remains.
    if recomputed.hit == 0u || recomputed.t <= 0.0 {
        return software_trace_shadow(origin, direction, t_max, mask, excluded_triangle);
    }
    let choice = nearest_tied_candidate(
        origin,
        direction,
        0.0,
        t_max,
        intersection.t,
        mask,
        excluded_triangle,
    );
    if choice.fallback != 0u || choice.hit.hit == 0u || choice.t <= 0.0 {
        return software_trace_shadow(origin, direction, t_max, mask, excluded_triangle);
    }
    let chosen = triangles[choice.hit.triangle];
    if (chosen.info.z & AMBIGUOUS_FLAG) != 0u
        || near_edge_tie(chosen, choice.hit.bary, choice.t)
    {
        return software_trace_shadow(origin, direction, t_max, mask, excluded_triangle);
    }
    return choice.hit;
}

/// A gather ray skips its source triangle and uses the small positive path
/// minimum. The opaque query is the fast path; only a committed source hit
/// falls back to a candidate walk that ignores it.
fn trace_path_ray(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    mask: u32,
    excluded_triangle: u32,
) -> Hit {
    var query: ray_query;
    rayQueryInitialize(
        &query,
        accel,
        RayDesc(0u, mask, PATH_T_MIN, t_max, origin, direction),
    );
    while rayQueryProceed(&query) {}
    var intersection = rayQueryGetCommittedIntersection(&query);
    if intersection.kind == RAY_QUERY_INTERSECTION_NONE {
        return software_trace_path(origin, direction, t_max, mask, excluded_triangle);
    }
    var triangle = triangle_starts[intersection.instance_index] + intersection.primitive_index;
    if triangle == excluded_triangle {
        var walk: ray_query;
        rayQueryInitialize(
            &walk,
            accel,
            RayDesc(RAY_FLAG_FORCE_NO_OPAQUE, mask, PATH_T_MIN, t_max, origin, direction),
        );
        while rayQueryProceed(&walk) {
            let candidate = rayQueryGetCandidateIntersection(&walk);
            if candidate.kind == RAY_QUERY_INTERSECTION_TRIANGLE {
                let id = triangle_starts[candidate.instance_index] + candidate.primitive_index;
                if id != excluded_triangle {
                    rayQueryConfirmIntersection(&walk);
                }
            }
        }
        intersection = rayQueryGetCommittedIntersection(&walk);
        if intersection.kind == RAY_QUERY_INTERSECTION_NONE {
            return software_trace_path(origin, direction, t_max, mask, excluded_triangle);
        }
        triangle = triangle_starts[intersection.instance_index] + intersection.primitive_index;
    }
    if triangle == excluded_triangle
        || (triangles[triangle].info.z & AMBIGUOUS_FLAG) != 0u
    {
        return software_trace_path(origin, direction, t_max, mask, excluded_triangle);
    }
    let recomputed = intersect_triangle_from(origin, direction, triangles[triangle], PATH_T_MIN);
    if recomputed.hit == 0u {
        return software_trace_path(origin, direction, t_max, mask, excluded_triangle);
    }
    let choice = nearest_tied_candidate(
        origin,
        direction,
        PATH_T_MIN,
        t_max,
        intersection.t,
        mask,
        excluded_triangle,
    );
    if choice.fallback != 0u || choice.hit.hit == 0u {
        return software_trace_path(origin, direction, t_max, mask, excluded_triangle);
    }
    let chosen = triangles[choice.hit.triangle];
    if (chosen.info.z & AMBIGUOUS_FLAG) != 0u
        || near_edge_tie(chosen, choice.hit.bary, choice.t)
    {
        return software_trace_path(origin, direction, t_max, mask, excluded_triangle);
    }
    return choice.hit;
}
"#;

/// The software variant walks the binary hierarchy in the shared source.
const SOFTWARE_BODY: &str = r#"
fn trace_ray(origin: vec3f, direction: vec3f, t_max: f32, cull_mask: u32) -> Hit {
    return software_trace_ray(origin, direction, t_max, cull_mask);
}

fn trace_shadow_ray(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    cull_mask: u32,
    excluded_triangle: u32,
) -> Hit {
    return software_trace_shadow(origin, direction, t_max, cull_mask, excluded_triangle);
}

fn trace_path_ray(
    origin: vec3f,
    direction: vec3f,
    t_max: f32,
    cull_mask: u32,
    excluded_triangle: u32,
) -> Hit {
    return software_trace_path(origin, direction, t_max, cull_mask, excluded_triangle);
}
"#;

/// Build one shader variant from the shared source and the path's intersection
/// with every feature branch present.
///
/// The offline variant test calls this to validate the full source; a device
/// compiles the per-scene selection applied by `select_shader_features`.
pub fn shader_source(software: bool) -> String {
    select_shader_features(&shader_variant_source(software), ShaderFeatures::all())
}

/// Build one variant with its feature directives still in place.
fn shader_variant_source(software: bool) -> String {
    let shared = include_str!("trace.wgsl");
    let (head, tail) = shared
        .split_once(VARIANT_MARKER)
        .expect("the shared shader keeps its variant marker");
    if software {
        format!("{head}{SOFTWARE_BODY}{tail}")
    } else {
        format!("enable wgpu_ray_query;\n{head}{HARDWARE_BODY}{tail}")
    }
}

/// The shader branches and helpers a scene's materials and lights can reach.
///
/// A branch or helper whose feature is false is removed before the shader
/// reaches the device.
#[derive(Clone, Copy, Default)]
struct ShaderFeatures {
    general: bool,
    sheen: bool,
    anisotropy: bool,
    coat: bool,
    transmission: bool,
    dispersion: bool,
    subsurface: bool,
    subsurface_disk: bool,
    thin_film: bool,
    textures: bool,
    filter_modes: u32,
    mip_filtering: bool,
    debug: bool,
    general_metal: bool,
    diffuse_roughness: bool,
    thin_wall: bool,
    extra_slots: bool,
    alpha: bool,
    buckets: u8,
    single_light: bool,
    light_sphere: bool,
    light_rectangle: bool,
    light_delta: bool,
    finite_lights: bool,
    shadows: bool,
    subsurface_scalar: bool,
    subsurface_skin: bool,
    batched: bool,
    coat_tint: bool,
    general_alpha: bool,
}

impl ShaderFeatures {
    fn all() -> Self {
        Self {
            general: true,
            sheen: true,
            anisotropy: true,
            coat: true,
            transmission: true,
            dispersion: true,
            subsurface: true,
            subsurface_disk: true,
            thin_film: true,
            textures: true,
            filter_modes: 0xF,
            mip_filtering: true,
            debug: true,
            general_metal: true,
            diffuse_roughness: true,
            thin_wall: true,
            extra_slots: true,
            alpha: true,
            buckets: 0xFF,
            single_light: true,
            light_sphere: true,
            light_rectangle: true,
            light_delta: true,
            finite_lights: true,
            shadows: true,
            subsurface_scalar: true,
            subsurface_skin: true,
            batched: true,
            coat_tint: true,
            general_alpha: true,
        }
    }

    fn from_materials(materials: &[GpuMaterial]) -> Self {
        const CLOSURE_WEIGHT_CUTOFF: f32 = 1.0e-5;
        const THINFILM_THICKNESS_CUTOFF: f32 = 0.1;
        let mut features = Self::default();
        let mut transmission = false;
        let mut dispersion = false;
        for material in materials {
            let slot_texture = [
                material.emissive_meta,
                material.specular_meta,
                material.specular_color_meta,
                material.transmission_meta,
                material.coat_weight_meta,
                material.coat_roughness_meta,
                material.sheen_color_meta,
                material.sheen_roughness_meta,
            ]
            .iter()
            .any(|meta| meta[0] != NO_TEXTURE);
            let specular_tint = material.spec[0..3] != [1.0; 3];
            let general = specular_tint
                || material.spec[3] >= CLOSURE_WEIGHT_CUTOFF
                || material.general[0] != 0.0
                || material.general[2] >= CLOSURE_WEIGHT_CUTOFF
                || material.dispersion[2] >= CLOSURE_WEIGHT_CUTOFF
                || material.subsurface_params[2] >= CLOSURE_WEIGHT_CUTOFF
                || material.sheen[0] >= CLOSURE_WEIGHT_CUTOFF
                || material.sheen2[1] > THINFILM_THICKNESS_CUTOFF
                || material.params[1..4] != [0.0; 3]
                || material.normal[3] > 0.5
                || material.coat_normal[3] > 0.5
                || slot_texture;
            features.general |= general;
            features.sheen |= material.sheen[0] >= CLOSURE_WEIGHT_CUTOFF
                || material.sheen_color_meta[0] != NO_TEXTURE
                || material.sheen_roughness_meta[0] != NO_TEXTURE;
            features.anisotropy |= material.general[0] != 0.0;
            features.coat |= material.subsurface_params[2] >= CLOSURE_WEIGHT_CUTOFF
                || material.coat_weight_meta[0] != NO_TEXTURE
                || material.coat_roughness_meta[0] != NO_TEXTURE;
            transmission |= material.general[2] >= CLOSURE_WEIGHT_CUTOFF
                || material.general[3] > 0.5
                || material.transmission_meta[0] != NO_TEXTURE;
            dispersion |= material.dispersion[0] > 0.0;
            features.subsurface |= material.dispersion[2] >= CLOSURE_WEIGHT_CUTOFF;
            features.subsurface_disk |= material.dispersion[2] >= CLOSURE_WEIGHT_CUTOFF
                && material.subsurface_params[1] == 1.0;
            features.subsurface_scalar |= material.dispersion[2] >= CLOSURE_WEIGHT_CUTOFF
                && (material.subsurface_params[1] != 0.0 || material.subsurface[3] < 0.0);
            features.subsurface_skin |= material.dispersion[2] >= CLOSURE_WEIGHT_CUTOFF
                && material.subsurface_params[1] == 3.0;
            features.coat_tint |= general && material.coat[1..4] != [1.0; 3];
            features.general_alpha |= general && material.alpha[0] != 0.0;
            features.thin_film |= material.sheen2[1] > THINFILM_THICKNESS_CUTOFF;
            features.general_metal |= general && material.base[3] > CLOSURE_WEIGHT_CUTOFF;
            features.diffuse_roughness |= material.spec[3] >= CLOSURE_WEIGHT_CUTOFF;
            features.thin_wall |= material.general[3] > 0.5;
            features.extra_slots |= slot_texture;
            features.alpha |= material.alpha[0] != 0.0;
            if material.texture[0] != NO_TEXTURE {
                features.buckets |= 1 << material.buckets[0];
            }
            if material.texture[1] != NO_TEXTURE {
                features.buckets |= 1 << material.buckets[1];
            }
            for meta in [
                material.emissive_meta,
                material.specular_meta,
                material.specular_color_meta,
                material.transmission_meta,
                material.coat_weight_meta,
                material.coat_roughness_meta,
                material.sheen_color_meta,
                material.sheen_roughness_meta,
            ] {
                if meta[0] != NO_TEXTURE {
                    features.buckets |= 1 << meta[1];
                }
            }
            features.textures |= material.texture[0] != NO_TEXTURE
                || material.texture[1] != NO_TEXTURE
                || slot_texture;
            if material.texture[0] != NO_TEXTURE {
                features.filter_modes |= 1 << material.filter_mode[0];
            }
            if material.texture[1] != NO_TEXTURE {
                features.filter_modes |= 1 << material.filter_mode[1];
            }
            for meta in [
                material.emissive_meta,
                material.specular_meta,
                material.specular_color_meta,
                material.transmission_meta,
                material.coat_weight_meta,
                material.coat_roughness_meta,
                material.sheen_color_meta,
                material.sheen_roughness_meta,
            ] {
                if meta[0] != NO_TEXTURE {
                    features.filter_modes |= 1 << meta[3];
                }
            }
        }
        features.transmission = transmission;
        features.dispersion = transmission && dispersion;
        features.mip_filtering = features.filter_modes & 0b0110 != 0;
        features
    }

    fn enabled(&self, name: &str) -> bool {
        match name {
            "GENERAL" => self.general,
            "SHEEN" => self.sheen,
            "ANISOTROPY" => self.anisotropy,
            "COAT" => self.coat,
            "TRANSMISSION" => self.transmission,
            "DISPERSION" => self.dispersion,
            "SUBSURFACE" => self.subsurface,
            "SUBSURFACE_DISK" => self.subsurface_disk,
            "THIN_FILM" => self.thin_film,
            "TEXTURES" => self.textures,
            "FILTER_LEVEL0" => self.filter_modes & 1 != 0,
            "FILTER_TRILINEAR" => self.filter_modes & 2 != 0,
            "FILTER_ANISOTROPIC" => self.filter_modes & 4 != 0,
            "FILTER_NEAREST" => self.filter_modes & 8 != 0,
            "MIP_FILTERING" => self.mip_filtering,
            "DEBUG" => self.debug,
            "GENERAL_METAL" => self.general_metal,
            "DIFFUSE_ROUGHNESS" => self.diffuse_roughness,
            "THIN_WALL" => self.thin_wall,
            "EXTRA_SLOTS" => self.extra_slots,
            "ALPHA" => self.alpha,
            "TRANSPARENT_SHADOWS" => self.alpha || self.thin_wall,
            "BUCKET_0" => self.buckets & 1 != 0,
            "BUCKET_1" => self.buckets & 2 != 0,
            "BUCKET_2" => self.buckets & 4 != 0,
            "BUCKET_3" => self.buckets & 8 != 0,
            "BUCKET_4" => self.buckets & 16 != 0,
            "BUCKET_5" => self.buckets & 32 != 0,
            "BUCKET_6" => self.buckets & 64 != 0,
            "BUCKET_7" => self.buckets & 128 != 0,
            "SINGLE_LIGHT" => self.single_light,
            "LIGHT_SPHERE" => self.light_sphere,
            "LIGHT_RECTANGLE" => self.light_rectangle,
            "LIGHT_DELTA" => self.light_delta,
            "FINITE_LIGHTS" => self.finite_lights,
            "SHADOWS" => self.shadows,
            "SUBSURFACE_SCALAR" => self.subsurface_scalar,
            "SUBSURFACE_SKIN" => self.subsurface_skin,
            "BATCHED" => self.batched,
            "COAT_TINT" => self.coat_tint,
            "GENERAL_ALPHA" => self.general_alpha,
            _ => panic!("unknown shader feature {name}"),
        }
    }
}

/// Apply the shader's feature directives to one source string.
///
/// A directive line is `// #if NAME`, `// #if !NAME`, `// #else` or
/// `// #endif`. Directives nest, and their lines are removed from the result.
fn select_shader_features(source: &str, features: ShaderFeatures) -> String {
    let mut output = String::with_capacity(source.len());
    let mut stack: Vec<(bool, bool)> = Vec::new();
    for line in source.split_inclusive('\n') {
        let directive = line.trim_start();
        if let Some(condition) = directive.strip_prefix("// #if ") {
            let (name, negate) = match condition.trim().strip_prefix('!') {
                Some(name) => (name.trim(), true),
                None => (condition.trim(), false),
            };
            let enabled = features.enabled(name) != negate;
            let parent = stack.last().is_none_or(|&(active, _)| active);
            stack.push((parent && enabled, parent && enabled));
            continue;
        }
        if directive.starts_with("// #else") {
            let depth = stack.len();
            let parent = stack
                .get(depth.wrapping_sub(2))
                .is_none_or(|&(active, _)| active);
            let entry = stack.last_mut().expect("a feature #else has an #if");
            entry.0 = parent && !entry.1;
            entry.1 = entry.1 || entry.0;
            continue;
        }
        if directive.starts_with("// #endif") {
            stack.pop().expect("a feature #endif has an #if");
            continue;
        }
        if stack.iter().all(|&(active, _)| active) {
            output.push_str(line);
        }
    }
    assert!(stack.is_empty(), "all shader feature directives close");
    output
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuTriangle {
    p0: [f32; 4],
    p1: [f32; 4],
    p2: [f32; 4],
    n0: [f32; 4],
    n1: [f32; 4],
    n2: [f32; 4],
    uv0: [f32; 4],
    uv1: [f32; 4],
    uv2: [f32; 4],
    /// Material, mesh, shadow mask and a spare word.
    info: [u32; 4],
}

/// No texture layer is bound to a material slot.
const NO_TEXTURE: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuMaterial {
    /// The base colour factor's rgb and the metallic factor.
    base: [f32; 4],
    /// The roughness factor and the emissive factor; the emissive is not
    /// traced.
    params: [f32; 4],
    /// The base layer, the metallic-roughness layer and each slot's packed wrap
    /// modes. [`NO_TEXTURE`] marks a slot that reads the factor alone.
    texture: [u32; 4],
    /// The base colour transform's offset x and y and its rotation's cosine and
    /// sine.
    base_transform: [f32; 4],
    /// The base colour transform's scale x and y.
    base_scale: [f32; 4],
    /// The metallic-roughness transform's offset and rotation.
    metallic_transform: [f32; 4],
    /// The metallic-roughness transform's scale.
    metallic_scale: [f32; 4],
    /// The base colour image's rectangle in the array, as origin x and y and
    /// size x and y in layer fractions.
    base_rect: [f32; 4],
    /// The metallic-roughness image's rectangle in the array.
    metallic_rect: [f32; 4],
    /// The alpha mode (0 opaque, 1 mask, 2 blend), the mask cutoff, the base
    /// colour factor's alpha and the material IOR.
    alpha: [f32; 4],
    /// The base and metallic-roughness bucket indices, the glTF specular
    /// factor's bits and a spare word.
    buckets: [u32; 4],
    /// The base and metallic-roughness filter codes, then two spare words.
    filter_mode: [u32; 4],
    /// The specular tint's rgb and the diffuse roughness.
    spec: [f32; 4],
    /// The anisotropy amount and rotation, the transmission weight and the
    /// thin-wall flag.
    general: [f32; 4],
    /// The dispersion scale and Abbe number, the subsurface weight and scale.
    dispersion: [f32; 4],
    /// The subsurface radius's rgb and the subsurface anisotropy.
    subsurface: [f32; 4],
    /// The subsurface IOR, its method code, the coat weight and roughness.
    subsurface_params: [f32; 4],
    /// The coat IOR and the coat tint's rgb.
    coat: [f32; 4],
    /// The sheen weight and roughness and the sheen tint's red and green.
    sheen: [f32; 4],
    /// The sheen tint's blue, the thin-film thickness and IOR and the emission
    /// strength.
    sheen2: [f32; 4],
    /// The shading normal override's xyz and a valid flag.
    normal: [f32; 4],
    /// The coat normal override's xyz and a valid flag.
    coat_normal: [f32; 4],
    /// Each extra texture slot's layer, bucket, wrap packing and filter mode
    /// code.
    emissive_meta: [u32; 4],
    emissive_xform: [f32; 4],
    emissive_scale: [f32; 4],
    specular_meta: [u32; 4],
    specular_xform: [f32; 4],
    specular_scale: [f32; 4],
    specular_color_meta: [u32; 4],
    specular_color_xform: [f32; 4],
    specular_color_scale: [f32; 4],
    transmission_meta: [u32; 4],
    transmission_xform: [f32; 4],
    transmission_scale: [f32; 4],
    coat_weight_meta: [u32; 4],
    coat_weight_xform: [f32; 4],
    coat_weight_scale: [f32; 4],
    coat_roughness_meta: [u32; 4],
    coat_roughness_xform: [f32; 4],
    coat_roughness_scale: [f32; 4],
    sheen_color_meta: [u32; 4],
    sheen_color_xform: [f32; 4],
    sheen_color_scale: [f32; 4],
    sheen_roughness_meta: [u32; 4],
    sheen_roughness_xform: [f32; 4],
    sheen_roughness_scale: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuLight {
    /// The position in xyz and the emitting radius in w.
    position: [f32; 4],
    /// The linear colour in rgb.
    color: [f32; 4],
    /// Toward a sun, the axis of a spot, or the emitting normal of an area.
    direction: [f32; 4],
    /// The kind, the outer cone cosine, the spot blend width and the power.
    params: [f32; 4],
    /// The shadow flag, a spare word (the range is not applied), and the
    /// area's width and height.
    params2: [f32; 4],
    /// The indirect tree emitter index, a spare word, the emitter extent and
    /// a spare word.
    params3: [f32; 4],
    /// The unit direction of an area light's width side, in xyz.
    width_axis: [f32; 4],
}

/// The packed Cycles light tree node, matching the shader's `LightTreeNode`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct GpuLightTreeNode {
    /// xyz bounding minimum, w energy.
    bbox_min: [f32; 4],
    /// xyz bounding maximum, w theta_o.
    bbox_max: [f32; 4],
    /// xyz cone axis, w theta_e.
    bcone_axis: [f32; 4],
    /// x node type (0 inner, 1 leaf, 2 distant), y left or first emitter, z
    /// right or emitter count, w bit trail.
    link: [u32; 4],
}

/// The packed Cycles light tree emitter, matching the shader's
/// `LightTreeEmitter`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct GpuLightTreeEmitter {
    /// x energy, y theta_o, z theta_e.
    cone_energy: [f32; 4],
    /// x light index, y bit trail.
    info: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    width: u32,
    height: u32,
    samples: u32,
    seed: u32,
    page_start: u32,
    page_end: u32,
    light_count: u32,
    bounces: u32,
    /// The depth a path may follow the diffuse lobe.
    diffuse_bounces: u32,
    /// The depth a path may follow the specular lobe.
    glossy_bounces: u32,
    cull_mask: u32,
    direct_count: u32,
    direction_count: u32,
    /// Nonzero when the outside-hit distance histogram runs.
    footprint_distance: u32,
    clamp: f32,
    direction_offset: f32,
    /// The squared radius of the loader's padding ring, in bake-page texels.
    band_squared: f32,
    /// The first sample index of this batch and the page's total sample count.
    /// A batch covers `samples` paths starting at `sample_start`.
    sample_start: u32,
    total_samples: u32,
    /// One when the page accumulates its sample batches in the batch buffers.
    batched: u32,
    /// One when the batch writes the chunk's accumulated radiance.
    finalize: f32,
    /// One when the per-path contribution diagnostic runs.
    debug_dump: u32,
    /// The listed page texels for the diagnostic.
    debug_texel_count: u32,
    /// The path cap for the diagnostic.
    debug_path_limit: u32,
    /// The record cap for the diagnostic.
    debug_record_limit: u32,
    /// One when a path may carry specular transport.
    specular_transport: u32,
    /// Root index of the indirect light tree, or u32::MAX when empty.
    light_tree_root: u32,
    /// Root index of the direct light tree, or u32::MAX when empty.
    direct_tree_root: u32,
    /// The number of selected finite lights that can be forward-hit.
    finite_light_count: u32,
    /// One when any material slot selects a mip-filtering mode.
    texture_mip_filtering: u32,
    /// One when any scene material has a nonzero emissive colour and strength.
    has_emissive: u32,
    /// The probe entry's trace function: zero primary, one shadow, two path.
    probe_kind: u32,
    /// The triangle the probe's shadow or path query skips.
    probe_excluded_triangle: u32,
    /// One when a texel stores its light times its own alpha.
    premultiply_alpha: u32,
}

/// One light of the direction map, as the kernel reads it.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuDirectionLight {
    /// The place in xyz and the shadow flag in w.
    position: [f32; 4],
    /// A sun's travel direction, a spot's axis toward the surface, or an area
    /// light's emitting normal.
    direction: [f32; 4],
    /// The linear colour in rgb.
    color: [f32; 4],
    /// The kind, the intensity, the range and the inner cone cosine.
    params: [f32; 4],
    /// The outer cone cosine, the area width and height, and the samples a side.
    params2: [f32; 4],
    /// The unit direction of an area light's width side, in xyz.
    width_axis: [f32; 4],
}

/// One ray for the hardware and software hit comparison.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct ProbeRay {
    /// The origin in xyz and the maximum distance in w.
    pub origin: [f32; 4],
    /// The direction in xyz.
    pub direction: [f32; 4],
}

/// The nearest triangle that one probe ray met, with its material sample.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Pod, Zeroable)]
pub struct ProbeHit {
    /// The flat triangle index, or `u32::MAX` for a miss.
    pub triangle: u32,
    /// Nonzero when the ray met the front face.
    pub front_face: u32,
    /// The barycentric weights of the second and third vertices.
    pub bary: [f32; 2],
    /// The material coordinate at the hit.
    pub uv: [f32; 2],
    /// The owning material index.
    pub material: u32,
    /// Alignment padding.
    pub pad: u32,
    /// The sampled base colour with alpha in the fourth channel.
    pub base: [f32; 4],
    /// Roughness, metalness, the material IOR and alpha.
    pub factors: [f32; 4],
}

/// The floats in one per-path diagnostic record.
///
/// The slots are the page, path, bounce, a spare, the chosen light and its
/// selection inverse (0 to 5), the sampled light contribution RGB (6 to 8), the diffuse
/// albedo RGB (9 to 11), the specular lobe RGB (12 to 14), the path throughput
/// RGB (15 to 17), the value entering the shadow and clamp step RGB (18 to 20),
/// the sampled RGB (21 to 23), the hit point xyz (24 to 26), the hit normal xyz
/// (27 to 29), one when the path has taken a specular continuation (30) and a
/// reserved slot (31).
pub const DEBUG_STRIDE: usize = 32;

/// The selected page texels and caps for the per-path diagnostic.
#[derive(Debug, Clone, Copy)]
pub struct DebugInputs<'a> {
    /// The page texels whose paths are recorded.
    pub texels: &'a [u32],
    /// The paths of each texel to record, from path zero.
    pub path_limit: u32,
    /// The most records the buffer holds.
    pub record_limit: u32,
}

/// The per-path light-sample records, in append order.
#[derive(Debug, Clone, Default)]
pub struct DebugDump {
    /// The records, each [`DEBUG_STRIDE`] floats wide.
    pub records: Vec<f32>,
    /// The number of records written before the cap.
    pub count: u32,
}

/// The page, scene and bake description that one trace reads.
///
/// `uploaded` holds the acceleration structures. The hardware path needs it;
/// the software path does not.
pub struct TraceInputs<'a> {
    pub uploaded: Option<&'a UploadedScene>,
    pub scene: &'a Scene,
    pub raster: &'a Rasterised,
    pub bake: &'a BakeDescription,
    /// The page's name, used by the fault labels.
    pub page_name: &'a str,
    /// The page's resolved lights, after its group filter and each light's
    /// mode. The kernel uploads exactly these records.
    pub lights: &'a PageLights<'a>,
    /// The direction map, when the bake makes one.
    pub direction: Option<DirectionInputs<'a>>,
    /// Record the distance bands and the beyond-ring counts. A production bake
    /// sets this so the manifest can state the banded footprint rule; the
    /// facade keeps the per-hit histogram in its report only when asked.
    pub footprint_distance: bool,
    /// The diagnostic row range, or none for the full page. A row-range trace
    /// runs only the full-width bands that intersect these rows, so the probe
    /// can reproduce the page's values there without tracing the rest.
    pub rows: Option<RowRange>,
}

/// The direction page and the lights that build it.
///
/// The page is rasterised at the direction size and carries its own covered
/// mask. The lights are the request's set, already reduced to the values the
/// weight reads and with the requested range cut applied.
#[derive(Debug, Clone, Copy)]
pub struct DirectionInputs<'a> {
    pub raster: &'a Rasterised,
    pub lights: &'a [DirectionLight],
}

/// One band's timing.
#[derive(Debug, Clone)]
pub struct BandTiming {
    pub rows: (u32, u32),
    pub texels: u32,
    pub seconds: f64,
}

/// The trace stopped because the caller asked it to.
#[derive(Debug, Clone, Copy)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the trace was cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// What one page's trace measured and produced.
#[derive(Debug, Clone)]
pub struct TraceReport {
    pub width: u32,
    pub height: u32,
    pub samples: u32,
    /// The diffuse bounces the kernel traced.
    pub bounces: u32,
    /// The page lights the kernel uploaded.
    pub light_count: u32,
    /// The lights the direct pass sampled.
    pub direct_count: u32,
    pub software: bool,
    pub radiance: Vec<[f32; 4]>,
    pub rays: u64,
    /// The radiance pass's paths and shadow rays that the limit of sixteen
    /// transparent crossings ended while they still carried light.
    ///
    /// The light beyond the limit is missing from the page. A ray whose light
    /// has already fallen below the transmission floor is not counted.
    pub capped_rays: u64,
    /// The most rays one radiance dispatch cast. A slow adapter drops a long
    /// command, so this is the size that the dispatch budgets hold down.
    pub peak_dispatch_rays: u64,
    pub seconds: f64,
    pub bands: Vec<BandTiming>,
    /// The page rows the trace covered: the full page normally, or the whole
    /// bands intersecting a diagnostic row range.
    pub traced_rows: (u32, u32),
    /// The secondary-hit counts that the chart mask produced.
    pub footprint: FootprintCounts,
    /// The checked and outside counts for each target, in target order. Every
    /// target the scene holds is present, including one with no hits.
    pub targets: Vec<TargetFootprint>,
    /// The number of software hierarchy nodes, or 0 for the hardware path.
    pub bvh_nodes: usize,
    /// The deterministic hierarchy's build time.
    pub bvh_seconds: f64,
    /// The direction map, when the bake made one.
    pub direction: Option<DirectionTrace>,
    /// The outside-hit distance histogram, when the diagnostic was asked for.
    pub footprint_distance: Option<FootprintDistance>,
    /// The largest mip level index any texture bucket allocated.
    pub texture_max_level: u32,
}

/// What one direction pass measured and produced.
#[derive(Debug, Clone)]
pub struct DirectionTrace {
    /// The direction page's side in texels.
    pub width: u32,
    pub height: u32,
    /// One vector for each page texel. A texel outside every chart, or one
    /// that no light reaches, holds zero.
    pub directions: Vec<[f32; 4]>,
    /// The page texels that a packed chart covers.
    pub covered_texels: u64,
    /// The covered texels that stored zero.
    pub zero_vectors: u64,
    /// The shadow rays the pass cast.
    pub rays: u64,
    /// The shadow rays that the limit of sixteen transparent crossings ended
    /// while they still carried light.
    pub capped_rays: u64,
    /// The pass's measured time, in seconds.
    pub seconds: f64,
}

/// The footprint check's counts for one page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FootprintCounts {
    /// Secondary hits on target surfaces, which the engine samples through
    /// the page.
    pub checked_hits: u64,
    /// Checked hits whose light-map coordinate fell outside every packed
    /// chart, or outside the page.
    pub outside_chart_hits: u64,
    /// The chart mask's bytes: one bit for each page texel.
    pub mask_bytes: u64,
}

impl FootprintCounts {
    /// The outside-chart hits as a share of the checked hits.
    pub fn outside_share(&self) -> f64 {
        if self.checked_hits == 0 {
            0.0
        } else {
            self.outside_chart_hits as f64 / self.checked_hits as f64
        }
    }
}

/// The footprint counts for one target mesh.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TargetFootprint {
    /// The scene mesh index of the target.
    pub mesh: u32,
    /// Secondary hits on the target surface.
    pub checked_hits: u64,
    /// Checked hits whose light-map coordinate fell outside every chart.
    pub outside_chart_hits: u64,
}

impl TargetFootprint {
    /// The outside-chart hits as a share of the target's checked hits.
    pub fn outside_share(&self) -> f64 {
        if self.checked_hits == 0 {
            0.0
        } else {
            self.outside_chart_hits as f64 / self.checked_hits as f64
        }
    }
}

/// The number of distance buckets: below 1, 2, 3, 8 and 16 texels, then 16 or
/// more.
pub const FOOTPRINT_DISTANCE_BUCKETS: usize = 6;

/// The bucket words plus the beyond-band counter for one target or the page.
pub const FOOTPRINT_DISTANCE_WORDS: usize = FOOTPRINT_DISTANCE_BUCKETS + 1;

/// The outside-hit distance histogram for one page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FootprintDistance {
    /// One record for each target, in target order.
    pub targets: Vec<TargetFootprintDistance>,
    /// The page's counts over every target.
    pub buckets: [u64; FOOTPRINT_DISTANCE_BUCKETS],
    /// The page's outside hits beyond the loader's padding ring.
    pub beyond_band_hits: u64,
}

/// One target's outside-hit distance buckets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetFootprintDistance {
    /// The scene mesh index of the target.
    pub mesh: u32,
    /// The target's name.
    pub name: String,
    /// Counts for distances below 1, 2, 3, 8 and 16 texels, then 16 or more.
    pub buckets: [u64; FOOTPRINT_DISTANCE_BUCKETS],
    /// The target's outside hits beyond the loader's padding ring.
    pub beyond_band_hits: u64,
}

/// The most counted hits one sample path can make in one bounce: a full
/// transparent march plus the shaded surface. It mirrors the shader's
/// transparent-hit limit.
const FOOTPRINT_HITS_PER_BOUNCE: u64 = 17;

/// The most compact texels one software dispatch may trace.
///
/// A slow adapter can drop part of a long compute command with no error. The
/// software hierarchy executes a traversal loop for every ray, so its dispatch
/// limit is tighter than the hardware path's. It is a geometry proxy, not a
/// measured execution-time limit: bounces, light count and transparent hits
/// add work per texel that it does not count.
const MAX_DISPATCH_TEXELS_SOFTWARE: usize = 2_048;

/// The most compact texels one hardware dispatch may trace.
///
/// The hardware path needs enough workgroups per dispatch to hide ray-query
/// latency; a chunk that is too narrow lowers throughput sharply. The path
/// budget bounds the work when a page has many samples, so this limit only
/// bounds low-sample and single-sample bands. It is an uncalibrated proxy and
/// does not model the cost of a path or the light count.
const MAX_DISPATCH_TEXELS_HARDWARE: usize = 65_536;

/// The most sample paths one dispatch may trace, counted as texels times the
/// samples in the dispatch.
///
/// One sample traces its direct light and its path, and both follow the
/// dispatch's sample range, so the count bounds the two passes alike. A
/// direct dispatch carries all of a page's samples. When keeping that width
/// would put more paths than this in one dispatch, a page with samples at or
/// below the sample batch takes the chunk-local batch path so the dispatch
/// stays wide while its sample batch shrinks. A direction dispatch counts one
/// shadow ray for each emitter sample against the same limit. This is an
/// uncalibrated proxy and does not model the cost of a path or the light count.
const MAX_DISPATCH_PATHS: u64 = 4_000_000;

/// The bytes of a dispatch's ray counts: the rays traced and the capped ones.
const RAY_COUNTS_BYTES: u64 = 8;
/// The bytes of a dispatch's ray counts and its shaded-texel count.
const DISPATCH_COUNTS_BYTES: u64 = RAY_COUNTS_BYTES + 4;

/// What one dispatch counted.
struct DispatchCounts {
    traced: u64,
    capped: u64,
    shaded: u64,
}

/// Read the counts that [`GpuTrace::copy_dispatch_counts`] left in a buffer.
fn read_dispatch_counts(device: &Device, readback: &Buffer) -> Result<DispatchCounts> {
    let counts = read_values::<u32>(device, readback, DISPATCH_COUNTS_BYTES)?;
    Ok(DispatchCounts {
        traced: u64::from(counts[0]),
        capped: u64::from(counts[1]),
        shaded: u64::from(counts[2]),
    })
}

/// The most rays that one sample can lose to the crossing limit in one bounce:
/// the shadow rays of a surface and of its subsurface exit. A sample's own path
/// and its direct shadow ray count as one bounce more.
const CAPPED_RAYS_PER_BOUNCE: u64 = 2;
// [`dispatch_plan`] keeps the footprint hits of a chunk's samples inside a
// 32-bit counter, counted over the same bounces, so the capped rays fit too.
const _: () = assert!(CAPPED_RAYS_PER_BOUNCE <= FOOTPRINT_HITS_PER_BOUNCE);

/// The dispatch budgets for one intersection path.
fn dispatch_limits(software: bool) -> (usize, u64) {
    let texels = if software {
        MAX_DISPATCH_TEXELS_SOFTWARE
    } else {
        MAX_DISPATCH_TEXELS_HARDWARE
    };
    (texels, MAX_DISPATCH_PATHS)
}

/// How one trace divides a band's texels and samples across dispatches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DispatchPlan {
    chunk_texels: usize,
    sample_batch: u32,
    batched: bool,
}

/// Choose the texel chunk and sample batch for one trace.
///
/// The chunk stays inside the 32-bit footprint counter bound for the page's
/// total samples and the texel and path budgets. When a direct dispatch's
/// sample count would narrow its chunk below a quarter of the texel budget,
/// the batch path keeps the chunk wide and divides the samples instead.
/// The one-texel floor lets a test budget below one texel's estimate still
/// force a chunk; a direct dispatch with more samples than the path budget
/// likewise keeps one chunk and reports paths above the budget.
fn dispatch_plan(
    samples: u32,
    bounces: u32,
    sample_batch: u32,
    max_band_texels: usize,
    max_texels: usize,
    max_paths: u64,
) -> Result<DispatchPlan> {
    anyhow::ensure!(samples > 0, "the sample count must be above 0");
    anyhow::ensure!(sample_batch > 0, "the sample batch must be above 0");
    anyhow::ensure!(
        max_texels > 0,
        "the dispatch texel budget must be above zero"
    );
    anyhow::ensure!(max_paths > 0, "the dispatch path budget must be above zero");
    let per_texel = u64::from(samples)
        .saturating_mul(u64::from(bounces) + 1)
        .saturating_mul(FOOTPRINT_HITS_PER_BOUNCE);
    anyhow::ensure!(
        per_texel <= u64::from(u32::MAX),
        "the sample and bounce counts need more than one 32-bit counter for a single texel"
    );
    let counter_chunk = u64::from(u32::MAX) / per_texel.max(1);
    let texel_budget = counter_chunk.min(max_texels as u64).min(max_paths).max(1);
    let direct_paths = max_paths / u64::from(samples);
    let width_floor = (texel_budget / 4).max(1);
    let force_batch = samples > sample_batch;
    let narrow_direct = direct_paths >= 1 && direct_paths < width_floor;
    let batched = force_batch || narrow_direct;
    let chunk_texels = if batched {
        texel_budget as usize
    } else {
        texel_budget.min(direct_paths.max(1)) as usize
    };
    let sample_batch = if batched {
        let width = (chunk_texels.min(max_band_texels.max(1)) as u64).max(1);
        let allowed = (max_paths / width).max(1);
        let chosen = u64::from(sample_batch)
            .min(u64::from(samples))
            .min(allowed)
            .max(1);
        u32::try_from(chosen).unwrap_or(sample_batch)
    } else {
        samples
    };
    Ok(DispatchPlan {
        chunk_texels,
        sample_batch,
        batched,
    })
}

/// The sample count above which a page always takes the batch-accumulator
/// path.
///
/// A page at or below this count uses the direct path when its dispatch stays
/// wide enough for the path budget, and the batch path otherwise. A batched
/// page accumulates its sample batches into the chunk estimate; a smaller
/// batch can be chosen to respect the dispatch path budget. A long-running
/// command can exceed a slow adapter's execution limit and be dropped with no
/// error, so the batch stays small enough for a slow adapter to finish each
/// dispatch.
pub const SAMPLE_BATCH: u32 = 4_096;

/// Trace every valid texel of the page, band by band.
///
/// `on_band` runs after each band with its timing and the fraction of the page
/// the band completes. It returns true to continue. False stops the trace
/// between bands and returns a [`Cancelled`] error.
pub fn trace_page(
    device: &Device,
    queue: &Queue,
    inputs: &TraceInputs<'_>,
    samples: u32,
    software: bool,
    on_band: impl FnMut(&BandTiming, f32) -> bool,
) -> Result<TraceReport> {
    trace_page_with_batch(
        device,
        queue,
        inputs,
        samples,
        software,
        SAMPLE_BATCH,
        on_band,
    )
}

/// Trace a page with an upper bound on the samples in one batch.
///
/// [`trace_page`] uses [`SAMPLE_BATCH`]. A page with more samples than the
/// bound runs the batch-accumulator path. A page at or below the bound runs the
/// direct path when its chunk stays wide enough for the path budget, and the
/// batch path with a smaller batch otherwise.
#[doc(hidden)]
pub fn trace_page_with_batch(
    device: &Device,
    queue: &Queue,
    inputs: &TraceInputs<'_>,
    samples: u32,
    software: bool,
    sample_batch: u32,
    on_band: impl FnMut(&BandTiming, f32) -> bool,
) -> Result<TraceReport> {
    trace_page_batched(
        device,
        queue,
        inputs,
        samples,
        software,
        sample_batch,
        false,
        None,
        None,
        None,
        on_band,
    )
    .map(|(report, _)| report)
}

/// Trace a batched page with the batches' final write left out.
///
/// The uncovered texels must fail the trace, so a test can prove the coverage
/// check sees a write that did not run.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn trace_page_with_batch_unfinalized(
    device: &Device,
    queue: &Queue,
    inputs: &TraceInputs<'_>,
    samples: u32,
    software: bool,
    sample_batch: u32,
    skip_finalize: bool,
    on_band: impl FnMut(&BandTiming, f32) -> bool,
) -> Result<TraceReport> {
    trace_page_batched(
        device,
        queue,
        inputs,
        samples,
        software,
        sample_batch,
        skip_finalize,
        None,
        None,
        None,
        on_band,
    )
    .map(|(report, _)| report)
}

/// Trace a page with chosen sample-batch, texel-chunk and path limits.
///
/// A test can pass small limits to force several chunks and batches in one
/// band; normal traces use the standard limits.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn trace_page_with_limits(
    device: &Device,
    queue: &Queue,
    inputs: &TraceInputs<'_>,
    samples: u32,
    software: bool,
    sample_batch: u32,
    dispatch_texels: usize,
    dispatch_paths: u64,
    on_band: impl FnMut(&BandTiming, f32) -> bool,
) -> Result<TraceReport> {
    trace_page_batched(
        device,
        queue,
        inputs,
        samples,
        software,
        sample_batch,
        false,
        None,
        Some(dispatch_texels),
        Some(dispatch_paths),
        on_band,
    )
    .map(|(report, _)| report)
}

/// Trace a page and return the per-path light-sample diagnostic as well.
///
/// The diagnostic is observer-only: the radiance is the same as a trace with
/// no diagnostic, and the bake never reads the records.
pub fn trace_page_debug(
    device: &Device,
    queue: &Queue,
    inputs: &TraceInputs<'_>,
    samples: u32,
    software: bool,
    debug: &DebugInputs<'_>,
    on_band: impl FnMut(&BandTiming, f32) -> bool,
) -> Result<(TraceReport, DebugDump)> {
    let (report, dump) = trace_page_batched(
        device,
        queue,
        inputs,
        samples,
        software,
        SAMPLE_BATCH,
        false,
        Some(debug),
        None,
        None,
        on_band,
    )?;
    Ok((report, dump.unwrap_or_default()))
}

#[allow(clippy::too_many_arguments)]
fn trace_page_batched(
    device: &Device,
    queue: &Queue,
    inputs: &TraceInputs<'_>,
    samples: u32,
    software: bool,
    sample_batch: u32,
    skip_finalize: bool,
    debug: Option<&DebugInputs<'_>>,
    dispatch_texels: Option<usize>,
    dispatch_paths: Option<u64>,
    mut on_band: impl FnMut(&BandTiming, f32) -> bool,
) -> Result<(TraceReport, Option<DebugDump>)> {
    if samples == 0 {
        anyhow::bail!("the sample count must be above 0");
    }
    if sample_batch == 0 {
        anyhow::bail!("the sample batch must be above 0");
    }
    if inputs.lights.is_empty() && !inputs.bake.emission_lights(inputs.scene) {
        anyhow::bail!("the page selects no lights, and no emissive surface lights it");
    }

    // The loop runs the total depth; each lobe stops at its own limit. Zero
    // diffuse bounces keeps the direct-only fast path that the fixture
    // comparison uses.
    let bounces = if inputs.bake.settings.diffuse_bounces == 0 {
        0
    } else {
        inputs.bake.settings.bounces
    };
    let diffuse_bounces = inputs
        .bake
        .settings
        .diffuse_bounces
        .min(inputs.bake.settings.bounces);
    // The glossy continuation depth is capped by the same total bounce count.
    let glossy_bounces = inputs
        .bake
        .settings
        .glossy_bounces
        .min(inputs.bake.settings.bounces);
    let width = inputs.raster.width;
    let height = inputs.raster.height;
    if let Some(rows) = inputs.rows {
        anyhow::ensure!(
            rows.start < rows.end,
            "the row range {}:{} must have START < END",
            rows.start,
            rows.end
        );
        anyhow::ensure!(
            rows.end <= height,
            "the row range {}:{} ends above the page height {height}",
            rows.start,
            rows.end
        );
    }
    // The loader's ring is a UV distance; the kernel compares it against the
    // squared distance map, which is in this page's texels.
    let band_squared = tandoor_core::footprint::band_squared(
        inputs.bake.settings.footprint_ring_texels,
        inputs.bake.settings.footprint_loaded_size,
        width,
    );
    let page_name = inputs.page_name;
    let band_rows = if software {
        SOFTWARE_BAND_ROWS
    } else {
        HARDWARE_BAND_ROWS
    };
    let (first_band_row, last_band_row) = selected_band_rows(inputs.rows, height, band_rows);
    let mut max_band_texels = 0usize;
    for row_start in (first_band_row..last_band_row).step_by(band_rows as usize) {
        let row_end = (row_start + band_rows).min(height);
        let page_start = row_start as usize * width as usize;
        let page_end = row_end as usize * width as usize;
        let start = inputs
            .raster
            .texels
            .partition_point(|texel| (texel.page as usize) < page_start);
        let end = inputs
            .raster
            .texels
            .partition_point(|texel| (texel.page as usize) < page_end);
        max_band_texels = max_band_texels.max(end - start);
    }
    let (default_texels, default_paths) = dispatch_limits(software);
    let plan = dispatch_plan(
        samples,
        bounces,
        sample_batch,
        max_band_texels,
        dispatch_texels.unwrap_or(default_texels),
        dispatch_paths.unwrap_or(default_paths),
    )?;
    let effective_sample_batch = plan.sample_batch;
    let chunk = plan.chunk_texels;
    let batched = plan.batched;
    let trace = GpuTrace::new_with_debug(device, queue, inputs, software, batched, debug)?;
    let page_bytes = width as u64 * height as u64 * 16;
    let batch_texels = chunk.min(max_band_texels.max(1)) as u64;
    let batch_bytes = batched.then(|| batch_sum_bytes(batch_texels));
    let (
        output,
        readback,
        counters_readback,
        probe_rays,
        probe_hits,
        direction_page_bytes,
        direction_output,
        batch_sums,
    ) = gpu_scope(device, "the page buffers", || {
        let output = device.create_buffer(&BufferDescriptor {
            label: Some("page radiance"),
            size: page_bytes,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("page radiance readback"),
            size: page_bytes,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Each dispatch reads its ray counts and then its shaded-texel count
        // here. Each chunk reads one checked and one outside counter for each
        // target.
        let counters_readback = device.create_buffer(&BufferDescriptor {
            label: Some("dispatch counters readback"),
            size: trace.counter_bytes.max(DISPATCH_COUNTS_BYTES),
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let probe_rays = empty_storage(device, "probe rays");
        // The probe output's element is one record; the main trace never
        // reads this buffer, so one element is the smallest binding a strict
        // software driver accepts.
        let probe_hits = create_storage(
            device,
            "probe hits",
            &[0_u8; std::mem::size_of::<ProbeHit>()],
        );
        let direction_page_bytes = inputs.direction.map(|direction| {
            u64::from(direction.raster.width) * u64::from(direction.raster.height) * 16
        });
        let direction_output = match direction_page_bytes {
            Some(bytes) => device.create_buffer(&BufferDescriptor {
                label: Some("page direction"),
                size: bytes,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            None => empty_storage(device, "page direction"),
        };
        // The accumulators cover one chunk's texels and are reused for each
        // chunk, so their memory follows the chunk width rather than the
        // page's valid texel count. The adapter limit check refuses a chunk
        // whose buffers cannot bind before allocation.
        let batch_sums = if let Some(bytes) = batch_bytes {
            check_storage_limit("the batch sums", bytes, &device.limits())?;
            create_writable_storage(device, "batch sums", &vec![0_u8; bytes as usize])
        } else {
            empty_storage(device, "batch sums")
        };
        Ok((
            output,
            readback,
            counters_readback,
            probe_rays,
            probe_hits,
            direction_page_bytes,
            direction_output,
            batch_sums,
        ))
    })?;
    let zero_counters = vec![0_u8; trace.counter_bytes as usize];
    let batch_zeros = batch_bytes.map(|bytes| vec![0_u8; bytes as usize]);
    let mut target_checked = vec![0_u64; trace.target_meshes.len()];
    let mut target_outside = vec![0_u64; trace.target_meshes.len()];
    let bind_group = trace.bind_group(
        device,
        inputs.uploaded,
        &output,
        &probe_rays,
        &probe_hits,
        &direction_output,
        &batch_sums,
    )?;

    let started = Instant::now();
    let mut bands = Vec::new();
    let mut ray_total = 0_u64;
    let mut capped_rays = 0_u64;
    let mut peak_dispatch_rays = 0_u64;
    let mut shaded_total = 0_u64;
    let mut expected_texels = 0_u64;
    if trace.footprint_distance {
        queue.write_buffer(
            &trace.footprint_distance_buckets,
            0,
            &vec![0_u8; trace.distance_bucket_bytes as usize],
        );
    }
    for row_start in (first_band_row..last_band_row).step_by(band_rows as usize) {
        let row_end = (row_start + band_rows).min(height);
        let page_start = row_start as usize * width as usize;
        let page_end = row_end as usize * width as usize;
        let start = inputs
            .raster
            .texels
            .partition_point(|texel| (texel.page as usize) < page_start);
        let end = inputs
            .raster
            .texels
            .partition_point(|texel| (texel.page as usize) < page_end);
        let traced_span = last_band_row.saturating_sub(first_band_row).max(1);
        let fraction = row_end.saturating_sub(first_band_row) as f32 / traced_span as f32;
        if start == end {
            // The band holds no valid texels, but its rows still complete the
            // page. Report them so the final event finishes at one.
            let timing = BandTiming {
                rows: (row_start, row_end),
                texels: 0,
                seconds: 0.0,
            };
            if !on_band(&timing, fraction) {
                return Err(anyhow::Error::new(Cancelled));
            }
            continue;
        }
        let band_started = Instant::now();
        let mut chunk_start = start;
        while chunk_start < end {
            let chunk_end = (chunk_start + chunk).min(end);
            let chunk_texels = (chunk_end - chunk_start) as u32;
            expected_texels += u64::from(chunk_texels);
            // The secondary-hit counters accumulate over the sample batches,
            // so they are cleared once for the chunk and read after the last
            // batch. The progress counter also accumulates over the chunk's
            // batches: each batch must raise it by the chunk's texel count, so
            // a dropped dispatch and a readback that returns the previous
            // batch's value both fail instead of passing on a repeated count.
            // Each batch is its own submission, and the host waits for it
            // before the next, so a later batch sees the accumulators written
            // by earlier ones. A single submission with parallel batches would
            // need an explicit barrier instead. The batch accumulators cover
            // this chunk's local texels, so they are cleared for each chunk.
            queue.write_buffer(&trace.footprint_counts, 0, &zero_counters);
            queue.write_buffer(&trace.progress, 0, &0_u32.to_le_bytes());
            if let Some(zeros) = &batch_zeros {
                queue.write_buffer(&batch_sums, 0, zeros);
            }
            let mut batch_start = 0u32;
            let mut batch_index = 0u64;
            let mut first_batch = true;
            while batch_start < samples {
                let batch_count = effective_sample_batch.min(samples - batch_start);
                let last_batch = batch_start + batch_count >= samples;
                let uniform = Uniforms {
                    width,
                    height,
                    samples: batch_count,
                    seed: inputs.bake.settings.seed,
                    page_start: chunk_start as u32,
                    page_end: chunk_end as u32,
                    light_count: trace.light_count,
                    bounces,
                    diffuse_bounces,
                    glossy_bounces,
                    cull_mask: 0,
                    direct_count: trace.direct_count,
                    direction_count: trace.direction_count,
                    footprint_distance: u32::from(inputs.footprint_distance),
                    clamp: tandoor_core::light::effective_clamp(
                        inputs.bake.settings.indirect_clamp,
                    ),
                    direction_offset: trace.direction_offset,
                    band_squared,
                    sample_start: batch_start,
                    total_samples: samples,
                    batched: u32::from(batched),
                    finalize: if skip_finalize || !last_batch {
                        0.0
                    } else {
                        1.0
                    },
                    debug_dump: u32::from(trace.debug_enabled),
                    debug_texel_count: trace.debug_texel_count,
                    debug_path_limit: trace.debug_path_limit,
                    debug_record_limit: trace.debug_record_limit,
                    specular_transport: u32::from(inputs.bake.settings.specular_transport),
                    light_tree_root: trace.light_tree_root,
                    direct_tree_root: trace.direct_tree_root,
                    finite_light_count: trace.finite_light_count,
                    texture_mip_filtering: u32::from(trace.texture_mip_filtering),
                    has_emissive: u32::from(trace.has_emissive),
                    probe_kind: 0,
                    probe_excluded_triangle: u32::MAX,
                    premultiply_alpha: u32::from(inputs.bake.settings.premultiply_alpha),
                };

                gpu_scope(device, "a trace dispatch", || {
                    queue.write_buffer(&trace.uniform, 0, bytemuck::bytes_of(&uniform));
                    queue.write_buffer(&trace.ray_counter, 0, &[0; RAY_COUNTS_BYTES as usize]);
                    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                        label: Some("trace chunk"),
                    });
                    {
                        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                            label: Some("trace chunk pass"),
                            timestamp_writes: None,
                        });
                        pass.set_pipeline(&trace.main_pipeline);
                        pass.set_bind_group(0, &bind_group, &[]);
                        pass.dispatch_workgroups(chunk_texels.div_ceil(WORKGROUP), 1, 1);
                    }
                    queue.submit(Some(encoder.finish()));
                    device
                        .poll(PollType::wait_indefinitely())
                        .context("a trace chunk did not finish")?;
                    Ok(())
                })?;

                let counters = gpu_scope(device, "the dispatch counters readback", || {
                    let mut readback = device.create_command_encoder(&CommandEncoderDescriptor {
                        label: Some("dispatch counters readback"),
                    });
                    trace.copy_dispatch_counts(&mut readback, &counters_readback);
                    queue.submit(Some(readback.finish()));
                    device
                        .poll(PollType::wait_indefinitely())
                        .context("a dispatch counters readback did not finish")?;
                    read_dispatch_counts(device, &counters_readback)
                })?;
                let label = format!(
                    "the radiance pass, page {page_name} ({width}x{height}), rows {row_start}..{row_end}, chunk {chunk_start}..{chunk_end}, samples {batch_start}..{}",
                    batch_start + batch_count
                );
                batch_index += 1;
                check_shaded(
                    &label,
                    counters.shaded,
                    batch_index * u64::from(chunk_texels),
                    &trace.textures_memory,
                )?;
                ray_total += counters.traced;
                capped_rays += counters.capped;
                peak_dispatch_rays = peak_dispatch_rays.max(counters.traced);
                if first_batch {
                    shaded_total += u64::from(chunk_texels);
                    first_batch = false;
                }
                batch_start += batch_count;
            }

            let footprint_counters = gpu_scope(device, "the dispatch counters readback", || {
                let mut readback = device.create_command_encoder(&CommandEncoderDescriptor {
                    label: Some("dispatch counters readback"),
                });
                readback.copy_buffer_to_buffer(
                    &trace.footprint_counts,
                    0,
                    &counters_readback,
                    0,
                    trace.counter_bytes,
                );
                queue.submit(Some(readback.finish()));
                device
                    .poll(PollType::wait_indefinitely())
                    .context("a dispatch counters readback did not finish")?;
                read_values::<u32>(device, &counters_readback, trace.counter_bytes)
            })?;
            for (target, checked) in target_checked.iter_mut().enumerate() {
                *checked += u64::from(footprint_counters[target * 2]);
                target_outside[target] += u64::from(footprint_counters[1 + target * 2]);
            }
            chunk_start = chunk_end;
        }

        let timing = BandTiming {
            rows: (row_start, row_end),
            texels: (end - start) as u32,
            seconds: band_started.elapsed().as_secs_f64(),
        };
        if !on_band(&timing, fraction) {
            return Err(anyhow::Error::new(Cancelled));
        }
        bands.push(timing);
    }

    let label = format!("the radiance pass, page {page_name} ({width}x{height})");
    check_shaded(
        &label,
        shaded_total,
        expected_texels,
        &trace.textures_memory,
    )?;

    let radiance = gpu_scope(device, "the page readback", || {
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("trace readback"),
        });
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, page_bytes);
        queue.submit(Some(encoder.finish()));
        device
            .poll(PollType::wait_indefinitely())
            .context("the page readback did not finish")?;
        read_values::<[f32; 4]>(device, &readback, page_bytes)
    })?;
    if batched {
        ensure_finalized(
            page_name,
            width,
            (first_band_row, last_band_row),
            inputs.raster,
            &radiance,
        )?;
    }
    let seconds = started.elapsed().as_secs_f64();

    let footprint_distance = if trace.footprint_distance {
        let values = gpu_scope(device, "the footprint distance readback", || {
            let readback = device.create_buffer(&BufferDescriptor {
                label: Some("footprint distance readback"),
                size: trace.distance_bucket_bytes,
                usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("footprint distance readback"),
            });
            encoder.copy_buffer_to_buffer(
                &trace.footprint_distance_buckets,
                0,
                &readback,
                0,
                trace.distance_bucket_bytes,
            );
            queue.submit(Some(encoder.finish()));
            device
                .poll(PollType::wait_indefinitely())
                .context("the footprint distance readback did not finish")?;
            read_values::<u32>(device, &readback, trace.distance_bucket_bytes)
        })?;
        Some(footprint_distance_report(
            inputs,
            &trace.target_meshes,
            &values,
        ))
    } else {
        None
    };

    let direction = match (&inputs.direction, direction_page_bytes) {
        (Some(direction), Some(bytes)) => Some(trace_direction(
            device,
            queue,
            &trace,
            DirectionPage {
                bind_group: &bind_group,
                output: &direction_output,
                inputs: *direction,
                page_name: inputs.page_name,
                page_bytes: bytes,
                specular_transport: inputs.bake.settings.specular_transport,
            },
        )?),
        _ => None,
    };

    let targets: Vec<TargetFootprint> = trace
        .target_meshes
        .iter()
        .enumerate()
        .map(|(index, &mesh)| TargetFootprint {
            mesh,
            checked_hits: target_checked[index],
            outside_chart_hits: target_outside[index],
        })
        .collect();
    let checked_total = targets.iter().map(|target| target.checked_hits).sum();
    let outside_total = targets.iter().map(|target| target.outside_chart_hits).sum();

    let debug_dump = if trace.debug_enabled {
        let record_bytes = u64::from(trace.debug_record_limit) * DEBUG_STRIDE as u64 * 4;
        Some(gpu_scope(
            device,
            "the per-path diagnostic readback",
            || {
                let counter_readback = device.create_buffer(&BufferDescriptor {
                    label: Some("debug counter readback"),
                    size: 4,
                    usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let records_readback = device.create_buffer(&BufferDescriptor {
                    label: Some("debug records readback"),
                    size: record_bytes.max(4),
                    usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                    label: Some("debug readback"),
                });
                encoder.copy_buffer_to_buffer(&trace.debug_counter, 0, &counter_readback, 0, 4);
                encoder.copy_buffer_to_buffer(
                    &trace.debug_records,
                    0,
                    &records_readback,
                    0,
                    record_bytes.max(4),
                );
                queue.submit(Some(encoder.finish()));
                device
                    .poll(PollType::wait_indefinitely())
                    .context("the per-path diagnostic readback did not finish")?;
                let count = read_values::<u32>(device, &counter_readback, 4)?[0]
                    .min(trace.debug_record_limit);
                let records = read_values::<f32>(
                    device,
                    &records_readback,
                    u64::from(count) * DEBUG_STRIDE as u64 * 4,
                )?;
                Ok(DebugDump { records, count })
            },
        )?)
    } else {
        None
    };

    Ok((
        TraceReport {
            width,
            height,
            samples,
            bounces: diffuse_bounces,
            light_count: trace.light_count,
            direct_count: trace.direct_count,
            software,
            radiance,
            rays: ray_total,
            capped_rays,
            peak_dispatch_rays,
            seconds,
            bands,
            traced_rows: (first_band_row, last_band_row),
            footprint: FootprintCounts {
                checked_hits: checked_total,
                outside_chart_hits: outside_total,
                mask_bytes: trace.mask_bytes,
            },
            targets,
            bvh_nodes: if trace.software {
                trace.bvh.nodes().len()
            } else {
                0
            },
            bvh_seconds: trace.bvh_seconds,
            direction,
            footprint_distance,
            texture_max_level: trace
                .textures_memory
                .base
                .buckets
                .iter()
                .chain(&trace.textures_memory.metallic.buckets)
                .map(TextureBucketMemory::max_level)
                .max()
                .unwrap_or(0),
        },
        debug_dump,
    ))
}

/// Build the outside-hit distance histogram from the words the kernel wrote.
///
/// The target records come first, seven words each, then the page's seven.
fn footprint_distance_report(
    inputs: &TraceInputs<'_>,
    target_meshes: &[u32],
    values: &[u32],
) -> FootprintDistance {
    let (bucket_counts, page) = distance_bucket_words(values, target_meshes.len());
    let targets = target_meshes
        .iter()
        .zip(bucket_counts)
        .map(|(&mesh, words)| TargetFootprintDistance {
            mesh,
            name: inputs
                .scene
                .meshes
                .get(mesh as usize)
                .map_or_else(String::new, |entry| entry.name.clone()),
            buckets: words[..FOOTPRINT_DISTANCE_BUCKETS]
                .try_into()
                .expect("six buckets"),
            beyond_band_hits: words[FOOTPRINT_DISTANCE_BUCKETS],
        })
        .collect();
    FootprintDistance {
        targets,
        buckets: page[..FOOTPRINT_DISTANCE_BUCKETS]
            .try_into()
            .expect("six buckets"),
        beyond_band_hits: page[FOOTPRINT_DISTANCE_BUCKETS],
    }
}

/// Split the distance words into one record for each target and one for the
/// page.
///
/// The target records come first, seven words each (six buckets then the
/// beyond-band counter), then the page's seven.
fn distance_bucket_words(
    values: &[u32],
    target_count: usize,
) -> (
    Vec<[u64; FOOTPRINT_DISTANCE_WORDS]>,
    [u64; FOOTPRINT_DISTANCE_WORDS],
) {
    let words = FOOTPRINT_DISTANCE_WORDS;
    let targets = (0..target_count)
        .map(|index| {
            let mut record = [0_u64; FOOTPRINT_DISTANCE_WORDS];
            for (offset, word) in record.iter_mut().enumerate() {
                *word = u64::from(values.get(index * words + offset).copied().unwrap_or(0));
            }
            record
        })
        .collect();
    let page_base = target_count * words;
    let mut page = [0_u64; FOOTPRINT_DISTANCE_WORDS];
    for (offset, word) in page.iter_mut().enumerate() {
        *word = u64::from(values.get(page_base + offset).copied().unwrap_or(0));
    }
    (targets, page)
}

/// Trace the direction page and read its vectors back.
///
/// The direction page has its own size and covered mask. It reuses the same
/// scene, structures, triangle list and shadow rule, so the radiance and
/// direction maps cannot disagree about the world. Each dispatch is bounded so
/// its 32-bit ray counter cannot wrap.
/// The direction page's buffers, valid texels, lights and fault label.
struct DirectionPage<'a> {
    bind_group: &'a wgpu::BindGroup,
    output: &'a Buffer,
    inputs: DirectionInputs<'a>,
    page_name: &'a str,
    page_bytes: u64,
    /// The bake's specular transport switch, which decides whether a smooth
    /// thin wall has a transparent weight.
    specular_transport: bool,
}

fn trace_direction(
    device: &Device,
    queue: &Queue,
    trace: &GpuTrace,
    page: DirectionPage<'_>,
) -> Result<DirectionTrace> {
    let DirectionPage {
        bind_group,
        output,
        inputs,
        page_name,
        page_bytes,
        specular_transport,
    } = page;
    let width = inputs.raster.width;
    let height = inputs.raster.height;
    let band_rows = if trace.software {
        SOFTWARE_BAND_ROWS
    } else {
        HARDWARE_BAND_ROWS
    };
    let chunk = direction_chunk(inputs.lights, trace.software);
    let ray_readback = gpu_scope(device, "the direction buffers", || {
        Ok(device.create_buffer(&BufferDescriptor {
            label: Some("direction ray readback"),
            size: DISPATCH_COUNTS_BYTES,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }))
    })?;

    let started = Instant::now();
    let mut rays = 0_u64;
    let mut capped_rays = 0_u64;
    let mut shaded = 0_u64;
    let mut expected = 0_u64;
    for row_start in (0..height).step_by(band_rows as usize) {
        let row_end = (row_start + band_rows).min(height);
        let page_start = row_start as usize * width as usize;
        let page_end = row_end as usize * width as usize;
        let start = inputs
            .raster
            .texels
            .partition_point(|texel| (texel.page as usize) < page_start);
        let end = inputs
            .raster
            .texels
            .partition_point(|texel| (texel.page as usize) < page_end);
        let mut chunk_start = start;
        while chunk_start < end {
            let chunk_end = (chunk_start + chunk).min(end);
            let uniform = Uniforms {
                width,
                height,
                samples: 0,
                seed: 0,
                page_start: chunk_start as u32,
                page_end: chunk_end as u32,
                light_count: 0,
                bounces: 0,
                diffuse_bounces: 0,
                glossy_bounces: 0,
                cull_mask: 0,
                direct_count: 0,
                direction_count: trace.direction_count,
                footprint_distance: 0,
                clamp: 0.0,
                direction_offset: trace.direction_offset,
                band_squared: 0.0,
                sample_start: 0,
                total_samples: 0,
                batched: 0,
                finalize: 0.0,
                debug_dump: 0,
                debug_texel_count: 0,
                debug_path_limit: 0,
                debug_record_limit: 0,
                specular_transport: u32::from(specular_transport),
                light_tree_root: NO_TREE_ROOT,
                direct_tree_root: NO_TREE_ROOT,
                finite_light_count: 0,
                texture_mip_filtering: 0,
                has_emissive: 0,
                probe_kind: 0,
                probe_excluded_triangle: u32::MAX,
                premultiply_alpha: 0,
            };
            expected += (chunk_end - chunk_start) as u64;

            gpu_scope(device, "a direction dispatch", || {
                queue.write_buffer(&trace.uniform, 0, bytemuck::bytes_of(&uniform));
                queue.write_buffer(&trace.ray_counter, 0, &[0; RAY_COUNTS_BYTES as usize]);
                queue.write_buffer(&trace.progress, 0, &0_u32.to_le_bytes());
                let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                    label: Some("direction chunk"),
                });
                {
                    let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                        label: Some("direction chunk pass"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(&trace.direction_pipeline);
                    pass.set_bind_group(0, bind_group, &[]);
                    pass.dispatch_workgroups(
                        ((chunk_end - chunk_start) as u32).div_ceil(WORKGROUP),
                        1,
                        1,
                    );
                }
                trace.copy_dispatch_counts(&mut encoder, &ray_readback);
                queue.submit(Some(encoder.finish()));
                device
                    .poll(PollType::wait_indefinitely())
                    .context("a direction chunk did not finish")?;
                Ok(())
            })?;
            let counts = gpu_scope(device, "the direction counters readback", || {
                read_dispatch_counts(device, &ray_readback)
            })?;
            let label = format!(
                "the direction pass, page {page_name} ({width}x{height}), rows {row_start}..{row_end}, chunk {chunk_start}..{chunk_end}"
            );
            check_shaded(
                &label,
                counts.shaded,
                (chunk_end - chunk_start) as u64,
                &trace.textures_memory,
            )?;
            rays += counts.traced;
            capped_rays += counts.capped;
            shaded += counts.shaded;
            chunk_start = chunk_end;
        }
    }

    let label = format!("the direction pass, page {page_name} ({width}x{height})");
    check_shaded(&label, shaded, expected, &trace.textures_memory)?;

    let directions = gpu_scope(device, "the direction readback", || {
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("page direction readback"),
            size: page_bytes,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("direction readback"),
        });
        encoder.copy_buffer_to_buffer(output, 0, &readback, 0, page_bytes);
        queue.submit(Some(encoder.finish()));
        device
            .poll(PollType::wait_indefinitely())
            .context("the direction readback did not finish")?;
        read_values::<[f32; 4]>(device, &readback, page_bytes)
    })?;
    let seconds = started.elapsed().as_secs_f64();

    let mut zero_vectors = 0_u64;
    for texel in &inputs.raster.texels {
        // Only chart texels are part of the map. A sub-sample-only edge texel
        // is outside every chart and the encoder ignores it, so it must not
        // join the share's numerator while the chart count is the denominator.
        let x = texel.page % width;
        let y = texel.page / width;
        if !inputs.raster.is_covered(x, y) {
            continue;
        }
        let vector = directions[texel.page as usize];
        if vector[0] == 0.0 && vector[1] == 0.0 && vector[2] == 0.0 {
            zero_vectors += 1;
        }
    }

    Ok(DirectionTrace {
        width,
        height,
        directions,
        covered_texels: inputs.raster.valid_texels(),
        zero_vectors,
        rays,
        capped_rays,
        seconds,
    })
}

/// The most texels one direction dispatch may trace.
///
/// Every emitter sample casts one shadow ray for each texel. The chunk keeps
/// those rays inside the ray path's dispatch budgets, down to a floor of one
/// texel, and so far below the 32-bit counter's limit.
fn direction_chunk(lights: &[DirectionLight], software: bool) -> usize {
    let (max_texels, max_rays) = dispatch_limits(software);
    let per_texel: u64 = lights
        .iter()
        .map(|light| u64::from(light.sample_side()).pow(2))
        .sum();
    ((max_rays / per_texel.max(1)).max(1) as usize).min(max_texels)
}

/// The diagonal of the scene's world bounding box.
///
/// A direction shadow ray starts one part in ten thousand of this length along
/// the surface normal, the offset the reference tool uses.
fn scene_extent(scene: &Scene) -> f32 {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for mesh in &scene.meshes {
        for position in &mesh.positions {
            for axis in 0..3 {
                min[axis] = min[axis].min(position[axis]);
                max[axis] = max[axis].max(position[axis]);
            }
        }
    }
    if !min.iter().all(|value| value.is_finite()) {
        return 0.0;
    }
    let delta = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt()
}

/// Build the GPU's direction light records.
fn direction_light_records(lights: &[DirectionLight]) -> Vec<GpuDirectionLight> {
    lights
        .iter()
        .map(|light| GpuDirectionLight {
            position: [
                light.position[0],
                light.position[1],
                light.position[2],
                if light.cast_shadows { 1.0 } else { 0.0 },
            ],
            direction: [
                light.direction[0],
                light.direction[1],
                light.direction[2],
                0.0,
            ],
            color: [light.color[0], light.color[1], light.color[2], 0.0],
            params: [
                light.kind.code() as f32,
                light.intensity,
                light.range,
                light.inner_cos,
            ],
            params2: [
                light.outer_cos,
                light.area[0],
                light.area[1],
                light.samples as f32,
            ],
            width_axis: [
                light.width_axis[0],
                light.width_axis[1],
                light.width_axis[2],
                0.0,
            ],
        })
        .collect()
}

/// The ray-query function a probe dispatch calls for each ray.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeRayKind {
    /// The primary hit query.
    Primary,
    /// The shadow query, which walks candidates to skip an excluded triangle.
    Shadow,
    /// The path continuation query, which skips an excluded triangle.
    Path,
}

/// Trace a sample of rays with the chosen path and return their nearest hits.
///
/// This is the comparison entry point for the two intersection paths. It runs
/// the production kernel, so both paths apply the same triangle mask.
pub fn probe_ray_hits(
    device: &Device,
    queue: &Queue,
    inputs: &TraceInputs<'_>,
    software: bool,
    cull_mask: u32,
    rays: &[ProbeRay],
) -> Result<Vec<ProbeHit>> {
    probe_ray_hits_kind(
        device,
        queue,
        inputs,
        software,
        cull_mask,
        ProbeRayKind::Primary,
        None,
        rays,
    )
}

/// Trace a sample of rays with the chosen ray-query function.
///
/// The probe is the test harness for the intersection paths and the skip
/// argument that the shadow and path queries take.
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn probe_ray_hits_kind(
    device: &Device,
    queue: &Queue,
    inputs: &TraceInputs<'_>,
    software: bool,
    cull_mask: u32,
    kind: ProbeRayKind,
    excluded_triangle: Option<u32>,
    rays: &[ProbeRay],
) -> Result<Vec<ProbeHit>> {
    if rays.is_empty() {
        return Ok(Vec::new());
    }
    let probe_kind = match kind {
        ProbeRayKind::Primary => 0u32,
        ProbeRayKind::Shadow => 1u32,
        ProbeRayKind::Path => 2u32,
    };
    let excluded = excluded_triangle.unwrap_or(u32::MAX);

    let trace = GpuTrace::new(device, queue, inputs, software)?;
    let hit_bytes = (rays.len() * std::mem::size_of::<ProbeHit>()) as u64;
    let (output, ray_buffer, hit_buffer, readback, direction_output) =
        gpu_scope(device, "the probe buffers", || {
            let output = empty_storage(device, "probe radiance");
            let ray_buffer = create_storage(device, "probe rays", bytemuck::cast_slice(rays));
            let hit_buffer = device.create_buffer(&BufferDescriptor {
                label: Some("probe hits"),
                size: hit_bytes,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let readback = device.create_buffer(&BufferDescriptor {
                label: Some("probe hits readback"),
                size: hit_bytes,
                usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let direction_output = empty_storage(device, "probe direction");
            Ok((output, ray_buffer, hit_buffer, readback, direction_output))
        })?;
    let empty_batch = empty_storage(device, "probe batch");
    let bind_group = trace.bind_group(
        device,
        inputs.uploaded,
        &output,
        &ray_buffer,
        &hit_buffer,
        &direction_output,
        &empty_batch,
    )?;

    let uniform = Uniforms {
        cull_mask,
        probe_kind,
        probe_excluded_triangle: excluded,
        ..Uniforms::zeroed()
    };
    gpu_scope(device, "the probe dispatch", || {
        queue.write_buffer(&trace.uniform, 0, bytemuck::bytes_of(&uniform));
        queue.write_buffer(&trace.ray_counter, 0, &[0; RAY_COUNTS_BYTES as usize]);
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("probe rays"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("probe rays pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&trace.probe_pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups((rays.len() as u32).div_ceil(WORKGROUP), 1, 1);
        }
        encoder.copy_buffer_to_buffer(&hit_buffer, 0, &readback, 0, hit_bytes);
        queue.submit(Some(encoder.finish()));
        device
            .poll(PollType::wait_indefinitely())
            .context("the probe rays did not finish")?;
        Ok(())
    })?;

    gpu_scope(device, "the probe readback", || {
        read_values::<ProbeHit>(device, &readback, hit_bytes)
    })
}

/// The GPU resources that both entry points share.
struct GpuTrace {
    bind_group_layout: wgpu::BindGroupLayout,
    main_pipeline: wgpu::ComputePipeline,
    probe_pipeline: wgpu::ComputePipeline,
    direction_pipeline: wgpu::ComputePipeline,
    uniform: Buffer,
    ray_counter: Buffer,
    /// One for each valid texel whose invocation reached the shading code.
    progress: Buffer,
    /// The material arrays' shape, named by the progress check on a fault.
    textures_memory: TextureMemory,
    /// The page's chart mask, one bit for each page texel.
    chart_mask: Buffer,
    /// One checked and one outside-chart counter for each target.
    footprint_counts: Buffer,
    /// The squared distance from each page texel to the nearest chart texel,
    /// or a one-word placeholder when the diagnostic is off.
    chart_distance: Buffer,
    /// The distance buckets and beyond-band counter: seven words for each
    /// target and seven for the page.
    footprint_distance_buckets: Buffer,
    /// The bucket buffer's bytes.
    distance_bucket_bytes: u64,
    /// True when the distance histogram runs.
    footprint_distance: bool,
    /// The counters' bytes.
    counter_bytes: u64,
    /// The scene mesh index of each target, in target order.
    target_meshes: Vec<u32>,
    /// The chart mask's bytes.
    mask_bytes: u64,
    texels: Buffer,
    triangles: Buffer,
    materials: Buffer,
    /// The Cycles Principled closure lookup tables.
    closure_tables: Buffer,
    lights: Buffer,
    /// The flatten light tree nodes for the indirect and direct trees.
    tree_nodes: Buffer,
    /// The flattened light tree emitters for the indirect and direct trees.
    tree_emitters: Buffer,
    /// The indirect tree's root index, or u32::MAX when it is empty.
    light_tree_root: u32,
    /// The direct tree's root index, or u32::MAX when it is empty.
    direct_tree_root: u32,
    /// The number of selected finite lights that can be forward-hit.
    finite_light_count: u32,
    /// True when any material slot selects a mip-filtering mode.
    texture_mip_filtering: bool,
    /// True when any scene material has a nonzero emissive colour and strength.
    has_emissive: bool,
    /// The direction page's valid texels, or an empty placeholder.
    direction_texels: Buffer,
    /// The direction lights, or an empty placeholder.
    direction_lights: Buffer,
    /// The direction light count.
    direction_count: u32,
    /// The offset along the normal that a direction shadow ray starts from.
    direction_offset: f32,
    starts: Buffer,
    /// The material texture arrays and the layer that each image uses.
    textures: UploadedTextures,
    /// The deterministic hierarchy's packed words: the node count, the nodes
    /// and the triangle order.
    hierarchy: Buffer,
    bvh: Bvh,
    bvh_seconds: f64,
    light_count: u32,
    direct_count: u32,
    software: bool,
    debug_texels: Buffer,
    debug_records: Buffer,
    debug_counter: Buffer,
    debug_enabled: bool,
    debug_texel_count: u32,
    debug_path_limit: u32,
    debug_record_limit: u32,
}

impl GpuTrace {
    /// Copy the last dispatch's ray counts and shaded-texel count for
    /// [`read_dispatch_counts`].
    fn copy_dispatch_counts(&self, encoder: &mut wgpu::CommandEncoder, readback: &Buffer) {
        encoder.copy_buffer_to_buffer(&self.ray_counter, 0, readback, 0, RAY_COUNTS_BYTES);
        encoder.copy_buffer_to_buffer(&self.progress, 0, readback, RAY_COUNTS_BYTES, 4);
    }

    fn new(
        device: &Device,
        queue: &Queue,
        inputs: &TraceInputs<'_>,
        software: bool,
    ) -> Result<Self> {
        Self::new_with_debug(device, queue, inputs, software, false, None)
    }

    fn new_with_debug(
        device: &Device,
        queue: &Queue,
        inputs: &TraceInputs<'_>,
        software: bool,
        batched: bool,
        debug: Option<&DebugInputs<'_>>,
    ) -> Result<Self> {
        gpu_scope(device, "the trace setup", || {
            Self::new_inner(device, queue, inputs, software, batched, debug)
        })
    }

    fn new_inner(
        device: &Device,
        queue: &Queue,
        inputs: &TraceInputs<'_>,
        software: bool,
        batched: bool,
        debug: Option<&DebugInputs<'_>>,
    ) -> Result<Self> {
        if !software && inputs.uploaded.is_none() {
            anyhow::bail!("the hardware path needs acceleration structures");
        }
        let (target_indices, target_meshes) = target_order(inputs.scene);
        let (bvh, bvh_seconds) = build_hierarchy(inputs.raster);
        let (ambiguous, coplanar_overlap, duplicate) = tie_triangle_flags(inputs.raster, &bvh);
        let mut triangles = triangle_records(inputs.scene, inputs.raster, &target_indices)?;
        for (index, record) in triangles.iter_mut().enumerate() {
            if ambiguous[index] {
                record.info[2] |= AMBIGUOUS_FLAG;
            }
            if coplanar_overlap[index] {
                record.info[2] |= COPLANAR_OVERLAP_FLAG;
            }
            if duplicate[index] {
                record.info[2] |= DUPLICATE_FLAG;
            }
        }
        let textures = upload_textures(device, queue, inputs.scene)?;
        let textures_memory = texture_memory(inputs.scene)?;
        let texture_mip_filtering = scene_uses_mip_filtering(inputs.scene);
        let has_emissive = inputs.scene.emits_light();
        let materials = material_records(inputs.scene, &textures);
        let tables = light_records(
            inputs.lights,
            inputs.bake.settings.gain,
            reference_point(inputs.raster),
        );
        let triangle_starts: Vec<u32> = if software {
            Vec::new()
        } else {
            inputs
                .uploaded
                .expect("the hardware path was checked for structures")
                .meshes
                .iter()
                .map(|mesh| inputs.raster.mesh_triangle_start[mesh.scene_mesh])
                .collect()
        };
        // Both paths can walk the hierarchy: the software path for every ray,
        // and the hardware path whenever a hit lands on an edge or a triangle
        // our watertight test rejects. Upload it for every bake.
        let hierarchy = soft_structure(device, &bvh);

        let texel_buffer = create_storage(
            device,
            "texels",
            bytemuck::cast_slice(&inputs.raster.texels),
        );
        let triangle_buffer = create_storage(device, "triangles", bytemuck::cast_slice(&triangles));
        let material_buffer = create_storage(device, "materials", bytemuck::cast_slice(&materials));
        let closure_tables = create_storage(
            device,
            "closure tables",
            bytemuck::cast_slice(&tandoor_core::closure::closure_table_values()),
        );
        let light_buffer = create_records(device, "lights", &tables.records);
        let tree_nodes_buffer = create_records(device, "light tree nodes", &tables.nodes);
        let tree_emitters_buffer = create_records(device, "light tree emitters", &tables.emitters);
        let direction_records = inputs
            .direction
            .map(|direction| direction_light_records(direction.lights))
            .unwrap_or_default();
        let direction_texels = match inputs.direction {
            Some(direction) if !direction.raster.texels.is_empty() => create_storage(
                device,
                "direction texels",
                bytemuck::cast_slice(&direction.raster.texels),
            ),
            _ => empty_storage(device, "direction texels"),
        };
        let direction_lights = create_records(device, "direction lights", &direction_records);
        let direction_offset = scene_extent(inputs.scene).max(1.0) * 1e-4;
        let starts_buffer = if triangle_starts.is_empty() {
            empty_storage(device, "triangle starts")
        } else {
            create_storage(
                device,
                "triangle starts",
                bytemuck::cast_slice(&triangle_starts),
            )
        };
        let uniform = device.create_buffer(&BufferDescriptor {
            label: Some("trace uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ray_counter = device.create_buffer(&BufferDescriptor {
            label: Some("ray counts"),
            size: RAY_COUNTS_BYTES,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // One for each valid texel whose invocation reached the shading code.
        // The host compares it with the dispatched count, so a command the
        // device dropped is a named error rather than an all-zero map.
        let progress = device.create_buffer(&BufferDescriptor {
            label: Some("shaded texel count"),
            size: 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let limits = device.limits();
        let mask_words = chart_mask_words(&inputs.raster.covered);
        let mask_bytes = mask_words.len() as u64 * 4;
        check_storage_limit("the chart mask", mask_bytes, &limits)?;
        let chart_mask = create_storage(device, "chart mask", bytemuck::cast_slice(&mask_words));
        // The host reads and clears the pair for each target between
        // dispatches. An empty target list still binds one placeholder pair.
        let counter_bytes = (target_meshes.len() as u64 * 8).max(8);
        check_storage_limit("the footprint counters", counter_bytes, &limits)?;
        let footprint_counts = device.create_buffer(&BufferDescriptor {
            label: Some("footprint counts"),
            size: counter_bytes,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // The distance diagnostic is off for every production bake, so it
        // keeps only a one-word placeholder and one lookup does nothing.
        let footprint_distance = inputs.footprint_distance;
        let distance_words: Vec<u32> = if footprint_distance {
            crate::footprint_distance::chart_distance_squared(
                &inputs.raster.covered,
                inputs.raster.width,
                inputs.raster.height,
            )
        } else {
            vec![0]
        };
        if footprint_distance {
            check_storage_limit(
                "the chart distance map",
                distance_words.len() as u64 * 4,
                &limits,
            )?;
        }
        let chart_distance_digest = if host_hash::enabled() {
            Some(host_hash::digest(bytemuck::cast_slice(&distance_words)))
        } else {
            None
        };
        let chart_distance = create_storage(
            device,
            if footprint_distance {
                "chart distance"
            } else {
                "chart distance placeholder"
            },
            bytemuck::cast_slice(&distance_words),
        );
        drop(distance_words);
        let distance_bucket_bytes = if footprint_distance {
            (target_meshes.len() as u64 + 1) * FOOTPRINT_DISTANCE_WORDS as u64 * 4
        } else {
            4
        };
        check_storage_limit(
            "the footprint distance buckets",
            distance_bucket_bytes,
            &limits,
        )?;
        let footprint_distance_buckets = if footprint_distance {
            let buffer = device.create_buffer(&BufferDescriptor {
                label: Some("footprint distance buckets"),
                size: distance_bucket_bytes,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&buffer, 0, &vec![0_u8; distance_bucket_bytes as usize]);
            buffer
        } else {
            create_storage(device, "footprint distance placeholder", &[0_u8; 4])
        };

        let debug_enabled = debug.is_some();
        let debug_record_limit = debug.map_or(0, |debug| debug.record_limit);
        let debug_path_limit = debug.map_or(0, |debug| debug.path_limit);
        let debug_texel_count = debug.map_or(0, |debug| debug.texels.len() as u32);
        let debug_texels = match debug {
            Some(debug) => {
                create_storage(device, "debug texels", bytemuck::cast_slice(debug.texels))
            }
            None => empty_storage(device, "debug texels placeholder"),
        };
        let debug_bytes = (u64::from(debug_record_limit) * DEBUG_STRIDE as u64 * 4).max(4);
        check_storage_limit("the per-path diagnostic records", debug_bytes, &limits)?;
        let debug_records = if debug_enabled {
            device.create_buffer(&BufferDescriptor {
                label: Some("debug records"),
                size: debug_bytes,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        } else {
            empty_storage(device, "debug records placeholder")
        };
        let debug_counter = if debug_enabled {
            let counter = device.create_buffer(&BufferDescriptor {
                label: Some("debug counter"),
                size: 4,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&counter, 0, &0_u32.to_le_bytes());
            counter
        } else {
            empty_storage(device, "debug counter placeholder")
        };

        let mut shader_features = ShaderFeatures::from_materials(&materials);
        shader_features.debug = debug_enabled;
        shader_features.batched = batched;
        shader_features.finite_lights = tables.records.iter().any(|light| {
            light.params[3] > 0.0
                && (light.params3[2] == 1.0 || light.params3[2] == 2.0)
                && (light.color[0] != 0.0 || light.color[1] != 0.0 || light.color[2] != 0.0)
        });
        shader_features.shadows = tables.records.iter().any(|light| light.params2[0] > 0.5);
        shader_features.single_light = tables.direct_count <= 1
            && tables
                .emitters
                .len()
                .saturating_sub(tables.direct_count as usize)
                <= 1;
        for light in &tables.records {
            let kind = light.params[0] as u32;
            let extent = light.params3[2] as u32;
            shader_features.light_sphere |= (kind == 0 || kind == 1) && extent == 1;
            shader_features.light_rectangle |= kind == 3 && extent == 2;
            shader_features.light_delta |= kind == 0 || kind == 1;
        }
        let source = select_shader_features(&shader_variant_source(software), shader_features);
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(if software {
                "trace software"
            } else {
                "trace hardware"
            }),
            source: ShaderSource::Wgsl(source.into()),
        });
        let entries = bind_group_entries(software);
        let bind_group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("trace layout"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("trace pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let main_pipeline = create_pipeline(device, &pipeline_layout, &shader, "main");
        let probe_pipeline = create_pipeline(device, &pipeline_layout, &shader, "probe");
        let direction_pipeline =
            create_pipeline(device, &pipeline_layout, &shader, "direction_main");

        let finite_light_count = tables
            .records
            .iter()
            .filter(|light| {
                light.params[3] > 0.0
                    && (light.params3[2] == 1.0 || light.params3[2] == 2.0)
                    && (light.color[0] != 0.0 || light.color[1] != 0.0 || light.color[2] != 0.0)
            })
            .count() as u32;
        if host_hash::enabled() {
            report_host_hashes(HostHashInputs {
                scene: inputs.scene,
                ambiguous: &ambiguous,
                coplanar_overlap: &coplanar_overlap,
                duplicate: &duplicate,
                triangles: &triangles,
                materials: &materials,
                tables: &tables,
                bvh: &bvh,
                mask_words: &mask_words,
                chart_distance_digest: chart_distance_digest.as_deref(),
                triangle_starts: &triangle_starts,
                finite_light_count,
                textures: &textures,
            });
        }

        Ok(Self {
            bind_group_layout,
            main_pipeline,
            probe_pipeline,
            direction_pipeline,
            uniform,
            ray_counter,
            progress,
            textures_memory,
            chart_mask,
            footprint_counts,
            chart_distance,
            footprint_distance_buckets,
            distance_bucket_bytes,
            footprint_distance,
            counter_bytes,
            target_meshes,
            mask_bytes,
            texels: texel_buffer,
            triangles: triangle_buffer,
            materials: material_buffer,
            closure_tables,
            lights: light_buffer,
            tree_nodes: tree_nodes_buffer,
            tree_emitters: tree_emitters_buffer,
            light_tree_root: tables.indirect_root,
            direct_tree_root: tables.direct_root,
            finite_light_count,
            texture_mip_filtering,
            has_emissive,
            direction_texels,
            direction_lights,
            direction_count: direction_records.len() as u32,
            direction_offset,
            starts: starts_buffer,
            textures,
            hierarchy,
            bvh,
            bvh_seconds,
            light_count: tables.records.len() as u32,
            direct_count: tables.direct_count,
            software,
            debug_texels,
            debug_records,
            debug_counter,
            debug_enabled,
            debug_texel_count,
            debug_path_limit,
            debug_record_limit,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_group(
        &self,
        device: &Device,
        uploaded: Option<&UploadedScene>,
        output: &Buffer,
        probe_rays: &Buffer,
        probe_hits: &Buffer,
        direction_output: &Buffer,
        batch_sums: &Buffer,
    ) -> Result<wgpu::BindGroup> {
        gpu_scope(device, "the trace bind group", || {
            let mut entries = vec![
                BindGroupEntry {
                    binding: 0,
                    resource: self.texels.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: self.triangles.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: self.materials.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 3,
                    resource: self.lights.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: output.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 5,
                    resource: self.uniform.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 6,
                    resource: self.ray_counter.as_entire_binding(),
                },
            ];
            entries.push(BindGroupEntry {
                binding: 7,
                resource: self.hierarchy.as_entire_binding(),
            });
            entries.extend([
                BindGroupEntry {
                    binding: 9,
                    resource: probe_rays.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 10,
                    resource: probe_hits.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 13,
                    resource: self.tree_nodes.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 14,
                    resource: self.tree_emitters.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 20,
                    resource: self.chart_mask.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 21,
                    resource: self.footprint_counts.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 22,
                    resource: self.direction_texels.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 23,
                    resource: self.direction_lights.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 24,
                    resource: direction_output.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 25,
                    resource: self.progress.as_entire_binding(),
                },
            ]);
            for slot in 0..MAX_TEXTURE_BUCKETS {
                let view = self
                    .textures
                    .base
                    .buckets
                    .get(slot)
                    .map_or(&self.textures.base.dummy, |bucket| &bucket.view);
                entries.push(BindGroupEntry {
                    binding: 26 + slot as u32,
                    resource: BindingResource::TextureView(view),
                });
            }
            for slot in 0..MAX_TEXTURE_BUCKETS {
                let view = self
                    .textures
                    .metallic
                    .buckets
                    .get(slot)
                    .map_or(&self.textures.metallic.dummy, |bucket| &bucket.view);
                entries.push(BindGroupEntry {
                    binding: 34 + slot as u32,
                    resource: BindingResource::TextureView(view),
                });
            }
            entries.push(BindGroupEntry {
                binding: 42,
                resource: BindingResource::Sampler(&self.textures.sampler),
            });
            entries.push(BindGroupEntry {
                binding: 43,
                resource: self.chart_distance.as_entire_binding(),
            });
            entries.push(BindGroupEntry {
                binding: 44,
                resource: self.footprint_distance_buckets.as_entire_binding(),
            });
            entries.push(BindGroupEntry {
                binding: 45,
                resource: batch_sums.as_entire_binding(),
            });
            entries.push(BindGroupEntry {
                binding: 48,
                resource: self.debug_texels.as_entire_binding(),
            });
            entries.push(BindGroupEntry {
                binding: 49,
                resource: self.debug_records.as_entire_binding(),
            });
            entries.push(BindGroupEntry {
                binding: 50,
                resource: self.debug_counter.as_entire_binding(),
            });
            entries.push(BindGroupEntry {
                binding: 51,
                resource: self.closure_tables.as_entire_binding(),
            });
            if !self.software {
                let uploaded = uploaded.expect("the hardware bind group needs structures");
                entries.push(BindGroupEntry {
                    binding: 11,
                    resource: self.starts.as_entire_binding(),
                });
                entries.push(BindGroupEntry {
                    binding: 12,
                    resource: BindingResource::AccelerationStructure(&uploaded.tlas),
                });
            }
            Ok(device.create_bind_group(&BindGroupDescriptor {
                label: Some("trace bind group"),
                layout: &self.bind_group_layout,
                entries: &entries,
            }))
        })
    }
}

/// The host inputs whose digests identify one trace setup.
struct HostHashInputs<'a> {
    scene: &'a Scene,
    ambiguous: &'a [bool],
    coplanar_overlap: &'a [bool],
    duplicate: &'a [bool],
    triangles: &'a [GpuTriangle],
    materials: &'a [GpuMaterial],
    tables: &'a LightTables,
    bvh: &'a Bvh,
    mask_words: &'a [u32],
    chart_distance_digest: Option<&'a str>,
    triangle_starts: &'a [u32],
    finite_light_count: u32,
    textures: &'a UploadedTextures,
}

/// Print the digests of every GPU-visible host input.
fn report_host_hashes(inputs: HostHashInputs<'_>) {
    host_hash::report("triangles", bytemuck::cast_slice(inputs.triangles));
    host_hash::report("materials", bytemuck::cast_slice(inputs.materials));
    host_hash::report("lights", bytemuck::cast_slice(&inputs.tables.records));
    host_hash::report("light_nodes", bytemuck::cast_slice(&inputs.tables.nodes));
    host_hash::report(
        "light_emitters",
        bytemuck::cast_slice(&inputs.tables.emitters),
    );
    let node_count = (inputs.bvh.nodes().len() as u32).to_le_bytes();
    host_hash::report_chunks(
        "hierarchy",
        [
            node_count.as_slice(),
            bytemuck::cast_slice(inputs.bvh.nodes()),
            bytemuck::cast_slice(inputs.bvh.order()),
        ],
    );
    host_hash::report("chart_mask", bytemuck::cast_slice(inputs.mask_words));
    if let Some(digest) = inputs.chart_distance_digest {
        host_hash::report_digest("chart_distance", digest);
    }
    host_hash::report(
        "triangle_starts",
        bytemuck::cast_slice(inputs.triangle_starts),
    );
    let roots = [
        inputs.tables.indirect_root,
        inputs.tables.direct_root,
        inputs.tables.direct_count,
        inputs.finite_light_count,
        inputs.tables.records.len() as u32,
        inputs.tables.nodes.len() as u32,
        inputs.tables.emitters.len() as u32,
    ];
    host_hash::report("light_roots", bytemuck::cast_slice(&roots));
    for (name, flags) in [
        ("flags_ambiguous", inputs.ambiguous),
        ("flags_coplanar", inputs.coplanar_overlap),
        ("flags_duplicate", inputs.duplicate),
    ] {
        let bytes: Vec<u8> = flags.iter().map(|&flag| u8::from(flag)).collect();
        host_hash::report(name, &bytes);
    }
    report_texture_hashes(inputs.scene, inputs.textures);
}

/// Print the digest of the texture layers and their layout.
fn report_texture_hashes(scene: &Scene, textures: &UploadedTextures) {
    let mut layout = Vec::new();
    for image in &scene.images {
        layout.extend_from_slice(&(image.name.len() as u64).to_le_bytes());
        layout.extend_from_slice(image.name.as_bytes());
        layout.extend_from_slice(&(image.width as u64).to_le_bytes());
        layout.extend_from_slice(&(image.height as u64).to_le_bytes());
        layout.extend_from_slice(&(image.rgba.len() as u64).to_le_bytes());
    }
    for role in [&textures.base, &textures.metallic] {
        layout.extend_from_slice(&(role.placements.len() as u64).to_le_bytes());
        for placement in &role.placements {
            match placement {
                None => layout.push(0),
                Some((bucket, layer)) => {
                    layout.push(1);
                    layout.extend_from_slice(&bucket.to_le_bytes());
                    layout.extend_from_slice(&layer.to_le_bytes());
                }
            }
        }
        layout.extend_from_slice(&(role.buckets.len() as u64).to_le_bytes());
        for bucket in &role.buckets {
            layout.extend_from_slice(&bucket.side.to_le_bytes());
        }
    }
    let mut chunks: Vec<&[u8]> = Vec::with_capacity(1 + scene.images.len());
    chunks.push(&layout);
    for image in &scene.images {
        chunks.push(&image.rgba);
    }
    host_hash::report_chunks("textures", chunks);
}

/// The target index of each scene mesh, and the mesh index of each target in
/// target order. A mesh that is not a target maps to [`NO_TARGET`].
fn target_order(scene: &Scene) -> (Vec<u32>, Vec<u32>) {
    let mut per_mesh = vec![NO_TARGET; scene.meshes.len()];
    let mut meshes = Vec::new();
    for (index, mesh) in scene.meshes.iter().enumerate() {
        if mesh.target {
            per_mesh[index] = meshes.len() as u32;
            meshes.push(index as u32);
        }
    }
    (per_mesh, meshes)
}

/// The bytes of the per-texel batch accumulators: a sum and a sample count for
/// the direct light and for the indirect light.
fn batch_sum_bytes(texels: u64) -> u64 {
    texels.saturating_mul(32)
}

/// Refuse a storage buffer that the adapter cannot bind, naming the field and
/// its limit.
fn check_storage_limit(label: &str, bytes: u64, limits: &wgpu::Limits) -> Result<()> {
    let binding = limits.max_storage_buffer_binding_size;
    anyhow::ensure!(
        bytes <= binding,
        "{label} needs {bytes} bytes, above the adapter's {binding}-byte storage binding limit"
    );
    anyhow::ensure!(
        bytes <= limits.max_buffer_size,
        "{label} needs {bytes} bytes, above the adapter's {}-byte buffer limit",
        limits.max_buffer_size
    );
    Ok(())
}

/// The marker that an index does not name a target, matching the shader.
const NO_TARGET: u32 = u32::MAX;

fn triangle_records(
    scene: &Scene,
    raster: &Rasterised,
    target_indices: &[u32],
) -> Result<Vec<GpuTriangle>> {
    // The rasteriser flattens scene meshes in order and each mesh's indices in
    // order, so the flat triangle list lines up with a second walk here. The
    // walk supplies the texture coordinates that the raster triangle does not
    // carry; the checks catch a scene whose order has drifted.
    let mut material_uvs: Vec<[[f32; 2]; 3]> = Vec::with_capacity(raster.triangles.len());
    for (mesh_index, mesh) in scene.meshes.iter().enumerate() {
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let at = material_uvs.len();
            anyhow::ensure!(
                at < raster.triangles.len(),
                "the scene has more triangles than the page"
            );
            anyhow::ensure!(
                raster.triangles[at].mesh as usize == mesh_index,
                "raster triangle {at} names mesh {}, not {mesh_index}",
                raster.triangles[at].mesh
            );
            let corner = |index: u32| {
                mesh.material_uvs
                    .get(index as usize)
                    .copied()
                    .unwrap_or([0.0, 0.0])
            };
            material_uvs.push([
                corner(triangle[0]),
                corner(triangle[1]),
                corner(triangle[2]),
            ]);
        }
    }
    anyhow::ensure!(
        material_uvs.len() == raster.triangles.len(),
        "the scene has {} triangles, but the page has {}",
        material_uvs.len(),
        raster.triangles.len()
    );

    Ok(raster
        .triangles
        .iter()
        .zip(material_uvs)
        .map(|(triangle, material_uvs)| {
            // The triangle mask mirrors the mesh's TLAS instance mask, so the
            // software path filters exactly as the hardware path does.
            let mesh = &scene.meshes[triangle.mesh as usize];
            let mask = if mesh.casts_shadow {
                SHADOW_MASK
            } else {
                NO_SHADOW_MASK
            };
            GpuTriangle {
                p0: [
                    triangle.positions[0][0],
                    triangle.positions[0][1],
                    triangle.positions[0][2],
                    0.0,
                ],
                p1: [
                    triangle.positions[1][0],
                    triangle.positions[1][1],
                    triangle.positions[1][2],
                    0.0,
                ],
                p2: [
                    triangle.positions[2][0],
                    triangle.positions[2][1],
                    triangle.positions[2][2],
                    0.0,
                ],
                n0: [
                    triangle.normals[0][0],
                    triangle.normals[0][1],
                    triangle.normals[0][2],
                    0.0,
                ],
                n1: [
                    triangle.normals[1][0],
                    triangle.normals[1][1],
                    triangle.normals[1][2],
                    0.0,
                ],
                n2: [
                    triangle.normals[2][0],
                    triangle.normals[2][1],
                    triangle.normals[2][2],
                    0.0,
                ],
                uv0: [
                    triangle.uvs[0][0],
                    triangle.uvs[0][1],
                    material_uvs[0][0],
                    material_uvs[0][1],
                ],
                uv1: [
                    triangle.uvs[1][0],
                    triangle.uvs[1][1],
                    material_uvs[1][0],
                    material_uvs[1][1],
                ],
                uv2: [
                    triangle.uvs[2][0],
                    triangle.uvs[2][1],
                    material_uvs[2][0],
                    material_uvs[2][1],
                ],
                // The spare word carries the target index, which names the
                // counter pair and marks a mesh sampled through the page.
                info: [
                    triangle.material,
                    triangle.mesh,
                    u32::from(mask),
                    target_indices[triangle.mesh as usize],
                ],
            }
        })
        .collect())
}

/// The unit normal of a triangle, or zero when its corners are collinear.
fn plane_normal(positions: [[f32; 3]; 3]) -> [f32; 3] {
    let edge_a = [
        positions[1][0] - positions[0][0],
        positions[1][1] - positions[0][1],
        positions[1][2] - positions[0][2],
    ];
    let edge_b = [
        positions[2][0] - positions[0][0],
        positions[2][1] - positions[0][1],
        positions[2][2] - positions[0][2],
    ];
    let normal = [
        edge_a[1] * edge_b[2] - edge_a[2] * edge_b[1],
        edge_a[2] * edge_b[0] - edge_a[0] * edge_b[2],
        edge_a[0] * edge_b[1] - edge_a[1] * edge_b[0],
    ];
    let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
    if length == 0.0 || !length.is_finite() {
        return [0.0; 3];
    }
    [normal[0] / length, normal[1] / length, normal[2] / length]
}

/// The signed area of a polygon in the plane.
fn signed_area(polygon: &[[f32; 2]]) -> f32 {
    let mut area = 0.0;
    for index in 0..polygon.len() {
        let current = polygon[index];
        let next = polygon[(index + 1) % polygon.len()];
        area += current[0] * next[1] - next[0] * current[1];
    }
    area * 0.5
}

/// The side of the directed line from `a` to `b` that a point lies on.
fn side_of(a: [f32; 2], b: [f32; 2], point: [f32; 2]) -> f32 {
    (b[0] - a[0]) * (point[1] - a[1]) - (b[1] - a[1]) * (point[0] - a[0])
}

/// Where a segment crosses a directed line, from its two side values.
fn crossing(previous: [f32; 2], current: [f32; 2], before: f32, after: f32) -> [f32; 2] {
    let share = before / (before - after);
    [
        previous[0] + (current[0] - previous[0]) * share,
        previous[1] + (current[1] - previous[1]) * share,
    ]
}

/// Keep the part of a polygon on the left of a directed edge.
fn clip_polygon(polygon: &[[f32; 2]], a: [f32; 2], b: [f32; 2]) -> Vec<[f32; 2]> {
    let mut kept = Vec::with_capacity(polygon.len() + 1);
    for index in 0..polygon.len() {
        let current = polygon[index];
        let previous = polygon[(index + polygon.len() - 1) % polygon.len()];
        let current_side = side_of(a, b, current);
        let previous_side = side_of(a, b, previous);
        if current_side >= 0.0 {
            if previous_side < 0.0 {
                kept.push(crossing(previous, current, previous_side, current_side));
            }
            kept.push(current);
        } else if previous_side >= 0.0 {
            kept.push(crossing(previous, current, previous_side, current_side));
        }
    }
    kept
}

/// The smallest coplanar overlap area, in square metres, treated as a shared
/// patch rather than float clipping noise.
const COPLANAR_OVERLAP_FLOOR: f32 = 1e-14;

/// The area that two coplanar triangles share.
///
/// Two triangles that only meet at an edge or a corner share no area, so a
/// subdivided surface does not flag its own neighbours.
fn coplanar_overlap_area(normal: [f32; 3], first: [[f32; 3]; 3], second: [[f32; 3]; 3]) -> f32 {
    // Project onto the plane's two widest axes, so no triangle collapses.
    let mut drop = 0;
    for axis in 1..3 {
        if normal[axis].abs() > normal[drop].abs() {
            drop = axis;
        }
    }
    let project = |point: [f32; 3]| -> [f32; 2] {
        match drop {
            0 => [point[1], point[2]],
            1 => [point[0], point[2]],
            _ => [point[0], point[1]],
        }
    };
    let mut polygon: Vec<[f32; 2]> = first.iter().map(|&point| project(point)).collect();
    let mut clip: Vec<[f32; 2]> = second.iter().map(|&point| project(point)).collect();
    if signed_area(&clip) < 0.0 {
        clip.reverse();
    }
    for edge in 0..3 {
        polygon = clip_polygon(&polygon, clip[edge], clip[(edge + 1) % 3]);
        if polygon.is_empty() {
            return 0.0;
        }
    }
    signed_area(&polygon).abs()
}

/// The distance from a point to a plane through a known point.
fn plane_distance(normal: [f32; 3], origin: [f32; 3], point: [f32; 3]) -> f32 {
    (normal[0] * (point[0] - origin[0])
        + normal[1] * (point[1] - origin[1])
        + normal[2] * (point[2] - origin[2]))
        .abs()
}

/// True when every corner of a triangle lies within `tolerance` of a plane.
fn triangle_coplanar(
    positions: [[f32; 3]; 3],
    origin: [f32; 3],
    normal: [f32; 3],
    tolerance: f32,
) -> bool {
    positions
        .iter()
        .all(|&point| plane_distance(normal, origin, point) <= tolerance)
}

/// The dot product of two three-component vectors.
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The cross product of two three-component vectors.
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The vector from one point to another.
fn offset3(end: [f32; 3], start: [f32; 3]) -> [f32; 3] {
    [end[0] - start[0], end[1] - start[1], end[2] - start[2]]
}

/// The squared distance between two points.
fn distance_squared(first: [f32; 3], second: [f32; 3]) -> f32 {
    let delta = offset3(first, second);
    dot3(delta, delta)
}

/// The point where a segment meets a triangle, its boundary included.
///
/// The point lets a caller tell contact at a known corner from a meeting
/// anywhere else along the segment.
fn segment_triangle_contact(
    start: [f32; 3],
    end: [f32; 3],
    triangle: [[f32; 3]; 3],
) -> Option<[f32; 3]> {
    let direction = offset3(end, start);
    let edge_a = offset3(triangle[1], triangle[0]);
    let edge_b = offset3(triangle[2], triangle[0]);
    let normal = cross3(direction, edge_b);
    let determinant = dot3(edge_a, normal);
    if determinant.abs() < 1e-12 {
        return None;
    }
    let inverse = 1.0 / determinant;
    let from_corner = offset3(start, triangle[0]);
    let second = inverse * dot3(from_corner, normal);
    if second < -1e-6 || second > 1.0 + 1e-6 {
        return None;
    }
    let across = cross3(from_corner, edge_a);
    let third = inverse * dot3(direction, across);
    if third < -1e-6 || second + third > 1.0 + 1e-6 {
        return None;
    }
    let along = inverse * dot3(edge_b, across);
    if !(-1e-6..=1.0 + 1e-6).contains(&along) {
        return None;
    }
    Some([
        start[0] + along * direction[0],
        start[1] + along * direction[1],
        start[2] + along * direction[2],
    ])
}

/// True when a point lies within `tolerance` of one of `corners`.
fn near_corner(point: [f32; 3], corners: &[[f32; 3]], tolerance: f32) -> bool {
    corners
        .iter()
        .any(|&corner| distance_squared(point, corner) <= tolerance * tolerance)
}

/// True when two triangles cross or touch away from the corners they share.
///
/// A ray that meets the line where the surfaces intersect can take the same
/// distance to either triangle, so both are treated as ties. Two triangles of
/// one mesh meet at a shared corner by ordinary adjacency, so contact within
/// the seam tolerance of a shared corner does not count; a meeting anywhere
/// else is a crossing.
fn triangles_intersect(
    first: [[f32; 3]; 3],
    second: [[f32; 3]; 3],
    shared: &[[f32; 3]],
    seam_tolerance: f32,
) -> bool {
    for edge in 0..3 {
        for (start, end, triangle) in [
            (first[edge], first[(edge + 1) % 3], second),
            (second[edge], second[(edge + 1) % 3], first),
        ] {
            if let Some(contact) = segment_triangle_contact(start, end, triangle)
                && !near_corner(contact, shared, seam_tolerance)
            {
                return true;
            }
        }
    }
    false
}

/// True when a point lies strictly inside a triangle by `tolerance`.
///
/// A shared corner of two adjacent triangles lies on the boundary, so the
/// strict test keeps a same-mesh pair from marking the whole mesh.
fn point_inside_triangle(
    point: [f32; 3],
    triangle: [[f32; 3]; 3],
    normal: [f32; 3],
    tolerance: f32,
) -> bool {
    if plane_distance(normal, triangle[0], point) > tolerance {
        return false;
    }
    for edge in 0..3 {
        let start = triangle[edge];
        let end = triangle[(edge + 1) % 3];
        let along = offset3(end, start);
        let length = dot3(along, along).sqrt();
        if length == 0.0 {
            return false;
        }
        let to_point = offset3(point, start);
        let across = dot3(cross3(along, to_point), normal) / length;
        if across < tolerance {
            return false;
        }
    }
    true
}

/// True when one of a triangle's corners lies strictly inside another's face.
fn corner_inside_surface(
    corners: [[f32; 3]; 3],
    surface: [[f32; 3]; 3],
    normal: [f32; 3],
    tolerance: f32,
) -> bool {
    corners
        .iter()
        .any(|&point| point_inside_triangle(point, surface, normal, tolerance))
}

/// True when a point lies on a triangle's face within `tolerance`.
fn point_meets_triangle(
    point: [f32; 3],
    triangle: [[f32; 3]; 3],
    normal: [f32; 3],
    tolerance: f32,
) -> bool {
    if plane_distance(normal, triangle[0], point) > tolerance {
        return false;
    }
    for edge in 0..3 {
        let start = triangle[edge];
        let end = triangle[(edge + 1) % 3];
        let along = offset3(end, start);
        let length = dot3(along, along).sqrt();
        if length == 0.0 {
            continue;
        }
        let to_point = offset3(point, start);
        let across = dot3(cross3(along, to_point), normal) / length;
        if across < -tolerance {
            return false;
        }
    }
    true
}

/// True when one of a triangle's corners lies on another triangle's face.
///
/// A T-junction ends one surface on another without sharing a corner or a
/// plane, so the corner and coplanar passes miss it.
fn corner_meets_surface(
    corners: [[f32; 3]; 3],
    surface: [[f32; 3]; 3],
    normal: [f32; 3],
    tolerance: f32,
) -> bool {
    corners
        .iter()
        .any(|&point| point_meets_triangle(point, surface, normal, tolerance))
}

/// Triangle flags packed into 64-bit words so a worker keeps a small local
/// set and the results combine by bitwise OR.
struct FlagWords {
    words: Vec<u64>,
}

impl FlagWords {
    /// An empty flag set with one bit for each triangle.
    fn new(count: usize) -> Self {
        Self {
            words: vec![0_u64; count.div_ceil(64)],
        }
    }

    /// Mark one triangle.
    #[inline]
    fn set(&mut self, index: usize) {
        self.words[index / 64] |= 1_u64 << (index % 64);
    }

    /// True when the triangle is marked.
    #[inline]
    fn get(&self, index: usize) -> bool {
        self.words[index / 64] & (1_u64 << (index % 64)) != 0
    }

    /// OR another flag set into this one.
    fn merge(&mut self, other: &Self) {
        for (word, other_word) in self.words.iter_mut().zip(&other.words) {
            *word |= *other_word;
        }
    }

    /// Expand the flag set into one value for each triangle.
    fn to_bools(&self, count: usize) -> Vec<bool> {
        (0..count).map(|index| self.get(index)).collect()
    }
}

/// The first occurrence of each canonical triangle key in flat index order.
///
/// Each triangle is present when its canonical vertex key first appears at
/// that index. A parallel scan keeps the smallest index for each key across
/// its chunks, so the result does not depend on worker completion order.
fn first_occurrence_mask(
    triangles: &[tandoor_core::raster::Triangle],
    workers: usize,
) -> Vec<bool> {
    if workers <= 1 || triangles.len() <= 1 {
        let mut seen = HashSet::new();
        return triangles
            .iter()
            .map(|triangle| seen.insert(canonical_vertices(triangle.positions)))
            .collect();
    }
    let stripe_count = workers.min(triangles.len());
    let total = triangles.len();
    let mut maps: Vec<HashMap<[u32; 9], u32>> = (0..stripe_count).map(|_| HashMap::new()).collect();
    for_each_chunk_mut(
        &mut maps,
        1,
        workers,
        || (),
        |_, stripe, slot| {
            let begin = stripe * total / stripe_count;
            let end = (stripe + 1) * total / stripe_count;
            let map = &mut slot[0];
            for (offset, triangle) in triangles[begin..end].iter().enumerate() {
                let key = canonical_vertices(triangle.positions);
                let index = (begin + offset) as u32;
                map.entry(key)
                    .and_modify(|first| *first = (*first).min(index))
                    .or_insert(index);
            }
        },
    );
    let mut first: HashMap<[u32; 9], u32> = HashMap::new();
    for map in maps {
        for (key, index) in map {
            first
                .entry(key)
                .and_modify(|minimum| *minimum = (*minimum).min(index))
                .or_insert(index);
        }
    }
    let mut present = vec![false; triangles.len()];
    for &index in first.values() {
        present[index as usize] = true;
    }
    present
}

/// Mark the triangles whose surface can tie with another surface, the subset
/// that takes part in a coplanar overlap, and the exact repeats collapsed by
/// the hardware structure.
///
/// A ray that meets a tied triangle takes the deterministic hierarchy,
/// because the hardware structure build can commit either surface at the same
/// distance and the choice can differ between processes. Two shapes make a
/// tie: a corner that two meshes share, and two coplanar surfaces that overlap
/// in area, in one mesh or across meshes. The set over-approximates the ties,
/// so a flagged ray still takes the exact nearest hit. A coplanar overlap
/// pair is marked in both vectors; other tie kinds are marked only ambiguous.
fn tie_triangle_flags(raster: &Rasterised, bvh: &Bvh) -> (Vec<bool>, Vec<bool>, Vec<bool>) {
    let workers = if raster.triangles.len() < 512 {
        1
    } else {
        worker_count()
    };
    tie_triangle_flags_with_workers(raster, bvh, workers)
}

/// Push the children of an overlapping node pair, or report a leaf pair.
///
/// Returns true when both nodes are leaves; the caller then tests the pair.
fn expand_pair_children(
    first: u32,
    second: u32,
    bvh: &Bvh,
    mut push: impl FnMut((u32, u32)),
) -> bool {
    let nodes = bvh.nodes();
    let a = &nodes[first as usize];
    let b = &nodes[second as usize];
    let a_leaf = Bvh::is_leaf(a);
    let b_leaf = Bvh::is_leaf(b);
    if a_leaf && b_leaf {
        return true;
    }
    if a_leaf {
        push((first, b.left));
        push((first, b.right));
    } else if b_leaf {
        push((a.left, second));
        push((a.right, second));
    } else if first == second {
        push((a.left, a.left));
        push((a.left, a.right));
        push((a.right, a.right));
    } else {
        push((a.left, b.left));
        push((a.left, b.right));
        push((a.right, b.left));
        push((a.right, b.right));
    }
    false
}

/// The tie flag scan with an explicit pool size.
fn tie_triangle_flags_with_workers(
    raster: &Rasterised,
    bvh: &Bvh,
    workers: usize,
) -> (Vec<bool>, Vec<bool>, Vec<bool>) {
    let triangles = &raster.triangles;
    let mut flagged = FlagWords::new(triangles.len());
    let mut coplanar_overlap = FlagWords::new(triangles.len());
    if triangles.is_empty() {
        return (
            flagged.to_bools(0),
            coplanar_overlap.to_bools(0),
            Vec::new(),
        );
    }

    // A triangle that repeats an earlier one exactly is collapsed from the
    // hardware structure, so it cannot take part in a tie. The single hash-set
    // pass measured faster than parallel stripes plus a merge.
    let present = first_occurrence_mask(triangles, 1);
    let duplicate: Vec<bool> = present.iter().map(|&present| !present).collect();

    // Every triangle at a corner that two meshes share can return the same
    // distance to a ray through the contact, so flag both sides.
    let mut corners: Vec<([u32; 3], u32, u32)> = Vec::with_capacity(triangles.len() * 3);
    for (index, triangle) in triangles.iter().enumerate() {
        if !present[index] {
            continue;
        }
        for position in triangle.positions {
            corners.push((position.map(f32::to_bits), triangle.mesh, index as u32));
        }
    }
    corners.sort_unstable_by_key(|entry| entry.0);
    let mut start = 0;
    while start < corners.len() {
        let mut end = start + 1;
        while end < corners.len() && corners[end].0 == corners[start].0 {
            end += 1;
        }
        let first_mesh = corners[start].1;
        if corners[start..end]
            .iter()
            .any(|entry| entry.1 != first_mesh)
        {
            for entry in &corners[start..end] {
                flagged.set(entry.2 as usize);
            }
        }
        start = end;
    }

    // Two nearly coplanar surfaces that overlap can return the same distance.
    // Walk pairs of hierarchy nodes whose bounds overlap, so only nearby
    // triangles are compared.
    let mut bounds = Vec::with_capacity(triangles.len());
    for triangle in triangles {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for position in triangle.positions {
            for axis in 0..3 {
                min[axis] = min[axis].min(position[axis]);
                max[axis] = max[axis].max(position[axis]);
            }
        }
        bounds.push((min, max, plane_normal(triangle.positions)));
    }
    let mut scene_min = [f32::INFINITY; 3];
    let mut scene_max = [f32::NEG_INFINITY; 3];
    for (min, max, _) in &bounds {
        for axis in 0..3 {
            scene_min[axis] = scene_min[axis].min(min[axis]);
            scene_max[axis] = scene_max[axis].max(max[axis]);
        }
    }
    let extent = (0..3)
        .map(|axis| scene_max[axis] - scene_min[axis])
        .fold(0.0_f32, f32::max);
    let tolerance = (extent * 1e-4).max(1e-6);
    let coincident_tolerance = (extent * 1e-6).max(1e-6);

    let node_overlaps = |first: usize, second: usize| -> bool {
        let a = &bvh.nodes()[first];
        let b = &bvh.nodes()[second];
        (0..3).all(|axis| {
            a.min[axis] <= b.max[axis] + tolerance && b.min[axis] <= a.max[axis] + tolerance
        })
    };
    let test_pair = |index: usize,
                     other: usize,
                     flagged: &mut FlagWords,
                     coplanar_overlap: &mut FlagWords| {
        if index == other || !present[index] || !present[other] {
            return;
        }
        let (min, max, normal) = bounds[index];
        let other_min = bounds[other].0;
        let other_max = bounds[other].1;
        let apart = other_min[0] > max[0] + tolerance
            || min[0] > other_max[0] + tolerance
            || other_min[1] > max[1] + tolerance
            || min[1] > other_max[1] + tolerance
            || other_min[2] > max[2] + tolerance
            || min[2] > other_max[2] + tolerance;
        if apart {
            return;
        }
        let other_normal = bounds[other].2;
        let alignment =
            normal[0] * other_normal[0] + normal[1] * other_normal[1] + normal[2] * other_normal[2];
        // Two triangles whose planes agree within the face tolerance never
        // cross each other's plane, so their tie comes from an overlap in
        // area. Every other pair may cross, whatever the angle between the
        // normals.
        let second_plane = triangle_coplanar(
            triangles[other].positions,
            triangles[index].positions[0],
            normal,
            tolerance,
        );
        let first_plane = triangle_coplanar(
            triangles[index].positions,
            triangles[other].positions[0],
            other_normal,
            tolerance,
        );
        let coplanar = second_plane && first_plane;
        if !coplanar {
            let same_mesh = triangles[other].mesh == triangles[index].mesh;
            // Two triangles inside one mesh that share a corner are the
            // ordinary vertex fan. The comparison uses a seam tolerance much
            // smaller than the face tolerance, with an absolute floor that
            // keeps a last-bit watertight seam shared. Contact within the seam
            // tolerance of the corner is adjacency, not a crossing.
            let seam_tolerance = (tolerance * 0.01).max(1e-8);
            let mut shared = [[0.0_f32; 3]; 3];
            let mut shared_count = 0;
            if same_mesh {
                for corner in triangles[index].positions {
                    if triangles[other].positions.iter().any(|&other_corner| {
                        distance_squared(corner, other_corner) <= seam_tolerance * seam_tolerance
                    }) {
                        shared[shared_count] = corner;
                        shared_count += 1;
                    }
                }
            }
            let shared = &shared[..shared_count];
            // Surfaces that cross or touch meet on a line where a ray can take
            // the same distance to either one. The test runs for every
            // non-coplanar pair, so a shallow crossing cannot fall between it
            // and the coplanar test.
            if triangles_intersect(
                triangles[index].positions,
                triangles[other].positions,
                shared,
                seam_tolerance,
            ) {
                flagged.set(index);
                flagged.set(other);
                return;
            }
            if alignment.abs() < 0.999 {
                let touching = other_min[0] <= max[0]
                    && min[0] <= other_max[0]
                    && other_min[1] <= max[1]
                    && min[1] <= other_max[1]
                    && other_min[2] <= max[2]
                    && min[2] <= other_max[2];
                if touching {
                    // A corner of one triangle that lies strictly inside
                    // another of the same mesh, with no shared corner, is a
                    // T-junction. The boundary case is the ordinary adjacency
                    // of two triangles that share a corner, so that pair is
                    // left to the crossing test.
                    if same_mesh
                        && shared.is_empty()
                        && (corner_inside_surface(
                            triangles[index].positions,
                            triangles[other].positions,
                            other_normal,
                            tolerance,
                        ) || corner_inside_surface(
                            triangles[other].positions,
                            triangles[index].positions,
                            normal,
                            tolerance,
                        ))
                    {
                        flagged.set(index);
                        flagged.set(other);
                    }
                    return;
                }
                if same_mesh {
                    return;
                }
                if corner_meets_surface(
                    triangles[index].positions,
                    triangles[other].positions,
                    other_normal,
                    tolerance,
                ) || corner_meets_surface(
                    triangles[other].positions,
                    triangles[index].positions,
                    normal,
                    tolerance,
                ) {
                    flagged.set(index);
                    flagged.set(other);
                }
                return;
            }
            return;
        }
        // Coplanar surfaces that overlap in area return the same distance to a
        // ray through the shared patch. Surfaces that only meet at an edge or
        // a corner share no area, and the edge check in the shader covers a
        // ray that lands there. Overlap at or below the roundoff floor is
        // float clipping noise, not a shared patch.
        let overlap = coplanar_overlap_area(
            normal,
            triangles[index].positions,
            triangles[other].positions,
        );
        if overlap > COPLANAR_OVERLAP_FLOOR {
            flagged.set(index);
            flagged.set(other);
        }
        // Coincident coplanar overlapping triangles can tie at the same hit
        // distance. Mark both sides so gather and shadow rays take the
        // deterministic hierarchy rather than a structure-dependent choice.
        let coincident = triangle_coplanar(
            triangles[other].positions,
            triangles[index].positions[0],
            normal,
            coincident_tolerance,
        ) && triangle_coplanar(
            triangles[index].positions,
            triangles[other].positions[0],
            other_normal,
            coincident_tolerance,
        );
        if coincident && overlap > COPLANAR_OVERLAP_FLOOR {
            coplanar_overlap.set(index);
            coplanar_overlap.set(other);
        }
    };
    let process_leaf =
        |first: u32, second: u32, flagged: &mut FlagWords, coplanar_overlap: &mut FlagWords| {
            let nodes = bvh.nodes();
            let a = &nodes[first as usize];
            let b = &nodes[second as usize];
            let a_first = (a.left & !LEAF_FLAG) as usize;
            let b_first = (b.left & !LEAF_FLAG) as usize;
            for left in 0..a.right as usize {
                for right in 0..b.right as usize {
                    if first == second && left >= right {
                        continue;
                    }
                    let left_triangle = bvh.order()[a_first + left] as usize;
                    let right_triangle = bvh.order()[b_first + right] as usize;
                    test_pair(left_triangle, right_triangle, flagged, coplanar_overlap);
                }
            }
        };

    if workers <= 1 {
        let mut stack: Vec<(u32, u32)> = vec![(0, 0)];
        while let Some((first, second)) = stack.pop() {
            if !node_overlaps(first as usize, second as usize) {
                continue;
            }
            if expand_pair_children(first, second, bvh, |child| stack.push(child)) {
                process_leaf(first, second, &mut flagged, &mut coplanar_overlap);
            }
        }
    } else {
        let mut tasks: Vec<(u32, u32)> = Vec::new();
        let mut queue: VecDeque<(u32, u32)> = VecDeque::new();
        queue.push_back((0, 0));
        let frontier_target = workers.saturating_mul(8);
        while tasks.len() < frontier_target {
            let Some((first, second)) = queue.pop_front() else {
                break;
            };
            if !node_overlaps(first as usize, second as usize) {
                continue;
            }
            if expand_pair_children(first, second, bvh, |child| queue.push_back(child)) {
                tasks.push((first, second));
            }
        }
        tasks.extend(queue);
        let next_task = AtomicUsize::new(0);
        let worker_count = workers.min(tasks.len()).max(1);
        let mut locals: Vec<(FlagWords, FlagWords)> = Vec::with_capacity(worker_count);
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(worker_count);
            for _ in 0..worker_count {
                handles.push(scope.spawn(|| {
                    let mut local_flagged = FlagWords::new(triangles.len());
                    let mut local_coplanar = FlagWords::new(triangles.len());
                    let mut stack: Vec<(u32, u32)> = Vec::with_capacity(64);
                    loop {
                        let task = next_task.fetch_add(1, AtomicOrdering::Relaxed);
                        let Some(&(first, second)) = tasks.get(task) else {
                            break;
                        };
                        stack.push((first, second));
                        while let Some((first, second)) = stack.pop() {
                            if !node_overlaps(first as usize, second as usize) {
                                continue;
                            }
                            if expand_pair_children(first, second, bvh, |child| stack.push(child)) {
                                process_leaf(
                                    first,
                                    second,
                                    &mut local_flagged,
                                    &mut local_coplanar,
                                );
                            }
                        }
                    }
                    (local_flagged, local_coplanar)
                }));
            }
            for handle in handles {
                locals.push(handle.join().expect("the tie flag worker completed"));
            }
        });
        for (local_flagged, local_coplanar) in locals {
            flagged.merge(&local_flagged);
            coplanar_overlap.merge(&local_coplanar);
        }
    }

    (
        flagged.to_bools(triangles.len()),
        coplanar_overlap.to_bools(triangles.len()),
        duplicate,
    )
}

/// Build the deterministic hierarchy over the flat triangle list.
///
/// Both paths may walk it: the software path walks it for every ray, and the
/// hardware path walks it for a ray that meets a triangle that can tie with
/// another surface. The ambiguity scan also uses it to find nearby triangles.
fn build_hierarchy(raster: &Rasterised) -> (Bvh, f64) {
    let started = Instant::now();
    let triangles: Vec<[[f32; 3]; 3]> = raster
        .triangles
        .iter()
        .map(|triangle| triangle.positions)
        .collect();
    let bvh = Bvh::build(&triangles);
    (bvh, started.elapsed().as_secs_f64())
}

/// Upload the hierarchy, or a buffer that reports an empty hierarchy.
///
/// One buffer holds the node count, the nodes and the triangle order. A single
/// binding keeps the shader's buffer count inside the device limit.
fn soft_structure(device: &Device, bvh: &Bvh) -> Buffer {
    let mut words: Vec<u32> = Vec::with_capacity(1 + bvh.nodes().len() * 8 + bvh.order().len());
    words.push(bvh.nodes().len() as u32);
    words.extend_from_slice(bytemuck::cast_slice(bvh.nodes()));
    words.extend_from_slice(bvh.order());
    create_storage(device, "bvh", bytemuck::cast_slice(&words))
}

/// Run `action` inside GPU error scopes and turn any captured fault into a
/// named error.
///
/// Without the scopes a validation or out-of-memory fault can leave a dispatch
/// with zeroed counters and no message, which reads like a lighting bug.
pub(crate) fn gpu_scope<T>(
    device: &Device,
    label: &str,
    action: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let validation = device.push_error_scope(ErrorFilter::Validation);
    let out_of_memory = device.push_error_scope(ErrorFilter::OutOfMemory);
    let internal = device.push_error_scope(ErrorFilter::Internal);
    let value = action();
    let mut errors = Vec::new();
    for scope in [internal, out_of_memory, validation] {
        if let Some(error) = pollster::block_on(scope.pop()) {
            errors.push(error.to_string());
        }
    }
    if errors.is_empty() {
        return value;
    }
    let scope_errors = errors.join("; ");
    match value {
        // Name both faults: the scope's report alone can hide the operation's
        // own error, and the operation alone can hide the device's.
        Err(action) => {
            anyhow::bail!("{label} failed: {scope_errors}; the operation also reported: {action}")
        }
        Ok(_) => anyhow::bail!("{label} failed: {scope_errors}"),
    }
}

/// Refuse a trace whose dispatches did not shade exactly the dispatched
/// texels.
///
/// The progress counter is independent of the light and hit results, so a
/// command that the device dropped shows as a shortfall even when no API error
/// was raised, and a command that ran outside its range shows as an excess.
/// The texture sizes are named because oversized material arrays are the known
/// way to starve the command.
fn check_shaded(label: &str, shaded: u64, expected: u64, textures: &TextureMemory) -> Result<()> {
    if shaded == expected {
        return Ok(());
    }
    let detail = texture_fault_detail(textures);
    anyhow::bail!("{}", shaded_error(label, shaded, expected, &detail))
}

/// The number of unfinalized texels one error names.
const FINALIZE_LIST_LIMIT: usize = 16;

/// Prove the batched final write reached every shaded texel.
///
/// The write stores an alpha of one with each radiance. A texel it skipped
/// keeps the buffer's zero-initialized alpha, so the page readback the report
/// already carries decides coverage without a counter, a clear, or an extra
/// readback.
fn ensure_finalized(
    page: &str,
    width: u32,
    rows: (u32, u32),
    raster: &Rasterised,
    radiance: &[[f32; 4]],
) -> Result<()> {
    let width = width.max(1);
    let page_start = rows.0 as usize * width as usize;
    let page_end = rows.1 as usize * width as usize;
    let start = raster
        .texels
        .partition_point(|texel| (texel.page as usize) < page_start);
    let end = raster
        .texels
        .partition_point(|texel| (texel.page as usize) < page_end);
    let traced = &raster.texels[start..end];
    let mut listed = Vec::new();
    let mut missing = 0u64;
    for texel in traced {
        let index = texel.page;
        if radiance
            .get(index as usize)
            .is_some_and(|value| value[3] == 1.0)
        {
            continue;
        }
        missing += 1;
        if listed.len() < FINALIZE_LIST_LIMIT {
            listed.push(index);
        }
    }
    if missing == 0 {
        return Ok(());
    }
    // The first missing texel's stored value tells an empty readback (all
    // zeroes) from a write that landed without its coverage mark.
    let first = listed
        .first()
        .and_then(|index| radiance.get(*index as usize))
        .copied();
    anyhow::bail!(
        "{}",
        finalize_error(page, width, &listed, missing, traced.len(), first)
    )
}

/// The row span of the full-width bands that intersect a selected row range.
///
/// The band grid starts at row zero and keeps the path's fixed band height.
/// A selected range runs every band it touches, so the traced rows are the
/// whole bands covering the range.
fn selected_band_rows(rows: Option<RowRange>, height: u32, band_rows: u32) -> (u32, u32) {
    match rows {
        None => (0, height),
        Some(rows) => {
            let first = (rows.start / band_rows) * band_rows;
            let last = rows
                .end
                .div_ceil(band_rows)
                .saturating_mul(band_rows)
                .min(height);
            (first.min(height), last)
        }
    }
}

/// The named error for a final write that left shaded texels unwritten.
fn finalize_error(
    page: &str,
    width: u32,
    listed: &[u32],
    missing: u64,
    total: usize,
    first: Option<[f32; 4]>,
) -> String {
    let mut details: Vec<String> = listed
        .iter()
        .map(|index| {
            format!(
                "texel {index} (row {}, column {})",
                index / width,
                index % width
            )
        })
        .collect();
    if missing as usize > listed.len() {
        details.push(format!("... and {} more", missing as usize - listed.len()));
    }
    if let Some(value) = first {
        details.push(format!("the first holds {value:?}"));
    }
    format!(
        "the final write did not reach {missing} of {total} shaded texel(s) on page {page}:\n{}",
        details.join("\n")
    )
}

/// The named error for a dispatch that shaded the wrong texel count.
fn shaded_error(label: &str, shaded: u64, expected: u64, detail: &str) -> String {
    if shaded < expected {
        format!(
            "{label}: the trace shaded {shaded} of {expected} valid texels, so a GPU command did not complete. {detail}"
        )
    } else {
        format!(
            "{label}: the trace shaded {shaded} valid texels but dispatched only {expected}, so a GPU command ran outside its range. {detail}"
        )
    }
}

fn texture_fault_detail(textures: &TextureMemory) -> String {
    let largest_side = textures
        .base
        .buckets
        .iter()
        .chain(&textures.metallic.buckets)
        .map(|bucket| bucket.side)
        .max()
        .unwrap_or(1);
    format!(
        "The material arrays need {:.2} GiB (base buckets: {}, metallic-roughness buckets: {}), largest side {largest_side}",
        textures.bytes() as f64 / (1024.0 * 1024.0 * 1024.0),
        textures.base.buckets.len(),
        textures.metallic.buckets.len()
    )
}

fn create_pipeline(
    device: &Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    entry_point: &str,
) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some(entry_point),
        layout: Some(layout),
        module: shader,
        entry_point: Some(entry_point),
        compilation_options: Default::default(),
        cache: None,
    })
}

/// The light records and the flattened light trees the kernel reads.
struct LightTables {
    records: Vec<GpuLight>,
    nodes: Vec<GpuLightTreeNode>,
    emitters: Vec<GpuLightTreeEmitter>,
    indirect_root: u32,
    direct_root: u32,
    direct_count: u32,
}

const NO_TREE_ROOT: u32 = u32::MAX;

fn append_tree(
    tree: &LightTree,
    node_offset: u32,
    emitter_offset: u32,
    nodes: &mut Vec<GpuLightTreeNode>,
    emitters: &mut Vec<GpuLightTreeEmitter>,
) -> u32 {
    let Some(root) = tree.root else {
        return NO_TREE_ROOT;
    };
    for node in &tree.nodes {
        let (node_type, a, b) = match node.kind {
            TreeNodeKind::Inner { left, right } => {
                (0_u32, left as u32 + node_offset, right as u32 + node_offset)
            }
            TreeNodeKind::Leaf { first, count } => {
                (1_u32, first as u32 + emitter_offset, count as u32)
            }
            TreeNodeKind::Distant { first, count } => {
                (2_u32, first as u32 + emitter_offset, count as u32)
            }
        };
        nodes.push(GpuLightTreeNode {
            bbox_min: [
                node.measure.bbox.min[0],
                node.measure.bbox.min[1],
                node.measure.bbox.min[2],
                node.measure.energy,
            ],
            bbox_max: [
                node.measure.bbox.max[0],
                node.measure.bbox.max[1],
                node.measure.bbox.max[2],
                node.measure.bcone.theta_o,
            ],
            bcone_axis: [
                node.measure.bcone.axis[0],
                node.measure.bcone.axis[1],
                node.measure.bcone.axis[2],
                node.measure.bcone.theta_e,
            ],
            link: [node_type, a, b, node.bit_trail],
        });
    }
    for emitter in &tree.emitters {
        emitters.push(GpuLightTreeEmitter {
            cone_energy: [emitter.energy, emitter.theta_o, emitter.theta_e, 0.0],
            info: [emitter.light_index as u32, emitter.bit_trail, 0, 0],
        });
    }
    root as u32 + node_offset
}

/// Build the GPU's light records and both trees from the page's resolved
/// lights.
fn light_records(selection: &PageLights<'_>, gain: f32, reference: [f32; 3]) -> LightTables {
    let set = LightSet::build_selected(selection, gain, reference);
    let indirect_tree = &set.tree;
    let direct_items: Vec<(usize, &tandoor_core::light::LightRecord)> = set
        .lights
        .iter()
        .enumerate()
        .filter(|(_, light)| light.mode == LightMode::DirectIndirect && light.watts > 0.0)
        .collect();
    let direct_tree = LightTree::build_subset(&direct_items);
    let records: Vec<GpuLight> = set
        .lights
        .iter()
        .enumerate()
        .map(|(index, light)| GpuLight {
            position: [
                light.position[0],
                light.position[1],
                light.position[2],
                light.radius,
            ],
            color: [light.color[0], light.color[1], light.color[2], 0.0],
            direction: [
                light.direction[0],
                light.direction[1],
                light.direction[2],
                0.0,
            ],
            params: [
                kind_index(light.kind) as f32,
                light.cos_outer,
                light.spot_smooth,
                light.watts,
            ],
            params2: [
                if light.cast_shadows { 1.0 } else { 0.0 },
                // Cycles ignores the custom light range.
                0.0,
                light.area[0],
                light.area[1],
            ],
            params3: [
                indirect_tree.emitter_for_light(index).unwrap_or(0) as f32,
                0.0,
                match light.extent {
                    Extent::Delta => 0.0,
                    Extent::Sphere => 1.0,
                    Extent::Rectangle => 2.0,
                },
                0.0,
            ],
            width_axis: [
                light.width_axis[0],
                light.width_axis[1],
                light.width_axis[2],
                0.0,
            ],
        })
        .collect();
    let mut nodes = Vec::new();
    let mut emitters = Vec::new();
    let indirect_root = append_tree(indirect_tree, 0, 0, &mut nodes, &mut emitters);
    let direct_node_offset = nodes.len() as u32;
    let direct_emitter_offset = emitters.len() as u32;
    let direct_root = append_tree(
        &direct_tree,
        direct_node_offset,
        direct_emitter_offset,
        &mut nodes,
        &mut emitters,
    );
    LightTables {
        records,
        nodes,
        emitters,
        indirect_root,
        direct_root,
        direct_count: direct_tree.emitters.len() as u32,
    }
}

/// The fixed side ladder for the material texture buckets.
///
/// Each role groups its images into these size classes: an image belongs to the
/// smallest class at or above its side, and each non-empty class becomes one
/// texture array whose side is the largest image side in that class. An image
/// above the top rung is refused, because no class can hold it without
/// resampling. The ladder's length is the named bucket cap: there is one class
/// per rung, so the number of arrays cannot exceed it, and no runtime count
/// check is needed. The shader binds one array per rung for each of the two
/// roles, sixteen sampled arrays in all, which is exactly the WebGPU default
/// limit on sampled textures per stage.
const TEXTURE_BUCKET_SIDES: [u32; 8] = [128, 256, 512, 1024, 2048, 4096, 8192, 16384];

/// The largest side the texture ladder can hold.
const TEXTURE_LADDER_TOP: u32 = TEXTURE_BUCKET_SIDES[MAX_TEXTURE_BUCKETS - 1];

/// The most texture arrays one colour role can use.
pub const MAX_TEXTURE_BUCKETS: usize = TEXTURE_BUCKET_SIDES.len();

/// One colour role and the texture format its arrays use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextureRole {
    /// The base colour role, whose stored texels are sRGB-encoded. The shader
    /// filters the encoded texels and decodes the blended colour.
    Base,
    /// The metallic-roughness role, whose green and blue channels are linear
    /// data and must not be converted.
    Metallic,
}

impl TextureRole {
    /// The array format for the role. Both roles store their source bytes
    /// unchanged; the base colour shader decodes the blended colour itself.
    fn format(self) -> wgpu::TextureFormat {
        match self {
            Self::Base | Self::Metallic => wgpu::TextureFormat::Rgba8Unorm,
        }
    }

    /// The role's name in errors and memory reports.
    fn label(self) -> &'static str {
        match self {
            Self::Base => "base colour",
            Self::Metallic => "metallic-roughness",
        }
    }
}

/// One planned texture array: its side and the images it holds, in layer order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlannedBucket {
    side: u32,
    images: Vec<u32>,
    mip_levels: u32,
}

/// One role's plan: where each image lives and the arrays to build.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RolePlan {
    /// The bucket and layer of each image, or none.
    placements: Vec<Option<(u32, u32)>>,
    buckets: Vec<PlannedBucket>,
}

impl RolePlan {
    /// The role's arrays' shapes and byte size.
    fn memory(&self) -> TextureRoleMemory {
        let buckets: Vec<TextureBucketMemory> = self
            .buckets
            .iter()
            .map(|bucket| {
                let layers = bucket.images.len() as u32;
                TextureBucketMemory {
                    side: bucket.side,
                    layers,
                    mip_levels: bucket.mip_levels,
                    bytes: mip_chain_bytes(bucket.side, bucket.mip_levels, layers),
                }
            })
            .collect();
        let bytes = buckets.iter().map(|bucket| bucket.bytes).sum();
        TextureRoleMemory { buckets, bytes }
    }
}

/// Plan one role's buckets.
///
/// Images are grouped by the smallest ladder class at or above their side; a
/// class with no images makes no array. The bucket side is the largest actual
/// image side in the class, so a class of small images stays small. Each image
/// keeps its native resolution: the bucket never resamples, so an image above
/// the ladder's top rung is a named error rather than a larger array.
fn plan_role(scene: &Scene, base: bool, label: &str) -> Result<RolePlan> {
    let mip_filtering = scene
        .materials
        .iter()
        .flat_map(|material| role_textures(material, base))
        .flatten()
        .any(|texture| texture.filter.uses_mips());
    let mut placements = vec![None; scene.images.len()];
    let mut referenced = vec![false; scene.images.len()];
    for material in &scene.materials {
        for texture in role_textures(material, base).into_iter().flatten() {
            referenced[texture.image as usize] = true;
        }
    }

    let mut classes: Vec<Vec<u32>> = vec![Vec::new(); MAX_TEXTURE_BUCKETS];
    for (image, used) in referenced.iter().enumerate() {
        if !used {
            continue;
        }
        let source = &scene.images[image];
        let side = source.width.max(source.height).max(1);
        let class = TEXTURE_BUCKET_SIDES
            .iter()
            .position(|capacity| *capacity >= side)
            .with_context(|| {
                format!(
                    "the {label} image \"{}\" is {side} texels across, above the baker's \
                     texture ladder top of {TEXTURE_LADDER_TOP}",
                    source.name
                )
            })?;
        classes[class].push(image as u32);
    }

    let mut buckets = Vec::new();
    for images in classes {
        if images.is_empty() {
            continue;
        }
        let max_side = images
            .iter()
            .map(|image| {
                let image = &scene.images[*image as usize];
                image.width.max(image.height).max(1)
            })
            .max()
            .unwrap_or(1);
        // A power-of-two array side guarantees every image's ceil-halved mip
        // level fits the array's floor-shifted level dimensions.
        let side = if mip_filtering {
            max_side.next_power_of_two()
        } else {
            max_side
        };
        let mip_levels = if mip_filtering { side.ilog2() + 1 } else { 1 };
        let bucket = buckets.len() as u32;
        for (layer, image) in images.iter().enumerate() {
            placements[*image as usize] = Some((bucket, layer as u32));
        }
        buckets.push(PlannedBucket {
            side,
            images,
            mip_levels,
        });
    }
    // The class list has one slot per rung and every array fills one slot.
    debug_assert!(buckets.len() <= MAX_TEXTURE_BUCKETS);
    Ok(RolePlan {
        placements,
        buckets,
    })
}

/// One class's array shape and size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextureBucketMemory {
    /// The array's side, in texels.
    pub side: u32,
    /// The array's layers.
    pub layers: u32,
    /// The array's mip levels. One in the level-zero reference mode.
    pub mip_levels: u32,
    /// The array's bytes across every layer and mip level.
    pub bytes: u64,
}

impl TextureBucketMemory {
    /// The last mip level index the array holds.
    pub fn max_level(&self) -> u32 {
        self.mip_levels.saturating_sub(1)
    }
}

/// The bytes one square array of `layers` layers and `mip_levels` levels keeps.
fn mip_chain_bytes(side: u32, mip_levels: u32, layers: u32) -> u64 {
    let mut texels = 0_u64;
    for level in 0..mip_levels {
        let level_side = u64::from((side >> level).max(1));
        texels += level_side * level_side;
    }
    texels * 4 * u64::from(layers)
}

/// True when any material slot selects a mip-filtering mode.
fn scene_uses_mip_filtering(scene: &Scene) -> bool {
    scene.materials.iter().any(|material| {
        role_textures(material, true)
            .into_iter()
            .chain(role_textures(material, false))
            .flatten()
            .any(|texture| texture.filter.uses_mips())
    })
}

/// One colour role's array buckets and total size.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextureRoleMemory {
    /// The non-empty buckets, ascending by side class.
    pub buckets: Vec<TextureBucketMemory>,
    /// The role's total bytes.
    pub bytes: u64,
}

/// The material texture arrays that a scene needs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextureMemory {
    /// The sRGB-encoded base colour role.
    pub base: TextureRoleMemory,
    /// The linear metallic-roughness role.
    pub metallic: TextureRoleMemory,
}

impl TextureMemory {
    /// The two roles' total size in bytes.
    pub fn bytes(&self) -> u64 {
        self.base.bytes + self.metallic.bytes
    }
}

/// The material texture arrays that a scene would upload.
pub fn texture_memory(scene: &Scene) -> Result<TextureMemory> {
    Ok(TextureMemory {
        base: plan_role(scene, true, "base colour")?.memory(),
        metallic: plan_role(scene, false, "metallic-roughness")?.memory(),
    })
}

/// The texture references a colour role carries. The base role carries every
/// sRGB colour map; the metallic role carries every linear data map.
fn role_textures(material: &Material, base: bool) -> Vec<Option<MaterialTextureRef>> {
    if base {
        vec![
            material.base_color_texture,
            material.specular_color_texture,
            material.sheen_color_texture,
            material.emissive_texture,
        ]
    } else {
        vec![
            material.metallic_roughness_texture,
            material.specular_texture,
            material.transmission_texture,
            material.coat_weight_texture,
            material.coat_roughness_texture,
            material.sheen_roughness_texture,
        ]
    }
}

/// One built texture array.
struct BuiltBucket {
    view: TextureView,
    side: u32,
}

/// One built colour role: the image placements, the arrays and a stand-in for
/// the shader slots that no bucket fills.
struct UploadedRole {
    placements: Vec<Option<(u32, u32)>>,
    buckets: Vec<BuiltBucket>,
    dummy: TextureView,
}

/// The two material texture roles and the layer that each image reads.
struct UploadedTextures {
    base: UploadedRole,
    metallic: UploadedRole,
    sampler: wgpu::Sampler,
}

/// Upload every sampled image into the per-side bucket arrays of each role.
///
/// An image sits at its bucket layer's origin at its native resolution; a
/// rectangle narrower or shorter than the bucket's side is padded with a
/// one-texel border that repeats the edge, so the bilinear tap that falls
/// outside the rectangle reads the edge value. The image's rectangle travels in
/// the material record, and the shader maps the wrapped coordinate into it. No
/// image is resampled: a source texel keeps its value and its centre.
fn upload_textures(device: &Device, queue: &Queue, scene: &Scene) -> Result<UploadedTextures> {
    let limits = device.limits();
    let base = upload_role(device, queue, scene, true, TextureRole::Base, &limits)?;
    let metallic = upload_role(device, queue, scene, false, TextureRole::Metallic, &limits)?;
    // Wrapping happens in the shader, so the sampler only clamps. Filtering is
    // bilinear at level zero: the reference samplers are mag LINEAR with min
    // LINEAR_MIPMAP_LINEAR, but a bake never reads a mip, and a point shade has
    // no ray differentials to choose one. A nearest or mipmapped reference
    // material would need those modes honoured.
    let sampler = device.create_sampler(&SamplerDescriptor {
        label: Some("material sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });
    Ok(UploadedTextures {
        base,
        metallic,
        sampler,
    })
}

/// Upload one colour role's buckets.
fn upload_role(
    device: &Device,
    queue: &Queue,
    scene: &Scene,
    base_role: bool,
    role: TextureRole,
    limits: &wgpu::Limits,
) -> Result<UploadedRole> {
    let label = role.label();
    let plan = plan_role(scene, base_role, label)?;
    let format = role.format();
    let mut buckets = Vec::with_capacity(plan.buckets.len());
    for planned in &plan.buckets {
        let layers = planned.images.len() as u32;
        check_bucket_limits(
            planned.side,
            layers,
            label,
            limits.max_texture_dimension_2d,
            limits.max_texture_array_layers,
        )?;
        let texture = device.create_texture(&TextureDescriptor {
            label: Some(&format!("{label} bucket {}", buckets.len())),
            size: Extent3d {
                width: planned.side,
                height: planned.side,
                depth_or_array_layers: layers,
            },
            mip_level_count: planned.mip_levels,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (layer, image) in planned.images.iter().enumerate() {
            let image = &scene.images[*image as usize];
            let layer = layer as u32;
            if planned.mip_levels == 1 {
                match place_layer(image, planned.side) {
                    None => write_mip(queue, &texture, planned.side, 0, layer, &image.rgba),
                    Some(pixels) => write_mip(queue, &texture, planned.side, 0, layer, &pixels),
                }
            } else {
                let chain = image.mip_chain(image.max_mip_level());
                for level in 0..planned.mip_levels {
                    let Some(mip) = chain.get(level as usize) else {
                        break;
                    };
                    let level_side = (planned.side >> level).max(1);
                    let pixels = tandoor_core::texture::pad_layer(
                        mip.width, mip.height, &mip.rgba, level_side,
                    );
                    match pixels {
                        None => write_mip(queue, &texture, level_side, level, layer, &mip.rgba),
                        Some(padded) => {
                            write_mip(queue, &texture, level_side, level, layer, &padded)
                        }
                    }
                }
            }
        }
        // A one-layer array still binds as an array, so the view dimension is
        // stated rather than inferred.
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        buckets.push(BuiltBucket {
            view,
            side: planned.side,
        });
    }
    let dummy = dummy_array(device, queue, format, label);
    Ok(UploadedRole {
        placements: plan.placements,
        buckets,
        dummy,
    })
}

/// A white one-layer array for the shader slots that no bucket fills.
fn dummy_array(
    device: &Device,
    queue: &Queue,
    format: wgpu::TextureFormat,
    label: &str,
) -> TextureView {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(&format!("{label} dummy array")),
        size: Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    write_mip(queue, &texture, 1, 0, 0, &[255, 255, 255, 255]);
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    })
}

/// Refuse a bucket that the adapter cannot hold, naming the field and its
/// limit.
fn check_bucket_limits(
    side: u32,
    layers: u32,
    label: &str,
    max_dimension: u32,
    max_layers: u32,
) -> Result<()> {
    anyhow::ensure!(
        side <= max_dimension,
        "a {label} texture is {side} texels wide, above the adapter's {max_dimension} limit"
    );
    anyhow::ensure!(
        layers <= max_layers,
        "the {label} array needs {layers} layers, above the adapter's {max_layers} limit"
    );
    Ok(())
}

/// Place an image at its layer's origin and pad the taps a bilinear filter can
/// reach outside its rectangle with the image's edge.
///
/// Returns none when the image already fills the layer. The padding is the
/// same one-texel edge the sampler clamps to when the image filled the layer,
/// so a smaller image samples at the same values for the same coordinates.
fn place_layer(image: &TextureImage, side: u32) -> Option<Vec<u8>> {
    tandoor_core::texture::pad_layer(image.width, image.height, &image.rgba, side)
}

/// An image's rectangle in its bucket, as origin and size in layer fractions.
fn texture_rect(image: &TextureImage, side: u32) -> [f32; 4] {
    [
        0.0,
        0.0,
        image.width as f32 / side as f32,
        image.height as f32 / side as f32,
    ]
}

/// Write one square mip level of RGBA bytes into an array texture layer.
fn write_mip(
    queue: &Queue,
    texture: &wgpu::Texture,
    side: u32,
    mip_level: u32,
    layer: u32,
    pixels: &[u8],
) {
    queue.write_texture(
        TexelCopyTextureInfo {
            texture,
            mip_level,
            origin: Origin3d {
                x: 0,
                y: 0,
                z: layer,
            },
            aspect: TextureAspect::All,
        },
        pixels,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(side * 4),
            rows_per_image: Some(side),
        },
        Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        },
    );
}

/// One material texture role's image placements and bucket sides, as the
/// material record builder reads them.
struct RoleLayout {
    placements: Vec<Option<(u32, u32)>>,
    bucket_sides: Vec<u32>,
}

impl RoleLayout {
    /// The layout of an uploaded role.
    fn from_uploaded(role: &UploadedRole) -> Self {
        Self {
            placements: role.placements.clone(),
            bucket_sides: role.buckets.iter().map(|bucket| bucket.side).collect(),
        }
    }
}

/// Build the GPU's material records from the shared material model.
fn material_records(scene: &Scene, textures: &UploadedTextures) -> Vec<GpuMaterial> {
    material_records_for(
        scene,
        &RoleLayout::from_uploaded(&textures.base),
        &RoleLayout::from_uploaded(&textures.metallic),
    )
}

/// Build the GPU's material records from the two roles' layouts.
fn material_records_for(
    scene: &Scene,
    base_role: &RoleLayout,
    metallic_role: &RoleLayout,
) -> Vec<GpuMaterial> {
    scene
        .materials
        .iter()
        .map(|material| {
            let (base_layer, base_bucket, base_rect) =
                texture_record(scene, base_role, material.base_color_texture);
            let (metallic_layer, metallic_bucket, metallic_rect) =
                texture_record(scene, metallic_role, material.metallic_roughness_texture);
            let (emissive_meta, emissive_xform, emissive_scale) =
                slot_record(scene, base_role, material.emissive_texture);
            let (specular_color_meta, specular_color_xform, specular_color_scale) =
                slot_record(scene, base_role, material.specular_color_texture);
            let (specular_meta, specular_xform, specular_scale) =
                slot_record(scene, metallic_role, material.specular_texture);
            let (transmission_meta, transmission_xform, transmission_scale) =
                slot_record(scene, metallic_role, material.transmission_texture);
            let (coat_weight_meta, coat_weight_xform, coat_weight_scale) =
                slot_record(scene, metallic_role, material.coat_weight_texture);
            let (coat_roughness_meta, coat_roughness_xform, coat_roughness_scale) =
                slot_record(scene, metallic_role, material.coat_roughness_texture);
            let (sheen_color_meta, sheen_color_xform, sheen_color_scale) =
                slot_record(scene, base_role, material.sheen_color_texture);
            let (sheen_roughness_meta, sheen_roughness_xform, sheen_roughness_scale) =
                slot_record(scene, metallic_role, material.sheen_roughness_texture);
            let normal = material.normal.unwrap_or([0.0; 3]);
            let coat_normal = material.coat_normal.unwrap_or([0.0; 3]);
            GpuMaterial {
                base: [
                    material.base_color[0],
                    material.base_color[1],
                    material.base_color[2],
                    material.metallic,
                ],
                params: [
                    material.roughness,
                    material.emissive[0],
                    material.emissive[1],
                    material.emissive[2],
                ],
                texture: [
                    base_layer,
                    metallic_layer,
                    pack_wrap(material.base_color_texture),
                    pack_wrap(material.metallic_roughness_texture),
                ],
                buckets: [
                    base_bucket,
                    metallic_bucket,
                    material.specular_factor.max(0.0).to_bits(),
                    0,
                ],
                base_transform: transform_record(material.base_color_texture),
                base_scale: scale_record(material.base_color_texture),
                metallic_transform: transform_record(material.metallic_roughness_texture),
                metallic_scale: scale_record(material.metallic_roughness_texture),
                base_rect,
                metallic_rect,
                alpha: [
                    material.alpha_mode.code() as f32,
                    material.alpha_cutoff,
                    material.base_color_alpha,
                    material.ior,
                ],
                filter_mode: [
                    material
                        .base_color_texture
                        .map_or(TextureFilter::Level0EncodedBilinear.code(), |texture| {
                            texture.filter.code()
                        }),
                    material
                        .metallic_roughness_texture
                        .map_or(TextureFilter::Level0EncodedBilinear.code(), |texture| {
                            texture.filter.code()
                        }),
                    0,
                    0,
                ],
                spec: [
                    material.specular_tint[0],
                    material.specular_tint[1],
                    material.specular_tint[2],
                    material.diffuse_roughness,
                ],
                general: [
                    material.anisotropic,
                    material.anisotropic_rotation,
                    material.transmission_weight,
                    if material.thin_wall { 1.0 } else { 0.0 },
                ],
                dispersion: [
                    material.transmission_dispersion_scale,
                    material.transmission_dispersion_abbe,
                    material.subsurface_weight,
                    material.subsurface_scale,
                ],
                subsurface: [
                    material.subsurface_radius[0],
                    material.subsurface_radius[1],
                    material.subsurface_radius[2],
                    material.subsurface_anisotropy,
                ],
                subsurface_params: [
                    material.subsurface_ior,
                    subsurface_method_code(material.subsurface_method),
                    material.coat_weight,
                    material.coat_roughness,
                ],
                coat: [
                    material.coat_ior,
                    material.coat_tint[0],
                    material.coat_tint[1],
                    material.coat_tint[2],
                ],
                sheen: [
                    material.sheen_weight,
                    material.sheen_roughness,
                    material.sheen_tint[0],
                    material.sheen_tint[1],
                ],
                sheen2: [
                    material.sheen_tint[2],
                    material.thin_film_thickness,
                    material.thin_film_ior,
                    material.emission_strength,
                ],
                normal: [normal[0], normal[1], normal[2], md(normal)],
                coat_normal: [
                    coat_normal[0],
                    coat_normal[1],
                    coat_normal[2],
                    md(coat_normal),
                ],
                emissive_meta,
                emissive_xform,
                emissive_scale,
                specular_meta,
                specular_xform,
                specular_scale,
                specular_color_meta,
                specular_color_xform,
                specular_color_scale,
                transmission_meta,
                transmission_xform,
                transmission_scale,
                coat_weight_meta,
                coat_weight_xform,
                coat_weight_scale,
                coat_roughness_meta,
                coat_roughness_xform,
                coat_roughness_scale,
                sheen_color_meta,
                sheen_color_xform,
                sheen_color_scale,
                sheen_roughness_meta,
                sheen_roughness_xform,
                sheen_roughness_scale,
            }
        })
        .collect()
}

/// The numerical code of a subsurface method.
fn subsurface_method_code(method: tandoor_core::closure::SubsurfaceMethod) -> f32 {
    use tandoor_core::closure::SubsurfaceMethod;
    match method {
        SubsurfaceMethod::RandomWalk => 0.0,
        SubsurfaceMethod::Burley => 1.0,
        SubsurfaceMethod::RandomWalkLegacy => 2.0,
        SubsurfaceMethod::RandomWalkSkin => 3.0,
    }
}

/// A normal override's valid flag.
fn md(normal: [f32; 3]) -> f32 {
    if length3(normal) > 0.0 { 1.0 } else { 0.0 }
}

/// The length of a three-component vector.
fn length3(v: [f32; 3]) -> f32 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// One extra texture slot's metadata, transform and scale with rectangle size.
fn slot_record(
    scene: &Scene,
    role: &RoleLayout,
    texture: Option<MaterialTextureRef>,
) -> ([u32; 4], [f32; 4], [f32; 4]) {
    let (layer, bucket, rect) = texture_record(scene, role, texture);
    let xform = transform_record(texture);
    let scale = scale_record(texture);
    let filter = texture.map_or(TextureFilter::Level0EncodedBilinear.code(), |texture| {
        texture.filter.code()
    });
    (
        [layer, bucket, pack_wrap(texture), filter],
        xform,
        [scale[0], scale[1], rect[2], rect[3]],
    )
}

/// One material texture's layer, bucket and rectangle.
fn texture_record(
    scene: &Scene,
    role: &RoleLayout,
    texture: Option<MaterialTextureRef>,
) -> (u32, u32, [f32; 4]) {
    let Some(texture) = texture else {
        return (NO_TEXTURE, 0, [0.0, 0.0, 1.0, 1.0]);
    };
    let Some((bucket, layer)) = role.placements[texture.image as usize] else {
        return (NO_TEXTURE, 0, [0.0, 0.0, 1.0, 1.0]);
    };
    let side = role.bucket_sides[bucket as usize];
    (
        layer,
        bucket,
        texture_rect(&scene.images[texture.image as usize], side),
    )
}

/// The transform's translation and rotation, as the shader reads them.
fn transform_record(texture: Option<MaterialTextureRef>) -> [f32; 4] {
    let transform = texture.map(|texture| texture.transform).unwrap_or_default();
    let (sin, cos) = transform.rotation.sin_cos();
    [transform.offset[0], transform.offset[1], cos, sin]
}

/// The transform's scale, as the shader reads it.
fn scale_record(texture: Option<MaterialTextureRef>) -> [f32; 4] {
    let transform = texture.map(|texture| texture.transform).unwrap_or_default();
    [transform.scale[0], transform.scale[1], 0.0, 0.0]
}

/// Pack one axis's wrap mode into a byte.
fn pack_wrap(texture: Option<MaterialTextureRef>) -> u32 {
    let wrap = texture.map_or([WrapMode::Repeat; 2], |texture| texture.wrap);
    wrap[0] as u32 | (wrap[1] as u32) << 8
}

/// The mean surface point of a page, used to weight the light selection.
///
/// A light's expected contribution depends on its distance, and the weights
/// only decide how often a light is sampled, never its contribution. A page's
/// own centre is a stable, deterministic reference.
fn reference_point(raster: &Rasterised) -> [f32; 3] {
    if raster.texels.is_empty() {
        return [0.0; 3];
    }
    let stride = (raster.texels.len() / 4096).max(1);
    let mut sum = [0.0_f64; 3];
    let mut count = 0_u64;
    for texel in raster.texels.iter().step_by(stride) {
        let triangle = raster.triangles[texel.triangle as usize];
        let l1 = f32::from((texel.bary & 0xFFFF) as u16) / 65535.0;
        let l2 = f32::from((texel.bary >> 16) as u16) / 65535.0;
        let l0 = 1.0 - l1 - l2;
        for (axis, slot) in sum.iter_mut().enumerate() {
            *slot += f64::from(
                triangle.positions[0][axis] * l0
                    + triangle.positions[1][axis] * l1
                    + triangle.positions[2][axis] * l2,
            );
        }
        count += 1;
    }
    let count = count.max(1) as f64;
    [
        (sum[0] / count) as f32,
        (sum[1] / count) as f32,
        (sum[2] / count) as f32,
    ]
}

/// The bindings each path uses. Both paths read the deterministic hierarchy;
/// only the hardware path binds an acceleration structure and an
/// instance-to-triangle table.
fn bind_group_entries(software: bool) -> Vec<BindGroupLayoutEntry> {
    let mut entries = vec![
        storage_entry(0, true),
        storage_entry(1, true),
        storage_entry(2, true),
        storage_entry(3, true),
        storage_entry(4, false),
        BindGroupLayoutEntry {
            binding: 5,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
        storage_entry(6, false),
        storage_entry(7, true),
    ];
    entries.extend([storage_entry(9, true), storage_entry(10, false)]);
    if !software {
        entries.push(storage_entry(11, true));
        entries.push(BindGroupLayoutEntry {
            binding: 12,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::AccelerationStructure {
                vertex_return: false,
            },
            count: None,
        });
    }
    entries.extend([
        storage_entry(13, true),
        storage_entry(14, true),
        storage_entry(20, true),
        storage_entry(21, false),
        storage_entry(22, true),
        storage_entry(23, true),
        storage_entry(24, false),
        storage_entry(25, false),
    ]);
    for slot in 0..MAX_TEXTURE_BUCKETS as u32 {
        entries.push(texture_entry(26 + slot));
    }
    for slot in 0..MAX_TEXTURE_BUCKETS as u32 {
        entries.push(texture_entry(34 + slot));
    }
    entries.push(sampler_entry(42));
    entries.push(storage_entry(43, true));
    entries.push(storage_entry(44, false));
    entries.push(storage_entry(45, false));
    entries.push(storage_entry(48, true));
    entries.push(storage_entry(49, false));
    entries.push(storage_entry(50, false));
    entries.push(storage_entry(51, true));
    entries
}

fn texture_entry(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: BindingType::Sampler(SamplerBindingType::Filtering),
        count: None,
    }
}

fn storage_entry(binding: u32, read_only: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// Pack the rasteriser's coverage bytes into one mask word for each 32 texels.
///
/// The shader reads the same little-endian word and tests the same bit, so both
/// paths consult one mask.
fn chart_mask_words(covered: &[u8]) -> Vec<u32> {
    let mut words = vec![0_u32; covered.len().div_ceil(4).max(1)];
    for (index, &byte) in covered.iter().enumerate() {
        words[index / 4] |= u32::from(byte) << ((index % 4) * 8);
    }
    words
}

fn create_storage(device: &Device, label: &str, contents: &[u8]) -> Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents,
        usage: BufferUsages::STORAGE,
    })
}

/// A storage buffer that the host also clears between chunks.
fn create_writable_storage(device: &Device, label: &str, contents: &[u8]) -> Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
    })
}

/// A storage buffer of records. The shader's array holds at least one element,
/// so an empty list uploads one zeroed record that no count reaches.
fn create_records<T: Pod>(device: &Device, label: &str, records: &[T]) -> Buffer {
    if records.is_empty() {
        create_storage(device, label, bytemuck::bytes_of(&T::zeroed()))
    } else {
        create_storage(device, label, bytemuck::cast_slice(records))
    }
}

fn empty_storage(device: &Device, label: &str) -> Buffer {
    create_storage(device, label, &[0_u8; EMPTY_STORAGE_BYTES])
}

fn read_values<T: Pod>(device: &Device, buffer: &Buffer, bytes: u64) -> Result<Vec<T>> {
    let slice = buffer.slice(..bytes);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device
        .poll(PollType::wait_indefinitely())
        .context("a readback did not finish")?;
    receiver.recv().context("a readback was cancelled")??;
    let data = slice.get_mapped_range()?;
    let values = bytemuck::cast_slice(&data).to_vec();
    drop(data);
    buffer.unmap();
    Ok(values)
}

#[cfg(test)]
mod tests {
    /// The shader source parses and validates on the CPU for both trace paths.
    #[test]
    fn the_shader_source_parses_and_validates_for_both_paths() {
        for software in [false, true] {
            let source = shader_source(software);
            let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| {
                panic!(
                    "the {} shader does not parse: {error}",
                    if software { "software" } else { "hardware" }
                )
            });
            let mut validator = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            );
            validator.validate(&module).unwrap_or_else(|error| {
                panic!(
                    "the {} shader does not validate: {error:?}",
                    if software { "software" } else { "hardware" }
                )
            });
        }
    }

    /// The shader's fixed layer array holds every layer the CPU closure can
    /// build, including the fullest optional stack.
    #[test]
    fn the_general_closure_layer_capacity_matches_its_maximum_stack() {
        let max = 9;
        let expected = format!("layers: array<GeneralLobe, {max}>,");
        for software in [false, true] {
            let source = shader_source(software);
            assert!(
                source.contains(&expected),
                "the {} shader layer array matches the CPU maximum {max}",
                if software { "software" } else { "hardware" }
            );
        }
    }

    #[test]
    fn a_scene_selects_the_features_its_materials_use() {
        let mut material = GpuMaterial::zeroed();
        material.spec = [1.0, 1.0, 1.0, 0.0];
        material.texture = [NO_TEXTURE, NO_TEXTURE, 0, 0];
        for meta in [
            &mut material.emissive_meta,
            &mut material.specular_meta,
            &mut material.specular_color_meta,
            &mut material.transmission_meta,
            &mut material.coat_weight_meta,
            &mut material.coat_roughness_meta,
            &mut material.sheen_color_meta,
            &mut material.sheen_roughness_meta,
        ] {
            meta[0] = NO_TEXTURE;
        }
        let none = ShaderFeatures::from_materials(std::slice::from_ref(&material));
        assert!(!none.general && !none.textures);

        let mut coat = material;
        coat.subsurface_params[2] = 0.5;
        let coat_features = ShaderFeatures::from_materials(std::slice::from_ref(&coat));
        assert!(coat_features.general && coat_features.coat);
        assert!(!coat_features.transmission);

        let mut glass = material;
        glass.general[2] = 1.0;
        glass.dispersion[0] = 0.5;
        let glass_features = ShaderFeatures::from_materials(std::slice::from_ref(&glass));
        assert!(glass_features.general && glass_features.transmission);
        assert!(glass_features.dispersion);

        let mut skin = material;
        skin.dispersion[2] = 0.5;
        skin.subsurface_params[1] = 1.0;
        let skin_features = ShaderFeatures::from_materials(std::slice::from_ref(&skin));
        assert!(skin_features.subsurface && skin_features.subsurface_disk);

        let mut textured = material;
        textured.texture[0] = 0;
        let textured_features = ShaderFeatures::from_materials(std::slice::from_ref(&textured));
        assert!(textured_features.textures && !textured_features.general);
        assert_eq!(textured_features.filter_modes, 1 << 0);
    }

    #[test]
    fn every_feature_selection_validates_and_translates_to_metal() {
        let mut profiles = vec![ShaderFeatures::default(), ShaderFeatures::all()];
        for field in [
            "general",
            "sheen",
            "anisotropy",
            "coat",
            "transmission",
            "dispersion",
            "subsurface",
            "subsurface_disk",
            "thin_film",
            "textures",
            "mip_filtering",
            "debug",
            "general_metal",
            "diffuse_roughness",
            "thin_wall",
            "extra_slots",
            "alpha",
            "single_light",
            "light_sphere",
            "light_rectangle",
            "light_delta",
            "finite_lights",
            "shadows",
            "subsurface_scalar",
            "subsurface_skin",
            "batched",
            "coat_tint",
            "general_alpha",
        ] {
            let mut single = ShaderFeatures::default();
            match field {
                "general" => single.general = true,
                "sheen" => single.sheen = true,
                "anisotropy" => single.anisotropy = true,
                "coat" => single.coat = true,
                "transmission" => single.transmission = true,
                "dispersion" => single.dispersion = true,
                "subsurface" => single.subsurface = true,
                "subsurface_disk" => single.subsurface_disk = true,
                "thin_film" => single.thin_film = true,
                "textures" => single.textures = true,
                "mip_filtering" => single.mip_filtering = true,
                "debug" => single.debug = true,
                "general_metal" => single.general_metal = true,
                "diffuse_roughness" => single.diffuse_roughness = true,
                "thin_wall" => single.thin_wall = true,
                "extra_slots" => single.extra_slots = true,
                "alpha" => single.alpha = true,
                "single_light" => single.single_light = true,
                "light_sphere" => single.light_sphere = true,
                "light_rectangle" => single.light_rectangle = true,
                "light_delta" => single.light_delta = true,
                "finite_lights" => single.finite_lights = true,
                "shadows" => single.shadows = true,
                "subsurface_scalar" => single.subsurface_scalar = true,
                "subsurface_skin" => single.subsurface_skin = true,
                "batched" => single.batched = true,
                "coat_tint" => single.coat_tint = true,
                "general_alpha" => single.general_alpha = true,
                _ => unreachable!(),
            }
            profiles.push(single);
        }
        for filter_bits in [0u32, 1, 0b0010, 0b0100, 0b1000, 0b1111] {
            for buckets in [0u8, 1, 0b1010_1010, 0xFF] {
                profiles.push(ShaderFeatures {
                    general: true,
                    textures: true,
                    filter_modes: filter_bits,
                    buckets,
                    alpha: true,
                    extra_slots: true,
                    mip_filtering: filter_bits & 0b0110 != 0,
                    ..ShaderFeatures::default()
                });
            }
        }
        profiles.push(ShaderFeatures {
            general: true,
            textures: true,
            filter_modes: 0b0001,
            buckets: 1,
            alpha: true,
            light_sphere: true,
            light_rectangle: true,
            light_delta: true,
            finite_lights: true,
            shadows: true,
            ..ShaderFeatures::default()
        });
        profiles.push(ShaderFeatures {
            single_light: true,
            light_sphere: true,
            light_rectangle: true,
            light_delta: true,
            finite_lights: true,
            shadows: true,
            ..ShaderFeatures::default()
        });
        profiles.push(ShaderFeatures {
            general: true,
            general_alpha: true,
            general_metal: true,
            coat: true,
            coat_tint: true,
            sheen: true,
            anisotropy: true,
            transmission: true,
            thin_wall: true,
            dispersion: true,
            subsurface: true,
            subsurface_disk: true,
            subsurface_scalar: true,
            subsurface_skin: true,
            thin_film: true,
            diffuse_roughness: true,
            textures: true,
            filter_modes: 0b1111,
            buckets: 0xFF,
            mip_filtering: true,
            extra_slots: true,
            alpha: true,
            batched: true,
            debug: true,
            ..ShaderFeatures::default()
        });
        for software in [false, true] {
            let source = shader_variant_source(software);
            for features in &profiles {
                let selected = select_shader_features(&source, *features);
                assert!(!selected.contains("// #if"), "every directive is removed");
                let module = naga::front::wgsl::parse_str(&selected).unwrap_or_else(|error| {
                    panic!(
                        "a {} shader feature selection does not parse: {error}",
                        if software { "software" } else { "hardware" }
                    )
                });
                let mut validator = naga::valid::Validator::new(
                    naga::valid::ValidationFlags::all(),
                    naga::valid::Capabilities::all(),
                );
                let info = validator.validate(&module).unwrap_or_else(|error| {
                    panic!(
                        "a {} shader feature selection does not validate: {error:?}",
                        if software { "software" } else { "hardware" }
                    )
                });
                // A Mac's device writes the kernel as Metal source. The writer
                // stops on some code that the validator takes.
                let options = naga::back::msl::Options {
                    lang_version: (3, 1),
                    fake_missing_bindings: true,
                    ..Default::default()
                };
                naga::back::msl::write_string(
                    &module,
                    &info,
                    &options,
                    &naga::back::msl::PipelineOptions::default(),
                )
                .unwrap_or_else(|error| {
                    panic!(
                        "a {} shader feature selection has no Metal source: {error}",
                        if software { "software" } else { "hardware" }
                    )
                });
            }
        }
    }

    use super::*;
    use tandoor_core::raster::Triangle;
    use tandoor_core::scene::AlphaMode;
    use tandoor_core::texture::TextureTransform;

    #[test]
    fn the_distance_bucket_words_split_targets_then_the_page() {
        let values: Vec<u32> = (1..=21).collect();
        let (targets, page) = distance_bucket_words(&values, 2);
        assert_eq!(
            targets,
            vec![[1, 2, 3, 4, 5, 6, 7], [8, 9, 10, 11, 12, 13, 14]]
        );
        assert_eq!(page, [15, 16, 17, 18, 19, 20, 21]);

        let (targets, page) = distance_bucket_words(&[], 0);
        assert!(targets.is_empty());
        assert_eq!(page, [0; FOOTPRINT_DISTANCE_WORDS]);
    }

    /// The shader's `Material` fields, as name, byte offset and byte size, laid
    /// out by WGSL's uniform rules.
    fn wgsl_material_layout(source: &str) -> Vec<(String, usize, usize)> {
        let header = "struct Material {";
        let start = source
            .find(header)
            .expect("the shader declares the material record")
            + header.len();
        let end = source[start..]
            .find('}')
            .expect("the material record closes")
            + start;
        let mut fields = Vec::new();
        let mut offset = 0_usize;
        for line in source[start..end].lines() {
            let line = line.split("//").next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (name, ty) = line
                .trim_end_matches(',')
                .split_once(':')
                .expect("a field has a name and a type");
            // Every material member is a four-component vector, aligned to 16
            // bytes, which is the whole uniform layout rule this record needs.
            let size = match ty.trim() {
                "vec4f" | "vec4u" => 16,
                other => panic!("the material record test does not know {other}"),
            };
            offset = offset.div_ceil(16) * 16;
            fields.push((name.trim().to_owned(), offset, size));
            offset += size;
        }
        fields
    }

    /// A field added to one side only, or moved on one side, shifts every later
    /// field. The shader reads the same bytes, so the two declarations must
    /// name the same fields at the same offsets.
    #[test]
    fn the_material_record_offsets_match_the_shader() {
        let shader = wgsl_material_layout(&shader_source(false));
        let record: &[(&str, usize)] = &[
            ("base", std::mem::offset_of!(GpuMaterial, base)),
            ("params", std::mem::offset_of!(GpuMaterial, params)),
            ("texture", std::mem::offset_of!(GpuMaterial, texture)),
            (
                "base_transform",
                std::mem::offset_of!(GpuMaterial, base_transform),
            ),
            ("base_scale", std::mem::offset_of!(GpuMaterial, base_scale)),
            (
                "metallic_transform",
                std::mem::offset_of!(GpuMaterial, metallic_transform),
            ),
            (
                "metallic_scale",
                std::mem::offset_of!(GpuMaterial, metallic_scale),
            ),
            ("base_rect", std::mem::offset_of!(GpuMaterial, base_rect)),
            (
                "metallic_rect",
                std::mem::offset_of!(GpuMaterial, metallic_rect),
            ),
            ("alpha", std::mem::offset_of!(GpuMaterial, alpha)),
            ("buckets", std::mem::offset_of!(GpuMaterial, buckets)),
            (
                "filter_mode",
                std::mem::offset_of!(GpuMaterial, filter_mode),
            ),
            ("spec", std::mem::offset_of!(GpuMaterial, spec)),
            ("general", std::mem::offset_of!(GpuMaterial, general)),
            ("dispersion", std::mem::offset_of!(GpuMaterial, dispersion)),
            ("subsurface", std::mem::offset_of!(GpuMaterial, subsurface)),
            (
                "subsurface_params",
                std::mem::offset_of!(GpuMaterial, subsurface_params),
            ),
            ("coat", std::mem::offset_of!(GpuMaterial, coat)),
            ("sheen", std::mem::offset_of!(GpuMaterial, sheen)),
            ("sheen2", std::mem::offset_of!(GpuMaterial, sheen2)),
            ("normal", std::mem::offset_of!(GpuMaterial, normal)),
            (
                "coat_normal",
                std::mem::offset_of!(GpuMaterial, coat_normal),
            ),
            (
                "emissive_meta",
                std::mem::offset_of!(GpuMaterial, emissive_meta),
            ),
            (
                "emissive_xform",
                std::mem::offset_of!(GpuMaterial, emissive_xform),
            ),
            (
                "emissive_scale",
                std::mem::offset_of!(GpuMaterial, emissive_scale),
            ),
            (
                "specular_meta",
                std::mem::offset_of!(GpuMaterial, specular_meta),
            ),
            (
                "specular_xform",
                std::mem::offset_of!(GpuMaterial, specular_xform),
            ),
            (
                "specular_scale",
                std::mem::offset_of!(GpuMaterial, specular_scale),
            ),
            (
                "specular_color_meta",
                std::mem::offset_of!(GpuMaterial, specular_color_meta),
            ),
            (
                "specular_color_xform",
                std::mem::offset_of!(GpuMaterial, specular_color_xform),
            ),
            (
                "specular_color_scale",
                std::mem::offset_of!(GpuMaterial, specular_color_scale),
            ),
            (
                "transmission_meta",
                std::mem::offset_of!(GpuMaterial, transmission_meta),
            ),
            (
                "transmission_xform",
                std::mem::offset_of!(GpuMaterial, transmission_xform),
            ),
            (
                "transmission_scale",
                std::mem::offset_of!(GpuMaterial, transmission_scale),
            ),
            (
                "coat_weight_meta",
                std::mem::offset_of!(GpuMaterial, coat_weight_meta),
            ),
            (
                "coat_weight_xform",
                std::mem::offset_of!(GpuMaterial, coat_weight_xform),
            ),
            (
                "coat_weight_scale",
                std::mem::offset_of!(GpuMaterial, coat_weight_scale),
            ),
            (
                "coat_roughness_meta",
                std::mem::offset_of!(GpuMaterial, coat_roughness_meta),
            ),
            (
                "coat_roughness_xform",
                std::mem::offset_of!(GpuMaterial, coat_roughness_xform),
            ),
            (
                "coat_roughness_scale",
                std::mem::offset_of!(GpuMaterial, coat_roughness_scale),
            ),
            (
                "sheen_color_meta",
                std::mem::offset_of!(GpuMaterial, sheen_color_meta),
            ),
            (
                "sheen_color_xform",
                std::mem::offset_of!(GpuMaterial, sheen_color_xform),
            ),
            (
                "sheen_color_scale",
                std::mem::offset_of!(GpuMaterial, sheen_color_scale),
            ),
            (
                "sheen_roughness_meta",
                std::mem::offset_of!(GpuMaterial, sheen_roughness_meta),
            ),
            (
                "sheen_roughness_xform",
                std::mem::offset_of!(GpuMaterial, sheen_roughness_xform),
            ),
            (
                "sheen_roughness_scale",
                std::mem::offset_of!(GpuMaterial, sheen_roughness_scale),
            ),
        ];
        assert_eq!(
            shader.len(),
            record.len(),
            "the shader and the record declare a different number of fields"
        );
        for (index, ((name, offset, size), (expected, expected_offset))) in
            shader.iter().zip(record).enumerate()
        {
            assert_eq!(
                name.as_str(),
                *expected,
                "field {index} is {} in the shader and {expected} in the record",
                name
            );
            assert_eq!(*offset, *expected_offset, "field {name}");
            assert_eq!(*size, 16, "field {name}");
        }
        let last = shader.last().expect("the record is not empty");
        assert_eq!(
            std::mem::size_of::<GpuMaterial>(),
            last.1 + last.2,
            "the record's size does not match the shader's struct"
        );
    }

    /// The closure table buffer carries each Cycles table at the offset the
    /// shader reads, and the shader's offset constants agree with the core.
    #[test]
    fn the_closure_tables_match_the_shader_offsets() {
        use tandoor_core::closure::{
            CLOSURE_TABLE_FLOATS, TABLE_CIE_COLOR_MATCH_OFFSET, TABLE_CIE_D65_SPD_OFFSET,
            TABLE_GGX_E_AVG_OFFSET, TABLE_GGX_E_OFFSET, TABLE_GGX_GEN_SCHLICK_IOR_S_OFFSET,
            TABLE_GGX_GEN_SCHLICK_S_OFFSET, TABLE_GGX_GLASS_E_AVG_OFFSET, TABLE_GGX_GLASS_E_OFFSET,
            TABLE_GGX_GLASS_INV_E_AVG_OFFSET, TABLE_GGX_GLASS_INV_E_OFFSET, TABLE_SHEEN_LTC_OFFSET,
            TABLE_THIN_FILM_CMF_OFFSET, closure_table_values, ggx_average_reflectance,
            ggx_dielectric_interpolation, ggx_directional_reflectance, ggx_metal_interpolation,
        };
        let values = closure_table_values();
        assert_eq!(values.len(), CLOSURE_TABLE_FLOATS);
        let source = shader_source(false);
        for (name, expected) in [
            ("TABLE_GGX_E_OFFSET", TABLE_GGX_E_OFFSET),
            ("TABLE_GGX_E_AVG_OFFSET", TABLE_GGX_E_AVG_OFFSET),
            (
                "TABLE_GGX_GEN_SCHLICK_IOR_S_OFFSET",
                TABLE_GGX_GEN_SCHLICK_IOR_S_OFFSET,
            ),
            (
                "TABLE_GGX_GEN_SCHLICK_S_OFFSET",
                TABLE_GGX_GEN_SCHLICK_S_OFFSET,
            ),
            ("TABLE_GGX_GLASS_E_OFFSET", TABLE_GGX_GLASS_E_OFFSET),
            ("TABLE_GGX_GLASS_E_AVG_OFFSET", TABLE_GGX_GLASS_E_AVG_OFFSET),
            ("TABLE_GGX_GLASS_INV_E_OFFSET", TABLE_GGX_GLASS_INV_E_OFFSET),
            (
                "TABLE_GGX_GLASS_INV_E_AVG_OFFSET",
                TABLE_GGX_GLASS_INV_E_AVG_OFFSET,
            ),
            ("TABLE_SHEEN_LTC_OFFSET", TABLE_SHEEN_LTC_OFFSET),
            ("TABLE_THIN_FILM_CMF_OFFSET", TABLE_THIN_FILM_CMF_OFFSET),
            ("TABLE_CIE_COLOR_MATCH_OFFSET", TABLE_CIE_COLOR_MATCH_OFFSET),
            ("TABLE_CIE_D65_SPD_OFFSET", TABLE_CIE_D65_SPD_OFFSET),
        ] {
            let declaration = format!("const {name}: u32 = {expected}u;");
            assert!(
                source.contains(&declaration),
                "the shader must declare {name} as {expected}"
            );
        }
        assert!(
            (values[TABLE_GGX_E_OFFSET] - 1.0).abs() < 1e-6,
            "the GGX E table starts at its first entry"
        );
        assert!(
            (values[TABLE_GGX_E_AVG_OFFSET] - 1.0).abs() < 1e-6,
            "the GGX Eavg table starts at its first entry"
        );
        assert!(
            (values[TABLE_GGX_GEN_SCHLICK_IOR_S_OFFSET] - 1.0).abs() < 1e-6,
            "the dielectric interpolation table starts at its first entry"
        );
        assert!(
            (values[TABLE_GGX_GEN_SCHLICK_S_OFFSET] - 1.0).abs() < 1e-6,
            "the fixed-exponent table starts at its first entry"
        );
        assert!((ggx_directional_reflectance(1.0, 1.0) - 0.306_853).abs() < 2e-6);
        assert!((ggx_average_reflectance(1.0) - 0.409_137).abs() < 2e-6);
        assert!((ggx_dielectric_interpolation(1.0, 1.0, 1.5) - 0.001_382_315).abs() < 2e-6);
        assert!((ggx_metal_interpolation(1.0, 1.0) - 0.000_172).abs() < 2e-6);
        assert!(
            (values[TABLE_CIE_COLOR_MATCH_OFFSET] - 0.0014).abs() < 1e-6,
            "the CIE colour-matching table starts at 380 nm"
        );
        assert!(
            (values[TABLE_CIE_D65_SPD_OFFSET] - 49.9755).abs() < 1e-4,
            "the D65 table starts at 380 nm"
        );
        assert!(
            (values[TABLE_THIN_FILM_CMF_OFFSET] - 1.0).abs() < 1e-5,
            "the normalized thin-film table starts at its first entry"
        );
    }

    /// The path sampler uses the Cycles blue-noise-pure coordinates and slots.
    #[test]
    fn the_shader_path_sampler_uses_the_cycles_slots() {
        for software in [false, true] {
            let source = shader_source(software);
            for needle in [
                "let film_y = height - 1u - page_y;",
                "let primary_direction = path_rng_3d(rng.index, PRNG_BOUNCE_NUM + PRNG_SURFACE_BSDF);",
                "let exit_direction = path_rng_3d(",
                "rng.offset + 2u * PRNG_BOUNCE_NUM,",
                "rng.offset = exit_rng.offset;",
                "hash_uint3(rng.pixel ^ 0x68bc21ebu, rng.offset, rng.sample)",
                "lcg_state = lcg_state * 1103515245u + 12345u;",
                "let offset = vec2f(pixel_filter.x, 1.0 - pixel_filter.y);",
                "pixel_filter = hash_float2_to_float2(pixel_filter);",
                "gsample_cos_hemisphere(",
            ] {
                assert!(
                    source.contains(needle),
                    "the shader must contain {needle:?} for the {} path",
                    if software { "software" } else { "hardware" }
                );
            }
            assert!(
                !source.contains("fn cosine_hemisphere("),
                "the polar cosine helper must not remain"
            );
        }
    }

    /// A dropped command names the batch that dropped it.
    #[test]
    fn a_dropped_command_names_the_batch() {
        let message = shaded_error(
            "the radiance pass, page box (1x1), rows 0..1, chunk 0..1, samples 65536..131072",
            0,
            1,
            "detail",
        );
        assert!(message.contains("samples 65536..131072"), "{message}");
        assert!(message.contains("shaded 0 of 1"), "{message}");
        assert!(
            message.contains("a GPU command did not complete"),
            "{message}"
        );
    }

    #[test]
    fn a_row_range_selects_the_bands_that_intersect_it() {
        assert_eq!(selected_band_rows(None, 4096, 512), (0, 4096));
        assert_eq!(
            selected_band_rows(
                Some(RowRange {
                    start: 600,
                    end: 900
                }),
                4096,
                512
            ),
            (512, 1024)
        );
        assert_eq!(
            selected_band_rows(Some(RowRange { start: 0, end: 512 }), 4096, 512),
            (0, 512)
        );
        assert_eq!(
            selected_band_rows(
                Some(RowRange {
                    start: 256,
                    end: 257
                }),
                1024,
                256
            ),
            (256, 512)
        );
        // A final short band stops at the page height.
        assert_eq!(
            selected_band_rows(
                Some(RowRange {
                    start: 900,
                    end: 1000
                }),
                1000,
                512
            ),
            (512, 1000)
        );
    }

    /// A finalize failure names the texels it did not write.
    #[test]
    fn an_unwritten_texel_is_named_by_its_row_and_column() {
        let message = finalize_error("box", 4, &[9, 14], 18, 32, Some([1.0, 2.0, 3.0, 0.0]));
        assert!(
            message.contains("did not reach 18 of 32 shaded texel(s) on page box"),
            "{message}"
        );
        assert!(message.contains("texel 9 (row 2, column 1)"), "{message}");
        assert!(message.contains("texel 14 (row 3, column 2)"), "{message}");
        assert!(message.contains("... and 16 more"), "{message}");
        assert!(
            message.contains("the first holds [1.0, 2.0, 3.0, 0.0]"),
            "{message}"
        );
    }

    #[test]
    fn the_colour_roles_store_their_source_bytes() {
        assert_eq!(
            TextureRole::Base.format(),
            wgpu::TextureFormat::Rgba8Unorm,
            "the base colour role stores sRGB bytes and the shader decodes the blended colour"
        );
        assert_eq!(
            TextureRole::Metallic.format(),
            wgpu::TextureFormat::Rgba8Unorm,
            "the metallic-roughness channels are linear data"
        );
        assert_eq!(TextureRole::Base.label(), "base colour");
        assert_eq!(TextureRole::Metallic.label(), "metallic-roughness");
    }

    #[test]
    fn the_chart_mask_words_carry_each_texel_bit() {
        let bytes = [0b0000_0001, 0, 0, 0, 0b1000_0000, 0b0000_0010];
        let words = chart_mask_words(&bytes);
        assert_eq!(words.len(), 2);
        assert_ne!(words[0] & 1, 0, "texel 0");
        assert_ne!(words[1] & (1 << 7), 0, "texel 39");
        assert_ne!(words[1] & (1 << 9), 0, "texel 41");
        assert_eq!(chart_mask_words(&[]), vec![0]);
    }

    /// The shader's test, mirrored for the packer tests.
    fn mask_contains(words: &[u32], index: u32) -> bool {
        words[(index >> 5) as usize] & (1 << (index & 31)) != 0
    }

    /// Pack a page's covered texels from a row-major predicate.
    fn page_mask(width: usize, height: usize, covered: impl Fn(usize, usize) -> bool) -> Vec<u32> {
        let mut bytes = vec![0_u8; (width * height).div_ceil(8)];
        for y in 0..height {
            for x in 0..width {
                if covered(x, y) {
                    let index = y * width + x;
                    bytes[index / 8] |= 1 << (index % 8);
                }
            }
        }
        chart_mask_words(&bytes)
    }

    #[test]
    fn the_chart_mask_words_follow_the_page_row_order() {
        // An 8 x 8 page with a 4 x 2 block in the top-left: rows 0 and 1,
        // columns 0 to 3.
        let words = page_mask(8, 8, |x, y| x < 4 && y < 2);

        // The off-diagonal pair separates a row-major index from a transposed
        // one: (3, 1) is covered and (1, 3) is not. A mask indexed x * height
        // + y would swap them.
        assert!(mask_contains(&words, 8 + 3), "texel (3, 1) is covered");
        assert!(!mask_contains(&words, 24 + 1), "texel (1, 3) is not");

        // The block's lower edge: (1, 1) is covered and (1, 2) is not.
        assert!(mask_contains(&words, 8 + 1));
        assert!(!mask_contains(&words, 16 + 1));

        // A mask built one row lower covers rows 1 and 2. The top edge bit
        // (1, 0) moves from covered to uncovered, and (1, 2) from uncovered to
        // covered; (1, 1) stays covered in both.
        let shifted = page_mask(8, 8, |x, y| x < 4 && (1..3).contains(&y));
        assert!(!mask_contains(&shifted, 1), "texel (1, 0) moved down");
        assert!(mask_contains(&shifted, 16 + 1), "texel (1, 2) moved down");
        assert!(mask_contains(&shifted, 8 + 1), "texel (1, 1) stays covered");

        // A transposed mask puts the covered block's bits at the mirrored
        // indices.
        let transposed = page_mask(8, 8, |x, y| y < 4 && x < 2);
        assert!(!mask_contains(&transposed, 8 + 3));
        assert!(mask_contains(&transposed, 24 + 1));
    }

    #[test]
    fn a_footprint_chunk_keeps_one_dispatch_inside_a_word() {
        let per_texel = 64_u64 * (8 + 1) * FOOTPRINT_HITS_PER_BOUNCE;
        let plan =
            dispatch_plan(64, 8, 64, 64, usize::MAX, u64::MAX).expect("a production setting");
        assert_eq!(
            plan.chunk_texels,
            (u64::from(u32::MAX) / per_texel) as usize
        );
        assert!(plan.chunk_texels as u64 * per_texel <= u64::from(u32::MAX));
        assert!(!plan.batched);
        assert_eq!(plan.sample_batch, 64);
        assert!(
            dispatch_plan(
                u32::MAX,
                8,
                SAMPLE_BATCH,
                64,
                MAX_DISPATCH_TEXELS_HARDWARE,
                MAX_DISPATCH_PATHS
            )
            .is_err(),
            "one texel cannot fit"
        );
        // A path budget below one direct dispatch's samples keeps one texel
        // and reports paths above the budget instead of looping forever.
        let floor = dispatch_plan(16, 0, 16, 64, 64, 8).expect("a floor chunk");
        assert_eq!(floor.chunk_texels, 1);
        assert_eq!(floor.sample_batch, 16);
        assert!(!floor.batched);
        assert_eq!(floor.chunk_texels as u64 * 16, 16);
        assert!(dispatch_plan(16, 0, 16, 64, 0, MAX_DISPATCH_PATHS).is_err());
        assert!(dispatch_plan(16, 0, 16, 64, 64, 0).is_err());
    }

    /// The dispatch plan splits the reported large software bands and bounds a
    /// production-sized high-sample page with wide chunks and a multi-sample
    /// batch, using chunk-local accumulator memory instead of one sample per
    /// dispatch.
    #[test]
    fn a_dispatch_plan_splits_large_bands_and_bounds_large_pages() {
        let (software_texels, software_paths) = dispatch_limits(true);
        let (hardware_texels, hardware_paths) = dispatch_limits(false);
        assert_eq!(
            (software_texels, software_paths),
            (MAX_DISPATCH_TEXELS_SOFTWARE, MAX_DISPATCH_PATHS)
        );
        assert_eq!(
            (hardware_texels, hardware_paths),
            (MAX_DISPATCH_TEXELS_HARDWARE, MAX_DISPATCH_PATHS)
        );
        for (band_texels, samples, bounces) in [(68_925, 1, 10), (100_336, 1, 10), (3_508, 16, 10)]
        {
            let plan = dispatch_plan(
                samples,
                bounces,
                SAMPLE_BATCH,
                band_texels,
                software_texels,
                software_paths,
            )
            .expect("a band plan");
            assert!(!plan.batched, "samples {samples} must stay direct");
            assert_eq!(plan.sample_batch, samples);
            assert!(
                plan.chunk_texels < band_texels,
                "samples {samples}, bounces {bounces}: chunk {} must split band {band_texels}",
                plan.chunk_texels
            );
            assert!(plan.chunk_texels <= software_texels);
            assert!(
                plan.chunk_texels as u64 * u64::from(samples) <= software_paths,
                "samples {samples}: paths exceed the budget"
            );
            assert!(band_texels.div_ceil(plan.chunk_texels) > 1);
        }
        let band_texels = 512 * 256;
        for (samples, bounces) in [(1, 10), (16, 10), (1, 8)] {
            let plan = dispatch_plan(
                samples,
                bounces,
                SAMPLE_BATCH,
                band_texels,
                software_texels,
                software_paths,
            )
            .expect("a band plan");
            assert!(!plan.batched);
            assert!(plan.chunk_texels < band_texels);
            assert!(plan.chunk_texels <= software_texels);
            assert!(plan.chunk_texels as u64 * u64::from(samples) <= software_paths);
            assert!(band_texels.div_ceil(plan.chunk_texels) > 1);
            let hardware = dispatch_plan(
                samples,
                bounces,
                SAMPLE_BATCH,
                band_texels,
                hardware_texels,
                hardware_paths,
            )
            .expect("a hardware band plan");
            assert!(!hardware.batched);
            assert!(hardware.chunk_texels < band_texels);
            assert!(hardware.chunk_texels <= hardware_texels);
            assert!(hardware.chunk_texels as u64 * u64::from(samples) <= hardware_paths);
            assert!(band_texels.div_ceil(hardware.chunk_texels) > 1);
        }
        // A large page at the validation sample and bounce counts uses the
        // chunk-local batch path: the chunk stays wide, the batch covers many
        // samples, the memory is bounded by the chunk width and the dispatch
        // count stays far below one dispatch per sample.
        let bands = [
            332_107_usize,
            1_085_176,
            724_267,
            606_670,
            1_091_567,
            282_191,
            291_892,
            816_665,
        ];
        let shading_texels: usize = bands.iter().sum();
        assert_eq!(shading_texels, 5_230_535);
        let band_texels = 1_091_567_usize;
        let large = dispatch_plan(
            1024,
            10,
            SAMPLE_BATCH,
            band_texels,
            hardware_texels,
            hardware_paths,
        )
        .expect("a large-page plan");
        assert!(
            large.batched,
            "the large page must use the chunk-local batch"
        );
        assert_eq!(large.chunk_texels, 22_429);
        assert_eq!(large.sample_batch, 178);
        assert_eq!(
            large.chunk_texels as u64 * u64::from(large.sample_batch),
            3_992_362
        );
        assert!(large.chunk_texels as u64 * u64::from(large.sample_batch) <= hardware_paths);
        let chunk_batch_bytes = batch_sum_bytes(large.chunk_texels as u64);
        assert_eq!(chunk_batch_bytes, 717_728);
        assert!(chunk_batch_bytes <= 4 * 1024 * 1024);
        let batches = 1024_u32.div_ceil(large.sample_batch);
        assert_eq!(batches, 6);
        let chunks: usize = bands
            .iter()
            .map(|band| band.div_ceil(large.chunk_texels))
            .sum();
        assert_eq!(chunks, 238);
        let dispatches = chunks * batches as usize;
        assert_eq!(dispatches, 1_428);
        // A page above the sample batch still covers several samples per
        // dispatch instead of falling to one sample.
        let batched = dispatch_plan(
            8192,
            10,
            SAMPLE_BATCH,
            band_texels,
            hardware_texels,
            hardware_paths,
        )
        .expect("a batched plan");
        assert!(batched.batched);
        assert!(batched.sample_batch > 1);
        assert!(u64::from(batched.sample_batch) * batched.chunk_texels as u64 <= hardware_paths);
        // A sample count that still fits a wide direct chunk keeps the direct
        // path; the path budget then limits the chunk width.
        let paths = dispatch_plan(
            244,
            10,
            SAMPLE_BATCH,
            band_texels,
            hardware_texels,
            hardware_paths,
        )
        .expect("a path-limited plan");
        assert!(!paths.batched);
        assert_eq!(paths.chunk_texels, (hardware_paths / 244) as usize);
        assert!(paths.chunk_texels as u64 * 244 <= hardware_paths);
    }

    /// A direction chunk counts every emitter sample's shadow ray against the
    /// ray path's budgets.
    #[test]
    fn a_direction_chunk_stays_in_the_dispatch_budget() {
        use tandoor_core::direction::DirectionKind;

        let light = |kind, samples| DirectionLight {
            name: "light".to_owned(),
            kind,
            position: [0.0; 3],
            direction: [0.0, -1.0, 0.0],
            color: [1.0; 3],
            intensity: 1.0,
            range: 0.0,
            cast_shadows: true,
            inner_cos: 0.0,
            outer_cos: 0.0,
            area: [1.0; 2],
            width_axis: [1.0, 0.0, 0.0],
            samples,
        };
        for software in [false, true] {
            let (max_texels, max_rays) = dispatch_limits(software);
            assert_eq!(direction_chunk(&[], software), max_texels);
            assert_eq!(
                direction_chunk(&[light(DirectionKind::Point, 3)], software),
                max_texels
            );
            let mut lights = vec![light(DirectionKind::Area, 3); 1_000];
            lights.push(light(DirectionKind::Spot, 3));
            let chunk = direction_chunk(&lights, software);
            assert_eq!(chunk as u64, max_rays / 9_001);
            let dense = light(DirectionKind::Area, 3_000);
            assert_eq!(direction_chunk(&[dense], software), 1);
        }
    }

    #[test]
    fn a_batch_accumulator_over_a_limit_names_the_field() {
        let limits = wgpu::Limits {
            max_storage_buffer_binding_size: 1024,
            max_buffer_size: 4096,
            ..wgpu::Limits::default()
        };
        let check =
            |texels, limits| check_storage_limit("the batch sums", batch_sum_bytes(texels), limits);
        check(8, &limits).expect("small batch accumulators fit");
        let error = check(64, &limits).expect_err("the sums exceed the limit");
        assert!(error.to_string().contains("the batch sums"), "{error}");
        let buffer_limits = wgpu::Limits {
            max_storage_buffer_binding_size: 1 << 20,
            max_buffer_size: 1024,
            ..wgpu::Limits::default()
        };
        let error = check(64, &buffer_limits).expect_err("the sums exceed the buffer");
        assert!(error.to_string().contains("the batch sums"), "{error}");
    }

    #[test]
    fn a_footprint_buffer_over_a_limit_names_the_field() {
        let binding_limited = wgpu::Limits {
            max_storage_buffer_binding_size: 1024,
            max_buffer_size: 4096,
            ..wgpu::Limits::default()
        };
        assert!(check_storage_limit("the chart mask", 1024, &binding_limited).is_ok());

        let error = check_storage_limit("the chart mask", 2048, &binding_limited)
            .expect_err("the binding limit is over")
            .to_string();
        assert!(
            error.contains("the chart mask") && error.contains("1024"),
            "{error}"
        );

        let buffer_limited = wgpu::Limits {
            max_storage_buffer_binding_size: 8192,
            max_buffer_size: 2048,
            ..wgpu::Limits::default()
        };
        let error = check_storage_limit("the footprint counters", 4096, &buffer_limited)
            .expect_err("the buffer limit is over")
            .to_string();
        assert!(
            error.contains("the footprint counters") && error.contains("2048"),
            "{error}"
        );
    }

    #[test]
    fn the_outside_share_survives_no_checked_hits() {
        let empty = FootprintCounts::default();
        assert_eq!(empty.outside_share(), 0.0);

        let counts = FootprintCounts {
            checked_hits: 8,
            outside_chart_hits: 2,
            mask_bytes: 0,
        };
        assert!((counts.outside_share() - 0.25).abs() < 1e-12);
    }

    fn texel(data: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let at = (y * width + x) * 4;
        data[at..at + 4].try_into().expect("four channels")
    }

    fn striped(width: u32, height: u32) -> TextureImage {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            let value = if y == 0 { 0 } else { 255 };
            for _ in 0..width {
                rgba.extend([value, value, value, 255]);
            }
        }
        TextureImage {
            name: "striped".to_owned(),
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn a_non_square_image_keeps_its_texels_and_its_taps() {
        // Four texels wide and two tall: the top row is black and the bottom
        // row is white. The layer is four wide, so only the bottom edge needs a
        // border.
        let image = striped(4, 2);
        let placed = place_layer(&image, 4).expect("the shorter axis needs a border");
        assert_eq!(placed.len(), 4 * 4 * 4);
        for x in 0..4 {
            assert_eq!(texel(&placed, 4, x, 0), [0, 0, 0, 255], "row 0 at {x}");
            assert_eq!(
                texel(&placed, 4, x, 1),
                [255, 255, 255, 255],
                "row 1 at {x}"
            );
            // The row past the image repeats the last row, so the tap at
            // v = 1 reads the edge value instead of blending with padding.
            assert_eq!(
                texel(&placed, 4, x, 2),
                [255, 255, 255, 255],
                "bottom tap at {x}"
            );
        }
    }

    #[test]
    fn a_narrow_image_keeps_its_right_border_and_corner() {
        // Two texels wide and four tall in an eight-side layer: the right
        // column, the bottom row and the corner where they meet are all padding
        // that the bilinear taps can reach.
        let width = 2_usize;
        let height = 4_usize;
        let mut rgba = vec![0_u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let at = (y * width + x) * 4;
                let value = (x * 16 + y) as u8;
                rgba[at..at + 4].copy_from_slice(&[value, value, value, 255]);
            }
        }
        let image = TextureImage {
            name: "narrow".to_owned(),
            width: width as u32,
            height: height as u32,
            rgba: rgba.clone(),
        };
        let placed = place_layer(&image, 8).expect("both borders are needed");

        for y in 0..height {
            assert_eq!(texel(&placed, 8, 0, y), texel(&rgba, width, 0, y));
            assert_eq!(texel(&placed, 8, 1, y), texel(&rgba, width, 1, y));
            assert_eq!(
                texel(&placed, 8, 2, y),
                texel(&rgba, width, 1, y),
                "right border at row {y}"
            );
        }
        for x in 0..=width {
            let source = x.min(width - 1);
            assert_eq!(
                texel(&placed, 8, x, height),
                texel(&rgba, width, source, height - 1),
                "bottom border at column {x}"
            );
        }
        assert_eq!(
            texel(&placed, 8, width, height),
            texel(&rgba, width, width - 1, height - 1),
            "the corner repeats the image's bottom-right texel"
        );
    }

    #[test]
    fn a_wide_image_keeps_its_corner_texels() {
        let width = 512_usize;
        let height = 256_usize;
        let mut rgba = vec![0_u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let at = (y * width + x) * 4;
                rgba[at] = (x % 256) as u8;
                rgba[at + 1] = y as u8;
                rgba[at + 2] = ((x + y) % 251) as u8;
                rgba[at + 3] = 255;
            }
        }
        let image = TextureImage {
            name: "wide".to_owned(),
            width: width as u32,
            height: height as u32,
            rgba: rgba.clone(),
        };
        let placed = place_layer(&image, 512).expect("the shorter axis needs a border");
        for (x, y) in [(0, 0), (511, 0), (0, 255), (511, 255), (123, 77)] {
            assert_eq!(
                texel(&placed, 512, x, y),
                texel(&rgba, 512, x, y),
                "corner or interior texel ({x}, {y})"
            );
        }
        for x in [0, 1, 255, 511] {
            assert_eq!(
                texel(&placed, 512, x, 256),
                texel(&rgba, 512, x, 255),
                "bottom tap at {x}"
            );
        }

        // A full-size image is written in place with no copy.
        let square = TextureImage {
            name: "square".to_owned(),
            width: 256,
            height: 256,
            rgba: vec![9; 256 * 256 * 4],
        };
        assert!(place_layer(&square, 256).is_none());
    }

    fn scene_with_base_images(images: Vec<TextureImage>, refs: &[u32]) -> Scene {
        let materials = refs
            .iter()
            .enumerate()
            .map(|(index, &image)| Material {
                name: format!("material-{index}"),
                base_color: [1.0; 3],
                base_color_alpha: 1.0,
                metallic: 0.0,
                roughness: 1.0,
                emissive: [0.0; 3],
                alpha_mode: AlphaMode::Opaque,
                alpha_cutoff: 0.5,
                base_color_texture: Some(MaterialTextureRef {
                    image,
                    uv_set: 0,
                    wrap: [WrapMode::Repeat; 2],
                    transform: TextureTransform::default(),
                    filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
                }),
                metallic_roughness_texture: None,
                specular_factor: 1.0,
                ior: 1.5,

                ..Material::default()
            })
            .collect();
        Scene {
            meshes: Vec::new(),
            materials,
            images,
            triangle_count: 0,
        }
    }

    #[test]
    fn a_shared_image_holds_one_layer() {
        let scene = scene_with_base_images(vec![striped(4, 2), striped(8, 4)], &[0, 0, 1]);
        let plan = plan_role(&scene, true, "base colour").expect("the images sit on the ladder");
        assert_eq!(
            plan.placements,
            vec![Some((0, 0)), Some((0, 1))],
            "image 0 is shared and both images share the small class"
        );
        let memory = texture_memory(&scene).expect("the images sit on the ladder");
        assert_eq!(memory.base.buckets.len(), 1);
        assert_eq!(memory.base.buckets[0].layers, 2);
        assert_eq!(
            memory.base.buckets[0].side, 8,
            "the bucket side is the largest actual image side"
        );
    }

    #[test]
    fn an_image_above_the_ladder_top_is_a_named_error() {
        let huge = TextureImage {
            name: "huge".to_owned(),
            width: 20_000,
            height: 8,
            rgba: vec![0; 4],
        };
        let scene = scene_with_base_images(vec![huge], &[0]);
        let error = plan_role(&scene, true, "base colour")
            .expect_err("no ladder class can hold the image without resampling")
            .to_string();
        assert!(error.contains("huge"), "{error}");
        assert!(error.contains("20000"), "{error}");
        assert!(error.contains("16384"), "{error}");
        assert!(error.contains("base colour"), "{error}");

        let error = texture_memory(&scene)
            .expect_err("the memory report refuses the image too")
            .to_string();
        assert!(
            error.contains("base colour") && error.contains("20000"),
            "{error}"
        );

        // An image at the top rung still plans, so the refusal starts above it.
        let top = TextureImage {
            name: "top".to_owned(),
            width: 16_384,
            height: 16_384,
            rgba: vec![0; 4],
        };
        let scene = scene_with_base_images(vec![top], &[0]);
        let memory = texture_memory(&scene).expect("the top rung holds the image");
        assert_eq!(memory.base.buckets.len(), 1);
        assert_eq!(memory.base.buckets[0].side, 16_384);
    }

    #[test]
    fn a_bucket_over_a_limit_names_the_field() {
        let error = check_bucket_limits(9000, 300, "base colour", 8192, 256)
            .expect_err("the side and the layer count are both over")
            .to_string();
        assert!(error.contains("9000") && error.contains("8192"), "{error}");

        let error = check_bucket_limits(64, 300, "metallic-roughness", 8192, 256)
            .expect_err("the layer count is over")
            .to_string();
        assert!(
            error.contains("300") && error.contains("256") && error.contains("metallic-roughness"),
            "{error}"
        );

        assert!(check_bucket_limits(8192, 256, "base colour", 8192, 256).is_ok());
    }

    #[test]
    fn a_trace_that_shaded_nothing_is_a_named_error() {
        let gib = 1024_u64 * 1024 * 1024;
        let memory = TextureMemory {
            base: TextureRoleMemory {
                buckets: vec![TextureBucketMemory {
                    side: 4096,
                    layers: 128,
                    mip_levels: 1,
                    bytes: 8 * gib,
                }],
                bytes: 8 * gib,
            },
            metallic: TextureRoleMemory {
                buckets: vec![TextureBucketMemory {
                    side: 128,
                    layers: 127,
                    mip_levels: 1,
                    bytes: gib,
                }],
                bytes: gib,
            },
        };

        let label = "the radiance pass, page room (8x8), chunk 0..64";
        let error = check_shaded(label, 0, 64, &memory).expect_err("a dropped command must fail");
        let text = error.to_string();
        assert!(text.contains(label), "{text}");
        assert!(text.contains("shaded 0 of 64"), "{text}");
        assert!(text.contains("did not complete"), "{text}");
        assert!(text.contains("9.00 GiB"), "{text}");
        assert!(text.contains("base buckets: 1"), "{text}");
        assert!(text.contains("metallic-roughness buckets: 1"), "{text}");
        assert!(text.contains("largest side 4096"), "{text}");

        assert!(check_shaded(label, 64, 64, &memory).is_ok());
        assert!(check_shaded(label, 63, 64, &memory).is_err());
        assert!(check_shaded(label, 0, 0, &memory).is_ok());

        let error = check_shaded(label, 65, 64, &memory).expect_err("an over-count must fail");
        let text = error.to_string();
        assert!(text.contains(label), "{text}");
        assert!(text.contains("shaded 65 valid texels"), "{text}");
        assert!(text.contains("dispatched only 64"), "{text}");
        assert!(text.contains("outside its range"), "{text}");
        assert!(text.contains("9.00 GiB"), "{text}");
        assert!(text.contains("base buckets: 1"), "{text}");
        assert!(text.contains("metallic-roughness buckets: 1"), "{text}");
        assert!(text.contains("largest side 4096"), "{text}");
    }

    fn raster_triangle(mesh: u32, positions: [[f32; 3]; 3]) -> Triangle {
        Triangle {
            positions,
            normals: [[0.0, 0.0, 1.0]; 3],
            uvs: [[0.0, 0.0]; 3],
            material: 0,
            mesh,
            group: mesh,
        }
    }

    fn tie_raster(triangles: Vec<Triangle>) -> (Rasterised, Bvh) {
        let raster = Rasterised {
            width: 1,
            height: 1,
            triangles,
            texels: Vec::new(),
            covered: Vec::new(),
            mesh_triangle_start: Vec::new(),
            mirrored_triangles: 0,
            degenerate_triangles: 0,
            owners: Vec::new(),
            islands: Vec::new(),
            overlaps: Vec::new(),
            zero_area: Vec::new(),
        };
        let positions: Vec<[[f32; 3]; 3]> = raster
            .triangles
            .iter()
            .map(|triangle| triangle.positions)
            .collect();
        let bvh = Bvh::build(&positions);
        (raster, bvh)
    }

    fn tie_sets(triangles: Vec<Triangle>) -> (Vec<bool>, Vec<bool>, Vec<bool>) {
        let (raster, bvh) = tie_raster(triangles);
        tie_triangle_flags(&raster, &bvh)
    }

    fn tie_sets_with_workers(
        triangles: Vec<Triangle>,
        workers: usize,
    ) -> (Vec<bool>, Vec<bool>, Vec<bool>) {
        let (raster, bvh) = tie_raster(triangles);
        tie_triangle_flags_with_workers(&raster, &bvh, workers)
    }

    #[test]
    fn the_parallel_tie_scan_matches_the_serial_scan_on_synthetic_cases() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) as f32 / (1_u32 << 31) as f32) * 4.0
        };
        let mut triangles = Vec::new();
        for index in 0..600_u32 {
            let base = [next(), next(), next()];
            let triangle = [base, [next(), next(), next()], [next(), next(), next()]];
            triangles.push(raster_triangle(index % 5, triangle));
            if index % 23 == 0 {
                triangles.push(raster_triangle(
                    index % 5 + 1,
                    [triangle[2], triangle[0], triangle[1]],
                ));
            }
        }
        let first = triangles[0].positions;
        let duplicate_index = triangles.len();
        triangles.push(raster_triangle(7, first));
        // Add explicit coplanar overlap, crossing, shared-corner and T-junction
        // shapes so the parallel path sees every flag kind.
        let coplanar = triangles.len();
        triangles.push(raster_triangle(
            0,
            [[100.0, 0.0, 0.0], [100.4, 0.0, 0.0], [100.0, 0.4, 0.0]],
        ));
        triangles.push(raster_triangle(
            0,
            [[100.05, 0.05, 0.0], [100.3, 0.05, 0.0], [100.05, 0.3, 0.0]],
        ));
        let crossing = triangles.len();
        triangles.push(raster_triangle(
            0,
            [[200.0, 0.0, 0.0], [202.0, 0.0, 0.0], [200.0, 2.0, 0.0]],
        ));
        triangles.push(raster_triangle(
            1,
            [[200.5, 0.5, -1.0], [200.5, 0.5, 1.0], [201.5, 0.5, 0.0]],
        ));
        let shared = triangles.len();
        triangles.push(raster_triangle(
            0,
            [[300.0, 0.0, 0.0], [301.0, 0.0, 0.0], [300.0, 1.0, 0.0]],
        ));
        triangles.push(raster_triangle(
            1,
            [[301.0, 0.0, 0.0], [301.0, 1.0, 0.0], [301.0, 0.0, 1.0]],
        ));
        let t_junction = triangles.len();
        triangles.push(raster_triangle(
            0,
            [[400.0, 0.0, 0.0], [402.0, 0.0, 0.0], [400.0, 2.0, 0.0]],
        ));
        triangles.push(raster_triangle(
            1,
            [[400.5, 0.5, 0.0], [400.5, 0.5, 2.0], [401.5, 0.5, 2.0]],
        ));
        let serial = tie_sets_with_workers(triangles.clone(), 1);
        let parallel = tie_sets_with_workers(triangles, 4);
        assert_eq!(parallel, serial);
        assert!(parallel.0[coplanar] && parallel.1[coplanar]);
        assert!(parallel.0[crossing]);
        assert!(parallel.0[shared]);
        assert!(parallel.0[t_junction]);
        assert!(!parallel.2[0], "the first triangle is not a duplicate");
        assert!(parallel.2[duplicate_index], "the repeat is a duplicate");
        assert_eq!(serial.2, parallel.2);
    }

    #[test]
    fn duplicate_detection_keeps_the_first_occurrence_across_stripes() {
        let mut triangles = Vec::new();
        for index in 0..10_000_u32 {
            let x = index as f32;
            let base = [[x, 0.0, 0.0], [x + 1.0, 0.0, 0.0], [x, 1.0, 0.0]];
            let positions = match index {
                0 | 2_499 => [[0.0_f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                5_000 => [[1.0_f32, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                7_499 => [[0.0_f32, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0]],
                _ => base,
            };
            triangles.push(raster_triangle(0, positions));
        }
        let serial = first_occurrence_mask(&triangles, 1);
        let parallel = first_occurrence_mask(&triangles, 4);
        assert_eq!(parallel, serial);
        assert!(parallel[0], "index 0 is the first occurrence");
        for index in [2_499_usize, 5_000, 7_499] {
            assert!(
                !parallel[index],
                "a repeated triangle keeps only its first index, got index {index}"
            );
        }
        assert!(parallel[1]);
        assert!(parallel[9_999]);
    }

    #[test]
    fn parallel_first_occurrence_handles_small_counts() {
        for count in 1..=140_usize {
            let mut triangles = Vec::with_capacity(count);
            for index in 0..count {
                let x = (index % 7) as f32;
                let y = (index / 7) as f32;
                let positions = if index % 11 == 10 {
                    [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
                } else {
                    [[x, y, 0.0], [x + 1.0, y, 0.0], [x, y + 1.0, 0.0]]
                };
                triangles.push(raster_triangle(0, positions));
            }
            let sequential = first_occurrence_mask(&triangles, 1);
            for workers in [2, 4, 12] {
                assert_eq!(
                    first_occurrence_mask(&triangles, workers),
                    sequential,
                    "count {count} workers {workers}"
                );
            }
        }
    }

    #[test]
    fn the_parallel_tie_scan_matches_the_serial_scan_on_the_demo_raster() {
        let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo");
        let bake =
            BakeDescription::load(demo.join("demo-room.bake.json")).expect("bake description");
        let scene = Scene::load(demo.join("demo-room.glb"), &bake.pages[0]).expect("demo scene");
        let raster = tandoor_core::raster::rasterise(&scene, &bake.pages[0]).expect("demo raster");
        let positions: Vec<[[f32; 3]; 3]> = raster
            .triangles
            .iter()
            .map(|triangle| triangle.positions)
            .collect();
        let bvh = Bvh::build(&positions);
        let serial = tie_triangle_flags_with_workers(&raster, &bvh, 1);
        let parallel = tie_triangle_flags_with_workers(&raster, &bvh, worker_count());
        assert_eq!(parallel, serial);
        let mut seen = HashSet::new();
        let present_expected: Vec<bool> = raster
            .triangles
            .iter()
            .map(|triangle| seen.insert(canonical_vertices(triangle.positions)))
            .collect();
        assert_eq!(
            parallel.2,
            present_expected.iter().map(|p| !p).collect::<Vec<_>>()
        );
    }

    fn ambiguous_set(triangles: Vec<Triangle>) -> Vec<bool> {
        tie_sets(triangles).0
    }

    #[test]
    fn a_corner_that_two_meshes_share_is_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]),
            raster_triangle(1, [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 0.0, 1.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn overlapping_coplanar_triangles_in_one_mesh_are_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [0.4, 0.0, 0.0], [0.0, 0.4, 0.0]]),
            raster_triangle(0, [[0.05, 0.05, 0.0], [0.3, 0.05, 0.0], [0.05, 0.3, 0.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn coincident_coplanar_sheets_are_flagged_for_shadow_ties() {
        let inner = [
            [-1.2_f32, 1.0, 1.2],
            [1.2, 1.0, 1.2],
            [-1.2, 1.0, -1.2],
            [1.2, 1.0, -1.2],
        ];
        let outer = [
            [-1.3_f32, 1.0, 1.3],
            [1.3, 1.0, 1.3],
            [-1.3, 1.0, -1.3],
            [1.3, 1.0, -1.3],
        ];
        let triangle = |corners: &[[f32; 3]; 4], ids: [usize; 3]| {
            raster_triangle(0, [corners[ids[0]], corners[ids[1]], corners[ids[2]]])
        };
        let (ambiguous, coplanar, duplicate) = tie_sets(vec![
            triangle(&inner, [0, 2, 1]),
            triangle(&inner, [1, 2, 3]),
            triangle(&outer, [0, 2, 3]),
            triangle(&outer, [0, 3, 1]),
        ]);
        assert_eq!(ambiguous, vec![true; 4]);
        assert_eq!(coplanar, vec![true; 4]);
        assert_eq!(duplicate, vec![false; 4]);
    }

    #[test]
    fn shared_vertex_coplanar_neighbours_are_not_shadow_ties() {
        let corners = [
            [-1.2_f32, 1.0, 1.2],
            [1.2, 1.0, 1.2],
            [-1.2, 1.0, -1.2],
            [1.2, 1.0, -1.2],
        ];
        let triangle = |ids: [usize; 3]| {
            raster_triangle(0, [corners[ids[0]], corners[ids[1]], corners[ids[2]]])
        };
        // The two halves of one square share the diagonal corners and an edge
        // but cover no common area.
        let (ambiguous, coplanar, duplicate) =
            tie_sets(vec![triangle([0, 2, 1]), triangle([1, 2, 3])]);
        assert_eq!(ambiguous, vec![false, false]);
        assert_eq!(coplanar, vec![false, false]);
        assert_eq!(duplicate, vec![false, false]);
    }

    #[test]
    fn overlapping_shared_vertex_coplanar_sheets_are_flagged_for_shadow_ties() {
        let first = [[0.0_f32, 1.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 1.0]];
        let second = [[0.0_f32, 1.0, 0.0], [1.0, 1.0, 0.5], [0.5, 1.0, 1.0]];
        let (ambiguous, coplanar, duplicate) =
            tie_sets(vec![raster_triangle(1, first), raster_triangle(2, second)]);
        assert_eq!(ambiguous, vec![true, true]);
        assert_eq!(coplanar, vec![true, true]);
        assert_eq!(duplicate, vec![false, false]);
    }

    #[test]
    fn repeated_triangles_are_flagged_for_duplicate_collapse() {
        let first = raster_triangle(0, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        let second = raster_triangle(1, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        let (ambiguous, coplanar, duplicate) = tie_sets(vec![first, second]);
        assert_eq!(ambiguous, vec![false, false]);
        assert_eq!(coplanar, vec![false, false]);
        assert_eq!(duplicate, vec![false, true]);
    }

    #[test]
    fn coplanar_neighbours_in_one_mesh_do_not_overlap() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]]),
            raster_triangle(0, [[0.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]]),
        ]);
        assert_eq!(flagged, vec![false, false]);
    }

    #[test]
    fn a_t_junction_corner_on_another_surface_is_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]]),
            raster_triangle(1, [[0.5, 0.5, 0.0], [0.5, 0.5, 2.0], [1.5, 0.5, 2.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn crossing_surfaces_are_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]]),
            raster_triangle(1, [[0.5, 0.5, -1.0], [0.5, 0.5, 1.0], [1.5, 0.5, 0.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_same_mesh_corner_inside_another_face_is_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]]),
            raster_triangle(0, [[0.5, 0.5, 0.0], [0.5, 0.5, 2.0], [1.5, 0.5, 2.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_nearly_coplanar_pair_across_meshes_is_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]]),
            raster_triangle(
                1,
                [[0.5, 0.5, 0.0001], [2.5, 0.5, 0.0001], [0.5, 2.5, 0.0001]],
            ),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_corner_within_one_mesh_is_not_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]),
            raster_triangle(0, [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 0.0, 1.0]]),
        ]);
        assert_eq!(flagged, vec![false, false]);
    }

    #[test]
    fn separate_surfaces_are_not_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]),
            raster_triangle(1, [[5.0, 5.0, 5.0], [6.0, 5.0, 5.0], [5.0, 5.0, 6.0]]),
        ]);
        assert_eq!(flagged, vec![false, false]);
    }

    #[test]
    fn an_exact_duplicate_is_collapsed_before_the_scan() {
        let positions = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let flagged = ambiguous_set(vec![
            raster_triangle(0, positions),
            raster_triangle(1, positions),
        ]);
        assert_eq!(flagged, vec![false, false]);
    }

    #[test]
    fn a_crossing_inside_one_mesh_is_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]]),
            raster_triangle(0, [[0.5, 0.5, -1.0], [0.5, 0.5, 1.0], [1.5, 0.5, 0.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_shared_corner_does_not_hide_a_crossing_inside_one_mesh() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]]),
            raster_triangle(0, [[0.0, 0.0, 0.0], [0.5, -0.5, 1.0], [0.5, 1.5, -1.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn an_edge_on_edge_touch_inside_one_mesh_is_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]]),
            raster_triangle(0, [[1.0, 0.0, 1.0], [1.0, 0.0, -1.0], [1.0, 1.0, 0.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_corner_exactly_on_an_edge_is_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]]),
            raster_triangle(0, [[1.0, 0.0, 0.0], [1.0, 1.0, 1.0], [0.0, 1.0, 1.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_watertight_fan_with_a_last_bit_seam_is_not_ambiguous() {
        let next = f32::from_bits(1.0_f32.to_bits() + 1);
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]),
            raster_triangle(0, [[next, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 0.0, 1.0]]),
        ]);
        assert_eq!(flagged, vec![false, false]);
    }

    #[test]
    fn a_fan_offset_between_the_seam_and_the_face_tolerance_is_ambiguous() {
        // At a 100 m extent the face tolerance is 10 mm and the seam tolerance
        // is 100 um. The 0.5 mm corner offset lies between them, so the seam
        // tolerance rejects the shared fan and the crossing is flagged.
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [0.0, 100.0, 0.0]]),
            raster_triangle(
                0,
                [[0.0, 0.0, 0.0], [5e-4, -5e-4, 0.001], [5e-4, 5e-4, -0.001]],
            ),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_small_extent_keeps_the_seam_tighter_than_the_face_tolerance() {
        // At a 0.01 m extent the face tolerance hits its 1 um floor, so the
        // seam tolerance is the much smaller 1e-8 m floor.
        let crossing = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0]]),
            raster_triangle(
                0,
                [[0.0, 0.0, 0.0], [5e-7, -5e-7, 2e-6], [5e-7, 5e-7, -2e-6]],
            ),
        ]);
        assert_eq!(crossing, vec![true, true]);
        let next = f32::from_bits(0.01_f32.to_bits() + 1);
        let watertight = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0]]),
            raster_triangle(0, [[next, 0.0, 0.0], [0.01, 0.01, 0.0], [0.01, 0.0, 0.01]]),
        ]);
        assert_eq!(watertight, vec![false, false]);
    }

    #[test]
    fn rotated_coplanar_neighbours_are_not_ambiguous() {
        for (angle, translation, size) in [
            (0.7_f32, [123.456_f32, -67.89, 45.678], 1.0_f32),
            (0.1, [1e4, -2e4, 3e4], 1.0),
            (1.3, [1e4, -2e4, 3e4], 100.0),
            (2.1, [0.0, 0.0, 0.0], 0.01),
        ] {
            let rotate = |point: [f32; 3]| -> [f32; 3] {
                let [x, y, z] = point;
                let (sin_y, cos_y) = angle.sin_cos();
                let (sin_x, cos_x) = (angle * 0.7).sin_cos();
                let x1 = x * cos_y + z * sin_y;
                let z1 = -x * sin_y + z * cos_y;
                let y2 = y * cos_x - z1 * sin_x;
                let z2 = y * sin_x + z1 * cos_x;
                [
                    x1 + translation[0],
                    y2 + translation[1],
                    z2 + translation[2],
                ]
            };
            let first = [[0.0, 0.0, 0.0], [size, 0.0, 0.0], [size, size, 0.0]].map(rotate);
            let second = [[0.0, 0.0, 0.0], [size, size, 0.0], [0.0, size, 0.0]].map(rotate);
            let flagged =
                ambiguous_set(vec![raster_triangle(0, first), raster_triangle(0, second)]);
            assert_eq!(flagged, vec![false, false]);
        }
    }

    #[test]
    fn a_shallow_crossing_with_a_shared_corner_is_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]]),
            raster_triangle(0, [[0.0, 0.0, 0.0], [10.0, 0.0, 0.2], [0.0, 10.0, -0.1]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn an_edge_on_edge_touch_without_penetration_is_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]]),
            raster_triangle(0, [[1.0, -1.0, -1.0], [1.0, 1.0, 1.0], [2.0, -2.0, 0.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_short_crossing_outside_the_seam_tolerance_of_a_corner_is_ambiguous() {
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]),
            raster_triangle(
                0,
                [[0.0, 0.0, 0.0], [5e-5, -5e-5, 2e-4], [5e-5, 5e-5, -2e-4]],
            ),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_crossing_inside_the_shared_corner_tolerance_is_not_ambiguous() {
        // The contact lies within the seam tolerance of the shared corner, so
        // the scanner treats the pair as adjacency; the tie window resolves
        // the hit.
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]),
            raster_triangle(0, [[0.0, 0.0, 0.0], [5e-7, 5e-7, 1.0], [5e-7, -5e-7, -1.0]]),
        ]);
        assert_eq!(flagged, vec![false, false]);
    }

    #[test]
    fn a_gate_room_corner_offset_crossing_is_ambiguous() {
        // A fourteen-metre room gives a face tolerance of 1.4 mm and a seam
        // tolerance of 14 um; a 0.3 mm corner offset is not a shared fan, so
        // its crossing is flagged.
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [14.0, 0.0, 0.0], [0.0, 14.0, 0.0]]),
            raster_triangle(
                0,
                [[0.0, 0.0, 0.0], [3e-4, -3e-4, 0.001], [3e-4, 3e-4, -0.001]],
            ),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_positive_coplanar_sliver_is_ambiguous() {
        // The overlap area is 5e-11 square metres, below the old 1e-10 cut but
        // above the clipping-noise floor.
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2e-5, 0.0, 0.0], [0.0, 2e-5, 0.0]]),
            raster_triangle(0, [[0.0, 0.0, 0.0], [1e-5, 0.0, 0.0], [0.0, 1e-5, 0.0]]),
        ]);
        assert_eq!(flagged, vec![true, true]);
    }

    #[test]
    fn a_coplanar_overlap_below_the_noise_floor_is_not_ambiguous() {
        let area = coplanar_overlap_area(
            [0.0, 0.0, 1.0],
            [[0.0, 0.0, 0.0], [2e-7, 0.0, 0.0], [0.0, 2e-7, 0.0]],
            [[0.0, 0.0, 0.0], [1e-7, 0.0, 0.0], [0.0, 1e-7, 0.0]],
        );
        assert!(
            area > 0.0 && area <= COPLANAR_OVERLAP_FLOOR,
            "the sliver must sit in the noise band: {area}"
        );
        let flagged = ambiguous_set(vec![
            raster_triangle(0, [[0.0, 0.0, 0.0], [2e-7, 0.0, 0.0], [0.0, 2e-7, 0.0]]),
            raster_triangle(0, [[0.0, 0.0, 0.0], [1e-7, 0.0, 0.0], [0.0, 1e-7, 0.0]]),
        ]);
        assert_eq!(flagged, vec![false, false]);
    }
    fn filtered_scene(image: TextureImage, filter: TextureFilter) -> Scene {
        Scene {
            meshes: Vec::new(),
            materials: vec![Material {
                name: "filtered".to_owned(),
                base_color: [1.0; 3],
                base_color_alpha: 1.0,
                metallic: 0.0,
                roughness: 1.0,
                emissive: [0.0; 3],
                alpha_mode: tandoor_core::scene::AlphaMode::Opaque,
                alpha_cutoff: 0.5,
                base_color_texture: Some(MaterialTextureRef {
                    image: 0,
                    uv_set: 0,
                    wrap: [WrapMode::Repeat; 2],
                    transform: TextureTransform::default(),
                    filter,
                }),
                metallic_roughness_texture: None,
                specular_factor: 1.0,
                ior: 1.5,
                ..Material::default()
            }],
            images: vec![image],
            triangle_count: 0,
        }
    }

    #[test]
    fn the_memory_report_adds_the_mip_chain_and_rounds_the_bucket_side() {
        let square = TextureImage {
            name: "square".to_owned(),
            width: 16,
            height: 16,
            rgba: vec![0; 16 * 16 * 4],
        };
        let level_zero = texture_memory(&filtered_scene(
            square.clone(),
            TextureFilter::Level0EncodedBilinear,
        ))
        .expect("level-zero memory");
        let bucket = &level_zero.base.buckets[0];
        assert_eq!(bucket.side, 16);
        assert_eq!(bucket.mip_levels, 1);
        assert_eq!(bucket.max_level(), 0);
        assert_eq!(bucket.bytes, 16 * 16 * 4);
        assert!(!scene_uses_mip_filtering(&filtered_scene(
            square.clone(),
            TextureFilter::Nearest,
        )));

        for filter in [TextureFilter::Trilinear, TextureFilter::Anisotropic] {
            let scene = filtered_scene(square.clone(), filter);
            assert!(scene_uses_mip_filtering(&scene));
            let memory = texture_memory(&scene).expect("mip memory");
            let bucket = &memory.base.buckets[0];
            assert_eq!(bucket.side, 16);
            assert_eq!(bucket.mip_levels, 5);
            assert_eq!(bucket.max_level(), 4);
            assert_eq!(bucket.bytes, (256 + 64 + 16 + 4 + 1) * 4);
            assert!(memory.bytes() > level_zero.bytes());
        }

        // A non-power-of-two side rounds up to the next power of two so the
        // ceil-halved image levels fit the array's floor-shifted mip levels.
        let odd = TextureImage {
            name: "odd".to_owned(),
            width: 6,
            height: 6,
            rgba: vec![0; 6 * 6 * 4],
        };
        let level_zero_odd = texture_memory(&filtered_scene(
            odd.clone(),
            TextureFilter::Level0EncodedBilinear,
        ))
        .expect("odd level zero");
        assert_eq!(level_zero_odd.base.buckets[0].side, 6);
        assert_eq!(level_zero_odd.base.buckets[0].bytes, 6 * 6 * 4);
        let mip_odd =
            texture_memory(&filtered_scene(odd, TextureFilter::Trilinear)).expect("odd mip");
        let bucket = &mip_odd.base.buckets[0];
        assert_eq!(bucket.side, 8);
        assert_eq!(bucket.mip_levels, 4);
        assert_eq!(bucket.bytes, (64 + 16 + 4 + 1) * 4);
    }

    #[test]
    fn each_extra_texture_slot_carries_its_filter_code() {
        let image = TextureImage {
            name: "slot".to_owned(),
            width: 4,
            height: 4,
            rgba: vec![255; 4 * 4 * 4],
        };
        let texture = |filter| MaterialTextureRef {
            image: 0,
            uv_set: 0,
            wrap: [WrapMode::Repeat; 2],
            transform: TextureTransform::default(),
            filter,
        };
        let filters = [
            TextureFilter::Level0EncodedBilinear,
            TextureFilter::Trilinear,
            TextureFilter::Anisotropic,
            TextureFilter::Nearest,
            TextureFilter::Trilinear,
            TextureFilter::Nearest,
            TextureFilter::Anisotropic,
            TextureFilter::Nearest,
            TextureFilter::Trilinear,
            TextureFilter::Anisotropic,
        ];
        let material = Material {
            name: "filtered-slots".to_owned(),
            base_color_texture: Some(texture(filters[0])),
            metallic_roughness_texture: Some(texture(filters[1])),
            emissive_texture: Some(texture(filters[2])),
            specular_color_texture: Some(texture(filters[3])),
            specular_texture: Some(texture(filters[4])),
            transmission_texture: Some(texture(filters[5])),
            coat_weight_texture: Some(texture(filters[6])),
            coat_roughness_texture: Some(texture(filters[7])),
            sheen_color_texture: Some(texture(filters[8])),
            sheen_roughness_texture: Some(texture(filters[9])),
            ..Material::default()
        };
        let scene = Scene {
            meshes: Vec::new(),
            materials: vec![material, Material::default()],
            images: vec![image],
            triangle_count: 0,
        };
        let layout = |base: bool| {
            let plan = plan_role(&scene, base, "test").expect("the image plans");
            RoleLayout {
                placements: plan.placements,
                bucket_sides: plan.buckets.iter().map(|bucket| bucket.side).collect(),
            }
        };
        let records = material_records_for(&scene, &layout(true), &layout(false));
        let record = &records[0];
        assert_eq!(record.filter_mode[0], filters[0].code());
        assert_eq!(record.filter_mode[1], filters[1].code());
        for (name, meta, filter) in [
            ("emissive", record.emissive_meta, filters[2]),
            ("specular color", record.specular_color_meta, filters[3]),
            ("specular", record.specular_meta, filters[4]),
            ("transmission", record.transmission_meta, filters[5]),
            ("coat weight", record.coat_weight_meta, filters[6]),
            ("coat roughness", record.coat_roughness_meta, filters[7]),
            ("sheen color", record.sheen_color_meta, filters[8]),
            ("sheen roughness", record.sheen_roughness_meta, filters[9]),
        ] {
            assert_ne!(meta[0], NO_TEXTURE, "the {name} slot has a layer");
            assert_eq!(meta[3], filter.code(), "the {name} slot's filter code");
        }
        // A material without extra slots writes the reference filter code.
        let empty = &records[1];
        assert_eq!(empty.filter_mode, [0, 0, 0, 0]);
        for (name, meta) in [
            ("emissive", empty.emissive_meta),
            ("specular color", empty.specular_color_meta),
            ("specular", empty.specular_meta),
            ("transmission", empty.transmission_meta),
            ("coat weight", empty.coat_weight_meta),
            ("coat roughness", empty.coat_roughness_meta),
            ("sheen color", empty.sheen_color_meta),
            ("sheen roughness", empty.sheen_roughness_meta),
        ] {
            assert_eq!(meta[0], NO_TEXTURE, "the {name} slot has no layer");
            assert_eq!(
                meta[3],
                TextureFilter::Level0EncodedBilinear.code(),
                "the absent {name} slot writes the reference filter code"
            );
        }
    }

    /// The diffuse depth counts the primary receiver's cosine continuation
    /// as the first bounce, matching Cycles' path state. An all-diffuse path
    /// with `diffuseBounces = D` therefore shades D secondary surfaces. A
    /// surface at either depth limit still samples its continuation for a
    /// finite-emitter forward hit, so its MIS-weighted NEE keeps both
    /// strategies.
    #[test]
    fn the_shader_diffuse_depth_matches_the_cycles_bounce_limits() {
        for software in [false, true] {
            let source = shader_source(software);
            assert!(source.contains("var specular_depth = 0u;"));
            assert!(
                source.contains("var diffuse_depth = 1u;"),
                "the primary cosine continuation is the first diffuse bounce"
            );
            assert_eq!(
                source
                    .matches("diffuse_depth > uniforms.diffuse_bounces")
                    .count(),
                1,
                "the depth gate ends a path whose diffuse depth exceeds its limit"
            );
            assert_eq!(
                source
                    .matches("diffuse_depth < uniforms.diffuse_bounces")
                    .count(),
                0,
                "a diffuse continuation at the depth limit still samples its direction"
            );
            assert_eq!(
                source
                    .matches("diffuse_depth >= uniforms.diffuse_bounces")
                    .count(),
                2,
                "both continuations stop surface shading at the diffuse depth limit"
            );
            assert_eq!(
                source
                    .matches("specular_depth >= uniforms.glossy_bounces")
                    .count(),
                2,
                "both continuations stop surface shading at the glossy depth limit"
            );
            assert_eq!(
                source.matches("var terminate_after = false;").count(),
                1,
                "the path records a continuation at a depth limit"
            );
            assert_eq!(
                source
                    .matches("let lamp_only = bounce == uniforms.bounces || terminate_after;")
                    .count(),
                1,
                "the continuation at a depth limit runs the finite-emitter pass"
            );
            assert_eq!(
                source.matches("terminate_after = true;").count(),
                3,
                "the general and legacy continuations each set the emitter-only leg"
            );
            assert_eq!(
                source.matches("uniforms.has_emissive == 0u").count(),
                3,
                "the emitter-only leg runs for finite lights or emissive materials"
            );
        }
    }

    /// A shadow ray applies the gather-ray origin offset after the smooth lift
    /// and the direction setup, and only when it skips its source triangle.
    #[test]
    fn the_shader_shadow_ray_origin_follows_the_cycles_offset_order() {
        for software in [false, true] {
            let source = shader_source(software);
            let helper_start = source
                .find("fn shadow_ray_origin(")
                .expect("the shader has a shadow origin helper");
            let helper = &source[helper_start..];
            assert!(
                helper.contains("if start.skip_self {"),
                "the shadow offset applies only to a self-skipping ray"
            );
            assert!(
                helper.contains(
                    "return path_ray_origin(start.origin, direction, geometric, triangle);"
                ),
                "the self-skipping shadow ray uses the Cycles gather-ray offset"
            );
            assert!(
                helper.contains("return start.origin;"),
                "a shadow ray that keeps its source starts at the lifted point"
            );
            let body_start = source
                .find("fn shadow_transmission(")
                .expect("the shader has a shadow transmission function");
            let body = &source[body_start..];
            let body_end = body.find("\n}\n").expect("the shadow function ends");
            let body = &body[..body_end];
            let delta = body
                .find("let delta = emitter - start.origin;")
                .expect("the finite shadow direction starts at the lifted point");
            let direction = body
                .find("direction = delta / distance;")
                .expect("the finite shadow direction is set from the lifted point");
            let origin = body
                .find("let origin = shadow_ray_origin(start, direction, geometric, triangle);")
                .expect("the shadow ray applies the origin offset after direction setup");
            assert!(
                delta < direction && direction < origin,
                "direction and length precede the origin offset"
            );
            assert_eq!(
                body.matches("shadow_ray_origin(").count(),
                1,
                "the shadow ray uses the origin helper once"
            );
            assert!(
                body.contains("let is_distant = u32(light.params.x) == 2u;"),
                "a distant light keeps its direction and length"
            );
        }
    }
}
