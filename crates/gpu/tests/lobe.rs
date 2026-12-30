//! The grazing specular estimator at the roughness clamp.
//!
//! The GGX peak at the clamp is narrower than one f32 step of the half vector's
//! cosine: a half vector whose cosine is one step below one changes the
//! distribution by roughly ten orders of magnitude. The estimator's weight must cancel that value, so
//! the lobe and the sampling density have to use the same half vector. This
//! test compiles the real shader's functions, samples a half vector one step
//! off the normal, and checks that the contribution stays bounded; rebuilding
//! the half from the reflected direction instead scales it by many orders.

mod common;

use bytemuck::cast_slice;
use tandoor_gpu::{open_device, shader_source, skip_without_adapter};
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingType, BufferBindingType, BufferDescriptor, BufferUsages, CommandEncoderDescriptor,
    ComputePassDescriptor, ComputePipelineDescriptor, PipelineLayoutDescriptor, PollType,
    ShaderModuleDescriptor, ShaderSource, ShaderStages,
};

/// The grazing view cosine and the roughness clamp from the failing pair.
const N_DOT_V: f32 = 9.128778e-5;
const ROUGHNESS: f32 = 1e-3;

/// The sampled half's cosine: the largest f32 below one.
const N_DOT_H: f32 = f32::from_bits(0x3f7f_ffff);

/// The probe entry appended to the real shader source.
///
/// The values come from a buffer, not literals: a constant expression is folded
/// at compile time and can hide the runtime evaluation this test exercises.
const PROBE: &str = r#"
@group(0) @binding(50) var<storage, read> probe_params: vec4f;

@compute @workgroup_size(1)
fn probe_lobe() {
    let normal = vec3f(0.0, 1.0, 0.0);
    let n_dot_v = probe_params.x;
    let n_dot_h = probe_params.y;
    let roughness = probe_params.z;
    let view = normalize(vec3f(-sqrt(1.0 - n_dot_v * n_dot_v), n_dot_v, 0.0));
    // The sampled half tilts across the view's tangential direction, so the
    // reflection still leaves the surface.
    let half = vec3f(0.0, n_dot_h, sqrt(max(1.0 - n_dot_h * n_dot_h, 0.0)));
    let direction = normalize(2.0 * dot(view, half) * half - view);
    let cosine = dot(normal, direction);
    let pdf_ggx = ggx_visible_pdf(normal, view, half, roughness);
    let pdf_cos = cosine / PI;
    let pdf = 0.5 * pdf_cos + 0.5 * pdf_ggx;
    let rebuilt = half_vector(direction, view);
    var material: Material;
    // The failing sample is a black dielectric: specular factor one, IOR 1.5,
    // base colour and metalness zero.
    material.alpha = vec4f(0.0, 0.0, 0.0, 1.5);
    material.buckets = vec4u(0u, 0u, bitcast<u32>(1.0), 0u);
    let surface = MaterialSample(vec3f(0.0), 0.0, roughness, 1.0);
    let closure = principled_closure(material, surface, dot(normal, view), true);
    let exact = specular_lobe(closure, normal, direction, view, half);
    // One representable step above the sampled half's cosine: the lobe that a
    // rebuilt half produced when its rounding landed on the normal.
    let mismatched = specular_lobe(
        closure,
        normal,
        direction,
        view,
        vec3f(0.0, 1.0, 0.0),
    );
    let weight = cosine / pdf;
    out[0] = vec4f(exact.x * weight, mismatched.x * weight, cosine, pdf);
    out[1] = vec4f(n_dot_h, dot(normal, rebuilt), pdf_ggx, roughness);
}

// The densities at a normal's own direction, for a half vector whose length
// rounded to the given value.
@compute @workgroup_size(1)
fn probe_peak() {
    let normal = normalize(probe_params.xyz);
    let half = normal * probe_params.w;
    let roughness = 1e-3;
    let alpha_sq = 1e-12;
    out[0] = vec4f(
        ggx_visible_pdf(normal, normal, half, roughness),
        ggx_specular_geometry(normal, normal, normal, half, roughness),
        ggx_facets(alpha_sq, normal, half, 1.0, 1.0).distribution,
        0.0,
    );
}
"#;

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

/// Run one probe entry of the shader for each set of parameters.
fn run_probe(entry: &str, runs: &[[f32; 4]]) -> Option<Vec<Vec<f32>>> {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter(format!("no GPU adapter for {entry}"));
        return None;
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
        entries: &[
            storage_entry(4, false),
            storage_entry(50, true),
            storage_entry(51, true),
        ],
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
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    });

    let bytes = 2 * 16;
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
    let tables = tandoor_core::closure::closure_table_values();
    let table_buffer = device.create_buffer(&BufferDescriptor {
        label: Some("lobe probe closure tables"),
        size: std::mem::size_of_val(tables.as_slice()) as u64,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&table_buffer, 0, bytemuck::cast_slice(&tables));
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
            BindGroupEntry {
                binding: 51,
                resource: table_buffer.as_entire_binding(),
            },
        ],
    });

    let results = runs
        .iter()
        .map(|run| {
            queue.write_buffer(&params, 0, cast_slice(run));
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

            read_words(&device, &readback, bytes)
        })
        .collect();
    Some(results)
}

