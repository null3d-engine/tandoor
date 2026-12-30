use super::*;
use crate::bake::{BakeDescription, LightGroup, SceneRef, Settings};
use std::collections::BTreeMap;
use std::f64::consts::PI as PI64;

fn record(kind: LightKind, position: [f32; 3], watts: f32) -> LightRecord {
    LightRecord {
        name: "test".to_owned(),
        kind,
        mode: LightMode::DirectIndirect,
        position,
        direction: [0.0, 0.0, 0.0],
        color: [1.0, 1.0, 1.0],
        watts,
        radius: 0.0,
        cos_outer: 0.0,
        spot_smooth: 0.0,
        range: 0.0,
        cast_shadows: true,
        area: [0.0, 0.0],
        width_axis: [0.0; 3],
        extent: Extent::Delta,
    }
}

fn area_record(size: f32, watts: f32) -> LightRecord {
    LightRecord {
        kind: LightKind::Area,
        direction: [0.0, -1.0, 0.0],
        area: [size, size],
        width_axis: [1.0, 0.0, 0.0],
        extent: Extent::Rectangle,
        ..record(LightKind::Area, [0.0, 1.0, 0.0], watts)
    }
}

fn sun_record(toward: [f32; 3], watts: f32) -> LightRecord {
    LightRecord {
        kind: LightKind::Sun,
        direction: normalize_or(toward, [0.0, 1.0, 0.0]),
        extent: Extent::Delta,
        ..record(LightKind::Sun, [0.0, 0.0, 0.0], watts)
    }
}

fn bake_with(lights: Vec<Light>, groups: Vec<LightGroup>) -> BakeDescription {
    BakeDescription {
        schema_version: crate::bake::SCHEMA_VERSION,
        scene: SceneRef {
            file: "test.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: Vec::new(),
        lights,
        groups,
        direction: None,
        settings: Settings::default(),
        sources: BTreeMap::new(),

        materials: BTreeMap::new(),
    }
}

fn point_light(name: &str, position: [f32; 3], watts: f32, mode: Option<LightMode>) -> Light {
    Light {
        name: name.to_owned(),
        kind: LightKind::Point,
        group: None,
        mode,
        position: Some(position),
        target: None,
        direction: None,
        color: [1.0, 1.0, 1.0],
        watts,
        radius: 0.0,
        spot_size_deg: None,
        spot_blend: None,
        range: None,
        cast_shadows: true,
        area: None,
        width_direction: None,
    }
}

fn assert_close(actual: f32, expected: f32, tolerance: f32) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not within {tolerance} of {expected}"
    );
}

#[test]
fn a_point_light_falls_off_with_the_inverse_square() {
    let near = record(LightKind::Point, [0.0, 1.0, 0.0], 100.0);
    let far = record(LightKind::Point, [0.0, 2.0, 0.0], 100.0);

    let near_value =
        near.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0])[0];
    let far_value = far.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 2.0, 0.0])[0];

    assert_close(near_value, 100.0 / (4.0 * PI * PI), 1e-6);
    assert_close(near_value / far_value, 4.0, 1e-6);
}

#[test]
fn a_sized_point_light_matches_a_point_light() {
    // A sphere emitter's samples, averaged over every attempt, approach the
    // delta light of the same power. The emitter is sampled in solid angle
    // on the visible cone and the density divides the sample.
    let point = record(LightKind::Point, [0.0, 1.5, 0.0], 100.0);
    let mut sphere = point.clone();
    sphere.radius = 0.02;
    sphere.extent = Extent::Sphere;
    let expected = point.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], point.position)[0];

    let mut rng = Random::new(3);
    let samples = 200_000_u32;
    let mut sum = 0.0_f64;
    for _ in 0..samples {
        let sample = sphere
            .sample(
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                rng.uniform(),
                rng.uniform(),
                false,
            )
            .expect("a sphere sample");
        let value = sphere.sampled_contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &sample);
        sum += f64::from(value[0]);
    }
    let mean = (sum / f64::from(samples)) as f32;
    let error = (mean - expected).abs() / expected;
    assert!(
        error < 0.01,
        "the sphere mean {mean} against {expected}: {error}"
    );
}

#[test]
fn the_surface_response_is_the_lambert_cosine() {
    let light = record(LightKind::Point, [0.0, 1.0, 0.0], 100.0);
    let straight = light.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0])[0];
    let tilted = light.contribution_over_pi(
        [0.0, 0.0, 0.0],
        [
            std::f32::consts::FRAC_1_SQRT_2,
            std::f32::consts::FRAC_1_SQRT_2,
            0.0,
        ],
        [0.0, 1.0, 0.0],
    )[0];
    let grazing = light.contribution_over_pi([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0])[0];

    assert_close(tilted / straight, std::f32::consts::FRAC_1_SQRT_2, 1e-5);
    assert_eq!(grazing, 0.0);
}

#[test]
fn a_spot_is_full_inside_and_dark_outside() {
    let spot_size = 30.0;
    let blend = 0.2;
    let (outer, _) = spot_cosines(spot_size, blend);
    let smooth = spot_smooth_factor(spot_size, blend);

    assert_close(spot_attenuation(1.0, outer, smooth), 1.0, 1e-6);
    assert_eq!(
        spot_attenuation((20.0_f32).to_radians().cos(), outer, smooth),
        0.0
    );

    let midpoint = outer + 0.5 / smooth;
    assert_close(spot_attenuation(midpoint, outer, smooth), 0.5, 1e-5);
    let inside = spot_attenuation((10.0_f32).to_radians().cos(), outer, smooth);
    let edge = spot_attenuation((14.8_f32).to_radians().cos(), outer, smooth);
    assert!(inside > edge && edge > 0.0 && edge < 1.0);

    let hard = spot_smooth_factor(spot_size, 0.0);
    assert_eq!(hard, 0.0);
    assert_eq!(
        spot_attenuation((10.0_f32).to_radians().cos(), outer, hard),
        1.0
    );
    assert_eq!(
        spot_attenuation((20.0_f32).to_radians().cos(), outer, hard),
        0.0
    );
}

