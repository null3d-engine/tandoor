//! The specular lobe at a grazing mirror pair.
//!
//! A black dielectric at the roughness clamp with both directions almost
//! parallel to the surface once overflowed on a GPU that flushed the product of
//! the two cosines to zero: the single-scatter quotient became infinite, and a
//! zero base colour then multiplied the infinity into a NaN. This test compiles
//! the real shader's lobe functions and probes that exact pair.

use bytemuck::cast_slice;
use tandoor_gpu::{open_device, shader_source, skip_without_adapter};
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingType, BufferBindingType, BufferDescriptor, BufferUsages, CommandEncoderDescriptor,
    ComputePassDescriptor, ComputePipelineDescriptor, PipelineLayoutDescriptor, PollType,
    ShaderModuleDescriptor, ShaderSource, ShaderStages,
};

/// The grazing cosines and the roughness clamp from the failing pair.
const N_DOT_I: f32 = 9.128778e-5;
const N_DOT_O: f32 = 9.0608075e-5;
const ROUGHNESS: f32 = 1e-3;

/// The probe entry appended to the real shader source.
///
/// The cosines and roughness come from a buffer, not literals: a constant
/// expression is folded at compile time and can hide the runtime evaluation
/// this test exists to exercise.
const PROBE: &str = r#"
@group(0) @binding(50) var<storage, read> probe_params: vec4f;

@compute @workgroup_size(1)
fn probe_lobe() {
    let normal = vec3f(0.0, 1.0, 0.0);
    let n_dot_i = probe_params.x;
    let n_dot_o = probe_params.y;
    let roughness = probe_params.z;
    let incoming = normalize(vec3f(sqrt(1.0 - n_dot_i * n_dot_i), n_dot_i, 0.0));
    let outgoing = normalize(vec3f(-sqrt(1.0 - n_dot_o * n_dot_o), n_dot_o, 0.0));
    var material: Material;
    // The failing sample is a black dielectric: the specular factor is one and
    // the base colour and metalness are zero.
    material.alpha = vec4f(0.0, 0.0, 0.0, 1.0);
    material.buckets = vec4u(0u, 0u, bitcast<u32>(1.0), 0u);
    let dielectric_surface = MaterialSample(vec3f(0.0), 0.0, roughness);
    let single = white_single(normal, incoming, outgoing, dielectric_surface.roughness);
    let dielectric = dielectric_specular(
        material,
        dielectric_surface,
        normal,
        incoming,
        outgoing,
    );
    let unmixed = specular_lobe(material, dielectric_surface, normal, incoming, outgoing);
    // A black sample with a small metalness must not turn the arm's zero
    // colour against an overflowing single into a NaN.
    let slightly_metal = specular_lobe(
        material,
        MaterialSample(vec3f(0.0), 0.001, roughness),
        normal,
        incoming,
        outgoing,
    );
    // A lit sample keeps a real metal arm, which must stay finite.
    let coloured_metal = specular_lobe(
        material,
        MaterialSample(vec3f(0.5, 0.5, 0.5), 0.001, roughness),
        normal,
        incoming,
        outgoing,
    );
    out[0] = vec4f(single, dielectric.x, dielectric.y, dielectric.z);
    out[1] = vec4f(unmixed.x, unmixed.y, unmixed.z, slightly_metal.x);
    out[2] = vec4f(slightly_metal.y, slightly_metal.z, coloured_metal.x, coloured_metal.y);
    out[3] = vec4f(coloured_metal.z, 0.0, 0.0, 0.0);
}
"#;

/// A unit vector, rounded in f32 as the shader's `normalize` does.
fn normalize_f32(value: [f32; 3]) -> [f32; 3] {
    let length = (value[0] * value[0] + value[1] * value[1] + value[2] * value[2]).sqrt();
    [value[0] / length, value[1] / length, value[2] / length]
}

