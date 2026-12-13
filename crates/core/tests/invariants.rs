//! Property tests for the invariants the core model must hold.
//!
//! Each test generates inputs that a scene, a light table or a page can hold and
//! asserts a property that the estimator, the rasteriser, the hierarchy or the
//! EXR writer promises. The case counts stay small so the workspace test run
//! stays quick.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

use proptest::prelude::*;
use tandoor_core::bake::{BakeDescription, Light, LightKind, Page, SceneRef, Settings};
use tandoor_core::bvh::{Bvh, Ray};
use tandoor_core::exr::write_radiance;
use tandoor_core::light::{
    LightSet, area_axes, clamp_indirect, effective_clamp, range_window, spot_attenuation,
};
use tandoor_core::raster::{contains_uv, rasterise};
use tandoor_core::scene::{Mesh, Scene};

fn l1(value: [f32; 3]) -> f32 {
    value[0].abs() + value[1].abs() + value[2].abs()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    #[test]
    fn spot_attenuation_stays_in_the_unit_interval(
        cos_outer in -1.0_f32..=1.0,
        smooth in 0.0_f32..=1000.0,
        cos_cone in -1.0_f32..=1.0,
    ) {
        let value = spot_attenuation(cos_cone, cos_outer, smooth);
        prop_assert!(
            (0.0..=1.0).contains(&value),
            "spot attenuation {value} lies outside [0, 1]"
        );

        if smooth > 0.0 {
            let inner_edge = cos_outer + 1.0 / smooth;
            if cos_cone >= inner_edge {
                prop_assert_eq!(value, 1.0);
            }
            if cos_cone <= cos_outer {
                prop_assert_eq!(value, 0.0);
            }
        } else {
            prop_assert!(
                value == 0.0 || value == 1.0,
                "a hard cone gives {value}, not one of the two edges"
            );
        }
    }

    #[test]
    fn spot_attenuation_is_monotone_in_the_cone(
        cos_outer in -1.0_f32..=1.0,
        smooth in 0.0_f32..=1000.0,
        first in -1.0_f32..=1.0,
        second in -1.0_f32..=1.0,
    ) {
        let (low, high) = if first <= second {
            (first, second)
        } else {
            (second, first)
        };
        let low_value = spot_attenuation(low, cos_outer, smooth);
        let high_value = spot_attenuation(high, cos_outer, smooth);
        prop_assert!(
            low_value <= high_value + 1e-6,
            "{low_value} at {low} is above {high_value} at {high}"
        );
    }

    #[test]
    fn the_range_window_is_unit_and_non_increasing(
        distance in 0.0_f32..=1_000_000.0,
        range in 0.0_f32..=1_000_000.0,
        further in 0.0_f32..=1_000_000.0,
    ) {
        let value = range_window(distance, range);
        prop_assert!(
            (0.0..=1.0).contains(&value),
            "the range window {value} lies outside [0, 1]"
        );

        if range <= 0.0 {
            prop_assert_eq!(value, 1.0);
        } else {
            if distance == 0.0 {
                prop_assert_eq!(value, 1.0);
            }
            if distance >= range {
                prop_assert_eq!(value, 0.0);
            }
            let other = if further >= distance {
                further
            } else {
                distance
            };
            prop_assert!(
                range_window(other, range) <= value + 1e-6,
                "the window grows from {distance} to {other}"
            );
        }
    }

    #[test]
    fn the_clamp_scales_the_whole_colour(
        red in -1_000_000.0_f32..=1_000_000.0,
        green in -1_000_000.0_f32..=1_000_000.0,
        blue in -1_000_000.0_f32..=1_000_000.0,
        limit in 0.0_f32..=1_000_000.0,
    ) {
        let value = [red, green, blue];
        let clamped = clamp_indirect(value, limit);
        let magnitude = l1(value);

        if limit <= 0.0 || magnitude <= limit {
            prop_assert_eq!(clamped, value);
            return Ok(());
        }

        prop_assert!(
            l1(clamped) <= limit * 1.000_01 + 1e-6,
            "the clamped magnitude {} exceeds {limit}",
            l1(clamped)
        );
        let factor = limit / magnitude;
        for channel in 0..3 {
            let expected = value[channel] * factor;
            let tolerance = 1e-4 * (1.0 + expected.abs());
            prop_assert!(
                (clamped[channel] - expected).abs() <= tolerance,
                "channel {channel} is {} against {expected}",
                clamped[channel]
            );
        }
    }
}

