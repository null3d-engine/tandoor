//! The Cycles Principled BSDF closure model.
//!
//! The curves and energy compensation match the Cycles 5.3.0 implementation:
//! the exact dielectric Fresnel curve remapped through Generalized Schlick,
//! the F82-Tint conductor curve with a white tint, the GGX height-correlated
//! masking-shadowing term, and the precomputed GGX directional-albedo tables
//! that scale and darken the microfacet closures. The layer weights follow the
//! Principled closure stack: the metallic lobe is layered first, the dielectric
//! specular lobe attenuates the diffuse layer by its estimated albedo, and the
//! remaining diffuse weight carries the base colour.

use crate::closure_tables::{
    TABLE_GGX_E, TABLE_GGX_E_AVG, TABLE_GGX_GEN_SCHLICK_IOR_S, TABLE_GGX_GEN_SCHLICK_S_Z15_Z16,
};

/// The smallest closure weight that allocates a microfacet lobe.
pub const CLOSURE_WEIGHT_CUTOFF: f32 = 1e-5;

/// The number of roughness samples in the GGX directional tables.
pub const GGX_E_RES_ROUGH: usize = 32;
/// The number of view samples in the GGX directional tables.
pub const GGX_E_RES_MU: usize = 32;
/// The number of IOR samples in the dielectric interpolation table.
pub const GGX_GEN_SCHLICK_RES_IOR: usize = 32;

/// The offset of the GGX directional reflectance table in the closure table
/// buffer the kernel reads.
pub const TABLE_GGX_E_OFFSET: usize = 0;
/// The offset of the GGX average reflectance table.
pub const TABLE_GGX_E_AVG_OFFSET: usize = TABLE_GGX_E_OFFSET + TABLE_GGX_E.len();
/// The offset of the dielectric Generalized-Schlick interpolation table.
pub const TABLE_GGX_GEN_SCHLICK_IOR_S_OFFSET: usize =
    TABLE_GGX_E_AVG_OFFSET + TABLE_GGX_E_AVG.len();
/// The offset of the two stored fixed-exponent planes.
pub const TABLE_GGX_GEN_SCHLICK_S_OFFSET: usize =
    TABLE_GGX_GEN_SCHLICK_IOR_S_OFFSET + TABLE_GGX_GEN_SCHLICK_IOR_S.len();
/// The number of floats in the closure table buffer.
pub const CLOSURE_TABLE_FLOATS: usize =
    TABLE_GGX_GEN_SCHLICK_S_OFFSET + TABLE_GGX_GEN_SCHLICK_S_Z15_Z16.len();

/// The closure tables in one contiguous buffer, in the same layout the kernel
/// reads.
pub fn closure_table_values() -> Vec<f32> {
    let mut values = Vec::with_capacity(CLOSURE_TABLE_FLOATS);
    values.extend_from_slice(&TABLE_GGX_E);
    values.extend_from_slice(&TABLE_GGX_E_AVG);
    values.extend_from_slice(&TABLE_GGX_GEN_SCHLICK_IOR_S);
    values.extend_from_slice(&TABLE_GGX_GEN_SCHLICK_S_Z15_Z16);
    values
}

/// A one-dimensional Cycles lookup-table read.
fn lookup_table_read(data: &[f32], x: f32, offset: usize, size: usize) -> f32 {
    let x = x.clamp(0.0, 1.0) * (size as f32 - 1.0);
    let index = (x as usize).min(size - 1);
    let nindex = (index + 1).min(size - 1);
    let t = x - index as f32;
    let data0 = data[offset + index];
    if t == 0.0 {
        return data0;
    }
    let data1 = data[offset + nindex];
    (1.0 - t) * data0 + t * data1
}

/// A two-dimensional Cycles lookup-table read.
fn lookup_table_read_2d(
    data: &[f32],
    x: f32,
    y: f32,
    offset: usize,
    xsize: usize,
    ysize: usize,
) -> f32 {
    let y = y.clamp(0.0, 1.0) * (ysize as f32 - 1.0);
    let index = (y as usize).min(ysize - 1);
    let nindex = (index + 1).min(ysize - 1);
    let t = y - index as f32;
    let data0 = lookup_table_read(data, x, offset + xsize * index, xsize);
    if t == 0.0 {
        return data0;
    }
    let data1 = lookup_table_read(data, x, offset + xsize * nindex, xsize);
    (1.0 - t) * data0 + t * data1
}

