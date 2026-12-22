//! Temporary CI probe: reports which shader subsystem stubs let the runner
//! Metal compiler accept the software shader.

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

fn apply(source: &str, stubs: &[(&str, &str)]) -> String {
    let mut out = source.to_owned();
    for (name, body) in stubs {
        out = stub_fn(&out, name, body);
    }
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

const TEXTURE_STUBS: &[(&str, &str)] = &[
    ("sample_layer_level", "return vec4f(1.0);"),
    ("sample_nearest_layer", "return vec4f(1.0);"),
    ("sample_trilinear_levels", "return vec4f(1.0);"),
    ("sample_trilinear_layer", "return vec4f(1.0);"),
    ("sample_anisotropic_layer", "return vec4f(1.0);"),
    ("sample_filtered_layer", "return vec4f(1.0);"),
    ("sample_base_encoded_filtered", "return vec4f(1.0);"),
    ("sample_role_filtered", "return vec4f(1.0);"),
    ("sample_alpha_filtered", "return vec4f(1.0);"),
    ("bucket_dimensions", "return vec2<u32>(1u);"),
    ("load_bucket_texel", "return vec4f(1.0);"),
    (
        "load_bucket_quad",
        "return TexelQuad(vec4f(1.0), vec4f(1.0), vec4f(1.0), vec4f(1.0));",
    ),
    ("image_max_level", "return 0u;"),
    ("isotropic_flevel", "return 0.0;"),
    ("cycles_anisotropic_flevel", "return 0.0;"),
    ("wrap_tap", "return 0;"),
    ("wrap_coordinate", "return 0.0;"),
];

const CLOSURE_STUBS: &[(&str, &str)] = &[
    (
        "micro_fresnel",
        "return GMicroFresnel(GFresnelCoeff(vec3f(0.0), vec3f(0.0)), false, 0.0);",
    ),
    ("micro_eval", "return GMicroEval(vec3f(0.0), 0.0);"),
    (
        "micro_sample",
        "return GMicroSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false);",
    ),
    ("micro_estimate_coat", "return vec3f(0.0);"),
    ("micro_estimate_metal", "return vec3f(0.0);"),
    ("micro_estimate_film", "return vec3f(0.0);"),
    (
        "micro_preserve_dielectric",
        "return GPreserve(1.0, vec3f(0.0), 1.0);",
    ),
    (
        "micro_preserve_glass",
        "return GPreserve(1.0, vec3f(0.0), 1.0);",
    ),
    ("micro_roughness_index", "return 0.0;"),
    ("closure_lookup_1d", "return 0.0;"),
    ("closure_lookup_2d", "return 0.0;"),
    ("closure_lookup_3d", "return 0.0;"),
    ("gairy_summation", "return 0.0;"),
    (
        "gthin_film_dielectric_channel",
        "return GDielectricChannel(0.0, false, 0.0);",
    ),
    ("gthin_film_conductor_channel", "return 0.0;"),
    (
        "gconductor_nk_from_f0_f82",
        "return GConductorNk(vec3f(0.0), vec3f(0.0), vec3f(0.0));",
    ),
    (
        "gfresnel_dielectric_polarized",
        "return GPolarized(0.0, 0.0, false, 1.0, 1.0, 1.0, false);",
    ),
    (
        "gfresnel_conductor_polarized",
        "return GConductorPolarized(0.0, 0.0, vec2f(0.0), vec2f(0.0));",
    ),
    (
        "ggeneralized_schlick_rgb",
        "return GFresnelRgb(vec3f(0.0), false, 0.0);",
    ),
    ("general_closure", "return empty_closure();"),
    ("surface_general_closure", "return empty_closure();"),
    ("general_nee_and_pdf", "return GeneralNee(vec3f(0.0), 0.0);"),
    (
        "general_closure_direction_pdf_pair",
        "return vec2f(0.0, 0.0);",
    ),
    ("general_closure_average_roughness_squared", "return 0.0;"),
    ("general_closure_has_transmission", "return false;"),
    ("lobe_eval", "return GLayerEval(vec3f(0.0), 0.0);"),
    (
        "lobe_sample",
        "return GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false);",
    ),
];

#[test]
fn shader_variants_compile_on_this_device() {
    if std::env::var_os("TANDOOR_GPU_REQUIRED").is_none() {
        return;
    }
    let (adapter, device, _queue) = tandoor_gpu::open_device(false).expect("a GPU device");
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&errors);
    device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
        sink.lock().expect("errors").push(error.to_string());
    }));
    let full = tandoor_gpu::shader_source(true);
    let texture_stub = apply(&full, TEXTURE_STUBS);
    let closure_stub = apply(&full, CLOSURE_STUBS);
    let minimal = apply(&texture_stub, CLOSURE_STUBS);
    let variants: Vec<(String, String)> = vec![
        ("full".to_owned(), full),
        ("texture_stub".to_owned(), texture_stub),
        ("closure_stub".to_owned(), closure_stub),
        ("minimal".to_owned(), minimal),
    ];
    let mut lines = vec![format!("probe adapter: {}", adapter.get_info().name)];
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
