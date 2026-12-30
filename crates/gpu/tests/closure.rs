//! CPU and GPU agreement of the general Principled closure stack.
//!
//! The probe builds a `PrincipledSample` in the real shader and compares the
//! closure summaries, layer weights and one lobe evaluation against the CPU
//! closure model for every Principled feature group.

use bytemuck::cast_slice;
use tandoor_core::closure::{
    FresnelModel, FresnelThinFilm, MicrofacetBsdf, MicrofacetKind, PrincipledClosure,
    PrincipledGeometry, PrincipledMaterial, SubsurfaceMethod,
};
use tandoor_gpu::{open_device, shader_source, skip_without_adapter};
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingType, BufferBindingType, BufferDescriptor, BufferUsages, CommandEncoderDescriptor,
    ComputePassDescriptor, ComputePipelineDescriptor, PipelineLayoutDescriptor, PollType,
    ShaderModuleDescriptor, ShaderSource, ShaderStages,
};

const PROBE: &str = r#"
@group(0) @binding(50) var<storage, read> probe_params: array<vec4f, 4>;

fn probe_principled_sample(mode: u32) -> PrincipledSample {
    var s: PrincipledSample;
    s.base = vec3f(0.6, 0.5, 0.4);
    s.metallic = 0.0;
    s.roughness = 0.4;
    s.specular_factor = 1.0;
    s.specular_tint = vec3f(1.0);
    s.emission_color = vec3f(0.0);
    s.emission_strength = 1.0;
    s.diffuse_roughness = 0.0;
    s.anisotropic = 0.0;
    s.anisotropic_rotation = 0.0;
    s.transmission_weight = 0.0;
    s.dispersion_scale = 0.0;
    s.dispersion_abbe = 50.0;
    s.thin_wall = false;
    s.subsurface_weight = 0.0;
    s.subsurface_radius = vec3f(1.0, 0.2, 0.1);
    s.subsurface_scale = 1.0;
    s.subsurface_anisotropy = 0.0;
    s.subsurface_ior = 1.4;
    s.subsurface_method = 0u;
    s.coat_weight = 0.0;
    s.coat_roughness = 0.03;
    s.coat_ior = 1.5;
    s.coat_tint = vec3f(1.0);
    s.sheen_weight = 0.0;
    s.sheen_roughness = 0.5;
    s.sheen_tint = vec3f(1.0);
    s.thin_film_thickness = 0.0;
    s.thin_film_ior = 1.33;
    s.normal_override = vec3f(0.0);
    s.coat_normal_override = vec3f(0.0);
    s.normal_valid = false;
    s.coat_normal_valid = false;
    if mode == 0u {
        s.sheen_weight = 0.7;
        s.sheen_roughness = 0.5;
        s.sheen_tint = vec3f(0.9, 0.8, 0.7);
        s.coat_weight = 0.6;
        s.coat_roughness = 0.15;
        s.coat_tint = vec3f(0.8, 0.9, 1.0);
        s.emission_color = vec3f(0.2, 0.1, 0.05);
        s.emission_strength = 2.0;
    } else if mode == 1u {
        s.diffuse_roughness = 0.7;
        s.anisotropic = 0.6;
        s.anisotropic_rotation = 0.25;
        s.specular_tint = vec3f(0.8, 0.9, 1.0);
        s.thin_film_thickness = 350.0;
        s.thin_film_ior = 1.4;
    } else if mode == 2u {
        s.base = vec3f(0.7, 0.8, 0.9);
        s.roughness = 0.2;
        s.transmission_weight = 0.8;
        s.thin_wall = true;
    } else if mode == 3u || mode == 8u {
        s.base = vec3f(0.7, 0.8, 0.9);
        s.roughness = 0.2;
        s.transmission_weight = 0.8;
        s.dispersion_scale = 0.5;
        s.dispersion_abbe = 20.0;
        s.thin_film_thickness = 300.0;
        s.thin_film_ior = 1.4;
    } else if mode == 4u {
        s.base = vec3f(0.9, 0.7, 0.2);
        s.metallic = 1.0;
        s.roughness = 0.3;
        s.specular_tint = vec3f(0.8, 0.9, 1.0);
    } else if mode == 5u {
        s.roughness = 0.25;
        s.specular_tint = vec3f(0.8, 0.9, 1.0);
        s.thin_film_thickness = 350.0;
        s.thin_film_ior = 1.4;
    } else if mode == 6u {
        s.base = vec3f(0.8, 0.7, 0.6);
        s.subsurface_weight = 0.8;
        s.thin_wall = true;
        s.subsurface_anisotropy = 0.4;
    } else if mode == 7u {
        s.base = vec3f(0.8, 0.7, 0.6);
        s.subsurface_weight = 0.8;
        s.subsurface_scale = 2.0;
        s.subsurface_anisotropy = 0.3;
    } else if mode == 9u {
        s.base = vec3f(0.9, 0.7, 0.2);
        s.metallic = 0.7;
        s.roughness = 0.3;
        s.specular_tint = vec3f(0.8, 0.9, 1.0);
        s.thin_film_thickness = 350.0;
        s.thin_film_ior = 1.4;
    }
    return s;
}

