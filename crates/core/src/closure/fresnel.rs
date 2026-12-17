//! Fresnel curves used by the Principled closures: real dielectric Fresnel,
//! Generalized Schlick, the F82-Tint conductor, and the thin-film Airy
//! summation with the Cycles sensitivity table.

pub use super::math::Color;
use super::math::{
    add, average, clamp, mul, one_minus_color, pow_color, safe_divide, safe_sqrt, saturate, scale,
    smoothstep,
};
use super::thin_film_sensitivity;

/// The thin-film stack on a Fresnel interface.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FresnelThinFilm {
    /// The film thickness in nanometres.
    pub thickness: f32,
    /// The film index of refraction.
    pub ior: f32,
}

impl FresnelThinFilm {
    pub fn is_valid(&self) -> bool {
        self.thickness > super::THINFILM_THICKNESS_CUTOFF
    }
}

/// The normal-incidence reflectance F0 for an index of refraction.
pub fn f0_from_ior(ior: f32) -> f32 {
    let ratio = (ior - 1.0) / (ior + 1.0);
    ratio * ratio
}

/// The index of refraction recovered from a normal-incidence reflectance.
pub fn ior_from_f0(f0: f32) -> f32 {
    let root = f0.clamp(0.0, 0.99).sqrt();
    (1.0 + root) / (1.0 - root)
}

/// The ior table coordinate Cycles uses for the directional-albedo tables.
pub fn ior_to_z_index(ior: f32) -> f32 {
    ((ior - 1.0) / (ior + 1.0)).abs().sqrt()
}

/// The mu table coordinate Cycles uses for the directional-albedo tables.
pub fn mu_to_y_index(mu: f32) -> f32 {
    safe_sqrt(mu)
}

/// The polarized reflectances and phase shifts at a dielectric interface.
#[derive(Debug, Clone, Copy)]
pub struct PolarizedFresnel {
    pub r_s: f32,
    pub r_p: f32,
    pub cos_theta_t: Option<f32>,
    pub phasor: [f32; 2],
    pub tir: bool,
}

pub fn fresnel_dielectric_polarized(cos_theta_i: f32, eta: f32) -> PolarizedFresnel {
    let eta_cos_theta_t_sq = eta * eta - (1.0 - cos_theta_i * cos_theta_i);
    if eta_cos_theta_t_sq <= 0.0 {
        return PolarizedFresnel {
            r_s: 1.0,
            r_p: 1.0,
            cos_theta_t: None,
            phasor: [1.0, 1.0],
            tir: true,
        };
    }
    let cosine = cos_theta_i.abs();
    let cos_theta_t = -safe_sqrt(eta_cos_theta_t_sq) / eta;
    let r_s = (cosine + eta * cos_theta_t) / (cosine - eta * cos_theta_t);
    let r_p = (cos_theta_t + eta * cosine) / (eta * cosine - cos_theta_t);
    PolarizedFresnel {
        r_s: r_s * r_s,
        r_p: r_p * r_p,
        cos_theta_t: Some(cos_theta_t),
        phasor: [
            if r_s >= 0.0 { 1.0 } else { -1.0 },
            if r_p >= 0.0 { 1.0 } else { -1.0 },
        ],
        tir: false,
    }
}

/// The unpolarised dielectric Fresnel reflectance, from the Fresnel equations.
pub fn fresnel_dielectric(cosine: f32, eta: f32) -> f32 {
    let polarized = fresnel_dielectric_polarized(cosine, eta);
    0.5 * (polarized.r_s + polarized.r_p)
}

/// The unpolarised dielectric Fresnel reflectance and the transmitted cosine.
pub fn fresnel_dielectric_with_cos_t(cosine: f32, eta: f32) -> (f32, Option<f32>) {
    let polarized = fresnel_dielectric_polarized(cosine, eta);
    (0.5 * (polarized.r_s + polarized.r_p), polarized.cos_theta_t)
}

/// The average single-scattering dielectric Fresnel fit Cycles uses for energy
/// compensation.
pub fn fresnel_dielectric_fss(eta: f32) -> f32 {
    if eta < 1.0 {
        0.997118 + eta * (0.1014 - eta * (0.965241 + eta * 0.130607))
    } else {
        (eta - 1.0) / (4.08567 + 1.00071 * eta)
    }
}