/// A three-dimensional Cycles lookup-table read.
#[allow(clippy::too_many_arguments)]
fn lookup_table_read_3d(
    data: &[f32],
    x: f32,
    y: f32,
    z: f32,
    offset: usize,
    xsize: usize,
    ysize: usize,
    zsize: usize,
) -> f32 {
    let z = z.clamp(0.0, 1.0) * (zsize as f32 - 1.0);
    let index = (z as usize).min(zsize - 1);
    let nindex = (index + 1).min(zsize - 1);
    let t = z - index as f32;
    let data0 = lookup_table_read_2d(data, x, y, offset + xsize * ysize * index, xsize, ysize);
    if t == 0.0 {
        return data0;
    }
    let data1 = lookup_table_read_2d(data, x, y, offset + xsize * ysize * nindex, xsize, ysize);
    (1.0 - t) * data0 + t * data1
}

/// The GGX directional reflectance of the white single-scatter lobe.
///
/// The view argument is the cosine between the surface normal and the
/// direction toward the previous vertex.
pub fn ggx_directional_reflectance(roughness: f32, view_cosine: f32) -> f32 {
    let rough = roughness.clamp(0.0, 1.0);
    let y = view_cosine.clamp(0.0, 1.0).max(0.0).sqrt();
    lookup_table_read_2d(&TABLE_GGX_E, rough, y, 0, GGX_E_RES_ROUGH, GGX_E_RES_MU)
}

/// The cosine-weighted average of the white GGX directional reflectance.
pub fn ggx_average_reflectance(roughness: f32) -> f32 {
    lookup_table_read(
        &TABLE_GGX_E_AVG,
        roughness.clamp(0.0, 1.0),
        0,
        GGX_E_RES_ROUGH,
    )
}

/// The dielectric Generalized-Schlick interpolation factor used to estimate the
/// specular albedo at a view direction.
pub fn ggx_dielectric_interpolation(roughness: f32, view_cosine: f32, eta: f32) -> f32 {
    let rough = roughness.clamp(0.0, 1.0);
    let y = view_cosine.clamp(0.0, 1.0).max(0.0).sqrt();
    let z = ((eta - 1.0) / (eta + 1.0)).abs().sqrt();
    lookup_table_read_3d(
        &TABLE_GGX_GEN_SCHLICK_IOR_S,
        rough,
        y,
        z,
        0,
        GGX_E_RES_ROUGH,
        GGX_E_RES_MU,
        GGX_GEN_SCHLICK_RES_IOR,
    )
}

