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
