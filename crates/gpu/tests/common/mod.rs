//! Run a function of the real shader outside a bake.

use bytemuck::Pod;
use tandoor_gpu::{open_device, shader_source, skip_without_adapter};
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingType, BufferBindingType, BufferDescriptor, BufferUsages,
    CommandEncoderDescriptor, ComputePassDescriptor, ComputePipeline, ComputePipelineDescriptor,
    Device, MapMode, PipelineLayoutDescriptor, PollType, Queue, ShaderModuleDescriptor,
    ShaderSource, ShaderStages,
};

/// The shader's own output buffer, which a probe writes.
const OUTPUT_BINDING: u32 = 4;

/// The bytes of one storage buffer that a probe reads, with its binding.
pub type Input<'a> = (u32, &'a [u8]);

/// An entry point that joins the software shader, on a device that can run it.
pub struct Probe {
    device: Device,
    queue: Queue,
    layout: BindGroupLayout,
    pipeline: ComputePipeline,
}

impl Probe {
    /// Compile the entry point of a piece of WGSL that reads the storage
    /// buffers at `bindings`. Without an adapter the test is skipped, or fails
    /// where a GPU is required.
    pub fn open(wgsl: &str, entry: &str, bindings: &[u32]) -> Option<Self> {
        let Ok((_adapter, device, queue)) = open_device(false) else {
            skip_without_adapter(format!("no GPU adapter for {entry}"));
            return None;
        };
        let label = Some(entry);
        let source = format!("{}{wgsl}", shader_source(true));
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label,
            source: ShaderSource::Wgsl(source.into()),
        });
        let slot = |binding: u32| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage {
                    read_only: binding != OUTPUT_BINDING,
                },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let slots: Vec<BindGroupLayoutEntry> = [OUTPUT_BINDING]
            .iter()
            .chain(bindings)
            .map(|&binding| slot(binding))
            .collect();
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label,
            entries: &slots,
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label,
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        });
        Some(Self {
            device,
            queue,
            layout,
            pipeline,
        })
    }

    /// Run `cases` invocations. Each one writes one `Output`.
    pub fn run<Output: Pod>(&self, inputs: &[Input], cases: usize) -> Vec<Output> {
        let label = Some("shader probe");
        let device = &self.device;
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
            layout: &self.layout,
            entries: &entries,
        });
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label });
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label,
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(cases as u32, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, size);
        self.queue.submit(Some(encoder.finish()));
        readback.map_async(MapMode::Read, .., |result| result.expect("map"));
        device
            .poll(PollType::wait_indefinitely())
            .expect("the probe readback did not finish");
        let data = readback.get_mapped_range(..).expect("the mapped range");
        bytemuck::cast_slice(&data).to_vec()
    }
}
