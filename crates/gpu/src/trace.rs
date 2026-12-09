//! The hardware tracer over the valid texels of one page.
//!
//! The page is traced in bands of rows. Each band writes its valid texels into
//! the page's full radiance buffer; a band's valid texels are a contiguous range
//! because the rasteriser sorts them by page index. The band keeps a dispatch
//! well below the workgroup and watchdog limits.

use std::time::Instant;

use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use tandoor_core::bake::{BakeDescription, LightKind, LightMode};
use tandoor_core::raster::Rasterised;
use tandoor_core::scene::Scene;
use wgpu::util::DeviceExt;
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingResource, BindingType, Buffer, BufferBindingType, BufferDescriptor, BufferUsages,
    CommandEncoderDescriptor, ComputePassDescriptor, ComputePipelineDescriptor, Device,
    PipelineLayoutDescriptor, PollType, Queue, ShaderModuleDescriptor, ShaderSource, ShaderStages,
};

use crate::scene::UploadedScene;

const WORKGROUP: u32 = 64;
const BAND_ROWS: u32 = 512;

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
    position: [f32; 4],
    color: [f32; 4],
    direction: [f32; 4],
    params: [f32; 4],
    params2: [f32; 4],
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
    spill_index: u32,
    clamp: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
}

/// One band's timing.
#[derive(Debug, Clone)]
pub struct BandTiming {
    pub rows: (u32, u32),
    pub texels: u32,
    pub seconds: f64,
}

/// What one page's trace measured and produced.
#[derive(Debug, Clone)]
pub struct TraceReport {
    pub width: u32,
    pub height: u32,
    pub samples: u32,
    pub radiance: Vec<[f32; 4]>,
    pub rays: u64,
    pub seconds: f64,
    pub bands: Vec<BandTiming>,
}

/// Trace every valid texel of the page, band by band.
pub fn trace_page(
    device: &Device,
    queue: &Queue,
    uploaded: &UploadedScene,
    scene: &Scene,
    raster: &Rasterised,
    bake: &BakeDescription,
    samples: u32,
) -> Result<TraceReport> {
    if samples == 0 {
        anyhow::bail!("the sample count must be above 0");
    }
    if bake.lights.is_empty() {
        anyhow::bail!("the bake description has no lights");
    }

    let triangles: Vec<GpuTriangle> = raster
        .triangles
        .iter()
        .map(|triangle| GpuTriangle {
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
            info: [triangle.material, triangle.mesh, 0, 0],
        })
        .collect();

    let materials: Vec<GpuMaterial> = scene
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

    let (lights, cdf, spill_index) = light_records(bake);
    let triangle_starts: Vec<u32> = uploaded
        .meshes
        .iter()
        .map(|mesh| raster.mesh_triangle_start[mesh.scene_mesh])
        .collect();

    let texels: &[u8] = bytemuck::cast_slice(&raster.texels);
    let texel_buffer = create_storage(device, "texels", texels);
    let triangle_buffer = create_storage(device, "triangles", bytemuck::cast_slice(&triangles));
    let material_buffer = create_storage(device, "materials", bytemuck::cast_slice(&materials));
    let light_buffer = create_storage(device, "lights", bytemuck::cast_slice(&lights));
    let cdf_buffer = create_storage(device, "light cdf", bytemuck::cast_slice(&cdf));
    let starts_buffer = create_storage(
        device,
        "triangle starts",
        bytemuck::cast_slice(&triangle_starts),
    );

    let width = raster.width;
    let height = raster.height;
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
    let ray_counter = device.create_buffer(&BufferDescriptor {
        label: Some("ray count"),
        size: 4,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let rays_readback = device.create_buffer(&BufferDescriptor {
        label: Some("ray count readback"),
        size: 4,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let uniform_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("trace uniforms"),
        size: std::mem::size_of::<Uniforms>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("trace"),
        source: ShaderSource::Wgsl(include_str!("trace.wgsl").into()),
    });

    let bind_group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("trace layout"),
        entries: &[
            storage_entry(0, true),
            storage_entry(1, true),
            storage_entry(2, true),
            storage_entry(3, true),
            storage_entry(4, true),
            storage_entry(5, true),
            BindGroupLayoutEntry {
                binding: 6,
                visibility: ShaderStages::COMPUTE,
                ty: BindingType::AccelerationStructure {
                    vertex_return: false,
                },
                count: None,
            },
            storage_entry(7, false),
            BindGroupLayoutEntry {
                binding: 8,
                visibility: ShaderStages::COMPUTE,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            storage_entry(9, false),
        ],
    });

    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("trace pipeline layout"),
        bind_group_layouts: &[Some(&bind_group_layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some("trace pipeline"),
        layout: Some(&pipeline_layout),
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });

    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("trace bind group"),
        layout: &bind_group_layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: texel_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 1,
                resource: triangle_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 2,
                resource: material_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 3,
                resource: light_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 4,
                resource: cdf_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 5,
                resource: starts_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 6,
                resource: BindingResource::AccelerationStructure(&uploaded.tlas),
            },
            BindGroupEntry {
                binding: 7,
                resource: output.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 8,
                resource: uniform_buffer.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 9,
                resource: ray_counter.as_entire_binding(),
            },
        ],
    });

    let started = Instant::now();
    let mut bands = Vec::new();
    let mut ray_total = 0_u64;
    for row_start in (0..height).step_by(BAND_ROWS as usize) {
        let row_end = (row_start + BAND_ROWS).min(height);
        let page_start = row_start as usize * width as usize;
        let page_end = row_end as usize * width as usize;
        let start = raster
            .texels
            .partition_point(|texel| (texel.page as usize) < page_start);
        let end = raster
            .texels
            .partition_point(|texel| (texel.page as usize) < page_end);
        if start == end {
            continue;
        }
        let uniform = Uniforms {
            width,
            height,
            samples,
            seed: bake.settings.seed,
            page_start: start as u32,
            page_end: end as u32,
            light_count: lights.len() as u32,
            spill_index,
            clamp: bake.settings.indirect_clamp,
            pad0: 0.0,
            pad1: 0.0,
            pad2: 0.0,
        };
        queue.write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&uniform));
        queue.write_buffer(&ray_counter, 0, &0_u32.to_le_bytes());

        let band_started = Instant::now();
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("trace band"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("trace band pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline);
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
        readback.copy_buffer_to_buffer(&ray_counter, 0, &rays_readback, 0, 4);
        queue.submit(Some(readback.finish()));
        device
            .poll(PollType::wait_indefinitely())
            .context("a ray count readback did not finish")?;
        ray_total += read_u32(device, &rays_readback)? as u64;

        bands.push(BandTiming {
            rows: (row_start, row_end),
            texels: (end - start) as u32,
            seconds: band_started.elapsed().as_secs_f64(),
        });
    }

    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("trace readback"),
    });
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, page_bytes);
    queue.submit(Some(encoder.finish()));
    device
        .poll(PollType::wait_indefinitely())
        .context("the page readback did not finish")?;

    let radiance = read_vec4(device, &readback, page_bytes)?;
    let seconds = started.elapsed().as_secs_f64();

    Ok(TraceReport {
        width,
        height,
        samples,
        radiance,
        rays: ray_total,
        seconds,
        bands,
    })
}