/// The exact dielectric Fresnel remapped through Generalized Schlick.
pub fn generalized_schlick_fresnel(cosine: f32, eta: f32, f0: f32) -> f32 {
    let (f_real, _) = fresnel_dielectric_with_cos_t(cosine, eta);
    let f0_real = f0_from_ior(eta);
    let s = clamp((f_real - f0_real) / (1.0 - f0_real), 0.0, 1.0);
    f0 + (1.0 - f0) * s
}

/// The Generalized-Schlick reflectance per channel with the real dielectric
/// curve remapped between its normal-incidence reflectance and one.
///
/// The argument `ior` is the effective interface IOR (the closed-glass lobe can
/// pass a backface-inverted or dispersed IOR here). When `thin_film` is active,
/// the Airy summation evaluates each channel and the F0 scaling follows
/// Cycles' Generalized Schlick thin-film branch.
pub fn generalized_schlick_fresnel_rgb(
    cosine: f32,
    ior: f32,
    f0: Color,
    f90: Color,
    thin_film: FresnelThinFilm,
) -> (Color, Option<f32>) {
    if thin_film.is_valid() {
        let mut result = [0.0_f32; 3];
        let mut last_cos_t = None;
        for (channel, slot) in result.iter_mut().enumerate() {
            let (value, cos_t) =
                fresnel_iridescence_channel_dielectric(channel, 1.0, thin_film, ior, cosine);
            *slot = value;
            if cos_t.is_some() {
                last_cos_t = cos_t;
            }
        }
        let f0_real = f0_from_ior(ior);
        if f0_real > 1e-5 && result != [1.0; 3] {
            for channel in 0..3 {
                let s = saturate((result[channel] - 1.0) / (f0_real - 1.0));
                let factor = if f0_real > 0.0 {
                    f0[channel] / f0_real
                } else {
                    0.0
                };
                result[channel] *= 1.0 + (factor - 1.0) * s;
            }
        }
        return (result, last_cos_t);
    }
    let (f_real, cos_t) = fresnel_dielectric_with_cos_t(cosine, ior);
    let f0_real = f0_from_ior(ior);
    let denominator = 1.0 - f0_real;
    let s = if denominator != 0.0 {
        saturate((f_real - f0_real) / denominator)
    } else {
        0.0
    };
    (
        std::array::from_fn(|channel| f0[channel] + (f90[channel] - f0[channel]) * s),
        cos_t,
    )
}

/// The Generalized-Schlick reflectance for the regular exponent parameter.
///
/// This is not used by the Principled nodes (which use the real-curve remap),
/// but it is exposed for the closure oracle and completeness.
pub fn generalized_schlick_fresnel_power(
    cosine: f32,
    ior: f32,
    f0: Color,
    f90: Color,
    exponent: f32,
) -> Option<Color> {
    let cos_theta_t_sq = 1.0 - (1.0 - cosine * cosine) / (ior * ior);
    if cos_theta_t_sq <= 0.0 {
        return None;
    }
    let cos_theta_t = cos_theta_t_sq.sqrt();
    let fresnel_angle = if ior < 1.0 { cos_theta_t } else { cosine };
    let s = (1.0 - fresnel_angle).max(0.0).powf(exponent);
    Some(std::array::from_fn(|channel| {
        f0[channel] + (f90[channel] - f0[channel]) * s
    }))
}

/// The F82-Tint B term from a tint target at the 82-degree angle.
pub fn fresnel_f82tint_b(f0: Color, tint: Color) -> Color {
    if tint == [1.0; 3] {
        return [0.0; 3];
    }
    let f = 6.0 / 7.0;
    let f5 = f * f * f * f * f;
    let factor = 7.0 / (f5 * f);
    std::array::from_fn(|channel| {
        let base = clamp(f0[channel], 0.0, 1.0);
        let schlick = base + (1.0 - base) * f5;
        schlick * factor * (1.0 - tint[channel])
    })
}

/// The conductor F82 average used for energy compensation.
pub fn fresnel_f82_fss(f0: Color, b: Color) -> Color {
    std::array::from_fn(|channel| {
        let base = clamp(f0[channel], 0.0, 1.0);
        base + (1.0 - base) / 21.0 - b[channel] * (1.0 / 126.0)
    })
}

