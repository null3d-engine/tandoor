//! The tracer over the valid texels of one page.
//!
//! The page is traced in bands of rows. Each band writes its valid texels into
//! the page's full radiance buffer; a band's valid texels are a contiguous
//! range because the rasteriser sorts them by page index. The band keeps a
//! dispatch well below the workgroup and watchdog limits.
//!
//! One shared shader source serves both intersection paths. The hardware
//! variant enables ray queries and maps the instance and primitive to the flat
//! triangle. The software variant walks a binary hierarchy over the same flat
//! triangles and needs no ray-query feature. The shading, light sampling and
//! mask test are the same source in both variants.

use std::time::Instant;

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use tandoor_core::bake::{BakeDescription, LightMode, PageLights};
use tandoor_core::bvh::Bvh;
use tandoor_core::direction::DirectionLight;
use tandoor_core::light::{Extent, LightSet, kind_index};
use tandoor_core::raster::Rasterised;
use tandoor_core::scene::{Material, Scene};
use tandoor_core::texture::{MaterialTextureRef, TextureImage, WrapMode};
use wgpu::util::DeviceExt;
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingResource, BindingType, Buffer, BufferBindingType, BufferDescriptor, BufferUsages,
    CommandEncoderDescriptor, ComputePassDescriptor, ComputePipelineDescriptor, Device, Extent3d,
    Origin3d, PipelineLayoutDescriptor, PollType, Queue, SamplerBindingType, SamplerDescriptor,
    ShaderModuleDescriptor, ShaderSource, ShaderStages, TexelCopyBufferLayout,
    TexelCopyTextureInfo, TextureAspect, TextureDescriptor, TextureDimension, TextureSampleType,
    TextureUsages, TextureView, TextureViewDimension,
};

use crate::scene::{NO_SHADOW_MASK, SHADOW_MASK, UploadedScene};

const WORKGROUP: u32 = 64;
/// The hardware path keeps each submit well under the watchdog limit.
const HARDWARE_BAND_ROWS: u32 = 512;
/// The software path walks a hierarchy, so a band covers fewer rows.
const SOFTWARE_BAND_ROWS: u32 = 256;
const EMPTY_STORAGE_BYTES: usize = 32;
const VARIANT_MARKER: &str = "// INSERT: trace_ray";
/// The most ray-accounting work one direction dispatch may hold, so its 32-bit
/// counter cannot wrap.
const DIRECTION_MAX_TEXELS: usize = 1 << 20;

/// The hardware variant enables ray queries and maps an instance hit to the
/// flat triangle index.
const HARDWARE_BODY: &str = r#"
@group(0) @binding(11) var<storage, read> triangle_starts: array<u32>;
@group(0) @binding(12) var accel: acceleration_structure;

fn trace_ray(origin: vec3f, direction: vec3f, t_max: f32, mask: u32) -> Hit {
    var query: ray_query;
    rayQueryInitialize(&query, accel, RayDesc(0u, mask, T_MIN, t_max, origin, direction));
    while rayQueryProceed(&query) {}
    let intersection = rayQueryGetCommittedIntersection(&query);
    if intersection.kind == RAY_QUERY_INTERSECTION_NONE {
        return miss();
    }
    let triangle = triangle_starts[intersection.instance_index] + intersection.primitive_index;
    return Hit(1u, triangle, intersection.barycentrics, select(0u, 1u, intersection.front_face));
}
"#;

/// The software variant walks the binary hierarchy and uses no ray-query type.
const SOFTWARE_BODY: &str = r#"
struct BvhNode {
    min: vec3f,
    left: u32,
    max: vec3f,
    right: u32,
};

@group(0) @binding(7) var<storage, read> bvh_nodes: array<BvhNode>;
@group(0) @binding(8) var<storage, read> bvh_order: array<u32>;

const LEAF_FLAG: u32 = 0x80000000u;
const STACK_SIZE: u32 = 64u;

fn box_hit(node: BvhNode, origin: vec3f, inverse: vec3f, t_max: f32) -> bool {
    let first = (node.min - origin) * inverse;
    let second = (node.max - origin) * inverse;
    let low = min(first, second);
    let high = max(first, second);
    let near = max(max(low.x, low.y), max(low.z, T_MIN));
    let far = min(min(high.x, high.y), min(high.z, t_max));
    return near <= far;
}

struct TriangleHit {
    hit: u32,
    t: f32,
    bary: vec2f,
    front: u32,
};

fn empty_triangle_hit() -> TriangleHit {
    return TriangleHit(0u, 0.0, vec2f(0.0), 0u);
}

