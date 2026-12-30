//! The subsurface formulas against Cycles 5.3.
//!
//! The expected numbers come from the Cycles kernel functions themselves,
//! compiled for the CPU in single precision and called with the inputs below.
//! Each test names its functions. The inputs differ in every component, and
//! each test reaches every branch of its functions.

use super::*;
use SubsurfaceMethod::{Burley, RandomWalk, RandomWalkLegacy, RandomWalkSkin};

/// Compare with the numbers of Cycles. The tolerance leaves room for the last
/// digits of another platform's `exp`, `pow` and `atan`.
fn matches_cycles<const N: usize>(actual: [f32; N], expected: [f32; N], label: &str) {
    for (index, (a, e)) in actual.into_iter().zip(expected).enumerate() {
        assert!(
            (a - e).abs() <= 1e-5 * e.abs().max(0.1),
            "{label}, value {index}: {a} against {e}"
        );
    }
}

fn pair((first, second): (f32, f32)) -> [f32; 2] {
    [first, second]
}

fn normal() -> [f32; 3] {
    normalize([0.3, -0.5, 0.8])
}

/// The two overloads of `subsurface_random_walk_remap` in
/// `integrator/subsurface_random_walk.h`: the fit in albedo and anisotropy, and
/// the Van de Hulst mapping.
#[test]
fn the_albedo_inversions_match_cycles() {
    for (anisotropy, sigma_t, alphas) in [
        (0.0, 2.5, [0.136_624_7, 0.613_351_3, 0.977_255_2]),
        (0.3, 3.571_428_5, [0.191_709_92, 0.696_117_3, 0.983_218_9]),
        (0.6, 6.250_000_5, [0.292_441_5, 0.796_975_43, 0.989_291_67]),
        (0.85, 16.666_67, [0.528_990_3, 0.915_515_3, 0.998_006_6]),
    ] {
        for (albedo, alpha) in [0.03, 0.2, 0.7].into_iter().zip(alphas) {
            matches_cycles(
                pair(random_walk_remap_scalar(albedo, 0.4, anisotropy)),
                [sigma_t, alpha],
                &format!("fit at albedo {albedo}, anisotropy {anisotropy}"),
            );
        }
    }
    for (anisotropy, alphas) in [
        (-0.6, [0.328_813_46, 0.749_051_8, 0.992_042_84]),
        (0.45, [0.587_656_1, 0.896_729_5, 0.997_250_3]),
        (0.9, [0.886_857_03, 0.979_490_64, 0.999_498_9]),
    ] {
        for (albedo, alpha) in [0.12, 0.37, 0.85].into_iter().zip(alphas) {
            matches_cycles(
                pair(random_walk_remap_van_de_hulst(albedo, 0.4, anisotropy)),
                [2.5, alpha],
                &format!("Van de Hulst at albedo {albedo}, anisotropy {anisotropy}"),
            );
        }
    }
}

