//! The Fresnel curves, the thin film, dispersion and the slab against Cycles
//! and against the laws that define them.
//!
//! The numbers marked "Cycles" come from a small program that compiles the
//! Cycles 5.3 kernel headers `closure/bsdf_util.h`, `closure/bsdf_microfacet.h`
//! and `util/colorspace.h` and prints what the named function returns. Every
//! other expected value follows from a law that the test states.

use super::*;

/// Both sides use the same order of float32 steps, so they differ by the
/// rounding of a few of them.
const TOLERANCE: f32 = 4e-6;

/// Compares two lists of numbers, each to `TOLERANCE` of its own size.
#[track_caller]
fn same(actual: &[f32], expected: &[f32], label: &str) {
    within(actual, expected, TOLERANCE, label);
}

/// Compares two lists of numbers, each to `tolerance` of its own size.
#[track_caller]
fn within(actual: &[f32], expected: &[f32], tolerance: f32, label: &str) {
    assert_eq!(actual.len(), expected.len(), "{label}");
    for (index, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (a - e).abs() <= tolerance * e.abs().max(1e-3),
            "{label} [{index}]: {a} against {e}"
        );
    }
}

const NO_FILM: FresnelThinFilm = FresnelThinFilm {
    thickness: 0.0,
    ior: 0.0,
};

fn film(thickness: f32, ior: f32) -> FresnelThinFilm {
    FresnelThinFilm { thickness, ior }
}

/// Cycles `F0_from_ior`, `ior_from_F0`, `ior_to_z_index` and
/// `fresnel_dielectric_Fss`, on both sides of an index of one.
#[test]
fn the_index_maps_match_cycles() {
    for (ior, f0, z) in [
        (0.6, 0.062_499_993, 0.499_999_97),
        (1.2, 0.008_264_466, 0.301_511_38),
        (2.6, 0.197_530_84, 0.666_666_6),
    ] {
        same(&[f0_from_ior(ior), ior_to_z_index(ior)], &[f0, z], "index");
    }
    // The reflectance is held between 0 and 0.99.
    for (f0, ior) in [
        (-0.3, 1.0),
        (0.07, 1.719_516_4),
        (0.5, 5.828_427),
        (0.995, 397.996_8),
    ] {
        same(&[ior_from_f0(f0)], &[ior], "index from F0");
    }
    // An index of one is no interface, so nothing reflects.
    for (eta, fss) in [
        (0.4, 0.874_880_55),
        (0.7, 0.550_331_7),
        (1.0, 0.0),
        (1.3, 0.055_693_824),
        (2.2, 0.190_863),
    ] {
        same(&[fresnel_dielectric_fss(eta)], &[fss], "average Fresnel");
    }
}

/// Cycles `fresnel_dielectric_polarized` on both sides of the Brewster angle,
/// from both sides of the interface, with no interface at all, and at the
/// critical angle.
#[test]
fn the_polarized_dielectric_matches_cycles() {
    #[rustfmt::skip]
    let cases = [
        // cosine, eta, r_s, r_p, refracted cosine, signs, mean
        (0.7, 1.45, 0.082_037_38, 0.005_890_344_3, -0.870_305_5, [-1.0, 1.0], 0.043_963_864),
        (0.35, 1.45, 0.269_873_83, 0.040_52, -0.763_308_4, [-1.0, -1.0], 0.155_196_92),
        (-0.8, 1.7, 0.109_369_91, 0.034_170_236, -0.935_645_5, [-1.0, 1.0], 0.071_770_07),
        (0.9, 0.7, 0.059_210_57, 0.011_650_996, -0.782_460_7, [1.0, -1.0], 0.035_430_78),
        (0.75, 0.7, 0.282_996_6, 0.053_787_746, -0.327_326_77, [1.0, 1.0], 0.168_392_17),
        (1.0, 1.0, 0.0, 0.0, -1.0, [1.0, 1.0], 0.0),
    ];
    for (cosine, eta, r_s, r_p, cos_t, phasor, mean) in cases {
        let label = format!("cosine {cosine} eta {eta}");
        let actual = fresnel_dielectric_polarized(cosine, eta);
        let refracted = actual.cos_theta_t.expect("a refracted ray");
        // The square root of a small difference grows its rounding.
        within(
            &[actual.r_s, actual.r_p, refracted],
            &[r_s, r_p, cos_t],
            2e-5,
            &label,
        );
        assert_eq!((actual.phasor, actual.tir), (phasor, false), "{label}");
        let (value, refracted) = fresnel_dielectric_with_cos_t(cosine, eta);
        within(
            &[
                value,
                refracted.expect("a refracted ray"),
                fresnel_dielectric(cosine, eta),
            ],
            &[mean, cos_t, mean],
            2e-5,
            &label,
        );
    }
    // The refracted ray has already vanished exactly at the critical angle.
    for (cosine, eta) in [(0.0, 1.0), (0.2, 0.7)] {
        assert!(fresnel_dielectric_polarized(cosine, eta).tir);
        assert_eq!(fresnel_dielectric_with_cos_t(cosine, eta), (1.0, None));
    }
}

