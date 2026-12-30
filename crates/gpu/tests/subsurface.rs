//! Closed subsurface transport on the GPU across a closed box.
//!
//! The probe calls the real shader random-walk and Burley disk closures with
//! a small cube mesh and compares the sampled exit energy and position with
//! the CPU formulas and a classic Monte Carlo reference.

use bytemuck::{Pod, Zeroable, cast_slice};
use std::collections::BTreeMap;
use tandoor_core::bake::{
    BakeDescription, Light, LightGroup, LightKind, LightMode, Page, Settings,
};
use tandoor_core::closure::subsurface::{
    bssrdf_pdf, bssrdf_sample, disk_eval, random_walk_coefficients, random_walk_remap_scalar,
    random_walk_remap_van_de_hulst, sample_phase_henyey_greenstein, sample_volume_channel,
};
use tandoor_core::closure::{
    Color, SubsurfaceMethod, dispersion_throughput_weight, sample_wavelength, wavelength_to_rgb_d65,
};
use tandoor_core::raster::rasterise;
use tandoor_core::scene::{AlphaMode, Material, Mesh, Scene};
use tandoor_gpu::{
    TraceInputs, open_device, open_ray_query_device, shader_source, skip_without_adapter,
    trace_page,
};
use wgpu::{
    BindGroupDescriptor, BindGroupEntry, BindGroupLayoutDescriptor, BindGroupLayoutEntry,
    BindingType, BufferBindingType, BufferDescriptor, BufferUsages, CommandEncoderDescriptor,
    ComputePassDescriptor, ComputePipelineDescriptor, PipelineLayoutDescriptor, PollType,
    ShaderModuleDescriptor, ShaderSource, ShaderStages,
};

const PROBE: &str = r#"
@group(0) @binding(50) var<storage, read> probe_params: array<vec4f>;

@compute @workgroup_size(1)
fn probe_subsurface() {
    let mode = u32(probe_params[0].x);
    let sample_count = u32(probe_params[0].y);
    let seed = bitcast<u32>(probe_params[0].z);
    let albedo = probe_params[1].xyz;
    let anisotropy = probe_params[1].w;
    let radius = probe_params[2].xyz;
    let ior = probe_params[2].w;
    let entry_alpha = probe_params[3].y;
    let scale = probe_params[3].w;
    let entry_point = probe_params[4].xyz;
    let normal = probe_params[5].xyz;
    var valid_count = 0.0;
    var sum_throughput = vec3f(0.0);
    var sum_point = vec3f(0.0);
    var sum_normal = vec3f(0.0);
    for (var index = 0u; index < sample_count; index = index + 1u) {
        let rng_pixel = seed;
        let sample = index * 7919u + 17u;
        let rng_index = blue_noise_index(
            rng_pixel,
            sample,
            blue_noise_sequence_length(sample_count),
        );
        let rng = PathRng(rng_pixel, sample, rng_index, 2u * PRNG_BOUNCE_NUM);
        var exit_state: GSubsurfaceExit;
        if mode == 1u {
            exit_state = gsubsurface_disk(
                entry_point,
                normal,
                false,
                0u,
                radius,
                albedo * scale,
                rng,
            );
        } else {
            let entry = gsubsurface_entry_bounce(
                normal,
                normal,
                ior,
                entry_alpha,
                mode,
                path_rng_2d(rng.index, rng.offset + PRNG_SUBSURFACE_BSDF),
            );
            if !entry.valid || dot(normal, entry.direction) >= 0.0 {
                exit_state = ginvalid_exit(vec3f(0.0));
            } else {
                exit_state = gsubsurface_random_walk(
                    entry_point,
                    entry.direction,
                    0u,
                    0u,
                    normal,
                    false,
                    albedo,
                    radius,
                    anisotropy,
                    mode,
                    albedo * scale,
                    rng,
                );
            }
        }
        if exit_state.valid {
            valid_count = valid_count + 1.0;
            sum_throughput = sum_throughput + exit_state.throughput;
            sum_point = sum_point + exit_state.point;
            sum_normal = sum_normal + exit_state.normal;
        }
    }
    let divisor = max(valid_count, 1.0);
    out[0] = vec4f(valid_count, sum_throughput / divisor);
    out[1] = vec4f(sum_point / divisor, f32(sample_count));
    out[2] = vec4f(sum_normal / divisor, 0.0);
    let vdh = grandom_walk_remap_van_de_hulst(albedo.x, radius.x, anisotropy);
    let scalar = grandom_walk_remap_scalar(albedo.x, radius.x, anisotropy);
    out[3] = vec4f(vdh.x, vdh.y, scalar.x, scalar.y);
    let sampled = bssrdf_sample(radius, 0.37);
    let pdf = bssrdf_pdf_vec(radius, 0.3);
    out[4] = vec4f(sampled.x, sampled.y, pdf.x, pdf.y);
    let wavelength = gsample_wavelength(0.37);
    let rgb = gwavelength_to_rgb_d65(wavelength.wavelength);
    let dispersion = gdispersion_weight(wavelength.wavelength, wavelength.probability);
    out[5] = vec4f(wavelength.wavelength, wavelength.probability, rgb.x, rgb.y);
    out[6] = vec4f(rgb.z, dispersion.x, dispersion.y, dispersion.z);
    out[7] = vec4f(
        bssrdf_disk_eval(vec3f(0.3, 0.05, 0.12), 0.4, 0.7),
        bssrdf_disk_eval(vec3f(0.3, 0.05, 0.12), 0.0, 0.7).x,
    );
}
"#;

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

