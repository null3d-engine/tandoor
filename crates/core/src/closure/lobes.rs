//! Individual Cycles Principled BSDF lobes: diffuse, Oren-Nayar, sheen,
//! GGX microfacet faces and the subsurface setup.

use super::fresnel::{
    FresnelCoeff, FresnelThinFilm, conductor_fresnel_f82, conductor_nk_from_f0_f82, f0_from_ior,
    fresnel_dielectric, generalized_schlick_fresnel_rgb,
};
use super::math::{
    Color, M_1_PI, PI, add, average, clamp, cross, dot, length, length_squared, make_orthonormals,
    make_orthonormals_tangent, mul, normalize, reflect, safe_divide, safe_normalize, safe_sqrt,
    sample_cos_hemisphere, sample_uniform_disk, saturate, saturate_color, scale, sub,
};
use super::{
    BSSRDF_MIN_RADIUS, ggx_average_reflectance, ggx_dielectric_interpolation,
    ggx_directional_reflectance, ggx_glass_energy, ggx_metal_interpolation, sheen_ltc,
};

/// A lobe's closure weight, sample weight and type.
#[derive(Debug, Clone)]
pub struct Layer {
    pub kind: LayerKind,
    /// The closure weight in Cycles' spectrum sense. The BSDF evaluation is
    /// multiplied by this colour.
    pub weight: Color,
    /// The closure's selection weight (`ShaderClosure::sample_weight`).
    pub sample_weight: f32,
}

#[derive(Debug, Clone)]
pub enum LayerKind {
    /// Lambertian diffuse around its normal.
    Diffuse { normal: [f32; 3] },
    /// Improved Oren-Nayar diffuse with energy compensation.
    OrenNayar {
        normal: [f32; 3],
        param: OrenNayarParam,
    },
    /// Sheen LTC lobe; `weight` already includes the LTC albedo.
    Sheen {
        normal: [f32; 3],
        tangent: [f32; 3],
        bitangent: [f32; 3],
        transform_a: f32,
        transform_b: f32,
    },
    /// A GGX microfacet BSDF: reflective, glass or a mirrored thin transmission.
    Microfacet(MicrofacetBsdf),
    /// Thin-wall transmission lobe whose evaluation mirrors the incident ray
    /// across the stored (inverted) normal.
    ThinTransmission { bsdf: MicrofacetBsdf },
    /// Lambertian translucent lobe around `-normal`.
    Translucent { normal: [f32; 3] },
    /// Rough translucent lobe stored with its inverted normal.
    RoughTranslucent {
        stored_normal: [f32; 3],
        param: OrenNayarParam,
    },
    /// A closed random-walk/Burley subsurface closure. The volume transport is
    /// performed by an integrator; the closure records its exact setup.
    Bssrdf(SubsurfaceSetup),
}

#[derive(Debug, Clone, Copy)]
pub struct LayerSample {
    pub wo: [f32; 3],
    /// The selected closure's weighted eval, in Cycles' convention that
    /// includes the outgoing cosine.
    pub eval: Color,
    pub pdf: f32,
    pub eta: f32,
    /// True when the sampled direction is a transmission lobe.
    pub transmit: bool,
    /// True when the closure is a delta lobe with a large MIS density.
    pub singular: bool,
}

impl Layer {
    /// Evaluate the weighted closure at `wo` for previous direction `wi`.
    /// Returns Cycles' weighted `bsdf_eval` (which includes the outgoing
    /// cosine) and the closure's pdf.
    pub fn eval(&self, wi: [f32; 3], wo: [f32; 3], _ng: [f32; 3]) -> (Color, f32) {
        match &self.kind {
            LayerKind::Diffuse { normal } => {
                let cos_no = dot(*normal, wo);
                if cos_no <= 0.0 {
                    return ([0.0; 3], 0.0);
                }
                let value = cos_no * M_1_PI;
                (scale(self.weight, value), value)
            }
            LayerKind::OrenNayar { normal, param } => {
                let cos_no = dot(*normal, wo);
                if cos_no <= 0.0 {
                    return ([0.0; 3], 0.0);
                }
                let pdf = cos_no * M_1_PI;
                let intensity = oren_nayar_intensity(param, *normal, wi, wo);
                (mul(self.weight, intensity), pdf)
            }
            LayerKind::Sheen {
                normal,
                tangent,
                bitangent,
                transform_a,
                transform_b,
            } => {
                let local = [dot(*tangent, wo), dot(*bitangent, wo), dot(*normal, wo)];
                let value = sheen_eval_local(*transform_a, *transform_b, local);
                (scale(self.weight, value), value)
            }
            LayerKind::Microfacet(bsdf) => {
                let (eval, pdf) = bsdf.eval(wi, wo);
                (mul(self.weight, eval), pdf)
            }
            LayerKind::ThinTransmission { bsdf } => {
                let reflected = reflect(wi, bsdf.normal);
                let (eval, pdf) = bsdf.eval(reflected, wo);
                (mul(self.weight, eval), pdf)
            }
            LayerKind::Translucent { normal } => {
                let cos_no = (-dot(*normal, wo)).max(0.0);
                let value = cos_no * M_1_PI;
                if value <= 0.0 {
                    return ([0.0; 3], 0.0);
                }
                (scale(self.weight, value), value)
            }
            LayerKind::RoughTranslucent {
                stored_normal,
                param,
            } => {
                let reflected = reflect(wi, *stored_normal);
                let (intensity, pdf) = oren_nayar_eval(param, *stored_normal, reflected, wo);
                (mul(self.weight, intensity), pdf)
            }
            LayerKind::Bssrdf(_) => ([0.0; 3], 0.0),
        }
    }