#[test]
fn the_effective_clamp_is_three_times_the_description_value() {
    assert_eq!(effective_clamp(0.0), 0.0, "zero disables the clamp");
    assert_eq!(effective_clamp(1.0), 3.0, "the internal Cycles scale");

    let limit = effective_clamp(1.0);
    let scaled = clamp_indirect([2.0, 1.0, 0.5], limit);
    let factor = 3.0 / 3.5;
    for (value, expected) in scaled
        .iter()
        .zip([2.0 * factor, 1.0 * factor, 0.5 * factor])
    {
        assert!(
            (value - expected).abs() <= 1e-6,
            "{value} against {expected}"
        );
    }
    assert_eq!(clamp_indirect([4.0, 1.0, 1.0], limit), [2.0, 0.5, 0.5]);
    assert_eq!(clamp_indirect([2.0, 2.0, 0.0], limit), [1.5, 1.5, 0.0]);
    assert_eq!(clamp_indirect([1.0, 1.0, 1.0], limit), [1.0, 1.0, 1.0]);
}

fn uv_triangle() -> impl Strategy<Value = [[f32; 2]; 3]> {
    (
        0.02_f32..=0.98,
        0.02_f32..=0.98,
        0.02_f32..=0.98,
        0.02_f32..=0.98,
        0.02_f32..=0.98,
        0.02_f32..=0.98,
    )
        .prop_map(|(ax, ay, bx, by, cx, cy)| [[ax, ay], [bx, by], [cx, cy]])
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    #[test]
    fn a_texel_holds_barycentrics_inside_its_triangle(
        width in 8_u32..=16,
        height in 8_u32..=16,
        uv in uv_triangle(),
    ) {
        let area = (uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1])
            - (uv[2][0] - uv[0][0]) * (uv[1][1] - uv[0][1]);
        prop_assume!(area.abs() > 1e-3);

        let scene = Scene {
            meshes: vec![Mesh {
                name: "panel".to_owned(),
                positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                normals: vec![[0.0, 0.0, 1.0]; 3],
                light_uvs: uv.to_vec(),
                material_uvs: Vec::new(),
                indices: vec![0, 1, 2],
                material: 0,
                target: true,
                blocker: false,
                casts_shadow: true,
                group: 0,
            }],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let page = Page {
            name: "test".to_owned(),
            width,
            height,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: Default::default(),
            targets: vec!["panel".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
        };
        let raster = rasterise(&scene, &page).expect("raster");
        prop_assume!(!raster.texels.is_empty());

        for texel in &raster.texels {
            let first = (texel.bary & 0xffff) as f32 / 65535.0;
            let second = (texel.bary >> 16) as f32 / 65535.0;
            let third = 1.0 - first - second;
            for weight in [third, first, second] {
                prop_assert!(
                    (-1e-3..=1.0 + 1e-3).contains(&weight),
                    "weight {weight} lies outside the triangle"
                );
            }

            let point = [
                third * uv[0][0] + first * uv[1][0] + second * uv[2][0],
                third * uv[0][1] + first * uv[1][1] + second * uv[2][1],
            ];
            // The stored barycentrics are quantized to 16 bits. A closest
            // point on an edge can reconstruct a few 1/65535 units outside;
            // allow that quantization, which is far below a real miss.
            let v0 = [uv[1][0] - uv[0][0], uv[1][1] - uv[0][1]];
            let v1 = [uv[2][0] - uv[0][0], uv[2][1] - uv[0][1]];
            let v2 = [point[0] - uv[0][0], point[1] - uv[0][1]];
            let denominator = v0[0] * v1[1] - v1[0] * v0[1];
            prop_assert!(denominator.abs() > 1e-20, "the UV triangle is degenerate");
            let l1 = (v2[0] * v1[1] - v1[0] * v2[1]) / denominator;
            let l2 = (v0[0] * v2[1] - v2[0] * v0[1]) / denominator;
            let l0 = 1.0 - l1 - l2;
            prop_assert!(
                l0 >= -1e-4 && l1 >= -1e-4 && l2 >= -1e-4,
                "the reconstructed texel point {point:?} lies outside {uv:?} (weights {l0}, {l1}, {l2})"
            );
        }

        // A texel whose centre is inside the chart must be covered. A covered
        // texel must hold the centre, one of the four sub-samples, or the
        // triangle's UV centroid. The engine's chart rule marks every
        // triangle's centroid, so the centroid case is not limited to a
        // sub-texel chart.
        let centroid = [
            (uv[0][0] + uv[1][0] + uv[2][0]) / 3.0,
            (uv[0][1] + uv[1][1] + uv[2][1]) / 3.0,
        ];
        let centroid_texel = (
            (centroid[0] * width as f32).floor() as u32,
            (centroid[1] * height as f32).floor() as u32,
        );
        for y in 0..height {
            for x in 0..width {
                let centre = [
                    (x as f32 + 0.5) / width as f32,
                    (y as f32 + 0.5) / height as f32,
                ];
                let centre_inside = contains_uv(centre, uv);
                let covered = raster.is_covered(x, y);
                prop_assert!(
                    !centre_inside || covered,
                    "the centre {centre:?} of texel ({x}, {y}) was not covered"
                );

                if covered {
                    let centroid_claim = centroid_texel == (x, y);
                    let mut sample_inside = centre_inside || centroid_claim;
                    for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                        let sample = [
                            (x as f32 + sx) / width as f32,
                            (y as f32 + sy) / height as f32,
                        ];
                        if contains_uv(sample, uv) {
                            sample_inside = true;
                            break;
                        }
                    }
                    prop_assert!(sample_inside, "texel ({x}, {y}) is covered without a sample");
                }
            }
        }
    }
}