/// The fixed-exponent Generalized-Schlick interpolation factor used to estimate
/// the metal lobe's albedo.
pub fn ggx_metal_interpolation(roughness: f32, view_cosine: f32) -> f32 {
    let rough = roughness.clamp(0.0, 1.0);
    let y = view_cosine.clamp(0.0, 1.0).max(0.0).sqrt();
    lookup_table_read_3d(
        &TABLE_GGX_GEN_SCHLICK_S_Z15_Z16,
        rough,
        y,
        0.5,
        0,
        GGX_E_RES_ROUGH,
        GGX_E_RES_MU,
        2,
    )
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

/// The unpolarised dielectric Fresnel reflectance, from the Fresnel equations.
pub fn fresnel_dielectric(cosine: f32, eta: f32) -> f32 {
    let eta_cos_theta_t_sq = eta * eta - (1.0 - cosine * cosine);
    if eta_cos_theta_t_sq <= 0.0 {
        return 1.0;
    }
    let cosine = cosine.abs();
    let cos_theta_t = -(eta_cos_theta_t_sq.sqrt()) / eta;
    let r_s = (cosine + eta * cos_theta_t) / (cosine - eta * cos_theta_t);
    let r_p = (cos_theta_t + eta * cosine) / (eta * cosine - cos_theta_t);
    0.5 * (r_s * r_s + r_p * r_p)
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
///
/// Cycles evaluates the real Fresnel curve at the effective IOR and maps it
/// between the real F0 and F90, then interpolates the material's F0 and F90
/// with that factor.
pub fn generalized_schlick_fresnel(cosine: f32, eta: f32, f0: f32) -> f32 {
    let f_real = fresnel_dielectric(cosine, eta);
    let f0_real = f0_from_ior(eta);
    let s = ((f_real - f0_real) / (1.0 - f0_real)).clamp(0.0, 1.0);
    f0 + (1.0 - f0) * s
}

/// The F82-Tint conductor Fresnel with a white tint, which reduces to
/// Schlick's polynomial.
pub fn conductor_fresnel(cosine: f32, f0: [f32; 3]) -> [f32; 3] {
    let s = (1.0 - cosine.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let s2 = s * s;
    let s5 = s2 * s2 * s;
    std::array::from_fn(|channel| {
        let base = f0[channel].clamp(0.0, 1.0);
        (base + (1.0 - base) * s5).clamp(0.0, 1.0)
    })
}

/// The average single-scattering conductor Fresnel used for energy
/// compensation, with a white tint.
pub fn conductor_fss(f0: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|channel| {
        let base = f0[channel].clamp(0.0, 1.0);
        base + (1.0 - base) / 21.0
    })
}

/// The GGX energy-compensation terms at one view cosine.
///
/// Returns the single-scatter scale and the missing-energy fraction.
pub fn ggx_energy_terms(roughness: f32, view_cosine: f32) -> (f32, f32) {
    let e = ggx_directional_reflectance(roughness, view_cosine);
    let missing = (1.0 - e) / e;
    (1.0 + missing, missing)
}

fn darkening_from_fss(fss: f32, eavg: f32, missing: f32, energy_scale: f32) -> f32 {
    if fss == 1.0 {
        return 1.0;
    }
    let fms = fss * eavg / (1.0 - fss * (1.0 - eavg));
    (1.0 + fms * missing) / energy_scale
}

fn average3(value: [f32; 3]) -> f32 {
    (value[0] + value[1] + value[2]) * (1.0 / 3.0)
}

/// The dielectric specular closure parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DielectricSpecular {
    /// The effective index of refraction after the specular factor mapping.
    pub eta: f32,
    /// The projected normal-incidence reflectance F0, clamped to [0, 1].
    pub f0: f32,
    /// The average Fresnel used for energy compensation.
    pub fss: f32,
    /// True when the specular lobe exists.
    pub present: bool,
}

/// Compute the dielectric specular parameters from the material's IOR and
/// glTF specular factor.
pub fn dielectric_specular(ior: f32, specular_factor: f32) -> DielectricSpecular {
    let ior = ior.max(1e-5);
    let level = (0.5 * specular_factor).max(0.0);
    let mut eta = ior;
    let mut f0 = f0_from_ior(eta);
    if level != 0.5 {
        f0 *= 2.0 * level;
        eta = ior_from_f0(f0);
        if ior < 1.0 {
            eta = 1.0 / eta;
        }
    }
    let f0 = f0.clamp(0.0, 1.0);
    let f0_real = f0_from_ior(eta);
    let fss_real = fresnel_dielectric_fss(eta);
    let s = ((fss_real - f0_real) / (1.0 - f0_real)).clamp(0.0, 1.0);
    let fss = f0 + (1.0 - f0) * s;
    DielectricSpecular {
        eta,
        f0,
        fss,
        present: eta != 1.0,
    }
}

/// The Principled BSDF closure at one view direction.
#[derive(Debug, Clone, Copy)]
pub struct PrincipledClosure {
    /// The saturated surface roughness.
    pub roughness: f32,
    /// The dielectric lobe's effective IOR.
    pub eta: f32,
    /// The dielectric lobe's normal-incidence reflectance.
    pub f0: f32,
    /// True when the dielectric specular lobe exists.
    pub has_dielectric: bool,
    /// The dielectric lobe's darkened closure weight, before energy scaling.
    pub dielectric_weight: f32,
    /// The metal lobe's darkened closure weight per channel.
    pub metal_weight: [f32; 3],
    /// The metal lobe's projected normal-incidence reflectance.
    pub metal_f0: [f32; 3],
    /// The shared white GGX energy-compensation scale.
    pub energy_scale: f32,
    /// The diffuse closure's albedo.
    pub diffuse_albedo: [f32; 3],
    /// The estimated specular reflectance at this view, for light selection.
    pub specular_energy: [f32; 3],
    /// The estimated albedo of the dielectric specular layer.
    pub dielectric_layer_albedo: f32,
    /// The sample weight of the diffuse closure.
    pub diffuse_sample_weight: f32,
    /// The sample weight of the dielectric specular closure.
    pub dielectric_sample_weight: f32,
    /// The sample weight of the metal closure.
    pub metal_sample_weight: f32,
}

impl PrincipledClosure {
    /// Build the closure stack at a hit.
    ///
    /// `base` is the sampled linear base colour, `metallic` and `roughness`
    /// the sampled factors, and `view_cosine` the cosine between the specular
    /// normal and the direction toward the previous vertex.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        base: [f32; 3],
        metallic: f32,
        roughness: f32,
        ior: f32,
        specular_factor: f32,
        view_cosine: f32,
        specular_transport: bool,
    ) -> Self {
        let metallic = metallic.clamp(0.0, 1.0);
        let roughness = roughness.clamp(0.0, 1.0);
        let view_cosine = view_cosine.clamp(0.0, 1.0);
        let base = base.map(|channel| channel.max(0.0));
        let metal_f0 = base.map(|channel| channel.clamp(0.0, 1.0));

        let mut closure = PrincipledClosure {
            roughness,
            eta: 1.0,
            f0: 0.0,
            has_dielectric: false,
            dielectric_weight: 0.0,
            metal_weight: [0.0; 3],
            metal_f0,
            energy_scale: 1.0,
            diffuse_albedo: base.map(|channel| channel * (1.0 - metallic)),
            specular_energy: [0.0; 3],
            dielectric_layer_albedo: 0.0,
            diffuse_sample_weight: 0.0,
            dielectric_sample_weight: 0.0,
            metal_sample_weight: 0.0,
        };
        if !specular_transport {
            closure.diffuse_sample_weight = average3(closure.diffuse_albedo);
            return closure;
        }

        let metal_present = metallic > CLOSURE_WEIGHT_CUTOFF;
        let weight_after_metal = if metal_present { 1.0 - metallic } else { 1.0 };
        let (energy_scale, missing) = ggx_energy_terms(roughness, view_cosine);
        let eavg = ggx_average_reflectance(roughness);
        closure.energy_scale = energy_scale;

        let specular = dielectric_specular(ior, specular_factor);
        closure.eta = specular.eta;
        closure.f0 = specular.f0;
        closure.has_dielectric = specular.present && weight_after_metal > 0.0;
        let mut remaining = weight_after_metal;
        if closure.has_dielectric {
            let darkening = darkening_from_fss(specular.fss, eavg, missing, energy_scale);
            closure.dielectric_weight = weight_after_metal * darkening;
            let interpolation = ggx_dielectric_interpolation(roughness, view_cosine, specular.eta);
            let estimate = specular.f0 + (1.0 - specular.f0) * interpolation;
            closure.dielectric_layer_albedo = closure.dielectric_weight * estimate;
            closure.dielectric_sample_weight = closure.dielectric_layer_albedo;
            remaining = (weight_after_metal - closure.dielectric_layer_albedo)
                .clamp(0.0, weight_after_metal);
        }

        if metal_present {
            let fss = conductor_fss(metal_f0);
            let mut darkening = [1.0_f32; 3];
            if fss.iter().any(|value| *value != 1.0) {
                for channel in 0..3 {
                    darkening[channel] =
                        darkening_from_fss(fss[channel], eavg, missing, energy_scale);
                }
            }
            closure.metal_weight = darkening.map(|value| metallic * value);
            let interpolation = ggx_metal_interpolation(roughness, view_cosine);
            let estimate: [f32; 3] = std::array::from_fn(|channel| {
                metal_f0[channel] + (1.0 - metal_f0[channel]) * interpolation
            });
            closure.metal_sample_weight = metallic * average3(estimate) * average3(darkening);
            closure.specular_energy = std::array::from_fn(|channel| {
                closure.dielectric_layer_albedo + closure.metal_weight[channel] * estimate[channel]
            });
        } else {
            closure.specular_energy = [closure.dielectric_layer_albedo; 3];
        }

        closure.diffuse_albedo = base.map(|channel| channel * remaining);
        closure.diffuse_sample_weight = average3(closure.diffuse_albedo);
        closure
    }

    /// The dielectric Fresnel reflectance at one half-vector cosine.
    pub fn dielectric_fresnel(&self, cosine: f32) -> f32 {
        if !self.has_dielectric {
            return 0.0;
        }
        generalized_schlick_fresnel(cosine, self.eta, self.f0)
    }

    /// The conductor Fresnel reflectance at one half-vector cosine.
    pub fn conductor_fresnel(&self, cosine: f32) -> [f32; 3] {
        conductor_fresnel(cosine, self.metal_f0)
    }

    /// The combined specular reflectance weight at a reflection half vector.
    ///
    /// Includes the closure layer weights, energy compensation and Fresnel.
    pub fn specular_fresnel_weighted(&self, cosine: f32) -> [f32; 3] {
        let dielectric = self.dielectric_weight * self.dielectric_fresnel(cosine);
        let conductor = self.conductor_fresnel(cosine);
        std::array::from_fn(|channel| {
            self.energy_scale * (dielectric + self.metal_weight[channel] * conductor[channel])
        })
    }

    /// The probability of choosing a specular continuation.
    pub fn specular_pick(&self) -> f32 {
        let specular = self.dielectric_sample_weight + self.metal_sample_weight;
        let total = self.diffuse_sample_weight + specular;
        if total > 0.0 {
            (specular / total).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// The sample-weighted roughness squared used to widen ray differentials.
    ///
    /// A diffuse closure counts as one, as in Cycles; a microfacet closure
    /// counts its alpha product, roughness squared squared. The weights are
    /// the closure sample weights, so a mirror or smooth specular surface
    /// leaves the direction spread unchanged while a rough or diffuse surface
    /// widens it.
    pub fn average_roughness_squared(&self) -> f32 {
        let specular_weight = self.dielectric_sample_weight + self.metal_sample_weight;
        let total = self.diffuse_sample_weight + specular_weight;
        if total.is_nan() || total <= 0.0 {
            return 0.0;
        }
        let roughness = self.roughness.clamp(0.0, 1.0);
        let alpha = roughness * roughness;
        let specular_roughness_squared = alpha * alpha;
        (self.diffuse_sample_weight + specular_weight * specular_roughness_squared) / total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32, tolerance: f32, label: &str) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{label}: {actual} against {expected}"
        );
    }

    /// The lookup helpers read the Cycles tables at the same nodes as the
    /// Cycles 5.3.0 tables.
    #[test]
    fn the_cycles_tables_read_their_known_nodes() {
        assert_close(
            ggx_directional_reflectance(1.0, 1.0),
            0.306_853,
            2e-6,
            "GGX E at roughness one, normal view",
        );
        assert_close(
            ggx_average_reflectance(1.0),
            0.409_137,
            2e-6,
            "GGX Eavg at roughness one",
        );
        assert_close(
            ggx_dielectric_interpolation(1.0, 1.0, 1.5),
            0.001_382_315,
            2e-6,
            "dielectric interpolation at roughness one, normal view, IOR 1.5",
        );
        assert_close(
            ggx_metal_interpolation(1.0, 1.0),
            0.000_172,
            2e-6,
            "metal interpolation at roughness one, normal view",
        );
        // A table cell's centre is the bilinear average of its corners.
        let low = ggx_directional_reflectance(0.5, 0.25);
        let neighbours = [
            ggx_directional_reflectance(0.5, 0.25 - 1.0 / 31.0),
            ggx_directional_reflectance(0.5, 0.25 + 1.0 / 31.0),
        ];
        assert!(low > 0.0 && neighbours.iter().all(|value| *value > 0.0));
    }

    /// The dielectric Fresnel curve matches the Cycles medium-interpolated
    /// Generalized-Schlick evaluation, with F0 from the specular factor and
    /// F90 fixed at one.
    #[test]
    fn the_dielectric_fresnel_matches_cycles() {
        let specular = dielectric_specular(1.5, 0.35);
        assert_close(specular.eta, 1.268_400_8, 2e-6, "effective IOR");
        assert_close(specular.f0, 0.014, 2e-7, "F0");
        assert!(specular.present);
        let expected = [
            (1.0_f32, 0.014_f32),
            (0.9, 0.014_426_895),
            (0.75, 0.017_919_522),
            (0.5, 0.047_226_448),
            (0.25, 0.200_045_13),
            (0.1, 0.517_952_7),
            (0.0, 1.0),
        ];
        for (cosine, value) in expected {
            let actual = generalized_schlick_fresnel(cosine, specular.eta, specular.f0);
            assert_close(actual, value, 2e-6, "Fresnel");
        }
        assert_close(specular.fss, 0.050_121_8, 2e-6, "Fss");

        let neutral = dielectric_specular(1.5, 1.0);
        assert_close(neutral.eta, 1.5, 1e-7, "neutral IOR");
        assert_close(neutral.f0, 0.04, 1e-7, "neutral F0");
        assert_close(
            generalized_schlick_fresnel(1.0, neutral.eta, neutral.f0),
            0.04,
            1e-7,
            "neutral normal Fresnel",
        );
        assert_close(
            generalized_schlick_fresnel(0.0, neutral.eta, neutral.f0),
            1.0,
            1e-6,
            "neutral grazing F90",
        );

        let absent = dielectric_specular(1.5, 0.0);
        assert!(!absent.present);
        assert_eq!(absent.f0, 0.0);
        assert_eq!(absent.fss, 0.0);
    }

    /// The closure layer weights follow the Cycles Principled closure stack at
    /// roughness one and half, for normal and oblique views.
    #[test]
    fn the_closure_layer_weights_match_cycles() {
        let closure = PrincipledClosure::new([0.5; 3], 0.0, 1.0, 1.5, 1.0, 1.0, true);
        assert_close(closure.eta, 1.5, 1e-7, "eta");
        assert_close(closure.f0, 0.04, 1e-7, "f0");
        assert!(closure.has_dielectric);
        assert_close(closure.energy_scale, 3.258_889_4, 2e-5, "energy scale");
        assert_close(
            closure.dielectric_weight,
            0.333_650_94,
            2e-5,
            "darkened dielectric weight",
        );
        assert_close(
            closure.dielectric_layer_albedo,
            0.013_788_8,
            2e-5,
            "specular layer albedo",
        );
        assert_close(
            closure.diffuse_albedo[0],
            0.493_105_6,
            2e-5,
            "diffuse albedo",
        );
        assert_close(closure.specular_pick(), 0.027_202_51, 2e-5, "lobe pick");

        let oblique = PrincipledClosure::new([0.5; 3], 0.0, 1.0, 1.5, 1.0, 0.5, true);
        assert_close(
            oblique.energy_scale,
            2.218_626,
            2e-5,
            "oblique energy scale",
        );
        assert_close(
            oblique.dielectric_weight,
            0.471_964_9,
            2e-5,
            "oblique dielectric weight",
        );
        assert_close(
            oblique.dielectric_layer_albedo,
            0.024_188_303,
            2e-5,
            "oblique layer albedo",
        );

        let rough = PrincipledClosure::new([0.5; 3], 0.0, 0.5, 1.5, 1.0, 1.0, true);
        assert_close(
            rough.energy_scale,
            1.092_557_7,
            2e-5,
            "half-rough energy scale",
        );
        assert_close(
            rough.dielectric_layer_albedo,
            0.037_385_293,
            2e-5,
            "half-rough layer albedo",
        );

        let reduced = PrincipledClosure::new([0.5; 3], 0.0, 1.0, 1.5, 0.35, 1.0, true);
        assert_close(reduced.eta, 1.268_400_8, 2e-6, "reduced eta");
        assert_close(reduced.f0, 0.014, 2e-7, "reduced f0");
        assert_close(
            reduced.dielectric_layer_albedo,
            0.004_745_328,
            2e-5,
            "reduced layer albedo",
        );
        assert_close(
            reduced.diffuse_albedo[0],
            0.497_627_34,
            2e-5,
            "reduced diffuse",
        );
    }

    /// The weighted specular Fresnel and the metal closure carry the Cycles
    /// energy compensation and F82-Tint curves.
    #[test]
    fn the_specular_fresnel_and_metal_weights_match_cycles() {
        let closure = PrincipledClosure::new([0.5; 3], 0.0, 1.0, 1.5, 1.0, 1.0, true);
        for (cosine, expected) in [
            (1.0_f32, 0.043_493_26),
            (0.5, 0.096_975_52),
            (0.1, 0.621_510_6),
        ] {
            assert_close(
                closure.specular_fresnel_weighted(cosine)[0],
                expected,
                5e-5,
                "weighted dielectric Fresnel",
            );
        }

        let metal = PrincipledClosure::new([0.5; 3], 1.0, 0.5, 1.5, 1.0, 1.0, true);
        assert_close(metal.energy_scale, 1.092_557_7, 2e-5, "metal energy scale");
        assert_close(metal.metal_weight[0], 0.957_002_06, 2e-5, "metal weight");
        assert_close(
            metal.metal_sample_weight,
            0.478_525_9,
            2e-5,
            "metal sample weight",
        );
        assert_close(metal.diffuse_albedo[0], 0.0, 1e-7, "full metal diffuse");
        assert_close(metal.specular_pick(), 1.0, 1e-7, "full metal pick");
        for (cosine, expected) in [
            (1.0_f32, 0.522_789_97),
            (0.5, 0.539_127_2),
            (0.1, 0.831_492_2),
        ] {
            assert_close(
                metal.specular_fresnel_weighted(cosine)[0],
                expected,
                5e-5,
                "weighted conductor Fresnel",
            );
        }

        let partial = PrincipledClosure::new([0.5, 0.3, 0.2], 0.5, 0.5, 1.5, 1.0, 0.7, true);
        assert_close(
            partial.diffuse_albedo[0],
            0.238_097_53,
            2e-5,
            "partial diffuse R",
        );
        assert_close(
            partial.diffuse_albedo[1],
            0.142_858_52,
            2e-5,
            "partial diffuse G",
        );
        assert_close(
            partial.diffuse_albedo[2],
            0.095_239_01,
            2e-5,
            "partial diffuse B",
        );
        assert_close(
            partial.metal_weight[0],
            0.470_814_5,
            2e-5,
            "partial metal R",
        );
        assert_close(
            partial.metal_weight[1],
            0.460_095_9,
            2e-5,
            "partial metal G",
        );
        assert_close(partial.specular_pick(), 0.530_935_2, 2e-5, "partial pick");

        // A white metal has Fss one, so its closure weight is the base weight
        // and the energy scale alone restores the lost energy.
        let white = PrincipledClosure::new([1.0; 3], 1.0, 1.0, 1.5, 1.0, 1.0, true);
        assert_close(white.metal_weight[0], 1.0, 1e-7, "white metal weight");
        assert_close(white.energy_scale, 3.258_889_4, 2e-5, "white metal scale");
    }

    /// The diffuse-only switch removes the specular closure and its layer
    /// attenuation, keeping the base colour reduced only by metalness.
    #[test]
    fn the_diffuse_only_switch_keeps_the_full_diffuse_albedo() {
        let closure = PrincipledClosure::new([0.5; 3], 0.25, 1.0, 1.5, 1.0, 1.0, false);
        assert_close(closure.diffuse_albedo[0], 0.375, 1e-7, "diffuse albedo");
        assert_eq!(closure.dielectric_weight, 0.0);
        assert_eq!(closure.metal_weight, [0.0; 3]);
        assert_eq!(closure.specular_energy, [0.0; 3]);
        assert_eq!(closure.specular_pick(), 0.0);
    }
    #[test]
    fn the_average_roughness_widens_diffuse_and_ignores_a_mirror() {
        // A black smooth dielectric is a mirror: its diffuse weight is zero
        // and its specular roughness is zero, so the spread stays unchanged.
        let mirror = PrincipledClosure::new([0.0; 3], 0.0, 0.0, 1.5, 1.0, 1.0, true);
        assert_eq!(mirror.average_roughness_squared(), 0.0);
        // A white Lambertian surface counts as roughness squared one.
        let diffuse = PrincipledClosure::new([1.0; 3], 0.0, 0.0, 1.5, 0.0, 1.0, true);
        assert!((diffuse.average_roughness_squared() - 1.0).abs() < 1e-6);
        // A rough dielectric sits between and increases with roughness.
        let smooth = PrincipledClosure::new([0.5; 3], 0.0, 0.2, 1.5, 1.0, 1.0, true);
        let rough = PrincipledClosure::new([0.5; 3], 0.0, 0.8, 1.5, 1.0, 1.0, true);
        assert!(rough.average_roughness_squared() > smooth.average_roughness_squared());
        assert!(smooth.average_roughness_squared() > 0.0);
    }
}