/// The F82-Tint conductor Fresnel with a white tint, which reduces to
/// Schlick's polynomial.
pub fn conductor_fresnel(cosine: f32, f0: Color) -> Color {
    conductor_fresnel_f82(cosine, f0, [0.0; 3])
}

/// The F82-Tint conductor Fresnel at one cosine.
pub fn conductor_fresnel_f82(cosine: f32, f0: Color, b: Color) -> Color {
    let s = clamp(1.0 - clamp(cosine, 0.0, 1.0), 0.0, 1.0);
    let s2 = s * s;
    let s5 = s2 * s2 * s;
    let cosi = clamp(cosine, 0.0, 1.0);
    std::array::from_fn(|channel| {
        let base = clamp(f0[channel], 0.0, 1.0);
        let schlick = base + (1.0 - base) * s5;
        clamp(schlick - b[channel] * cosi * s5 * s, 0.0, 1.0)
    })
}

/// The average single-scattering conductor Fresnel used for energy
/// compensation, with a white tint.
pub fn conductor_fss(f0: Color) -> Color {
    fresnel_f82_fss(f0, [0.0; 3])
}

/// A complex scalar value for the thin-film phasors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Complex {
    pub re: f32,
    pub im: f32,
}

impl Complex {
    pub const fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }

    pub fn times(self, other: Self) -> Self {
        Self {
            re: self.re * other.re - self.im * other.im,
            im: self.re * other.im + self.im * other.re,
        }
    }

    pub fn scale(self, factor: f32) -> Self {
        Self {
            re: self.re * factor,
            im: self.im * factor,
        }
    }
}

/// The dielectric-conductor Fresnel reflectances and phase phasors.
///
/// This follows `fresnel_conductor_polarized`: with a non-negative `f82` the
/// reflectances use the F82 model scaled to the film IOR while the phases still
/// come from the complex substrate indices, exactly as the thin-film metal path
/// needs.
#[allow(clippy::too_many_arguments)]
pub fn fresnel_conductor_polarized(
    cosi: f32,
    ambient_ior: f32,
    eta2: f32,
    k2: f32,
    f82: f32,
) -> (f32, f32, Complex, Complex) {
    let eta1 = ambient_ior;
    let eta1_sq = eta1 * eta1;
    let eta2_sq = eta2 * eta2;
    let k2_sq = k2 * k2;
    let two_eta2_k2 = 2.0 * eta2 * k2;

    let t1 = eta2_sq - k2_sq - eta1_sq * (1.0 - cosi * cosi);
    let t2 = (t1 * t1 + two_eta2_k2 * two_eta2_k2).sqrt();
    let u_sq = (0.5 * (t2 + t1)).max(0.0);
    let v_sq = (0.5 * (t2 - t1)).max(0.0);
    let u = u_sq.sqrt();
    let v = v_sq.sqrt();

    let (r_s, r_p) = if f82 >= 0.0 {
        let n = eta2 / eta1;
        let k_sq = (k2 / eta1) * (k2 / eta1);
        let f0 = ((n - 1.0).powi(2) + k_sq) / ((n + 1.0).powi(2) + k_sq);
        let b = fresnel_f82_b_scalar(f0, f82);
        let r = fresnel_f82_scalar(cosi, f0, b);
        (r, r)
    } else {
        let r_s = safe_divide(
            (eta1 * cosi - u).powi(2) + v_sq,
            (eta1 * cosi + u).powi(2) + v_sq,
        );
        let t3 = (eta2_sq - k2_sq) * cosi;
        let t4 = two_eta2_k2 * cosi;
        let r_p = safe_divide(
            (t3 - eta1 * u).powi(2) + (t4 - eta1 * v).powi(2),
            (t3 + eta1 * u).powi(2) + (t4 + eta1 * v).powi(2),
        );
        (r_s, r_p)
    };

    let re_s = -u_sq - v_sq + (eta1 * cosi).powi(2);
    let im_s = -2.0 * eta1 * cosi * v;
    let mag_s = (re_s * re_s + im_s * im_s).sqrt();
    let phasor_s = if mag_s == 0.0 {
        Complex::new(1.0, 0.0)
    } else {
        Complex::new(re_s / mag_s, im_s / mag_s)
    };

    let re_p = ((eta2_sq + k2_sq) * cosi).powi(2) - eta1_sq * (u_sq + v_sq);
    let im_p = 2.0 * eta1 * cosi * (two_eta2_k2 * u - (eta2_sq - k2_sq) * v);
    let mag_p = (re_p * re_p + im_p * im_p).sqrt();
    let phasor_p = if mag_p == 0.0 {
        Complex::new(1.0, 0.0)
    } else {
        Complex::new(re_p / mag_p, im_p / mag_p)
    };

    (r_s, r_p, phasor_s, phasor_p)
}

