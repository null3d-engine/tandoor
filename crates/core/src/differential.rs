//! Ray differentials for texture filtering.
//!
//! The formulas mirror Cycles `kernel/util/differential.h` in float precision.
//! A ray carries a compact surface footprint and a compact direction spread;
//! at a hit the surface footprint transfers through the ray length, the
//! triangle's tangent basis turns it into UV derivatives, and a non-specular
//! bounce widens the direction spread by the closure roughness.

use crate::closure::make_orthonormals;
use crate::texture::UvDerivatives;

/// The angular spread a rough bounce adds to the ray direction differential.
pub const DIFFERENTIAL_WIDEN_SCALE: f32 = 1.0;

/// The primary surface's material UV derivatives and world footprint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PrimaryDifferentials {
    /// The material UV derivatives with respect to page texel axes.
    pub uv: UvDerivatives,
    /// The compact world-space footprint, the mean edge length of one page
    /// texel in world units.
    pub d_p_compact: f32,
}

/// Transfer a compact ray footprint to a hit at `ray_t`.
pub fn transfer_compact(ray_d_p: f32, ray_t: f32, ray_d_d: f32) -> f32 {
    ray_d_p + ray_t * ray_d_d
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(value: [f32; 3]) -> f32 {
    dot(value, value).sqrt()
}

fn scale(value: [f32; 3], factor: f32) -> [f32; 3] {
    [value[0] * factor, value[1] * factor, value[2] * factor]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// A triangle's world-space derivatives with respect to its material UVs.
pub fn triangle_dpdu_dpdv(
    positions: [[f32; 3]; 3],
    material_uvs: [[f32; 2]; 3],
) -> ([f32; 3], [f32; 3]) {
    let edge1 = sub(positions[1], positions[0]);
    let edge2 = sub(positions[2], positions[0]);
    let tangent1 = [
        material_uvs[1][0] - material_uvs[0][0],
        material_uvs[1][1] - material_uvs[0][1],
    ];
    let tangent2 = [
        material_uvs[2][0] - material_uvs[0][0],
        material_uvs[2][1] - material_uvs[0][1],
    ];
    let det = tangent1[0] * tangent2[1] - tangent2[0] * tangent1[1];
    if det.is_nan() || det.abs() <= 1e-20 {
        return ([0.0; 3], [0.0; 3]);
    }
    let inverse = 1.0 / det;
    let d_p_du = scale(
        sub(scale(edge1, tangent2[1]), scale(edge2, tangent1[1])),
        inverse,
    );
    let d_p_dv = scale(
        sub(scale(edge2, tangent1[0]), scale(edge1, tangent2[0])),
        inverse,
    );
    (d_p_du, d_p_dv)
}

/// Solve UV derivatives from two world-space surface derivatives.
///
/// Mirrors Cycles `differential_dudv`, including its axis projection and its
/// zero determinant result.
pub fn differential_dudv(
    d_p_du: [f32; 3],
    d_p_dv: [f32; 3],
    d_p_dx: [f32; 3],
    d_p_dy: [f32; 3],
    normal: [f32; 3],
) -> UvDerivatives {
    let mut d_p_du = d_p_du;
    let mut d_p_dv = d_p_dv;
    let mut d_p_dx = d_p_dx;
    let mut d_p_dy = d_p_dy;
    let xn = normal[0].abs();
    let yn = normal[1].abs();
    let zn = normal[2].abs();
    if zn < xn || zn < yn {
        if yn < xn || yn < zn {
            d_p_du[0] = d_p_du[1];
            d_p_dv[0] = d_p_dv[1];
            d_p_dx[0] = d_p_dx[1];
            d_p_dy[0] = d_p_dy[1];
        }
        d_p_du[1] = d_p_du[2];
        d_p_dv[1] = d_p_dv[2];
        d_p_dx[1] = d_p_dx[2];
        d_p_dy[1] = d_p_dy[2];
    }
    let det = d_p_du[0] * d_p_dv[1] - d_p_dv[0] * d_p_du[1];
    let inverse = if det != 0.0 { 1.0 / det } else { 0.0 };
    let du_dx = (d_p_dx[0] * d_p_dv[1] - d_p_dx[1] * d_p_dv[0]) * inverse;
    let dv_dx = (d_p_dx[1] * d_p_du[0] - d_p_dx[0] * d_p_du[1]) * inverse;
    let du_dy = (d_p_dy[0] * d_p_dv[1] - d_p_dy[1] * d_p_dv[0]) * inverse;
    let dv_dy = (d_p_dy[1] * d_p_du[0] - d_p_dy[0] * d_p_du[1]) * inverse;
    UvDerivatives {
        du: [du_dx, du_dy],
        dv: [dv_dx, dv_dy],
    }
}

/// Transfer a compact hit footprint to UV derivatives.
///
/// Mirrors `differential_dudv_compact`: expand the compact footprint around
/// the geometric normal and solve with the triangle's tangent derivatives.
pub fn differential_dudv_compact(
    d_p_du: [f32; 3],
    d_p_dv: [f32; 3],
    d_p: f32,
    normal: [f32; 3],
) -> UvDerivatives {
    let (tangent, bitangent) = make_orthonormals(normal);
    let d_p_dx = scale(tangent, d_p);
    let d_p_dy = scale(bitangent, d_p);
    differential_dudv(d_p_du, d_p_dv, d_p_dx, d_p_dy, normal)
}

/// Widen a direction differential after a rough bounce.
///
/// A smooth or mirror closure leaves the spread unchanged; a diffuse or rough
/// microfacet closure widens it to the square root of the averaged roughness
/// squared.
pub fn widen_dd(prev_d_d: f32, average_roughness_squared: f32) -> f32 {
    widen_dd_scaled(
        prev_d_d,
        average_roughness_squared,
        DIFFERENTIAL_WIDEN_SCALE,
    )
}

/// The widening rule with an explicit scale.
pub fn widen_dd_scaled(
    prev_d_d: f32,
    average_roughness_squared: f32,
    differential_widen_scale: f32,
) -> f32 {
    if average_roughness_squared > 0.0 {
        prev_d_d.max(differential_widen_scale * average_roughness_squared.sqrt())
    } else {
        prev_d_d
    }
}

/// Map the primary light-map texel footprint to material UV derivatives and a
/// world-space footprint.
///
/// One page texel step in light-map UV space maps through the triangle's
/// light-map Jacobian to barycentric weight changes, then through the
/// material UV set and the positions. The mapping handles two distinct UV sets
/// because both are evaluated on the same barycentric weights.
pub fn primary_differentials(
    light_uvs: [[f32; 2]; 3],
    material_uvs: [[f32; 2]; 3],
    positions: [[f32; 3]; 3],
    page_width: u32,
    page_height: u32,
) -> PrimaryDifferentials {
    let edge1 = [
        light_uvs[1][0] - light_uvs[0][0],
        light_uvs[1][1] - light_uvs[0][1],
    ];
    let edge2 = [
        light_uvs[2][0] - light_uvs[0][0],
        light_uvs[2][1] - light_uvs[0][1],
    ];
    let det = edge1[0] * edge2[1] - edge2[0] * edge1[1];
    if det.is_nan() || det.abs() <= 1e-20 {
        return PrimaryDifferentials {
            uv: UvDerivatives::ZERO,
            d_p_compact: 0.0,
        };
    }
    let inverse = 1.0 / det;
    let step_x = [1.0 / page_width.max(1) as f32, 0.0];
    let step_y = [0.0, 1.0 / page_height.max(1) as f32];
    let weight_step = |step: [f32; 2]| -> (f32, f32) {
        let l1 = (step[0] * edge2[1] - edge2[0] * step[1]) * inverse;
        let l2 = (edge1[0] * step[1] - step[0] * edge1[1]) * inverse;
        (l1, l2)
    };
    let (l1_x, l2_x) = weight_step(step_x);
    let (l1_y, l2_y) = weight_step(step_y);
    let material_du = [
        material_uvs[1][0] - material_uvs[0][0],
        material_uvs[1][1] - material_uvs[0][1],
    ];
    let material_dv = [
        material_uvs[2][0] - material_uvs[0][0],
        material_uvs[2][1] - material_uvs[0][1],
    ];
    let world_du = sub(positions[1], positions[0]);
    let world_dv = sub(positions[2], positions[0]);
    let derivative_x = add(scale(world_du, l1_x), scale(world_dv, l2_x));
    let derivative_y = add(scale(world_du, l1_y), scale(world_dv, l2_y));
    let du_dx = l1_x * material_du[0] + l2_x * material_dv[0];
    let dv_dx = l1_x * material_du[1] + l2_x * material_dv[1];
    let du_dy = l1_y * material_du[0] + l2_y * material_dv[0];
    let dv_dy = l1_y * material_du[1] + l2_y * material_dv[1];
    PrimaryDifferentials {
        uv: UvDerivatives {
            du: [du_dx, du_dy],
            dv: [dv_dx, dv_dy],
        },
        d_p_compact: 0.5 * (length(derivative_x) + length(derivative_y)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A light-map triangle, its material UVs and its corners, with no two
    /// equal edges and no edge along an axis.
    const LIGHT_UVS: [[f32; 2]; 3] = [[0.13, 0.21], [0.83, 0.37], [0.29, 0.91]];
    const MATERIAL_UVS: [[f32; 2]; 3] = [[0.4, -0.3], [1.9, 0.45], [0.75, 2.6]];
    const POSITIONS: [[f32; 3]; 3] = [[0.7, -1.2, 2.1], [3.4, 0.3, 1.2], [-0.8, 2.6, 4.7]];

    fn assert_close<const N: usize>(actual: [f32; N], expected: [f32; N], label: &str) {
        for (component, (a, e)) in actual.iter().zip(expected).enumerate() {
            assert!(
                (a - e).abs() <= 2e-5 * e.abs().max(0.1),
                "{label} component {component}: {actual:?} against {expected:?}"
            );
        }
    }

    /// The weighted sum of three corner values.
    fn blend<const N: usize>(corners: [[f32; N]; 3], weights: [f64; 3]) -> [f64; N] {
        std::array::from_fn(|axis| {
            corners
                .iter()
                .zip(weights)
                .map(|(corner, weight)| f64::from(corner[axis]) * weight)
                .sum()
        })
    }

    /// The barycentric weights of a point, as ratios of signed areas.
    fn weights_at(corners: [[f32; 2]; 3], point: [f64; 2]) -> [f64; 3] {
        let corners = corners.map(|corner| corner.map(f64::from));
        let area = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
            a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1])
        };
        let whole = area(corners[0], corners[1], corners[2]);
        [
            area(point, corners[1], corners[2]) / whole,
            area(corners[0], point, corners[2]) / whole,
            area(corners[0], corners[1], point) / whole,
        ]
    }

    /// Stepping one page texel across the light map and looking up the
    /// material coordinate and the position at both ends gives the primary
    /// derivatives, because all three maps are linear over the triangle.
    #[test]
    fn primary_differentials_match_a_one_texel_step() {
        let (width, height) = (5_u32, 3_u32);
        let start = [0.41, 0.47];
        let at = |point: [f64; 2]| {
            let weights = weights_at(LIGHT_UVS, point);
            (blend(MATERIAL_UVS, weights), blend(POSITIONS, weights))
        };
        let (uv, position) = at(start);
        let ends = [
            at([start[0] + 1.0 / f64::from(width), start[1]]),
            at([start[0], start[1] + 1.0 / f64::from(height)]),
        ];
        let step = |axis: usize| ends.map(|(end, _)| (end[axis] - uv[axis]) as f32);
        let edges = ends.map(|(_, end)| {
            let square: f64 = (0..3)
                .map(|axis| (end[axis] - position[axis]).powi(2))
                .sum();
            square.sqrt() as f32
        });

        let mapped = primary_differentials(LIGHT_UVS, MATERIAL_UVS, POSITIONS, width, height);
        assert_close(mapped.uv.du, step(0), "u");
        assert_close(mapped.uv.dv, step(1), "v");
        assert_close(
            [mapped.d_p_compact],
            [(edges[0] + edges[1]) / 2.0],
            "the mean edge",
        );
    }

    /// The tangents are the linear map from UV steps to world steps, so they
    /// carry both UV edges of the triangle onto its world edges. Two edges
    /// determine the map.
    #[test]
    fn triangle_tangents_carry_uv_edges_onto_world_edges() {
        let (d_p_du, d_p_dv) = triangle_dpdu_dpdv(POSITIONS, MATERIAL_UVS);
        for corner in [1, 2] {
            let u = MATERIAL_UVS[corner][0] - MATERIAL_UVS[0][0];
            let v = MATERIAL_UVS[corner][1] - MATERIAL_UVS[0][1];
            let carried: [f32; 3] = std::array::from_fn(|axis| d_p_du[axis] * u + d_p_dv[axis] * v);
            let edge: [f32; 3] =
                std::array::from_fn(|axis| POSITIONS[corner][axis] - POSITIONS[0][axis]);
            assert_close(carried, edge, "edge");
        }
        // UVs on one line give no map, and the tangents are zero, not a
        // division by zero.
        let line = [[0.25, 0.5], [0.5, 1.0], [1.0, 2.0]];
        assert_eq!(triangle_dpdu_dpdv(POSITIONS, line), ([0.0; 3], [0.0; 3]));
    }

    /// Build a world step from known UV steps and solve it back. The plane
    /// faces each axis in turn, and the components that tie follow Cycles'
    /// choice of the axis to drop: z unless x or y is larger, then the larger
    /// of the two, and y when they are equal. A step along the dropped axis
    /// does not count.
    #[test]
    fn uv_derivatives_solve_back_in_the_plane_of_every_dominant_axis() {
        let du = [0.35, -1.4];
        let dv = [0.9, 0.55];
        for (normal, dropped) in [
            ([0.0, 0.0, 1.0], 2),
            ([1.0, 0.0, 0.0], 0),
            ([0.0, -1.0, 0.0], 1),
            ([0.48, 0.6, 0.64], 2),
            ([-0.64, 0.6, 0.48], 0),
            ([0.64, 0.48, 0.6], 0),
            ([0.48, 0.64, -0.6], 1),
            ([0.6, -0.64, 0.48], 1),
            // Equal components.
            ([0.6, 0.4, 0.6], 2),
            ([0.4, 0.6, 0.6], 2),
            ([0.6, 0.6, 0.4], 1),
            ([0.5, 0.5, 0.5], 2),
        ] {
            // Two directions in the plane that are not perpendicular.
            let (tangent, bitangent) = make_orthonormals(normal);
            let in_plane = |a: f32, b: f32| add(scale(tangent, a), scale(bitangent, b));
            let d_p_du = in_plane(1.3, -0.4);
            let d_p_dv = in_plane(0.7, 2.1);
            let steps = [0, 1].map(|screen| {
                let mut step = add(scale(d_p_du, du[screen]), scale(d_p_dv, dv[screen]));
                step[dropped] += 3.0;
                step
            });
            let solved = differential_dudv(d_p_du, d_p_dv, steps[0], steps[1], normal);
            assert_close(solved.du, du, &format!("u at {normal:?}"));
            assert_close(solved.dv, dv, &format!("v at {normal:?}"));
        }
        // Two equal tangents have no inverse, and Cycles returns zero.
        let tangent = [0.3, 0.8, 0.0];
        assert_eq!(
            differential_dudv(tangent, tangent, [1.0, 2.0, 0.0], tangent, [0.0, 0.0, 1.0]),
            UvDerivatives::ZERO
        );
    }

    #[test]
    fn the_primary_footprint_maps_both_uv_sets_and_world_size() {
        let light_uvs = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let material_uvs = [[0.0, 0.0], [2.0, 0.0], [0.0, 3.0]];
        let positions = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 0.0, 2.0]];
        let mapped = primary_differentials(light_uvs, material_uvs, positions, 4, 2);
        // One page texel across is a quarter of the light-map U axis, which
        // moves material U by 2 * 1/4 and world X by 2 * 1/4.
        assert!((mapped.uv.du[0] - 0.5).abs() < 1e-6, "{:?}", mapped.uv);
        assert!(mapped.uv.dv[0].abs() < 1e-6, "{:?}", mapped.uv);
        // One page texel down is half the light-map V axis: material V by
        // 3 * 1/2, world Z by 2 * 1/2.
        assert!(mapped.uv.du[1].abs() < 1e-6, "{:?}", mapped.uv);
        assert!((mapped.uv.dv[1] - 1.5).abs() < 1e-6, "{:?}", mapped.uv);
        // Compact world footprint is half the sum of the two edge lengths:
        // X step 0.5 and Z step 1.0.
        assert!(
            (mapped.d_p_compact - 0.75).abs() < 1e-6,
            "{}",
            mapped.d_p_compact
        );
    }

    #[test]
    fn a_degenerate_primary_triangle_has_zero_differentials() {
        let mapped = primary_differentials(
            [[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]],
            [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            [[0.0; 3]; 3],
            4,
            4,
        );
        assert_eq!(mapped.uv, UvDerivatives::ZERO);
        assert_eq!(mapped.d_p_compact, 0.0);
    }

    #[test]
    fn a_compact_hit_footprint_transfers_and_solves_uv_derivatives() {
        assert_eq!(transfer_compact(0.5, 3.0, 0.25), 1.25);
        // Cycles expands the footprint along its own tangent pair: on a plane
        // facing +z the first axis is (1,1,1) x (0,0,1) = (1,-1,0) / sqrt(2)
        // and the second is the normal crossed with it, (1,1,0) / sqrt(2). An
        // identity dPdu/dPdv makes the UV derivatives those two axes, each two
        // footprints long.
        let derivatives =
            differential_dudv_compact([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 2.0, [0.0, 0.0, 1.0]);
        let side = std::f32::consts::SQRT_2;
        assert_close(derivatives.du, [side, side], "u");
        assert_close(derivatives.dv, [-side, side], "v");
    }

    #[test]
    fn triangle_tangents_match_the_geometry() {
        let positions = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 0.0, 3.0]];
        let uvs = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let (d_p_du, d_p_dv) = triangle_dpdu_dpdv(positions, uvs);
        assert!((d_p_du[0] - 2.0).abs() < 1e-6);
        assert!((d_p_dv[2] - 3.0).abs() < 1e-6);
        assert!(d_p_du[2].abs() < 1e-6 && d_p_dv[0].abs() < 1e-6);
    }

    #[test]
    fn widening_increases_with_roughness_and_keeps_a_mirror() {
        assert_eq!(widen_dd(0.0, 0.0), 0.0);
        assert_eq!(widen_dd(0.75, 0.0), 0.75);
        assert!((widen_dd(0.0, 0.25) - 0.5).abs() < 1e-6);
        assert!(widen_dd(0.0, 1.0) > widen_dd(0.0, 0.25));
        assert_eq!(widen_dd(2.0, 0.25), 2.0, "a wider spread never narrows");
        assert!((widen_dd_scaled(0.0, 1.0, 0.5) - 0.5).abs() < 1e-6);
    }
}