/// `subsurface_random_walk_coefficients`. Cycles takes the Van de Hulst mapping
/// for the new random walk and for a negative anisotropy, and the fit for the
/// older methods from an anisotropy of zero up. The dark second channel falls
/// under the smallest scattering albedo in two of the cases.
#[test]
fn the_random_walk_medium_matches_cycles() {
    let van_de_hulst = RandomWalkMedium {
        sigma_t: [5.0, 20.0, 1.666_666_6],
        sigma_s: [4.425_773_6, 5.695_072, 1.658_003_1],
        alpha: [0.885_154_7, 0.284_753_62, 0.994_801_9],
        throughput: [2.0, 11.25, 1.125],
    };
    let negative = RandomWalkMedium {
        sigma_t: [5.0, 20.0, 1.666_666_6],
        sigma_s: [3.826_513_8, 4.0, 1.646_333_2],
        alpha: [0.765_302_8, 0.2, 0.987_799_94],
        throughput: [2.0, 8.108_691, 1.125],
    };
    let fit = RandomWalkMedium {
        sigma_t: [9.090_909, 36.363_636, 3.030_303],
        sigma_s: [8.091_153, 10.656_775, 3.022_774],
        alpha: [0.890_026_8, 0.293_061_32, 0.997_515_44],
        throughput: [2.0, 11.25, 1.125],
    };
    let isotropic_fit = RandomWalkMedium {
        sigma_t: [5.0, 20.0, 1.666_666_6],
        sigma_s: [4.055_534_4, 4.0, 1.652_922],
        alpha: [0.811_106_86, 0.2, 0.991_753_2],
        throughput: [2.0, 9.978_611, 1.125],
    };
    for (method, anisotropy, expected) in [
        (RandomWalk, 0.45, van_de_hulst),
        (RandomWalkSkin, -0.3, negative),
        (RandomWalkSkin, 0.45, fit),
        (RandomWalkLegacy, 0.0, isotropic_fit),
    ] {
        let medium = random_walk_coefficients(
            [0.35, 0.04, 0.8],
            [0.2, 0.05, 0.6],
            anisotropy,
            method,
            [0.7, 0.45, 0.9],
        );
        let label = format!("{method:?} at anisotropy {anisotropy}");
        matches_cycles(medium.sigma_t, expected.sigma_t, &label);
        matches_cycles(medium.sigma_s, expected.sigma_s, &label);
        matches_cycles(medium.alpha, expected.alpha, &label);
        matches_cycles(medium.throughput, expected.throughput, &label);
    }
}

/// `diffusion_length_dwivedi`, `eval_phase_dwivedi` and `sample_phase_dwivedi`.
#[test]
fn the_dwivedi_guiding_matches_cycles() {
    matches_cycles(
        [0.2, 0.45, 0.83, 0.99].map(diffusion_length_dwivedi),
        [1.000_093_8, 1.026_690_6, 1.505_704_5, 5.796_736],
        "diffusion length",
    );
    let (length, phase_log) = (1.505_704_5, 1.600_372_7);
    matches_cycles(
        [-0.7, 0.35].map(|cosine| phase_dwivedi_eval(length, phase_log, cosine)),
        [0.283_290_2, 0.540_669_74],
        "phase density",
    );
    matches_cycles(
        [0.0, 0.3, 0.8, 1.0].map(|rand| phase_dwivedi_sample(length, phase_log, rand)),
        [-1.0, -0.044_610_38, 0.809_232_9, 1.0],
        "sampled cosine",
    );
}

/// `volume_sample_channel_pdf` and `volume_sample_channel` in
/// `closure/volume.h`.
#[test]
fn the_colour_channel_choice_matches_cycles() {
    let albedo = [0.9, 0.4, 0.65];
    let expected = [0.159_292_03, 0.188_790_56, 0.651_917_4];
    // The probabilities do not depend on how bright the path is, or on a sign.
    for brightness in [1.0, 0.1] {
        let throughput = scale([0.3, -0.8, 1.7], brightness);
        matches_cycles(
            volume_channel_pdf(albedo, throughput),
            expected,
            "channel probabilities",
        );
        for (rand, channel) in [(0.1, 0), (0.2, 1), (0.95, 2)] {
            assert_eq!(sample_volume_channel(albedo, throughput, rand).0, channel);
        }
    }
    // A path too dark to divide by picks every channel alike.
    assert_eq!(
        volume_channel_pdf(albedo, [1e-9, 3e-9, 2e-9]),
        [1.0 / 3.0; 3]
    );
    // A number on the border of two channels belongs to the upper one, so the
    // numbers from zero up to one split exactly by the probabilities.
    for (rand, channel) in [(0.0, 0), (0.25, 1), (0.5, 2)] {
        let picked = sample_volume_channel([0.25, 0.25, 0.5], [1.0; 3], rand);
        assert_eq!(picked, (channel, [0.25, 0.25, 0.5]));
    }
}