const F0: Color = [0.05, 0.3, 0.8];
const F90: Color = [0.9, 1.0, 0.7];

/// Cycles `generalized_schlick_fresnel` with the real curve (a negative
/// exponent) and without a film.
#[test]
fn the_real_curve_between_f0_and_f90_matches_cycles() {
    let at_cutoff = film(THINFILM_THICKNESS_CUTOFF, 1.9);
    #[rustfmt::skip]
    let cases = [
        (0.35, 1.45, NO_FILM, [0.156_846_39, 0.387_991_16, 0.787_429_87], Some(-0.763_308_4)),
        (0.7, 1.45, NO_FILM, [0.058_997_26, 0.307_409_52, 0.798_941_5], Some(-0.870_305_5)),
        (0.75, 0.7, NO_FILM, [0.170_412_63, 0.399_163_37, 0.785_833_84], Some(-0.327_326_77)),
        // Total internal reflection returns F90.
        (0.2, 0.7, NO_FILM, F90, None),
        // A film at the cutoff is still no film.
        (0.35, 1.45, at_cutoff, [0.156_846_39, 0.387_991_16, 0.787_429_87], Some(-0.763_308_4)),
        // The real curve is flat at one, so there is nothing to blend by.
        (0.6, 1e9, NO_FILM, F0, Some(-1.0)),
    ];
    for (cosine, ior, thin_film, expected, cos_t) in cases {
        let label = format!("cosine {cosine} index {ior}");
        let (value, refracted) = generalized_schlick_fresnel_rgb(cosine, ior, F0, F90, thin_film);
        within(&value, &expected, 1e-5, &label);
        assert_eq!(refracted.is_some(), cos_t.is_some(), "{label}");
        within(
            refracted.as_slice(),
            cos_t.as_slice(),
            2e-5,
            &format!("{label} refracted cosine"),
        );
        // With F90 at one, the scalar form is the same curve.
        let (white, _) = generalized_schlick_fresnel_rgb(cosine, ior, F0, [1.0; 3], NO_FILM);
        if ior < 1e3 {
            same(
                &F0.map(|f0| generalized_schlick_fresnel(cosine, ior, f0)),
                &white,
                &format!("{label} scalar"),
            );
        }
    }
}

/// Cycles `generalized_schlick_fresnel` with a positive exponent. Below an
/// index of one the refracted angle leads.
#[test]
fn the_power_curve_matches_cycles() {
    for (cosine, ior, expected) in [
        (0.35, 1.45, [0.238_198_25, 0.454_986_8, 0.777_859_03]),
        (0.8, 0.7, [0.117_494_45, 0.355_583_67, 0.792_059_5]),
        // At an index of one the incident angle leads. The refracted one is
        // the same angle, but it has lost its digits this near to grazing.
        (3e-4, 1.0, [0.899_107_8, 0.999_265_3, 0.700_104_95]),
    ] {
        let value = generalized_schlick_fresnel_power(cosine, ior, F0, F90, 3.5);
        within(
            &value.expect("a refracted ray"),
            &expected,
            1e-5,
            &format!("cosine {cosine} index {ior}"),
        );
    }
    for (cosine, ior) in [(0.2, 0.7), (0.0, 1.0)] {
        assert_eq!(
            generalized_schlick_fresnel_power(cosine, ior, F0, F90, 3.5),
            None,
            "total internal reflection"
        );
    }
}

