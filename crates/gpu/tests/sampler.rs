//! The shader's blue-noise path sampler against the Rust reference.

use bytemuck::cast_slice;
use tandoor_core::path_rng::{
    blue_noise_index, blue_noise_sequence_length, hash_float2_to_float2, hash_uint, hash_uint2,
    hash_uint3, page_rng_pixel, path_rng_1d, path_rng_2d, path_rng_3d, path_rng_4d,
};
use tandoor_gpu::{open_device, shader_source, skip_without_adapter};
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingType, BufferBindingType, BufferDescriptor, BufferUsages, CommandEncoderDescriptor,
    ComputePassDescriptor, ComputePipelineDescriptor, PipelineLayoutDescriptor, PollType,
    ShaderModuleDescriptor, ShaderSource, ShaderStages,
};

const PROBE: &str = r#"
@group(0) @binding(50) var<storage, read> probe_params: array<vec4u>;

@compute @workgroup_size(1)
fn probe_sampler() {
    let index = probe_params[0].x;
    let dimension = probe_params[0].y;
    let one = path_rng_1d(index, dimension);
    let two = path_rng_2d(index, dimension);
    let three = path_rng_3d(index, dimension);
    let four = path_rng_4d(index, dimension);
    let hashed = hash_float2_to_float2(vec2f(0.5, 0.5));
    out[0] = vec4f(one, two.x, two.y, 0.0);
    out[1] = vec4f(three.x, three.y, three.z, 0.0);
    out[2] = four;
    out[3] = vec4f(
        bitcast<f32>(hash_uint(0u)),
        bitcast<f32>(hash_uint(1u)),
        bitcast<f32>(hash_uint2(3u, 4u)),
        bitcast<f32>(hash_uint3(3u, 4u, 5u)),
    );
    out[4] = vec4f(
        bitcast<f32>(0x3d7cf800u),
        hashed.x,
        hashed.y,
        bitcast<f32>(page_rng_pixel(0u, 0u, 1024u, 0u)),
    );
}
"#;

fn read_bits(device: &wgpu::Device, buffer: &wgpu::Buffer, bytes: u64) -> Vec<u32> {
    let slice = buffer.slice(..bytes);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device
        .poll(PollType::wait_indefinitely())
        .expect("the sampler probe readback did not finish");
    receiver.recv().expect("the probe readback").expect("map");
    let data = slice.get_mapped_range().expect("the mapped range");
    let words = cast_slice::<u8, f32>(&data)
        .iter()
        .map(|value| value.to_bits())
        .collect();
    drop(data);
    buffer.unmap();
    words
}

#[test]
fn the_shader_sampler_matches_the_rust_reference() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the sampler parity probe");
        return;
    };
    let source = format!("{}{}", shader_source(true), PROBE);
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("sampler probe"),
        source: ShaderSource::Wgsl(source.into()),
    });
    let storage_entry = |binding: u32, read_only: bool| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("sampler probe"),
        entries: &[storage_entry(4, false), storage_entry(50, true)],
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("sampler probe"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some("sampler probe"),
        layout: Some(&pipeline_layout),
        module: &shader,
        entry_point: Some("probe_sampler"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bytes = 5 * 16;
    let output = device.create_buffer(&BufferDescriptor {
        label: Some("sampler probe output"),
        size: bytes,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("sampler probe readback"),
        size: bytes,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let params = device.create_buffer(&BufferDescriptor {
        label: Some("sampler probe params"),
        size: 16,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("sampler probe"),
        layout: &layout,
        entries: &[
            BindGroupEntry {
                binding: 4,
                resource: output.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 50,
                resource: params.as_entire_binding(),
            },
        ],
    });
    let pixel = page_rng_pixel(1234, 456, 1024, 1);
    for (sample, dimension) in [(0u32, 0u32), (1023, 19), (1023, 35), (1023, 147), (42, 31)] {
        let index = blue_noise_index(pixel, sample, blue_noise_sequence_length(1024));
        let words: [u32; 4] = [index, dimension, 0, 0];
        queue.write_buffer(&params, 0, cast_slice(&words));
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("sampler probe"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("sampler probe"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, bytes);
        queue.submit(Some(encoder.finish()));
        let got = read_bits(&device, &readback, bytes);
        let two = path_rng_2d(index, dimension).map(f32::to_bits);
        let three = path_rng_3d(index, dimension).map(f32::to_bits);
        let four = path_rng_4d(index, dimension).map(f32::to_bits);
        let expected = [
            path_rng_1d(index, dimension).to_bits(),
            two[0],
            two[1],
            0,
            three[0],
            three[1],
            three[2],
            0,
            four[0],
            four[1],
            four[2],
            four[3],
        ];
        assert_eq!(got[..12], expected, "index {index} dim {dimension}");
        let hashed = hash_float2_to_float2([0.5, 0.5]);
        assert_eq!(
            got[12..20],
            [
                hash_uint(0),
                hash_uint(1),
                hash_uint2(3, 4),
                hash_uint3(3, 4, 5),
                0x3d7c_f800,
                hashed[0].to_bits(),
                hashed[1].to_bits(),
                page_rng_pixel(0, 0, 1024, 0),
            ]
        );
    }
}

#[test]
fn the_sampler_probe_source_validates() {
    let source = format!("{}{}", shader_source(true), PROBE);
    let module = naga::front::wgsl::parse_str(&source).expect("the sampler probe parses");
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    validator
        .validate(&module)
        .expect("the sampler probe validates");
}
