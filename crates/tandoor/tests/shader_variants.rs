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
        source.matches("fn light_tree_sample(").count(),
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

/// The names that a `let` of a loop's body gives and its `continuing` block
/// reads.
fn body_lets_in_continuing(source: &str) -> Vec<String> {
    let lines: Vec<&str> = source
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default().trim_end())
        .collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut found = Vec::new();
    for (start, line) in lines.iter().enumerate() {
        if line.trim() != "continuing {" {
            continue;
        }
        let head = lines[..start]
            .iter()
            .rposition(|above| above.trim() == "loop {" && indent(above) < indent(line))
            .expect("a continuing block belongs to a loop");
        let end = start
            + lines[start..]
                .iter()
                .position(|below| below.trim() == "}" && indent(below) == indent(line))
                .expect("the continuing block ends");
        let block = lines[start + 1..end].join("\n");
        let read = |name: &str| {
            block
                .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
                .any(|word| word.split('.').next() == Some(name))
        };
        for body in &lines[head + 1..start] {
            let Some(rest) = body.trim_start().strip_prefix("let ") else {
                continue;
            };
            let name = rest.split([' ', ':', '=']).next().unwrap_or_default();
            if read(name) {
                found.push(name.to_owned());
            }
        }
    }
    found
}

#[test]
fn a_continuing_block_reads_no_let_of_its_loop() {
    // The Metal writer puts the block ahead of the body. A call's result then
    // stops the writer, and any other `let` is worked out again from variables
    // that have changed, with no error.
    let faulty = "loop {\n    let step = a + b;\n    continuing {\n        a = step.x;\n    }\n}";
    assert_eq!(body_lets_in_continuing(faulty), ["step"]);
    let sound = "loop {\n    var step = a + b;\n    let x = 1;\n    continuing {\n        a = step.x;\n    }\n}";
    assert!(body_lets_in_continuing(sound).is_empty());
    for software in [true, false] {
        let source = tandoor_gpu::shader_source(software);
        assert!(source.contains("continuing {"), "software {software}");
        let found = body_lets_in_continuing(&source);
        assert!(found.is_empty(), "software {software}: {found:?}");
    }
}
