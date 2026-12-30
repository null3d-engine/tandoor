//! The vector and sampling helpers against values worked out by hand, against
//! what each construction promises, and against Cycles' own kernel.
//!
//! The Cycles values come from `kernel/sample/mapping.h` and
//! `util/math_float3.h` of the 5.3.0 kernel source, compiled for the CPU.

use super::*;

/// Equal within a few parts in a hundred thousand of the largest component.
pub(super) fn near(actual: &[f32], expected: &[f32], label: &str) {
    let largest = |size: f32, value: &f32| size.max(value.abs());
    let size = expected.iter().fold(1e-3, largest);
    assert_eq!(actual.len(), expected.len(), "{label}");
    for (one, other) in actual.iter().zip(expected) {
        assert!(
            (one - other).abs() <= 4e-5 * size,
            "{label}: {actual:?} against {expected:?}"
        );
    }
}

/// One part of a unit vector with two equal ones.
const DIAGONAL: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// A unit vector with three different components.
const NORMAL: [f32; 3] = [0.206_284_3, -0.309_426_4, 0.928_279_2];

/// Small whole numbers, so that every result is exact and easy to check.
#[test]
fn the_vector_helpers_give_the_sums_done_by_hand() {
    let (a, b) = ([2.0, -3.0, 5.0], [7.0, 4.0, -8.0]);
    assert_eq!(add(a, b), [9.0, 1.0, -3.0]);
    assert_eq!(sub(a, b), [-5.0, -7.0, 13.0]);
    assert_eq!(mul(a, b), [14.0, -12.0, -40.0]);
    assert_eq!(scale(a, 4.0), [8.0, -12.0, 20.0]);
    assert_eq!(max_color(a, b), [7.0, 4.0, 5.0]);
    assert_eq!(min_color(a, b), [2.0, -3.0, -8.0]);
    assert_eq!(saturate_color([0.25, -3.0, 5.0]), [0.25, 0.0, 1.0]);
    assert_eq!(one_minus_color(a), [-1.0, 4.0, -4.0]);
    assert_eq!(mix_color(a, b, 0.25), [3.25, -1.25, 1.75]);
    assert_eq!(mix3(a, b, 0.25), [3.25, -1.25, 1.75]);
    assert_eq!(dot(a, b), -38.0);
    assert_eq!(cross(a, b), [4.0, 51.0, 29.0]);
    assert_eq!(length_squared(a), 38.0);
    near(&[average([2.0, -3.0, 7.0])], &[2.0], "average");
    assert_eq!(reduce_max(a), 5.0);
    for channel in 0..3 {
        let mut one = [0.0; 3];
        one[channel] = 2.0;
        assert!(!is_zero(one), "{one:?}");
        assert_eq!(reduce_max(one), 2.0);
    }

    // 3, 4 and 12 have the length 13.
    let unit = [3.0 / 13.0, 4.0 / 13.0, 12.0 / 13.0];
    near(&normalize([3.0, 4.0, 12.0]), &unit, "unit");
    near(&safe_normalize([3.0, 4.0, 12.0]), &unit, "safe unit");
    near(
        &safe_normalize_fallback([3.0, 4.0, 12.0], a),
        &unit,
        "unit before a fallback",
    );
    assert_eq!(safe_normalize([0.0; 3]), [0.0; 3]);
    let endless = [f32::INFINITY, 1.0, 0.0];
    assert_eq!(safe_normalize_fallback(endless, a), a);

    near(&[safe_acos(0.5)], &[PI / 3.0], "sixty degrees");
    assert_eq!(inverse_lerp(2.0, 6.0, 3.0), 0.25);
    // 3 t^2 - 2 t^3 at a quarter is 3/16 - 1/32.
    assert_eq!(smoothstep(2.0, 6.0, 3.0), 0.156_25);
}

/// A black channel stays black whatever the exponent, so a tint without light
/// never turns into an infinite one.
#[test]
fn a_black_channel_stays_black_under_a_negative_power() {
    let tint = [4.0, 16.0, 0.25];
    near(&pow_color(tint, -0.5), &[0.5, 0.25, 2.0], "power");
    for channel in 0..3 {
        let mut dark = tint;
        dark[channel] = 0.0;
        assert_eq!(pow_color(dark, -0.5)[channel], 0.0, "{dark:?}");
    }
}

/// The first axis is the one that Cycles picks, also for a normal with two or
/// three equal components. The frame turns every sampled direction with it.
#[test]
fn the_tangent_frames_are_those_of_cycles() {
    let cases = [
        (
            NORMAL,
            [0.812_742_7, -0.474_099_8, -0.338_642_7],
            [0.544_882, 0.824_308_8, 0.153_684_7],
        ),
        (
            [0.444_444_5, 0.444_444_5, 0.777_777_8],
            [DIAGONAL, -DIAGONAL, 0.0],
            [0.549_971_9, 0.549_971_9, -0.628_539_4],
        ),
        (
            [0.609_207_7, -0.507_673_1, 0.609_207_7],
            [DIAGONAL, 0.0, -DIAGONAL],
            [0.358_979_1, 0.861_549_9, 0.358_979_1],
        ),
        (
            [-0.577_350_3; 3],
            [0.0, -DIAGONAL, DIAGONAL],
            [-0.816_496_6, 0.408_248_3, 0.408_248_3],
        ),
    ];
    for (normal, tangent, bitangent) in cases {
        let (a, b) = make_orthonormals(normal);
        near(&a, &tangent, "first axis");
        near(&b, &bitangent, "second axis");
    }
    let (a, b) = make_orthonormals_tangent(NORMAL, [0.9, 0.3, 0.1]);
    near(&a, &[0.920_918_6, 0.382_010_7, -0.077_311_69], "tangent");
    near(&b, &[-0.330_690_2, 0.870_817_6, 0.363_759_3], "bitangent");
}