fn fresnel_f82_b_scalar(f0: f32, f82: f32) -> f32 {
    let f = 6.0 / 7.0;
    let f5 = f * f * f * f * f;
    let schlick = f0 + (1.0 - f0) * f5;
    (7.0 / (f5 * f)) * (schlick - f82)
}

fn fresnel_f82_scalar(cosi: f32, f0: f32, b: f32) -> f32 {
    let s = saturate(1.0 - cosi);
    let s5 = s * s * s * s * s;
    let schlick = f0 + (1.0 - f0) * s5;
    clamp(schlick - b * cosi * s5 * s, 0.0, 1.0)
}

fn airy_summation(channel: usize, r12: f32, r23: f32, opd: f32, phasor: Complex) -> f32 {
    let t121 = 1.0 - r12;
    let r123 = r12 * r23;
    let r123_sqrt = (r123).max(0.0).sqrt();
    let rs = t121 * t121 * r23 / (1.0 - r123);
    let mut accumulator = phasor;
    let mut result = rs + r12;
    let mut cm = rs - t121;
    for m in 1..4 {
        cm *= r123_sqrt;
        let (real, imag) = thin_film_sensitivity(channel, m as f32 * opd);
        result += cm * 2.0 * (accumulator.re * real + accumulator.im * imag);
        accumulator = accumulator.times(phasor);
    }
    result
}

/// One dielectric thin-film channel's reflectance and the bottom-interface
/// transmitted cosine, if the interface is not at total internal reflection.
fn fresnel_iridescence_channel_dielectric(
    channel: usize,
    ambient_ior: f32,
    thin_film: FresnelThinFilm,
    substrate_n: f32,
    cos_theta_1: f32,
) -> (f32, Option<f32>) {
    let film_ior = if thin_film.thickness < 1.0 {
        ambient_ior + (thin_film.ior - ambient_ior) * smoothstep(0.0, 1.0, thin_film.thickness)
    } else {
        thin_film.ior
    };
    let top = fresnel_dielectric_polarized(cos_theta_1, film_ior / ambient_ior);
    if top.tir {
        return (1.0, None);
    }
    let cos_theta_2 = top.cos_theta_t.expect("a non-TIR interface has a cosine");
    let bottom = fresnel_dielectric_polarized(-cos_theta_2, substrate_n / film_ior);
    if bottom.tir {
        return (1.0, None);
    }
    let r23_s = bottom.r_s;
    let r23_p = bottom.r_p;
    let opd = -2.0 * film_ior * thin_film.thickness * cos_theta_2;
    let phasor_s = Complex::new(bottom.phasor[0] * -top.phasor[0], 0.0);
    let phasor_p = Complex::new(bottom.phasor[1] * -top.phasor[1], 0.0);
    let r_s = airy_summation(channel, top.r_s, r23_s, opd, phasor_s);
    let r_p = airy_summation(channel, top.r_p, r23_p, opd, phasor_p);
    (saturate(0.5 * (r_s + r_p)), bottom.cos_theta_t)
}