/// The single-scatter lobe computed in f64 from the shader's f32 inputs.
fn reference_single() -> f64 {
    let incoming = normalize_f32([(1.0 - N_DOT_I * N_DOT_I).sqrt(), N_DOT_I, 0.0]);
    let outgoing = normalize_f32([-(1.0 - N_DOT_O * N_DOT_O).sqrt(), N_DOT_O, 0.0]);
    let sum = [
        incoming[0] + outgoing[0],
        incoming[1] + outgoing[1],
        0.0_f32,
    ];
    let length = (sum[0] * sum[0] + sum[1] * sum[1]).sqrt();
    // The shader normalizes in f32; the reference keeps that half-vector and
    // evaluates the rest of the expression in f64.
    let n_dot_h = f64::from(sum[1] / length);
    let alpha = ROUGHNESS * ROUGHNESS;
    let alpha_sq = f64::from(alpha * alpha);
    let n_dot_h_sq = n_dot_h * n_dot_h;
    let denominator = n_dot_h_sq * alpha_sq + (1.0 - n_dot_h_sq);
    let distribution = alpha_sq / (std::f64::consts::PI * denominator * denominator);
    let smith = |cosine: f32| {
        let cosine = f64::from(cosine);
        2.0 * cosine / (cosine + (alpha_sq + (1.0 - alpha_sq) * cosine * cosine).sqrt())
    };
    let geometry = smith(N_DOT_I) * smith(N_DOT_O);
    // The shader floors each cosine at 1e-4 before the division; both values in
    // this pair sit below that floor.
    let incoming = f64::from(N_DOT_I.max(1e-4));
    let outgoing = f64::from(N_DOT_O.max(1e-4));
    distribution * geometry / (4.0 * incoming * outgoing)
}

/// Read every word of a mapped buffer as f32.
fn read_words(device: &wgpu::Device, buffer: &wgpu::Buffer, bytes: u64) -> Vec<f32> {
    let slice = buffer.slice(..bytes);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device
        .poll(PollType::wait_indefinitely())
        .expect("the probe readback did not finish");
    receiver.recv().expect("the probe readback").expect("map");
    let data = slice.get_mapped_range().expect("the mapped range");
    let values = cast_slice::<u8, f32>(&data).to_vec();
    drop(data);
    buffer.unmap();
    values
}

#[test]
fn the_black_near_mirror_lobe_stays_finite() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the near-mirror lobe probe");
        return;
    };
    let source = format!("{}{}", shader_source(true), PROBE);
    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("lobe probe"),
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
        label: Some("lobe probe"),
        entries: &[storage_entry(4, false), storage_entry(50, true)],
    });
    let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("lobe probe"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some("lobe probe"),
        layout: Some(&pipeline_layout),
        module: &shader,
        entry_point: Some("probe_lobe"),
        compilation_options: Default::default(),
        cache: None,
    });

    let bytes = 4 * 16;
    let output = device.create_buffer(&BufferDescriptor {
        label: Some("lobe probe output"),
        size: bytes,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("lobe probe readback"),
        size: bytes,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let params = device.create_buffer(&BufferDescriptor {
        label: Some("lobe probe params"),
        size: 16,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(
        &params,
        0,
        bytemuck::cast_slice(&[N_DOT_I, N_DOT_O, ROUGHNESS, 0.0]),
    );
    let bind_group = device.create_bind_group(&BindGroupDescriptor {
        label: Some("lobe probe"),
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

    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("lobe probe"),
    });
    {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some("lobe probe"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, bytes);
    queue.submit(Some(encoder.finish()));

    let words = read_words(&device, &readback, bytes);
    let white_single = words[0];
    let dielectric = [words[1], words[2], words[3]];
    let unmixed = [words[4], words[5], words[6]];
    let slightly_metal = [words[7], words[8], words[9]];
    let coloured_metal = [words[10], words[11], words[12]];
    assert!(
        words.iter().all(|value| value.is_finite()),
        "the probe produced a non-finite value: {words:?}"
    );
    assert!(
        white_single > 0.0,
        "the lobe must keep its energy: {white_single}"
    );

    let reference = reference_single();
    assert!(
        reference.is_finite(),
        "the reference is finite: {reference}"
    );
    let relative = (f64::from(white_single) - reference).abs() / reference;
    assert!(
        relative <= 1e-5,
        "the single scatter is {white_single}, the reference {reference}"
    );

    // A zero metalness returns the dielectric arm unchanged, and a small
    // metalness keeps the same finite value scaled by its dielectric share.
    assert_eq!(unmixed, dielectric, "metalness zero returns the dielectric");
    for (index, value) in slightly_metal.iter().enumerate() {
        let expected = dielectric[index] * (1.0 - 0.001);
        assert!(
            (value - expected).abs() <= 1e-6 * expected.abs(),
            "the small metalness arm is {value} against {expected}"
        );
    }
    // The lit sample's metal arm is real; its small share moves the dielectric
    // value by far less than a per cent but must stay finite.
    for (index, value) in coloured_metal.iter().enumerate() {
        let relative = (value - dielectric[index]).abs() / dielectric[index].abs();
        assert!(
            relative <= 0.01,
            "the lit metal arm is {value} against {}",
            dielectric[index]
        );
    }
}