@compute @workgroup_size(1)
fn probe_closure() {
    let mode = u32(probe_params[0].x);
    let alpha = probe_params[0].y;
    let backfacing = probe_params[0].z > 0.5;
    var material: Material;
    material.alpha = vec4f(0.0, 0.0, 1.0, 1.5);
    let sample = probe_principled_sample(mode);
    let normal = vec3f(0.0, 0.0, 1.0);
    let view = normalize(vec3f(0.4, 0.2, 1.0));
    let tangent = vec3f(1.0, 0.0, 0.0);
    let closure = general_closure(
        material, sample, alpha, normal, normal, view, tangent, true, backfacing, true,
        probe_params[0].w, false,
    );
    let light_dir = normalize(vec3f(-0.3, 0.5, 1.0));
    var eval_sum = vec3f(0.0);
    for (var i = 0u; i < closure.layer_count; i = i + 1u) {
        eval_sum = eval_sum + lobe_eval(closure.layers[i], view, light_dir).eval;
    }
    out[0] = vec4f(f32(closure.layer_count), closure.total_sample_weight, closure.diffuse_albedo.x, closure.diffuse_albedo.y);
    out[1] = vec4f(closure.diffuse_albedo.z, closure.stack_weight.x, closure.stack_weight.y, closure.stack_weight.z);
    out[2] = vec4f(closure.transparent.x, closure.emission.x, closure.emission.y, closure.emission.z);
    out[3] = vec4f(closure.dielectric_weight, closure.dielectric_sample_weight, closure.metal_weight.x, closure.metal_sample_weight);
    out[4] = vec4f(closure.metal_f82_b.x, closure.metal_f82_b.y, closure.metal_f82_b.z, closure.transmission_ior);
    out[5] = vec4f(select(0.0, 1.0, closure.transmission_backfacing), closure.dispersion_inv_abbe,
        select(0.0, closure.layers[0].sample_weight, closure.layer_count > 0u),
        select(0.0, closure.layers[1].sample_weight, closure.layer_count > 1u));
    out[6] = vec4f(
        select(0.0, closure.layers[2].sample_weight, closure.layer_count > 2u),
        select(0.0, closure.layers[3].sample_weight, closure.layer_count > 3u),
        select(0.0, closure.layers[4].sample_weight, closure.layer_count > 4u),
        select(0.0, closure.layers[5].sample_weight, closure.layer_count > 5u));
    out[7] = vec4f(eval_sum, f32(closure.layer_count));
    var sampled = GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false);
    if closure.layer_count > 0u {
        sampled = lobe_sample(closure.layers[0], view, normal, vec3f(0.3, 0.6, 0.8));
    }
    out[8] = vec4f(sampled.wo, sampled.pdf);
    out[9] = vec4f(sampled.eval, select(1.0, sampled.eta, sampled.valid));
}

