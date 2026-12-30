//! Cycles 5.3 homogeneous volume coefficients, phase functions and the
//! Christensen-Burley disk profile used by the closed subsurface closures.

use super::lobes::{SubsurfaceMethod, ggx_sample_vndf};
use super::math::{
    Color, PI, add, clamp, dot, make_orthonormals, mul, normalize, safe_divide, safe_sqrt,
    sample_cos_hemisphere, saturate, scale,
};

/// The maximum random-walk scattering events Cycles runs per entry.
pub const BSSRDF_MAX_BOUNCES: usize = 256;
/// The similarity transition depth.
pub const SUBSURFACE_RANDOM_WALK_SIMILARITY_LEVEL: usize = 9;
/// The minimum surviving throughput for a volume path.
pub const VOLUME_THROUGHPUT_EPSILON: f32 = 1.0e-6;

/// The homogeneous random-walk medium coefficients and path weight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RandomWalkMedium {
    pub sigma_t: Color,
    pub sigma_s: Color,
    pub alpha: Color,
    pub throughput: Color,
}

/// Van de Hulst similarity remap from color albedo and radius.
pub fn random_walk_remap_van_de_hulst(albedo: f32, radius: f32, g: f32) -> (f32, f32) {
    let root = (9.592_17 + 41.680_8 * albedo + 17.712_6 * albedo * albedo).sqrt();
    let inner = 4.208_63 * albedo - root + 4.097_12;
    let s_sq = inner * inner;
    let alpha = clamp(safe_divide(1.0 - s_sq, 1.0 - g * s_sq), 0.0, 0.999_999);
    let sigma_t = 1.0 / radius.max(1.0e-16);
    (sigma_t, alpha)
}

/// The scalar remap from albedo, mean free path and anisotropy.
#[allow(clippy::excessive_precision, clippy::inconsistent_digit_grouping)]
pub fn random_walk_remap_scalar(albedo: f32, d: f32, g: f32) -> (f32, f32) {
    let g2 = g * g;
    let g3 = g2 * g;
    let g4 = g3 * g;
    let g5 = g4 * g;
    let g6 = g5 * g;
    let g7 = g6 * g;
    let a = 1.826_052_378_2 - 1.284_510_564_36 * g - 1.799_046_293_12 * g2 + 9.193_932_892_02 * g3
        - 22.821_558_586_2 * g4
        + 32.023_487_425_9 * g5
        - 23.626_480_333_3 * g6
        + 7.210_670_026_58 * g7;
    let b = 4.985_111_943_85
        + 0.127_355_959_438
            * (31.149_158_143_3 * g - 201.847_017_512 * g2 + 841.576_016_723 * g3
                - 2018.092_885_05 * g4
                + 2731.715_602_86 * g5
                - 1935.414_242_44 * g6
                + 559.009_054_474 * g7)
                .exp();
    let c = 1.096_861_024_24 - 0.394_704_063_468 * g + 1.052_581_159_41 * g2
        - 8.839_637_127_26 * g3
        + 28.864_323_066_1 * g4
        - 46.880_291_358_1 * g5
        + 38.540_283_751_8 * g6
        - 12.718_104_253_8 * g7;
    let d_coeff = 0.496_310_210_422 + 0.360_146_581_622 * g - 2.151_393_097_47 * g2
        + 17.889_689_921_7 * g3
        - 55.298_401_033_3 * g4
        + 82.065_982_243 * g5
        - 58.510_600_857_8 * g6
        + 15.847_829_502_1 * g7;
    let e = 4.231_902_997_01
        + 0.003_106_039_490_88
            * (76.731_625_395_2 * g - 594.356_773_233 * g2 + 2448.883_420_3 * g3
                - 5576.685_289_98 * g4
                + 7116.601_719_12 * g5
                - 4763.544_678_87 * g6
                + 1303.531_805_5 * g7)
                .exp();
    let f = 2.406_029_994_08 - 2.518_148_446_09 * g + 9.184_949_083_56 * g2 - 79.219_170_868_2 * g3
        + 259.082_868_209 * g4
        - 403.613_804_597 * g5
        + 302.857_124_36 * g6
        - 87.437_047_356_7 * g7;
    let blend = albedo.max(0.0).powf(0.25);
    let alpha = (1.0 - blend) * a * (b * albedo).atan().powf(c)
        + blend * d_coeff * (e * albedo).atan().powf(f);
    let alpha = clamp(alpha, 0.0, 0.999_999);
    let sigma_t = (1.0 / d.max(1.0e-16)) / (1.0 - g);
    (sigma_t, alpha)
}