fn intersect_triangle(origin: vec3f, direction: vec3f, triangle: Triangle) -> TriangleHit {
    let absolute = abs(direction);
    var kz = 0u;
    if absolute.y > absolute.x {
        kz = 1u;
    }
    if absolute.z > absolute[kz] {
        kz = 2u;
    }
    var kx = kz + 1u;
    if kx == 3u {
        kx = 0u;
    }
    var ky = kx + 1u;
    if ky == 3u {
        ky = 0u;
    }
    if direction[kz] < 0.0 {
        let swap_axis = kx;
        kx = ky;
        ky = swap_axis;
    }
    let shear_x = direction[kx] / direction[kz];
    let shear_y = direction[ky] / direction[kz];
    let scale_z = 1.0 / direction[kz];

    let a = triangle.p0.xyz - origin;
    let b = triangle.p1.xyz - origin;
    let c = triangle.p2.xyz - origin;
    let ax = a[kx] - shear_x * a[kz];
    let ay = a[ky] - shear_y * a[kz];
    let bx = b[kx] - shear_x * b[kz];
    let by = b[ky] - shear_y * b[kz];
    let cx = c[kx] - shear_x * c[kz];
    let cy = c[ky] - shear_y * c[kz];

    let u = cx * by - cy * bx;
    let v = ax * cy - ay * cx;
    let w = bx * ay - by * ax;
    let determinant = u + v + w;
    if determinant == 0.0 {
        return empty_triangle_hit();
    }
    let t = (u * (scale_z * a[kz]) + v * (scale_z * b[kz]) + w * (scale_z * c[kz])) / determinant;
    if t < T_MIN {
        return empty_triangle_hit();
    }

    var weights = vec3f(u, v, w);
    var scale = determinant;
    if scale < 0.0 {
        weights = -weights;
        scale = -scale;
    }
    // A shared edge may evaluate a weight a few float32 steps below zero, as
    // the core hierarchy allows; accept that much so the ray still hits.
    let tolerance = 1e-6 * scale;
    if weights.x < -tolerance || weights.y < -tolerance || weights.z < -tolerance {
        return empty_triangle_hit();
    }

    let geometric = cross(triangle.p1.xyz - triangle.p0.xyz, triangle.p2.xyz - triangle.p0.xyz);
    let front = select(0u, 1u, dot(geometric, direction) < 0.0);
    return TriangleHit(1u, t, vec2f(weights.y / scale, weights.z / scale), front);
}

fn trace_ray(origin: vec3f, direction: vec3f, t_max: f32, cull_mask: u32) -> Hit {
    let inverse = 1.0 / direction;
    var best = miss();
    var best_t = t_max;
    var stack: array<u32, STACK_SIZE>;
    var top = 0u;
    stack[0] = 0u;
    top = 1u;
    loop {
        if top == 0u {
            break;
        }
        top = top - 1u;
        let node = bvh_nodes[stack[top]];
        if !box_hit(node, origin, inverse, best_t) {
            continue;
        }
        if (node.left & LEAF_FLAG) != 0u {
            let first = node.left & ~LEAF_FLAG;
            let count = node.right;
            for (var index = 0u; index < count; index = index + 1u) {
                let triangle_id = bvh_order[first + index];
                let triangle = triangles[triangle_id];
                if (triangle.info.z & cull_mask) == 0u {
                    continue;
                }
                let result = intersect_triangle(origin, direction, triangle);
                if result.hit != 0u && result.t < best_t {
                    best_t = result.t;
                    best = Hit(1u, triangle_id, result.bary, result.front);
                }
            }
        } else {
            stack[top] = node.left;
            top = top + 1u;
            stack[top] = node.right;
            top = top + 1u;
        }
    }
    return best;
}
"#;