/// A sphere's light on a point is the same from its solid-angle samples and
/// from its area, and a point inside sees the whole emission: a spot's cone
/// limits only what leaves the sphere.
#[test]
fn a_sphere_lights_a_point_inside_it_with_its_whole_emission() {
    const RADIUS: f32 = 0.5;
    const WATTS: f32 = 10.0;
    const SAMPLES: u32 = 400_000;
    let normal = [0.0, 1.0, 0.0];
    let (cos_outer, _) = spot_cosines(90.0, 0.3);
    let radiance = WATTS / (4.0 * PI * PI * RADIUS * RADIUS);
    for kind in [LightKind::Point, LightKind::Spot] {
        for direction in [[0.0, 1.0, 0.0], [0.0, -1.0, 0.0]] {
            let light = LightRecord {
                direction,
                radius: RADIUS,
                cos_outer,
                spot_smooth: spot_smooth_factor(90.0, 0.3),
                extent: Extent::Sphere,
                ..record(kind, [0.1, 0.2, 0.0], WATTS)
            };
            let mut rng = Random::new(5);
            let mut by_angle = 0.0_f64;
            let mut by_area = 0.0_f64;
            for _ in 0..SAMPLES {
                let (u1, u2) = (rng.uniform(), rng.uniform());
                let sample = light
                    .sample([0.0; 3], normal, u1, u2, false)
                    .expect("a sample from inside the sphere");
                let value = light.sampled_contribution_over_pi([0.0; 3], normal, &sample);
                by_angle += f64::from(value[0]);
                let emitter = add(light.position, scale(sample_uniform_sphere(u1, u2), RADIUS));
                by_area += f64::from(light.contribution_over_pi([0.0; 3], normal, emitter)[0]);
            }
            assert_close((by_angle / f64::from(SAMPLES)) as f32, radiance, 1e-3);
            assert_close((by_area / f64::from(SAMPLES)) as f32, radiance, 1e-2);
        }
    }
}

#[test]
fn a_range_lamp_is_not_cut() {
    let mut ranged = record(LightKind::Point, [0.0, 1.0, 0.0], 100.0);
    ranged.range = 0.5;
    let plain = record(LightKind::Point, [0.0, 1.0, 0.0], 100.0);
    let point = [0.0, 0.0, 0.0];
    let normal = [0.0, 1.0, 0.0];
    let cut_value = ranged.contribution_over_pi(point, normal, ranged.position)[0];
    let plain_value = plain.contribution_over_pi(point, normal, plain.position)[0];
    assert_close(cut_value, plain_value, 1e-6);
    // Beyond the description's range the light still follows the inverse
    // square; Cycles does not read the custom distance.
    let far_point = [0.0, -2.0, 0.0];
    let far_normal = [0.0, 1.0, 0.0];
    let far = ranged.contribution_over_pi(far_point, far_normal, ranged.position)[0];
    assert_close(far, 100.0 / (4.0 * PI * PI * 9.0), 1e-6);
}

#[test]
fn a_sun_gives_the_same_light_everywhere() {
    let sun = sun_record([0.0, 1.0, 0.0], 4.0);
    let first = sun.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]);
    let second = sun.contribution_over_pi([9.0, 3.0, -2.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]);
    assert_eq!(first, second);
    assert_close(first[0], 4.0 / PI, 1e-6);
    let sideways = sun.contribution_over_pi([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0; 3]);
    assert_eq!(sideways, [0.0; 3]);
}

#[test]
fn an_area_light_converges_to_its_flat_emitter_limit() {
    // A Lambertian rectangle with total power P has an on-axis intensity of
    // P / pi, so a small one approaches P / (pi^2 d^2) of irradiance over pi.
    // That is four times a point light of the same power, which emits over
    // the whole sphere instead of one hemisphere.
    let expected = 100.0 / (PI * PI);
    let point = record(LightKind::Point, [0.0, 1.0, 0.0], 100.0);
    let point_value =
        point.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0])[0];
    assert_close(point_value, 100.0 / (4.0 * PI * PI), 1e-6);

    let large = area_record(1.0, 100.0);
    let small = area_record(0.01, 100.0);
    let large_mean = mean_area(&large, 200_000, 7);
    let small_mean = mean_area(&small, 200_000, 11);

    let large_error = (large_mean - expected).abs() / expected;
    let small_error = (small_mean - expected).abs() / expected;
    assert!(
        small_error < large_error,
        "the smaller light is not closer: {small_error} against {large_error}"
    );
    assert!(
        small_error < 1e-3,
        "the small light differs by {small_error}"
    );
}

fn mean_area(light: &LightRecord, samples: u32, seed: u32) -> f32 {
    let mut rng = Random::new(seed);
    let point = [0.0, 0.0, 0.0];
    let normal = [0.0, 1.0, 0.0];
    let mut sum = 0.0_f64;
    for _ in 0..samples {
        let sample = light
            .sample(point, normal, rng.uniform(), rng.uniform(), false)
            .expect("an area sample");
        let value = light.sampled_contribution_over_pi(point, normal, &sample);
        sum += f64::from(value[0]);
    }
    (sum / f64::from(samples)) as f32
}

#[test]
fn a_sized_light_softens_a_shadow_edge() {
    // A blocker hides every emitter point beyond an x of 0.1. A rectangle of
    // width `size` shows the exact share of its area that stays visible.
    let edge = 0.1_f32;
    for size in [0.4_f32, 0.6] {
        let light = area_record(size, 100.0);
        let exact = ((edge + size * 0.5) / size).clamp(0.0, 1.0);
        let coarse = visible_share(&light, 1_000, edge, 3);
        let fine = visible_share(&light, 200_000, edge, 5);
        let fine_error = (fine - exact).abs();
        let coarse_error = (coarse - exact).abs();
        assert!(
            fine_error < 5e-3,
            "size {size}: the share {fine} is not within 0.005 of {exact}"
        );
        assert!(
            fine_error < coarse_error + 5e-3,
            "size {size}: more samples did not converge: {coarse_error} then {fine_error}"
        );
    }
}

