//! The shader's blue-noise path sampler against the Rust reference.

mod common;

use bytemuck::cast_slice;
use common::Probe;
use tandoor_core::path_rng::{
    blue_noise_index, blue_noise_sequence_length, hash_float2_to_float2, hash_uint, hash_uint2,
    hash_uint3, page_rng_pixel, path_rng_1d, path_rng_2d, path_rng_3d, path_rng_4d,
};
use tandoor_gpu::shader_source;

const PROBE: &str = r#"
@group(0) @binding(50) var<storage, read> probe_params: array<vec4u>;

@compute @workgroup_size(1)
fn probe_sampler() {
    let index = probe_params[0].x;
    let dimension = probe_params[0].y;
    let one = path_rng_1d(index, dimension);
    let two = path_rng_2d(index, dimension);
    let three = path_rng_3d(index, dimension);
    let four = path_rng_4d(index, dimension);
    let hashed = hash_float2_to_float2(vec2f(0.5, 0.5));
    out[0] = vec4f(one, two.x, two.y, 0.0);
    out[1] = vec4f(three.x, three.y, three.z, 0.0);
    out[2] = four;
    out[3] = vec4f(
        bitcast<f32>(hash_uint(0u)),
        bitcast<f32>(hash_uint(1u)),
        bitcast<f32>(hash_uint2(3u, 4u)),
        bitcast<f32>(hash_uint3(3u, 4u, 5u)),
    );
    out[4] = vec4f(
        bitcast<f32>(0x3d7cf800u),
        hashed.x,
        hashed.y,
        bitcast<f32>(page_rng_pixel(0u, 0u, 1024u, 0u)),
    );
}
"#;

#[test]
fn the_shader_sampler_matches_the_rust_reference() {
    let Some(probe) = Probe::open(PROBE, "probe_sampler", &[50]) else {
        return;
    };
    let pixel = page_rng_pixel(1234, 456, 1024, 1);
    for (sample, dimension) in [(0u32, 0u32), (1023, 19), (1023, 35), (1023, 147), (42, 31)] {
        let index = blue_noise_index(pixel, sample, blue_noise_sequence_length(1024));
        let words: [u32; 4] = [index, dimension, 0, 0];
        let got: [u32; 20] = probe.run(&[(50, cast_slice(&words))], 1)[0];
        let two = path_rng_2d(index, dimension).map(f32::to_bits);
        let three = path_rng_3d(index, dimension).map(f32::to_bits);
        let four = path_rng_4d(index, dimension).map(f32::to_bits);
        let expected = [
            path_rng_1d(index, dimension).to_bits(),
            two[0],
            two[1],
            0,
            three[0],
            three[1],
            three[2],
            0,
            four[0],
            four[1],
            four[2],
            four[3],
        ];
        assert_eq!(got[..12], expected, "index {index} dim {dimension}");
        let hashed = hash_float2_to_float2([0.5, 0.5]);
        assert_eq!(
            got[12..20],
            [
                hash_uint(0),
                hash_uint(1),
                hash_uint2(3, 4),
                hash_uint3(3, 4, 5),
                0x3d7c_f800,
                hashed[0].to_bits(),
                hashed[1].to_bits(),
                page_rng_pixel(0, 0, 1024, 0),
            ]
        );
    }
}

#[test]
fn the_sampler_probe_source_validates() {
    let source = format!("{}{}", shader_source(true), PROBE);
    let module = naga::front::wgsl::parse_str(&source).expect("the sampler probe parses");
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    validator
        .validate(&module)
        .expect("the sampler probe validates");
}