/// `phase_henyey_greenstein`, `phase_sample_direction` and
/// `phase_henyey_greenstein_sample` in `closure/volume_util.h`. Cycles takes the
/// isotropic density under an anisotropy of 0.001, and the full formula at it.
#[test]
fn the_henyey_greenstein_phase_matches_cycles() {
    for (g, density, direction, pdf) in [
        (
            -0.55,
            [0.107_776_634, 0.015_990_803],
            [-0.556_304_34, 0.214_086_86, -0.802_927_26],
            0.366_036_83,
        ),
        (
            0.0009,
            [0.079_577_47, 0.079_577_47],
            [-0.433_927_36, -0.837_429_05, 0.332_294_17],
            0.079_577_47,
        ),
        (
            0.001,
            [0.079_434_24, 0.079_792_61],
            [-0.773_521_36, -0.272_670_03, -0.572_115],
            0.079_444_006,
        ),
        (
            0.35,
            [0.036_450_166, 0.202_035_6],
            [-0.754_814_1, -0.616_596_46, -0.223_751_04],
            0.053_711_098,
        ),
        (
            0.8,
            [0.006_833_333, 0.320_292_95],
            [-0.244_173_57, -0.819_141_4, 0.519_024_5],
            0.103_276_73,
        ),
    ] {
        let label = format!("anisotropy {g}");
        matches_cycles(
            [-0.6, 0.9].map(|cosine| phase_henyey_greenstein(cosine, g)),
            density,
            &label,
        );
        let sampled = sample_phase_henyey_greenstein(normal(), g, [0.22, 0.7]);
        matches_cycles(sampled.0, direction, &label);
        matches_cycles([sampled.1], [pdf], &label);
    }
    matches_cycles(
        sample_phase_direction(normal(), -0.35, 0.15),
        [0.720_849_1, 0.615_434_05, -0.318_775],
        "direction at a cosine",
    );
}

/// `subsurface_entry_bounce` in `integrator/subsurface.h`, with the closure
/// values of `bssrdf_setup`: the index of refraction stays between 1.01 and 3.8,
/// and the skin method refracts at full roughness.
#[test]
fn the_entry_bounce_matches_cycles() {
    let view = normalize([0.7, 0.2, 0.5]);
    let full_rough = [-0.766_891_84, -0.251_120_84, -0.590_605_8];
    for (method, roughness, ior, rand, expected) in [
        (
            RandomWalk,
            0.45,
            1.4,
            [0.3, 0.85],
            [-0.680_731_06, 0.098_248_21, -0.725_914_9],
        ),
        (
            RandomWalkLegacy,
            0.45,
            0.9,
            [0.3, 0.85],
            [-0.789_971_7, -0.212_357_42, -0.575_194_66],
        ),
        (
            Burley,
            0.45,
            5.0,
            [0.3, 0.85],
            [-0.433_552_1, 0.450_857_6, -0.780_230_64],
        ),
        (
            RandomWalk,
            0.1,
            1.4,
            [0.9, 0.35],
            [-0.684_623_96, 0.034_634_62, -0.728_073_1],
        ),
        (RandomWalk, 1.7, 1.4, [0.6, 0.35], full_rough),
        // The skin method spends half of the first number on a diffuse entry.
        (
            RandomWalkSkin,
            0.45,
            1.4,
            [0.3, 0.85],
            [0.000_865_206, 0.958_544_73, -0.284_940_5],
        ),
        (RandomWalkSkin, 0.45, 1.4, [0.8, 0.35], full_rough),
        (
            RandomWalkSkin,
            0.45,
            1.4,
            [0.5, 0.35],
            [-0.992_485_76, 0.075_924_53, -0.095_955_46],
        ),
    ] {
        let entry = subsurface_entry_bounce(normal(), view, ior, roughness, method, rand);
        matches_cycles(
            entry.expect("a view above the surface enters"),
            expected,
            &format!("{method:?} with {rand:?} and index {ior}"),
        );
    }
    // A view in the plane of the surface or under it cannot refract into it.
    for view in [[0.6, -0.8, 0.0], [0.6, 0.0, -0.8]] {
        let up = [0.0, 0.0, 1.0];
        assert_eq!(
            subsurface_entry_bounce(up, view, 1.4, 0.45, RandomWalk, [0.3, 0.85]),
            None
        );
    }
}