fn visible_share(light: &LightRecord, samples: u32, edge: f32, seed: u32) -> f32 {
    let mut rng = Random::new(seed);
    let mut visible = 0_u32;
    for _ in 0..samples {
        let sample = light
            .sample(
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                rng.uniform(),
                rng.uniform(),
                false,
            )
            .expect("an area sample");
        if sample.position[0] <= edge {
            visible += 1;
        }
    }
    visible as f32 / samples as f32
}

#[test]
fn the_clamp_scales_the_whole_colour() {
    let value = [4.0_f32, 2.0, 1.0];
    let clamped = clamp_indirect(value, 3.0);
    assert_close(clamped[0], 4.0 * 3.0 / 7.0, 1e-6);
    assert_close(clamped[1], 2.0 * 3.0 / 7.0, 1e-6);
    assert_close(clamped[2], 1.0 * 3.0 / 7.0, 1e-6);
    assert_eq!(clamp_indirect(value, 0.0), value);
    assert_eq!(clamp_indirect(value, 7.0), value);
    assert_close(effective_clamp(1.0), 3.0, 1e-6);
}

#[test]
fn a_group_decides_the_mode_of_every_light_it_holds() {
    let groups = vec![LightGroup {
        name: "bake".to_owned(),
        mode: LightMode::DirectIndirect,
    }];
    let mut light = point_light("lamp", [0.0, 1.0, 0.0], 100.0, None);
    light.group = Some("bake".to_owned());
    let bake = bake_with(vec![light], groups);
    let set = LightSet::build(&bake, [0.0; 3]);
    assert_eq!(set.lights[0].mode, LightMode::DirectIndirect);

    // A light that agrees with its group keeps the group's answer.
    let mut light = point_light(
        "lamp",
        [0.0, 1.0, 0.0],
        100.0,
        Some(LightMode::DirectIndirect),
    );
    light.group = Some("bake".to_owned());
    let bake = bake_with(
        vec![light],
        vec![LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::DirectIndirect,
        }],
    );
    let set = LightSet::build(&bake, [0.0; 3]);
    assert_eq!(set.lights[0].mode, LightMode::DirectIndirect);

    // A light outside every group reads its own mode, which defaults to
    // indirect when it has none.
    let bake = bake_with(
        vec![point_light("lamp", [0.0, 1.0, 0.0], 100.0, None)],
        Vec::new(),
    );
    let set = LightSet::build(&bake, [0.0; 3]);
    assert_eq!(set.lights[0].mode, LightMode::Indirect);
}

#[test]
fn the_demo_spot_blend_matches_the_cycles_formula() {
    let size = 30.0_f32;
    let blend = 0.2_f32;
    let (outer, _) = spot_cosines(size, blend);
    let smooth = spot_smooth_factor(size, blend);
    assert_close(smooth, 1.0 / ((1.0 - outer) * blend), 1e-5);
    // The attenuation reaches one at the inner edge that this blend gives.
    let inner = outer + 1.0 / smooth;
    assert_close(spot_attenuation(inner, outer, smooth), 1.0, 1e-6);
    assert!(inner > outer);
}

/// The same line, whichever way it points.
fn assert_same_line(side: [f32; 3], expected: [f32; 3], label: &str) {
    assert_close(length(side), 1.0, 1e-6);
    assert!(
        (dot(side, expected).abs() - 1.0).abs() < 1e-6,
        "{label}: {side:?} against {expected:?}"
    );
}

#[test]
fn a_lamp_without_a_roll_keeps_its_width_horizontal() {
    let slant = 0.5_f32.sqrt();
    for (direction, expected) in [
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0]),
        ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
        ([1e-7, -1.0, 1e-7], [1.0, 0.0, 0.0]),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
        ([0.0, 0.0, -1.0], [1.0, 0.0, 0.0]),
        ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, -2.0, 2.0], [1.0, 0.0, 0.0]),
        ([1.0, 5.0, 1.0], [slant, 0.0, -slant]),
    ] {
        let side = area_width_axis(direction, None);
        assert_same_line(side, expected, &format!("{direction:?}"));
    }
}

#[test]
fn a_given_width_direction_falls_onto_the_lamps_plane() {
    let down = [0.0, -1.0, 0.0];
    assert_same_line(
        area_width_axis(down, Some([0.0, 0.0, 3.0])),
        [0.0, 0.0, 1.0],
        "across",
    );
    assert_same_line(
        area_width_axis(down, Some([1.0, 7.0, 1.0])),
        [0.5_f32.sqrt(), 0.0, 0.5_f32.sqrt()],
        "tilted out of the plane",
    );
}

/// Unit vectors that favour no axis: 2-3-6 is a Pythagorean quadruple with
/// length 7.
const AXIS: [f32; 3] = [2.0 / 7.0, 3.0 / 7.0, -6.0 / 7.0];
const DOWNWARD: [f32; 3] = [3.0 / 7.0, -6.0 / 7.0, 2.0 / 7.0];

const TINT: [f32; 3] = [0.9, 0.5, 0.2];

fn assert_vector(actual: [f32; 3], expected: [f32; 3], tolerance: f32) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() <= tolerance,
            "{actual:?} is not within {tolerance} of {expected:?}"
        );
    }
}

/// The midpoints of a grid over both random numbers.
fn grid(side: u32) -> impl Iterator<Item = (f32, f32)> {
    let middle = move |cell: u32| (cell as f32 + 0.5) / side as f32;
    (0..side * side).map(move |cell| (middle(cell / side), middle(cell % side)))
}

