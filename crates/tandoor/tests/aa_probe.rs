//! Temporary CI probe: test MSL compile options on the trace shader.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use naga::back::msl::{
    BindSamplerTarget, BindTarget, EntryPointResourceMap, EntryPointResources, Options,
    PipelineOptions,
};
use wgpu::ComputePipelineDescriptor;

fn msl_for(source: &str) -> (String, String) {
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
    let sizes_buffer = if need_sizes { Some(buffers) } else { None };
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
            index: naga::proc::BoundsCheckPolicy::Unchecked,
            buffer: naga::proc::BoundsCheckPolicy::Unchecked,
            image_load: naga::proc::BoundsCheckPolicy::Unchecked,
            binding_array: naga::proc::BoundsCheckPolicy::Unchecked,
        },
        force_loop_bounding: false,
        zero_initialize_workgroup_memory: true,
        emit_int_div_checks: false,
        ray_query_initialization_tracking: true,
        ..Default::default()
    };
    let pipeline_options = PipelineOptions {
        entry_point: Some((naga::ShaderStage::Compute, "main".to_owned())),
        ..Default::default()
    };
    let (msl, translation) =
        naga::back::msl::write_string(&module, &info, &options, &pipeline_options).expect("msl");
    let name = translation.entry_point_names[0]
        .clone()
        .expect("entry name");
    (msl, name)
}

fn stub_msl_function(msl: &str, name: &str) -> String {
    let needle = format!("{name}(");
    // Find the function signature start: line containing needle where previous line or same starts with type.
    let sig_start = msl
        .match_indices(&needle)
        .find_map(|(idx, _)| {
            let line_start = msl[..idx].rfind('\n').map(|n| n + 1).unwrap_or(0);
            let line_end = msl[idx..].find('\n').map(|n| idx + n).unwrap_or(msl.len());
            let full_line = &msl[line_start..line_end];
            if full_line.trim_end().ends_with('(') && !full_line.starts_with(' ') {
                Some(line_start)
            } else {
                None
            }
        })
        .expect("signature");
    let open = msl[sig_start..].find('{').expect("open") + sig_start;
    let bytes = msl.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    let sig = &msl[sig_start..open];
                    let void = sig.trim_start().starts_with("void ");
                    let body = if void { " }" } else { " return {}; }" };
                    let mut out = String::with_capacity(msl.len());
                    out.push_str(&msl[..open + 1]);
                    out.push_str(body);
                    out.push_str(&msl[i + 1..]);
                    return out;
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unterminated {name}");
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
    let (gpu, _queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("probe"),
        required_features: wgpu::Features::PASSTHROUGH_SHADERS,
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
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("probe layout"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });
    let mut lines = vec![format!("probe adapter: {}", adapter.get_info().name)];
    let source = tandoor_gpu::debug_bisect_probe_sources()
        .into_iter()
        .next()
        .expect("a source")
        .1;
    let (msl, entry) = msl_for(&source);
    lines.push(format!("msl bytes {} entry {}", msl.len(), entry));
    let mut cases: Vec<(String, String, Option<String>)> = Vec::new();
    let trivial = "#include <metal_stdlib>\nusing namespace metal;\nkernel void tiny(uint id [[thread_position_in_grid]]) { }\n".to_owned();
    cases.push(("trivial".to_owned(), trivial, Some("tiny".to_owned())));
    cases.push(("plain".to_owned(), msl.clone(), Some(entry.clone())));
    for name in [
        "general_closure",
        "general_nee_and_pdf",
        "lobe_eval",
        "lobe_sample",
        "micro_eval",
        "micro_sample",
        "material_principled",
        "principled_closure",
        "material_surface",
        "software_trace",
        "shadow_transmission",
        "light_tree_emitter_importance",
        "light_tree_pdf",
        "light_tree_sample",
        "count_footprint",
    ] {
        cases.push((
            format!("stub_{name}"),
            stub_msl_function(&msl, name),
            Some(entry.clone()),
        ));
    }
    for layers in [11usize, 10, 9] {
        let text = msl.replace(
            "GeneralLobe inner[12];",
            &format!("GeneralLobe inner[{layers}];"),
        );
        cases.push((format!("layers_{layers}"), text, Some(entry.clone())));
    }
    for (label, text, ep) in cases {
        errors.lock().expect("errors").clear();
        let started = Instant::now();
        let ep = ep.expect("entry");
        let entry_points = [wgpu::PassthroughShaderEntryPoint {
            name: Cow::Borrowed(ep.as_str()),
            workgroup_size: (64, 1, 1),
        }];
        let desc = wgpu::ShaderModuleDescriptorPassthrough {
            label: Some(&label),
            entry_points: Cow::Borrowed(&entry_points),
            msl: Some(Cow::Owned(text)),
            ..Default::default()
        };
        let module = unsafe { device.create_shader_module_passthrough(desc) };
        let _pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some(&label),
            layout: Some(&layout),
            module: &module,
            entry_point: Some(ep.as_str()),
            compilation_options: Default::default(),
            cache: None,
        });
        let captured = errors.lock().expect("errors").clone();
        let seconds = started.elapsed().as_secs_f64();
        if captured.is_empty() {
            lines.push(format!("{label}: compiled in {seconds:.3}s"));
        } else {
            let first = captured[0].lines().take(4).collect::<Vec<_>>().join(" | ");
            lines.push(format!("{label}: FAILED in {seconds:.3}s: {first}"));
        }
    }
    panic!("{}", lines.join("\n"));
}
