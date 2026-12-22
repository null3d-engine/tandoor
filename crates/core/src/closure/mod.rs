//! The Cycles Principled BSDF closure model.
//!
//! The curves, energy compensation, lookup tables and layering order match the
//! Cycles 5.3.0 implementation in `kernel/svm/closure.h` and the
//! `kernel/closure/bsdf_*.h` headers:
//!
//! - alpha is a transparent BSDF layered under the surface, scaled by alpha;
//! - sheen is a Linearly Transformed Cosines lobe layered first, attenuated by
//!   its albedo and weighted by the sheen tint;
//! - coat is a dielectric GGX lobe on the coat normal and torso, attenuating
//!   lower layers through its Beer-Lambert tinted slab albedo;
//! - metal is a GGX lobe using the F82-Tint conductor Fresnel with the
//!   specular tint as its F82 target;
//! - transmission is either the thin-wall slab (front and back Fresnel with
//!   Beer-Lambert absorption and internal reflection series) or a closed GGX
//!   glass lobe with backface IOR inversion, dispersion and thin-film Fresnel;
//! - dielectric specular is generalized Schlick using the exact dielectric
//!   Fresnel remapped between its real F0 and one, attenuated by its estimated
//!   layer albedo;
//! - diffuse is Lambertian or the improved Oren-Nayar model with energy
//!   compensation; subsurface is thin-wall diffuse/translucent lobes or the
//!   random-walk BSSRDF setup;
//! - emission is attenuated by alpha, sheen and coat.

mod fresnel;
mod lobes;
mod math;
mod principled;
pub mod subsurface;
#[cfg(test)]
mod tests;

pub use fresnel::*;
pub use lobes::*;
pub use math::*;
pub use principled::*;
pub use subsurface::*;

use crate::closure_tables::{
    TABLE_CIE_COLOR_MATCH, TABLE_CIE_D65_SPD, TABLE_GGX_E, TABLE_GGX_E_AVG,
    TABLE_GGX_GEN_SCHLICK_IOR_S, TABLE_GGX_GEN_SCHLICK_S_Z15_Z16, TABLE_GGX_GLASS_E,
    TABLE_GGX_GLASS_E_AVG, TABLE_GGX_GLASS_INV_E, TABLE_GGX_GLASS_INV_E_AVG, TABLE_SHEEN_LTC,
    TABLE_THIN_FILM_CMF,
};

/// The smallest closure weight that allocates a microfacet lobe.
pub const CLOSURE_WEIGHT_CUTOFF: f32 = 1e-5;

/// The maximum number of layers a general closure can hold: sheen, coat,
/// metal, up to two transmission lobes, dielectric, up to two subsurface
/// lobes and diffuse.
pub const GENERAL_CLOSURE_MAX_LAYERS: usize = 9;

/// The thin-film thickness below which the film is treated as absent.
pub const THINFILM_THICKNESS_CUTOFF: f32 = 0.1;

/// The number of roughness samples in the GGX directional tables.
pub const GGX_E_RES_ROUGH: usize = 32;
/// The number of view samples in the GGX directional tables.
pub const GGX_E_RES_MU: usize = 32;
/// The number of IOR samples in the dielectric interpolation table.
pub const GGX_GEN_SCHLICK_RES_IOR: usize = 32;
/// The number of samples on each sheen LTC axis.
pub const SHEEN_RES: usize = 32;
/// The number of entries in one thin-film Fourier table channel.
pub const THIN_FILM_TABLE_SIZE: usize = 512;
/// The smallest BSSRDF channel radius that stays a volume path.
pub const BSSRDF_MIN_RADIUS: f32 = 1e-8;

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
/// The offset of the closed-glass GGX directional reflectance table.
pub const TABLE_GGX_GLASS_E_OFFSET: usize =
    TABLE_GGX_GEN_SCHLICK_S_OFFSET + TABLE_GGX_GEN_SCHLICK_S_Z15_Z16.len();
/// The offset of the closed-glass GGX average reflectance table.
pub const TABLE_GGX_GLASS_E_AVG_OFFSET: usize = TABLE_GGX_GLASS_E_OFFSET + TABLE_GGX_GLASS_E.len();
/// The offset of the backface closed-glass GGX directional reflectance table.
pub const TABLE_GGX_GLASS_INV_E_OFFSET: usize =
    TABLE_GGX_GLASS_E_AVG_OFFSET + TABLE_GGX_GLASS_E_AVG.len();
/// The offset of the backface closed-glass GGX average reflectance table.
pub const TABLE_GGX_GLASS_INV_E_AVG_OFFSET: usize =
    TABLE_GGX_GLASS_INV_E_OFFSET + TABLE_GGX_GLASS_INV_E.len();
/// The offset of the sheen LTC transform and albedo tables.
pub const TABLE_SHEEN_LTC_OFFSET: usize =
    TABLE_GGX_GLASS_INV_E_AVG_OFFSET + TABLE_GGX_GLASS_INV_E_AVG.len();
/// The offset of the normalized thin-film Fourier colour-matching table.
pub const TABLE_THIN_FILM_CMF_OFFSET: usize = TABLE_SHEEN_LTC_OFFSET + TABLE_SHEEN_LTC.len();
/// The offset of the CIE 1931 colour-matching rows used by RGB dispersion.
pub const TABLE_CIE_COLOR_MATCH_OFFSET: usize =
    TABLE_THIN_FILM_CMF_OFFSET + TABLE_THIN_FILM_CMF.len();
