//! Small vector and scalar helpers shared by the closure model.

pub type Color = [f32; 3];

pub const PI: f32 = std::f32::consts::PI;
pub const M_1_PI: f32 = std::f32::consts::FRAC_1_PI;
pub const M_2PI: f32 = std::f32::consts::TAU;
pub const M_PI_2: f32 = std::f32::consts::FRAC_PI_2;
pub const M_PI_4: f32 = std::f32::consts::FRAC_PI_4;

pub fn clamp(value: f32, low: f32, high: f32) -> f32 {
    value.min(high).max(low)
}

pub fn saturate(value: f32) -> f32 {
    clamp(value, 0.0, 1.0)
}

pub fn safe_sqrt(value: f32) -> f32 {
    value.max(0.0).sqrt()
}

pub fn safe_divide(a: f32, b: f32) -> f32 {
    if b == 0.0 { 0.0 } else { a / b }
}

pub fn safe_acos(value: f32) -> f32 {
    clamp(value, -1.0, 1.0).acos()
}

pub fn inverse_lerp(a: f32, b: f32, x: f32) -> f32 {
    (x - a) / (b - a)
}

pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = saturate((x - edge0) / (edge1 - edge0));
    t * t * (3.0 - 2.0 * t)
}

pub fn add(a: Color, b: Color) -> Color {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn sub(a: Color, b: Color) -> Color {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn mul(a: Color, b: Color) -> Color {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

pub fn scale(a: Color, s: f32) -> Color {
    [a[0] * s, a[1] * s, a[2] * s]
}

pub fn max_color(a: Color, b: Color) -> Color {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])]
}

pub fn min_color(a: Color, b: Color) -> Color {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])]
}

pub fn saturate_color(a: Color) -> Color {
    [saturate(a[0]), saturate(a[1]), saturate(a[2])]
}

pub fn one_minus_color(a: Color) -> Color {
    [1.0 - a[0], 1.0 - a[1], 1.0 - a[2]]
}