fn bvh_point() -> impl Strategy<Value = [f32; 3]> {
    (-10.0_f32..=10.0, -10.0_f32..=10.0, -10.0_f32..=10.0).prop_map(|(x, y, z)| [x, y, z])
}

fn bvh_triangle() -> impl Strategy<Value = [[f32; 3]; 3]> {
    (bvh_point(), bvh_point(), bvh_point()).prop_map(|(a, b, c)| [a, b, c])
}

fn bvh_ray() -> impl Strategy<Value = Ray> {
    let direction = (-1.0_f32..=1.0, -1.0_f32..=1.0, -1.0_f32..=1.0);
    (bvh_point(), direction).prop_map(|(origin, (x, y, z))| Ray {
        origin,
        direction: [x, y, z],
        t_min: 1e-4,
        t_max: 1e4,
    })
}

fn cross3(first: [f32; 3], second: [f32; 3]) -> [f32; 3] {
    [
        first[1] * second[2] - first[2] * second[1],
        first[2] * second[0] - first[0] * second[2],
        first[0] * second[1] - first[1] * second[0],
    ]
}

fn dot3(first: [f32; 3], second: [f32; 3]) -> f32 {
    first[0] * second[0] + first[1] * second[1] + first[2] * second[2]
}

fn triangle_area(triangle: [[f32; 3]; 3]) -> f32 {
    let first = [
        triangle[1][0] - triangle[0][0],
        triangle[1][1] - triangle[0][1],
        triangle[1][2] - triangle[0][2],
    ];
    let second = [
        triangle[2][0] - triangle[0][0],
        triangle[2][1] - triangle[0][1],
        triangle[2][2] - triangle[0][2],
    ];
    let cross = [
        first[1] * second[2] - first[2] * second[1],
        first[2] * second[0] - first[0] * second[2],
        first[0] * second[1] - first[1] * second[0],
    ];
    (cross[0] * cross[0] + cross[1] * cross[1] + cross[2] * cross[2]).sqrt() * 0.5
}