/// The mean of `value` over a grid of random numbers.
fn grid_mean(side: u32, mut value: impl FnMut(f32, f32) -> [f32; 3]) -> [f32; 3] {
    let mut sum = [0.0_f64; 3];
    for (u1, u2) in grid(side) {
        for (total, part) in sum.iter_mut().zip(value(u1, u2)) {
            *total += f64::from(part);
        }
    }
    sum.map(|total| (total / f64::from(side * side)) as f32)
}

fn assert_ratio(actual: f32, expected: f64, tolerance: f64, label: &str) {
    let ratio = f64::from(actual) / expected;
    assert!(
        (ratio - 1.0).abs() <= tolerance,
        "{label}: {actual} against {expected}"
    );
}

/// The solid angle that a unit of random numbers covers around a point: the
/// length of the cross product of the direction's two derivatives.
fn solid_angle_per_unit(direction: impl Fn(f32, f32) -> [f32; 3], u1: f32, u2: f32) -> f32 {
    const STEP: f32 = 1.0 / 256.0;
    let along_u1 = subtract(direction(u1 + STEP, u2), direction(u1 - STEP, u2));
    let along_u2 = subtract(direction(u1, u2 + STEP), direction(u1, u2 - STEP));
    length(cross(along_u1, along_u2)) / (4.0 * STEP * STEP)
}

/// A density is the inverse of the solid angle that a unit of random numbers
/// covers, so the two multiply to one wherever the numbers fall. That proves
/// the directions and their stated density together.
#[test]
fn sampled_directions_follow_their_stated_density() {
    type Sampler = fn(f32, f32) -> ([f32; 3], f32);
    let samplers: [(&str, Sampler); 4] = [
        ("narrow cone", |u1, u2| {
            let (direction, _, pdf) = sample_uniform_cone(AXIS, 0.3, u1, u2);
            (direction, pdf)
        }),
        ("wide cone", |u1, u2| {
            let (direction, _, pdf) = sample_uniform_cone(AXIS, 1.6, u1, u2);
            (direction, pdf)
        }),
        ("sphere", |u1, u2| {
            (sample_uniform_sphere(u1, u2), 1.0 / (4.0 * PI))
        }),
        ("cosine hemisphere", |u1, u2| {
            let (direction, pdf) = sample_cosine_hemisphere(AXIS, u1, u2);
            assert_close(pdf, dot(AXIS, direction) / PI, 1e-6);
            (direction, pdf)
        }),
    ];
    for (label, sampler) in samplers {
        for (u1, u2) in [(0.21, 0.13), (0.43, 0.38), (0.67, 0.61), (0.83, 0.91)] {
            let (direction, pdf) = sampler(u1, u2);
            assert_close(length(direction), 1.0, 1e-5);
            let covered = solid_angle_per_unit(|u1, u2| sampler(u1, u2).0, u1, u2);
            assert_ratio(covered * pdf, 1.0, 3e-3, &format!("{label} at {u1}, {u2}"));
        }
    }
}

#[test]
fn a_cone_sample_reaches_from_the_axis_to_the_edge() {
    for one_minus_cos in [0.3, 1.6] {
        for (u1, expected) in [(0.0, 1.0), (1.0, 1.0 - one_minus_cos)] {
            let (direction, cosine, _) = sample_uniform_cone(AXIS, one_minus_cos, u1, 0.3);
            assert_close(cosine, expected, 1e-6);
            assert_close(dot(direction, AXIS), expected, 1e-6);
        }
        let (direction, cosine, _) = sample_uniform_cone(AXIS, one_minus_cos, 0.4, 0.3);
        assert_close(dot(direction, AXIS), cosine, 1e-6);
    }
    assert_eq!(
        sample_uniform_cone(AXIS, 0.0, 0.4, 0.3),
        (AXIS, 1.0, 1.0),
        "a cone with no width holds its axis alone"
    );
}

/// The small angle is where `1 - cos` in floats would lose every digit.
#[test]
fn one_minus_the_cosine_keeps_its_digits_at_a_small_angle() {
    for angle in [1e-3_f64, 0.7, 1.4] {
        let actual = sin_sqr_to_one_minus_cos(angle.sin().powi(2) as f32);
        // The half-angle formula subtracts nothing.
        let expected = 2.0 * (angle / 2.0).sin().powi(2);
        assert_ratio(actual, expected, 1e-6, "the half-angle formula");
    }
}

#[test]
fn a_frame_around_an_axis_is_orthonormal_and_right_handed() {
    // The first vector lies across the helper axis: x, or y for a normal whose
    // x part passes 0.9. The kernel has the same limit, so both turn the same
    // random numbers into the same direction.
    let steep = |x: f32| [x, 0.0, (1.0 - x * x).sqrt()];
    for (normal, helper) in [
        (AXIS, 0),
        ([0.0, 0.0, 1.0], 0),
        (steep(0.9), 0),
        (steep(0.95), 1),
        ([1.0, 0.0, 0.0], 1),
        ([-1.0, 0.0, 0.0], 1),
    ] {
        let (tangent, bitangent) = orthonormals(normal);
        assert_eq!(tangent[helper], 0.0, "{normal:?}");
        assert_close(length(tangent), 1.0, 1e-6);
        assert_close(dot(tangent, normal), 0.0, 1e-6);
        assert_vector(cross(tangent, bitangent), normal, 1e-6);
    }
}

#[test]
fn the_vector_helpers_match_values_worked_by_hand() {
    assert_eq!(
        cross([2.0, 3.0, 5.0], [7.0, 11.0, 13.0]),
        [-16.0, 9.0, 1.0],
        "3*13-5*11, 5*7-2*13 and 2*11-3*7"
    );
    // A length of exactly the limit still has a direction.
    let fallback = [0.0, 0.0, 1.0];
    assert_vector(
        normalize_or([1e-12, 0.0, 0.0], fallback),
        [1.0, 0.0, 0.0],
        1e-6,
    );
    assert_eq!(normalize_or([9e-13, 0.0, 0.0], fallback), fallback);
}