fn light_records(bake: &BakeDescription) -> (Vec<GpuLight>, Vec<f32>, u32) {
    let mut lights = Vec::with_capacity(bake.lights.len());
    let mut cdf = Vec::with_capacity(bake.lights.len());
    let mut total = 0.0_f32;
    let mut spill_index = u32::MAX;

    for (index, light) in bake.lights.iter().enumerate() {
        let group_mode = light
            .group
            .as_ref()
            .and_then(|name| bake.groups.iter().find(|group| &group.name == name))
            .map(|group| group.mode);
        let mode = light.mode.or(group_mode).unwrap_or(LightMode::Indirect);
        if mode == LightMode::DirectIndirect && spill_index == u32::MAX {
            spill_index = index as u32;
        }

        let kind = match light.kind {
            LightKind::Point => 0.0,
            LightKind::Spot => 1.0,
            LightKind::Sun => 2.0,
            LightKind::Area => 3.0,
        };
        let position = light.position.unwrap_or([0.0, 0.0, 0.0]);
        let direction = match light.kind {
            LightKind::Spot => normalize(subtract(light.target.unwrap_or(position), position)),
            LightKind::Sun => normalize(light.direction.unwrap_or([0.0, -1.0, 0.0])),
            _ => [0.0, 0.0, 0.0],
        };
        let half_cosine = light
            .spot_size_deg
            .map(|degrees| (degrees * 0.5).to_radians().cos())
            .unwrap_or(0.0);
        let spot_blend = light.spot_blend.unwrap_or(0.0);
        let watts = light.watts * bake.settings.gain;

        lights.push(GpuLight {
            position: [position[0], position[1], position[2], 0.0],
            color: [light.color[0], light.color[1], light.color[2], 1.0],
            direction: [direction[0], direction[1], direction[2], 0.0],
            params: [kind, half_cosine, spot_blend, watts],
            params2: [
                if light.cast_shadows { 1.0 } else { 0.0 },
                light.range.unwrap_or(0.0),
                0.0,
                0.0,
            ],
        });
        total += watts.max(1e-6);
        cdf.push(total);
    }

    (lights, cdf, spill_index)
}

fn subtract(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn normalize(value: [f32; 3]) -> [f32; 3] {
    let length = (value[0] * value[0] + value[1] * value[1] + value[2] * value[2]).sqrt();
    if length < 1e-12 {
        [0.0, -1.0, 0.0]
    } else {
        [value[0] / length, value[1] / length, value[2] / length]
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

fn create_storage(device: &Device, label: &str, contents: &[u8]) -> Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents,
        usage: BufferUsages::STORAGE,
    })
}

fn read_vec4(device: &Device, buffer: &Buffer, bytes: u64) -> Result<Vec<[f32; 4]>> {
    let slice = buffer.slice(..bytes);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device
        .poll(PollType::wait_indefinitely())
        .context("the radiance map did not finish")?;
    receiver
        .recv()
        .context("the radiance map was cancelled")??;
    let data = slice.get_mapped_range()?;
    let values = bytemuck::cast_slice(&data).to_vec();
    drop(data);
    buffer.unmap();
    Ok(values)
}

fn read_u32(device: &Device, buffer: &Buffer) -> Result<u32> {
    let slice = buffer.slice(..4);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device
        .poll(PollType::wait_indefinitely())
        .context("the ray count map did not finish")?;
    receiver
        .recv()
        .context("the ray count map was cancelled")??;
    let data = slice.get_mapped_range()?;
    let value = u32::from_le_bytes(data[..4].try_into().expect("four bytes"));
    drop(data);
    buffer.unmap();
    Ok(value)
}