fn vertex(p: [f32; 3], n: [f32; 3]) -> ([f32; 4], [f32; 4]) {
    ([p[0], p[1], p[2], 0.0], [n[0], n[1], n[2], 0.0])
}

fn triangle(a: [f32; 3], b: [f32; 3], c: [f32; 3], n: [f32; 3]) -> GpuTriangle {
    let (p0, n0) = vertex(a, n);
    let (p1, n1) = vertex(b, n);
    let (p2, n2) = vertex(c, n);
    GpuTriangle {
        p0,
        p1,
        p2,
        n0,
        n1,
        n2,
        uv0: [0.0; 4],
        uv1: [0.0; 4],
        uv2: [0.0; 4],
        info: [0, 0, 0, 0],
    }
}

fn cube_triangles() -> Vec<GpuTriangle> {
    // The top face comes first, with its first triangle covering (0.2, -0.3).
    vec![
        triangle(
            [-1.0, -1.0, 1.0],
            [1.0, -1.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 0.0, 1.0],
        ),
        triangle(
            [-1.0, -1.0, 1.0],
            [1.0, 1.0, 1.0],
            [-1.0, 1.0, 1.0],
            [0.0, 0.0, 1.0],
        ),
        triangle(
            [-1.0, -1.0, -1.0],
            [1.0, 1.0, -1.0],
            [1.0, -1.0, -1.0],
            [0.0, 0.0, -1.0],
        ),
        triangle(
            [-1.0, -1.0, -1.0],
            [-1.0, 1.0, -1.0],
            [1.0, 1.0, -1.0],
            [0.0, 0.0, -1.0],
        ),
        triangle(
            [-1.0, 1.0, -1.0],
            [-1.0, 1.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 0.0],
        ),
        triangle(
            [-1.0, 1.0, -1.0],
            [1.0, 1.0, 1.0],
            [1.0, 1.0, -1.0],
            [0.0, 1.0, 0.0],
        ),
        triangle(
            [-1.0, -1.0, -1.0],
            [1.0, -1.0, -1.0],
            [1.0, -1.0, 1.0],
            [0.0, -1.0, 0.0],
        ),
        triangle(
            [-1.0, -1.0, -1.0],
            [1.0, -1.0, 1.0],
            [-1.0, -1.0, 1.0],
            [0.0, -1.0, 0.0],
        ),
        triangle(
            [1.0, -1.0, -1.0],
            [1.0, 1.0, -1.0],
            [1.0, 1.0, 1.0],
            [1.0, 0.0, 0.0],
        ),
        triangle(
            [1.0, -1.0, -1.0],
            [1.0, 1.0, 1.0],
            [1.0, -1.0, 1.0],
            [1.0, 0.0, 0.0],
        ),
        triangle(
            [-1.0, -1.0, -1.0],
            [-1.0, -1.0, 1.0],
            [-1.0, 1.0, 1.0],
            [-1.0, 0.0, 0.0],
        ),
        triangle(
            [-1.0, -1.0, -1.0],
            [-1.0, 1.0, 1.0],
            [-1.0, 1.0, -1.0],
            [-1.0, 0.0, 0.0],
        ),
    ]
}

