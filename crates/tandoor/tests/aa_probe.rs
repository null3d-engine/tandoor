//! Temporary CI probe: reports which shader variants compile on the runner.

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
    ("sample_bilinear", "return vec4f(1.0);"),
    ("sample_layer_level", "return vec4f(1.0);"),
    ("sample_nearest_layer", "return vec4f(1.0);"),
    ("sample_trilinear_levels", "return vec4f(1.0);"),
    ("sample_trilinear_layer", "return vec4f(1.0);"),
    ("sample_anisotropic_layer", "return vec4f(1.0);"),
    ("sample_filtered_layer", "return vec4f(1.0);"),
    ("sample_base_encoded_filtered", "return vec4f(1.0);"),
    ("sample_base_filtered", "return vec4f(1.0);"),
    ("sample_metallic_filtered", "return vec4f(1.0);"),
    ("sample_base_encoded", "return vec4f(1.0);"),
    ("sample_base", "return vec4f(1.0);"),
    ("sample_metallic", "return vec4f(1.0);"),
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
    ("micro_estimate_albedo", "return vec3f(0.0);"),
    (
        "micro_preserve_terms",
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
    ("general_closure_direction_pdf", "return 0.0;"),
    ("general_nee", "return vec3f(0.0);"),
    ("general_closure_average_roughness_squared", "return 0.0;"),
    ("general_closure_has_transmission", "return false;"),
];

const CLOSURE_ENTRY_STUBS: &[(&str, &str)] = &[
    ("general_closure", "return empty_closure();"),
    ("surface_general_closure", "return empty_closure();"),
    ("general_closure_direction_pdf", "return 0.0;"),
    ("general_nee", "return vec3f(0.0);"),
    ("general_closure_average_roughness_squared", "return 0.0;"),
    ("general_closure_has_transmission", "return false;"),
];

const LOBE_STUBS: &[(&str, &str)] = &[
    ("lobe_eval", "return GLayerEval(vec3f(0.0), 0.0);"),
    (
        "lobe_sample",
        "return GLayerSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false);",
    ),
];

const MICRO_STUBS: &[(&str, &str)] = &[
    (
        "micro_fresnel",
        "return GMicroFresnel(GFresnelCoeff(vec3f(0.0), vec3f(0.0)), false, 0.0);",
    ),
    ("micro_eval", "return GMicroEval(vec3f(0.0), 0.0);"),
    (
        "micro_sample",
        "return GMicroSample(vec3f(0.0), vec3f(0.0), 0.0, 1.0, false, false, false);",
    ),
    ("micro_estimate_albedo", "return vec3f(0.0);"),
    (
        "micro_preserve_terms",
        "return GPreserve(1.0, vec3f(0.0), 1.0);",
    ),
    ("micro_roughness_index", "return 0.0;"),
    ("ggx_glass_energy", "return vec2f(0.0);"),
    (
        "gthin_glass_fresnel",
        "return GFresnelCoeff(vec3f(0.0), vec3f(0.0));",
    ),
];

const FRESNEL_STUBS: &[(&str, &str)] = &[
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
];

const LIGHT_TREE_STUBS: &[(&str, &str)] = &[
    ("light_tree_sample", "return invalid_tree_selection();"),
    ("light_tree_pdf", "return 0.0;"),
    ("light_tree_left_probability", "return 0.0;"),
    (
        "light_tree_cluster_select_emitter",
        "return EmitterSelection(0, 0.0);",
    ),
    ("light_tree_importance", "return vec2f(0.0);"),
    ("light_tree_node_importance", "return vec2f(0.0);"),
    ("light_tree_emitter_importance", "return vec2f(0.0);"),
];

const SHADOW_STUBS: &[(&str, &str)] = &[
    ("shadow_transmission", "return 1.0;"),
    ("march_transmission", "return 1.0;"),
];

const MATERIAL_STUBS: &[(&str, &str)] = &[
    (
        "material_surface",
        "return MaterialSample(vec3f(0.0), 0.0, 0.0);",
    ),
    ("material_alpha", "return 1.0;"),
];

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
    let minimal = apply(&apply(&full, TEXTURE_STUBS), CLOSURE_STUBS);
    let no_texture = apply(&full, TEXTURE_STUBS);
    let no_closure = apply(&full, CLOSURE_STUBS);
    let base = apply(&full, TEXTURE_STUBS);
    let variants = [
        ("full", full),
        ("no_texture", no_texture),
        ("no_closure", no_closure),
        ("minimal", minimal),
        ("nt_closure_entries", apply(&base, CLOSURE_ENTRY_STUBS)),
        ("nt_micro", apply(&base, MICRO_STUBS)),
        ("nt_fresnel", apply(&base, FRESNEL_STUBS)),
        (
            "nt_lobe",
            apply(&apply(&base, CLOSURE_ENTRY_STUBS), LOBE_STUBS),
        ),
        ("nt_light_tree", apply(&base, LIGHT_TREE_STUBS)),
        (
            "nt_direct",
            apply(&base, &[("direct_lighting", "return vec3f(0.0);")]),
        ),
        ("nt_shadow", apply(&base, SHADOW_STUBS)),
        ("nt_material", apply(&base, MATERIAL_STUBS)),
        (
            "nt_general_closure",
            apply(&base, &[("general_closure", "return empty_closure();")]),
        ),
        (
            "nt_micro_fresnel",
            apply(
                &base,
                &[(
                    "micro_fresnel",
                    "return GMicroFresnel(GFresnelCoeff(vec3f(0.0), vec3f(0.0)), false, 0.0);",
                )],
            ),
        ),
        (
            "nt_light_tree_sel",
            apply(
                &base,
                &[
                    ("light_tree_sample", "return invalid_tree_selection();"),
                    ("light_tree_pdf", "return 0.0;"),
                ],
            ),
        ),
    ];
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
        match validate(source) {
            Err(error) => lines.push(format!("{label}: naga rejected: {error}")),
            Ok(()) => {
                let (result, seconds) = compile(&device, &errors, label, source);
                if label == &"full" {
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