/// A lamp whose centre, size and colour hide no axis and no factor.
fn lamp(kind: LightKind) -> LightRecord {
    LightRecord {
        color: TINT,
        ..record(kind, [0.3, 1.2, -0.4], 60.0)
    }
}

fn sphere_lamp(kind: LightKind, radius: f32) -> LightRecord {
    LightRecord {
        radius,
        extent: Extent::Sphere,
        ..lamp(kind)
    }
}

/// A lamp that faces straight down, 0.8 along x and 0.3 along z.
fn panel() -> LightRecord {
    LightRecord {
        direction: [0.0, -1.0, 0.0],
        area: [0.8, 0.3],
        width_axis: [1.0, 0.0, 0.0],
        extent: Extent::Rectangle,
        ..lamp(LightKind::Area)
    }
}

/// Every sample lies where its ray first meets the sphere, or where it leaves
/// the sphere for a point inside. The density is one over the solid angle that
/// the samples cover, and the radiance is that of a Lambertian sphere: the
/// power over its area and over pi.
#[test]
fn a_sphere_sample_lies_where_its_ray_meets_the_sphere() {
    const RADIUS: f32 = 0.9;
    let light = sphere_lamp(LightKind::Point, RADIUS);
    let area = 4.0 * PI64 * f64::from(RADIUS).powi(2);
    let normal = DOWNWARD;
    for (distance, transmission) in [(1.3_f32, false), (0.5, false), (0.5, true)] {
        let point = add(light.position, scale(AXIS, distance));
        for (u1, u2) in [(0.2, 0.1), (0.5, 0.45), (0.9, 0.8)] {
            let sample = light
                .sample(point, normal, u1, u2, transmission)
                .expect("a sample of the sphere");
            assert_close(length(sample.direction), 1.0, 1e-5);
            assert_vector(
                add(point, scale(sample.direction, sample.distance)),
                sample.position,
                2e-6,
            );
            assert_vector(
                scale(sample.emitter_normal, RADIUS),
                subtract(sample.position, light.position),
                1e-6,
            );
            let facing = -dot(sample.emitter_normal, sample.direction);
            assert_eq!(facing > 0.0, distance > RADIUS, "the near or the far side");

            let density = if distance > RADIUS {
                let sine = f64::from(RADIUS) / f64::from(distance);
                1.0 / (2.0 * PI64 * (1.0 - (1.0 - sine * sine).sqrt()))
            } else if transmission {
                1.0 / (4.0 * PI64)
            } else {
                f64::from(dot(normal, sample.direction)) / PI64
            };
            assert_ratio(sample.pdf, density, 1e-5, "the sample's density");
            let evaluated = light.emitter_pdf_solid(point, normal, sample.position, transmission);
            assert_ratio(evaluated, density, 1e-5, "the evaluated density");

            for (radiance, tint) in light.emitted_radiance(&sample).into_iter().zip(TINT) {
                let expected = f64::from(light.watts) * f64::from(tint) / (area * PI64);
                assert_ratio(radiance, expected, 1e-6, "the radiance");
            }
        }
    }
}

/// Cycles counts a point on the sphere as inside it.
#[test]
fn a_point_on_the_sphere_samples_from_the_inside() {
    let light = LightRecord {
        position: [0.0; 3],
        ..sphere_lamp(LightKind::Point, 0.5)
    };
    let point = [0.0, 0.0, 0.5];
    let up = [0.0, 0.0, 1.0];
    let sample = light
        .sample(point, up, 0.9, 0.2, true)
        .expect("a direction into the sphere");
    assert_close(sample.direction[2], -0.8, 1e-6);
    assert_close(sample.distance, 0.8, 1e-6);
    assert_close(sample.pdf, 1.0 / (4.0 * PI), 1e-7);
    assert_close(
        light.emitter_pdf_solid(point, up, sample.position, true),
        1.0 / (4.0 * PI),
        1e-7,
    );
    assert_eq!(
        light.sample(point, up, 0.0, 0.2, true),
        None,
        "a direction straight out of the sphere meets no more of it"
    );
}

/// The square root rounds the distance of a point just above a unit sphere to
/// the radius. A ray straight at the centre then has no length, and a sample
/// at no distance is not a sample.
#[test]
fn a_point_that_rounds_onto_the_sphere_has_no_ray_to_it() {
    let light = LightRecord {
        position: [0.0; 3],
        ..sphere_lamp(LightKind::Point, 1.0)
    };
    let point = [1.0, f32::EPSILON.sqrt(), 0.0];
    let squared = length_squared(point);
    assert!(squared > 1.0 && squared.sqrt() == 1.0, "{squared}");
    assert_eq!(light.sample(point, AXIS, 0.0, 0.2, false), None);
}