/// The nearest accepted distance by the Moller-Trumbore test, in f64.
fn brute_force(triangles: &[[[f32; 3]; 3]], ray: &Ray) -> Option<(u32, f32)> {
    let origin = ray.origin.map(f64::from);
    let direction = ray.direction.map(f64::from);
    let mut best: Option<(u32, f32)> = None;
    for (index, triangle) in triangles.iter().enumerate() {
        let a = triangle[0].map(f64::from);
        let b = triangle[1].map(f64::from);
        let c = triangle[2].map(f64::from);
        let edge1 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let edge2 = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let p = [
            direction[1] * edge2[2] - direction[2] * edge2[1],
            direction[2] * edge2[0] - direction[0] * edge2[2],
            direction[0] * edge2[1] - direction[1] * edge2[0],
        ];
        let determinant = edge1[0] * p[0] + edge1[1] * p[1] + edge1[2] * p[2];
        if determinant.abs() < 1e-12 {
            continue;
        }
        let inverse = 1.0 / determinant;
        let offset = [origin[0] - a[0], origin[1] - a[1], origin[2] - a[2]];
        let u = (offset[0] * p[0] + offset[1] * p[1] + offset[2] * p[2]) * inverse;
        if !(0.0..=1.0).contains(&u) {
            continue;
        }
        let q = [
            offset[1] * edge1[2] - offset[2] * edge1[1],
            offset[2] * edge1[0] - offset[0] * edge1[2],
            offset[0] * edge1[1] - offset[1] * edge1[0],
        ];
        let v = (direction[0] * q[0] + direction[1] * q[1] + direction[2] * q[2]) * inverse;
        if v < 0.0 || u + v > 1.0 {
            continue;
        }
        let t = (edge2[0] * q[0] + edge2[1] * q[1] + edge2[2] * q[2]) * inverse;
        if t < f64::from(ray.t_min) || t > f64::from(ray.t_max) {
            continue;
        }
        let t = t as f32;
        if best.is_none_or(|(_, best_t)| t < best_t) {
            best = Some((index as u32, t));
        }
    }
    best
}

fn brute_t(triangles: &[[[f32; 3]; 3]], ray: &Ray, triangle: u32) -> Option<f32> {
    let nearest = brute_force(triangles, ray)?;
    if nearest.0 == triangle {
        return Some(nearest.1);
    }
    // A tie can choose a different triangle with the same distance.
    let single = [triangles[triangle as usize]];
    brute_force(&single, ray).map(|(_, t)| t)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, ..ProptestConfig::default() })]

    #[test]
    fn the_hierarchy_finds_the_brute_force_nearest_hit(
        triangles in prop::collection::vec(bvh_triangle(), 0..=24),
        ray in bvh_ray(),
    ) {
        let direction = ray.direction;
        prop_assume!(
            direction[0].abs() + direction[1].abs() + direction[2].abs() > 0.1
        );
        prop_assume!(
            triangles.iter().all(|triangle| triangle_area(*triangle) > 1e-3)
        );

        let bvh = Bvh::build(&triangles);
        let masks = vec![u32::MAX; triangles.len()];
        let hit = bvh.intersect(&triangles, &masks, &ray, u32::MAX);
        let nearest = brute_force(&triangles, &ray);

        match (hit, nearest) {
            (None, None) => {}
            (Some(hit), Some((_, expected))) => {
                let tolerance = 1e-3 * (1.0 + expected.abs());
                prop_assert!(
                    (hit.t - expected).abs() <= tolerance,
                    "the hierarchy hit at {} against {expected}",
                    hit.t
                );
                let hit_t = brute_t(&triangles, &ray, hit.triangle)
                    .expect("the hit triangle is accepted by brute force");
                prop_assert!(
                    (hit_t - expected).abs() <= tolerance,
                    "the chosen triangle is at {hit_t} against {expected}"
                );

                // The barycentrics must name the point that the ray reaches.
                let triangle = triangles[hit.triangle as usize];
                let second = hit.bary[0];
                let third = hit.bary[1];
                let first = 1.0 - second - third;
                let point = [
                    first * triangle[0][0] + second * triangle[1][0] + third * triangle[2][0],
                    first * triangle[0][1] + second * triangle[1][1] + third * triangle[2][1],
                    first * triangle[0][2] + second * triangle[1][2] + third * triangle[2][2],
                ];
                let ray_point = [
                    ray.origin[0] + hit.t * ray.direction[0],
                    ray.origin[1] + hit.t * ray.direction[1],
                    ray.origin[2] + hit.t * ray.direction[2],
                ];
                for (axis, (point, ray_point)) in point.iter().zip(&ray_point).enumerate() {
                    let allowed = 1e-3 * (1.0 + ray_point.abs());
                    prop_assert!(
                        (point - ray_point).abs() <= allowed,
                        "axis {axis}: the barycentrics name {point} against {ray_point}"
                    );
                }

                // The face flag follows the winding against the ray.
                let first_edge = [
                    triangle[1][0] - triangle[0][0],
                    triangle[1][1] - triangle[0][1],
                    triangle[1][2] - triangle[0][2],
                ];
                let second_edge = [
                    triangle[2][0] - triangle[0][0],
                    triangle[2][1] - triangle[0][1],
                    triangle[2][2] - triangle[0][2],
                ];
                let normal = cross3(first_edge, second_edge);
                prop_assert_eq!(
                    hit.front_face,
                    dot3(normal, ray.direction) < 0.0,
                    "the face flag disagrees with the winding"
                );
            }
            (hit, nearest) => prop_assert!(
                false,
                "the hierarchy and brute force disagree: {hit:?} against {nearest:?}"
            ),
        }
    }
}