/// Build one shader variant from the shared source and the path's intersection.
///
/// The offline variant test calls this, so the composition rule it validates is
/// the one a device compiles.
pub fn shader_source(software: bool) -> String {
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
    /// The roughness and the emissive factor, which the bake does not trace.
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
    /// The alpha mode (0 opaque, 1 mask, 2 blend), the mask cutoff and the
    /// base colour factor's alpha.
    alpha: [f32; 4],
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
    /// The shadow flag, the range, and the area's width and height.
    params2: [f32; 4],
    /// The selection weight, a spare word, the emitter extent and a spare
    /// word. The direct/indirect split lives in the direct table and the kind
    /// order, not in this record.
    params3: [f32; 4],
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
    cull_mask: u32,
    direct_count: u32,
    direction_count: u32,
    reserved2: u32,
    clamp: f32,
    direction_offset: f32,
    pad1: f32,
    pad2: f32,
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

/// The nearest triangle that one probe ray met.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Pod, Zeroable)]
pub struct ProbeHit {
    /// The flat triangle index, or `u32::MAX` for a miss.
    pub triangle: u32,
    /// Nonzero when the ray met the front face.
    pub front_face: u32,
    /// The barycentric weights of the second and third vertices.
    pub bary: [f32; 2],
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
    /// The page's resolved lights, after its group filter and each light's
    /// mode. The kernel uploads exactly these records.
    pub lights: &'a PageLights<'a>,
    /// The direction map, when the bake makes one.
    pub direction: Option<DirectionInputs<'a>>,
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
    pub software: bool,
    pub radiance: Vec<[f32; 4]>,
    pub rays: u64,
    pub seconds: f64,
    pub bands: Vec<BandTiming>,
    /// The secondary-hit counts that the chart mask produced.
    pub footprint: FootprintCounts,
    /// The checked and outside counts for each target, in target order. Every
    /// target the scene holds is present, including one with no hits.
    pub targets: Vec<TargetFootprint>,
    /// The number of software hierarchy nodes, or 0 for the hardware path.
    pub bvh_nodes: usize,
    /// The software hierarchy's build time, or 0 for the hardware path.
    pub bvh_seconds: f64,
    /// The direction map, when the bake made one.
    pub direction: Option<DirectionTrace>,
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

/// The most counted hits one sample path can make in one bounce: a full
/// transparent march plus the shaded surface. It mirrors the shader's
/// transparent-hit limit.
const FOOTPRINT_HITS_PER_BOUNCE: u64 = 17;

/// The number of compact texels one dispatch may trace so that no counted
/// counter can pass a 32-bit word.
fn chunk_texels(samples: u32, bounces: u32) -> Result<usize> {
    let per_texel = u64::from(samples)
        .saturating_mul(u64::from(bounces) + 1)
        .saturating_mul(FOOTPRINT_HITS_PER_BOUNCE);
    anyhow::ensure!(
        per_texel <= u64::from(u32::MAX),
        "the sample and bounce counts need more than one 32-bit counter for a single texel"
    );
    Ok((u64::from(u32::MAX) / per_texel.max(1)).max(1) as usize)
}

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
    mut on_band: impl FnMut(&BandTiming, f32) -> bool,
) -> Result<TraceReport> {
    if samples == 0 {
        anyhow::bail!("the sample count must be above 0");
    }
    if inputs.bake.lights.is_empty() {
        anyhow::bail!("the bake description has no lights");
    }
    if inputs.lights.is_empty() {
        anyhow::bail!("the page selects no lights");
    }
    if let Some(direction) = &inputs.direction
        && direction.lights.is_empty()
    {
        anyhow::bail!("the direction request selects no lights");
    }

    let trace = GpuTrace::new(device, queue, inputs, software)?;
    // Diffuse paths stop at the smaller limit. Zero keeps the direct-only fast
    // path that the fixture comparison uses.
    let bounces = inputs
        .bake
        .settings
        .diffuse_bounces
        .min(inputs.bake.settings.bounces);
    let width = inputs.raster.width;
    let height = inputs.raster.height;
    let band_rows = if software {
        SOFTWARE_BAND_ROWS
    } else {
        HARDWARE_BAND_ROWS
    };
    let page_bytes = width as u64 * height as u64 * 16;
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
    // The ray count comes first, then one checked and one outside counter for
    // each target in the current dispatch.
    let counters_readback = device.create_buffer(&BufferDescriptor {
        label: Some("dispatch counters readback"),
        size: 4 + trace.counter_bytes,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let zero_counters = vec![0_u8; trace.counter_bytes as usize];
    // A dispatch is split so that one target's 32-bit counters cannot wrap.
    let chunk = chunk_texels(samples, bounces)?;
    let mut target_checked = vec![0_u64; trace.target_meshes.len()];
    let mut target_outside = vec![0_u64; trace.target_meshes.len()];
    let probe_rays = empty_storage(device, "probe rays");
    let probe_hits = empty_storage(device, "probe hits");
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
    let bind_group = trace.bind_group(
        device,
        inputs.uploaded,
        &output,
        &probe_rays,
        &probe_hits,
        &direction_output,
    );

    let started = Instant::now();
    let mut bands = Vec::new();
    let mut ray_total = 0_u64;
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
        let fraction = row_end as f32 / height as f32;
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
            let uniform = Uniforms {
                width,
                height,
                samples,
                seed: inputs.bake.settings.seed,
                page_start: chunk_start as u32,
                page_end: chunk_end as u32,
                light_count: trace.light_count,
                bounces,
                cull_mask: 0,
                direct_count: trace.direct_count,
                direction_count: trace.direction_count,
                reserved2: 0,
                clamp: inputs.bake.settings.indirect_clamp,
                direction_offset: trace.direction_offset,
                pad1: 0.0,
                pad2: 0.0,
            };
            queue.write_buffer(&trace.uniform, 0, bytemuck::bytes_of(&uniform));
            queue.write_buffer(&trace.ray_counter, 0, &0_u32.to_le_bytes());
            queue.write_buffer(&trace.footprint_counts, 0, &zero_counters);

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
                pass.dispatch_workgroups(
                    ((chunk_end - chunk_start) as u32).div_ceil(WORKGROUP),
                    1,
                    1,
                );
            }
            queue.submit(Some(encoder.finish()));
            device
                .poll(PollType::wait_indefinitely())
                .context("a trace chunk did not finish")?;

            let mut readback = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("dispatch counters readback"),
            });
            readback.copy_buffer_to_buffer(&trace.ray_counter, 0, &counters_readback, 0, 4);
            readback.copy_buffer_to_buffer(
                &trace.footprint_counts,
                0,
                &counters_readback,
                4,
                trace.counter_bytes,
            );
            queue.submit(Some(readback.finish()));
            device
                .poll(PollType::wait_indefinitely())
                .context("a dispatch counters readback did not finish")?;
            let counters = read_values::<u32>(device, &counters_readback, 4 + trace.counter_bytes)?;
            ray_total += u64::from(counters[0]);
            for (target, checked) in target_checked.iter_mut().enumerate() {
                *checked += u64::from(counters[1 + target * 2]);
                target_outside[target] += u64::from(counters[2 + target * 2]);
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

    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("trace readback"),
    });
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, page_bytes);
    queue.submit(Some(encoder.finish()));
    device
        .poll(PollType::wait_indefinitely())
        .context("the page readback did not finish")?;

    let radiance = read_values::<[f32; 4]>(device, &readback, page_bytes)?;
    let seconds = started.elapsed().as_secs_f64();

    let direction = match (&inputs.direction, direction_page_bytes) {
        (Some(direction), Some(bytes)) => Some(trace_direction(
            device,
            queue,
            &trace,
            &bind_group,
            &direction_output,
            direction,
            bytes,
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

    Ok(TraceReport {
        width,
        height,
        samples,
        bounces,
        software,
        radiance,
        rays: ray_total,
        seconds,
        bands,
        footprint: FootprintCounts {
            checked_hits: checked_total,
            outside_chart_hits: outside_total,
            mask_bytes: trace.mask_bytes,
        },
        targets,
        bvh_nodes: trace.bvh.as_ref().map_or(0, |bvh| bvh.nodes().len()),
        bvh_seconds: trace.bvh_seconds,
        direction,
    })
}

/// Trace the direction page and read its vectors back.
///
/// The direction page has its own size and covered mask. It reuses the same
/// scene, structures, triangle list and shadow rule, so the radiance and
/// direction maps cannot disagree about the world. Each dispatch is bounded so
/// its 32-bit ray counter cannot wrap.
fn trace_direction(
    device: &Device,
    queue: &Queue,
    trace: &GpuTrace,
    bind_group: &wgpu::BindGroup,
    output: &Buffer,
    inputs: &DirectionInputs<'_>,
    page_bytes: u64,
) -> Result<DirectionTrace> {
    let width = inputs.raster.width;
    let height = inputs.raster.height;
    let band_rows = if trace.software {
        SOFTWARE_BAND_ROWS
    } else {
        HARDWARE_BAND_ROWS
    };
    let chunk = direction_chunk(trace.direction_count);
    let ray_readback = device.create_buffer(&BufferDescriptor {
        label: Some("direction ray readback"),
        size: 4,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let started = Instant::now();
    let mut rays = 0_u64;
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
                cull_mask: 0,
                direct_count: 0,
                direction_count: trace.direction_count,
                reserved2: 0,
                clamp: 0.0,
                direction_offset: trace.direction_offset,
                pad1: 0.0,
                pad2: 0.0,
            };
            queue.write_buffer(&trace.uniform, 0, bytemuck::bytes_of(&uniform));
            queue.write_buffer(&trace.ray_counter, 0, &0_u32.to_le_bytes());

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
            encoder.copy_buffer_to_buffer(&trace.ray_counter, 0, &ray_readback, 0, 4);
            queue.submit(Some(encoder.finish()));
            device
                .poll(PollType::wait_indefinitely())
                .context("a direction chunk did not finish")?;
            let counts = read_values::<u32>(device, &ray_readback, 4)?;
            rays += u64::from(counts[0]);
            chunk_start = chunk_end;
        }
    }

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
    let directions = read_values::<[f32; 4]>(device, &readback, page_bytes)?;
    let seconds = started.elapsed().as_secs_f64();

    let mut zero_vectors = 0_u64;
    for texel in &inputs.raster.texels {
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
        seconds,
    })
}