/// A mirror keeps the part along the surface and turns the part along the
/// normal round.
#[test]
fn a_reflection_turns_only_the_part_along_the_normal() {
    let incident = [0.3, 0.8, -0.4];
    let reflected = reflect(incident, NORMAL);
    near(
        &[dot(reflected, NORMAL)],
        &[-dot(incident, NORMAL)],
        "along the normal",
    );
    near(
        &cross(reflected, NORMAL),
        &cross(incident, NORMAL),
        "along the surface",
    );
}

/// A rotation keeps the part along its axis and turns the rest towards
/// `axis x rest`, by Rodrigues' construction.
#[test]
fn a_rotation_turns_the_part_across_its_axis() {
    for (point, angle) in [
        ([0.7, 1.9, -0.6], 0.8_f32),
        ([-1.3, 0.4, 2.1], 2.5),
        ([0.2, -1.7, 0.9], -1.1),
    ] {
        let along = scale(NORMAL, dot(NORMAL, point));
        let across = sub(point, along);
        let side = cross(NORMAL, across);
        let expected = add(
            along,
            add(scale(across, angle.cos()), scale(side, angle.sin())),
        );
        let turned = rotate_around_axis(point, NORMAL, angle);
        near(&turned, &expected, "turned point");
    }
}

/// One sample in each wedge of the square, and one on an axis of it.
#[test]
fn the_disk_and_the_hemisphere_are_those_of_cycles() {
    let cases = [
        (
            [0.9, 0.3],
            [0.739_103_6, -0.306_146_7],
            [0.557_657_7, -0.788_424_1, 0.259_625_4],
            0.190_985_9,
        ),
        (
            [0.3, 0.95],
            [-0.307_818_2, 0.845_723_3],
            [0.300_559_7, 0.708_197_8, 0.638_842_7],
            0.138_748_1,
        ),
        (
            [0.1, 0.35],
            [-0.765_552_3, -0.232_227_8],
            [-0.624_963_2, -0.014_135, 0.780_526_3],
            0.190_985_9,
        ),
        (
            [0.6, 0.15],
            [0.155_764_7, -0.682_449_5],
            [-0.097_941_37, -0.857_371_8, 0.505_293_3],
            0.227_318_7,
        ),
        (
            [0.5, 0.85],
            [0.0, 0.7],
            [0.528_733_8, 0.356_041_6, 0.770_503_2],
            0.227_318_7,
        ),
    ];
    for (rand, disk, direction, density) in cases {
        near(&sample_uniform_disk(rand), &disk, "disk");
        let (actual, pdf) = sample_cos_hemisphere(NORMAL, rand);
        near(&actual, &direction, "direction");
        near(&[pdf], &[density], "density");
    }
    // The middle of the other axis: a quarter of the way out, to the left.
    near(&sample_uniform_disk([0.375, 0.5]), &[-0.25, 0.0], "left");
}

/// A shading normal that throws the reflection into the surface turns towards
/// the face normal, in the plane of the two, until the reflection stands just
/// above the surface. Every other normal stays as it is.
#[test]
fn a_turned_normal_reflects_just_above_the_surface() {
    let face = NORMAL;
    let (along, side) = make_orthonormals(face);
    let direction = |height: f32, across: f32, aside: f32| {
        let flat = add(scale(along, across), scale(side, aside));
        normalize(add(scale(face, height), flat))
    };
    // How high the view stands, and how high its reflection must stand: nine
    // tenths of a low view, or a hundredth. A normal that must turn by less than
    // a thousandth of a radian keeps only a few digits of that turn.
    for (height, least, tolerance) in [
        (0.9, 0.01, 2e-5),
        (0.4, 0.01, 2e-5),
        (0.03, 0.01, 2e-5),
        (0.007, 0.0063, 2e-4),
    ] {
        let level = (1.0_f32 - height * height).sqrt();
        for turn in [0.3_f32, 1.3, 2.8] {
            let view = direction(height, level * turn.cos(), level * turn.sin());
            for across in [2.5, -2.5] {
                let shading = direction(0.6, across, 0.4);
                let label = format!("view {height} at {turn}, normal {across}");
                let above =
                    |normal: [f32; 3]| dot(sub(scale(normal, 2.0 * dot(normal, view)), view), face);
                // Neither input needs the length one.
                let turned = ensure_valid_specular_reflection(
                    scale(face, 3.0),
                    scale(view, 0.2),
                    scale(shading, 5.0),
                );
                if above(shading) >= least {
                    near(&turned, &shading, &label);
                    continue;
                }
                near(&[length(turned)], &[1.0], &label);
                let raised = above(turned);
                assert!((raised - least).abs() < tolerance, "{label}: {raised}");
                // The turned normal lies between the two others.
                let plane = normalize(cross(face, shading));
                assert!(dot(turned, plane).abs() < 1e-5, "{label}");
                let between = |a, b| dot(cross(a, b), plane);
                assert!(between(face, turned) > -1e-5, "{label}");
                assert!(between(turned, shading) > 0.0, "{label}");
            }
        }
    }
    // A view from behind has no reflection to raise.
    let shading = direction(0.6, 2.5, 0.4);
    let behind = direction(-0.3, 0.8, 0.1);
    let kept = ensure_valid_specular_reflection(face, behind, shading);
    near(&kept, &shading, "a view from behind");
}