fn finite_value() -> impl Strategy<Value = f32> {
    any::<f32>().prop_filter("a finite value", |value| value.is_finite())
}

static EXR_COUNTER: AtomicU32 = AtomicU32::new(0);

fn exr_path() -> std::path::PathBuf {
    let count = EXR_COUNTER.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "tandoor-invariants-{}-{count}.exr",
        std::process::id()
    ))
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    #[test]
    fn the_exr_round_trips_finite_values(
        width in 1_usize..=6,
        height in 1_usize..=6,
        values in prop::collection::vec(finite_value(), 1..=36),
    ) {
        let count = width * height;
        let data: Vec<[f32; 4]> = (0..count)
            .map(|index| {
                let value = values[index % values.len()];
                let other = values[(index + 1) % values.len()];
                let third = values[(index + 2) % values.len()];
                [value, other, third, 1.0]
            })
            .collect();

        use exr::prelude::{ReadChannels, ReadLayers, ReadSpecificChannel};

        let path = exr_path();
        write_radiance(&path, width, height, &data).expect("write the radiance");

        let image = exr::prelude::read()
            .no_deep_data()
            .largest_resolution_level()
            .specific_channels()
            .required("R")
            .required("G")
            .required("B")
            .collect_pixels(
                |resolution, _| {
                    vec![vec![[0.0_f32; 3]; resolution.width()]; resolution.height()]
                },
                |pixels, position, (red, green, blue): (f32, f32, f32)| {
                    pixels[position.y()][position.x()] = [red, green, blue];
                },
            )
            .all_layers()
            .all_attributes()
            .from_file(&path)
            .expect("read the radiance");
        let _ = std::fs::remove_file(&path);

        let layer = image
            .layer_data
            .first()
            .expect("the written file holds one layer");
        for y in 0..height {
            for x in 0..width {
                let expected = data[y * width + x];
                let actual = layer.channel_data.pixels[y][x];
                for channel in 0..3 {
                    prop_assert_eq!(
                        actual[channel].to_bits(),
                        expected[channel].to_bits(),
                        "texel ({}, {}) channel {}",
                        x,
                        y,
                        channel
                    );
                }
            }
        }
    }
}

fn point_light(name: &str, position: [f32; 3], watts: f32) -> Light {
    Light {
        name: name.to_owned(),
        kind: LightKind::Point,
        group: None,
        mode: None,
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
    }
}