/// The most texels one direction dispatch may trace.
///
/// Every emitter sample casts one shadow ray, and an area light reads four
/// samples, so the bound keeps the 32-bit counter clear of its limit.
fn direction_chunk(light_count: u32) -> usize {
    let per_texel = u64::from(light_count.max(1)) * 4;
    let bound = (u64::from(u32::MAX) / per_texel).max(1);
    (bound.min(DIRECTION_MAX_TEXELS as u64)) as usize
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
        })
        .collect()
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
    if rays.is_empty() {
        return Ok(Vec::new());
    }

    let trace = GpuTrace::new(device, queue, inputs, software)?;
    let output = empty_storage(device, "probe radiance");
    let ray_buffer = create_storage(device, "probe rays", bytemuck::cast_slice(rays));
    let hit_bytes = (rays.len() * std::mem::size_of::<ProbeHit>()) as u64;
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
    let bind_group = trace.bind_group(
        device,
        inputs.uploaded,
        &output,
        &ray_buffer,
        &hit_buffer,
        &direction_output,
    );

    let uniform = Uniforms {
        cull_mask,
        ..Uniforms::zeroed()
    };
    queue.write_buffer(&trace.uniform, 0, bytemuck::bytes_of(&uniform));
    queue.write_buffer(&trace.ray_counter, 0, &0_u32.to_le_bytes());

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

    read_values::<ProbeHit>(device, &readback, hit_bytes)
}

