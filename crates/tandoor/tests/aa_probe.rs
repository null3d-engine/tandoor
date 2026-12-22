//! Temporary CI probe: compiles truncated general-closure variants on the runner.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use wgpu::ComputePipelineDescriptor;

fn stub_fn(source: &str, name: &str, body: &str) -> String {
    let needle = format!("fn {name}(");
    let start = source
        .find(&needle)
        .unwrap_or_else(|| panic!("missing function {name}"));
    let bytes = source.as_bytes();
    let mut i = start + needle.len();
    let mut parens = 1usize;
    while parens > 0 {
        match bytes[i] {
            b'(' => parens += 1,
            b')' => parens -= 1,
            _ => {}
        }
        i += 1;
    }
    while bytes[i] != b'{' {
        i += 1;
    }
    let open = i;
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    let mut out = String::with_capacity(source.len());
                    out.push_str(&source[..=open]);
                    out.push(' ');
                    out.push_str(body);
                    out.push(' ');
                    out.push_str(&source[i..]);
                    return out;
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("unterminated function {name}");
}

fn truncate_fn(source: &str, name: &str, marker: &str) -> String {
    let needle = format!("fn {name}(");
    let start = source
        .find(&needle)
        .unwrap_or_else(|| panic!("missing function {name}"));
    let bytes = source.as_bytes();
    let mut i = start + needle.len();
    let mut parens = 1usize;
    while parens > 0 {
        match bytes[i] {
            b'(' => parens += 1,
            b')' => parens -= 1,
            _ => {}
        }
        i += 1;
    }
    while bytes[i] != b'{' {
        i += 1;
    }
    let mut depth = 0usize;
    let end = loop {
        match bytes[i] {
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    break i;
                }
            }
            _ => {}
        }
        i += 1;
    };
    let region = &source[start..=end];
    let offset = region
        .find(marker)
        .unwrap_or_else(|| panic!("missing marker {marker} in {name}"));
    let cut = start + offset;
    let mut out = String::with_capacity(source.len());
    out.push_str(&source[..cut]);
    out.push_str("    return empty_closure();\n}\n");
    out.push_str(&source[end + 1..]);
    out
}

fn validate(source: &str) -> Result<(), String> {
    let module = naga::front::wgsl::parse_str(source).map_err(|e| format!("parse: {e}"))?;
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    validator
        .validate(&module)
        .map(|_| ())
        .map_err(|e| format!("validate: {e:?}"))
}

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
fn shader_variants_compile_on_this_device() {
    if std::env::var_os("TANDOOR_GPU_REQUIRED").is_none() {
        return;
    }
    let (adapter, device, _queue) = tandoor_gpu::open_device(false).expect("a GPU device");
    let info = adapter.get_info();
    let features = adapter.features();
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&errors);
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        sink.lock().expect("errors").push(error.to_string());
    }));
    let full = tandoor_gpu::shader_source(true);
    let markers = [
        ("p1_setup", "    // First layer: sheen."),
        ("p2_sheen", "    // Second layer: coat."),
        (
            "p3_coat",
            "    // Emission is attenuated by alpha, sheen and coat.",
        ),
        ("p4_aniso", "    // Metallic component."),
        ("p5_metal", "    // Transmission component."),
        ("p6_trans", "    // Dielectric specular component."),
        ("p7_diel", "    // Subsurface component."),
        ("p8_sss", "    // Diffuse component."),
    ];
    let mut variants: Vec<(String, String)> = vec![
        ("full".to_owned(), full.clone()),
        (
            "nt_general_closure".to_owned(),
            stub_fn(&full, "general_closure", "return empty_closure();"),
        ),
    ];
    for (label, marker) in markers {
        variants.push((
            label.to_owned(),
            truncate_fn(&full, "general_closure", marker),
        ));
    }
    let mut lines = vec![format!(
        "probe adapter: {} vendor {:x} device {:x} backend {:?} type {:?} driver {} {} binding_arrays={} max_array_layers={}",
        info.name,
        info.vendor,
        info.device,
        info.backend,
        info.device_type,
        info.driver,
        info.driver_info,
        features.contains(wgpu::Features::TEXTURE_BINDING_ARRAY),
        adapter.limits().max_texture_array_layers
    )];
    let mut full_ok = false;
    for (label, source) in &variants {
        let label = label.as_str();
        match validate(source) {
            Err(error) => lines.push(format!("{label}: naga rejected: {error}")),
            Ok(()) => {
                let (result, seconds) = compile(&device, &errors, label, source);
                if label == "full" {
                    full_ok = result.is_ok();
                }
                match result {
                    Ok(()) => lines.push(format!("{label}: compiled in {seconds:.3}s")),
                    Err(error) => lines.push(format!("{label}: FAILED in {seconds:.3}s: {error}")),
                }
            }
        }
    }
    let report = lines.join("\n");
    eprintln!("{report}");
    if !full_ok {
        panic!("shader compile probe failed:\n{report}");
    }
}