/// Cycles `fresnel_f82tint_B`, `fresnel_f82_Fss` and `fresnel_f82`, and the
/// definition of the tint: at a cosine of 1/7 the curve is Schlick's times the
/// tint.
#[test]
fn the_f82_metal_matches_cycles() {
    let tint = [0.7, 0.4, 0.9];
    let b = fresnel_f82tint_b(F0, tint);
    same(&b, &[2.592_270_9, 6.607_249_7, 1.575_444_3], "B");
    let average = [0.074_664_52, 0.280_894_85, 0.797_020_3];
    same(&fresnel_f82_fss(F0, b), &average, "average");
    let white = [0.095_238_1, 0.333_333_34, 0.809_523_8];
    same(&conductor_fss(F0), &white, "average of a white tint");

    let at = |cosine| conductor_fresnel_f82(cosine, F0, b);
    same(&at(0.3), &[0.118_173_08, 0.184_448_11, 0.778_009_2], "0.3");
    same(
        &at(0.12),
        &[0.406_881_96, 0.301_200_36, 0.817_749_26],
        "0.12",
    );
    same(
        &conductor_fresnel(0.3, F0),
        &[0.209_666_49, 0.417_649, 0.833_614],
        "0.3 with a white tint",
    );

    let schlick = conductor_fresnel(1.0 / 7.0, F0);
    same(&at(1.0 / 7.0), &mul(schlick, tint), "82 degrees");
}

/// Cycles `fresnel_conductor_polarized`: the real curves of a metal under a
/// film, and the F82 reflectance with the phases of the real metal.
#[test]
fn the_polarized_conductor_matches_cycles() {
    #[rustfmt::skip]
    let cases = [
        // cosine, film index, n, k, F82; r_s, r_p; phase of s; phase of p
        ([0.6, 1.3, 0.4, 2.7, -1.0], [0.879_573_5, 0.720_338_94],
            [-0.868_059_46, -0.496_460_14], [0.166_240_6, 0.986_085_24]),
        ([0.35, 1.3, 2.9, 1.4, -1.0], [0.597_685_6, 0.041_212_462],
            [-0.989_306_3, -0.145_852_85], [-0.255_336_94, 0.966_852_1]),
        ([0.85, 1.6, 1.1, 0.5, -1.0], [0.137_566_67, 0.032_379_124],
            [0.371_662_1, -0.928_368_1], [-0.873_035_25, 0.487_657_07]),
        ([0.35, 1.3, 2.9, 1.4, 0.45], [0.256_245_7, 0.256_245_7],
            [-0.989_306_3, -0.145_852_85], [-0.255_336_94, 0.966_852_1]),
        // A target of zero is still a target.
        ([0.2, 1.3, 0.4, 2.7, 0.0], [0.038_792_91, 0.038_792_91],
            [-0.985_326_4, -0.170_680_45], [-0.750_591_04, 0.660_766_96]),
        // The same material on both sides reflects nothing and shifts nothing.
        ([1.0, 1.0, 1.0, 0.0, -1.0], [0.0, 0.0], [1.0, 0.0], [1.0, 0.0]),
    ];
    for ([cosine, ambient, n, k, f82], reflectance, phase_s, phase_p) in cases {
        let (r_s, r_p, s, p) = fresnel_conductor_polarized(cosine, ambient, n, k, f82);
        let label = format!("cosine {cosine} n {n} k {k} F82 {f82}");
        within(&[r_s, r_p], &reflectance, 2e-5, &label);
        within(&[s.re, s.im], &phase_s, 2e-5, &format!("{label} s phase"));
        within(&[p.re, p.im], &phase_p, 2e-5, &format!("{label} p phase"));
    }
}

/// Cycles `fresnel_iridescence_channel` over a dielectric. The third film is
/// thinner than a nanometre, so its index blends towards the outside.
#[test]
fn a_film_on_a_dielectric_matches_cycles() {
    #[rustfmt::skip]
    let cases = [
        // outside, film, inside, cosine
        (1.0, film(420.0, 1.9), 1.45, 0.35, [0.241_024_67, 0.276_119_47, 0.182_113_68]),
        (1.2, film(260.0, 1.35), 1.8, 0.7, [0.043_822_73, 0.051_789_116, 0.034_116_48]),
        (1.2, film(0.4, 1.7), 2.1, 0.45, [0.146_574_62, 0.146_562_46, 0.146_538_39]),
        (1.0, film(420.0, 1.6), 1.05, 0.3, [0.350_172_04, 0.072_926_08, 0.419_335_57]),
        // Total internal reflection at the top of the film.
        (1.0, film(420.0, 0.8), 1.5, 0.3, [1.0; 3]),
    ];
    for (ambient, thin_film, substrate, cosine, expected) in cases {
        let value: Color = std::array::from_fn(|channel| {
            thin_film_dielectric_channel(channel, ambient, thin_film, substrate, cosine)
        });
        within(&value, &expected, 2e-5, &format!("{thin_film:?} {cosine}"));
    }
}