@compute @workgroup_size(1)
fn probe_facets() {
    let alpha = probe_params[0].xy;
    let glass = probe_params[0].z > 0.5;
    let view = probe_params[1].xyz;
    let light = probe_params[2].xyz;
    let normal = vec3f(0.0, 0.0, 1.0);
    let tangent = vec3f(1.0, 0.0, 0.0);
    let lobe = micro_make(normal, tangent, true, alpha.x, alpha.y, 1.5, glass, 1u);
    let value = micro_eval(lobe, view, light);
    let sampled = micro_sample(lobe, normal, view, probe_params[3].xyz);
    out[0] = vec4f(value.eval.x, value.pdf, sampled.eval.x, sampled.pdf);
    out[1] = vec4f(sampled.wo, 0.0);
    // The dielectric path that needs no lobe stack keeps its own terms.
    let alpha_sq = alpha.x * alpha.x;
    out[2] = vec4f(
        smith_g2(view.z, light.z, alpha_sq),
        smith_g1(view.z, alpha_sq),
        ggx_visible_pdf(normal, view, half_vector(view, light), sqrt(alpha.x)),
        0.0,
    );
}
"#;

/// The words that one probe reads: four vectors.
const PARAMS: usize = 16;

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

struct Probe {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    output: wgpu::Buffer,
    readback: wgpu::Buffer,
    params: wgpu::Buffer,
    table_buffer: wgpu::Buffer,
}