/// The two panel corners are worked by hand: with the lamp facing down, its
/// width runs along x and its height along z.
#[test]
fn a_rectangle_sample_covers_the_panel_and_its_solid_angle() {
    let light = panel();
    let [x, y, z] = light.position;
    let below = [x, y - 0.7, z];
    let up = [0.0, 1.0, 0.0];
    let undirected = LightRecord {
        direction: [0.0; 3],
        ..panel()
    };
    for light in [&light, &undirected] {
        for (u1, u2, expected) in [
            (0.0, 0.0, [x - 0.4, y, z - 0.15]),
            (1.0, 0.25, [x + 0.4, y, z - 0.075]),
        ] {
            let sample = light
                .sample(below, up, u1, u2, false)
                .expect("a sample of the panel");
            assert_vector(sample.position, expected, 1e-6);
            assert_eq!(sample.emitter_normal, [0.0, -1.0, 0.0]);
            assert_vector(
                add(below, scale(sample.direction, sample.distance)),
                expected,
                1e-6,
            );
            assert_ratio(
                light.emitter_pdf_solid(below, up, sample.position, false),
                f64::from(sample.pdf),
                1e-5,
                "the evaluated density",
            );
        }
    }
    let above = [x, y + 0.7, z];
    assert_eq!(light.sample(above, up, 0.3, 0.6, false), None);
    assert_eq!(
        light.emitter_pdf_solid(above, up, light.position, false),
        0.0
    );

    // The inverse density averages to the panel's solid angle from a point
    // under its centre: 4 asin(ab / sqrt((a² + 4d²)(b² + 4d²))).
    let (a, b, d) = (0.8_f64, 0.3_f64, 0.7_f64);
    let solid_angle = 4.0 * (a * b / ((a * a + 4.0 * d * d) * (b * b + 4.0 * d * d)).sqrt()).asin();
    let mean = grid_mean(32, |u1, u2| {
        let sample = light.sample(below, up, u1, u2, false).expect("a sample");
        [1.0 / sample.pdf, 0.0, 0.0]
    });
    assert_ratio(mean[0], solid_angle, 1e-3, "the solid angle");

    // The radiance of a one-sided Lambertian emitter: power over area over pi.
    let sample = light.sample(below, up, 0.3, 0.6, false).expect("a sample");
    for (radiance, tint) in light.emitted_radiance(&sample).into_iter().zip(TINT) {
        let expected = 60.0 * f64::from(tint) / (a * b * PI64);
        assert_ratio(radiance, expected, 1e-6, "the radiance");
    }
}

/// The light on a surface, from samples in solid angle and from points on the
/// emitter, against the closed form for each shape.
#[test]
fn both_estimators_give_the_closed_form_irradiance() {
    // A sphere wholly above the horizon lights a surface as a point at its
    // centre does: irradiance over pi is P cos / (4 pi² d²).
    let sphere = sphere_lamp(LightKind::Point, 0.9);
    let distance = 1.7_f32;
    let point = add(sphere.position, scale(AXIS, distance));
    let toward = scale(AXIS, -1.0);
    let (across, _) = orthonormals(toward);
    let tilt = 0.4_f32;
    let normal = add(scale(toward, tilt.cos()), scale(across, tilt.sin()));
    let expected = 60.0 * f64::from(tilt).cos() / (4.0 * PI64 * PI64 * f64::from(distance).powi(2));
    let by_angle = grid_mean(32, |u1, u2| {
        let sample = sphere
            .sample(point, normal, u1, u2, false)
            .expect("a sample");
        sphere.sampled_contribution_over_pi(point, normal, &sample)
    });
    let by_area = grid_mean(64, |u1, u2| {
        let emitter = add(sphere.position, scale(sample_uniform_sphere(u1, u2), 0.9));
        sphere.contribution_over_pi(point, normal, emitter)
    });
    for channel in 0..3 {
        let expected = expected * f64::from(TINT[channel]);
        assert_ratio(by_angle[channel], expected, 1e-3, "a sphere by angle");
        assert_ratio(by_area[channel], expected, 5e-3, "a sphere by area");
    }

    // The configuration factor of a rectangle for a parallel surface under one
    // of its corners (Howell, C-11). The irradiance over pi is the radiance
    // times it.
    let panel = panel();
    let depth = 0.7_f64;
    let corner = add(panel.position, [-0.4, -0.7, -0.15]);
    let up = [0.0, 1.0, 0.0];
    let (a, b) = (0.8 / depth, 0.3 / depth);
    let (long, short) = ((1.0 + a * a).sqrt(), (1.0 + b * b).sqrt());
    let factor = (a / long * (b / long).atan() + b / short * (a / short).atan()) / (2.0 * PI64);
    let radiance = 60.0 / (0.8 * 0.3 * PI64);
    let by_angle = grid_mean(32, |u1, u2| {
        let sample = panel.sample(corner, up, u1, u2, false).expect("a sample");
        panel.sampled_contribution_over_pi(corner, up, &sample)
    });
    let by_area = grid_mean(32, |u1, u2| {
        let across = scale([0.8, 0.0, 0.0], u1 - 0.5);
        let along = scale([0.0, 0.0, 0.3], u2 - 0.5);
        panel.contribution_over_pi(corner, up, add(panel.position, add(across, along)))
    });
    for channel in 0..3 {
        let expected = radiance * factor * f64::from(TINT[channel]);
        assert_ratio(by_angle[channel], expected, 1e-3, "a panel by angle");
        assert_ratio(by_area[channel], expected, 1e-3, "a panel by area");
    }
}

/// Half way through its blend a spot's smooth step is one half, so a spot sends
/// half of what a point lamp of the same power sends, by every formula.
#[test]
fn a_spot_sends_half_its_light_at_the_middle_of_its_blend() {
    let (cos_outer, _) = spot_cosines(70.0, 0.4);
    let spot_smooth = spot_smooth_factor(70.0, 0.4);
    let cosine = cos_outer + 0.5 / spot_smooth;
    let (across, _) = orthonormals(DOWNWARD);
    let toward_receiver = add(
        scale(DOWNWARD, cosine),
        scale(across, (1.0 - cosine * cosine).sqrt()),
    );
    let normal = scale(toward_receiver, -1.0);
    for (extent, radius, distance) in [(Extent::Delta, 0.0, 1.7), (Extent::Sphere, 0.5, 0.7)] {
        let open = LightRecord {
            radius,
            extent,
            ..lamp(LightKind::Point)
        };
        let spot = LightRecord {
            kind: LightKind::Spot,
            direction: DOWNWARD,
            cos_outer,
            spot_smooth,
            ..open.clone()
        };
        let point = add(open.position, scale(toward_receiver, distance));
        let emitter = add(open.position, scale(toward_receiver, radius));
        // The first random number zero aims at the lamp's centre.
        let sample = |light: &LightRecord| {
            light
                .sample(point, normal, 0.0, 0.0, false)
                .expect("a sample inside the cone")
        };
        let sampled =
            |light: &LightRecord| light.sampled_contribution_over_pi(point, normal, &sample(light));
        let evaluated = |light: &LightRecord| light.contribution_over_pi(point, normal, emitter);
        let radiance = |light: &LightRecord| light.emitted_radiance(&sample(light));
        assert_vector(sampled(&spot), scale(sampled(&open), 0.5), 1e-3);
        assert_vector(evaluated(&spot), scale(evaluated(&open), 0.5), 1e-3);
        assert_vector(radiance(&spot), scale(radiance(&open), 0.5), 1e-3);
        assert!(evaluated(&open)[2] > 0.1, "the lamp lights the point");
    }
}