/// The GPU resources that both entry points share.
struct GpuTrace {
    bind_group_layout: wgpu::BindGroupLayout,
    main_pipeline: wgpu::ComputePipeline,
    probe_pipeline: wgpu::ComputePipeline,
    direction_pipeline: wgpu::ComputePipeline,
    uniform: Buffer,
    ray_counter: Buffer,
    /// The page's chart mask, one bit for each page texel.
    chart_mask: Buffer,
    /// One checked and one outside-chart counter for each target.
    footprint_counts: Buffer,
    /// The counters' bytes.
    counter_bytes: u64,
    /// The scene mesh index of each target, in target order.
    target_meshes: Vec<u32>,
    /// The chart mask's bytes.
    mask_bytes: u64,
    texels: Buffer,
    triangles: Buffer,
    materials: Buffer,
    lights: Buffer,
    /// For each kind, the first index in the order and its count.
    kind_info: Buffer,
    /// The light indices grouped by kind.
    kind_order: Buffer,
    /// The indices of the lights that the direct pass samples.
    direct_lights: Buffer,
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
    /// The software hierarchy's nodes, or none on the hardware path.
    bvh_nodes: Option<Buffer>,
    /// The software hierarchy's triangle order, or none on the hardware path.
    bvh_order: Option<Buffer>,
    bvh: Option<Bvh>,
    bvh_seconds: f64,
    light_count: u32,
    direct_count: u32,
    software: bool,
}

impl GpuTrace {
    fn new(
        device: &Device,
        queue: &Queue,
        inputs: &TraceInputs<'_>,
        software: bool,
    ) -> Result<Self> {
        if !software && inputs.uploaded.is_none() {
            anyhow::bail!("the hardware path needs acceleration structures");
        }
        let (target_indices, target_meshes) = target_order(inputs.scene);
        let triangles = triangle_records(inputs.scene, inputs.raster, &target_indices)?;
        let textures = upload_textures(device, queue, inputs.scene)?;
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
        let (bvh_nodes, bvh_order, bvh, bvh_seconds) =
            soft_structure(device, inputs.raster, software);

        let texel_buffer = create_storage(
            device,
            "texels",
            bytemuck::cast_slice(&inputs.raster.texels),
        );
        let triangle_buffer = create_storage(device, "triangles", bytemuck::cast_slice(&triangles));
        let material_buffer = create_storage(device, "materials", bytemuck::cast_slice(&materials));
        let light_buffer = create_storage(device, "lights", bytemuck::cast_slice(&tables.records));
        let kind_info_buffer =
            create_storage(device, "kind info", bytemuck::cast_slice(&tables.kind_info));
        let kind_order_buffer = if tables.kind_order.is_empty() {
            empty_storage(device, "kind order")
        } else {
            create_storage(
                device,
                "kind order",
                bytemuck::cast_slice(&tables.kind_order),
            )
        };
        let direct_lights_buffer = if tables.direct_lights.is_empty() {
            empty_storage(device, "direct lights")
        } else {
            create_storage(
                device,
                "direct lights",
                bytemuck::cast_slice(&tables.direct_lights),
            )
        };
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
        let direction_lights = if direction_records.is_empty() {
            empty_storage(device, "direction lights")
        } else {
            create_storage(
                device,
                "direction lights",
                bytemuck::cast_slice(&direction_records),
            )
        };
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
            label: Some("ray count"),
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

        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some(if software {
                "trace software"
            } else {
                "trace hardware"
            }),
            source: ShaderSource::Wgsl(shader_source(software).into()),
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

        Ok(Self {
            bind_group_layout,
            main_pipeline,
            probe_pipeline,
            direction_pipeline,
            uniform,
            ray_counter,
            chart_mask,
            footprint_counts,
            counter_bytes,
            target_meshes,
            mask_bytes,
            texels: texel_buffer,
            triangles: triangle_buffer,
            materials: material_buffer,
            lights: light_buffer,
            kind_info: kind_info_buffer,
            kind_order: kind_order_buffer,
            direct_lights: direct_lights_buffer,
            direction_texels,
            direction_lights,
            direction_count: direction_records.len() as u32,
            direction_offset,
            starts: starts_buffer,
            textures,
            bvh_nodes,
            bvh_order,
            bvh,
            bvh_seconds,
            light_count: tables.records.len() as u32,
            direct_count: tables.direct_lights.len() as u32,
            software,
        })
    }

    fn bind_group(
        &self,
        device: &Device,
        uploaded: Option<&UploadedScene>,
        output: &Buffer,
        probe_rays: &Buffer,
        probe_hits: &Buffer,
        direction_output: &Buffer,
    ) -> wgpu::BindGroup {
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
        if self.software {
            // The hierarchy buffers exist only when the software path runs.
            entries.push(BindGroupEntry {
                binding: 7,
                resource: self
                    .bvh_nodes
                    .as_ref()
                    .expect("the software path keeps its hierarchy nodes")
                    .as_entire_binding(),
            });
            entries.push(BindGroupEntry {
                binding: 8,
                resource: self
                    .bvh_order
                    .as_ref()
                    .expect("the software path keeps its triangle order")
                    .as_entire_binding(),
            });
        }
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
                resource: self.kind_info.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 14,
                resource: self.kind_order.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 15,
                resource: self.direct_lights.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 16,
                resource: BindingResource::TextureView(&self.textures.base_view),
            },
            BindGroupEntry {
                binding: 17,
                resource: BindingResource::Sampler(&self.textures.sampler),
            },
            BindGroupEntry {
                binding: 18,
                resource: BindingResource::TextureView(&self.textures.metallic_view),
            },
            BindGroupEntry {
                binding: 19,
                resource: BindingResource::Sampler(&self.textures.sampler),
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
        ]);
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
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("trace bind group"),
            layout: &self.bind_group_layout,
            entries: &entries,
        })
    }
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