fn cube_bvh(triangle_count: u32) -> Vec<u32> {
    let mut bvh = Vec::with_capacity(1 + 8 + triangle_count as usize);
    bvh.push(1); // one node
    let min = [-1.0_f32, -1.0, -1.0];
    let max = [1.0_f32, 1.0, 1.0];
    for value in min {
        bvh.push(value.to_bits());
    }
    bvh.push(0x8000_0000); // leaf, first triangle 0
    for value in max {
        bvh.push(value.to_bits());
    }
    bvh.push(triangle_count);
    for index in 0..triangle_count {
        bvh.push(index);
    }
    bvh
}

fn read_words(device: &wgpu::Device, buffer: &wgpu::Buffer, bytes: u64) -> Vec<f32> {
    let slice = buffer.slice(..bytes);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device
        .poll(PollType::wait_indefinitely())
        .expect("the subsurface probe readback did not finish");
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
    triangles: wgpu::Buffer,
    bvh: wgpu::Buffer,
    output: wgpu::Buffer,
    readback: wgpu::Buffer,
    params: wgpu::Buffer,
    tables: wgpu::Buffer,
}

impl Probe {
    fn new() -> Option<Self> {
        let (_adapter, device, queue) = open_device(false).ok()?;
        let source = format!("{}{}", shader_source(true), PROBE);
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("subsurface probe"),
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
            label: Some("subsurface probe"),
            entries: &[
                storage_entry(1, true),
                storage_entry(4, false),
                storage_entry(7, true),
                storage_entry(50, true),
                storage_entry(51, true),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("subsurface probe"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("subsurface probe"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("probe_subsurface"),
            compilation_options: Default::default(),
            cache: None,
        });
        let triangles = cube_triangles();
        let triangles_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("subsurface probe triangles"),
            size: std::mem::size_of_val(triangles.as_slice()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&triangles_buffer, 0, cast_slice(&triangles));
        let bvh_data = cube_bvh(triangles.len() as u32);
        let bvh = device.create_buffer(&BufferDescriptor {
            label: Some("subsurface probe bvh"),
            size: std::mem::size_of_val(bvh_data.as_slice()) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&bvh, 0, cast_slice(&bvh_data));
        let output_bytes = 8 * 16;
        let output = device.create_buffer(&BufferDescriptor {
            label: Some("subsurface probe output"),
            size: output_bytes,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("subsurface probe readback"),
            size: output_bytes,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let params = device.create_buffer(&BufferDescriptor {
            label: Some("subsurface probe params"),
            size: 8 * 16,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let tables = tandoor_core::closure::closure_table_values();
        let table_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("subsurface probe tables"),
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
            triangles: triangles_buffer,
            bvh,
            output,
            readback,
            params,
            tables: table_buffer,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        &self,
        mode: u32,
        samples: u32,
        seed: u32,
        albedo: [f32; 3],
        anisotropy: f32,
        radius: [f32; 3],
        ior: f32,
        entry_alpha: f32,
        scale: f32,
    ) -> [f32; 32] {
        let mut values = [0.0_f32; 32];
        values[0] = mode as f32;
        values[1] = samples as f32;
        values[2] = f32::from_bits(seed);
        values[4] = albedo[0];
        values[5] = albedo[1];
        values[6] = albedo[2];
        values[7] = anisotropy;
        values[8] = radius[0];
        values[9] = radius[1];
        values[10] = radius[2];
        values[11] = ior;
        values[13] = entry_alpha;
        values[15] = scale;
        values[16] = 0.2;
        values[17] = -0.3;
        values[18] = 1.0;
        values[20] = 0.0;
        values[21] = 0.0;
        values[22] = 1.0;
        self.queue
            .write_buffer(&self.params, 0, cast_slice(&values));
        let bind_group = self.device.create_bind_group(&BindGroupDescriptor {
            label: Some("subsurface probe"),
            layout: &self.layout,
            entries: &[
                BindGroupEntry {
                    binding: 1,
                    resource: self.triangles.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 4,
                    resource: self.output.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 7,
                    resource: self.bvh.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 50,
                    resource: self.params.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 51,
                    resource: self.tables.as_entire_binding(),
                },
            ],
        });
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("subsurface probe"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("subsurface probe"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&self.output, 0, &self.readback, 0, 8 * 16);
        self.queue.submit(Some(encoder.finish()));
        let words = read_words(&self.device, &self.readback, 8 * 16);
        let mut out = [0.0_f32; 32];
        out.copy_from_slice(&words);
        out
    }
}

/// Ray-box exit for the CPU classic random-walk reference.
fn box_exit(origin: [f32; 3], direction: [f32; 3]) -> Option<(f32, [f32; 3])> {
    let mut best_t = f32::INFINITY;
    let mut best_normal = [0.0_f32; 3];
    for axis in 0..3 {
        if direction[axis].abs() < 1.0e-12 {
            continue;
        }
        let boundary = if direction[axis] > 0.0 { 1.0 } else { -1.0 };
        let t = (boundary - origin[axis]) / direction[axis];
        if t > 1.0e-6 && t < best_t {
            best_t = t;
            best_normal = [0.0; 3];
            best_normal[axis] = boundary;
        }
    }
    if best_t.is_finite() {
        Some((best_t, best_normal))
    } else {
        None
    }
}

struct RunStats {
    energy: [f32; 3],
    mean_point: [f32; 3],
    mean_normal: [f32; 3],
    valid_share: f32,
}

fn classic_reference(
    method: SubsurfaceMethod,
    anisotropy: f32,
    albedo: [f32; 3],
    radius: [f32; 3],
    samples: u32,
) -> RunStats {
    let mut rng = 0xabcdef01_u32;
    let mut next = || {
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (rng as f32) / (u32::MAX as f32)
    };
    let mut sum_throughput = [0.0_f64; 3];
    let mut sum_point = [0.0_f64; 3];
    let mut sum_normal = [0.0_f64; 3];
    let mut valid = 0u32;
    let entry_point = [0.2_f32, -0.3, 1.0];
    let normal = [0.0_f32, 0.0, 1.0];
    let view = normal;
    let ior = 1.4_f32;
    let alpha = 0.25_f32;
    let entry = if method == SubsurfaceMethod::Burley {
        unreachable!()
    } else {
        tandoor_core::closure::subsurface::subsurface_entry_bounce(
            normal,
            view,
            ior,
            alpha,
            method,
            [next(), next()],
        )
    };
    let Some(direction) = entry else {
        return RunStats {
            energy: [0.0; 3],
            mean_point: [0.0; 3],
            mean_normal: [0.0; 3],
            valid_share: 0.0,
        };
    };
    if direction[2] >= 0.0 {
        return RunStats {
            energy: [0.0; 3],
            mean_point: [0.0; 3],
            mean_normal: [0.0; 3],
            valid_share: 0.0,
        };
    }
    for _ in 0..samples {
        let mut origin = entry_point;
        let mut dir = direction;
        let medium = random_walk_coefficients(albedo, radius, anisotropy, method, albedo);
        let mut throughput = medium.throughput;
        let alpha_max = medium.alpha[0].max(medium.alpha[1].max(medium.alpha[2]));
        let diffusion_length =
            tandoor_core::closure::subsurface::diffusion_length_dwivedi(alpha_max);
        let phase_log = ((diffusion_length + 1.0) / (diffusion_length - 1.0)).ln();
        let guided_fraction_org = 1.0 - (0.5_f32.max(anisotropy.abs().powf(0.125)));
        let sigma_s_star: Color = std::array::from_fn(|c| medium.sigma_s[c] * (1.0 - anisotropy));
        let sigma_t_star: Color =
            std::array::from_fn(|c| medium.sigma_t[c] - medium.sigma_s[c] + sigma_s_star[c]);
        let min_sigma_t = medium.sigma_t[0]
            .min(medium.sigma_t[1])
            .min(medium.sigma_t[2]);
        let mut exited = None;
        for bounce in 0..256 {
            let similarity = bounce > 9;
            let g = if similarity { 0.0 } else { anisotropy };
            let _ = similarity;
            let guided_fraction = if similarity {
                0.75
            } else {
                guided_fraction_org
            };
            let sigma_t = if similarity {
                sigma_t_star
            } else {
                medium.sigma_t
            };
            let sigma_s = if similarity {
                sigma_s_star
            } else {
                medium.sigma_s
            };
            let (channel, channel_pdf) = sample_volume_channel(medium.alpha, throughput, next());
            let sample_sigma_t = sigma_t[channel];
            let rand_t = next().clamp(1.0e-6, 1.0 - 1.0e-6);
            let t_sample = -(1.0 - rand_t).ln() / sample_sigma_t.max(1.0e-12);
            if bounce > 0 {
                // Guided sampling is unbiased; the CPU reference uses classic
                // sampling, so draw the same number of variates for the phase
                // and apply the similarity switch after the cutoff.
                let _guided = next() < guided_fraction;
                let _ = next();
            }
            let phase_rand = [next(), next()];
            let (new_direction, _pdf) = sample_phase_henyey_greenstein(dir, g, phase_rand);
            let trace_max = if bounce == 0 {
                t_sample.max(10.0 / min_sigma_t.max(1.0e-12))
            } else {
                t_sample
            };
            let hit = box_exit(origin, dir);
            let mut exit_hit = None;
            let mut hit_surface = false;
            if let Some((t_hit, normal_hit)) = hit
                && t_hit <= trace_max
                && t_hit < t_sample
            {
                hit_surface = true;
                exit_hit = Some((t_hit, normal_hit));
            }
            let t = exit_hit.map(|hit| hit.0).unwrap_or(t_sample);
            origin = [
                origin[0] + dir[0] * t,
                origin[1] + dir[1] * t,
                origin[2] + dir[2] * t,
            ];
            let transmittance: [f32; 3] = std::array::from_fn(|c| (-sigma_t[c] * t).exp());
            let pdf: [f32; 3] = std::array::from_fn(|c| {
                if hit_surface {
                    transmittance[c]
                } else {
                    sigma_s[c] * transmittance[c]
                }
            });
            let denominator: f32 = (0..3).map(|c| channel_pdf[c] * pdf[c]).sum();
            let numerator: [f32; 3] = std::array::from_fn(|c| {
                if hit_surface {
                    transmittance[c]
                } else {
                    sigma_s[c] * transmittance[c]
                }
            });
            for c in 0..3 {
                throughput[c] *= numerator[c] / denominator.max(1.0e-20);
            }
            if let Some((_, normal_hit)) = exit_hit {
                exited = Some(normal_hit);
                break;
            }
            if throughput[0].max(throughput[1].max(throughput[2])) < 1.0e-6 {
                break;
            }
            dir = new_direction;
            let _ = phase_log;
        }
        if let Some(normal_hit) = exited {
            valid += 1;
            for c in 0..3 {
                sum_throughput[c] += f64::from(throughput[c]);
                sum_point[c] += f64::from(origin[c]);
                sum_normal[c] += f64::from(normal_hit[c]);
            }
        }
    }
    let divisor = f64::from(valid.max(1));
    RunStats {
        energy: std::array::from_fn(|c| (sum_throughput[c] / divisor) as f32),
        mean_point: std::array::from_fn(|c| (sum_point[c] / divisor) as f32),
        mean_normal: std::array::from_fn(|c| (sum_normal[c] / divisor) as f32),
        valid_share: valid as f32 / samples as f32,
    }
}

#[test]
fn closed_subsurface_transport_crosses_the_box_and_matches_the_cpu_formulas() {
    let Some(probe) = Probe::new() else {
        skip_without_adapter("no GPU adapter for the subsurface probe");
        return;
    };
    let albedo = [1.0_f32; 3];
    let radius = [0.2_f32; 3];
    let anisotropy = 0.0_f32;
    let out = probe.run(
        0,
        512,
        0x1234_5678,
        albedo,
        anisotropy,
        radius,
        1.4,
        0.25,
        1.0,
    );
    assert!(out.iter().all(|value| value.is_finite()), "{out:?}");
    let valid = out[0];
    let energy = [out[1], out[2], out[3]];
    let mean_point = [out[4], out[5], out[6]];
    let mean_normal = [out[8], out[9], out[10]];
    assert!(
        valid > 480.0,
        "most paths exit the closed box: {valid} of 512"
    );
    for c in 0..3 {
        assert!(
            (energy[c] - 1.0).abs() < 0.15,
            "white random walk energy {c}: {}",
            energy[c]
        );
        assert!(
            mean_point[c].abs() <= 1.0 + 1.0e-3,
            "exit point {mean_point:?}"
        );
    }
    let normal_length =
        (mean_normal[0].powi(2) + mean_normal[1].powi(2) + mean_normal[2].powi(2)).sqrt();
    assert!(
        normal_length > 0.1,
        "exit normals cancel only by symmetry: {mean_normal:?}"
    );

    // The GPU remap and profile values match the CPU formulas.
    let (st_vdh, a_vdh) = random_walk_remap_van_de_hulst(albedo[0], radius[0], anisotropy);
    let (st_scalar, a_scalar) = random_walk_remap_scalar(albedo[0], radius[0], anisotropy);
    for (gpu, cpu, label) in [
        (out[12], st_vdh, "van de Hulst sigma_t"),
        (out[13], a_vdh, "van de Hulst alpha"),
        (out[14], st_scalar, "scalar sigma_t"),
        (out[15], a_scalar, "scalar alpha"),
    ] {
        assert!(
            (gpu - cpu).abs() <= 1.0e-4 * cpu.abs().max(1.0),
            "{label}: {gpu} vs {cpu}"
        );
    }
    let (r, h) = bssrdf_sample(radius, 0.37);
    let pdf = bssrdf_pdf(radius, 0.3);
    for (gpu, cpu, label) in [
        (out[16], r, "bssrdf radius sample"),
        (out[17], h, "bssrdf height sample"),
        (out[18], pdf, "bssrdf pdf"),
    ] {
        assert!(
            (gpu - cpu).abs() <= 1.0e-3 * cpu.abs().max(1.0),
            "{label}: {gpu} vs {cpu}"
        );
    }
    // The disk weight reads the profile at the distance of the hit and the
    // density at the drawn radius. Off a flat surface the two differ.
    let disk_radius = [0.3, 0.05, 0.12];
    let weight = disk_eval(disk_radius, 0.4, 0.7);
    for (gpu, cpu) in [
        (out[28], weight[0]),
        (out[29], weight[1]),
        (out[30], weight[2]),
        (out[31], disk_eval(disk_radius, 0.0, 0.7)[0]),
    ] {
        assert!((gpu - cpu).abs() <= 1.0e-4, "disk weight: {gpu} vs {cpu}");
    }
    let (wavelength, probability) = sample_wavelength(0.37);
    let rgb = wavelength_to_rgb_d65(wavelength);
    let dispersion = dispersion_throughput_weight(wavelength, probability);
    for (gpu, cpu, label) in [
        (out[20], wavelength, "wavelength"),
        (out[21], probability, "wavelength probability"),
        (out[22], rgb[0], "wavelength rgb r"),
        (out[23], rgb[1], "wavelength rgb g"),
        (out[24], rgb[2], "wavelength rgb b"),
        (out[25], dispersion[0], "dispersion weight r"),
        (out[26], dispersion[1], "dispersion weight g"),
        (out[27], dispersion[2], "dispersion weight b"),
    ] {
        let tolerance = 2.0e-3 * cpu.abs().max(1.0);
        assert!((gpu - cpu).abs() <= tolerance, "{label}: {gpu} vs {cpu}");
    }

    // CPU classic transport gives the same exit statistics across the box.
    let reference = classic_reference(
        SubsurfaceMethod::RandomWalk,
        anisotropy,
        albedo,
        radius,
        2000,
    );
    assert!(reference.valid_share > 0.95);
    for c in 0..3 {
        assert!(
            (energy[c] - reference.energy[c]).abs() < 0.12,
            "GPU energy {c} {} against CPU {}",
            energy[c],
            reference.energy[c]
        );
        assert!(
            (mean_point[c] - reference.mean_point[c]).abs() < 0.12,
            "GPU exit {c} {} against CPU {}",
            mean_point[c],
            reference.mean_point[c]
        );
        assert!(
            (mean_normal[c] - reference.mean_normal[c]).abs() < 0.12,
            "GPU exit normal {c} {} against CPU {}",
            mean_normal[c],
            reference.mean_normal[c]
        );
    }

    // Legacy and skin methods also transport through the closed box.
    for method in [2u32, 3u32] {
        let result = probe.run(
            method,
            256,
            0x2222_3333,
            albedo,
            0.25,
            radius,
            1.4,
            0.25,
            1.0,
        );
        assert!(result.iter().all(|value| value.is_finite()));
        assert!(result[0] > 220.0, "method {method} exits: {}", result[0]);
        assert!(
            (result[1] - 1.0).abs() < 0.25,
            "method {method} white energy {}",
            result[1]
        );
    }

    // Burley disk transport samples through the closed box.
    let disk = probe.run(1, 256, 0x4455_6677, albedo, 0.0, radius, 1.4, 0.25, 1.0);
    assert!(disk.iter().all(|value| value.is_finite()), "{disk:?}");
    assert!(
        disk[0] > 40.0,
        "the Burley disk reaches exit hits: {}",
        disk[0]
    );
    assert!(
        disk[1] > 0.0 && disk[1].is_finite(),
        "Burley disk energy {}",
        disk[1]
    );
}

fn bake_scene(ceiling_material: Material) -> Scene {
    let floor = Mesh {
        name: "floor".to_owned(),
        positions: vec![
            [-1.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [-1.0, 0.0, -1.0],
            [1.0, 0.0, -1.0],
        ],
        normals: vec![[0.0, 1.0, 0.0]; 4],
        light_uvs: vec![[0.0, 1.0], [1.0, 1.0], [0.0, 0.0], [1.0, 0.0]],
        material_uvs: Vec::new(),
        indices: vec![0, 1, 3, 0, 3, 2],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    };
    let ceiling_mesh = Mesh {
        name: "ceiling".to_owned(),
        positions: vec![
            [-1.0, 2.0, 1.0],
            [1.0, 2.0, 1.0],
            [-1.0, 2.0, -1.0],
            [1.0, 2.0, -1.0],
        ],
        normals: vec![[0.0, -1.0, 0.0]; 4],
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: vec![0, 2, 3, 0, 3, 1],
        material: 1,
        target: false,
        blocker: false,
        casts_shadow: true,
        group: 0,
    };
    let mut floor_material = Material {
        name: "white".to_owned(),
        base_color: [0.8, 0.8, 0.8],
        metallic: 0.0,
        roughness: 1.0,
        specular_factor: 1.0,
        ior: 1.5,
        alpha_mode: AlphaMode::Opaque,
        ..Material::default()
    };
    floor_material.base_color_alpha = 1.0;
    Scene {
        meshes: vec![floor, ceiling_mesh],
        materials: vec![floor_material, ceiling_material],
        images: Vec::new(),
        triangle_count: 4,
    }
}

fn bake_description() -> BakeDescription {
    let page = Page {
        name: "general".to_owned(),
        width: 16,
        height: 16,
        uv_set: 1,
        sampled_sizes: Vec::new(),
        chart_margin_texels: Default::default(),
        targets: vec!["floor".to_owned()],
        blockers: Vec::new(),
        no_shadow_cast: Vec::new(),
        light_groups: Vec::new(),
        filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        placement: None,
    };
    BakeDescription {
        schema_version: 0,
        scene: tandoor_core::bake::SceneRef {
            file: "unused.gltf".to_owned(),
            unit_scale: 1.0,
        },
        pages: vec![page],
        lights: vec![Light {
            name: "key".to_owned(),
            kind: LightKind::Point,
            group: Some("bake".to_owned()),
            mode: None,
            position: Some([0.2, 1.2, 0.3]),
            target: None,
            direction: None,
            color: [1.0, 1.0, 1.0],
            watts: 200.0,
            radius: 0.0,
            spot_size_deg: None,
            spot_blend: None,
            range: None,
            cast_shadows: false,
            area: None,
            width_direction: None,
        }],
        groups: vec![LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::DirectIndirect,
        }],
        direction: None,
        settings: Settings {
            samples: 8,
            bounces: 4,
            diffuse_bounces: 4,
            glossy_bounces: 4,
            specular_transport: true,
            indirect_clamp: 0.0,
            seed: 0,
            gain: 1.0,
            denoise: false,
            ..Settings::default()
        },
        sources: BTreeMap::new(),
        materials: BTreeMap::new(),
    }
}

fn general_scene() -> Scene {
    let ceiling = Material {
        name: "general".to_owned(),
        base_color: [0.8, 0.6, 0.4],
        metallic: 0.0,
        roughness: 0.35,
        specular_factor: 0.6,
        specular_tint: [0.9, 0.8, 0.7],
        ior: 1.4,
        diffuse_roughness: 0.35,
        anisotropic: 0.2,
        anisotropic_rotation: 0.1,
        sheen_weight: 0.3,
        sheen_roughness: 0.4,
        sheen_tint: [0.9, 0.8, 0.7],
        coat_weight: 0.4,
        coat_roughness: 0.1,
        coat_tint: [0.9, 0.95, 1.0],
        subsurface_weight: 0.5,
        subsurface_radius: [0.2, 0.1, 0.05],
        subsurface_scale: 0.1,
        subsurface_anisotropy: 0.2,
        subsurface_method: SubsurfaceMethod::RandomWalk,
        emissive: [0.2, 0.1, 0.05],
        emission_strength: 1.5,
        alpha_mode: AlphaMode::Opaque,
        base_color_alpha: 1.0,
        ..Material::default()
    };
    bake_scene(ceiling)
}

fn trace_general_bake(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    software: bool,
    uploaded: Option<&tandoor_gpu::UploadedScene>,
) -> Vec<[f32; 3]> {
    let scene = general_scene();
    let bake = bake_description();
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    let lights = bake.lights_for_page(&bake.pages[0]).expect("lights");
    let inputs = TraceInputs {
        uploaded,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: bake.pages[0].name.as_str(),
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let report =
        trace_page(device, queue, &inputs, 8, software, |_, _| true).expect("general bake");
    report
        .radiance
        .iter()
        .map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .collect()
}

fn bake_radiance(software: bool) -> Vec<[f32; 3]> {
    let Ok((_adapter, device, queue)) = open_device(false) else {
        return Vec::new();
    };
    trace_general_bake(&device, &queue, software, None)
}

#[test]
fn the_general_closure_runs_in_a_full_gpu_bake() {
    let software = bake_radiance(true);
    if software.is_empty() {
        skip_without_adapter("the general bake: no GPU adapter is available");
        return;
    }
    assert!(
        software
            .iter()
            .all(|pixel| pixel.iter().all(|v| v.is_finite())),
        "the general bake produced a non-finite texel"
    );
    assert!(
        software
            .iter()
            .any(|pixel| pixel[0] > 0.0 || pixel[1] > 0.0 || pixel[2] > 0.0),
        "the general closure bounce reached the target"
    );
    if let Some((_adapter, device, queue)) = open_ray_query_device("the general bake") {
        let scene = general_scene();
        let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene).expect("upload");
        let hardware = trace_general_bake(&device, &queue, false, Some(&uploaded));
        assert_eq!(hardware.len(), software.len());
        assert!(
            hardware
                .iter()
                .all(|pixel| pixel.iter().all(|v| v.is_finite()))
        );
        let software_sum: f32 = software.iter().map(|pixel| pixel[0]).sum();
        let hardware_sum: f32 = hardware.iter().map(|pixel| pixel[0]).sum();
        assert!(software_sum > 0.0 && hardware_sum > 0.0);
        assert!(
            (software_sum - hardware_sum).abs() / software_sum.max(hardware_sum) < 0.1,
            "hardware and software general bakes differ: {software_sum} against {hardware_sum}"
        );
    }
}

#[test]
fn the_subsurface_probe_source_validates() {
    let source = format!("{}{}", shader_source(true), PROBE);
    let module = naga::front::wgsl::parse_str(&source).expect("the subsurface probe parses");
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    validator
        .validate(&module)
        .expect("the subsurface probe validates");
}