#[test]
fn a_lamp_without_a_size_samples_its_one_place_or_direction() {
    let light = lamp(LightKind::Point);
    let point = add(light.position, scale(AXIS, 1.7));
    let normal = scale(AXIS, -1.0);
    let sample = light
        .sample(point, normal, 0.3, 0.6, false)
        .expect("a sample of the point");
    assert_eq!(sample.position, light.position);
    assert_vector(sample.direction, normal, 1e-6);
    assert_vector(sample.emitter_normal, AXIS, 1e-6);
    assert_close(sample.distance, 1.7, 1e-6);
    // The power leaves over the whole sphere of directions, and one square
    // metre at a distance d covers a solid angle of 1 / d².
    assert_close(sample.pdf, 1.7 * 1.7, 1e-5);
    assert_close(sample.eval_fac, 1.0 / (4.0 * PI), 1e-7);

    let sun = LightRecord {
        direction: AXIS,
        ..lamp(LightKind::Sun)
    };
    let sample = sun
        .sample(point, normal, 0.3, 0.6, false)
        .expect("a sample of the sun");
    assert_vector(sample.direction, AXIS, 1e-6);
    assert_vector(sample.emitter_normal, normal, 1e-6);
    assert_eq!(sample.distance, f32::INFINITY);
    assert_eq!(sample.pdf, 1.0);

    // The kernel gives every lamp without a surface the point's density.
    let flat = LightRecord {
        extent: Extent::Delta,
        area: [0.0; 2],
        ..panel()
    };
    for (light, density) in [
        (&light, 1.7 * 1.7),
        (&lamp(LightKind::Spot), 1.7 * 1.7),
        (&flat, 1.7 * 1.7),
        (&sun, 1.0),
    ] {
        let evaluated = light.emitter_pdf_solid(point, normal, light.position, false);
        assert_close(evaluated, density, 1e-5);
    }
}

#[test]
fn a_sample_without_a_density_adds_nothing() {
    let light = lamp(LightKind::Point);
    let point = add(light.position, scale(AXIS, 1.7));
    let normal = scale(AXIS, -1.0);
    let mut sample = light
        .sample(point, normal, 0.3, 0.6, false)
        .expect("a sample of the point");
    assert!(light.sampled_contribution_over_pi(point, normal, &sample)[0] > 0.0);
    sample.pdf = 0.0;
    assert_eq!(
        light.sampled_contribution_over_pi(point, normal, &sample),
        [0.0; 3]
    );
}

/// A direction needs a distance, however small. Only a point at the sample
/// itself has none.
#[test]
fn a_point_at_its_emitter_has_no_direction() {
    let at_origin = |light: LightRecord| LightRecord {
        position: [0.0; 3],
        ..light
    };
    let up = [0.0, 1.0, 0.0];
    for light in [at_origin(lamp(LightKind::Point)), at_origin(panel())] {
        for (distance, apart) in [
            (0.0_f32, false),
            (9e-13, false),
            (1e-12, true),
            (1e-7, true),
        ] {
            let point = [0.0, -distance, 0.0];
            let label = format!("{:?} at {distance}", light.extent);
            let sample = light.sample(point, up, 0.5, 0.5, true);
            assert_eq!(sample.is_some(), apart, "{label}");
            let density = light.emitter_pdf_solid(point, up, [0.0; 3], true);
            assert_eq!(density > 0.0, apart, "{label}");
            let given = light.contribution_over_pi(point, up, light.position)[0];
            assert_eq!(given > 0.0, apart, "{label}");
            assert!(density.is_finite() && given.is_finite(), "{label}");
        }
    }
}

/// The centre of a sphere sees the whole sphere at one distance, so a white
/// surface there returns the radiance of the emitter, as any point inside does.
#[test]
fn the_centre_of_a_sphere_receives_its_whole_emission() {
    let radius = 0.5;
    let light = sphere_lamp(LightKind::Point, radius);
    let up = [0.0, 1.0, 0.0];
    let radiance = light.watts / (4.0 * PI * PI * radius * radius);
    for offset in [0.0, 1e-13, 1e-7, 0.1] {
        let point = add(light.position, [0.0, offset, 0.0]);
        for has_transmission in [false, true] {
            let mean = grid_mean(32, |u1, u2| {
                let sample = light
                    .sample(point, up, u1, u2, has_transmission)
                    .expect("a point inside sees the sphere");
                if offset < 1e-6 {
                    assert!((sample.distance - radius).abs() < 1e-5);
                }
                light.sampled_contribution_over_pi(point, up, &sample)
            });
            assert_ratio(
                mean[0],
                f64::from(light.color[0] * radiance),
                1e-2,
                &format!("{offset} from the centre"),
            );
        }
    }
    // A sphere with no extent worth the name is at the point as well.
    let speck = sphere_lamp(LightKind::Point, 9e-13);
    assert!(speck.sample(speck.position, up, 0.5, 0.5, true).is_none());
}