#[test]
fn the_grazing_estimator_cancels_the_lobe_at_the_sampled_half() {
    let runs = [[N_DOT_V, N_DOT_H, ROUGHNESS, 0.0]];
    let Some(results) = run_probe("probe_lobe", &runs) else {
        return;
    };
    let words = &results[0];
    let exact = words[0];
    let rebuilt = words[1];
    let cosine = words[2];
    let pdf = words[3];
    let sampled_half = words[4];
    let rebuilt_half = words[5];
    let pdf_ggx = words[6];
    assert!(
        words.iter().all(|value| value.is_finite()),
        "the probe produced a non-finite value: {words:?}"
    );
    assert!(cosine > 0.0, "the reflected direction leaves the surface");
    assert!(pdf > 0.0 && pdf_ggx > 0.0, "the densities are positive");
    assert_eq!(sampled_half, N_DOT_H, "the sampled half is passed through");
    // A device may round the normalised half a few steps from unit length.
    assert!(
        (rebuilt_half - N_DOT_H).abs() <= 4.0 * f32::EPSILON,
        "the rebuilt half's cosine is {rebuilt_half}"
    );

    // The sampled half's lobe and density cancel to the Fresnel-weighted
    // masking ratio, which is at most about one, plus the small multiple term.
    assert!(
        exact > 0.0 && exact <= 4.0,
        "the contribution at the sampled half is {exact}"
    );
    // One representable step in the half, with the density still measured at
    // the sampled half, changes the lobe by orders of magnitude. The mismatch
    // must show as a huge contribution; the estimator must not let it happen.
    assert!(
        rebuilt > 1.0e3 * exact,
        "the mismatched half's contribution is {rebuilt} against {exact}"
    );
}

/// A device may round a normalised vector a few steps short of unit length. A
/// smooth surface keeps its whole peak then: with the peak lost, the cosine arm
/// of the mixture takes a share of the light that the lobe then does not carry.
#[test]
fn a_half_vector_that_rounds_short_keeps_the_peak() {
    let normals = [[0.0, 1.0, 0.0], [0.3, 0.8, 0.52], [-0.7, 0.1, 0.4]];
    let runs: Vec<[f32; 4]> = normals
        .iter()
        .flat_map(|&[x, y, z]| {
            (0..=4).map(move |steps| [x, y, z, 1.0 - steps as f32 * f32::EPSILON / 2.0])
        })
        .collect();
    let Some(results) = run_probe("probe_peak", &runs) else {
        return;
    };
    // One over pi alpha squared, and a quarter of it for the two densities.
    let peak = 1.0 / (std::f32::consts::PI * 1e-12);
    for (run, words) in runs.iter().zip(&results) {
        for (name, value, expected) in [
            ("the sampling density", words[0], 0.25 * peak),
            ("the lobe", words[1], 0.25 * peak),
            ("the facets", words[2], peak),
        ] {
            assert!(
                (value / expected - 1.0).abs() < 0.05,
                "{name} at {run:?} is {value} against {expected}"
            );
        }
    }
}

/// Each case is one glass lobe: its model, its film thickness, its index of
/// refraction and the cosine of the view at the facet.
const GLASS_PROBE: &str = r#"
@group(0) @binding(50) var<storage, read> probe_glass: array<vec4f>;

@compute @workgroup_size(1)
fn probe_case(@builtin(global_invocation_id) id: vec3u) {
    let glass = probe_glass[id.x];
    let up = vec3f(0.0, 0.0, 1.0);
    var bsdf = micro_make(up, vec3f(0.0), false, 0.04, 0.04, glass.z, true, u32(glass.x));
    bsdf.film_thickness = glass.y;
    bsdf.film_ior = 1.4;
    bsdf.f0 = vec3f(0.04);
    bsdf.tint_trans = vec3f(1.0);
    let fresnel = micro_fresnel(bsdf, glass.w);
    out[id.x] = vec4f(
        fresnel.cos_t,
        f32(fresnel.has_cos_t),
        fresnel.coeff.transmittance.x,
        fresnel.coeff.reflectance.x,
    );
}
"#;

/// Every glass lobe bends light along Snell's law, whatever decides how much of
/// it passes, and passes none beyond the angle of total reflection.
#[test]
fn every_glass_lobe_refracts_along_snells_law() {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the glass lobes");
        return;
    };
    let mut cases: Vec<[f32; 4]> = Vec::new();
    for model in [0.0, 1.0, 2.0] {
        for film in [0.0, 350.0] {
            for (ior, cosine) in [(1.5, 0.6), (1.5, 0.95), (0.72, 0.9), (0.72, 0.3)] {
                cases.push([model, film, ior, cosine]);
            }
        }
    }
    let tables = tandoor_core::closure::closure_table_values();
    let inputs: [(u32, &[u8]); 2] = [(50, cast_slice(&cases)), (51, cast_slice(&tables))];
    let found: Vec<[f32; 4]> =
        common::run_probe(&device, &queue, GLASS_PROBE, &inputs, cases.len());
    for (case, [cos_t, has_cos_t, passes, reflects]) in cases.iter().zip(found) {
        let [_, _, ior, cosine] = *case;
        let squared = 1.0 - (1.0 - cosine * cosine) / (ior * ior);
        assert_eq!(has_cos_t > 0.0, squared > 0.0, "{case:?}");
        assert!(reflects > 0.0, "{case:?}: {reflects}");
        if squared > 0.0 {
            assert!((cos_t + squared.sqrt()).abs() < 1e-4, "{case:?}: {cos_t}");
            assert!(passes > 0.0, "{case:?}: {passes}");
        } else {
            assert!(passes.abs() < 1e-4, "{case:?}: {passes}");
        }
    }
}