fn soft_structure(
    device: &Device,
    raster: &Rasterised,
    software: bool,
) -> (Option<Buffer>, Option<Buffer>, Option<Bvh>, f64) {
    if !software {
        return (None, None, None, 0.0);
    }
    let started = Instant::now();
    let triangles: Vec<[[f32; 3]; 3]> = raster
        .triangles
        .iter()
        .map(|triangle| triangle.positions)
        .collect();
    let bvh = Bvh::build(&triangles);
    let seconds = started.elapsed().as_secs_f64();
    let nodes = create_storage(device, "bvh nodes", bytemuck::cast_slice(bvh.nodes()));
    let order = create_storage(device, "bvh order", bytemuck::cast_slice(bvh.order()));
    (Some(nodes), Some(order), Some(bvh), seconds)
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

/// The light records and the small index tables that selection reads.
struct LightTables {
    records: Vec<GpuLight>,
    /// For each kind, its first index in `order` and then its count.
    kind_info: [u32; 8],
    /// The light indices grouped by kind.
    kind_order: Vec<u32>,
    /// The indices of the lights that the direct pass samples.
    direct_lights: Vec<u32>,
}

/// Build the GPU's light records from the page's resolved lights.
fn light_records(selection: &PageLights<'_>, gain: f32, reference: [f32; 3]) -> LightTables {
    let set = LightSet::build_selected(selection, gain, reference);
    let records: Vec<GpuLight> = set
        .lights
        .iter()
        .map(|light| GpuLight {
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
                light.range,
                light.area[0],
                light.area[1],
            ],
            params3: [
                light.selection,
                0.0,
                match light.extent {
                    Extent::Delta => 0.0,
                    Extent::Sphere => 1.0,
                    Extent::Rectangle => 2.0,
                },
                0.0,
            ],
        })
        .collect();

    let mut kind_info = [0_u32; 8];
    let mut kind_order = Vec::with_capacity(records.len());
    for kind in 0..4_usize {
        let start = kind_order.len() as u32;
        for (index, light) in set.lights.iter().enumerate() {
            if kind_index(light.kind) == kind {
                kind_order.push(index as u32);
            }
        }
        kind_info[2 * kind] = start;
        kind_info[2 * kind + 1] = kind_order.len() as u32 - start;
    }
    let direct_lights = set
        .lights
        .iter()
        .enumerate()
        .filter(|(_, light)| light.mode == LightMode::DirectIndirect && light.watts > 0.0)
        .map(|(index, _)| index as u32)
        .collect();

    LightTables {
        records,
        kind_info,
        kind_order,
        direct_lights,
    }
}

/// The two material texture arrays and the layer that each image reads.
struct UploadedTextures {
    base_view: TextureView,
    metallic_view: TextureView,
    sampler: wgpu::Sampler,
    /// The base array's square side, in texels.
    base_side: u32,
    /// The metallic-roughness array's square side, in texels.
    metallic_side: u32,
    /// The base colour layer of each decoded image, or [`NO_TEXTURE`].
    base_layers: Vec<u32>,
    /// The metallic-roughness layer of each decoded image, or [`NO_TEXTURE`].
    metallic_layers: Vec<u32>,
}

/// One created texture array.
struct BuiltTexture {
    view: TextureView,
    side: u32,
}

/// One material texture array's shape and size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextureArrayMemory {
    /// The array's layers.
    pub layers: u32,
    /// The square side of every layer, in texels.
    pub side: u32,
    /// The array's bytes.
    pub bytes: u64,
}

/// The material texture arrays that a scene needs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextureMemory {
    /// The sRGB base colour array.
    pub base: TextureArrayMemory,
    /// The linear metallic-roughness array.
    pub metallic: TextureArrayMemory,
}

impl TextureMemory {
    /// The two arrays' total size in bytes.
    pub fn bytes(&self) -> u64 {
        self.base.bytes + self.metallic.bytes
    }
}

/// The material texture arrays that a scene would upload.
///
/// The size follows the upload rule: one array for each colour role, its side
/// the largest image side in that role, and one layer for each image.
pub fn texture_memory(scene: &Scene) -> TextureMemory {
    let base_layers = role_layers(scene, |material| material.base_color_texture);
    let metallic_layers = role_layers(scene, |material| material.metallic_roughness_texture);
    TextureMemory {
        base: array_memory(scene, &base_layers),
        metallic: array_memory(scene, &metallic_layers),
    }
}