    /// Sample the selected closure. `rand` supplies the three direction
    /// variates in Cycles' order.
    pub fn sample(&self, wi: [f32; 3], ng: [f32; 3], rand: [f32; 3]) -> Option<LayerSample> {
        let rand2 = [rand[0], rand[1]];
        match &self.kind {
            LayerKind::Diffuse { normal } => {
                let (wo, pdf) = sample_cos_hemisphere(*normal, rand2);
                if dot(ng, wo) <= 0.0 {
                    return None;
                }
                Some(LayerSample {
                    wo,
                    eval: scale(self.weight, pdf),
                    pdf,
                    eta: 1.0,
                    transmit: false,
                    singular: false,
                })
            }
            LayerKind::OrenNayar { normal, param } => {
                let (wo, pdf) = sample_cos_hemisphere(*normal, rand2);
                if dot(ng, wo) <= 0.0 {
                    return None;
                }
                let intensity = oren_nayar_intensity(param, *normal, wi, wo);
                Some(LayerSample {
                    wo,
                    eval: mul(self.weight, intensity),
                    pdf,
                    eta: 1.0,
                    transmit: false,
                    singular: false,
                })
            }
            LayerKind::Sheen {
                normal,
                tangent,
                bitangent,
                transform_a,
                transform_b,
            } => {
                let disk = sample_uniform_disk(rand2);
                let disk_z = safe_sqrt(1.0 - (disk[0] * disk[0] + disk[1] * disk[1]));
                let local = normalize([
                    disk[0] - disk_z * *transform_b,
                    disk[1],
                    disk_z * *transform_a,
                ]);
                let wo = add(
                    add(scale(*tangent, local[0]), scale(*bitangent, local[1])),
                    scale(*normal, local[2]),
                );
                if dot(ng, wo) <= 0.0 {
                    return None;
                }
                let value = sheen_eval_local(*transform_a, *transform_b, local);
                Some(LayerSample {
                    wo,
                    eval: scale(self.weight, value),
                    pdf: value,
                    eta: 1.0,
                    transmit: false,
                    singular: false,
                })
            }
            LayerKind::Microfacet(bsdf) => {
                let sample = bsdf.sample(ng, wi, rand)?;
                Some(LayerSample {
                    wo: sample.wo,
                    eval: mul(self.weight, sample.eval),
                    pdf: sample.pdf,
                    eta: sample.eta,
                    transmit: sample.transmit,
                    singular: sample.singular,
                })
            }
            LayerKind::ThinTransmission { bsdf } => {
                if alpha_is_almost_specular(bsdf.alpha_x, bsdf.alpha_y) {
                    return Some(LayerSample {
                        wo: scale(wi, -1.0),
                        eval: scale(self.weight, 1e6),
                        pdf: 1e6,
                        eta: 1.0,
                        transmit: true,
                        singular: true,
                    });
                }
                let reflected = reflect(wi, bsdf.normal);
                let sample = bsdf.sample(scale(ng, -1.0), reflected, rand)?;
                Some(LayerSample {
                    wo: sample.wo,
                    eval: mul(self.weight, sample.eval),
                    pdf: sample.pdf,
                    eta: sample.eta,
                    transmit: true,
                    singular: sample.singular,
                })
            }
            LayerKind::Translucent { normal } => {
                let (wo, pdf) = sample_cos_hemisphere(scale(*normal, -1.0), rand2);
                if dot(ng, wo) >= 0.0 {
                    return None;
                }
                Some(LayerSample {
                    wo,
                    eval: scale(self.weight, pdf),
                    pdf,
                    eta: 1.0,
                    transmit: true,
                    singular: false,
                })
            }
            LayerKind::RoughTranslucent {
                stored_normal,
                param,
            } => {
                let reflected = reflect(wi, *stored_normal);
                let (wo, pdf) = sample_cos_hemisphere(*stored_normal, rand2);
                if dot(scale(ng, -1.0), wo) <= 0.0 {
                    return None;
                }
                let intensity = oren_nayar_intensity(param, *stored_normal, reflected, wo);
                Some(LayerSample {
                    wo,
                    eval: mul(self.weight, intensity),
                    pdf,
                    eta: 1.0,
                    transmit: true,
                    singular: false,
                })
            }
            LayerKind::Bssrdf(_) => None,
        }
    }

    pub fn is_bsdf(&self) -> bool {
        !matches!(self.kind, LayerKind::Bssrdf(_))
    }
}