impl Probe {
    fn new(entry: &str) -> Option<Self> {
        let (_adapter, device, queue) = open_device(false).ok()?;
        let source = format!("{}{}", shader_source(true), PROBE);
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("closure probe"),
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
            label: Some("closure probe"),
            entries: &[
                storage_entry(4, false),
                storage_entry(50, true),
                storage_entry(51, true),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("closure probe"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("closure probe"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        });
        let bytes = 10 * 16;
        let output = device.create_buffer(&BufferDescriptor {
            label: Some("closure probe output"),
            size: bytes,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("closure probe readback"),
            size: bytes,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = device.create_buffer(&BufferDescriptor {
            label: Some("closure probe params"),
            size: PARAMS as u64 * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tables = tandoor_core::closure::closure_table_values();
        let table_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("closure probe tables"),
            size: std::mem::size_of_val(tables.as_slice()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&table_buffer, 0, cast_slice(&tables));
        Some(Self {
            device,
            queue,
            pipeline,
            layout,
            output,
            readback,
            params,
            table_buffer,
        })
    }

    fn run(&self, mode: u32, alpha: f32, backfacing: bool, wavelength: f32) -> [f32; 40] {
        let mut params = [0.0; PARAMS];
        params[..4].copy_from_slice(&[
            mode as f32,
            alpha,
            f32::from(u8::from(backfacing)),
            wavelength,
        ]);
        self.dispatch(&params)
    }

    fn dispatch(&self, params: &[f32; PARAMS]) -> [f32; 40] {
        self.queue.write_buffer(&self.params, 0, cast_slice(params));
        let bind_group = self.device.create_bind_group(&BindGroupDescriptor {
            label: Some("closure probe"),
            layout: &self.layout,
            entries: &[
                BindGroupEntry {
                    binding: 4,
                    resource: self.output.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 50,
                    resource: self.params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 51,
                    resource: self.table_buffer.as_entire_binding(),
                },
            ],
        });
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("closure probe"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("closure probe"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&self.output, 0, &self.readback, 0, 10 * 16);
        self.queue.submit(Some(encoder.finish()));
        let words = read_words(&self.device, &self.readback, 10 * 16);
        let mut out = [0.0_f32; 40];
        out.copy_from_slice(&words);
        out
    }
}

fn cpu_material(mode: u32) -> PrincipledMaterial {
    let mut m = PrincipledMaterial {
        base_color: [0.6, 0.5, 0.4],
        roughness: 0.4,
        ..PrincipledMaterial::default()
    };
    match mode {
        0 => {
            m.sheen_weight = 0.7;
            m.sheen_roughness = 0.5;
            m.sheen_tint = [0.9, 0.8, 0.7];
            m.coat_weight = 0.6;
            m.coat_roughness = 0.15;
            m.coat_tint = [0.8, 0.9, 1.0];
            m.emission_color = [0.2, 0.1, 0.05];
            m.emission_strength = 2.0;
        }
        1 => {
            m.diffuse_roughness = 0.7;
            m.anisotropic = 0.6;
            m.anisotropic_rotation = 0.25;
            m.specular_tint = [0.8, 0.9, 1.0];
            m.thin_film_thickness = 350.0;
            m.thin_film_ior = 1.4;
        }
        2 => {
            m.base_color = [0.7, 0.8, 0.9];
            m.roughness = 0.2;
            m.transmission_weight = 0.8;
            m.thin_wall = true;
        }
        3 | 8 => {
            m.base_color = [0.7, 0.8, 0.9];
            m.roughness = 0.2;
            m.transmission_weight = 0.8;
            m.dispersion_scale = 0.5;
            m.dispersion_abbe = 20.0;
            m.thin_film_thickness = 300.0;
            m.thin_film_ior = 1.4;
        }
        4 => {
            m.base_color = [0.9, 0.7, 0.2];
            m.metallic = 1.0;
            m.roughness = 0.3;
            m.specular_tint = [0.8, 0.9, 1.0];
        }
        5 => {
            m.roughness = 0.25;
            m.specular_tint = [0.8, 0.9, 1.0];
            m.thin_film_thickness = 350.0;
            m.thin_film_ior = 1.4;
        }
        6 => {
            m.base_color = [0.8, 0.7, 0.6];
            m.subsurface_weight = 0.8;
            m.thin_wall = true;
            m.subsurface_anisotropy = 0.4;
        }
        7 => {
            m.base_color = [0.8, 0.7, 0.6];
            m.subsurface_weight = 0.8;
            m.subsurface_scale = 2.0;
            m.subsurface_anisotropy = 0.3;
            m.subsurface_method = SubsurfaceMethod::RandomWalk;
        }
        9 => {
            m.base_color = [0.9, 0.7, 0.2];
            m.metallic = 0.7;
            m.roughness = 0.3;
            m.specular_tint = [0.8, 0.9, 1.0];
            m.thin_film_thickness = 350.0;
            m.thin_film_ior = 1.4;
        }
        _ => unreachable!(),
    }
    m
}

fn cpu_closure(
    mode: u32,
    alpha: f32,
    backfacing: bool,
    wavelength: Option<f32>,
) -> PrincipledClosure {
    let view = {
        let v = [0.4_f32, 0.2, 1.0];
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        [v[0] / len, v[1] / len, v[2] / len]
    };
    let geometry = PrincipledGeometry {
        normal: [0.0, 0.0, 1.0],
        geometric_normal: Some([0.0, 0.0, 1.0]),
        tangent: Some([1.0, 0.0, 0.0]),
        coat_normal: None,
        view,
        backfacing,
    };
    let mut material = cpu_material(mode);
    material.alpha = alpha;
    PrincipledClosure::evaluate_at_wavelength(&material, &geometry, true, wavelength)
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / len, v[1] / len, v[2] / len]
}

fn assert_close(label: &str, gpu: f32, cpu: f32) {
    let tolerance = 2.0e-4 * cpu.abs().max(1.0);
    assert!(
        (gpu - cpu).abs() <= tolerance,
        "{label}: GPU {gpu} differs from CPU {cpu}"
    );
}

#[test]
fn the_general_closure_matches_the_cpu_stack() {
    let Some(probe) = Probe::new("probe_closure") else {
        skip_without_adapter("no GPU adapter for the closure parity probe");
        return;
    };
    for (mode, alpha, backfacing) in [
        (0u32, 0.8f32, false),
        (1, 1.0, false),
        (2, 1.0, false),
        (3, 1.0, false),
        (4, 1.0, false),
        (5, 1.0, false),
        (6, 1.0, false),
        (7, 1.0, false),
        (8, 1.0, true),
        (9, 1.0, false),
    ] {
        let wavelength = if mode == 3 || mode == 8 { 0.65 } else { 0.0 };
        let out = probe.run(mode, alpha, backfacing, wavelength);
        assert!(out.iter().all(|v| v.is_finite()), "mode {mode}: {out:?}");
        let cpu = cpu_closure(
            mode,
            alpha,
            backfacing,
            (wavelength > 0.0).then_some(wavelength),
        );
        let label = format!("mode {mode}");
        assert_close(
            &format!("{label} layer count"),
            out[0],
            cpu.layers.len() as f32,
        );
        assert_close(
            &format!("{label} total weight"),
            out[1],
            cpu.total_sample_weight,
        );
        for c in 0..3 {
            assert_close(
                &format!("{label} diffuse {c}"),
                out[2 + c],
                cpu.diffuse_albedo[c],
            );
            assert_close(
                &format!("{label} stack {c}"),
                out[5 + c],
                cpu.stack_weight[c],
            );
            assert_close(
                &format!("{label} emission {c}"),
                out[9 + c],
                cpu.emission[c],
            );
        }
        assert_close(
            &format!("{label} transparent"),
            out[8],
            cpu.transparent_weight[0],
        );
        assert_close(
            &format!("{label} dielectric weight"),
            out[12],
            cpu.dielectric_weight,
        );
        assert_close(
            &format!("{label} dielectric sample"),
            out[13],
            cpu.dielectric_sample_weight,
        );
        assert_close(
            &format!("{label} metal weight"),
            out[14],
            cpu.metal_weight[0],
        );
        assert_close(
            &format!("{label} metal sample"),
            out[15],
            cpu.metal_sample_weight,
        );
        assert_close(&format!("{label} f82 b x"), out[16], cpu.metal_f82_b[0]);
        assert_close(&format!("{label} f82 b y"), out[17], cpu.metal_f82_b[1]);
        assert_close(&format!("{label} f82 b z"), out[18], cpu.metal_f82_b[2]);
        let expected_backfacing = cpu
            .transmission
            .as_ref()
            .map(|t| match t {
                tandoor_core::closure::TransmissionInfo::Closed(info) => info.backfacing,
                tandoor_core::closure::TransmissionInfo::ThinWall(_) => false,
            })
            .unwrap_or(false);
        assert_eq!(out[20] > 0.5, expected_backfacing, "{label} backfacing");
        let inv_abbe = cpu
            .transmission
            .as_ref()
            .map(|t| match t {
                tandoor_core::closure::TransmissionInfo::Closed(info) => info.dispersion_inv_abbe,
                tandoor_core::closure::TransmissionInfo::ThinWall(_) => 0.0,
            })
            .unwrap_or(0.0);
        assert_close(&format!("{label} inv abbe"), out[21], inv_abbe);
        let expected_ior = cpu
            .transmission
            .as_ref()
            .map(|t| match t {
                tandoor_core::closure::TransmissionInfo::Closed(info) => info.effective_ior,
                tandoor_core::closure::TransmissionInfo::ThinWall(_) => 0.0,
            })
            .unwrap_or(0.0);
        if mode == 3 || mode == 8 {
            assert_close(&format!("{label} effective ior"), out[19], expected_ior);
        }
        for layer in 0..6 {
            let expected = cpu
                .layers
                .get(layer)
                .map(|l| l.sample_weight)
                .unwrap_or(0.0);
            assert_close(
                &format!("{label} layer {layer} sample weight"),
                out[22 + layer],
                expected,
            );
        }
        let gpu_layers = out[31];
        assert_close(
            &format!("{label} layer count tail"),
            gpu_layers,
            cpu.layers.len() as f32,
        );
        if mode != 7 {
            let view = normalize([0.4_f32, 0.2, 1.0]);
            let light = normalize([-0.3_f32, 0.5, 1.0]);
            let expected = cpu.evaluate_layers(view, light, [0.0, 0.0, 1.0]);
            for c in 0..3 {
                assert_close(&format!("{label} layer eval {c}"), out[28 + c], expected[c]);
            }
            let sample = cpu.layers[0]
                .sample(view, [0.0, 0.0, 1.0], [0.3, 0.6, 0.8])
                .expect("the first layer samples this direction");
            for c in 0..3 {
                assert_close(&format!("{label} sample wo {c}"), out[32 + c], sample.wo[c]);
                assert_close(
                    &format!("{label} sample eval {c}"),
                    out[36 + c],
                    sample.eval[c],
                );
            }
            assert_close(&format!("{label} sample pdf"), out[35], sample.pdf);
            assert_close(&format!("{label} sample eta"), out[39], sample.eta);
        }
    }
}

/// The shader's microfacet lobes against the core crate's, whose masking the
/// core tests take from the facets themselves. The limit is relative and tight
/// enough to show an error of five parts in a hundred in one direction's term.
#[test]
fn the_facet_masking_matches_the_cpu() {
    let Some(probe) = Probe::new("probe_facets") else {
        skip_without_adapter("no GPU adapter for the facet probe");
        return;
    };
    let assert_same = |label: &str, gpu: f32, cpu: f32| {
        assert!(
            (gpu / cpu - 1.0).abs() < 1e-3,
            "{label}: GPU {gpu} against CPU {cpu}"
        );
    };
    let normal = [0.0, 0.0, 1.0];
    let view = normalize([0.7, 0.5, 0.4]);
    let lights = [[-0.3, 0.6, 0.35], [-0.8, -0.3, 0.6], [-0.85, -0.2, -0.45]].map(normalize);
    for alpha in [[0.3, 0.3], [0.8, 0.8], [0.25, 0.7], [1.0, 0.4]] {
        for glass in [false, true] {
            let kind = if glass {
                MicrofacetKind::Glass
            } else {
                MicrofacetKind::Reflective
            };
            let fresnel = FresnelModel::Dielectric {
                thin_film: FresnelThinFilm::default(),
            };
            let tangent = Some([1.0, 0.0, 0.0]);
            let cpu = MicrofacetBsdf::new(normal, tangent, alpha[0], alpha[1], 1.5, kind, fresnel);
            for (light, rand) in lights.into_iter().zip([0.02, 0.01, 0.9]) {
                if light[2] < 0.0 && !glass {
                    continue;
                }
                let label = format!("alpha {alpha:?} glass {glass} toward {light:?}");
                let rand = [0.3, 0.6, rand];
                let mut params = [0.0; PARAMS];
                params[..3].copy_from_slice(&[alpha[0], alpha[1], f32::from(u8::from(glass))]);
                params[4..7].copy_from_slice(&view);
                params[8..11].copy_from_slice(&light);
                params[12..15].copy_from_slice(&rand);
                let out = probe.dispatch(&params);

                let (eval, pdf) = cpu.eval(view, light);
                assert!(pdf > 0.0, "{label}: the lobe gives this pair no light");
                assert_same(&format!("{label} eval"), out[0], eval[0]);
                assert_same(&format!("{label} density"), out[1], pdf);
                let sample = cpu.sample(normal, view, rand).expect("a sample");
                assert_same(&format!("{label} sample eval"), out[2], sample.eval[0]);
                assert_same(&format!("{label} sample density"), out[3], sample.pdf);
                for axis in 0..3 {
                    assert_close(
                        &format!("{label} sample {axis}"),
                        out[4 + axis],
                        sample.wo[axis],
                    );
                }
                if alpha[0] == alpha[1] && !glass {
                    // The Fresnel share is the density's own factor in glass
                    // alone, so a mirror's density has none.
                    assert_same(&format!("{label} plain density"), out[10], pdf);
                    let share = MicrofacetBsdf {
                        fresnel: FresnelModel::None,
                        ..cpu
                    };
                    let (whole, density) = share.eval(view, light);
                    let label = format!("{label} plain masking");
                    assert_same(&label, out[8] / out[9], whole[0] / density);
                }
            }
        }
    }
}
