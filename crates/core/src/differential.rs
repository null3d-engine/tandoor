//! Ray differentials for texture filtering.
//!
//! The formulas mirror Cycles `kernel/util/differential.h` in float precision.
//! A ray carries a compact surface footprint and a compact direction spread;
//! at a hit the surface footprint transfers through the ray length, the
//! triangle's tangent basis turns it into UV derivatives, and a non-specular
//! bounce widens the direction spread by the closure roughness.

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

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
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

/// Cycles' `make_orthonormals`: two unit vectors tangent to `normal`.
pub fn make_orthonormals(normal: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let first = if normal[0].abs() > normal[1].abs() {
        let span = normal[0] * normal[0] + normal[2] * normal[2];
        if span > 0.0 {
            let inverse = span.sqrt().recip();
            [normal[2] * inverse, 0.0, -normal[0] * inverse]
        } else {
            [1.0, 0.0, 0.0]
        }
    } else {
        let span = normal[1] * normal[1] + normal[2] * normal[2];
        if span > 0.0 {
            let inverse = span.sqrt().recip();
            [0.0, normal[2] * inverse, -normal[1] * inverse]
        } else {
            [0.0, 1.0, 0.0]
        }
    };
    let second = cross(normal, first);
    (first, second)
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
        // A unit tangent basis on a plane facing +z. make_orthonormals gives
        // (0,1,0) and (-1,0,0). With a world footprint of 2, dPdx = (0,2,0)
        // and dPdy = (-2,0,0). Solving against identity dPdu/dPdv gives
        // du = (0, -2) and dv = (2, 0).
        let derivatives =
            differential_dudv_compact([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 2.0, [0.0, 0.0, 1.0]);
        assert!(derivatives.du[0].abs() < 1e-6, "{derivatives:?}");
        assert!((derivatives.du[1] + 2.0).abs() < 1e-6, "{derivatives:?}");
        assert!((derivatives.dv[0] - 2.0).abs() < 1e-6, "{derivatives:?}");
        assert!(derivatives.dv[1].abs() < 1e-6, "{derivatives:?}");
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
