//! Temporary CI probe: reports which structural closure forms compile.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use wgpu::ComputePipelineDescriptor;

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
        required_features: wgpu::Features::empty(),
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
    let mut lines = vec![format!("probe adapter: {}", adapter.get_info().name)];
    for (label, source) in tandoor_gpu::debug_closure_probe_sources() {
        errors.lock().expect("errors").clear();
        let started = Instant::now();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(&label),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let _pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some(&label),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let captured = errors.lock().expect("errors").clone();
        let seconds = started.elapsed().as_secs_f64();
        if captured.is_empty() {
            lines.push(format!("{label}: compiled in {seconds:.3}s"));
        } else {
            lines.push(format!(
                "{label}: FAILED in {seconds:.3}s: {}",
                captured.join("; ")
            ));
        }
    }
    panic!("{}", lines.join("\n"));
}