/// The sheen LTC lobe setup: normal, tangent basis, roughness, transform
/// coefficients and estimated albedo.
#[derive(Debug, Clone, Copy)]
pub struct SheenLtc {
    pub transform_a: f32,
    pub transform_b: f32,
    pub albedo: f32,
    pub normal: [f32; 3],
    pub tangent: [f32; 3],
    pub bitangent: [f32; 3],
}

/// Set up the sheen LTC lobe following `bsdf_sheen_setup`. Returns `None` when
/// Cycles rejects the closure as invalid.
pub fn sheen_setup(normal: [f32; 3], view: [f32; 3], roughness: f32) -> Option<SheenLtc> {
    let rough = roughness.clamp(1e-3, 1.0);
    let (tangent, bitangent) = if length(cross(normal, view)) > 0.0 {
        let bitangent = safe_normalize(cross(normal, view));
        if length_squared(bitangent) < 0.99 {
            let (t, b) = make_orthonormals(normal);
            (t, b)
        } else {
            (cross(bitangent, normal), bitangent)
        }
    } else {
        make_orthonormals(normal)
    };
    let cos_ni = dot(normal, view);
    let (a, b, albedo) = sheen_ltc(cos_ni, rough);
    if a.abs() < 1e-5 || albedo < 1e-5 {
        return None;
    }
    Some(SheenLtc {
        transform_a: a,
        transform_b: b,
        albedo,
        normal,
        tangent,
        bitangent,
    })
}

pub fn sheen_eval_local(transform_a: f32, transform_b: f32, local_wo: [f32; 3]) -> f32 {
    let len_sqr = (transform_a * local_wo[0] + transform_b * local_wo[2]).powi(2)
        + (transform_a * local_wo[1]).powi(2)
        + local_wo[2].powi(2);
    if len_sqr <= 0.0 {
        return 0.0;
    }
    let ratio = transform_a / len_sqr;
    M_1_PI * local_wo[2].max(0.0) * ratio * ratio
}

/// The improved Oren-Nayar parameters from `bsdf_oren_nayar_param`.
#[derive(Debug, Clone, Copy)]
pub struct OrenNayarParam {
    pub roughness: f32,
    pub a: f32,
    pub b: f32,
    pub multiscatter_term: Color,
}

pub fn diffuse_roughness_is_almost_zero(roughness: f32) -> bool {
    roughness < 1e-5
}

pub fn oren_nayar_g(cos_theta: f32) -> f32 {
    if cos_theta < 1e-6 {
        return (std::f32::consts::FRAC_PI_2 - 2.0 / 3.0) - cos_theta;
    }
    let sin_theta = safe_sqrt(1.0 - cos_theta * cos_theta);
    let theta = cos_theta.clamp(-1.0, 1.0).acos();
    sin_theta * (theta - 2.0 / 3.0 - sin_theta * cos_theta)
        + (2.0 / 3.0) * (sin_theta / cos_theta) * (1.0 - sin_theta * sin_theta * sin_theta)
}

pub fn oren_nayar_param(color: Color, nv: f32, roughness: f32) -> OrenNayarParam {
    let sigma = saturate(roughness);
    let a = 1.0 / (PI + sigma * (std::f32::consts::FRAC_PI_2 - 2.0 / 3.0));
    let b = sigma * a;
    let albedo = saturate_color(color);
    let eavg = a * PI + ((2.0 * PI - 5.6) / 3.0) * b;
    let e_v = a * PI + b * oren_nayar_g(nv.max(0.0));
    let mut multiscatter_term = [0.0_f32; 3];
    for channel in 0..3 {
        let denominator = 1.0 - albedo[channel] * (1.0 - eavg);
        let e_ms = if denominator > 0.0 {
            M_1_PI * albedo[channel] * (eavg / (1.0 - eavg)) / denominator
        } else {
            0.0
        };
        multiscatter_term[channel] = e_ms * (1.0 - e_v);
    }
    OrenNayarParam {
        roughness,
        a,
        b,
        multiscatter_term,
    }
}

pub fn oren_nayar_intensity(
    param: &OrenNayarParam,
    normal: [f32; 3],
    view: [f32; 3],
    light: [f32; 3],
) -> Color {
    let nl = dot(normal, light).max(0.0);
    if param.b <= 0.0 {
        return [nl * M_1_PI; 3];
    }
    let nv = dot(normal, view).max(0.0);
    let mut t = dot(light, view) - nl * nv;
    if t > 0.0 {
        t /= nl.max(nv) + f32::MIN_POSITIVE;
    }
    let single_scatter = param.a + param.b * t;
    let e_l = param.a * PI + param.b * oren_nayar_g(nl);
    std::array::from_fn(|channel| {
        let multi_scatter = param.multiscatter_term[channel] * (1.0 - e_l);
        nl * (single_scatter + multi_scatter)
    })
}