fn fresnel_iridescence_channel_conductor(
    channel: usize,
    ambient_ior: f32,
    thin_film: FresnelThinFilm,
    substrate_n: f32,
    substrate_k: f32,
    f82: f32,
    cos_theta_1: f32,
) -> f32 {
    let film_ior = if thin_film.thickness < 1.0 {
        ambient_ior + (thin_film.ior - ambient_ior) * smoothstep(0.0, 1.0, thin_film.thickness)
    } else {
        thin_film.ior
    };
    let top = fresnel_dielectric_polarized(cos_theta_1, film_ior / ambient_ior);
    if top.tir {
        return 1.0;
    }
    let cos_theta_2 = top.cos_theta_t.expect("a non-TIR interface has a cosine");
    let (r23_s, r23_p, phasor23_s, phasor23_p) =
        fresnel_conductor_polarized(-cos_theta_2, film_ior, substrate_n, substrate_k, f82);
    let opd = -2.0 * film_ior * thin_film.thickness * cos_theta_2;
    let phasor_s = phasor23_s.scale(-top.phasor[0]);
    let phasor_p = phasor23_p.scale(-top.phasor[1]);
    let r_s = airy_summation(channel, top.r_s, r23_s, opd, phasor_s);
    let r_p = airy_summation(channel, top.r_p, r23_p, opd, phasor_p);
    saturate(0.5 * (r_s + r_p))
}

/// The thin-film dielectric Fresnel for one channel, exposed for the closure
/// oracle.
pub fn thin_film_dielectric_channel(
    channel: usize,
    ambient_ior: f32,
    thin_film: FresnelThinFilm,
    substrate_n: f32,
    cos_theta: f32,
) -> f32 {
    fresnel_iridescence_channel_dielectric(channel, ambient_ior, thin_film, substrate_n, cos_theta)
        .0
}

/// The thin-film conductor Fresnel for one channel, exposed for the oracle.
#[allow(clippy::too_many_arguments)]
pub fn thin_film_conductor_channel(
    channel: usize,
    ambient_ior: f32,
    thin_film: FresnelThinFilm,
    substrate_n: f32,
    substrate_k: f32,
    f82: f32,
    cos_theta: f32,
) -> f32 {
    fresnel_iridescence_channel_conductor(
        channel,
        ambient_ior,
        thin_film,
        substrate_n,
        substrate_k,
        f82,
        cos_theta,
    )
}

/// The Cauch-approximated thin-film metal indices from a perpendicular
/// reflectance and its F82 target: the `Artist Friendly Metallic Fresnel`
/// conversion Cycles applies before the Airy summation.
pub fn conductor_nk_from_f0_f82(f0: Color, b: Color) -> (Color, Color, Color) {
    let mut n_out = [0.0_f32; 3];
    let mut k_out = [0.0_f32; 3];
    let mut g_out = [0.0_f32; 3];
    for channel in 0..3 {
        let base = clamp(f0[channel], 0.0, 1.0);
        let g = {
            let s = saturate(1.0 - 1.0 / 7.0);
            let s5 = s * s * s * s * s;
            let schlick = base + (1.0 - base) * s5;
            clamp(schlick - b[channel] * (1.0 / 7.0) * s5 * s, 0.0, 1.0)
        };
        let r = base.min(0.999);
        let sqrt_r = r.sqrt();
        let n_bright = (1.0 + sqrt_r) / (1.0 - sqrt_r);
        let n_dark = (1.0 - r) / (1.0 + r);
        let n = n_bright + (n_dark - n_bright) * g;
        let k_sq = (r * (n + 1.0).powi(2) - (n - 1.0).powi(2)) / (1.0 - r);
        let k = safe_sqrt(k_sq);
        n_out[channel] = n;
        k_out[channel] = k;
        g_out[channel] = g;
    }
    (n_out, k_out, g_out)
}

/// The Cauchy dispersion formula Cycles applies to a transmissive glass IOR
/// in RGB dispersion mode. `ior` is the material IOR after the closure's
/// front/backface flip; the Cycles helper flips a backface value back to the
/// material IOR before evaluating the Cauchy curve and flips the result again.
/// A zero inverse Abbe number leaves the effective IOR unchanged.
pub fn glass_ior_at_wavelength(
    ior: f32,
    inv_abbe: f32,
    wavelength_um: f32,
    backfacing: bool,
) -> f32 {
    let effective = if backfacing { 1.0 / ior } else { ior };
    if inv_abbe == 0.0 {
        return effective;
    }
    let eta = if backfacing {
        1.0 / effective
    } else {
        effective
    };
    let lambda_d = 0.5876_f32;
    let lambda_c = 0.6563_f32;
    let lambda_f = 0.4861_f32;
    let fac = 1.0 / (1.0 / (lambda_f * lambda_f) - 1.0 / (lambda_c * lambda_c));
    let inv_lambda_d_sq = 1.0 / (lambda_d * lambda_d);
    let b = (eta - 1.0) * inv_abbe * fac;
    let a = eta - b * inv_lambda_d_sq;
    let value = a + b / (wavelength_um * wavelength_um);
    if backfacing { 1.0 / value } else { value }
}

