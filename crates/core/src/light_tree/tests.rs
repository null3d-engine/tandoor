use super::*;
use crate::bake::{LightMode, spot_cosines};
use crate::light::{
    Extent, LightRecord, Random, area_width_axis, clamp_indirect, has_emitter_mis, power_heuristic,
    spot_smooth_factor,
};

fn base_record(kind: LightKind, position: [f32; 3], watts: f32) -> LightRecord {
    LightRecord {
        name: "light".to_owned(),
        kind,
        mode: LightMode::Indirect,
        position,
        direction: [0.0, -1.0, 0.0],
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

fn point_light(position: [f32; 3], watts: f32, color: [f32; 3]) -> LightRecord {
    LightRecord {
        color,
        ..base_record(LightKind::Point, position, watts)
    }
}

fn spot_light(
    position: [f32; 3],
    target: [f32; 3],
    angle_deg: f32,
    blend: f32,
    watts: f32,
) -> LightRecord {
    let (cos_outer, _) = spot_cosines(angle_deg, blend);
    LightRecord {
        kind: LightKind::Spot,
        direction: normalize_or(subtract(target, position), [0.0, -1.0, 0.0]),
        cos_outer,
        spot_smooth: spot_smooth_factor(angle_deg, blend),
        ..base_record(LightKind::Spot, position, watts)
    }
}

fn area_light(position: [f32; 3], normal: [f32; 3], size: [f32; 2], watts: f32) -> LightRecord {
    LightRecord {
        kind: LightKind::Area,
        direction: normalize_or(normal, [0.0, -1.0, 0.0]),
        area: size,
        width_axis: area_width_axis(normal, None),
        extent: Extent::Rectangle,
        ..base_record(LightKind::Area, position, watts)
    }
}

fn sun_light(toward: [f32; 3], watts: f32) -> LightRecord {
    LightRecord {
        kind: LightKind::Sun,
        direction: normalize_or(toward, [0.0, 0.0, 1.0]),
        ..base_record(LightKind::Sun, [0.0; 3], watts)
    }
}

fn sphere_light(radius: f32) -> LightRecord {
    LightRecord {
        radius,
        extent: Extent::Sphere,
        ..point_light([0.0, 1.5, 0.0], 100.0, [1.0; 3])
    }
}

#[test]
fn the_tree_keeps_leaves_bounded_and_covers_every_light() {
    let mut lights = Vec::new();
    for index in 0..24 {
        let x = (index % 6) as f32 - 2.5;
        let y = (index / 6) as f32 + 0.5;
        let z = ((index * 7) % 5) as f32 * 0.3 - 0.6;
        lights.push(point_light([x, y, z], 10.0 + index as f32, [1.0; 3]));
    }
    let tree = LightTree::build(&lights);
    assert!(tree.root.is_some());
    assert_eq!(tree.emitters.len(), lights.len());
    let mut seen: Vec<usize> = tree.emitters.iter().map(|e| e.light_index).collect();
    seen.sort_unstable();
    assert_eq!(seen, (0..lights.len()).collect::<Vec<_>>());
    for node in &tree.nodes {
        if let Some((_, count)) = node.emitter_range() {
            assert!(count <= MAX_LIGHTS_IN_LEAF, "leaf holds {count} emitters");
        }
    }
    // The selection PDFs at a reachable point sum to one.
    let point = [0.0, 0.0, 0.0];
    let normal = [0.0, 1.0, 0.0];
    let mut total = 0.0_f32;
    for light_index in 0..lights.len() {
        let pdf = tree.pdf_for_light(&lights, point, normal, false, light_index);
        assert!(pdf >= 0.0);
        total += pdf;
    }
    assert!((total - 1.0).abs() < 1e-4, "the PDFs sum to {total}");
    // Every emitter has a bit trail consistent with being inside its leaf.
    for (index, _emitter) in tree.emitters.iter().enumerate() {
        let pdf = tree.pdf(&lights, point, normal, false, index);
        assert!(pdf > 0.0, "emitter {index} has no reachable PDF");
    }
}

#[test]
fn the_selection_pdf_matches_the_sampled_distribution() {
    let lights = vec![
        point_light([1.0, 1.0, 0.0], 100.0, [1.0, 0.5, 0.2]),
        point_light([-1.0, 1.5, 0.2], 200.0, [0.2, 0.5, 1.0]),
        point_light([0.2, 2.0, -1.0], 50.0, [0.6, 0.6, 0.6]),
        spot_light([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 50.0, 0.4, 300.0),
        spot_light([0.8, 2.2, 0.5], [0.0, 0.0, 0.0], 35.0, 0.2, 150.0),
        area_light([-0.5, 1.8, 0.5], [0.0, -1.0, 0.0], [0.6, 0.4], 400.0),
        sun_light([0.3, 0.9, 0.2], 4.0),
    ];
    let tree = LightTree::build(&lights);
    let point = [0.0, 0.0, 0.0];
    let normal = [0.0, 1.0, 0.0];
    let pdfs: Vec<f32> = (0..lights.len())
        .map(|index| tree.pdf_for_light(&lights, point, normal, false, index))
        .collect();
    let total: f32 = pdfs.iter().sum();
    assert!((total - 1.0).abs() < 1e-4, "PDF sum is {total}: {pdfs:?}");
    for (index, &pdf) in pdfs.iter().enumerate() {
        let empirical = tree.sample_light_frequency(&lights, point, normal, index, 200_000);
        let tolerance = 4.0 * (pdf * (1.0 - pdf) / 200_000.0).sqrt() + 0.001;
        assert!(
            (empirical - pdf).abs() <= tolerance,
            "light {index}: empirical {empirical} against PDF {pdf}"
        );
    }
}

#[test]
fn the_importance_matches_the_analytic_point_and_spot_values() {
    let point = [0.0, 0.0, 0.0];
    let normal = [0.0, 1.0, 0.0];
    let light = point_light([0.0, 2.0, 0.0], 100.0, [1.0, 1.0, 1.0]);
    let tree = LightTree::build(std::slice::from_ref(&light));
    let energy = 100.0 * 0.25 / PI;
    let (max_importance, min_importance) =
        tree.emitter_importance(std::slice::from_ref(&light), 0, point, normal, false);
    assert!((max_importance - energy / 4.0).abs() < 1e-5);
    assert!((min_importance - energy / 4.0).abs() < 1e-5);

    // Behind the surface the point emitter has zero importance.
    let (behind_max, behind_min) = tree.emitter_importance(
        std::slice::from_ref(&light),
        0,
        point,
        [0.0, -1.0, 0.0],
        false,
    );
    assert_eq!(behind_max, 0.0);
    assert_eq!(behind_min, 0.0);

    // A spot outside its cone is invisible; inside it scales by the cone
    // smoothing and the outgoing cosine.
    let spot = spot_light([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 40.0, 0.5, 100.0);
    let spot_tree = LightTree::build(std::slice::from_ref(&spot));
    let (inside_max, _) =
        spot_tree.emitter_importance(std::slice::from_ref(&spot), 0, point, normal, false);
    let silhouette = (20.0_f32).to_radians();
    let outer_cosine = silhouette.cos();
    let smooth = spot_smooth_factor(40.0, 0.5);
    let expected_attenuation = spot_attenuation(1.0, outer_cosine, smooth);
    // At the axis the outgoing cosine is one, the incidence cosine one,
    // and the distance is two.
    let expected = energy * expected_attenuation / 4.0;
    assert!(
        (inside_max - expected).abs() <= 1e-4 * expected.abs().max(1.0),
        "{inside_max} against {expected}"
    );
    // A point far off the axis is outside the cone.
    let (outside_max, _) = spot_tree.emitter_importance(
        std::slice::from_ref(&spot),
        0,
        [2.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        false,
    );
    assert_eq!(outside_max, 0.0);
}

#[test]
fn an_area_emitter_bounds_the_rectangle_on_its_own_sides() {
    let mut lamp = area_light([1.0, 2.0, 3.0], [0.0, -1.0, 0.0], [3.0, 1.0], 100.0);
    for (width_axis, half) in [
        ([1.0, 0.0, 0.0], [1.5, 0.0, 0.5]),
        ([0.0, 0.0, 1.0], [0.5, 0.0, 1.5]),
    ] {
        lamp.width_axis = width_axis;
        let bounds = build_emitter(0, &lamp).expect("an emitter").measure.bbox;
        assert_eq!(bounds.min, subtract(lamp.position, half));
        assert_eq!(bounds.max, add(lamp.position, half));
    }
}

#[test]
fn the_emitter_sampling_converts_area_to_solid_angle() {
    // Point: fixed position, inverse-square contribution, no range cut.
    let mut point = point_light([0.0, 2.0, 0.0], 100.0, [1.0, 1.0, 1.0]);
    point.range = 0.1;
    let sample = point
        .sample([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], 0.3, 0.7, false)
        .expect("a point sample");
    assert!((sample.pdf - 4.0).abs() < 1e-6);
    let value = point.sampled_contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &sample);
    assert!((value[0] - 100.0 / (4.0 * PI * PI * 4.0)).abs() < 1e-5);
    assert!(!has_emitter_mis(&point));

    // Spot smoothing band: the midpoint attenuation is one half.
    let spot = spot_light([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 40.0, 0.5, 100.0);
    let (outer, _) = spot_cosines(40.0, 0.5);
    let smooth = spot_smooth_factor(40.0, 0.5);
    let midpoint = outer + 0.5 / smooth;
    let angle = midpoint.acos();
    let point_at = [2.0 * angle.sin(), 2.0 - 2.0 * angle.cos(), 0.0];
    let spot_sample = spot
        .sample(point_at, [0.0, 1.0, 0.0], 0.1, 0.2, false)
        .expect("a spot sample");
    assert!((spot_sample.attenuation - 0.5).abs() < 1e-4);
    assert!(!has_emitter_mis(&spot));

    // Sphere: the sampled solid-angle density matches the analytic
    // forward density, and the mean approaches the point limit.
    let sphere = sphere_light(0.05);
    let point = [0.0, 0.0, 0.0];
    let normal = [0.0, 1.0, 0.0];
    let mut rng = Random::new(7);
    let mut sum = 0.0_f64;
    for _ in 0..50_000 {
        let u1 = rng.uniform();
        let u2 = rng.uniform();
        let sample = sphere
            .sample(point, normal, u1, u2, false)
            .expect("a sphere sample");
        let density = sphere.emitter_pdf_solid(point, normal, sample.position, false);
        assert!(
            (sample.pdf - density).abs() <= 1e-4 * density,
            "sphere pdf {} against forward {}",
            sample.pdf,
            density
        );
        let value = sphere.sampled_contribution_over_pi(point, normal, &sample)[0];
        sum += f64::from(value);
    }
    let mean = (sum / 50_000.0) as f32;
    let expected = 100.0 / (4.0 * PI * PI * 1.5 * 1.5);
    assert!(
        (mean - expected).abs() / expected < 0.01,
        "{mean} against {expected}"
    );
    assert!(has_emitter_mis(&sphere));

    // Area rectangle: uniform area density converts to the same solid-angle
    // density and the mean approaches the flat light limit.
    let area = area_light([0.0, 1.5, 0.0], [0.0, -1.0, 0.0], [0.05, 0.03], 100.0);
    let mut area_sum = 0.0_f64;
    for _ in 0..100_000 {
        let sample = area
            .sample(point, normal, rng.uniform(), rng.uniform(), false)
            .expect("an area sample");
        let density = area.emitter_pdf_solid(point, normal, sample.position, false);
        assert!(
            (sample.pdf - density).abs() <= 1e-3 * density,
            "area pdf {} against forward {}",
            sample.pdf,
            density
        );
        let value = area.sampled_contribution_over_pi(point, normal, &sample)[0];
        area_sum += f64::from(value);
    }
    let area_mean = (area_sum / 100_000.0) as f32;
    let small = area_light([0.0, 1.5, 0.0], [0.0, -1.0, 0.0], [0.005, 0.005], 100.0);
    let flat = 100.0 / (PI * PI * 1.5 * 1.5);
    assert!(
        (area_mean - flat).abs() / flat < 0.01,
        "{area_mean} against {flat}"
    );
    assert!(has_emitter_mis(&area));
    assert!(
        small.emitter_pdf_solid([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.5, 0.0], false) > 0.0
    );
}

#[test]
fn the_mis_weights_sum_to_one_for_a_finite_emitter() {
    let nee = 0.7_f32;
    let forward = 1.3_f32;
    let nee_weight = power_heuristic(nee, forward);
    let forward_weight = power_heuristic(forward, nee);
    assert!((nee_weight + forward_weight - 1.0).abs() < 1e-6);
    assert_eq!(power_heuristic(1.0, 0.0), 1.0);
    assert_eq!(power_heuristic(0.0, 0.0), 0.0);
    // A delta point has no forward hit and no MIS.
    let delta = point_light([0.0, 1.0, 0.0], 10.0, [1.0; 3]);
    assert!(!has_emitter_mis(&delta));
    let sun = sun_light([0.0, 1.0, 0.0], 1.0);
    assert!(!has_emitter_mis(&sun));
}

/// A point's clamped expectation under the tree estimator, computed by
/// enumerating the tree's selection probability.
#[test]
fn the_tree_keeps_the_clamped_mean_exact() {
    let lights = vec![
        spot_light([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 120.0, 0.5, 100.0),
        spot_light([0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 10.0, 0.0, 2000.0),
    ];
    let tree = LightTree::build(&lights);
    let point = [0.0, 0.0, 0.0];
    let normal = [0.0, 1.0, 0.0];
    let mut expected = [0.0_f32; 3];
    for (index, light) in lights.iter().enumerate() {
        let pdf = tree.pdf_for_light(&lights, point, normal, false, index);
        if pdf <= 0.0 {
            continue;
        }
        let sample = light.sample(point, normal, 0.5, 0.5, false).unwrap();
        let contribution = light.sampled_contribution_over_pi(point, normal, &sample);
        let scaled = [
            contribution[0] / pdf,
            contribution[1] / pdf,
            contribution[2] / pdf,
        ];
        let clamped = clamp_indirect(scaled, 1.0);
        for channel in 0..3 {
            expected[channel] += pdf * clamped[channel];
        }
    }
    let mut rng = Random::new(0x5EED);
    let samples = 200_000_u32;
    let mut sums = [0.0_f64; 3];
    for _ in 0..samples {
        let selection = tree
            .sample(&lights, point, normal, false, rng.uniform())
            .expect("a tree sample");
        let light = &lights[selection.light_index];
        let sample = light
            .sample(point, normal, rng.uniform(), rng.uniform(), false)
            .expect("an emitter sample");
        let contribution = light.sampled_contribution_over_pi(point, normal, &sample);
        let scaled = [
            contribution[0] / selection.pdf_selection,
            contribution[1] / selection.pdf_selection,
            contribution[2] / selection.pdf_selection,
        ];
        let clamped = clamp_indirect(scaled, 1.0);
        for channel in 0..3 {
            sums[channel] += f64::from(clamped[channel]);
        }
    }
    for channel in 0..3 {
        let mean = (sums[channel] / f64::from(samples)) as f32;
        let tolerance = 0.02 * expected[channel].max(1.0);
        assert!(
            (mean - expected[channel]).abs() <= tolerance,
            "channel {channel}: {mean} against {expected:?}"
        );
    }
}

#[test]
fn the_tree_matches_the_golden_split_topology() {
    // The golden topology comes from the Cycles 5.3 builder compiled with
    // libc++, including its nth_element tie behaviour.
    let mut lights = Vec::new();
    for i in 0..18_usize {
        let x = [
            -2.0_f32, -2.0, -1.0, 0.0, 1.0, 2.0, 0.0, 0.5, -0.5, 1.5, -1.5, 0.25, 0.25, 0.75,
            -0.75, 1.25, -1.25, 0.0,
        ][i];
        let y = [
            0.5_f32, 0.5, 1.0, 1.5, 1.0, 0.5, 2.0, 2.0, 2.0, 1.0, 1.0, 0.25, 0.75, 1.75, 1.75, 0.5,
            0.5, 0.5,
        ][i];
        let z = [
            0.0_f32, 0.0, 0.5, -0.5, 0.5, -0.5, 0.0, 1.0, -1.0, 0.25, -0.25, 1.5, -1.5, 0.0, 0.0,
            0.75, -0.75, 1.25,
        ][i];
        let watts = (50 + (i * 37) % 400) as f32;
        let color = [1.0, 0.5 + 0.02 * i as f32, 0.2 + 0.03 * i as f32];
        if i % 3 == 0 {
            lights.push(point_light([x, y, z], watts, color));
        } else {
            let angle = if i % 2 != 0 { 40.0 } else { 25.0 };
            let mut light = spot_light([x, y, z], [0.0, 0.0, 0.0], angle, 0.0, watts);
            light.color = color;
            lights.push(light);
        }
    }
    let tree = LightTree::build(&lights);
    let expected_nodes: [(&str, usize, usize, u32); 35] = [
        ("I", 1, 34, 0),
        ("I", 2, 13, 0),
        ("I", 3, 6, 0),
        ("I", 4, 5, 0),
        ("L", 0, 2, 0),
        ("L", 2, 1, 8),
        ("I", 7, 10, 4),
        ("I", 8, 9, 4),
        ("L", 3, 1, 4),
        ("L", 4, 1, 20),
        ("I", 11, 12, 12),
        ("L", 5, 1, 12),
        ("L", 6, 1, 28),
        ("I", 14, 19, 2),
        ("I", 15, 18, 2),
        ("I", 16, 17, 2),
        ("L", 7, 1, 2),
        ("L", 8, 1, 18),
        ("L", 9, 1, 10),
        ("I", 20, 29, 6),
        ("I", 21, 26, 6),
        ("I", 22, 25, 6),
        ("I", 23, 24, 6),
        ("L", 10, 1, 6),
        ("L", 11, 1, 70),
        ("L", 12, 1, 38),
        ("I", 27, 28, 22),
        ("L", 13, 1, 22),
        ("L", 14, 1, 54),
        ("I", 30, 31, 14),
        ("L", 15, 1, 14),
        ("I", 32, 33, 30),
        ("L", 16, 1, 30),
        ("L", 17, 1, 62),
        ("D", 18, 0, 1),
    ];
    assert_eq!(tree.nodes.len(), expected_nodes.len());
    for (index, (node, expected)) in tree.nodes.iter().zip(expected_nodes).enumerate() {
        let (tag, a, b) = match node.kind {
            TreeNodeKind::Inner { left, right } => ("I", left, right),
            TreeNodeKind::Leaf { first, count } => ("L", first, count),
            TreeNodeKind::Distant { first, count } => ("D", first, count),
        };
        assert_eq!((tag, a, b, node.bit_trail), expected, "node {index}");
    }
    let order: Vec<usize> = tree.emitters.iter().map(|e| e.light_index).collect();
    assert_eq!(
        order,
        vec![0, 1, 16, 10, 2, 14, 8, 3, 12, 5, 17, 11, 4, 15, 9, 6, 7, 13]
    );
}

/// A 42-emitter mixed point/spot rig, like the clean room's light set,
/// selects every light with the density the tree reports for it.
#[test]
fn the_selection_pdf_matches_the_sampled_distribution_on_a_large_rig() {
    let mut lights = Vec::with_capacity(42);
    for index in 0..42_usize {
        let angle = index as f32 * 2.0 * PI / 42.0;
        let radius = 2.0 + 0.25 * (index % 5) as f32;
        let height = 0.5 + 0.35 * (index % 4) as f32;
        let position = [radius * angle.cos(), height, radius * angle.sin()];
        let color = [
            1.0,
            0.6 + 0.02 * (index % 7) as f32,
            0.3 + 0.03 * (index % 5) as f32,
        ];
        let watts = 50.0 + ((index * 37) % 400) as f32;
        let mut light = if index % 3 == 0 {
            point_light(position, watts, color)
        } else {
            let target = [0.3 * angle.sin(), 0.0, -0.3 * angle.cos()];
            spot_light(
                position,
                target,
                35.0 + (index % 3) as f32 * 15.0,
                0.2 + 0.1 * (index % 4) as f32,
                watts,
            )
        };
        light.color = color;
        lights.push(light);
    }
    let tree = LightTree::build(&lights);
    assert_eq!(tree.emitters.len(), 42);
    for (point, normal) in [
        ([0.0_f32, 0.0, 0.0], [0.0_f32, 1.0, 0.0]),
        ([1.2, 0.1, -0.7], [0.2, 0.9, 0.3]),
        ([-0.8, 0.0, 1.1], [-0.4, 0.7, -0.5]),
    ] {
        let normal = normalize_or(normal, [0.0, 1.0, 0.0]);
        let pdfs: Vec<f32> = (0..42)
            .map(|index| tree.pdf_for_light(&lights, point, normal, false, index))
            .collect();
        let total: f32 = pdfs.iter().sum();
        // Unreachable selections return no emitter, so the reachable
        // densities may sum below one; that wasted mass is unbiased.
        assert!(
            total <= 1.0 + 1e-4,
            "the reachable selection PDFs sum to {total}"
        );
        let samples = 200_000_u32;
        let mut counts = [0_u32; 42];
        let mut rng = Random::new(0x5EED);
        for _ in 0..samples {
            if let Some(selected) = tree.sample(&lights, point, normal, false, rng.uniform()) {
                let index = selected.light_index;
                let expected = tree.pdf_for_light(&lights, point, normal, false, index);
                assert!(
                    (selected.pdf_selection - expected).abs() <= 1e-4 * expected.max(1e-6),
                    "light {index}: sampled density {} against PDF {expected}",
                    selected.pdf_selection
                );
                counts[index] += 1;
            }
        }
        for (index, &pdf) in pdfs.iter().enumerate() {
            let empirical = counts[index] as f32 / samples as f32;
            let tolerance = 4.0 * (pdf * (1.0 - pdf) / samples as f32).sqrt() + 1.0e-3;
            assert!(
                (empirical - pdf).abs() <= tolerance,
                "light {index}: empirical {empirical} against PDF {pdf}"
            );
        }
    }
}

/// A direction from a height and a turn, which never lies on an axis for the
/// values that `Random` gives.
fn random_unit(rng: &mut Random) -> [f32; 3] {
    let z = 2.0 * rng.uniform() - 1.0;
    let turn = 2.0 * PI * rng.uniform();
    let ring = (1.0 - z * z).sqrt();
    [ring * turn.cos(), ring * turn.sin(), z]
}

fn random_between(rng: &mut Random, low: f32, high: f32) -> f32 {
    low + (high - low) * rng.uniform()
}

fn random_point(rng: &mut Random, reach: f32) -> [f32; 3] {
    [(); 3].map(|()| random_between(rng, -reach, reach))
}

/// The angle between two directions, from both products so that it stays exact
/// near zero and near a half turn.
fn angle_between(a: [f32; 3], b: [f32; 3]) -> f64 {
    let a = a.map(f64::from);
    let b = b.map(f64::from);
    let across = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let along: f64 = (0..3).map(|axis| a[axis] * b[axis]).sum();
    let across: f64 = across.iter().map(|value| value * value).sum();
    across.sqrt().atan2(along)
}

fn distance_between(a: [f32; 3], b: [f32; 3]) -> f64 {
    let square = |axis: usize| (f64::from(a[axis]) - f64::from(b[axis])).powi(2);
    (square(0) + square(1) + square(2)).sqrt()
}

/// How a shading point sees a lamp or a cluster, in angles and distances.
#[derive(Debug)]
struct View {
    /// Between the surface normal and the direction to the centre.
    incidence: f64,
    /// Between the cone axis and the direction from the centre to the point.
    outgoing: f64,
    /// The half angle that the whole lamp or cluster covers.
    spread: f64,
    /// The distances of the upper and the lower bound.
    near: f64,
    far: f64,
}

impl View {
    /// The view of a centre, when only the angle to the surface needs care. A
    /// surface that transmits takes light from both of its sides.
    fn new(
        toward: [f32; 3],
        axis: [f32; 3],
        normal: [f32; 3],
        has_transmission: bool,
        spread: f64,
        (near, far): (f64, f64),
    ) -> Self {
        let incidence = angle_between(normal, toward);
        Self {
            incidence: if has_transmission {
                incidence.min(std::f64::consts::PI - incidence)
            } else {
                incidence
            },
            outgoing: angle_between(axis, scale(toward, -1.0)),
            spread,
            near,
            far,
        }
    }

    /// The view of a sphere. From the inside it covers every direction, and
    /// Cycles puts the scale of its radiance in the distance.
    fn of_sphere(
        centre: [f32; 3],
        radius: f32,
        axis: [f32; 3],
        point: [f32; 3],
        normal: [f32; 3],
        has_transmission: bool,
    ) -> Self {
        let distance = distance_between(centre, point);
        let radius = f64::from(radius);
        let (spread, reach) = if distance > radius {
            let spread = (radius / distance).asin();
            (spread, (distance, distance / spread.cos()))
        } else {
            let scaled = radius / 2.0_f64.sqrt();
            (std::f64::consts::PI, (scaled, scaled))
        };
        let toward = subtract(centre, point);
        Self::new(toward, axis, normal, has_transmission, spread, reach)
    }

    /// The upper and lower importance bounds. This is equation 3 of Conty
    /// Estevez and Kulla, "Importance Sampling of Many Lights with Adaptive Tree
    /// Splitting", in its own angles, with the lower bound that Cycles adds: the
    /// least that a member can give when it lies at the far end of every angle.
    fn bounds(&self, theta_o: f64, theta_e: f64, energy: f64) -> (f64, f64) {
        let right_angle = std::f64::consts::FRAC_PI_2;
        let incidence = (self.incidence - self.spread).max(0.0);
        let outgoing = (self.outgoing - theta_o - self.spread).max(0.0);
        // A cone that holds the direction gives light even with no spread of
        // its own, as a sun does.
        if incidence > right_angle || outgoing > 0.0 && outgoing >= theta_e {
            return (0.0, 0.0);
        }
        let upper = energy * incidence.cos() * outgoing.cos().abs() / self.near.powi(2);
        let widest_incidence = self.incidence + self.spread;
        let widest_outgoing = self.outgoing + theta_o + self.spread;
        let guaranteed = widest_incidence < right_angle
            && self.outgoing <= right_angle
            && self.spread <= right_angle
            && widest_outgoing <= theta_e;
        let lower = if guaranteed {
            energy * widest_incidence.cos() * widest_outgoing.cos().abs() / self.far.powi(2)
        } else {
            0.0
        };
        (upper, lower)
    }

    /// True when a bound jumps to zero so near this view that single precision
    /// may fall on the other side.
    fn is_at_a_jump(&self, theta_o: f64, theta_e: f64) -> bool {
        (self.outgoing - theta_o - self.spread - theta_e).abs() < 2e-3
            || (self.outgoing + theta_o + self.spread - theta_e).abs() < 2e-3
    }
}

/// The importance bounds of one lamp from the lamp's own geometry.
fn lamp_bounds(
    light: &LightRecord,
    point: [f32; 3],
    normal: [f32; 3],
    has_transmission: bool,
) -> (f64, f64) {
    let right_angle = std::f64::consts::FRAC_PI_2;
    let strength: f64 = light
        .color
        .iter()
        .map(|&value| f64::from(value))
        .sum::<f64>()
        / 3.0
        * f64::from(light.watts);
    let on_axis = strength / std::f64::consts::PI;
    match light.kind {
        // The sphere sends the same light everywhere.
        LightKind::Point => {
            let outward = subtract(point, light.position);
            let (centre, radius) = (light.position, light.radius);
            View::of_sphere(centre, radius, outward, point, normal, has_transmission).bounds(
                0.0,
                right_angle,
                on_axis / 4.0,
            )
        }
        LightKind::Spot => {
            let (centre, radius, axis) = (light.position, light.radius, light.direction);
            let view = View::of_sphere(centre, radius, axis, point, normal, has_transmission);
            let half = f64::from(light.cos_outer).acos().min(right_angle);
            let inside = (view.outgoing - view.spread).max(0.0).cos() - half.cos();
            let ramp = (inside * f64::from(light.spot_smooth)).clamp(0.0, 1.0);
            let blend = if light.spot_smooth > 0.0 {
                ramp * ramp * (3.0 - 2.0 * ramp)
            } else {
                f64::from(inside >= 0.0)
            };
            view.bounds(0.0, half, blend * on_axis / 4.0)
        }
        LightKind::Area => {
            let corners = rectangle_corners(light, 1.0);
            let faces_point = corners.iter().all(|&corner| {
                angle_between(light.direction, subtract(point, corner)) < right_angle
            });
            // Cycles asks this of a rectangle with sides twice as long, which is
            // safe but not tight.
            let above = rectangle_corners(light, 2.0)
                .iter()
                .any(|&corner| dot(normal, subtract(corner, point)) > 0.0);
            if !has_transmission && !(faces_point && above) {
                return (0.0, 0.0);
            }
            let toward = subtract(light.position, point);
            let mut spread = 0.0_f64;
            let mut far = 0.0_f64;
            for corner in corners {
                spread = spread.max(angle_between(toward, subtract(corner, point)));
                far = far.max(distance_between(corner, point));
            }
            let reach = (distance_between(light.position, point), far);
            View::new(
                toward,
                light.direction,
                normal,
                has_transmission,
                spread,
                reach,
            )
            .bounds(0.0, right_angle, on_axis)
        }
        // One direction from everywhere, with the irradiance as its strength.
        LightKind::Sun => {
            let away = scale(light.direction, -1.0);
            let reach = (1.0, 1.0);
            let incidence =
                View::new(light.direction, away, normal, has_transmission, 0.0, reach).incidence;
            let given = strength * incidence.cos().max(0.0);
            (given, given)
        }
    }
}

/// The corners of a lamp's rectangle, grown around its centre.
fn rectangle_corners(light: &LightRecord, growth: f32) -> [[f32; 3]; 4] {
    let (width, height) = light.area_sides();
    [(-0.5, -0.5), (0.5, -0.5), (-0.5, 0.5), (0.5, 0.5)].map(|(u, v)| {
        let side = scale(add(scale(width, u), scale(height, v)), growth);
        add(light.position, side)
    })
}

/// The importance bounds of a cluster from its measure.
fn cluster_bounds(
    measure: &LightTreeMeasure,
    is_distant: bool,
    point: [f32; 3],
    normal: [f32; 3],
    has_transmission: bool,
) -> (f64, f64) {
    let axis = measure.bcone.axis;
    let theta_o = f64::from(measure.bcone.theta_o);
    let theta_e = f64::from(measure.bcone.theta_e);
    let view = if is_distant {
        let toward = scale(axis, -1.0);
        let reach = (1.0, 1.0);
        View::new(
            toward,
            axis,
            normal,
            has_transmission,
            theta_o + theta_e,
            reach,
        )
    } else {
        let Bounds { min, max } = measure.bbox;
        let above = (0..8).any(|corner| {
            let corner: [f32; 3] = std::array::from_fn(|axis| [min, max][corner >> axis & 1][axis]);
            dot(normal, subtract(corner, point)) > 0.0
        });
        if !has_transmission && !above {
            return (0.0, 0.0);
        }
        let centre = scale(add(min, max), 0.5);
        let radius = distance_between(max, centre);
        let distance = distance_between(centre, point);
        let spread = if distance > radius {
            (radius / distance).asin()
        } else {
            std::f64::consts::PI
        };
        let clamped = distance.max(0.5 * radius);
        let toward = subtract(centre, point);
        let reach = (clamped, clamped);
        View::new(toward, axis, normal, has_transmission, spread, reach)
    };
    view.bounds(theta_o, theta_e, f64::from(measure.energy))
}

/// The share of each candidate: the mean of its shares of the upper and of the
/// lower bounds. With no lower bound at all, the candidates that can give light
/// share that half equally.
fn shares(bounds: &[(f64, f64)]) -> Vec<f64> {
    let upper: f64 = bounds.iter().map(|bound| bound.0).sum();
    let lower: f64 = bounds.iter().map(|bound| bound.1).sum();
    let lit = bounds.iter().filter(|bound| bound.0 > 0.0).count() as f64;
    let share = |&(own_upper, own_lower): &(f64, f64)| {
        if own_upper == 0.0 {
            0.0
        } else if lower > 0.0 {
            0.5 * (own_upper / upper + own_lower / lower)
        } else {
            0.5 * (own_upper / upper + 1.0 / lit)
        }
    };
    bounds.iter().map(share).collect()
}

/// The selection density of every emitter, by a walk over the whole tree that
/// takes each importance from the lamp or cluster itself.
fn walked_densities(
    tree: &LightTree,
    lights: &[LightRecord],
    point: [f32; 3],
    normal: [f32; 3],
    has_transmission: bool,
) -> Vec<f64> {
    let emitter_bounds = |emitter: usize| {
        let light = &lights[tree.emitters[emitter].light_index];
        lamp_bounds(light, point, normal, has_transmission)
    };
    let node_bounds = |index: usize| {
        let node = &tree.nodes[index];
        let is_distant = matches!(node.kind, TreeNodeKind::Distant { .. });
        match node.emitter_range() {
            Some((_, 0)) => (0.0, 0.0),
            Some((first, 1)) => emitter_bounds(first),
            _ => cluster_bounds(&node.measure, is_distant, point, normal, has_transmission),
        }
    };
    let mut densities = vec![0.0; tree.emitters.len()];
    let mut open = vec![(tree.root.expect("a root"), 1.0)];
    while let Some((index, reached)) = open.pop() {
        match tree.nodes[index].kind {
            TreeNodeKind::Inner { left, right } => {
                let split = shares(&[node_bounds(left), node_bounds(right)]);
                open.push((left, reached * split[0]));
                open.push((right, reached * split[1]));
            }
            TreeNodeKind::Leaf { first, count } | TreeNodeKind::Distant { first, count } => {
                let members: Vec<_> = (first..first + count).map(emitter_bounds).collect();
                for (offset, share) in shares(&members).into_iter().enumerate() {
                    densities[first + offset] = reached * share;
                }
            }
        }
    }
    densities
}

fn assert_bounds(actual: (f32, f32), expected: (f64, f64), scale: f64, label: &str) {
    for (actual, expected) in [(actual.0, expected.0), (actual.1, expected.1)] {
        assert!(
            (f64::from(actual) - expected).abs() <= 1e-3 * scale,
            "{label}: {actual} against {expected}"
        );
    }
}

#[test]
fn the_importance_follows_the_angles_of_the_paper() {
    let mut rng = Random::new(0xA11CE);
    let mut lit = [0_u32; 2];
    for case in 0..4000 {
        let toward = random_unit(&mut rng);
        // Half of the clusters are narrow and face the point, so that they have
        // a lower bound.
        let is_facing = case % 2 == 0;
        let mut near_or_any = |direction: [f32; 3]| {
            let any = random_unit(&mut rng);
            if is_facing {
                normalize_or(add(direction, scale(any, 0.6)), any)
            } else {
                any
            }
        };
        let normal = near_or_any(toward);
        let axis = near_or_any(scale(toward, -1.0));
        let has_transmission = case % 3 == 0;
        // Every fifth cluster holds the point, so it covers every direction.
        let spread = if case % 5 == 0 {
            PI
        } else {
            random_between(&mut rng, 0.0, if is_facing { 0.6 } else { 1.2 })
        };
        let theta_o = random_between(&mut rng, 0.0, if case % 4 == 3 { PI } else { 0.3 });
        // No lamp spreads its light past a right angle. A wider cone shows that
        // the lower bound still asks for angles below one.
        let widest = if case % 7 == 0 { 3.0 } else { 0.5 * PI };
        let theta_e = random_between(&mut rng, 0.2, widest);
        let near = random_between(&mut rng, 0.3, 2.0);
        let far = near * 1.3;
        let energy = random_between(&mut rng, 0.5, 9.0);
        let view = View::new(
            toward,
            axis,
            normal,
            has_transmission,
            f64::from(spread),
            (f64::from(near), f64::from(far)),
        );
        let (wide_o, wide_e) = (f64::from(theta_o), f64::from(theta_e));
        if view.is_at_a_jump(wide_o, wide_e) {
            continue;
        }
        let expected = view.bounds(wide_o, wide_e, f64::from(energy));
        lit[0] += u32::from(expected.0 > 0.0);
        lit[1] += u32::from(expected.1 > 0.0);
        let cone = OrientationBounds {
            axis,
            theta_o,
            theta_e,
        };
        let actual = light_tree_importance(
            normal,
            has_transmission,
            toward,
            spread.cos(),
            cone,
            far,
            near,
            energy,
        );
        let scale = f64::from(energy) / f64::from(near).powi(2);
        assert_bounds(actual, expected, scale, &format!("case {case}, {view:?}"));
    }
    assert!(lit[0] > 1000 && lit[1] > 500, "too few lit cases: {lit:?}");
}

/// Lamps of every kind and size around the origin.
fn random_lamp(rng: &mut Random, kind: LightKind) -> LightRecord {
    let position = random_point(rng, 3.0);
    let watts = random_between(rng, 5.0, 90.0);
    let mut light = match kind {
        LightKind::Point => point_light(position, watts, [1.0; 3]),
        LightKind::Spot => {
            let target = random_point(rng, 1.0);
            let angle = random_between(rng, 30.0, 170.0);
            let blend = random_between(rng, 0.1, 0.9);
            spot_light(position, target, angle, blend, watts)
        }
        LightKind::Area => {
            let size = [(); 2].map(|()| random_between(rng, 0.2, 2.5));
            let normal = subtract(random_point(rng, 1.0), position);
            area_light(position, normal, size, watts)
        }
        LightKind::Sun => sun_light(random_unit(rng), watts),
    };
    if matches!(kind, LightKind::Point | LightKind::Spot) && rng.uniform() > 0.3 {
        light.radius = random_between(rng, 0.1, 2.5);
        light.extent = Extent::Sphere;
    }
    light.color = [0.9, 0.4, 0.2];
    light
}

#[test]
fn every_lamp_has_the_importance_of_its_own_geometry() {
    let mut rng = Random::new(0xB0B);
    for kind in [
        LightKind::Point,
        LightKind::Spot,
        LightKind::Area,
        LightKind::Sun,
    ] {
        let mut lit = 0;
        for case in 0..600 {
            let lights = [random_lamp(&mut rng, kind)];
            let tree = LightTree::build(&lights);
            let point = random_point(&mut rng, 1.5);
            let normal = random_unit(&mut rng);
            let has_transmission = case % 3 == 0;
            let expected = lamp_bounds(&lights[0], point, normal, has_transmission);
            let actual = tree.emitter_importance(&lights, 0, point, normal, has_transmission);
            let label = format!("{kind:?} {case}");
            let light = &lights[0];
            let emitter = &tree.emitters[0];
            // The cone follows the light, which a sun sends away from itself. A
            // point lamp sends it everywhere and needs no axis.
            let travel = match kind {
                LightKind::Point => emitter.axis,
                LightKind::Sun => scale(light.direction, -1.0),
                LightKind::Spot | LightKind::Area => light.direction,
            };
            assert!(angle_between(emitter.axis, travel) < 1e-3, "{label}");
            // A rectangle reaches half of both sides past its centre.
            if kind == LightKind::Area {
                let (width, height) = light.area_sides();
                for axis in 0..3 {
                    let half = 0.5 * (width[axis].abs() + height[axis].abs());
                    let centre = light.position[axis];
                    assert!((emitter.bbox.max[axis] - centre - half).abs() < 1e-5);
                    assert!((centre - emitter.bbox.min[axis] - half).abs() < 1e-5);
                }
            }
            assert_bounds(actual, expected, expected.0.max(0.1), &label);
            lit += u32::from(expected.0 > 0.0);
        }
        assert!(lit > 100, "only {lit} lit {kind:?} cases");
    }
}

/// Every kind of lamp, on a grid that puts many centres on equal coordinates.
fn mixed_rig() -> Vec<LightRecord> {
    let mut lights = Vec::new();
    for i in 0..30_u32 {
        let position = [
            ((i * 7) % 11) as f32 * 0.5 - 2.5,
            1.0 + ((i * 5) % 7) as f32 * 0.25,
            ((i * 3) % 13) as f32 * 0.5 - 3.0,
        ];
        let watts = (10 + (i * 37) % 50) as f32;
        let odd = i % 2 == 1;
        let mut light = match i % 3 {
            0 => point_light(position, watts, [1.0; 3]),
            1 => {
                let angle = if odd { 60.0 } else { 40.0 };
                spot_light(position, [0.25, 0.5, -0.75], angle, 0.3, watts)
            }
            // A lamp that faces along x has its width along z.
            _ => {
                let normal = if odd {
                    [1.0, 0.0, 0.0]
                } else {
                    [0.0, -1.0, 0.0]
                };
                area_light(position, normal, [0.5, 0.25], watts)
            }
        };
        light.radius = match i % 3 {
            0 if odd => 0.125,
            1 => 0.0625,
            _ => 0.0,
        };
        lights.push(light);
    }
    lights
}

/// Lamps with no size on three straight rails, so that a group on one rail has
/// a length but no area.
fn rail_rig() -> Vec<LightRecord> {
    (0..21_u32)
        .map(|i| {
            let rail = i % 3;
            let position = [
                ((i * 5) % 13) as f32 * 0.5 - 3.0,
                if rail == 1 { 2.75 } else { 2.5 },
                1.5 * rail as f32,
            ];
            point_light(position, (20 + (i * 37) % 50) as f32, [1.0; 3])
        })
        .collect()
}

/// Lamps with no size on one wall of constant x.
fn wall_rig(count: u32) -> Vec<LightRecord> {
    (0..count)
        .map(|i| {
            let position = [1.5, ((i * 3) % 7) as f32 * 0.5, ((i * 5) % 9) as f32 * 0.5];
            point_light(position, (20 + (i * 37) % 50) as f32, [1.0; 3])
        })
        .collect()
}

/// The tree as text: a pair of brackets for an inner node and the light indices
/// for a leaf.
fn topology(tree: &LightTree, index: usize) -> String {
    match tree.nodes[index].kind {
        TreeNodeKind::Inner { left, right } => {
            format!("({} {})", topology(tree, left), topology(tree, right))
        }
        TreeNodeKind::Leaf { first, count } | TreeNodeKind::Distant { first, count } => tree
            .emitters[first..first + count]
            .iter()
            .map(|emitter| emitter.light_index.to_string())
            .collect::<Vec<_>>()
            .join(","),
    }
}

#[test]
fn the_tree_splits_lamps_as_cycles_does() {
    // The expected trees come from `should_split` and `merge` of Cycles'
    // `scene/light_tree.cpp`, compiled with libc++ for the same lamps.
    let line = |count: u32| {
        (0..count)
            .map(|i| {
                let step = ((i * 5) % count) as f32;
                let watts = (20 + (i * 37) % 50) as f32;
                point_light([step * step * 0.125, 1.0, 0.25], watts, [1.0; 3])
            })
            .collect::<Vec<_>>()
    };
    let two_places = (0..9_u8)
        .map(|i| point_light([1.5, 0.5, if i < 5 { 0.0 } else { 2.0 }], 20.0, [1.0; 3]))
        .collect();
    for (name, lights, expected) in [
        (
            "mixed",
            mixed_rig(),
            "(((((0 13) (22 5)) (27 (19 10))) (((26 18) 9) (1,23 (14 6)))) \
             ((((11 16) 8) (2,24 ((7 21) 29))) ((15 (28 20)) ((12 4) (3,25 17)))))",
        ),
        (
            "rails",
            rail_rig(),
            "((((0 3) (6 9)) (((13 16) (19 1)) (8 (11 14)))) \
             (((12 (15 18)) (4 (7 10))) ((17 20) (2 5))))",
        ),
        // Cycles compares no cost for lamps in one plane of constant x: it only
        // halves a run of more than eight.
        ("wall of eight", wall_rig(8), "0,1,2,3,4,5,6,7"),
        ("wall of nine", wall_rig(9), "(0,1,2,3 4,5,6,7,8)"),
        // Neither the whole run nor its two places have an area, so no split
        // costs less than the run, and it is halved too.
        ("two places", two_places, "(0,1,2,3 4,5,6,7,8)"),
        (
            "wall of nineteen",
            wall_rig(19),
            "((0,1,2,3 4,5,6,7,8) (9,10,11,12,13 14,15,16,17,18))",
        ),
        (
            "line",
            line(14),
            "((((((0 3) 6) 9) (12 1)) (4 (7 10))) (((13 2) 5) (8 11)))",
        ),
    ] {
        let tree = LightTree::build(&lights);
        // The root holds the local lamps on its left.
        let TreeNodeKind::Inner { left, .. } = tree.nodes[0].kind else {
            panic!("the root of {name} is a leaf");
        };
        assert_eq!(topology(&tree, left), expected, "{name}");
    }
}

/// Equal lamps in a regular grid give splits of one cost, so the last bit of a
/// box decides. The splits compare the boxes as Cycles rounds them. With the
/// boxes that hold the whole lamps, the tree is "((0 1) (2,4 3,5))".
#[test]
fn a_grid_of_spheres_splits_by_the_boxes_of_cycles() {
    let row = |z: f32| {
        [0.3, 0.8].map(|x| LightRecord {
            position: [x, 2.4, z],
            ..sphere_light(0.05)
        })
    };
    let tree = LightTree::build(&[0.3, 0.8, 1.3].map(row).concat());
    let TreeNodeKind::Inner { left, .. } = tree.nodes[0].kind else {
        panic!("the root is a leaf");
    };
    assert_eq!(topology(&tree, left), "((0,2 1,3) (4 5))");
}

/// Every node holds the whole of its lamps, at each level and also where a scene
/// has no sun or nothing but suns.
#[test]
fn every_node_holds_the_whole_of_its_lamps() {
    fn held(tree: &LightTree, index: usize) -> Bounds {
        let mut bounds = Bounds::EMPTY;
        match tree.nodes[index].kind {
            TreeNodeKind::Inner { left, right } => {
                bounds.grow(&held(tree, left));
                bounds.grow(&held(tree, right));
            }
            TreeNodeKind::Leaf { first, count } | TreeNodeKind::Distant { first, count } => {
                for emitter in &tree.emitters[first..first + count] {
                    // Only the spheres have a place in this rig.
                    if emitter.centroid != [0.0; 3] {
                        let sphere = Bounds::holding(emitter.centroid, [0.05; 3]);
                        assert_eq!(emitter.bbox, sphere);
                        for axis in 0..3 {
                            bounds.min[axis] = bounds.min[axis].min(sphere.min[axis]);
                            bounds.max[axis] = bounds.max[axis].max(sphere.max[axis]);
                        }
                    }
                }
            }
        }
        assert_eq!(tree.nodes[index].measure.bbox, bounds, "node {index}");
        bounds
    }
    let spheres: Vec<_> = (0..20_u8)
        .map(|index| LightRecord {
            position: [0.3, 1.7, -0.9].map(|step| step * f32::from(index + 1)),
            ..sphere_light(0.05)
        })
        .collect();
    let suns = vec![sun_light([0.0, 1.0, 0.0], 3.0)];
    for lights in [spheres.clone(), [spheres, suns.clone()].concat(), suns] {
        held(&LightTree::build(&lights), 0);
    }
}

/// Emitters at the given coordinates along z, numbered in order.
fn emitters_along_z(coordinates: impl Iterator<Item = f32>) -> Vec<BuildEmitter> {
    coordinates
        .enumerate()
        .map(|(index, z)| {
            let light = point_light([0.0, 0.0, z], 1.0, [1.0; 3]);
            build_emitter(index, &light).expect("an emitter")
        })
        .collect()
}

#[test]
fn the_split_puts_the_nearer_emitters_first() {
    let mut rng = Random::new(0xD1CE);
    for case in 0..2000 {
        let count = 1 + (rng.next_u32() % 40) as usize;
        let middle = (rng.next_u32() as usize) % count;
        // Few distinct coordinates give many ties.
        let distinct = 1 + rng.next_u32() % 30;
        let coordinates: Vec<f32> = (0..count)
            .map(|_| (rng.next_u32() % distinct) as f32)
            .collect();
        // The emitters outside the run keep their places.
        let around = [-1.0, 99.0];
        let all = [&around[..], &coordinates, &around].concat();
        let mut emitters = emitters_along_z(all.into_iter());
        libcxx_nth_element(&mut emitters, 2, 2 + middle, 2 + count, 2);
        let after: Vec<f32> = emitters.iter().map(|emitter| emitter.centroid[2]).collect();
        assert_eq!(
            [&after[..2], &after[2 + count..]].concat(),
            [around, around].concat()
        );
        let run = &after[2..2 + count];
        let mut sorted = coordinates;
        sorted.sort_by(f32::total_cmp);
        assert_eq!(run[middle], sorted[middle], "case {case}");
        assert!(run[..middle].iter().all(|&value| value <= run[middle]));
        assert!(run[middle..].iter().all(|&value| value >= run[middle]));
        let mut seen: Vec<usize> = emitters.iter().map(|emitter| emitter.light_index).collect();
        seen.sort_unstable();
        assert!(
            seen.into_iter().eq(0..count + 4),
            "case {case} loses an emitter"
        );
    }
}

#[test]
fn the_split_orders_ties_as_libcxx_does() {
    // Each digit is one emitter's coordinate. The expected order comes from
    // `std::nth_element` of libc++ 18 for the same digits.
    let cases: [(&str, usize, &[usize]); 28] = [
        ("21", 0, &[1, 0]),
        ("12", 1, &[0, 1]),
        ("211", 1, &[1, 2, 0]),
        ("121", 1, &[0, 2, 1]),
        ("112", 0, &[0, 1, 2]),
        ("321", 1, &[2, 1, 0]),
        ("221", 1, &[2, 0, 1]),
        ("231", 2, &[2, 0, 1]),
        ("3132213", 3, &[1, 5, 3, 4, 2, 0, 6]),
        ("55555555", 4, &[0, 1, 2, 3, 4, 5, 6, 7]),
        ("555555556", 3, &[0, 1, 2, 3, 4, 5, 6, 7, 8]),
        ("1111111121", 4, &[0, 1, 2, 3, 4, 5, 6, 7, 9, 8]),
        ("1123456789", 1, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
        ("1234567890", 5, &[9, 0, 1, 2, 3, 4, 5, 7, 8, 6]),
        ("0123456789", 7, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
        ("0123456789", 2, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
        // The pivot already parts this one, but only its far side is sorted.
        ("031256789", 1, &[0, 2, 3, 1, 4, 5, 6, 7, 8]),
        ("9876543210", 4, &[9, 8, 7, 6, 5, 4, 3, 2, 1, 0]),
        (
            "1213141516171",
            3,
            &[0, 12, 2, 10, 4, 8, 6, 7, 5, 9, 3, 11, 1],
        ),
        ("1191181711", 8, &[0, 1, 8, 3, 4, 9, 6, 7, 5, 2]),
        ("22031010", 5, &[7, 5, 2, 4, 6, 1, 0, 3]),
        ("101000011", 2, &[4, 1, 6, 3, 5, 0, 2, 7, 8]),
        ("100022100000", 3, &[11, 1, 2, 3, 10, 9, 8, 7, 0, 5, 4, 6]),
        (
            "22453832364056",
            2,
            &[11, 1, 0, 7, 4, 8, 6, 2, 5, 9, 10, 3, 12, 13],
        ),
        (
            "12022440420222321331",
            1,
            &[
                10, 7, 2, 0, 4, 5, 6, 1, 8, 9, 3, 11, 12, 13, 14, 15, 16, 17, 18, 19,
            ],
        ),
        (
            "40560865690702931375858471",
            18,
            &[
                25, 1, 16, 12, 4, 10, 13, 0, 23, 17, 15, 7, 19, 21, 2, 3, 8, 6, 18, 11, 24, 5, 22,
                14, 9, 20,
            ],
        ),
        (
            "2110100122101122012110020221102002",
            25,
            &[
                17, 1, 2, 3, 4, 5, 6, 7, 32, 31, 10, 11, 12, 13, 29, 28, 16, 27, 24, 19, 20, 21,
                22, 23, 18, 25, 26, 0, 15, 14, 30, 9, 8, 33,
            ],
        ),
        (
            "0395476200753292612652064279287757447621",
            24,
            &[
                0, 22, 9, 8, 39, 1, 38, 7, 35, 34, 28, 25, 12, 13, 24, 15, 21, 17, 18, 4, 20, 11,
                3, 32, 6, 23, 37, 19, 16, 30, 29, 31, 10, 33, 2, 27, 36, 26, 14, 5,
            ],
        ),
    ];
    for (digits, nth, expected) in cases {
        let coordinates = digits.bytes().map(|digit| f32::from(digit - b'0'));
        let mut emitters = emitters_along_z(coordinates);
        let count = emitters.len();
        libcxx_nth_element(&mut emitters, 0, nth, count, 2);
        let order: Vec<usize> = emitters.iter().map(|emitter| emitter.light_index).collect();
        assert_eq!(order, expected, "{digits} at {nth}");
    }
}

/// Every lamp of the mixed rig, three suns and the lamps around one centre.
fn full_rig() -> Vec<LightRecord> {
    let mut lights = mixed_rig();
    lights.extend([
        sun_light([0.3, 0.9, 0.2], 4.0),
        sun_light([-0.5, 0.6, 0.4], 2.5),
        sun_light([0.1, -0.8, 0.7], 3.0),
    ]);
    lights.extend(nested_rig());
    lights
}

/// Lamps on one centre, so that the tree never splits them. The spheres hold
/// the points near the centre and then have no lower bound; the first and the
/// fourth lamp face away from the points above the centre.
fn nested_rig() -> Vec<LightRecord> {
    let centre = [0.25, 0.5, -0.5];
    [0.0, 2.0, 3.0, 0.0, 4.5]
        .iter()
        .enumerate()
        .map(|(index, &radius)| {
            let watts = 20.0 + 7.0 * index as f32;
            if radius == 0.0 {
                return spot_light(centre, [0.25, -1.0, -0.5], 50.0, 0.4, watts);
            }
            LightRecord {
                radius,
                extent: Extent::Sphere,
                ..point_light(centre, watts, [1.0; 3])
            }
        })
        .collect()
}

#[test]
fn every_node_bounds_its_emitters() {
    let lights = full_rig();
    let tree = LightTree::build(&lights);
    // The emitters below each node, from the emitters' own bit trails.
    for (index, node) in tree.nodes.iter().enumerate() {
        let mut open = vec![index];
        let mut members = Vec::new();
        while let Some(index) = open.pop() {
            match tree.nodes[index].kind {
                TreeNodeKind::Inner { left, right } => open.extend([left, right]),
                _ => {
                    let (first, count) = tree.nodes[index].emitter_range().expect("a leaf");
                    members.extend(&tree.emitters[first..first + count]);
                    for emitter in &tree.emitters[first..first + count] {
                        assert_eq!(emitter.bit_trail, tree.nodes[index].bit_trail);
                    }
                }
            }
        }
        assert_eq!(node.is_leaf(), node.emitter_range().is_some());
        assert!(!members.is_empty(), "node {index} is empty");
        let mut bbox = Bounds::EMPTY;
        let mut energy = 0.0;
        for member in &members {
            bbox.grow(&member.bbox);
            energy += member.energy;
            // The member's cone, widened by the slack of each merge, lies in
            // the node's cone.
            let cone = node.measure.bcone;
            let reach = angle_between(member.axis, cone.axis) + f64::from(member.theta_o);
            assert!(
                reach.min(f64::from(PI)) <= f64::from(cone.theta_o) + 5e-3,
                "node {index} loses light {}",
                member.light_index
            );
            assert!(member.theta_e <= cone.theta_e);
        }
        assert_eq!(node.measure.bbox, bbox, "node {index}");
        assert!((node.measure.energy - energy).abs() <= 1e-5 * energy);
    }
}

#[test]
fn every_cluster_has_the_importance_of_its_box_and_its_cone() {
    let lights = full_rig();
    let mut tree = LightTree::build(&lights);
    // Suns as wide as Cycles allows them, so that their cones have both angles.
    let wide_suns = LightTreeNode {
        measure: LightTreeMeasure {
            bcone: OrientationBounds {
                axis: normalize_or([0.3, -0.8, 0.4], [0.0; 3]),
                theta_o: 0.5,
                theta_e: 0.2,
            },
            ..tree.nodes[0].measure
        },
        ..tree.nodes.last().expect("the distant node").clone()
    };
    tree.nodes.push(wide_suns);
    let mut rng = Random::new(0xF00D);
    for case in 0..24 {
        let point = random_point(&mut rng, 3.0);
        let normal = random_unit(&mut rng);
        let has_transmission = case % 3 == 0;
        for (index, node) in tree.nodes.iter().enumerate() {
            let is_distant = matches!(node.kind, TreeNodeKind::Distant { .. });
            let expected =
                cluster_bounds(&node.measure, is_distant, point, normal, has_transmission);
            let actual = tree.node_importance(&lights, index, point, normal, has_transmission);
            let label = format!("case {case}, node {index}, {node:?}");
            assert_bounds(actual, expected, expected.0.max(0.1), &label);
        }
    }
}

#[test]
fn the_edges_of_a_bound_belong_to_the_dark_side() {
    // Each of these gives exactly nothing at the edge itself. A cluster or a
    // lamp just below the surface reaches the light that its bounding sphere or
    // cone would allow, so only the edge test can reject it.
    let up = [0.0, 1.0, 0.0];
    let mut tree = LightTree::build(&wall_rig(9));
    tree.nodes[1].measure.bbox = Bounds {
        min: [-2.0, -1.0, -2.0],
        max: [2.0, 0.0, 2.0],
    };
    let cluster = |point| tree.node_importance(&[], 1, point, up, false);
    assert_eq!(cluster([1.0, 0.0, 0.0]), (0.0, 0.0));
    assert!(cluster([1.0, -1e-3, 0.0]).0 > 0.0);
    // The centre of a cluster has no direction to it, and the distance stops at
    // half of the radius, which is three here.
    let energy = tree.nodes[1].measure.energy;
    let (upper, lower) = cluster([0.0, -0.5, 0.0]);
    assert!((upper - energy / 2.0625).abs() < 1e-4 * energy, "{upper}");
    assert_eq!(lower, 0.0);

    // A wide upright lamp. The test doubles its height, so its edge touches the
    // surface when the centre lies one height below.
    let lamp = [area_light(
        [1.0, -1.0, 0.0],
        [-1.0, 0.0, 0.0],
        [10.0, 1.0],
        40.0,
    )];
    let tree = LightTree::build(&lamp);
    let bounds = |point| tree.emitter_importance(&lamp, 0, point, up, false);
    assert_eq!(bounds([0.0; 3]), (0.0, 0.0));
    assert!(bounds([0.0, -1e-3, 0.0]).0 > 0.0);
    // A point in the lamp's own plane sees its edge.
    assert_eq!(bounds([1.0, -4.0, 0.0]), (0.0, 0.0));
    assert!(bounds([0.999, -4.0, 0.0]).0 > 0.0);

    // A direction exactly on the edge of the emission cone.
    let theta_e = 0.75_f32;
    let importance = |theta_e: f32| {
        let cone = OrientationBounds {
            axis: [0.75_f32.sin(), 0.75_f32.cos(), 0.0],
            theta_o: 0.0,
            theta_e,
        };
        light_tree_importance(
            [0.0, -1.0, 0.0],
            false,
            [0.0, -1.0, 0.0],
            1.0,
            cone,
            1.0,
            1.0,
            1.0,
        )
    };
    assert_eq!(importance(theta_e), (0.0, 0.0));
    assert!(importance(theta_e + 1e-3).0 > 0.7);

    // Straight behind a cluster, the light must turn past the member axes and
    // the emission cone together. When the two angles fill half a turn exactly,
    // that direction is the edge. When they fill more, some member lights it.
    let behind = |theta_o: f32, theta_e: f32| {
        let down = [0.0, -1.0, 0.0];
        let cone = OrientationBounds {
            axis: down,
            theta_o,
            theta_e,
        };
        light_tree_importance(down, false, down, 1.0, cone, 1.0, 1.0, 1.0).0
    };
    assert_eq!(behind(0.75 * PI, 0.25 * PI), 0.0);
    // The nearest member axis is half a turn less 2.2 away from the point.
    let expected = (PI - 2.2).cos();
    assert!((behind(2.2, 1.3) - expected).abs() < 1e-5);
}

#[test]
fn one_half_of_the_random_number_selects_by_each_bound() {
    // The numbers up to one half select by the lower bounds, and the numbers
    // above it by the upper bounds. Each half runs over the whole leaf: its low
    // end selects the last lamp that can give light and its high end the first.
    let lights = wall_rig(8);
    let tree = LightTree::build(&lights);
    let select = |rand: f32| {
        let mut rand = rand;
        let (point, normal) = ([0.2, 1.0, 1.5], [1.0, 0.0, 0.0]);
        tree.cluster_select_emitter(&lights, 0, 8, &mut rand, point, normal, false)
            .expect("a lamp")
            .0
    };
    let ends = [0.0, 0.5, 0.500_001, 1.0].map(select);
    assert_eq!(ends, [7, 0, 7, 0]);
}

#[test]
fn the_tree_selects_with_the_density_of_a_full_walk() {
    // The widest leaves come from the wall, whose lamps the tree keeps together.
    let rigs = [full_rig(), nested_rig(), wall_rig(8), rail_rig()];
    let mut rng = Random::new(0xC0DE);
    for (rig, lights) in rigs.iter().enumerate() {
        let tree = LightTree::build(lights);
        for case in 0..12 {
            let point = random_point(&mut rng, 1.0);
            let normal = random_unit(&mut rng);
            let has_transmission = case % 3 == 0;
            let label = format!("rig {rig}, case {case}");
            let expected = walked_densities(&tree, lights, point, normal, has_transmission);
            let reached: f64 = expected.iter().sum();
            assert!(reached <= 1.0 + 1e-9, "{label}: the walk reaches {reached}");
            for (emitter, &density) in expected.iter().enumerate() {
                let actual = tree.pdf(lights, point, normal, has_transmission, emitter);
                assert!(
                    (f64::from(actual) - density).abs() <= 2e-3,
                    "{label}, emitter {emitter}: {actual} against {density}"
                );
            }
            // Evenly spaced random numbers select each emitter as often as its
            // density says, up to the ends of the intervals that select it.
            const STEPS: u32 = 2400;
            let mut counts = vec![0_u32; expected.len()];
            for step in 0..STEPS {
                let u = (step as f32 + 0.5) / STEPS as f32;
                let Some(sample) = tree.sample(lights, point, normal, has_transmission, u) else {
                    continue;
                };
                let emitter = sample.emitter_index;
                counts[emitter] += 1;
                assert_eq!(sample.light_index, tree.emitters[emitter].light_index);
                assert!(
                    (f64::from(sample.pdf_selection) - expected[emitter]).abs() <= 2e-3,
                    "{label}, emitter {emitter}: {} against {}",
                    sample.pdf_selection,
                    expected[emitter]
                );
            }
            for (emitter, &density) in expected.iter().enumerate() {
                let share = f64::from(counts[emitter]) / f64::from(STEPS);
                assert!(
                    (share - density).abs() <= 0.01,
                    "{label}, emitter {emitter}: selected {share} against {density}"
                );
            }
        }
    }
}

#[test]
fn a_merged_cone_is_the_narrowest_that_holds_both() {
    let mut rng = Random::new(0x0C0E);
    let half_turn = f64::from(PI);
    let mut grown = 0;
    for case in 0..500 {
        let mut cone = |widest: f32| OrientationBounds {
            axis: random_unit(&mut rng),
            theta_o: random_between(&mut rng, 0.0, widest),
            theta_e: random_between(&mut rng, 0.1, 1.5),
        };
        let (first, second) = (cone(2.5), cone(1.0));
        let merged = merge_orientation(first, second);
        let apart = angle_between(first.axis, second.axis);
        // In the plane of both axes the two cones cover one span: from the far
        // edge of one to the far edge of the other.
        let (a, b) = (f64::from(first.theta_o), f64::from(second.theta_o));
        let span = (0.5 * (apart + a + b)).max(a).max(b).min(half_turn);
        assert!(
            (f64::from(merged.theta_o) - span).abs() < 1e-3,
            "case {case}: {merged:?} against {span}"
        );
        for member in [first, second] {
            let reach = angle_between(member.axis, merged.axis) + f64::from(member.theta_o);
            assert!(
                reach.min(half_turn) <= f64::from(merged.theta_o) + 1e-3,
                "case {case}: {merged:?} loses {member:?}"
            );
            assert!(member.theta_e <= merged.theta_e);
        }
        assert!(merged.theta_e == first.theta_e || merged.theta_e == second.theta_e);
        assert!((length(merged.axis) - 1.0).abs() < 1e-5);
        // The order of the cones does not matter.
        let swapped = merge_orientation(second, first);
        assert!((swapped.theta_o - merged.theta_o).abs() < 1e-5);
        assert!(angle_between(swapped.axis, merged.axis) < 2e-3);
        grown += u32::from(span > a.max(b) + 1e-3 && span < half_turn);
    }
    assert!(grown > 200, "only {grown} cones grew");
}

#[test]
fn a_cone_that_sticks_out_by_rounding_alone_does_not_grow_the_other() {
    let up = [0.0, 1.0, 0.0];
    let tilted = |angle: f32| [angle.sin(), angle.cos(), 0.0];
    let cone = |axis: [f32; 3], theta_o: f32| OrientationBounds {
        axis,
        theta_o,
        theta_e: 0.5,
    };
    // Cycles allows 5e-4 radians: 3e-4 past the edge keeps the wider cone as
    // it is, and 9e-4 past it grows the cone.
    let wide = cone(up, 0.6);
    assert_eq!(merge_orientation(wide, cone(tilted(0.4003), 0.2)), wide);
    assert_eq!(merge_orientation(cone(tilted(0.4003), 0.2), wide), wide);
    assert!(merge_orientation(wide, cone(tilted(0.4009), 0.2)).theta_o > 0.6002);
    // Of two equal cones within that slack the first one stays.
    let twin = cone(tilted(3e-4), 0.6);
    assert_eq!(merge_orientation(wide, twin), wide);
    assert_eq!(merge_orientation(twin, wide), twin);
    // Within two degrees of opposite the two axes give no reliable plane, and
    // Cycles takes an axis straight across the first cone.
    let across = merge_orientation(cone(up, 0.0), cone(tilted(PI - 0.02), 0.0));
    assert!(dot(across.axis, up).abs() < 1e-6, "{across:?}");
    // That starts past a cosine of -0.9995. At the limit itself the cone still
    // turns toward the second axis and holds both.
    let limit = [(1.0_f32 - 0.9995 * 0.9995).sqrt(), -0.9995, 0.0];
    let turned = merge_orientation(cone(up, 0.0), cone(limit, 0.0));
    assert!(angle_between(turned.axis, limit) < f64::from(turned.theta_o) + 1e-3);
    // Cones that together cover every direction give the whole sphere.
    let all = merge_orientation(cone(up, 2.4), cone(tilted(2.2), 2.0));
    assert_eq!((all.axis, all.theta_o), (up, PI));
}

#[test]
fn the_orientation_measure_is_the_integral_over_the_cone() {
    // Equation 1 of the paper: the solid angle of the normals' cone, and then
    // the solid angle past it weighted by the cosine to its edge.
    for (theta_o, theta_e) in [(0.0, 1.5), (0.4, 0.9), (1.1, 0.3), (2.2, 1.4), (PI, 0.7)] {
        let (inner, spread) = (f64::from(theta_o), f64::from(theta_e));
        let outer = (inner + spread).min(std::f64::consts::PI);
        let steps = 2000;
        let mean = |from: f64, to: f64, value: &dyn Fn(f64) -> f64| {
            let width = (to - from) / f64::from(steps);
            let middle = |step: i32| from + (f64::from(step) + 0.5) * width;
            (0..steps)
                .map(|step| value(middle(step)) * width)
                .sum::<f64>()
        };
        let cap = mean(0.0, inner, &f64::sin);
        let rim = mean(inner, outer, &|angle| (angle - inner).cos() * angle.sin());
        let expected = std::f64::consts::TAU * (cap + rim);
        let cone = OrientationBounds {
            axis: [0.0, 1.0, 0.0],
            theta_o,
            theta_e,
        };
        let actual = f64::from(cone.calculate_measure());
        assert!(
            (actual - expected).abs() < 1e-4,
            "{theta_o}, {theta_e}: {actual} against {expected}"
        );
    }
}

#[test]
fn a_cluster_costs_its_energy_times_its_area_times_its_cone() {
    let cone = OrientationBounds {
        axis: [0.0, 1.0, 0.0],
        theta_o: PI,
        theta_e: 1.0,
    };
    let cost = |max: [f32; 3]| {
        let measure = LightTreeMeasure {
            bbox: Bounds { min: [1.0; 3], max },
            bcone: cone,
            energy: 3.0,
        };
        // The whole sphere of directions measures four pi.
        measure.calculate() / (3.0 * 4.0 * PI)
    };
    // The six faces of a box of 2 by 3 by 5, and both sides of a flat one.
    assert!((cost([3.0, 4.0, 6.0]) - 62.0).abs() < 1e-3);
    assert!((cost([3.0, 1.0, 6.0]) - 20.0).abs() < 1e-3);
    // Lamps on one line have no area, so the length of the line stands for it.
    assert!((cost([1.0, 4.0, 1.0]) - 3.0).abs() < 1e-3);
    assert_eq!(LightTreeMeasure::EMPTY.calculate(), 0.0);
}

#[test]
fn a_lamp_that_only_shines_through_a_surface_can_be_selected() {
    // A window faces up from below a glass floor. The floor transmits, so the
    // point receives the lamp from behind. Cycles rejects a lamp behind the
    // surface or behind its own plane only for a surface that does not transmit.
    let lights = [area_light(
        [0.5, -2.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 1.0],
        50.0,
    )];
    let tree = LightTree::build(&lights);
    let (point, normal) = ([0.0; 3], [0.0, 1.0, 0.0]);
    assert_eq!(tree.pdf_for_light(&lights, point, normal, true, 0), 1.0);
    let sample = tree.sample(&lights, point, normal, true, 0.4);
    assert_eq!(sample.expect("the lamp").light_index, 0);
    // An opaque floor receives nothing from it.
    assert_eq!(tree.pdf_for_light(&lights, point, normal, false, 0), 0.0);
    assert_eq!(tree.sample(&lights, point, normal, false, 0.4), None);
}

#[test]
fn a_lamp_at_the_point_itself_does_not_hide_the_others() {
    // A lamp with no size gives no light to its own position, and a rectangle
    // gives none to a point in its plane. Neither may weigh on the other lamps,
    // alone in a leaf or together in a cluster with no size.
    let point = [0.3, 0.7, -0.2];
    let lights = [
        point_light(point, 50.0, [1.0; 3]),
        spot_light(point, [0.3, 0.0, -0.2], 60.0, 0.4, 70.0),
        area_light(point, [0.0, -1.0, 0.0], [1.0, 2.0], 30.0),
        point_light([1.4, 2.0, 0.5], 20.0, [1.0; 3]),
        spot_light([-0.5, 2.5, 0.0], point, 60.0, 0.4, 40.0),
    ];
    let normal = [0.0, 1.0, 0.0];
    for has_transmission in [false, true] {
        for run in [
            vec![0, 3, 4],
            vec![1, 3, 4],
            vec![2, 3, 4],
            vec![0, 1, 3, 4],
        ] {
            let items: Vec<_> = run.iter().map(|&index| (index, &lights[index])).collect();
            let tree = LightTree::build_subset(&items);
            let density =
                |index| tree.pdf_for_light(&lights, point, normal, has_transmission, index);
            for index in 0..3 {
                assert_eq!(density(index), 0.0, "light {index} of {run:?}");
            }
            let given = density(3) + density(4);
            assert!((given - 1.0).abs() < 1e-6, "{run:?}: {given}");
            assert!(density(3) > 0.0 && density(4) > 0.0, "{run:?}");
        }
    }
}

#[test]
fn a_cluster_of_tiny_lamps_keeps_the_weight_of_its_light() {
    let sphere = |position: [f32; 3]| LightRecord {
        position,
        ..sphere_light(5.9e-8)
    };
    let up = [0.0, 1.0, 0.0];
    let panel = |position: [f32; 3]| area_light(position, up, [6e-8, 6e-8], 40.0);
    let point = |position: [f32; 3]| point_light(position, 40.0, [1.0; 3]);
    // Two f32 values have more room between them here than the lamps have size:
    // on every axis, and on all but one.
    let lost = [23.28, -2.0, 28.9];
    let flat = [23.28, 0.0, 28.9];
    let far = [24.0, 0.5, 28.0];
    let side = [0.8, 0.6, 0.0];
    let left = [-1.0, 0.0, 0.0];
    let down = [0.0, -1.0, 0.0];
    for (label, at, normal, lamps) in [
        (
            "spheres",
            lost,
            up,
            [sphere(lost), sphere(lost), point(far)],
        ),
        (
            "panels",
            [23.28, -1.9, 28.9],
            down,
            [panel(lost), panel(lost), point(far)],
        ),
        (
            "flat spheres",
            [23.28, 7e-8, 28.9],
            side,
            [sphere(flat), sphere(flat), point(far)],
        ),
        (
            "points",
            [0.0; 3],
            up,
            [point([0.0; 3]), point([0.0, 1.5e-12, 0.0]), point([1.0; 3])],
        ),
        // The middle of the two rounds to the lamp at the shading point.
        (
            "neighbours",
            [3.0, 0.0, 0.0],
            left,
            [
                point([3.0, 0.0, 0.0]),
                point([2.999_999_8, 0.0, 0.0]),
                point([2.0, 1.0, 0.0]),
            ],
        ),
    ] {
        let tree = LightTree::build(&lamps);
        let mut lit = 0;
        for (index, lamp) in lamps.iter().enumerate() {
            let given = [0.1, 0.4, 0.7, 0.95].into_iter().any(|random| {
                lamp.sample(at, normal, random, 0.4, false)
                    .is_some_and(|sample| {
                        lamp.sampled_contribution_over_pi(at, normal, &sample)[0] > 0.0
                    })
            });
            lit += usize::from(given);
            let share = tree.pdf_for_light(&lamps, at, normal, false, index);
            assert!(share > 0.0 || !given, "{label}: lamp {index}");
        }
        assert!(lit >= 2, "{label}: {lit} lamps give light");
    }
}

/// A box that rounding makes smaller than its lamp could hide a part of it.
#[test]
fn the_box_of_a_lamp_holds_all_of_the_lamp() {
    let places = [-23.28, -2.0, -1e-9, 0.0, 0.3, 4.0, 1e4];
    let sizes = [0.0, 1e-12, 5.9e-8, 0.1, 3.0];
    for place in places {
        for half in sizes {
            let bounds = Bounds::holding([place; 3], [half, 0.0, half]);
            for (axis, half) in [half, 0.0, half].into_iter().enumerate() {
                let room = f64::from(place.abs() + half) * f64::from(f32::EPSILON);
                for gap in [
                    f64::from(place) - f64::from(bounds.min[axis]),
                    f64::from(bounds.max[axis]) - f64::from(place),
                ] {
                    let beyond = gap - f64::from(half);
                    let limit = if half == 0.0 { 0.0 } else { room };
                    assert!((0.0..=limit).contains(&beyond), "{half} at {place}: {gap}");
                }
            }
        }
    }
}

#[test]
fn a_lamp_has_a_weight_exactly_where_it_gives_light() {
    // A lamp that is chosen and then gives nothing would hide the others, and a
    // lamp that gives light but is never chosen would lose it. The distances run
    // from the point itself to a micrometre, where their squares are small
    // enough to divide to infinity.
    let point = [0.0; 3];
    let normal = [0.0, 1.0, 0.0];
    let down = [0.0, -1.0, 0.0];
    for distance in [0.0, 1e-22, 1e-18, 9e-13, 1e-12, 1e-9, 5e-7, 1e-6] {
        let position = [0.0, distance, 0.0];
        let sphere = |radius| LightRecord {
            radius,
            extent: Extent::Sphere,
            ..point_light(position, 1e6, [1.0; 3])
        };
        for near in [
            point_light(position, 1e6, [1.0; 3]),
            spot_light(position, add(position, down), 60.0, 0.4, 1e6),
            sphere(1e-14),
            sphere(2e-12),
            sphere(0.1),
        ] {
            let label = format!("{:?} {} at {distance}", near.kind, near.radius);
            let gives = near.sample(point, normal, 0.4, 0.6, false).is_some();
            // Two of them share a leaf cluster that has no size.
            for count in [1, 2] {
                let mut lights = vec![near.clone(); count];
                lights.push(point_light([1.4, 2.0, 0.5], 20.0, [1.0; 3]));
                let tree = LightTree::build(&lights);
                let density = |index| tree.pdf_for_light(&lights, point, normal, false, index);
                let near_share: f32 = (0..count).map(density).sum();
                let far_share = density(count);
                assert_eq!(near_share > 0.0, gives, "{label}");
                assert!((near_share + far_share - 1.0).abs() < 1e-6, "{label}");
                let (upper, lower) = tree.emitter_importance(&lights, 0, point, normal, false);
                assert!(upper.is_finite() && lower.is_finite(), "{label}");
            }
        }
        // Lamps on both sides of the point share a cluster around it.
        let around = [distance, -distance].map(|y| point_light([0.0, y, 0.0], 20.0, [1.0; 3]));
        let mut lights = around.to_vec();
        lights.push(point_light([1.4, 2.0, 0.5], 20.0, [1.0; 3]));
        let tree = LightTree::build(&lights);
        let share = tree.pdf_for_light(&lights, point, normal, false, 0);
        let gives = lights[0].sample(point, normal, 0.4, 0.6, false).is_some();
        assert_eq!(share > 0.0, gives, "a cluster around the point, {distance}");
        // A rectangle lights the point from every place but its own plane.
        let panel = area_light(position, down, [1.0, 2.0], 30.0);
        let lights = [panel, point_light([1.4, 2.0, 0.5], 20.0, [1.0; 3])];
        let tree = LightTree::build(&lights);
        let share = tree.pdf_for_light(&lights, point, normal, false, 0);
        let is_apart = length(position) > 0.0;
        assert!(share.is_finite(), "{distance}");
        assert_eq!(share > 0.0, is_apart, "{distance}");
    }
}

#[test]
fn a_small_lamp_has_the_importance_of_the_light_it_gives() {
    // With no size there is nothing to bound: both importances are the light
    // that the light model itself gives, before the division by pi.
    let point = [0.2, 0.1, -0.3];
    let normal = normalize_or([0.2, 0.9, 0.3], [0.0, 1.0, 0.0]);
    let position = [0.9, 2.2, 0.4];
    let color = [0.9, 0.4, 0.2];
    let toward = subtract(point, position);
    for mut light in [
        point_light(position, 60.0, color),
        spot_light(position, point, 50.0, 0.4, 60.0),
        area_light(position, add(toward, [0.8, 0.0, 0.3]), [1e-3, 2e-3], 60.0),
        sun_light([0.4, 0.8, -0.2], 5.0),
    ] {
        light.color = color;
        let sample = light.sample(point, normal, 0.5, 0.5, false).expect("light");
        let given = light.sampled_contribution_over_pi(point, normal, &sample);
        let expected = PI * (given[0] + given[1] + given[2]) / 3.0;
        let kind = light.kind;
        let lights = [light];
        let tree = LightTree::build(&lights);
        let (upper, lower) = tree.emitter_importance(&lights, 0, point, normal, false);
        for bound in [upper, lower] {
            assert!(
                (bound - expected).abs() < 2e-3 * expected,
                "{kind:?}: {bound} against {expected}"
            );
        }
    }
}

#[test]
fn only_a_lamp_that_can_give_light_enters_the_tree() {
    assert!(LightTree::build(&[]).is_empty());
    let rectangle = area_light([0.0, 2.0, 0.0], [0.0, -1.0, 0.0], [1.0, 1.0], 10.0);
    assert!(!LightTree::build(std::slice::from_ref(&rectangle)).is_empty());
    let changed = |change: fn(&mut LightRecord)| {
        let mut light = rectangle.clone();
        change(&mut light);
        LightTree::build(&[light])
    };
    assert!(changed(|light| light.color = [0.0; 3]).is_empty());
    assert!(changed(|light| light.watts = 0.0).is_empty());
    assert!(changed(|light| light.area[0] = 0.0).is_empty());
    assert!(changed(|light| light.area[1] = 0.0).is_empty());
    assert!(changed(|light| light.extent = Extent::Delta).is_empty());
}

#[test]
fn a_lamp_without_a_direction_faces_down() {
    // Blender's lamps point down until something turns them.
    let position = [0.5, 2.0, -0.4];
    let point = [0.3, 0.0, 0.1];
    let normal = [0.0, 1.0, 0.0];
    for mut light in [
        point_light(position, 30.0, [1.0; 3]),
        spot_light(position, [0.5, 0.0, -0.4], 80.0, 0.3, 30.0),
        area_light(position, [0.0, -1.0, 0.0], [0.5, 0.7], 30.0),
    ] {
        light.direction = [0.0, -1.0, 0.0];
        let turned = [light.clone()];
        light.direction = [0.0; 3];
        let unset = [light];
        let expected = LightTree::build(&turned);
        let tree = LightTree::build(&unset);
        assert_eq!(tree.emitters[0].axis, [0.0, -1.0, 0.0]);
        let bounds = tree.emitter_importance(&unset, 0, point, normal, false);
        assert_eq!(
            bounds,
            expected.emitter_importance(&turned, 0, point, normal, false)
        );
        assert!(bounds.0 > 0.0);
    }
}

impl LightTree {
    fn sample_light_frequency(
        &self,
        lights: &[LightRecord],
        point: [f32; 3],
        normal: [f32; 3],
        light_index: usize,
        samples: u32,
    ) -> f32 {
        let mut rng = Random::new(0x1234_5678);
        let mut count = 0_u32;
        for _ in 0..samples {
            if let Some(selected) = self.sample(lights, point, normal, false, rng.uniform())
                && selected.light_index == light_index
            {
                count += 1;
            }
        }
        count as f32 / samples as f32
    }
}