pub fn oren_nayar_eval(
    param: &OrenNayarParam,
    normal: [f32; 3],
    wi: [f32; 3],
    wo: [f32; 3],
) -> (Color, f32) {
    let cos_no = dot(normal, wo);
    if cos_no <= 0.0 {
        return ([0.0; 3], 0.0);
    }
    let pdf = cos_no * M_1_PI;
    (oren_nayar_intensity(param, normal, wi, wo), pdf)
}

/// The microfacet distribution model. Only GGX is used by Principled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicrofacetKind {
    /// Reflection only.
    Reflective,
    /// Reflection and refraction with a transmissive lobe.
    Glass,
}

/// The Fresnel model attached to a microfacet BSDF.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FresnelModel {
    /// A constant unit Fresnel; the closure weight carries the colour.
    None,
    /// Real unpolarized dielectric Fresnel.
    Dielectric { thin_film: FresnelThinFilm },
    /// Generalized Schlick with optional thin film.
    GeneralizedSchlick {
        thin_film: FresnelThinFilm,
        tint_reflectance: Color,
        tint_transmittance: Color,
        f0: Color,
        f90: Color,
    },
    /// F82-Tint conductor Fresnel with optional thin film.
    F82Tint {
        thin_film: FresnelThinFilm,
        f0: Color,
        b: Color,
    },
}

/// A GGX microfacet BSDF with anisotropic roughness and Cycles' Fresnel
/// models. `normal` already points to the side from which the previous ray
/// came (Cycles' `bsdf->N`).
#[derive(Debug, Clone, Copy)]
pub struct MicrofacetBsdf {
    pub normal: [f32; 3],
    pub tangent: Option<[f32; 3]>,
    pub alpha_x: f32,
    pub alpha_y: f32,
    pub ior: f32,
    pub energy_scale: f32,
    pub kind: MicrofacetKind,
    pub fresnel: FresnelModel,
}

#[derive(Debug, Clone, Copy)]
pub struct MicrofacetSample {
    pub wo: [f32; 3],
    pub eval: Color,
    pub pdf: f32,
    pub eta: f32,
    pub sampled_roughness: [f32; 2],
    pub transmit: bool,
    pub singular: bool,
}

pub fn alpha_is_almost_specular(alpha_x: f32, alpha_y: f32) -> bool {
    alpha_x * alpha_y <= 2e-10
}

impl MicrofacetBsdf {
    /// A reflective or glass GGX BSDF with the roughness-derived isotropic
    /// alphas saturated as `bsdf_microfacet_ggx_setup` does.
    pub fn new(
        normal: [f32; 3],
        tangent: Option<[f32; 3]>,
        alpha_x: f32,
        alpha_y: f32,
        ior: f32,
        kind: MicrofacetKind,
        fresnel: FresnelModel,
    ) -> Self {
        Self {
            normal,
            tangent,
            alpha_x: saturate(alpha_x),
            alpha_y: saturate(alpha_y),
            ior,
            energy_scale: 1.0,
            kind,
            fresnel,
        }
    }

    pub fn roughness_index(&self) -> f32 {
        (self.alpha_x * self.alpha_y).max(0.0).sqrt().sqrt()
    }

    pub fn has_eval(&self) -> bool {
        !alpha_is_almost_specular(self.alpha_x, self.alpha_y)
    }

    pub fn microfacet_fresnel(&self, cos_theta_i: f32) -> (FresnelCoeff, Option<f32>) {
        let has_reflection =
            self.kind == MicrofacetKind::Reflective || self.kind == MicrofacetKind::Glass;
        let has_transmission = self.kind == MicrofacetKind::Glass;
        match self.fresnel {
            FresnelModel::None => {
                let mut coeff = FresnelCoeff::from_flags(has_reflection, has_transmission);
                if has_transmission && fresnel_dielectric(cos_theta_i, self.ior) == 1.0 {
                    coeff.transmittance = [0.0; 3];
                }
                (coeff, None)
            }
            FresnelModel::Dielectric { thin_film } => {
                if thin_film.is_valid() {
                    let mut f = [0.0_f32; 3];
                    for (channel, slot) in f.iter_mut().enumerate() {
                        *slot = super::fresnel::thin_film_dielectric_channel(
                            channel,
                            1.0,
                            thin_film,
                            self.ior,
                            cos_theta_i,
                        );
                    }
                    let coeff = FresnelCoeff::from_flags(has_reflection, has_transmission).split(f);
                    (coeff, None)
                } else {
                    let (f, cos_t) =
                        super::fresnel::fresnel_dielectric_with_cos_t(cos_theta_i, self.ior);
                    let coeff =
                        FresnelCoeff::from_flags(has_reflection, has_transmission).split([f; 3]);
                    (coeff, if has_transmission { cos_t } else { None })
                }
            }
            FresnelModel::GeneralizedSchlick {
                thin_film,
                tint_reflectance,
                tint_transmittance,
                f0,
                f90,
            } => {
                let (f, cos_t) =
                    generalized_schlick_fresnel_rgb(cos_theta_i, self.ior, f0, f90, thin_film);
                let tint = FresnelCoeff::new(tint_reflectance, tint_transmittance).split(f);
                let coeff =
                    FresnelCoeff::from_flags(has_reflection, has_transmission).multiply(tint);
                (coeff, if has_transmission { cos_t } else { None })
            }
            FresnelModel::F82Tint { thin_film, f0, b } => {
                let f = if thin_film.is_valid() {
                    let (n, k, g) = conductor_nk_from_f0_f82(f0, b);
                    let mut value = [0.0_f32; 3];
                    for channel in 0..3 {
                        value[channel] = super::fresnel::thin_film_conductor_channel(
                            channel,
                            1.0,
                            thin_film,
                            n[channel],
                            k[channel],
                            g[channel],
                            cos_theta_i,
                        );
                    }
                    value
                } else {
                    conductor_fresnel_f82(cos_theta_i, f0, b)
                };
                let coeff = FresnelCoeff::from_flags(has_reflection, has_transmission).split(f);
                (coeff, None)
            }
        }
    }