/// The shape of one array and its byte size.
fn array_memory(scene: &Scene, layers: &[u32]) -> TextureArrayMemory {
    let referenced: Vec<(usize, u32)> = layers
        .iter()
        .enumerate()
        .filter_map(|(image, &layer)| (layer != NO_TEXTURE).then_some((image, layer)))
        .collect();
    let layer_count = referenced
        .iter()
        .map(|(_, layer)| *layer + 1)
        .max()
        .unwrap_or(1);
    let side = referenced
        .iter()
        .map(|(image, _)| {
            let image = &scene.images[*image];
            image.width.max(image.height).max(1)
        })
        .max()
        .unwrap_or(1);
    TextureArrayMemory {
        layers: layer_count,
        side,
        bytes: u64::from(side) * u64::from(side) * 4 * u64::from(layer_count),
    }
}

/// Upload every sampled image into one array for each colour role.
///
/// An array's side is the largest side among its images. Each image sits at its
/// layer's origin at its native resolution; a rectangle narrower or shorter
/// than the side is padded with a one-texel border that repeats the edge, so
/// the bilinear tap that falls outside the rectangle reads the edge value. The
/// image's rectangle travels in the material record, and the shader maps the
/// wrapped coordinate into it. No image is resampled: a source texel keeps its
/// value and its centre.
fn upload_textures(device: &Device, queue: &Queue, scene: &Scene) -> Result<UploadedTextures> {
    let base_layers = role_layers(scene, |material| material.base_color_texture);
    let metallic_layers = role_layers(scene, |material| material.metallic_roughness_texture);
    let limits = device.limits();
    let base = texture_array(
        device,
        queue,
        scene,
        &base_layers,
        true,
        "base colour",
        &limits,
    )?;
    let metallic = texture_array(
        device,
        queue,
        scene,
        &metallic_layers,
        false,
        "metallic-roughness",
        &limits,
    )?;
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
        base_view: base.view,
        metallic_view: metallic.view,
        sampler,
        base_side: base.side,
        metallic_side: metallic.side,
        base_layers,
        metallic_layers,
    })
}

/// The layer of each image for one slot, or [`NO_TEXTURE`] when unused.
fn role_layers(scene: &Scene, slot: impl Fn(&Material) -> Option<MaterialTextureRef>) -> Vec<u32> {
    let mut layers = vec![NO_TEXTURE; scene.images.len()];
    let mut next = 0_u32;
    for material in &scene.materials {
        let Some(texture) = slot(material) else {
            continue;
        };
        let layer = &mut layers[texture.image as usize];
        if *layer == NO_TEXTURE {
            *layer = next;
            next += 1;
        }
    }
    layers
}

/// Refuse an array that the adapter cannot hold, naming the field and its
/// limit.
fn check_array_limits(
    memory: TextureArrayMemory,
    label: &str,
    max_dimension: u32,
    max_layers: u32,
) -> Result<()> {
    anyhow::ensure!(
        memory.side <= max_dimension,
        "a {label} texture is {} texels wide, above the adapter's {max_dimension} limit",
        memory.side
    );
    anyhow::ensure!(
        memory.layers <= max_layers,
        "the {label} array needs {} layers, above the adapter's {max_layers} limit",
        memory.layers
    );
    Ok(())
}

/// Create one array and write every referenced image into its layer.
fn texture_array(
    device: &Device,
    queue: &Queue,
    scene: &Scene,
    layers: &[u32],
    srgb: bool,
    label: &str,
    limits: &wgpu::Limits,
) -> Result<BuiltTexture> {
    let referenced: Vec<(usize, u32)> = layers
        .iter()
        .enumerate()
        .filter_map(|(image, &layer)| (layer != NO_TEXTURE).then_some((image, layer)))
        .collect();
    let memory = array_memory(scene, layers);
    let (side, layer_count) = (memory.side, memory.layers);
    check_array_limits(
        memory,
        label,
        limits.max_texture_dimension_2d,
        limits.max_texture_array_layers,
    )?;

    let format = if srgb {
        wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };
    let texture = device.create_texture(&TextureDescriptor {
        label: Some(&format!("{label} array")),
        size: Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: layer_count,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });

    if referenced.is_empty() {
        // The layout always binds both arrays; a white layer stands in for one
        // that no material reads.
        write_layer(queue, &texture, 1, 0, &[255, 255, 255, 255]);
    }
    for (image, layer) in &referenced {
        let image = &scene.images[*image];
        match place_layer(image, side) {
            None => write_layer(queue, &texture, side, *layer, &image.rgba),
            Some(pixels) => write_layer(queue, &texture, side, *layer, &pixels),
        }
    }

    // A one-layer array still binds as an array, so the layout needs the view
    // dimension stated rather than inferred.
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(TextureViewDimension::D2Array),
        ..Default::default()
    });
    Ok(BuiltTexture { view, side })
}