/// `bssrdf_burley_eval`, `bssrdf_burley_pdf`, `bssrdf_burley_root_find` and
/// `bssrdf_burley_sample` in `closure/bssrdf.h`.
#[test]
fn the_burley_profile_matches_cycles() {
    for (radius, eval, pdf) in [
        (0.05, 2.123_556_4, 2.131_273_5),
        (0.4, 0.810_940_5, 0.813_887_54),
        (1.9, 0.052_773_38, 0.052_965_16),
        (3.1, 0.007_129_669, 0.007_155_579),
        // The profile ends at 16 times the diffusion distance.
        (3.2, 0.0, 0.0),
    ] {
        matches_cycles(
            [burley_eval(0.2, radius), burley_pdf(0.2, radius)],
            [eval, pdf],
            &format!("profile at {radius}"),
        );
    }
    matches_cycles(
        [0.05, 0.35, 0.75, 0.9, 0.95].map(burley_root_find),
        [
            0.103_468_42,
            0.925_478_04,
            3.397_884,
            6.062_228_7,
            8.128_581,
        ],
        "root",
    );
    for (rand, expected) in [
        (0.12, [0.078_046_46, 4.799_365_5]),
        (0.5, [0.462_970_35, 4.777_621]),
        (0.9, [1.790_149_3, 4.453_691]),
    ] {
        matches_cycles(pair(burley_sample(0.3, rand)), expected, "sampled radius");
    }
}

/// The root search of `bssrdf_burley_root_find` stops at the same step as in
/// Cycles. It stops when the residual is under 1e-6, so its result depends on
/// the first guess: at these two inputs Cycles stops just inside that limit, and
/// another first guess ends several tolerances away.
#[test]
fn the_burley_root_search_stops_where_cycles_stops() {
    for (rand, root, tolerance) in [
        (0.446, 1.301_695_8, 1.5e-6),
        (0.993, 14.022_557, 1e-4),
        // A residual of exactly 1e-6 takes one more step.
        (1e-6, 2e-6, 1e-11),
        // Past the end of the distribution the slope reaches zero, and the
        // search stops at a finite radius.
        (1.5, 314.812_74, 1e-2),
    ] {
        let found = burley_root_find(rand);
        assert!(
            (found - root).abs() <= tolerance,
            "root of {rand}: {found} against {root}"
        );
    }
}

/// `bssrdf_num_channels`, `bssrdf_sample`, `bssrdf_eval` and `bssrdf_pdf` in
/// `closure/bssrdf.h`, and `subsurface_disk_eval` in
/// `integrator/subsurface_disk.h`.
#[test]
fn the_coloured_disk_profile_matches_cycles() {
    let three = [0.3, 0.05, 0.12];
    // A channel with no radius takes no samples.
    let two = [0.0, 0.05, 0.12];
    for (radius, rand, expected) in [
        (three, 0.1, [0.226_061_64, 4.794_674]),
        (three, 0.5, [0.077_161_72, 0.796_270_13]),
        (three, 0.9, [0.344_147_86, 1.888_905]),
        (two, 0.1, [0.023_064_425, 0.799_667_5]),
        // The first number of the second channel starts at its centre.
        (two, 0.5, [0.0, 1.92]),
        (two, 0.9, [0.478_945_97, 1.859_303_8]),
    ] {
        matches_cycles(
            pair(bssrdf_sample(radius, rand)),
            expected,
            &format!("{radius:?} with {rand}"),
        );
    }
    matches_cycles(
        bssrdf_eval(three, 0.7),
        [0.465_349_8, 0.047_192_86, 0.305_261_55],
        "coloured profile",
    );
    matches_cycles(
        [bssrdf_pdf(three, 0.7), bssrdf_pdf(two, 0.7)],
        [0.272_601_4, 0.176_227_21],
        "sampling density",
    );
    // The profile is read at the distance of the point that the ray found, and
    // the density at the radius that was drawn. They differ on a curved surface.
    matches_cycles(
        disk_eval(three, 0.4, 0.7),
        [0.746_555_9, 0.075_711_03, 0.489_727_97],
        "disk weight",
    );
    assert_eq!(disk_eval(three, 0.0, 0.7), [0.0; 3]);
}
