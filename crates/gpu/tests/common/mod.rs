//! Run one function of the real shader over a list of cases.

use bytemuck::Pod;
use tandoor_gpu::shader_source;
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BufferDescriptor, BufferUsages, CommandEncoderDescriptor,
    ComputePassDescriptor, ComputePipelineDescriptor, Device, MapMode, PollType, Queue,
    ShaderModuleDescriptor, ShaderSource,
};

/// The shader's own output buffer, which a probe writes.
const OUTPUT_BINDING: u32 = 4;

/// Run a probe once for each case and return what it wrote for each.
///
/// `probe` is WGSL that joins the software shader. Its entry point is named
/// `probe_case`, has one invocation for each case, and writes one `Output` in the
/// shader's `out` buffer. `inputs` holds the bytes of each binding that it reads.
pub fn run_probe<Output: Pod>(
    device: &Device,
    queue: &Queue,
    probe: &str,
    inputs: &[(u32, &[u8])],
    cases: usize,
) -> Vec<Output> {
    let label = Some("shader probe");
    let source = format!("{}{probe}", shader_source(true));
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label,
        source: ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label,
        layout: None,
        module: &shader,
        entry_point: Some("probe_case"),
        compilation_options: Default::default(),
        cache: None,
    });
    let size = (cases * size_of::<Output>()) as u64;
    let buffer = |usage: BufferUsages| {
        device.create_buffer(&BufferDescriptor {
            label,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let output = buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
    let readback = buffer(BufferUsages::MAP_READ | BufferUsages::COPY_DST);
    let mut buffers = vec![(OUTPUT_BINDING, output.clone())];
    for &(binding, contents) in inputs {
        let input = device.create_buffer_init(&BufferInitDescriptor {
            label,
            contents,
            usage: BufferUsages::STORAGE,
        });
        buffers.push((binding, input));
    }
    let entries: Vec<BindGroupEntry> = buffers
        .iter()
        .map(|(binding, buffer)| BindGroupEntry {
            binding: *binding,
            resource: buffer.as_entire_binding(),
        })
        .collect();
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    });
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(cases as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
    queue.submit(Some(encoder.finish()));
    readback.map_async(MapMode::Read, .., |result| result.expect("map"));
    device
        .poll(PollType::wait_indefinitely())
        .expect("the probe readback did not finish");
    let data = readback.get_mapped_range(..).expect("the mapped range");
    bytemuck::cast_slice(&data).to_vec()
}
