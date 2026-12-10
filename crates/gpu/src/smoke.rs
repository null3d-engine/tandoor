//! The smallest proof that this machine can trace with hardware ray queries.
//!
//! One triangle, one instance, one ray. It builds a bottom-level and a
//! top-level acceleration structure, traces in a compute shader, and reads the
//! hit back. If this fails, the hardware path cannot start.

use anyhow::{Context, Result};
use wgpu::util::DeviceExt;
use wgpu::{
    AccelerationStructureFlags, AccelerationStructureGeometryFlags,
    AccelerationStructureUpdateMode, BindGroupDescriptor, BindGroupEntry,
    BindGroupLayoutDescriptor, BindGroupLayoutEntry, BindingResource, BindingType, BlasBuildEntry,
    BlasGeometries, BlasGeometrySizeDescriptors, BlasTriangleGeometry,
    BlasTriangleGeometrySizeDescriptor, BufferBindingType, BufferDescriptor, BufferUsages,
    CommandEncoderDescriptor, ComputePassDescriptor, ComputePipelineDescriptor,
    CreateBlasDescriptor, CreateTlasDescriptor, IndexFormat, MapMode, PipelineLayoutDescriptor,
    PollType, ShaderModuleDescriptor, ShaderSource, ShaderStages, TlasInstance, VertexFormat,
};

const SHADER: &str = r#"
enable wgpu_ray_query;

@group(0) @binding(0) var accel: acceleration_structure;
@group(0) @binding(1) var<storage, read_write> result: array<vec4<f32>, 1>;

@compute @workgroup_size(1)
fn main() {
    var rq: ray_query;
    let origin = vec3f(0.0, 0.0, 1.0);
    let direction = vec3f(0.0, 0.0, -1.0);
    rayQueryInitialize(&rq, accel, RayDesc(0u, 0xFFu, 0.001, 100.0, origin, direction));
    rayQueryProceed(&rq);

    let hit = rayQueryGetCommittedIntersection(&rq);
    if hit.kind == RAY_QUERY_INTERSECTION_NONE {
        result[0] = vec4f(0.0, 0.0, -1.0, 0.0);
    } else {
        result[0] = vec4f(hit.barycentrics, 1.0, 1.0);
    }
}
"#;

/// What the smoke test found.
#[derive(Debug, Clone)]
pub struct SmokeReport {
    pub adapter: String,
    pub backend: String,
    pub hit: bool,
    pub barycentrics: [f32; 2],
}

/// Build a triangle's acceleration structures, trace one ray, and read it back.
pub fn ray_query_smoke() -> Result<SmokeReport> {
    let (adapter, device, queue) = crate::device::open_device(true)?;
    let info = adapter.get_info();

    let vertices: [[f32; 3]; 3] = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, 1.0, 0.0]];
    let indices: [u32; 3] = [0, 1, 2];

    let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("smoke vertices"),
        contents: bytemuck::cast_slice(&vertices),
        usage: BufferUsages::BLAS_INPUT,
    });
    let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("smoke indices"),
        contents: bytemuck::cast_slice(&indices),
        usage: BufferUsages::BLAS_INPUT,
    });

    let size = BlasTriangleGeometrySizeDescriptor {
        vertex_format: VertexFormat::Float32x3,
        vertex_count: vertices.len() as u32,
        index_format: Some(IndexFormat::Uint32),
        index_count: Some(indices.len() as u32),
        flags: AccelerationStructureGeometryFlags::OPAQUE,
    };

    let blas = device.create_blas(
        &CreateBlasDescriptor {
            label: Some("smoke blas"),
            flags: AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: AccelerationStructureUpdateMode::Build,
        },
        BlasGeometrySizeDescriptors::Triangles {
            descriptors: vec![size.clone()],
        },
    );

    let mut tlas = device.create_tlas(&CreateTlasDescriptor {
        label: Some("smoke tlas"),
        max_instances: 1,
        flags: AccelerationStructureFlags::PREFER_FAST_TRACE,
        update_mode: AccelerationStructureUpdateMode::Build,
    });
    tlas[0] = Some(TlasInstance::new(
        &blas,
        [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        0,
        0xFF,
    ));

    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("smoke build"),
    });
    encoder.build_acceleration_structures(
        Some(&BlasBuildEntry {
            blas: &blas,
            geometry: BlasGeometries::TriangleGeometries(vec![BlasTriangleGeometry {
                size: &size,
                vertex_buffer: &vertex_buffer,
                first_vertex: 0,
                vertex_stride: std::mem::size_of::<[f32; 3]>() as wgpu::BufferAddress,
                index_buffer: Some(&index_buffer),
                first_index: Some(0),
                transform_buffer: None,
                transform_buffer_offset: None,
            }]),
        }),
        Some(&tlas),
    );
    queue.submit(Some(encoder.finish()));
    device
        .poll(PollType::wait_indefinitely())
        .context("the acceleration structure build did not finish")?;

    let output = device.create_buffer(&BufferDescriptor {
        label: Some("smoke result"),
        size: 16,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let staging = device.create_buffer(&BufferDescriptor {
        label: Some("smoke readback"),
        size: 16,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("smoke shader"),
        source: ShaderSource::Wgsl(SHADER.into()),
    });

    let bind_group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("smoke layout"),
        entries: &[
            BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::COMPUTE,
                ty: BindingType::AccelerationStructure {
                    vertex_return: false,
                },
                count: None,
            },
            BindGroupLayoutEntry {
                binding: 1,
                visibility: ShaderStages::COMPUTE,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });

    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("smoke pipeline layout"),
        bind_group_layouts: &[Some(&bind_group_layout)],
        immediate_size: 0,
    });

    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some("smoke pipeline"),
        layout: Some(&pipeline_layout),
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });

    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("smoke bind group"),
        layout: &bind_group_layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::AccelerationStructure(&tlas),
            },
            BindGroupEntry {
                binding: 1,
                resource: output.as_entire_binding(),
            },
        ],
    });

    crate::trace::gpu_scope(&device, "the smoke dispatch", || {
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("smoke trace"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("smoke pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &staging, 0, 16);
        queue.submit(Some(encoder.finish()));
        device
            .poll(PollType::wait_indefinitely())
            .context("the trace did not finish")?;
        Ok(())
    })?;

    let slice = staging.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device
        .poll(PollType::wait_indefinitely())
        .context("the readback did not finish")?;
    receiver.recv().context("the readback was cancelled")??;

    let data = slice.get_mapped_range()?;
    let values: [f32; 4] = bytemuck::cast_slice(&data)[..4]
        .try_into()
        .expect("four floats");
    drop(data);
    staging.unmap();

    Ok(SmokeReport {
        adapter: info.name,
        backend: format!("{:?}", info.backend),
        hit: values[3] == 1.0,
        barycentrics: [values[0], values[1]],
    })
}