/// Build the homogeneous random-walk coefficients from the Cycles Principled
/// closure inputs.
pub fn random_walk_coefficients(
    albedo: Color,
    radius: Color,
    anisotropy: f32,
    method: SubsurfaceMethod,
    throughput: Color,
) -> RandomWalkMedium {
    let van_de_hulst = method == SubsurfaceMethod::RandomWalk || anisotropy < 0.0;
    let mut sigma_t = [0.0_f32; 3];
    let mut alpha = [0.0_f32; 3];
    if van_de_hulst {
        for channel in 0..3 {
            let (st, al) =
                random_walk_remap_van_de_hulst(albedo[channel], radius[channel], anisotropy);
            sigma_t[channel] = st;
            alpha[channel] = al;
        }
    } else {
        for channel in 0..3 {
            let (st, al) = random_walk_remap_scalar(albedo[channel], radius[channel], anisotropy);
            sigma_t[channel] = st;
            alpha[channel] = al;
        }
    }
    let mut throughput =
        std::array::from_fn(|channel| safe_divide(throughput[channel], albedo[channel]));
    const MIN_ALPHA: f32 = 0.2;
    for channel in 0..3 {
        if alpha[channel] < MIN_ALPHA {
            throughput[channel] *= alpha[channel] / MIN_ALPHA;
            alpha[channel] = MIN_ALPHA;
        }
    }
    let sigma_s = mul(sigma_t, alpha);
    RandomWalkMedium {
        sigma_t,
        sigma_s,
        alpha,
        throughput,
    }
}

/// The Dwivedi diffusion length from the highest channel albedo.
pub fn diffusion_length_dwivedi(alpha: f32) -> f32 {
    let exponent = 2.442_94 - 0.021_581_3 * alpha + 0.578_637 / alpha;
    1.0 / (1.0 - alpha.powf(exponent)).sqrt()
}

/// The channel probability vector of the subsurface MIS scheme.
pub fn volume_channel_pdf(albedo: Color, throughput: Color) -> Color {
    let weights = mul(albedo, throughput);
    let weights: Color = std::array::from_fn(|channel| weights[channel].abs());
    let sum: f32 = weights.iter().sum();
    // A sum too small to change one counts as zero: a division by a denormal sum
    // could give a value that is not a number.
    if 1.0 - sum < 1.0 {
        std::array::from_fn(|channel| weights[channel] / sum)
    } else {
        [1.0 / 3.0; 3]
    }
}

/// Select one spectral channel proportional to the subsurface MIS weights.
pub fn sample_volume_channel(albedo: Color, throughput: Color, rand: f32) -> (usize, Color) {
    let pdf = volume_channel_pdf(albedo, throughput);
    let mut sum = 0.0;
    for channel in 0..3 {
        if rand < sum + pdf[channel] {
            return (channel, pdf);
        }
        sum += pdf[channel];
    }
    (2, pdf)
}

pub fn phase_dwivedi_eval(diffusion_length: f32, phase_log: f32, cos_theta: f32) -> f32 {
    1.0 / ((diffusion_length - cos_theta) * phase_log)
}

pub fn phase_dwivedi_sample(diffusion_length: f32, phase_log: f32, rand: f32) -> f32 {
    diffusion_length - (diffusion_length + 1.0) * (-rand * phase_log).exp()
}

/// The Henyey-Greenstein phase density.
pub fn phase_henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    if g.abs() < 1.0e-3 {
        return 1.0 / (4.0 * PI);
    }
    let fac = 1.0 + g * (g - 2.0 * cos_theta);
    (1.0 - g * g) / (4.0 * PI * fac * safe_sqrt(fac))
}

pub fn sample_phase_direction(direction: [f32; 3], cos_theta: f32, rand: f32) -> [f32; 3] {
    let phi = 2.0 * PI * rand;
    let sin_theta = safe_sqrt(1.0 - cos_theta * cos_theta);
    let local = [sin_theta * phi.cos(), sin_theta * phi.sin(), cos_theta];
    let (t, b) = make_orthonormals(direction);
    add(
        add(scale(t, local[0]), scale(b, local[1])),
        scale(direction, local[2]),
    )
}

pub fn sample_phase_henyey_greenstein(
    direction: [f32; 3],
    g: f32,
    rand: [f32; 2],
) -> ([f32; 3], f32) {
    let mut cos_theta = 1.0 - 2.0 * rand[0];
    if g.abs() >= 1.0e-3 {
        let k = (1.0 - g * g) / (1.0 - g * cos_theta);
        cos_theta = (1.0 + g * g - k * k) / (2.0 * g);
    }
    let pdf = phase_henyey_greenstein(cos_theta, g);
    (sample_phase_direction(direction, cos_theta, rand[1]), pdf)
}