pub fn mix_color(a: Color, b: Color, t: f32) -> Color {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

pub fn pow_color(a: Color, exponent: f32) -> Color {
    [
        if a[0] > 0.0 { a[0].powf(exponent) } else { 0.0 },
        if a[1] > 0.0 { a[1].powf(exponent) } else { 0.0 },
        if a[2] > 0.0 { a[2].powf(exponent) } else { 0.0 },
    ]
}

pub fn average(a: Color) -> f32 {
    (a[0] + a[1] + a[2]) * (1.0 / 3.0)
}

pub fn reduce_max(a: Color) -> f32 {
    a[0].max(a[1]).max(a[2])
}

pub fn is_zero(a: Color) -> bool {
    a[0] == 0.0 && a[1] == 0.0 && a[2] == 0.0
}

pub fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn length_squared(a: [f32; 3]) -> f32 {
    dot(a, a)
}

pub fn length(a: [f32; 3]) -> f32 {
    length_squared(a).sqrt()
}

pub fn normalize(a: [f32; 3]) -> [f32; 3] {
    let len = length(a);
    if len > 0.0 {
        scale(a, 1.0 / len)
    } else {
        [0.0; 3]
    }
}

pub fn safe_normalize(a: [f32; 3]) -> [f32; 3] {
    let len = length(a);
    if len > 0.0 && len.is_finite() {
        scale(a, 1.0 / len)
    } else {
        [0.0; 3]
    }
}

pub fn safe_normalize_fallback(a: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len = length_squared(a);
    if len > 1e-20 && len.is_finite() {
        scale(a, 1.0 / len.sqrt())
    } else {
        fallback
    }
}

pub fn normalize_color(a: Color) -> Color {
    safe_normalize(a)
}

pub fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// Cycles' tangent-axis construction. The first axis is a deterministic
/// perpendicular chosen from the normal's components, and the second closes the
/// right-handed frame.
pub fn make_orthonormals(n: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let a = if n[0] != n[1] || n[0] != n[2] {
        [n[2] - n[1], n[0] - n[2], n[1] - n[0]]
    } else {
        [n[2] - n[1], n[0] + n[2], -n[1] - n[0]]
    };
    let a = normalize(a);
    let b = cross(n, a);
    (a, b)
}

/// Orthonormal basis from a supplied tangent; the tangent is projected onto
/// the plane perpendicular to the normal, matching `make_orthonormals_tangent`.
pub fn make_orthonormals_tangent(n: [f32; 3], tangent: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let b = safe_normalize(cross(n, tangent));
    if length_squared(b) < 0.99 {
        let (x, y) = make_orthonormals(n);
        return (x, y);
    }
    let a = cross(b, n);
    (a, b)
}

pub fn reflect(incident: [f32; 3], unit_normal: [f32; 3]) -> [f32; 3] {
    sub(
        incident,
        scale(unit_normal, 2.0 * dot(incident, unit_normal)),
    )
}

pub fn rotate_around_axis(p: [f32; 3], axis: [f32; 3], angle: f32) -> [f32; 3] {
    let costheta = angle.cos();
    let sintheta = angle.sin();
    let one_minus = 1.0 - costheta;
    [
        (costheta + one_minus * axis[0] * axis[0]) * p[0]
            + (one_minus * axis[0] * axis[1] - axis[2] * sintheta) * p[1]
            + (one_minus * axis[0] * axis[2] + axis[1] * sintheta) * p[2],
        (one_minus * axis[0] * axis[1] + axis[2] * sintheta) * p[0]
            + (costheta + one_minus * axis[1] * axis[1]) * p[1]
            + (one_minus * axis[1] * axis[2] - axis[0] * sintheta) * p[2],
        (one_minus * axis[0] * axis[2] - axis[1] * sintheta) * p[0]
            + (one_minus * axis[1] * axis[2] + axis[0] * sintheta) * p[1]
            + (costheta + one_minus * axis[2] * axis[2]) * p[2],
    ]
}

/// Cycles' `sample_uniform_disk`: a concentric square-to-disk map on [-1, 1].
pub fn sample_uniform_disk(rand: [f32; 2]) -> [f32; 2] {
    let a = 2.0 * rand[0] - 1.0;
    let b = 2.0 * rand[1] - 1.0;
    if a == 0.0 && b == 0.0 {
        return [0.0, 0.0];
    }
    let (r, phi) = if a * a > b * b {
        (a, M_PI_4 * (b / a))
    } else {
        (b, M_PI_2 - M_PI_4 * (a / b))
    };
    [r * phi.cos(), r * phi.sin()]
}

pub fn sample_cos_hemisphere(n: [f32; 3], rand: [f32; 2]) -> ([f32; 3], f32) {
    let disk = sample_uniform_disk(rand);
    let costheta = safe_sqrt(1.0 - (disk[0] * disk[0] + disk[1] * disk[1]));
    let (t, b) = make_orthonormals(n);
    (
        add(
            add(scale(t, disk[0]), scale(b, disk[1])),
            scale(n, costheta),
        ),
        costheta * M_1_PI,
    )
}

/// Cycles' `ensure_valid_specular_reflection`, used when a shading normal
/// differs from the geometric face normal.
pub fn ensure_valid_specular_reflection(
    ng_in: [f32; 3],
    i_in: [f32; 3],
    n_in: [f32; 3],
) -> [f32; 3] {
    let ng = safe_normalize_fallback(ng_in, [0.0, 0.0, 1.0]);
    let i = safe_normalize_fallback(i_in, [0.0, 0.0, 1.0]);
    let n = safe_normalize_fallback(n_in, ng);
    if length_squared(sub(ng, n)) < 1e-12 {
        return n;
    }
    let iz = dot(i, ng);
    if iz <= 0.0 {
        return n;
    }
    let r = sub(scale(n, 2.0 * dot(n, i)), i);
    let threshold = (0.9 * iz).min(0.01);
    if dot(ng, r) >= threshold {
        return n;
    }
    let projected = sub(n, scale(ng, dot(n, ng)));
    let x = safe_normalize_fallback(projected, n);
    let ix = dot(i, x);
    let a = ix * ix + iz * iz;
    if a <= 1e-12 {
        return n;
    }
    let b = 2.0 * (a + iz * threshold);
    let c = (threshold + iz).powi(2);
    let discriminant = (b * b - 4.0 * a * c).max(0.0).sqrt();
    let nz2 = clamp(
        if ix < 0.0 {
            0.25 * (b + discriminant) / a
        } else {
            0.25 * (b - discriminant) / a
        },
        0.0,
        1.0,
    );
    let nx = safe_sqrt(1.0 - nz2);
    let nz = safe_sqrt(nz2);
    add(scale(x, nx), scale(ng, nz))
}
