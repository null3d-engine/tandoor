//! Temporary CI probe: reports which specialized shader profiles compile.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use wgpu::ComputePipelineDescriptor;

fn compile(
    device: &wgpu::Device,
    errors: &Arc<Mutex<Vec<String>>>,
    label: &str,
    source: &str,
) -> (Result<(), String>, f64) {
    errors.lock().expect("errors").clear();
    let started = Instant::now();
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let _pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some(label),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let seconds = started.elapsed().as_secs_f64();
    let captured = errors.lock().expect("errors").clone();
    if captured.is_empty() {
        (Ok(()), seconds)
    } else {
        (Err(captured.join("; ")), seconds)
    }
}

#[test]
fn specialized_shader_profiles_compile_on_this_device() {
    if std::env::var_os("TANDOOR_GPU_REQUIRED").is_none() {
        return;
    }
    let (adapter, device, _queue) = tandoor_gpu::open_device(false).expect("a GPU device");
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&errors);
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        sink.lock().expect("errors").push(error.to_string());
    }));
    let mut lines = vec![format!("probe adapter: {}", adapter.get_info().name)];
    for (label, source) in tandoor_gpu::debug_feature_shader_sources(true) {
        let category = match label.as_str() {
            "legacy_untextured" => "legacy_untextured",
            "legacy_level0" => "legacy_level0",
            "demo_level0" => "demo_level0",
            "demo_untextured" => "demo_untextured",
            "general_only_untextured" => "general_only_untextured",
            "coat_only_untextured" => "coat_only_untextured",
            "transmission_only_untextured" => "transmission_only_untextured",
            "gsurface_untextured" => "gsurface_untextured",
            "tfilm_untextured" => "tfilm_untextured",
            _ => "other",
        };
        match compile(&device, &errors, category, &source) {
            (Ok(()), seconds) => lines.push(format!("{label}: compiled in {seconds:.3}s")),
            (Err(error), seconds) => {
                lines.push(format!("{label}: FAILED in {seconds:.3}s: {error}"))
            }
        }
    }
    let report = lines.join("\n");
    eprintln!("{report}");
}
