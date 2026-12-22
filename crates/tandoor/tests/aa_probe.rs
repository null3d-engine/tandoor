//! Temporary CI probe: test Metal compile options on the demo shader.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use naga::back::msl::{
    BindSamplerTarget, BindTarget, EntryPointResourceMap, EntryPointResources, Options,
    PipelineOptions, Writer,
};
use wgpu::ComputePipelineDescriptor;

fn msl_for(source: &str) -> String {
    let module = naga::front::wgsl::parse_str(source).expect("parse");
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("validate");
    let mut buffers = 0u8;
    let mut textures = 0u8;
    let mut samplers = 0u8;
    let mut need_sizes = false;
    let mut resources = std::collections::BTreeMap::new();
    for (_, variable) in module.global_variables.iter() {
        let Some(binding) = variable.binding else {
            continue;
        };
        let br = naga::ResourceBinding {
            group: binding.group,
            binding: binding.binding,
        };
        match variable.space {
            naga::AddressSpace::Storage { access } => {
                resources.insert(
                    br,
                    BindTarget {
                        buffer: Some(buffers),
                        mutable: access.contains(naga::StorageAccess::STORE),
                        ..Default::default()
                    },
                );
                buffers += 1;
                need_sizes = true;
            }
            naga::AddressSpace::Uniform => {
                resources.insert(
                    br,
                    BindTarget {
                        buffer: Some(buffers),
                        ..Default::default()
                    },
                );
                buffers += 1;
            }
            naga::AddressSpace::Handle => {
                let ty = &module.types[variable.ty];
                match ty.inner {
                    naga::TypeInner::Image { .. } => {
                        resources.insert(
                            br,
                            BindTarget {
                                texture: Some(textures),
                                ..Default::default()
                            },
                        );
                        textures += 1;
                    }
                    naga::TypeInner::Sampler { .. } => {
                        resources.insert(
                            br,
                            BindTarget {
                                sampler: Some(BindSamplerTarget::Resource(samplers)),
                                ..Default::default()
                            },
                        );
                        samplers += 1;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let sizes_buffer = if need_sizes {
        let slot = buffers;
        buffers += 1;
        Some(slot)
    } else {
        None
    };

    let map = EntryPointResourceMap::from([(
        "main".to_owned(),
        EntryPointResources {
            immediates_buffer: None,
            sizes_buffer,
            resources,
        },
    )]);
    let options = Options {
        lang_version: (4, 0),
        fake_missing_bindings: false,
        per_entry_point_map: map,
        bounds_check_policies: naga::proc::BoundsCheckPolicies {
            index: naga::proc::BoundsCheckPolicy::Restrict,
            buffer: naga::proc::BoundsCheckPolicy::Restrict,
            image_load: naga::proc::BoundsCheckPolicy::Restrict,
            binding_array: naga::proc::BoundsCheckPolicy::Unchecked,
        },
        force_loop_bounding: true,
        zero_initialize_workgroup_memory: true,
        emit_int_div_checks: true,
        ray_query_initialization_tracking: true,
        ..Default::default()
    };
    let pipeline_options = PipelineOptions {
        entry_point: Some((naga::ShaderStage::Compute, "main".to_owned())),
        ..Default::default()
    };
    let mut out = String::new();
    let mut writer = Writer::new(&mut out);
    writer
        .write(&module, &info, &options, &pipeline_options)
        .expect("msl");
    out
}

#[test]
fn specialized_shader_profiles_compile_on_this_device() {
    if std::env::var_os("TANDOOR_GPU_REQUIRED").is_none() {
        return;
    }
    let instance = tandoor_gpu::device::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .expect("adapter");
    let features = wgpu::Features::PASSTHROUGH_SHADERS;
    let (gpu, _queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("probe"),
        required_features: features,
        required_limits: adapter.limits(),
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    }))
    .expect("device");
    let device = &gpu;
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&errors);
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        sink.lock().expect("errors").push(error.to_string());
    }));
    let (_, source) = tandoor_gpu::debug_feature_shader_sources(true)
        .into_iter()
        .next()
        .expect("a source");
    let msl = msl_for(&source);
    let mut lines = vec![
        format!("probe adapter: {}", adapter.get_info().name),
        format!("msl bytes {}", msl.len()),
    ];
    // WGSL module creation plus pipeline, like the production path.
    errors.lock().expect("errors").clear();
    let started = Instant::now();
    let wgsl_module = gpu.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("wgsl_probe"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let _p = gpu.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some("wgsl_probe"),
        layout: None,
        module: &wgsl_module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let wgsl_errors = errors.lock().expect("errors").clone();
    lines.push(format!(
        "wgsl path: {:.3}s {}",
        started.elapsed().as_secs_f64(),
        if wgsl_errors.is_empty() {
            "ok".to_owned()
        } else {
            format!("FAILED: {}", wgsl_errors.join("; "))
        }
    ));
    // MSL passthrough module, default MTLCompileOptions.
    errors.lock().expect("errors").clear();
    let started = Instant::now();
    let entry_points = [wgpu::PassthroughShaderEntryPoint {
        name: Cow::Borrowed("main"),
        workgroup_size: (64, 1, 1),
    }];
    let desc = wgpu::ShaderModuleDescriptorPassthrough {
        label: Some("msl_probe"),
        entry_points: Cow::Borrowed(&entry_points),
        msl: Some(Cow::Owned(msl.clone())),
        ..Default::default()
    };
    let _module = unsafe { gpu.create_shader_module_passthrough(desc) };
    let msl_errors = errors.lock().expect("errors").clone();
    lines.push(format!(
        "msl path: {:.3}s {}",
        started.elapsed().as_secs_f64(),
        if msl_errors.is_empty() {
            "ok".to_owned()
        } else {
            format!("FAILED: {}", msl_errors.join("; "))
        }
    ));
    panic!("{}", lines.join("\n"));
}
