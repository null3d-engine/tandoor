//! The two shader variants assemble and parse without a GPU.
//!
//! The GPU crate builds the sources at run time from one shared file. These
//! tests call that same builder and send both variants through naga, so a
//! composition mistake fails without a device.

const SHARED: &str = include_str!("../../gpu/src/trace.wgsl");
const MARKER: &str = "// INSERT: trace_ray";

fn validate(source: &str) {
    let module = naga::front::wgsl::parse_str(source).expect("the variant parses");
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("the variant validates");
}

fn assert_one_copy(source: &str) {
    assert_eq!(
        source.matches("fn light_contribution(").count(),
        1,
        "one shared light estimator"
    );
    assert_eq!(
        source.matches("fn choose_light_at_hit(").count(),
        1,
        "one shared light selection"
    );
    assert_eq!(source.matches("fn trace_ray(").count(), 1);
    assert_eq!(source.matches("fn main(").count(), 1);
    assert_eq!(source.matches("fn probe(").count(), 1);
    assert!(!source.contains(MARKER), "the marker must be replaced");
}

#[test]
fn the_shared_source_has_one_variant_marker() {
    assert_eq!(SHARED.matches(MARKER).count(), 1);
}

#[test]
fn the_kernel_reads_its_continuation_depth_from_the_uniforms() {
    for forbidden in [
        "SPECULAR_DEPTH",
        "LOBE_PICK_OVERRIDE",
        "DIELECTRIC_MS_MODE",
        "LIGHT_SELECTION_MODE",
        "ENABLE_SPECULAR",
        "DIELECTRIC_MS_SCALE",
    ] {
        assert!(
            !SHARED.contains(forbidden),
            "the production source still holds the diagnostic {forbidden}"
        );
    }
    assert!(
        SHARED.contains("glossy_bounces: u32"),
        "the uniforms carry the continuation depth"
    );
    assert!(
        SHARED.contains("uniforms.glossy_bounces"),
        "the continuation reads the uniform"
    );
}

#[test]
fn the_software_variant_needs_no_ray_query() {
    let source = tandoor_gpu::shader_source(true);
    for forbidden in [
        "wgpu_ray_query",
        "acceleration_structure",
        "triangle_starts",
    ] {
        assert!(
            !source.contains(forbidden),
            "the software source names {forbidden}"
        );
    }
    assert_one_copy(&source);
    validate(&source);
}

#[test]
fn the_hardware_variant_enables_ray_queries() {
    let source = tandoor_gpu::shader_source(false);
    for required in [
        "enable wgpu_ray_query",
        "acceleration_structure",
        "triangle_starts",
    ] {
        assert!(
            source.contains(required),
            "the hardware source lacks {required}"
        );
    }
    assert_one_copy(&source);
    validate(&source);
}