/// Cycles `generalized_schlick_fresnel` with a film, which scales each channel
/// by how near it is to the reflectance at the normal.
#[test]
fn the_tint_of_a_film_matches_cycles() {
    #[rustfmt::skip]
    let cases = [
        (0.35, 1.45, film(420.0, 1.9), [0.163_941_59, 0.375_844_45, 0.439_199_27], Some(-0.763_308_4)),
        (0.8, 1.45, film(420.0, 1.9), [0.143_640_9, 0.132_502_18, 0.358_278_72], Some(-0.910_371)),
        (0.55, 1.6, film(0.4, 1.3), [0.036_273_49, 0.085_309_79, 0.150_675_6], Some(-0.852_959)),
        (0.9, 1.6, film(230.0, 1.3), [0.018_642_21, 0.051_092_282, 0.042_534_16], Some(-0.962_175_3)),
        (0.9, 0.7, film(310.0, 1.35), [0.089_408_65, 0.307_491_72, 0.315_122_9], Some(-0.782_460_8)),
        (0.2, 0.7, film(310.0, 1.35), [1.0; 3], None),
        // The bulk alone reflects too little to scale by.
        (0.7, 1.004, film(310.0, 1.35), [0.013_344_761, 0.080_709_96, 0.103_732_53], Some(-0.702_890_9)),
    ];
    for (cosine, ior, thin_film, expected, cos_t) in cases {
        let label = format!("cosine {cosine} index {ior} {thin_film:?}");
        let tint = [0.02, 0.05, 0.09];
        let (value, refracted) =
            generalized_schlick_fresnel_rgb(cosine, ior, tint, [1.0; 3], thin_film);
        // The sum of the film's paths cancels, which grows the rounding.
        within(&value, &expected, 5e-5, &label);
        assert_eq!(refracted.is_some(), cos_t.is_some(), "{label}");
        within(refracted.as_slice(), cos_t.as_slice(), 2e-5, &label);
    }
}

/// Cycles `fresnel_iridescence_channel` over a metal, with its real curves and
/// with an F82 target.
#[test]
fn a_film_on_a_metal_matches_cycles() {
    #[rustfmt::skip]
    let cases = [
        // outside, film, n, k, F82, cosine
        (1.0, film(420.0, 1.9), [0.4, 2.7, -1.0], 0.35, [0.652_974_96, 0.776_010_6, 0.800_662_8]),
        (1.2, film(260.0, 1.35), [2.9, 1.4, -1.0], 0.7, [0.264_249_53, 0.267_396_3, 0.220_828_18]),
        (1.2, film(0.4, 1.7), [2.9, 1.4, 0.45], 0.45, [0.277_471_8, 0.277_476_55, 0.277_481_32]),
        (1.0, film(310.0, 1.35), [0.4, 2.7, 0.8], 0.3, [0.830_149_4, 0.877_538, 0.740_157_1]),
        (1.0, film(420.0, 0.8), [1.5, 1.0, -1.0], 0.3, [1.0; 3]),
    ];
    for (ambient, thin_film, [n, k, f82], cosine, expected) in cases {
        let value: Color = std::array::from_fn(|channel| {
            thin_film_conductor_channel(channel, ambient, thin_film, n, k, f82, cosine)
        });
        within(&value, &expected, 2e-5, &format!("{thin_film:?} {cosine}"));
    }
}