    /// The BSDF evaluation and pdf in Cycles' `bsdf_microfacet_ggx_eval`
    /// convention, including energy compensation.
    pub fn eval(&self, wi: [f32; 3], wo: [f32; 3]) -> (Color, f32) {
        let n = self.normal;
        let cos_ni = dot(n, wi);
        let cos_no = dot(n, wo);
        let has_reflection = true;
        let has_transmission = self.kind == MicrofacetKind::Glass;
        let is_transmission = cos_no < 0.0;
        if cos_ni <= 0.0
            || !self.has_eval()
            || (is_transmission && !has_transmission)
            || (!is_transmission && !has_reflection)
        {
            return ([0.0; 3], 0.0);
        }
        // A refraction whose IOR is effectively one continues straight
        // through independent of the microfacets, so it is a delta with no
        // finite density.
        if is_transmission && (self.ior - 1.0).abs() < 1e-4 {
            return ([0.0; 3], 0.0);
        }
        let mut h = if is_transmission {
            scale(add(scale(wo, self.ior), wi), -1.0)
        } else {
            add(wi, wo)
        };
        let inv_len_h = safe_divide(1.0, length(h));
        h = scale(h, inv_len_h);
        let cos_hi = dot(h, wi);
        let cos_ho = dot(h, wo);
        let cos_nh = dot(n, h);
        // A microfacet refracts light only from its front to its back, and only
        // one whose front looks out of the surface is seen. Snell's law gives a
        // half vector for any other pair too, but no sample ever takes it.
        if is_transmission && (cos_hi * cos_ho >= 0.0 || cos_hi * cos_nh <= 0.0) {
            return ([0.0; 3], 0.0);
        }
        let (coeff, _) = self.microfacet_fresnel(cos_hi);
        if coeff.is_zero() {
            return ([0.0; 3], 0.0);
        }
        let (distribution, lambda_i, lambda_o) = if self.alpha_x == self.alpha_y {
            let alpha2 = self.alpha_x * self.alpha_y;
            (
                ggx_distribution(n, h, alpha2),
                ggx_lambda(alpha2, cos_ni),
                ggx_lambda(alpha2, cos_no),
            )
        } else {
            let (x, y) = make_orthonormals_tangent(
                n,
                self.tangent.unwrap_or_else(|| make_orthonormals(n).0),
            );
            let local_h = [dot(x, h), dot(y, h), cos_nh];
            let local_i = [dot(x, wi), dot(y, wi), cos_ni];
            let local_o = [dot(x, wo), dot(y, wo), cos_no];
            (
                ggx_aniso_distribution(self.alpha_x, self.alpha_y, local_h),
                ggx_aniso_lambda(self.alpha_x, self.alpha_y, local_i),
                ggx_aniso_lambda(self.alpha_x, self.alpha_y, local_o),
            )
        };
        let common = distribution / cos_ni
            * if is_transmission {
                safe_divide(
                    (self.ior * inv_len_h).powi(2) * (cos_hi * cos_ho).abs(),
                    1.0,
                )
            } else {
                0.25
            };
        let pdf_reflect = safe_divide(average(coeff.reflectance), average(coeff.sum()));
        let lobe_pdf = if is_transmission {
            1.0 - pdf_reflect
        } else {
            pdf_reflect
        };
        let pdf = common * lobe_pdf / (1.0 + lambda_i);
        let base = if is_transmission {
            coeff.transmittance
        } else {
            coeff.reflectance
        };
        let eval = mul(base, [common / (1.0 + lambda_o + lambda_i); 3]);
        (scale(eval, self.energy_scale), pdf)
    }

