//! The shader's own walks of the hierarchy against a test of every triangle.
//!
//! Every ray meets several triangles in one plane, so rounding decides which
//! boxes a walk may skip. Neither walk may lose the first of the nearest ones.

mod common;

use bytemuck::{Pod, Zeroable, cast_slice};
use common::{Input, Probe};
use tandoor_core::bvh::Bvh;
use tandoor_core::light::Random;

const RAYS: usize = 4000;

/// The mesh that every triangle belongs to.
const MESH: u32 = 3;

/// Each case walks the hierarchy both ways and then tests every triangle.
const PROBE: &str = r#"
@group(0) @binding(50) var<storage, read> probe_paths: array<vec4f>;

@compute @workgroup_size(1)
fn probe_walks(@builtin(global_invocation_id) id: vec3u) {
    let origin = probe_paths[2u * id.x].xyz;
    let direction = probe_paths[2u * id.x + 1u].xyz;
    let whole = software_trace_ray(origin, direction, 1e30, 0xFFu);
    let mesh = local_trace_mesh(origin, direction, 1e30, 3u, NO_TRIANGLE, T_MIN);
    var first = NO_TRIANGLE;
    var nearest = 1e30;
    for (var index = 0u; index < arrayLength(&triangles); index = index + 1u) {
        let result = intersect_triangle(origin, direction, triangles[index]);
        if result.hit != 0u && result.t < nearest {
            nearest = result.t;
            first = index;
        }
    }
    out[id.x] = vec4f(
        bitcast<f32>(select(NO_TRIANGLE, whole.triangle, whole.hit != 0u)),
        bitcast<f32>(select(NO_TRIANGLE, mesh.triangle, mesh.hit != 0u)),
        bitcast<f32>(first),
        0.0,
    );
}
"#;

/// How far beyond a hit at 0.5625 a walk searches, for one ray and triangle.
const ROUNDING_PROBE: &str = r#"
@compute @workgroup_size(1)
fn probe_rounding(@builtin(global_invocation_id) id: vec3u) {
    let direction = vec3f(2.0, 2.0, 3.5) * (1.0 - 2.0 * f32(id.x));
    let rounding = distance_rounding(vec3f(1.0, 1.0, 3.0), direction, triangles[0], 0.5625);
    out[id.x] = vec4f(rounding / SLAB_ROUNDING, 0.0, 0.0, 0.0);
}
"#;

/// A triangle as the shader reads it.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ShaderTriangle {
    corners: [[f32; 4]; 3],
    normals_and_uvs: [[f32; 4]; 6],
    /// Material, mesh, shadow mask and a spare word.
    info: [u32; 4],
}

impl ShaderTriangle {
    fn new(corners: &[[f32; 3]; 3]) -> Self {
        Self {
            corners: corners.map(|[x, y, z]| [x, y, z, 0.0]),
            normals_and_uvs: [[0.0; 4]; 6],
            info: [0, MESH, 0xFF, 0],
        }
    }
}

/// A large square and 256 small ones that cover a part of it, on a plane with
/// the given slopes.
fn tiles(slope: [f32; 2]) -> Vec<[[f32; 3]; 3]> {
    let square = |x: [f32; 2], z: [f32; 2]| {
        let at = |x: f32, z: f32| [x, slope[0] * x + slope[1] * z, z];
        let [a, b] = [at(x[0], z[0]), at(x[1], z[0])];
        let [c, d] = [at(x[1], z[1]), at(x[0], z[1])];
        [[a, b, c], [a, c, d]]
    };
    let mut triangles = square([-6.0, 4.0], [-6.0, 4.0]).to_vec();
    for column in 0..16_u8 {
        for row in 0..16_u8 {
            let [x, z] = [column, row].map(|step| [step, step + 1].map(|at| f32::from(at) * 0.25));
            triangles.extend(square(x, z));
        }
    }
    triangles
}

#[test]
fn both_walks_find_the_first_of_the_nearest_triangles() {
    let Some(probe) = Probe::open(PROBE, "probe_walks", &[1, 7, 50]) else {
        return;
    };
    for slope in [[0.0, 0.0], [0.25, 0.5], [0.37, -0.21]] {
        let triangles = tiles(slope);
        let mut random = Random::new(23);
        let mut between = |low: f32, high: f32| low + (high - low) * random.uniform();
        let mut paths: Vec<[f32; 4]> = Vec::new();
        for index in 0..RAYS {
            // Every second ray aims at a corner of a small tile.
            let corner = triangles[2 + index % (triangles.len() - 2)][index % 3];
            let aim = if index % 2 == 0 {
                corner
            } else {
                let [x, z] = [between(0.1, 3.9), between(0.1, 3.9)];
                [x, slope[0] * x + slope[1] * z, z]
            };
            let away = [between(-1.0, 1.0), between(-1.0, 1.0), between(-1.0, 1.0)];
            let distance = between(0.5, 5.0);
            let origin: [f32; 3] = std::array::from_fn(|axis| aim[axis] + away[axis] * distance);
            let toward: [f32; 3] = std::array::from_fn(|axis| aim[axis] - origin[axis]);
            let length = toward.iter().map(|part| part * part).sum::<f32>().sqrt();
            let [x, y, z] = origin;
            paths.push([x, y, z, 0.0]);
            let [x, y, z] = toward.map(|part| part / length);
            paths.push([x, y, z, 0.0]);
        }
        let bvh = Bvh::build(&triangles);
        let mut hierarchy = vec![bvh.nodes().len() as u32];
        hierarchy.extend_from_slice(cast_slice(bvh.nodes()));
        hierarchy.extend_from_slice(bvh.order());
        let records: Vec<_> = triangles.iter().map(ShaderTriangle::new).collect();
        let inputs: [Input; 3] = [
            (1, cast_slice(&records)),
            (7, cast_slice(&hierarchy)),
            (50, cast_slice(&paths)),
        ];
        let found: Vec<[u32; 4]> = probe.run(&inputs, RAYS);
        let met = found.iter().filter(|hit| hit[2] != u32::MAX).count();
        assert!(met > RAYS * 9 / 10, "{met} rays meet a tile");
        for (ray, [whole, mesh, first, _]) in paths.chunks(2).zip(found) {
            assert_eq!(whole, first, "the whole scene, slope {slope:?}: {ray:?}");
            assert_eq!(mesh, first, "one mesh, slope {slope:?}: {ray:?}");
        }
    }
}

/// The ray and the triangle are those of the core's test
/// `the_rounding_of_a_distance_follows_the_terms_of_its_sum`.
#[test]
fn a_walk_searches_as_far_beyond_a_hit_as_the_core_does() {
    let Some(probe) = Probe::open(ROUNDING_PROBE, "probe_rounding", &[1]) else {
        return;
    };
    let triangle = ShaderTriangle::new(&[[3.0, -3.0, 7.0], [5.0, -5.0, 8.0], [4.0, 0.0, 6.0]]);
    let found: Vec<[f32; 4]> = probe.run(&[(1, cast_slice(&[triangle]))], 2);
    for [rounding, ..] in found {
        assert!((rounding - 78.75 / 32.0).abs() < 1e-5, "{rounding}");
    }
}