/// The indices of a metal from its colour. By the paper that Cycles follows
/// ("Artist Friendly Metallic Fresnel"), the metal reflects its colour at the
/// normal, and its real index runs from the largest that can do so to the
/// smallest as the edge colour goes from black to white. The edge colour is the
/// Schlick curve at a cosine of 1/7 times the tint, as F82-Tint defines it.
#[test]
fn a_metal_colour_gives_the_indices_that_reflect_it() {
    let f0 = [0.35, 0.9, 1.0];
    let tint = [0.7, 0.4, 0.9];
    let b = fresnel_f82tint_b(f0, tint);
    let (n, k, edge) = conductor_nk_from_f0_f82(f0, b);
    let schlick = conductor_fresnel(1.0 / 7.0, f0);
    same(&edge, &mul(schlick, tint), "edge colour");
    for channel in 0..2 {
        let normal = fresnel_conductor_polarized(1.0, 1.0, n[channel], k[channel], -1.0);
        within(
            &[normal.0, normal.1],
            &[f0[channel]; 2],
            1e-5,
            "reflectance at the normal",
        );
        let root = f0[channel].sqrt();
        let largest = (1.0 + root) / (1.0 - root);
        let smallest = (1.0 - f0[channel]) / (1.0 + f0[channel]);
        within(
            &[(largest - n[channel]) / (largest - smallest)],
            &[edge[channel]],
            1e-5,
            "place between the two real indices",
        );
    }

    // Cycles `microfacet_fresnel` for an F82-Tint metal under a film. The last
    // colour is white, which Cycles holds at 0.999 so that the index is finite.
    for (thin_film, cosine, expected) in [
        (
            film(310.0, 1.35),
            0.3,
            [0.379_039_23, 0.881_512_5, 0.998_209_83],
        ),
        (film(520.0, 1.8), 0.75, [0.450_583_46, 0.833_271, 0.998_505]),
    ] {
        let value: Color = std::array::from_fn(|channel| {
            thin_film_conductor_channel(
                channel,
                1.0,
                thin_film,
                n[channel],
                k[channel],
                edge[channel],
                cosine,
            )
        });
        within(&value, &expected, 2e-5, &format!("{thin_film:?}"));
    }
}

/// The Abbe number is `(n_d - 1) / (n_F - n_C)`, over the Fraunhofer lines at
/// 587.6, 486.1 and 656.3 nm, and Cauchy's index is a line in the inverse square
/// of the wavelength. Light that leaves the glass sees the inverse index.
#[test]
fn dispersion_follows_the_abbe_number() {
    let (index, abbe) = (1.6_f32, 31.0);
    let at = |wavelength| glass_ior_at_wavelength(index, 1.0 / abbe, wavelength, false);
    same(&[at(0.5876)], &[index], "index at the d line");
    let spread = at(0.4861) - at(0.6563);
    within(
        &[(index - 1.0) / spread],
        &[abbe],
        1e-4,
        "Abbe number from the F and C lines",
    );
    let inverse_square = |wavelength: f32| 1.0 / (wavelength * wavelength);
    let slope = spread / (inverse_square(0.4861) - inverse_square(0.6563));
    for wavelength in [0.41_f32, 0.72] {
        let line = index + slope * (inverse_square(wavelength) - inverse_square(0.5876));
        same(&[at(wavelength)], &[line], "Cauchy line");
        same(
            &[glass_ior_at_wavelength(index, 1.0 / abbe, wavelength, true)],
            &[1.0 / line],
            "from inside",
        );
        // Without dispersion every wavelength sees the index itself.
        let plain = |backfacing| glass_ior_at_wavelength(index, 0.0, wavelength, backfacing);
        assert_eq!([plain(false), plain(true)], [index, 1.0 / index]);
    }
}

/// Cycles `sample_wavelength` and `wavelength_to_rgb_d65`, and the reason for
/// both: the weights of all the sampled wavelengths average to white.
#[test]
fn sampled_wavelengths_match_cycles_and_add_up_to_white() {
    for (rand, wavelength, density) in [
        (0.0, 0.38, 0.189_586_71),
        (0.13, 0.474_822_76, 1.127_285_5),
        (0.5, 0.556_783_9, 2.236_299_8),
        (0.92, 0.664_783_36, 0.697_622),
    ] {
        let actual = sample_wavelength(rand);
        within(
            &[actual.0, actual.1],
            &[wavelength, density],
            1e-5,
            "wavelength and density",
        );
    }
    for (wavelength, rgb) in [
        (0.4537, [0.464_442_5, -0.689_897_5, 8.259_046]),
        (0.5463, [-1.148_264_6, 5.834_621_4, -0.657_771_8]),
        (0.6129, [8.125_293, -0.199_874_83, -0.139_320_64]),
        (0.3799, [0.0; 3]),
        (0.7812, [0.0; 3]),
    ] {
        within(
            &wavelength_to_rgb_d65(wavelength),
            &rgb,
            5e-5,
            &format!("colour at {wavelength}"),
        );
    }

    let samples = 2000;
    let mut mean = [0.0; 3];
    for index in 0..samples {
        let (wavelength, density) = sample_wavelength((index as f32 + 0.5) / samples as f32);
        let weight = dispersion_throughput_weight(wavelength, density);
        mean = add(mean, scale(weight, 1.0 / samples as f32));
    }
    within(&mean, &[1.0; 3], 2e-3, "mean weight");
}