    /// Sample the GGX BSDF following `bsdf_microfacet_ggx_sample`.
    pub fn sample(&self, ng: [f32; 3], wi: [f32; 3], rand: [f32; 3]) -> Option<MicrofacetSample> {
        let n = self.normal;
        let cos_ni = dot(n, wi);
        if cos_ni <= 0.0 {
            return None;
        }
        let m_eta = self.ior;
        let inv_eta = safe_divide(1.0, self.ior);
        let alpha_x = self.alpha_x;
        let alpha_y = self.alpha_y;
        let mut singular = alpha_is_almost_specular(alpha_x, alpha_y);
        let mut x_axis = [0.0_f32; 3];
        let mut y_axis = [0.0_f32; 3];
        let mut local_i = [0.0_f32; 3];
        let mut local_h = [0.0_f32; 3];
        let half = if singular {
            n
        } else {
            if alpha_x == alpha_y {
                let (x, y) = make_orthonormals(n);
                x_axis = x;
                y_axis = y;
            } else {
                let (x, y) = make_orthonormals_tangent(
                    n,
                    self.tangent.unwrap_or_else(|| make_orthonormals(n).0),
                );
                x_axis = x;
                y_axis = y;
            }
            local_i = [dot(x_axis, wi), dot(y_axis, wi), cos_ni];
            local_h = ggx_sample_vndf(local_i, alpha_x, alpha_y, [rand[0], rand[1]]);
            add(
                add(scale(x_axis, local_h[0]), scale(y_axis, local_h[1])),
                scale(n, local_h[2]),
            )
        };
        let cos_hi = dot(half, wi);
        let (coeff, cos_ho_opt) = self.microfacet_fresnel(cos_hi);
        if coeff.is_zero() {
            return None;
        }
        let pdf_reflect = safe_divide(average(coeff.reflectance), average(coeff.sum()));
        let do_refract = rand[2] >= pdf_reflect;
        let wo = if do_refract {
            let cos_ho = cos_ho_opt.unwrap_or(0.0);
            add(
                scale(half, inv_eta * dot(half, wi) + cos_ho),
                scale(wi, -inv_eta),
            )
        } else {
            sub(scale(half, 2.0 * cos_hi), wi)
        };
        let cos_no = dot(n, wo);
        let cos_ngo = dot(ng, wo);
        if ((cos_ngo < 0.0) != do_refract) || ((cos_no < 0.0) != do_refract) {
            return None;
        }
        let mut eval = if do_refract {
            coeff.transmittance
        } else {
            coeff.reflectance
        };
        let mut pdf = if do_refract {
            1.0 - pdf_reflect
        } else {
            pdf_reflect
        };
        if do_refract {
            singular = singular || (m_eta - 1.0).abs() < 1e-4;
        }
        if singular {
            eval = scale(eval, 1e6);
            pdf *= 1e6;
        } else {
            let (distribution, lambda_i, lambda_o) = if alpha_x == alpha_y {
                let alpha2 = alpha_x * alpha_y;
                (
                    ggx_distribution([0.0, 0.0, 1.0], local_h, alpha2),
                    ggx_lambda(alpha2, cos_ni),
                    ggx_lambda(alpha2, cos_no),
                )
            } else {
                let local_o = [dot(x_axis, wo), dot(y_axis, wo), cos_no];
                (
                    ggx_aniso_distribution(alpha_x, alpha_y, local_h),
                    ggx_aniso_lambda(alpha_x, alpha_y, local_i),
                    ggx_aniso_lambda(alpha_x, alpha_y, local_o),
                )
            };
            let common = if do_refract {
                let cos_ho = cos_ho_opt.unwrap_or(0.0);
                distribution / cos_ni * (cos_hi * cos_ho).abs()
                    / (cos_ho + cos_hi * inv_eta).powi(2)
            } else {
                distribution / cos_ni * 0.25
            };
            pdf *= common / (1.0 + lambda_i);
            eval = scale(eval, common / (1.0 + lambda_i + lambda_o));
        }
        eval = scale(eval, self.energy_scale);
        Some(MicrofacetSample {
            wo,
            eval,
            pdf,
            eta: if do_refract { m_eta } else { 1.0 },
            sampled_roughness: [alpha_x, alpha_y],
            transmit: do_refract,
            singular,
        })
    }

    /// `bsdf_microfacet_estimate_albedo`.
    pub fn estimate_albedo(
        &self,
        wi: [f32; 3],
        eval_reflection: bool,
        eval_transmission: bool,
    ) -> Color {
        let cos_ni = dot(self.normal, wi);
        let coeff = FresnelCoeff::from_flags(eval_reflection, eval_transmission);
        match self.fresnel {
            FresnelModel::GeneralizedSchlick {
                thin_film,
                tint_reflectance,
                tint_transmittance,
                f0,
                f90,
            } if !thin_film.is_valid() => {
                let s = ggx_metal_or_dielectric_interpolation(
                    self.roughness_index(),
                    cos_ni,
                    self.ior,
                    false,
                );
                let f =
                    std::array::from_fn(|channel| f0[channel] + (f90[channel] - f0[channel]) * s);
                let fres = FresnelCoeff::new(tint_reflectance, tint_transmittance).split(f);
                coeff.multiply(fres).sum()
            }
            FresnelModel::F82Tint { thin_film, f0, .. } if !thin_film.is_valid() => {
                let s = ggx_metal_or_dielectric_interpolation(
                    self.roughness_index(),
                    cos_ni,
                    1.0,
                    true,
                );
                std::array::from_fn(|channel| {
                    (f0[channel] + (1.0 - f0[channel]) * s)
                        * if eval_reflection { 1.0 } else { 0.0 }
                })
            }
            FresnelModel::Dielectric { thin_film } if !thin_film.is_valid() && self.ior > 1.0 => {
                let s = ggx_dielectric_interpolation(self.roughness_index(), cos_ni, self.ior);
                let f0 = f0_from_ior(self.ior);
                let factor = [f0 + (1.0 - f0) * s; 3];
                let scaled = coeff.split(factor);
                let _ = coeff;
                if self.kind == MicrofacetKind::Glass {
                    scaled.sum()
                } else {
                    scaled.reflectance
                }
            }
            _ => {
                let (fresnel, _) = self.microfacet_fresnel(cos_ni);
                coeff.multiply(fresnel).sum()
            }
        }
    }