fn bake_with(lights: Vec<Light>) -> BakeDescription {
    BakeDescription {
        schema_version: tandoor_core::bake::SCHEMA_VERSION,
        scene: SceneRef {
            file: "test.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: Vec::new(),
        lights,
        groups: Vec::new(),
        direction: None,
        settings: Settings::default(),
        sources: BTreeMap::new(),
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    #[test]
    fn selection_densities_sum_to_one_and_skip_dark_lights(
        lights in prop::collection::vec(
            (
                (-5.0_f32..=5.0, -5.0_f32..=5.0, -5.0_f32..=5.0),
                0.01_f32..=100.0,
                any::<bool>(),
            ),
            1..=6,
        ),
    ) {
        let records: Vec<Light> = lights
            .iter()
            .enumerate()
            .map(|(index, (position, watts, off))| {
                point_light(
                    &format!("light-{index}"),
                    [position.0, position.1, position.2],
                    if *off { 0.0 } else { *watts },
                )
            })
            .collect();
        let set = LightSet::build(&bake_with(records), [0.0, 0.0, 0.0]);
        let total = set.kind_totals[0];

        if total <= 0.0 {
            prop_assert!(set.used_kinds.is_empty());
            prop_assert_eq!(set.stratum_kind(0), None);
            prop_assert_eq!(set.choose_in_kind(0, 0.5), None);
            return Ok(());
        }

        let selections: Vec<f32> = set.lights.iter().map(|light| light.selection).collect();
        let expected_sum: f32 = selections.iter().map(|value| value / total).sum();
        prop_assert!(
            (expected_sum - 1.0).abs() <= 1e-5,
            "the selection densities sum to {expected_sum}"
        );

        let samples = 2_001_u32;
        let mut counts = vec![0_u32; selections.len()];
        for sample in 0..samples {
            let uniform = sample as f32 / (samples - 1) as f32;
            let chosen = set
                .choose_in_kind(0, uniform)
                .expect("a light is available");
            prop_assert!(
                set.lights[chosen].selection > 0.0,
                "a dark light was selected"
            );
            counts[chosen] += 1;
        }

        for (index, selection) in selections.iter().enumerate() {
            let expected = selection / total;
            let observed = counts[index] as f32 / samples as f32;
            prop_assert!(
                (observed - expected).abs() <= 0.02,
                "light {index} is chosen at {observed} against {expected}"
            );
            if *selection <= 0.0 {
                prop_assert_eq!(counts[index], 0);
            }
        }
    }
}

#[test]
fn an_empty_triangle_set_builds_a_leaf_with_no_hit() {
    let bvh = Bvh::build(&[]);
    assert_eq!(bvh.nodes().len(), 1);
    assert!(Bvh::is_leaf(&bvh.nodes()[0]));
    assert_eq!(bvh.nodes()[0].right, 0, "an empty leaf holds no triangles");

    let ray = Ray {
        origin: [0.0, 0.0, 0.0],
        direction: [0.0, 0.0, -1.0],
        t_min: 1e-4,
        t_max: 1e4,
    };
    assert!(bvh.intersect(&[], &[], &ray, u32::MAX).is_none());
}

#[test]
fn the_tree_splits_on_the_longest_centroid_axis() {
    // The slabs sit at one coordinate each, in a scrambled input order. The
    // longest centroid axis is that coordinate, so the median split must group
    // the low half apart from the high half. Splitting by input order would
    // overlap them.
    let order = [3.0_f32, 0.0, 7.0, 2.0, 6.0, 1.0, 5.0, 4.0];
    for axis in 0..3 {
        let triangles: Vec<[[f32; 3]; 3]> = order
            .iter()
            .map(|&value| {
                let mut first = [0.0_f32; 3];
                first[axis] = value;
                let mut second = first;
                second[(axis + 1) % 3] = 0.1;
                let mut third = first;
                third[(axis + 2) % 3] = 0.1;
                [first, second, third]
            })
            .collect();

        let bvh = Bvh::build(&triangles);
        let root = &bvh.nodes()[0];
        assert!(!Bvh::is_leaf(root), "eight triangles need a split");
        let left = &bvh.nodes()[root.left as usize];
        let right = &bvh.nodes()[root.right as usize];
        assert!(
            left.max[axis] < right.min[axis],
            "the split is not on axis {axis}: {left:?} against {right:?}"
        );
        assert!(
            left.max[axis] < 4.0,
            "the low half ends at {}",
            left.max[axis]
        );
        assert!(
            right.min[axis] >= 4.0,
            "the high half starts at {}",
            right.min[axis]
        );
    }
}

#[test]
fn a_ray_down_a_shared_edge_still_hits() {
    // Two triangles share the y axis edge at x = 0. A ray through that edge
    // must hit one of them. The watertight test accepts a zero weight on the
    // edge; an ordinary test that rejects zero weights would miss both.
    let left = [[0.0, -1.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]];
    let right = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let triangles = [left, right];
    let bvh = Bvh::build(&triangles);
    let ray = Ray {
        origin: [0.0, 0.0, 1.0],
        direction: [0.0, 0.0, -1.0],
        t_min: 1e-4,
        t_max: 1e4,
    };

    let hit = bvh
        .intersect(&triangles, &[u32::MAX; 2], &ray, u32::MAX)
        .expect("the shared edge is a hit");
    assert!((hit.t - 1.0).abs() < 1e-5, "the edge is at t = {}", hit.t);
    let first = 1.0 - hit.bary[0] - hit.bary[1];
    for weight in [first, hit.bary[0], hit.bary[1]] {
        assert!((-1e-6..=1.0 + 1e-6).contains(&weight), "weight {weight}");
    }
    assert!(
        first.min(hit.bary[0]).min(hit.bary[1]).abs() < 1e-6,
        "the hit is not on the shared edge: {:?}",
        hit.bary
    );
}

#[test]
fn the_area_basis_follows_the_normal_and_handles_a_zero_normal() {
    for normal in [
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, -1.0, 0.0],
        [0.36, 0.48, 0.8],
    ] {
        let (u, v) = area_axes(normal);
        for axis in [u, v] {
            assert!((dot3(axis, axis).sqrt() - 1.0).abs() < 1e-5, "{axis:?}");
            assert!(
                dot3(axis, normal).abs() < 1e-5,
                "{axis:?} against {normal:?}"
            );
        }
        assert!(dot3(u, v).abs() < 1e-5, "{u:?} against {v:?}");
    }

    assert_eq!(
        area_axes([0.0, 0.0, 0.0]),
        area_axes([0.0, -1.0, 0.0]),
        "a zero normal uses the fallback"
    );

    // A general normal pins every cross component. Orthogonality alone can
    // pass when a component is mutated, because the flipped axis stays
    // orthogonal for a coordinate-aligned helper.
    let (u, v) = area_axes([0.36, 0.48, 0.8]);
    assert!(u[0].abs() < 1e-5, "u = {u:?}");
    assert!((u[1] + 0.857_492_9).abs() < 1e-4, "u = {u:?}");
    assert!((u[2] - 0.514_495_8).abs() < 1e-4, "u = {u:?}");
    assert!((v[0] - 0.932_952_2).abs() < 1e-4, "v = {v:?}");
    assert!((v[1] + 0.185_220_3).abs() < 1e-4, "v = {v:?}");
    assert!((v[2] + 0.308_700_5).abs() < 1e-4, "v = {v:?}");

    // A unit normal whose x component is exactly 0.9 stays on the
    // non-x-dominant branch. The basis is [0, -1, 0] and [0.43589, 0, -0.9].
    let (u, v) = area_axes([0.9, 0.0, 0.435_889_93]);
    assert!(u[0].abs() < 1e-6, "u = {u:?}");
    assert!((u[1] + 1.0).abs() < 1e-6, "u = {u:?}");
    assert!((v[0] - 0.435_889_93).abs() < 1e-5, "v = {v:?}");
    assert!((v[2] + 0.9).abs() < 1e-5, "v = {v:?}");
}

#[test]
fn a_ray_with_a_zero_direction_component_still_hits() {
    // The direction's x and z components are zero, so the watertight test must
    // shear along y. Choosing a zero component would divide by zero.
    let triangles = [[[-1.0, 0.0, -1.0], [1.0, 0.0, -1.0], [0.0, 0.0, 1.0]]];
    let bvh = Bvh::build(&triangles);
    let ray = Ray {
        origin: [0.0, 1.0, 0.0],
        direction: [0.0, -1.0, 0.0],
        t_min: 1e-4,
        t_max: 1e4,
    };
    let hit = bvh
        .intersect(&triangles, &[u32::MAX], &ray, u32::MAX)
        .expect("the ray hits the plane");
    assert!((hit.t - 1.0).abs() < 1e-5, "t = {}", hit.t);
}

#[test]
fn a_ray_through_a_triangle_vertex_still_hits() {
    // Two barycentric weights are exactly zero at a vertex. The watertight test
    // accepts a zero weight; rejecting it would miss the vertex.
    let triangles = [[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]];
    let bvh = Bvh::build(&triangles);
    let ray = Ray {
        origin: [0.0, 0.0, 1.0],
        direction: [0.0, 0.0, -1.0],
        t_min: 1e-4,
        t_max: 1e4,
    };
    let hit = bvh
        .intersect(&triangles, &[u32::MAX], &ray, u32::MAX)
        .expect("the vertex is a hit");
    assert!((hit.t - 1.0).abs() < 1e-5, "t = {}", hit.t);
    let first = 1.0 - hit.bary[0] - hit.bary[1];
    assert!((first - 1.0).abs() < 1e-6, "barycentrics {:?}", hit.bary);
    assert!(hit.bary[0].abs() < 1e-6, "barycentrics {:?}", hit.bary);
    assert!(hit.bary[1].abs() < 1e-6, "barycentrics {:?}", hit.bary);
}

#[test]
fn a_ray_on_the_box_max_plane_still_hits() {
    // The origin lies on the box's maximum x plane, and the x direction
    // component is zero. The parallel slab must accept the ray; rejecting the
    // maximum edge would miss the vertex.
    let triangles = [[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]];
    let bvh = Bvh::build(&triangles);
    let ray = Ray {
        origin: [1.0, 0.0, 1.0],
        direction: [0.0, 0.0, -1.0],
        t_min: 1e-4,
        t_max: 1e4,
    };
    let hit = bvh
        .intersect(&triangles, &[u32::MAX], &ray, u32::MAX)
        .expect("the maximum-edge vertex is a hit");
    assert!((hit.t - 1.0).abs() < 1e-5, "t = {}", hit.t);
    let second = hit.bary[0];
    assert!((second - 1.0).abs() < 1e-6, "barycentrics {:?}", hit.bary);
    assert!(hit.bary[1].abs() < 1e-6, "barycentrics {:?}", hit.bary);
}

#[test]
fn a_parallel_ray_on_a_far_box_boundary_still_hits() {
    // The triangle is offset so the box's minimum x plane is at 2, not zero.
    // A tolerance computed from the wrong coordinate would reject this ray.
    let triangles = [[[2.0, 0.0, 0.0], [3.0, 0.0, 0.0], [2.0, 1.0, 0.0]]];
    let bvh = Bvh::build(&triangles);
    let ray = Ray {
        origin: [2.0, 0.0, 1.0],
        direction: [0.0, 0.0, -1.0],
        t_min: 1e-4,
        t_max: 1e4,
    };
    let hit = bvh
        .intersect(&triangles, &[u32::MAX], &ray, u32::MAX)
        .expect("the far boundary is a hit");
    assert!((hit.t - 1.0).abs() < 1e-5, "t = {}", hit.t);
}

#[test]
fn the_face_flag_follows_the_winding() {
    let triangles = [[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]];
    let bvh = Bvh::build(&triangles);
    let masks = [u32::MAX];
    let front = Ray {
        origin: [0.2, 0.2, 1.0],
        direction: [0.0, 0.0, -1.0],
        t_min: 1e-4,
        t_max: 1e4,
    };
    assert!(
        bvh.intersect(&triangles, &masks, &front, u32::MAX)
            .expect("a front hit")
            .front_face
    );

    let back = Ray {
        origin: [0.2, 0.2, -1.0],
        direction: [0.0, 0.0, 1.0],
        t_min: 1e-4,
        t_max: 1e4,
    };
    assert!(
        !bvh.intersect(&triangles, &masks, &back, u32::MAX)
            .expect("a back hit")
            .front_face
    );
}

#[test]
fn the_face_flag_follows_the_winding_from_both_sides() {
    // Two faces expose the y and z components of the cross product. Each is
    // hit from the front and from behind; the reported sign must flip. A
    // mutation in either component would keep the same sign on both sides.
    let cases: [([[f32; 3]; 3], [f32; 3]); 3] = [
        (
            [[0.0, 0.0, 0.0], [1.0, 0.4, 0.5], [0.6, 0.5, 0.5]],
            [1.0, 0.0, 0.0],
        ),
        (
            [[0.0, 0.0, 0.0], [1.0, 0.0, 0.5], [0.5, 0.0, 0.6]],
            [0.0, 1.0, 0.0],
        ),
        (
            [[0.0, 0.0, 0.0], [0.5, 1.0, 0.0], [0.6, 0.5, 0.0]],
            [0.0, 0.0, 1.0],
        ),
    ];

    for (triangle, axis) in cases {
        let triangles = [triangle];
        let bvh = Bvh::build(&triangles);
        let centroid = [
            (triangle[0][0] + triangle[1][0] + triangle[2][0]) / 3.0,
            (triangle[0][1] + triangle[1][1] + triangle[2][1]) / 3.0,
            (triangle[0][2] + triangle[1][2] + triangle[2][2]) / 3.0,
        ];
        for sign in [1.0_f32, -1.0] {
            let direction = [axis[0] * sign, axis[1] * sign, axis[2] * sign];
            let origin = [
                centroid[0] - direction[0] * 2.0,
                centroid[1] - direction[1] * 2.0,
                centroid[2] - direction[2] * 2.0,
            ];
            let ray = Ray {
                origin,
                direction,
                t_min: 1e-4,
                t_max: 1e4,
            };
            let hit = bvh
                .intersect(&triangles, &[u32::MAX], &ray, u32::MAX)
                .expect("the face is hit from this side");
            assert!(
                (hit.t - 2.0).abs() < 1e-4,
                "the face is at t = {}, not 2",
                hit.t
            );
            assert_eq!(
                hit.front_face,
                sign > 0.0,
                "the face flag for direction {direction:?} is wrong"
            );
        }
    }
}