/// Cycles `slab_color_at_angle` and `bsdf_thin_glass_transmission_alpha`.
#[test]
fn the_slab_and_its_roughness_match_cycles() {
    let color = [0.2, 0.5, 0.85];
    #[rustfmt::skip]
    let cases = [
        (0.35, 1.45, [0.121_419_616, 0.403_296_7, 0.808_225_8]),
        (-0.6, 1.2, [0.115_407_33, 0.394_571_66, 0.804_091_7]),
        // Along a slab with no refraction, Cycles takes no depth at all.
        (0.0, 1.0, [1.0; 3]),
    ];
    for (cosine, ior, expected) in cases {
        within(
            &slab_color_at_angle(color, cosine, ior),
            &expected,
            1e-5,
            &format!("slab at {cosine} index {ior}"),
        );
    }
    for (alpha, eta, expected) in [
        (0.37, 1.45, 0.167_585_49),
        (0.6, 2.1, 0.620_304_5),
        (1.0, 2.9, 1.0),
    ] {
        let actual = thin_glass_transmission_alpha(alpha, eta);
        same(&[actual], &[expected], "transmitted roughness");
    }
}

/// Cycles `bsdf_thin_glass_fresnel` without a film and with one.
#[test]
fn a_thin_pane_matches_cycles() {
    let specular = [0.9, 0.5, 1.2];
    let color = [0.2, 0.5, 0.85];
    #[rustfmt::skip]
    let cases = [
        (0.35, 1.45, NO_FILM,
            [0.153_861_06, 0.157_381_25, 0.236_431_57], [0.087_292_224, 0.298_925_73, 0.578_605_8]),
        (0.35, 1.45, film(420.0, 1.9),
            [0.224_423_87, 0.188_343_96, 0.302_909_64], [0.067_779_79, 0.289_814_4, 0.514_139_8]),
        (0.8, 1.6, film(230.0, 1.3),
            [0.040_891_718, 0.030_158_352, 0.072_353_59], [0.168_830_23, 0.457_717_98, 0.769_726_16]),
        // Total internal reflection lets nothing through.
        (0.2, 0.7, NO_FILM, [1.0; 3], [0.0; 3]),
    ];
    for (cosine, ior, thin_film, reflectance, transmittance) in cases {
        let label = format!("cosine {cosine} index {ior} {thin_film:?}");
        let pane = thin_glass_fresnel(ior, specular, color, thin_film, cosine);
        within(&pane.reflectance, &reflectance, 5e-5, &label);
        within(&pane.transmittance, &transmittance, 5e-5, &label);
    }
}

/// A coefficient pair keeps its reflected and its transmitted half apart, and
/// only a pair of two black halves is zero.
#[test]
fn a_coefficient_pair_keeps_its_halves_apart() {
    let pair = FresnelCoeff::new([0.2, 0.3, 0.4], [0.5, 0.6, 0.7]);
    let twice = pair.multiply(FresnelCoeff::new([2.0; 3], [3.0; 3]));
    same(&twice.reflectance, &[0.4, 0.6, 0.8], "reflected product");
    same(
        &twice.transmittance,
        &[1.5, 1.8, 2.1],
        "transmitted product",
    );
    let split = pair.split([0.1, 0.5, 0.9]);
    same(&split.reflectance, &[0.02, 0.15, 0.36], "reflected split");
    same(
        &split.transmittance,
        &[0.45, 0.3, 0.07],
        "transmitted split",
    );
    same(&pair.sum(), &[0.7, 0.9, 1.1], "sum");
    let only = |reflective, refractive| FresnelCoeff::from_flags(reflective, refractive);
    assert_eq!(only(true, false).reflectance, [1.0; 3]);
    assert_eq!(only(true, false).transmittance, [0.0; 3]);
    assert!(!only(true, false).is_zero() && !only(false, true).is_zero());
    assert!(only(false, false).is_zero());
    // A black base stays black under a negative power too.
    same(
        &safe_pow_color([0.0, 0.25, 4.0], -0.5),
        &[0.0, 2.0, 0.5],
        "power",
    );
}