/// The square of a shorter radius leaves the range of f32, so the lamp is a
/// point.
#[test]
fn a_lamp_with_a_radius_too_small_to_square_is_a_point() {
    for (radius, extent) in [
        (0.0, Extent::Delta),
        (1e-25, Extent::Delta),
        (9e-13, Extent::Delta),
        (1e-12, Extent::Sphere),
        (0.1, Extent::Sphere),
    ] {
        let mut light = description(LightKind::Point);
        light.radius = radius;
        let light = super::record(&light, 1.0, LightMode::Indirect);
        assert_eq!(light.extent, extent, "{radius}");
        let kept = if extent == Extent::Sphere {
            radius
        } else {
            0.0
        };
        assert_eq!(light.radius, kept, "{radius}");
        let below = add(light.position, [0.0, -1.0, 0.0]);
        let sample = light
            .sample(below, [0.0, 1.0, 0.0], 0.0, 0.0, false)
            .expect("a sample from a metre away");
        let given = light.sampled_contribution_over_pi(below, [0.0, 1.0, 0.0], &sample)[0];
        let expected = light.color[0] * light.watts / (4.0 * PI * PI);
        assert_ratio(
            given,
            f64::from(expected),
            2e-2,
            &format!("radius {radius}"),
        );
    }
}

#[test]
fn a_panel_with_a_side_that_is_not_positive_emits_nothing() {
    for (area, extent) in [
        ([2.0, 3.0], Extent::Rectangle),
        ([1e-12, 3.0], Extent::Rectangle),
        ([9e-13, 3.0], Extent::Delta),
        ([0.0, 3.0], Extent::Delta),
        ([2.0, 0.0], Extent::Delta),
        ([-2.0, 3.0], Extent::Delta),
        ([-2.0, -3.0], Extent::Delta),
    ] {
        let mut light = description(LightKind::Area);
        light.area = Some(area);
        let light = super::record(&light, 1.0, LightMode::Indirect);
        assert_eq!(light.extent, extent, "{area:?}");
        let below = add(light.position, [0.1, -1.0, 0.2]);
        let sample = light.sample(below, [0.0, 1.0, 0.0], 0.4, 0.6, false);
        assert_eq!(sample.is_some(), extent == Extent::Rectangle, "{area:?}");
    }
}

/// A light with a place and a power, and no direction or size.
fn description(kind: LightKind) -> Light {
    Light {
        kind,
        ..point_light("lamp", [0.3, 1.2, -0.4], 40.0, None)
    }
}

/// A light that states no direction, or one with no length, shines straight
/// down. A record holds the way toward a sun, and the way that a spot and an
/// area light send their light.
#[test]
fn a_record_reads_each_kinds_direction() {
    const GIVEN: [f32; 3] = [4.0, 6.0, -12.0];
    let down = [0.0, -1.0, 0.0];
    for (kind, given, expected) in [
        (LightKind::Sun, None, [0.0, 1.0, 0.0]),
        (LightKind::Sun, Some([0.0; 3]), [0.0, 1.0, 0.0]),
        (LightKind::Sun, Some(GIVEN), scale(AXIS, -1.0)),
        (LightKind::Spot, None, down),
        (LightKind::Spot, Some([0.0; 3]), down),
        (LightKind::Spot, Some(GIVEN), AXIS),
        (LightKind::Area, None, down),
        (LightKind::Area, Some([0.0; 3]), down),
        (LightKind::Area, Some(GIVEN), AXIS),
        (LightKind::Point, Some(GIVEN), [0.0; 3]),
    ] {
        let mut light = description(kind);
        light.direction = given;
        light.target = given.map(|given| add(given, [0.3, 1.2, -0.4]));
        let light = super::record(&light, 1.0, LightMode::Indirect);
        assert_vector(light.direction, expected, 1e-6);
    }
}

#[test]
fn a_record_takes_the_gain_and_the_radius() {
    for (radius, extent) in [
        (0.2, Extent::Sphere),
        (0.0, Extent::Delta),
        (-0.2, Extent::Delta),
    ] {
        for kind in [LightKind::Point, LightKind::Spot] {
            let mut light = description(kind);
            light.radius = radius;
            let light = super::record(&light, 0.25, LightMode::Indirect);
            assert_eq!(light.extent, extent, "{kind:?} with a radius of {radius}");
            assert_eq!(light.radius, radius.max(0.0));
            assert_eq!(light.watts, 10.0, "a quarter of 40 watts");
        }
    }
}

/// The kernel reads this number as the light's kind.
#[test]
fn every_kind_has_its_number() {
    let kinds = [
        LightKind::Point,
        LightKind::Spot,
        LightKind::Sun,
        LightKind::Area,
    ];
    assert_eq!(kinds.map(kind_index), [0, 1, 2, 3]);
}

#[test]
fn a_lamp_counts_as_vertical_below_the_limit_alone() {
    let across = |x: f32| area_width_axis([x, -1.0, 0.0], None);
    assert_same_line(across(0.99 * VERTICAL_LIMIT), [1.0, 0.0, 0.0], "vertical");
    assert_same_line(across(VERTICAL_LIMIT), [0.0, 0.0, 1.0], "at the limit");
}

#[test]
fn a_clamp_without_a_limit_changes_nothing() {
    // The sum of these channels passes the largest float.
    let bright = [3e38, 3e38, 1.0];
    assert_eq!(clamp_indirect(bright, f32::INFINITY), bright);
}

/// The generator is PCG's `oneseq_32_rxs_m_xs_32`. The values are the first
/// round of the PCG C library's expected output for the seed 42, in
/// `test-low/expected/check-oneseq-32-rxs-m-xs-32.out`. The library steps the
/// state once from zero before it adds the seed.
#[test]
fn the_random_sequence_is_the_published_generator() {
    const PCG_INCREMENT: u32 = 2_891_336_453;
    let mut random = Random::new(PCG_INCREMENT + 42);
    for expected in [
        0x256b_5357,
        0xa5ef_ad32,
        0x170b_7830,
        0x334a_5b22,
        0x3de5_c680,
        0x9b47_b7b3,
    ] {
        assert_eq!(random.next_u32(), expected);
    }
}