    /// The GGX energy-preservation terms for this microfacet closure.
    pub fn preserve_energy_terms(&self, view_cosine: f32, fss: Color) -> (f32, [f32; 3], f32, f32) {
        let rough = self.roughness_index();
        let (e, e_avg) = match self.kind {
            MicrofacetKind::Glass => {
                let (e, eavg) = ggx_glass_energy(rough, view_cosine, self.ior);
                (e, eavg)
            }
            MicrofacetKind::Reflective => (
                ggx_directional_reflectance(rough, view_cosine),
                ggx_average_reflectance(rough),
            ),
        };
        let missing = if e > 0.0 { (1.0 - e) / e } else { 0.0 };
        let energy_scale = 1.0 + missing;
        let darkening = if fss == [1.0; 3] {
            [1.0; 3]
        } else {
            std::array::from_fn(|channel| {
                let fms = fss[channel] * e_avg / (1.0 - fss[channel] * (1.0 - e_avg));
                (1.0 + fms * missing) / energy_scale
            })
        };
        (energy_scale, darkening, missing, e_avg)
    }

    /// Apply `microfacet_ggx_preserve_energy` to this closure and its weight.
    pub fn preserve_energy(&mut self, view_cosine: f32, fss: Color, weight: &mut Color) -> f32 {
        let (energy_scale, darkening, _, _) = self.preserve_energy_terms(view_cosine, fss);
        self.energy_scale = energy_scale;
        *weight = mul(*weight, darkening);
        average(darkening)
    }
}

fn ggx_metal_or_dielectric_interpolation(rough: f32, cos_ni: f32, ior: f32, metal: bool) -> f32 {
    if metal {
        ggx_metal_interpolation(rough, cos_ni)
    } else {
        ggx_dielectric_interpolation(rough, cos_ni, ior)
    }
}

/// The GGX normal distribution at one half vector.
///
/// The squared sine comes from the cross product. `1 - cosine^2` is the same
/// number, but on a smooth surface it is all rounding.
pub fn ggx_distribution(normal: [f32; 3], half: [f32; 3], alpha2: f32) -> f32 {
    let cosine = dot(normal, half);
    let across = cross(normal, half);
    let denominator = cosine * cosine * alpha2 + dot(across, across);
    alpha2 / (PI * denominator * denominator)
}

/// The Smith term of one direction, on either side of the surface: a refracted
/// ray leaves below it, and the squared cosine gives both sides one value.
fn ggx_lambda(alpha2: f32, cos_n: f32) -> f32 {
    let tan2 = (1.0 / (cos_n * cos_n) - 1.0).max(0.0);
    0.5 * ((1.0 + alpha2 * tan2).sqrt() - 1.0)
}

/// The Smith term of one direction for two roughnesses, on either side of the
/// surface.
fn ggx_aniso_lambda(alpha_x: f32, alpha_y: f32, view: [f32; 3]) -> f32 {
    let sqr_alpha_tan_n =
        ((alpha_x * view[0]).powi(2) + (alpha_y * view[1]).powi(2)) / (view[2] * view[2]);
    0.5 * ((1.0 + sqr_alpha_tan_n).sqrt() - 1.0)
}

fn ggx_aniso_distribution(alpha_x: f32, alpha_y: f32, local_h: [f32; 3]) -> f32 {
    let h = [local_h[0] / alpha_x, local_h[1] / alpha_y, local_h[2]];
    let len_sq = h[0] * h[0] + h[1] * h[1] + h[2] * h[2];
    M_1_PI / (alpha_x * alpha_y * len_sq * len_sq)
}

pub(crate) fn ggx_sample_vndf(
    wi: [f32; 3],
    alpha_x: f32,
    alpha_y: f32,
    rand: [f32; 2],
) -> [f32; 3] {
    let wi_ = normalize([alpha_x * wi[0], alpha_y * wi[1], wi[2]]);
    let lensq = wi_[0] * wi_[0] + wi_[1] * wi_[1];
    let (t1, t2) = if lensq > 1e-7 {
        let t1 = scale([-wi_[1], wi_[0], 0.0], 1.0 / lensq.sqrt());
        let t2 = cross(wi_, t1);
        (t1, t2)
    } else {
        ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0])
    };
    let mut t = sample_uniform_disk(rand);
    let skew = 0.5 * (1.0 + wi_[2]);
    let root = safe_sqrt(1.0 - t[0] * t[0]);
    t[1] = root + (t[1] - root) * skew;
    let h_local = [t[0], t[1], safe_sqrt(1.0 - (t[0] * t[0] + t[1] * t[1]))];
    let h = add(
        add(scale(t1, h_local[0]), scale(t2, h_local[1])),
        scale(wi_, h_local[2]),
    );
    normalize([alpha_x * h[0], alpha_y * h[1], h[2].max(0.0)])
}