/// One sampled wavelength and its sampling density from the Cycles D65
/// luminance fit.
#[allow(clippy::excessive_precision, clippy::inconsistent_digit_grouping)]
pub fn sample_wavelength(rand: f32) -> (f32, f32) {
    const A: f32 = 21.713_484_445_648_51;
    const X0: f32 = 0.555_486_790_583_425_8;
    const Y0: f32 = 0.021_659_159_132_699_574;
    const N: f32 = 0.970_763_329_486_318_3;
    let r = (N * rand.clamp(0.0, 0.999_999) + Y0).clamp(1.0e-7, 1.0 - 1.0e-7);
    let mut probability = A * r * (1.0 - r);
    probability *= (0.78f32 - 0.38f32) / N;
    let wavelength = -(1.0 / r - 1.0).ln() / A + X0;
    (wavelength.clamp(0.38, 0.78), probability)
}

/// Convert one wavelength in micrometers to linear RGB with the D65
/// illuminant, using the Cycles CIE table and working-space matrix.
#[allow(clippy::excessive_precision, clippy::inconsistent_digit_grouping)]
pub fn wavelength_to_rgb_d65(wavelength_um: f32) -> Color {
    use super::{TABLE_CIE_COLOR_MATCH, TABLE_CIE_D65_SPD, thin_film_sensitivity};
    let _ = thin_film_sensitivity;
    let raw = (wavelength_um - 0.38) / 0.005;
    let index = raw.floor();
    let fraction = raw - index;
    let i = index as isize;
    if !(0..80).contains(&i) {
        return [0.0; 3];
    }
    let i = i as usize;
    let row0 = &TABLE_CIE_COLOR_MATCH[3 * i..3 * i + 3];
    let row1 = &TABLE_CIE_COLOR_MATCH[3 * (i + 1)..3 * (i + 1) + 3];
    let mut xyz = [0.0_f32; 3];
    for channel in 0..3 {
        xyz[channel] = row0[channel] + (row1[channel] - row0[channel]) * fraction;
    }
    let spd = TABLE_CIE_D65_SPD[i] + (TABLE_CIE_D65_SPD[i + 1] - TABLE_CIE_D65_SPD[i]) * fraction;
    let scale = spd * 0.037_855_282_425_880_43;
    for value in &mut xyz {
        *value *= scale;
    }
    const XYZ_TO_RGB: [[f32; 3]; 3] = [
        [3.240_969_9, -1.537_383_2, -0.498_610_8],
        [-0.969_243_6, 1.875_967_5, 0.041_555_1],
        [0.055_630_1, -0.203_977_0, 1.056_971_5],
    ];
    std::array::from_fn(|row| {
        XYZ_TO_RGB[row][0] * xyz[0] + XYZ_TO_RGB[row][1] * xyz[1] + XYZ_TO_RGB[row][2] * xyz[2]
    })
}

/// The Cycles RGB dispersion throughput weight at one sampled wavelength:
/// the D65 colour divided by the sampling density.
pub fn dispersion_throughput_weight(wavelength_um: f32, probability: f32) -> Color {
    let rgb = wavelength_to_rgb_d65(wavelength_um);
    let inverse = if probability > 0.0 {
        1.0 / probability
    } else {
        0.0
    };
    [rgb[0] * inverse, rgb[1] * inverse, rgb[2] * inverse]
}

/// The slab tint used by the coat and the thin-wall glass: Beer-Lambert
/// absorption at the given incident cosine.
pub fn slab_color_at_angle(color: Color, cos_theta_i: f32, ior: f32) -> Color {
    let denominator = ior * ior - (1.0 - cos_theta_i * cos_theta_i);
    let optical_depth = if denominator > 0.0 {
        ior / denominator.sqrt()
    } else {
        0.0
    };
    pow_color(color, optical_depth)
}

/// The thin-glass slab transmittance alpha: the double-refraction roughness
/// mapping Cycles applies to the transmitted lobe.
pub fn thin_glass_transmission_alpha(alpha: f32, eta: f32) -> f32 {
    saturate(alpha * 3.4 * (eta - 1.0) * (eta - 0.5).powi(2) / (eta * eta * eta))
}