/// Place an image at its layer's origin and pad the taps a bilinear filter can
/// reach outside its rectangle with the image's edge.
///
/// Returns none when the image already fills the layer. The padding is the
/// same one-texel edge the sampler clamps to when the image filled the layer,
/// so a smaller image samples at the same values for the same coordinates.
fn place_layer(image: &TextureImage, side: u32) -> Option<Vec<u8>> {
    let width = image.width as usize;
    let height = image.height as usize;
    let side = side as usize;
    if width == side && height == side {
        return None;
    }
    let mut out = vec![0_u8; side * side * 4];
    for y in 0..height {
        let from = y * width * 4;
        out[y * side * 4..y * side * 4 + width * 4]
            .copy_from_slice(&image.rgba[from..from + width * 4]);
    }
    // The tap a bilinear filter takes past the right edge repeats the last
    // column; past the bottom edge it repeats the last row. The corner is the
    // last texel on both axes.
    if width < side {
        for y in 0..height {
            let from = (y * width + width - 1) * 4;
            let to = (y * side + width) * 4;
            out[to..to + 4].copy_from_slice(&image.rgba[from..from + 4]);
        }
    }
    if height < side {
        for x in 0..=width.min(side - 1) {
            let source = (height - 1) * width + x.min(width - 1);
            let to = (height * side + x) * 4;
            out[to..to + 4].copy_from_slice(&image.rgba[source * 4..source * 4 + 4]);
        }
    }
    Some(out)
}

/// An image's rectangle in its layer, as origin and size in layer fractions.
fn texture_rect(image: &TextureImage, side: u32) -> [f32; 4] {
    [
        0.0,
        0.0,
        image.width as f32 / side as f32,
        image.height as f32 / side as f32,
    ]
}

/// Write one square layer of RGBA bytes into an array texture.
fn write_layer(queue: &Queue, texture: &wgpu::Texture, side: u32, layer: u32, pixels: &[u8]) {
    queue.write_texture(
        TexelCopyTextureInfo {
            texture,
            mip_level: 0,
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

/// Build the GPU's material records from the shared material model.
fn material_records(scene: &Scene, textures: &UploadedTextures) -> Vec<GpuMaterial> {
    scene
        .materials
        .iter()
        .map(|material| {
            let base_layer = material.base_color_texture.map_or(NO_TEXTURE, |texture| {
                textures.base_layers[texture.image as usize]
            });
            let metallic_layer = material
                .metallic_roughness_texture
                .map_or(NO_TEXTURE, |texture| {
                    textures.metallic_layers[texture.image as usize]
                });
            let base_rect = material
                .base_color_texture
                .map_or([0.0, 0.0, 1.0, 1.0], |texture| {
                    texture_rect(&scene.images[texture.image as usize], textures.base_side)
                });
            let metallic_rect =
                material
                    .metallic_roughness_texture
                    .map_or([0.0, 0.0, 1.0, 1.0], |texture| {
                        texture_rect(
                            &scene.images[texture.image as usize],
                            textures.metallic_side,
                        )
                    });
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
                    0.0,
                ],
            }
        })
        .collect()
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

/// The bindings each path uses. The software path binds no acceleration
/// structure and no instance-to-triangle table.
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
    ];
    if software {
        // Only the software body declares the hierarchy.
        entries.push(storage_entry(7, true));
        entries.push(storage_entry(8, true));
    }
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
        storage_entry(15, true),
        texture_entry(16),
        sampler_entry(17),
        texture_entry(18),
        sampler_entry(19),
        storage_entry(20, true),
        storage_entry(21, false),
        storage_entry(22, true),
        storage_entry(23, true),
        storage_entry(24, false),
    ]);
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
    use super::*;
    use tandoor_core::scene::AlphaMode;
    use tandoor_core::texture::TextureTransform;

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
        assert_eq!(
            chunk_texels(64, 8).expect("a production setting"),
            (u64::from(u32::MAX) / per_texel) as usize
        );
        assert!(
            chunk_texels(64, 8).expect("a production setting") * per_texel as usize
                <= u32::MAX as usize
        );
        assert_eq!(
            chunk_texels(1, 0).expect("direct only"),
            u32::MAX as usize / FOOTPRINT_HITS_PER_BOUNCE as usize
        );
        assert!(chunk_texels(u32::MAX, 8).is_err(), "one texel cannot fit");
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
                }),
                metallic_roughness_texture: None,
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
        let layers = role_layers(&scene, |material| material.base_color_texture);
        assert_eq!(layers, vec![0, 1], "image 0 is shared by two materials");
        let memory = texture_memory(&scene);
        assert_eq!(memory.base.layers, 2);
        assert_eq!(memory.base.side, 8, "the largest side wins");
    }

    #[test]
    fn an_array_over_a_limit_names_the_field() {
        let memory = TextureArrayMemory {
            layers: 300,
            side: 9000,
            bytes: 0,
        };
        let error = check_array_limits(memory, "base colour", 8192, 256)
            .expect_err("the side and the layer count are both over")
            .to_string();
        assert!(error.contains("9000") && error.contains("8192"), "{error}");

        let memory = TextureArrayMemory {
            layers: 300,
            side: 64,
            bytes: 0,
        };
        let error = check_array_limits(memory, "metallic-roughness", 8192, 256)
            .expect_err("the layer count is over")
            .to_string();
        assert!(
            error.contains("300") && error.contains("256") && error.contains("metallic-roughness"),
            "{error}"
        );

        assert!(
            check_array_limits(
                TextureArrayMemory {
                    layers: 256,
                    side: 8192,
                    bytes: 0,
                },
                "base colour",
                8192,
                256,
            )
            .is_ok()
        );
    }
}
