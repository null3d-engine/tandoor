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
use tandoor_core::bake::{BakeDescription, LightMode};
use tandoor_core::bvh::Bvh;
use tandoor_core::light::{Extent, LightSet, kind_index};
use tandoor_core::raster::Rasterised;
use tandoor_core::scene::Scene;
use wgpu::util::DeviceExt;
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingResource, BindingType, Buffer, BufferBindingType, BufferDescriptor, BufferUsages,
    CommandEncoderDescriptor, ComputePassDescriptor, ComputePipelineDescriptor, Device,
    PipelineLayoutDescriptor, PollType, Queue, ShaderModuleDescriptor, ShaderSource, ShaderStages,
};

use crate::scene::{NO_SHADOW_MASK, SHADOW_MASK, UploadedScene};

const WORKGROUP: u32 = 64;
/// The hardware path keeps each submit well under the watchdog limit.
const HARDWARE_BAND_ROWS: u32 = 512;
/// The software path walks a hierarchy, so a band covers fewer rows.
const SOFTWARE_BAND_ROWS: u32 = 256;
const EMPTY_STORAGE_BYTES: usize = 32;
const VARIANT_MARKER: &str = "// INSERT: trace_ray";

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
    if weights.x < 0.0 || weights.y < 0.0 || weights.z < 0.0 {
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

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GpuMaterial {
    base: [f32; 4],
    params: [f32; 4],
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
    /// The selection weight, the direct mode and the emitter extent.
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
    reserved1: u32,
    reserved2: u32,
    clamp: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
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
    /// The number of software hierarchy nodes, or 0 for the hardware path.
    pub bvh_nodes: usize,
    /// The software hierarchy's build time, or 0 for the hardware path.
    pub bvh_seconds: f64,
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

    let trace = GpuTrace::new(device, inputs, software)?;
    // Diffuse paths stop at the smaller limit. Zero keeps the direct-only fast
    // path that the fixture comparison uses.
    let bounces = inputs
        .bake
        .settings
        .diffuse_bounces
        .min(inputs.bake.settings.bounces);
    let width = inputs.raster.width;
    let height = inputs.raster.height;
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
    let rays_readback = device.create_buffer(&BufferDescriptor {
        label: Some("ray count readback"),
        size: 4,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let probe_rays = empty_storage(device, "probe rays");
    let probe_hits = empty_storage(device, "probe hits");
    let bind_group = trace.bind_group(device, inputs.uploaded, &output, &probe_rays, &probe_hits);

    let started = Instant::now();
    let mut bands = Vec::new();
    let mut ray_total = 0_u64;
    let band_rows = if software {
        SOFTWARE_BAND_ROWS
    } else {
        HARDWARE_BAND_ROWS
    };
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
        let uniform = Uniforms {
            width,
            height,
            samples,
            seed: inputs.bake.settings.seed,
            page_start: start as u32,
            page_end: end as u32,
            light_count: trace.light_count,
            bounces,
            cull_mask: 0,
            direct_count: trace.direct_count,
            reserved1: 0,
            reserved2: 0,
            clamp: inputs.bake.settings.indirect_clamp,
            pad0: 0.0,
            pad1: 0.0,
            pad2: 0.0,
        };
        queue.write_buffer(&trace.uniform, 0, bytemuck::bytes_of(&uniform));
        queue.write_buffer(&trace.ray_counter, 0, &0_u32.to_le_bytes());

        let band_started = Instant::now();
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("trace band"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("trace band pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&trace.main_pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(((end - start) as u32).div_ceil(WORKGROUP), 1, 1);
        }
        queue.submit(Some(encoder.finish()));
        device
            .poll(PollType::wait_indefinitely())
            .context("a trace band did not finish")?;

        let mut readback = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("ray count readback"),
        });
        readback.copy_buffer_to_buffer(&trace.ray_counter, 0, &rays_readback, 0, 4);
        queue.submit(Some(readback.finish()));
        device
            .poll(PollType::wait_indefinitely())
            .context("a ray count readback did not finish")?;
        ray_total += u64::from(read_u32(device, &rays_readback)?);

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
        bvh_nodes: trace.bvh.as_ref().map_or(0, |bvh| bvh.nodes().len()),
        bvh_seconds: trace.bvh_seconds,
    })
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

    let trace = GpuTrace::new(device, inputs, software)?;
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
    let bind_group = trace.bind_group(device, inputs.uploaded, &output, &ray_buffer, &hit_buffer);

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
    uniform: Buffer,
    ray_counter: Buffer,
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
    starts: Buffer,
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
    fn new(device: &Device, inputs: &TraceInputs<'_>, software: bool) -> Result<Self> {
        if !software && inputs.uploaded.is_none() {
            anyhow::bail!("the hardware path needs acceleration structures");
        }
        let triangles = triangle_records(inputs.scene, inputs.raster);
        let materials: Vec<GpuMaterial> = inputs
            .scene
            .materials
            .iter()
            .map(|material| GpuMaterial {
                base: [
                    material.base_color[0],
                    material.base_color[1],
                    material.base_color[2],
                    1.0,
                ],
                params: [
                    material.metallic,
                    material.roughness,
                    material.emissive[0],
                    material.emissive[1],
                ],
            })
            .collect();
        let tables = light_records(inputs.bake, reference_point(inputs.raster));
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

        Ok(Self {
            bind_group_layout,
            main_pipeline,
            probe_pipeline,
            uniform,
            ray_counter,
            texels: texel_buffer,
            triangles: triangle_buffer,
            materials: material_buffer,
            lights: light_buffer,
            kind_info: kind_info_buffer,
            kind_order: kind_order_buffer,
            direct_lights: direct_lights_buffer,
            starts: starts_buffer,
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

fn triangle_records(scene: &Scene, raster: &Rasterised) -> Vec<GpuTriangle> {
    raster
        .triangles
        .iter()
        .map(|triangle| {
            // The triangle mask mirrors the mesh's TLAS instance mask, so the
            // software path filters exactly as the hardware path does.
            let mask = if scene.meshes[triangle.mesh as usize].casts_shadow {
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
                uv0: [triangle.uvs[0][0], triangle.uvs[0][1], 0.0, 0.0],
                uv1: [triangle.uvs[1][0], triangle.uvs[1][1], 0.0, 0.0],
                uv2: [triangle.uvs[2][0], triangle.uvs[2][1], 0.0, 0.0],
                info: [triangle.material, triangle.mesh, u32::from(mask), 0],
            }
        })
        .collect()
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

/// Build the GPU's light records from the shared model.
fn light_records(bake: &BakeDescription, reference: [f32; 3]) -> LightTables {
    let set = LightSet::build(bake, reference);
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
                if light.mode == LightMode::DirectIndirect {
                    1.0
                } else {
                    0.0
                },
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
    ]);
    entries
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

fn read_u32(device: &Device, buffer: &Buffer) -> Result<u32> {
    Ok(read_values::<u32>(device, buffer, 4)?[0])
}