/// The Cycles BSSRDF entry direction, or none when the refracted or diffuse
/// direction misses the interior.
pub fn subsurface_entry_bounce(
    normal: [f32; 3],
    view: [f32; 3],
    ior: f32,
    roughness: f32,
    method: SubsurfaceMethod,
    rand: [f32; 2],
) -> Option<[f32; 3]> {
    let mut rand = rand;
    let alpha = if method == SubsurfaceMethod::RandomWalkSkin {
        if rand[0] < 0.5 {
            let wo = sample_cos_hemisphere(scale(normal, -1.0), [rand[0] * 2.0, rand[1]]).0;
            return Some(wo);
        }
        rand[0] = 2.0 * (rand[0] - 0.5);
        1.0
    } else {
        saturate(roughness) * saturate(roughness)
    };
    let cos_ni = dot(normal, view);
    if cos_ni <= 0.0 {
        return None;
    }
    let (x, y) = make_orthonormals(normal);
    let local_i = [dot(x, view), dot(y, view), cos_ni];
    let local_h = ggx_sample_vndf(local_i, alpha, alpha, rand);
    let half = add(
        add(scale(x, local_h[0]), scale(y, local_h[1])),
        scale(normal, local_h[2]),
    );
    let cos_hi = dot(half, view);
    let neta = 1.0 / ior.clamp(1.01, 3.8);
    let arg = 1.0 - neta * neta * (1.0 - cos_hi * cos_hi);
    let dnp = safe_sqrt(arg).max(1.0e-7);
    let nk = neta * cos_hi - dnp;
    let wo = add(scale(view, -neta), scale(half, nk));
    Some(normalize(wo))
}

// Christensen-Burley disk profile.

pub const BURLEY_TRUNCATE: f32 = 16.0;
#[allow(clippy::excessive_precision)]
pub const BURLEY_TRUNCATE_CDF: f32 = 0.996_379_009_370_832_8;

pub fn burley_eval(d: f32, r: f32) -> f32 {
    let rm = BURLEY_TRUNCATE * d;
    if r >= rm {
        return 0.0;
    }
    let exp_r_3_d = (-r / (3.0 * d)).exp();
    let exp_r_d = exp_r_3_d * exp_r_3_d * exp_r_3_d;
    (exp_r_d + exp_r_3_d) / (4.0 * d)
}

pub fn burley_pdf(d: f32, r: f32) -> f32 {
    if r == 0.0 {
        return 0.0;
    }
    burley_eval(d, r) / BURLEY_TRUNCATE_CDF
}

pub fn burley_root_find(xi: f32) -> f32 {
    let tolerance = 1.0e-6;
    let mut r = if xi <= 0.9 {
        (xi * xi * 2.4).exp() - 1.0
    } else {
        15.0
    };
    for _ in 0..10 {
        let exp_r_3 = (-r / 3.0).exp();
        let exp_r = exp_r_3 * exp_r_3 * exp_r_3;
        let f = 1.0 - 0.25 * exp_r - 0.75 * exp_r_3 - xi;
        let f_ = 0.25 * exp_r + 0.25 * exp_r_3;
        if f.abs() < tolerance || f_ == 0.0 {
            break;
        }
        r = (r - f / f_).max(0.0);
    }
    r
}

pub fn burley_sample(d: f32, xi: f32) -> (f32, f32) {
    let rm = BURLEY_TRUNCATE * d;
    let r_ = burley_root_find(xi * BURLEY_TRUNCATE_CDF) * d;
    let h = safe_sqrt(rm * rm - r_ * r_);
    (r_, h)
}

pub fn bssrdf_num_channels(radius: Color) -> f32 {
    radius.iter().filter(|channel| **channel > 0.0).count() as f32
}

pub fn bssrdf_sample(radius: Color, xi: f32) -> (f32, f32) {
    let num_channels = bssrdf_num_channels(radius);
    let mut xi_channel = xi * num_channels;
    let mut sampled_radius = 0.0;
    let mut sum = 0.0;
    for &channel_radius in &radius {
        if channel_radius > 0.0 {
            let next_sum = sum + 1.0;
            if xi_channel < next_sum {
                xi_channel -= sum;
                sampled_radius = channel_radius;
                break;
            }
            sum = next_sum;
        }
    }
    burley_sample(sampled_radius, xi_channel)
}

pub fn bssrdf_eval(radius: Color, r: f32) -> Color {
    std::array::from_fn(|channel| burley_pdf(radius[channel], r))
}

pub fn bssrdf_pdf(radius: Color, r: f32) -> f32 {
    let pdf = bssrdf_eval(radius, r);
    (pdf[0] + pdf[1] + pdf[2]) / bssrdf_num_channels(radius)
}

pub fn disk_eval(radius: Color, disk_r: f32, r: f32) -> Color {
    let eval = bssrdf_eval(radius, r);
    let pdf = bssrdf_pdf(radius, disk_r);
    if pdf > 0.0 {
        scale(eval, 1.0 / pdf)
    } else {
        [0.0; 3]
    }
}