/// Subsurface scattering methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubsurfaceMethod {
    Burley,
    #[default]
    RandomWalk,
    RandomWalkLegacy,
    RandomWalkSkin,
}

/// The exact BSSRDF setup Cycles computes before volume transport.
#[derive(Debug, Clone, Copy)]
pub struct SubsurfaceSetup {
    pub method: SubsurfaceMethod,
    pub weight: Color,
    pub diffuse_weight: Color,
    pub radius: Color,
    pub albedo: Color,
    pub normal: [f32; 3],
    pub roughness: f32,
    pub alpha: f32,
    pub ior: f32,
    pub anisotropy: f32,
    pub channels: u32,
    pub sample_weight: f32,
}

/// Mirror `bssrdf_dipole_compute_Rd` and the Newton solver for the skin
/// random-walk radius adjustment.
fn dipole_rd(alpha_prime: f32, fourthird_a: f32) -> f32 {
    let s = (3.0 * (1.0 - alpha_prime)).sqrt();
    0.5 * alpha_prime * (1.0 + (-fourthird_a * s).exp()) * (-s).exp()
}

fn dipole_alpha_prime(rd: f32, fourthird_a: f32) -> f32 {
    if rd < 1e-4 {
        return 0.0;
    }
    if rd >= 0.995 {
        return 0.999999;
    }
    let mut x0 = 0.0;
    let mut x1 = 1.0;
    let mut xmid = 0.5;
    for _ in 0..12 {
        xmid = 0.5 * (x0 + x1);
        let fmid = dipole_rd(xmid, fourthird_a);
        if fmid < rd {
            x0 = xmid;
        } else {
            x1 = xmid;
        }
    }
    xmid
}

/// The `bssrdf_setup` closure setup and radius adjustment for one Principled
/// subsurface layer.
#[allow(clippy::too_many_arguments)]
pub fn subsurface_setup(
    method: SubsurfaceMethod,
    closure_weight: Color,
    subsurface_radius: Color,
    subsurface_scale: f32,
    clamped_base_color: Color,
    normal: [f32; 3],
    roughness: f32,
    ior_in: f32,
    anisotropy_in: f32,
    diffuse_ancestor: bool,
) -> SubsurfaceSetup {
    let mut radius =
        std::array::from_fn(|channel| (subsurface_radius[channel] * subsurface_scale).max(0.0));
    let ior = clamp(ior_in, 1.01, 3.8);
    let anisotropy = if method == SubsurfaceMethod::RandomWalk {
        clamp(anisotropy_in, -0.99, 0.99)
    } else {
        clamp(anisotropy_in, -0.99, 0.9)
    };
    let alpha = if method == SubsurfaceMethod::RandomWalkSkin {
        1.0
    } else {
        roughness * roughness
    };
    let mut weight = closure_weight;
    let mut diffuse_weight = [0.0; 3];
    let mut channels = 3_u32;
    if method == SubsurfaceMethod::Burley && diffuse_ancestor {
        channels = 0;
        diffuse_weight = closure_weight;
    } else {
        for channel in 0..3 {
            if radius[channel] < BSSRDF_MIN_RADIUS {
                diffuse_weight[channel] = weight[channel];
                weight[channel] = 0.0;
                radius[channel] = 0.0;
                channels -= 1;
            }
        }
    }
    let sample_weight = if channels > 0 {
        average(weight) * channels as f32
    } else {
        0.0
    };
    if channels > 0 {
        match method {
            SubsurfaceMethod::Burley | SubsurfaceMethod::RandomWalkLegacy => {
                for value in &mut radius {
                    *value *= 0.25 * M_1_PI;
                }
            }
            SubsurfaceMethod::RandomWalkSkin => {
                let inv_eta = 1.0 / ior;
                let f_dr = inv_eta * (-1.44 * inv_eta + 0.710) + 0.668 + 0.0636 * ior;
                let fourthird_a = (4.0 / 3.0) * (1.0 + f_dr) / (1.0 - f_dr);
                for channel in 0..3 {
                    let alpha_prime = dipole_alpha_prime(clamped_base_color[channel], fourthird_a);
                    radius[channel] *= (3.0 * (1.0 - alpha_prime)).sqrt();
                }
            }
            SubsurfaceMethod::RandomWalk => {}
        }
    }
    SubsurfaceSetup {
        method,
        weight,
        diffuse_weight,
        radius,
        albedo: clamped_base_color,
        normal,
        roughness,
        alpha,
        ior,
        anisotropy,
        channels,
        sample_weight,
    }
}