/// A Fresnel reflectance and transmittance pair.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FresnelCoeff {
    pub reflectance: Color,
    pub transmittance: Color,
}

impl FresnelCoeff {
    pub fn new(reflectance: Color, transmittance: Color) -> Self {
        Self {
            reflectance,
            transmittance,
        }
    }

    pub fn from_flags(reflective: bool, refractive: bool) -> Self {
        Self {
            reflectance: if reflective { [1.0; 3] } else { [0.0; 3] },
            transmittance: if refractive { [1.0; 3] } else { [0.0; 3] },
        }
    }

    pub fn multiply(self, other: Self) -> Self {
        Self {
            reflectance: mul(self.reflectance, other.reflectance),
            transmittance: mul(self.transmittance, other.transmittance),
        }
    }

    /// The component-wise Fresnel split: each channel's reflectance is scaled
    /// by its Fresnel value and its transmittance by one minus that value.
    pub fn split(self, f: Color) -> Self {
        Self {
            reflectance: mul(self.reflectance, f),
            transmittance: mul(self.transmittance, one_minus_color(f)),
        }
    }

    pub fn sum(self) -> Color {
        add(self.reflectance, self.transmittance)
    }

    pub fn is_zero(self) -> bool {
        self.reflectance == [0.0; 3] && self.transmittance == [0.0; 3]
    }
}

/// The thin-wall glass front/back Fresnel with internal reflection summation.
///
/// The `reflection_tint`, `transmission_tint` pair matches the Principled call
/// `{specular_tint, clamped_base_color}`: the reflection F0 uses the specular
/// tint, and the two slab passes attenuate the transmitted colour at the
/// refracted angle.
pub fn thin_glass_fresnel(
    ior: f32,
    specular_tint: Color,
    transmission_tint: Color,
    thin_film: FresnelThinFilm,
    cos_theta_i: f32,
) -> FresnelCoeff {
    let f0 = scale(specular_tint, f0_from_ior(ior));
    let (front_f, cos_theta_t) =
        generalized_schlick_fresnel_rgb(cos_theta_i, ior, f0, [1.0; 3], thin_film);
    let front = FresnelCoeff::from_flags(true, true).split(front_f);
    if front.is_zero() {
        return front;
    }
    let cos_t = cos_theta_t.unwrap_or(0.0);
    let color = if cos_t == 0.0 {
        [0.0; 3]
    } else {
        pow_color(transmission_tint, -1.0 / cos_t)
    };
    let back = if thin_film.is_valid() {
        let mut adjusted = thin_film;
        adjusted.ior *= 1.0 / ior;
        let (back_f, _) =
            generalized_schlick_fresnel_rgb(-cos_t, 1.0 / ior, f0, [1.0; 3], adjusted);
        FresnelCoeff::from_flags(true, true).split(back_f)
    } else {
        front
    };
    let back_reflectance_color = mul(back.reflectance, color);
    let denominator = one_minus_color(mul(back_reflectance_color, back_reflectance_color));
    let numerator = mul(mul(color, front.transmittance), back.transmittance);
    let transmittance =
        std::array::from_fn(|channel| safe_divide(numerator[channel], denominator[channel]));
    let reflectance = add(
        front.reflectance,
        mul(mul(transmittance, back.reflectance), color),
    );
    FresnelCoeff::new(reflectance, transmittance)
}

/// The average of a vector, using the same scalar average helper as Cycles.
pub fn vec_average(value: Color) -> f32 {
    average(value)
}

/// The `slab_color_at_angle` helper with a per-channel zero base returning
/// zero rather than a NaN.
pub fn safe_pow_color(base: Color, exponent: f32) -> Color {
    std::array::from_fn(|channel| {
        if base[channel] > 0.0 {
            base[channel].powf(exponent)
        } else {
            0.0
        }
    })
}

/// A helper that mirrors `FresnelCoeff * float` for the closure table paths.
pub fn fresnel_coeff_scale(coeff: FresnelCoeff, factor: f32) -> FresnelCoeff {
    FresnelCoeff::new(
        scale(coeff.reflectance, factor),
        scale(coeff.transmittance, 1.0 - factor),
    )
}