/// The offset of the D65 spectral power distribution.
pub const TABLE_CIE_D65_SPD_OFFSET: usize =
    TABLE_CIE_COLOR_MATCH_OFFSET + TABLE_CIE_COLOR_MATCH.len();
/// The number of floats in the closure table buffer.
pub const CLOSURE_TABLE_FLOATS: usize = TABLE_CIE_D65_SPD_OFFSET + TABLE_CIE_D65_SPD.len();

/// The closure tables in one contiguous buffer, in the same layout the kernel
/// reads.
pub fn closure_table_values() -> Vec<f32> {
    let mut values = Vec::with_capacity(CLOSURE_TABLE_FLOATS);
    values.extend_from_slice(&TABLE_GGX_E);
    values.extend_from_slice(&TABLE_GGX_E_AVG);
    values.extend_from_slice(&TABLE_GGX_GEN_SCHLICK_IOR_S);
    values.extend_from_slice(&TABLE_GGX_GEN_SCHLICK_S_Z15_Z16);
    values.extend_from_slice(&TABLE_GGX_GLASS_E);
    values.extend_from_slice(&TABLE_GGX_GLASS_E_AVG);
    values.extend_from_slice(&TABLE_GGX_GLASS_INV_E);
    values.extend_from_slice(&TABLE_GGX_GLASS_INV_E_AVG);
    values.extend_from_slice(&TABLE_SHEEN_LTC);
    values.extend_from_slice(&TABLE_THIN_FILM_CMF);
    values.extend_from_slice(&TABLE_CIE_COLOR_MATCH);
    values.extend_from_slice(&TABLE_CIE_D65_SPD);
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

/// The GGX energy-compensation terms at one view cosine.
///
/// Returns the single-scatter scale and the missing-energy fraction.
pub fn ggx_energy_terms(roughness: f32, view_cosine: f32) -> (f32, f32) {
    let e = ggx_directional_reflectance(roughness, view_cosine);
    let missing = if e > 0.0 { (1.0 - e) / e } else { 0.0 };
    (1.0 + missing, missing)
}

/// The closed-glass GGX directional reflectance and its cosine average at a
/// view cosine and index of refraction. Backface configurations (IOR below one)
/// read the inverse tables with the inverted IOR, as Cycles does.
pub fn ggx_glass_energy(roughness: f32, view_cosine: f32, ior: f32) -> (f32, f32) {
    let rough = roughness.clamp(0.0, 1.0);
    let y = view_cosine.clamp(0.0, 1.0).max(0.0).sqrt();
    let (eta, inverted) = if ior < 1.0 {
        (if ior > 0.0 { 1.0 / ior } else { 1.0 }, true)
    } else {
        (ior, false)
    };
    let z = ((eta - 1.0) / (eta + 1.0)).abs().sqrt();
    let (table_e, table_avg) = if inverted {
        (&TABLE_GGX_GLASS_INV_E, &TABLE_GGX_GLASS_INV_E_AVG)
    } else {
        (&TABLE_GGX_GLASS_E, &TABLE_GGX_GLASS_E_AVG)
    };
    let e = lookup_table_read_3d(
        table_e,
        rough,
        y,
        z,
        0,
        GGX_E_RES_ROUGH,
        GGX_E_RES_MU,
        GGX_GEN_SCHLICK_RES_IOR,
    );
    let eavg = lookup_table_read_2d(
        table_avg,
        rough,
        z,
        0,
        GGX_E_RES_ROUGH,
        GGX_GEN_SCHLICK_RES_IOR,
    );
    (e, eavg)
}

/// The sheen LTC table entries at a view cosine and roughness: transform A,
/// transform B and the lobe albedo.
pub fn sheen_ltc(view_cosine: f32, roughness: f32) -> (f32, f32, f32) {
    let cos_ni = view_cosine.clamp(0.0, 1.0);
    let rough = roughness.clamp(0.0, 1.0);
    let plane = SHEEN_RES * SHEEN_RES;
    let a = lookup_table_read_2d(&TABLE_SHEEN_LTC, cos_ni, rough, 0, SHEEN_RES, SHEEN_RES);
    let b = lookup_table_read_2d(&TABLE_SHEEN_LTC, cos_ni, rough, plane, SHEEN_RES, SHEEN_RES);
    let albedo = lookup_table_read_2d(
        &TABLE_SHEEN_LTC,
        cos_ni,
        rough,
        2 * plane,
        SHEEN_RES,
        SHEEN_RES,
    );
    (a, b, albedo)
}

/// One normalized thin-film Fourier sensitivity sample.
pub fn thin_film_sensitivity(channel: usize, opd: f32) -> (f32, f32) {
    let x = 2.0 * std::f32::consts::PI * opd / 60000.0;
    let size = THIN_FILM_TABLE_SIZE;
    let real = lookup_table_read(&TABLE_THIN_FILM_CMF, x, channel * size, size);
    let imag = lookup_table_read(&TABLE_THIN_FILM_CMF, x, (channel + 3) * size, size);
    (real, imag)
}
