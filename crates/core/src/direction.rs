//! The direction map's light model.
//!
//! Each covered texel holds the unit vector of a geometry-weighted sum toward
//! the lights that reach it. A light's weight is its intensity, the luminance
//! of its colour, the Lambert cosine, the distance falloff, the spot cone and
//! the area emitter. A light's range cuts it off when the request asks for it.
//!
//! Visibility is the radiance pass's visibility. A light that casts shadows
//! sends one ray at each emitter sample; the ray passes through a transparent
//! surface with the surface's alpha removed from its share, and an opaque
//! surface stops it. A light that casts no shadow contributes in full. The
//! power after visibility multiplies the light's weight.
//!
//! The weights mirror the Null3D direction tool, which is the independent
//! reference. The tool has no shadowless-light flag and no alpha handling, so
//! the two agree only where those cases do not occur; the parity test compares
//! that agreement and reports the rest separately. The GPU kernel repeats
//! these formulas in `trace.wgsl`; the tests here pin both.
//!
//! The map stores the raw normalized sum. The engine mirrors a vector that
//! points below the surface and leans a near-parallel one toward the normal;
//! those steps belong to the encoder, not the bake, so a consumer applies them
//! to the exported EXR exactly as it applies them to the tool's payload.

use crate::bake::{BakeDescription, BakeError, Light, LightKind, PageLights};
use crate::light::{add, area_width_axis, cross, dot, length, normalize_or, scale, subtract};

/// The samples along each side of an area light's emitter that the direction
/// pass reads, matching the Null3D tool's default.
pub const AREA_SAMPLES: u32 = 2;

/// How a direction light emits, in the Null3D tool's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionKind {
    /// A sun: one direction, no place and no falloff.
    Directional,
    /// A point light at a fixed place.
    Point,
    /// A spot light with a cone.
    Spot,
    /// A rectangle emitter.
    Area,
}

impl DirectionKind {
    /// The kind's index in the fixed four-way order.
    pub fn code(self) -> u32 {
        match self {
            Self::Directional => 0,
            Self::Point => 1,
            Self::Spot => 2,
            Self::Area => 3,
        }
    }
}

/// One light of the direction map, reduced to the values the weight reads.
#[derive(Debug, Clone)]
pub struct DirectionLight {
    /// The light's name, unique in the bake description.
    pub name: String,
    /// How the light emits.
    pub kind: DirectionKind,
    /// The light's world position. A sun ignores it.
    pub position: [f32; 3],
    /// The sun's travel direction, a spot's axis toward the surface, or an area
    /// light's emitting normal.
    pub direction: [f32; 3],
    /// The light's linear colour.
    pub color: [f32; 3],
    /// The light's radiant power in watts.
    pub intensity: f32,
    /// The range cut-off in metres, or zero for no cut.
    pub range: f32,
    /// True when a surface can stop the light. A light that casts no shadow
    /// reaches every texel in range.
    pub cast_shadows: bool,
    /// The cosine of the spot's inner half-angle.
    pub inner_cos: f32,
    /// The cosine of the spot's outer half-angle.
    pub outer_cos: f32,
    /// An area light's width and height in metres.
    pub area: [f32; 2],
    /// The unit direction of an area light's width side, in the lamp's plane.
    pub width_axis: [f32; 3],
    /// The emitter samples along each side of an area light.
    pub samples: u32,
}

impl DirectionLight {
    /// The emitter samples along each side: an area light's own count, and one
    /// for a light that shines from a single place or direction.
    pub fn sample_side(&self) -> u32 {
        if self.kind == DirectionKind::Area {
            self.samples.max(1)
        } else {
            1
        }
    }
}

/// The direction lights a description names explicitly, in its order.
///
/// The page-derived set is [`lights_for_page`]; this function keeps the
/// explicit-list contract for a caller that already resolved the page.
pub fn lights_for(
    bake: &BakeDescription,
    range_cut: bool,
) -> Result<Vec<DirectionLight>, BakeError> {
    let Some(spec) = &bake.direction else {
        return Err(BakeError::Invalid(
            "the description has no direction light set".to_owned(),
        ));
    };
    if spec.lights.is_empty() {
        return Err(BakeError::Invalid(
            "the direction set names no light; it takes an explicit list or a page".to_owned(),
        ));
    }
    named(bake, &spec.lights, range_cut)
}

/// The direction lights one page bakes.
///
/// A named set is the request's own; the direction deliberately uses a subset
/// of the lights that shape the page. An empty set derives from the page's
/// selected rig, in its order, after the page's group filter and each light's
/// mode. Every named light must exist.
pub fn lights_for_page(
    bake: &BakeDescription,
    page_lights: &PageLights<'_>,
    range_cut: bool,
) -> Result<Vec<DirectionLight>, BakeError> {
    let Some(spec) = &bake.direction else {
        return Err(BakeError::Invalid(
            "the description has no direction light set".to_owned(),
        ));
    };
    if spec.lights.is_empty() {
        return Ok(page_lights
            .lights
            .iter()
            .map(|light| record(light, range_cut))
            .collect());
    }
    named(bake, &spec.lights, range_cut)
}

/// Build the records for an explicit list of light names.
fn named(
    bake: &BakeDescription,
    names: &[String],
    range_cut: bool,
) -> Result<Vec<DirectionLight>, BakeError> {
    let mut lights = Vec::with_capacity(names.len());
    for name in names {
        let light = bake
            .lights
            .iter()
            .find(|light| &light.name == name)
            .ok_or_else(|| {
                BakeError::Invalid(format!(
                    "direction names light {name}, which is not declared"
                ))
            })?;
        lights.push(record(light, range_cut));
    }
    Ok(lights)
}

/// Reduce one description light to the direction weight's inputs.
fn record(light: &Light, range_cut: bool) -> DirectionLight {
    let position = light.position.unwrap_or([0.0; 3]);
    let (kind, direction) = match light.kind {
        LightKind::Sun => (
            DirectionKind::Directional,
            normalize_or(
                light.direction.unwrap_or([0.0, -1.0, 0.0]),
                [0.0, -1.0, 0.0],
            ),
        ),
        LightKind::Spot => (
            DirectionKind::Spot,
            normalize_or(
                subtract(light.target.unwrap_or(position), position),
                [0.0, -1.0, 0.0],
            ),
        ),
        LightKind::Area => (
            DirectionKind::Area,
            normalize_or(
                light.direction.unwrap_or([0.0, -1.0, 0.0]),
                [0.0, -1.0, 0.0],
            ),
        ),
        LightKind::Point => (DirectionKind::Point, [0.0; 3]),
    };

    // A spot's cones follow Cycles: the size is the full outer angle and the
    // blend shrinks the inner half-angle. The cosines are clamped as the
    // reference tool clamps them.
    let half_angle = light
        .spot_size_deg
        .map(|degrees| (degrees * 0.5).to_radians())
        .unwrap_or(0.0);
    let blend = light.spot_blend.unwrap_or(0.0).clamp(0.0, 1.0);
    let inner_angle = half_angle * (1.0 - blend);
    let outer_cos = half_angle.clamp(0.0, std::f32::consts::FRAC_PI_2).cos();
    let inner_cos = inner_angle.clamp(0.0, half_angle).cos();

    let width_axis = match light.kind {
        LightKind::Area => area_width_axis(direction, light.width_direction),
        LightKind::Point | LightKind::Spot | LightKind::Sun => [0.0; 3],
    };

    DirectionLight {
        name: light.name.clone(),
        kind,
        position,
        direction,
        color: light.color,
        intensity: light.watts,
        range: if range_cut {
            light.range.unwrap_or(0.0).max(0.0)
        } else {
            0.0
        },
        cast_shadows: light.cast_shadows,
        inner_cos,
        outer_cos,
        area: light.area.unwrap_or([0.0, 0.0]),
        width_axis,
        samples: AREA_SAMPLES,
    }
}

/// The weighted unit-vector sum of one light at a point, before normalisation.
///
/// `visibility` is called with the unit vector toward the emitter and the
/// distance to it, once for each emitter sample whose weight is positive. It
/// returns the share of the light's luminance that reaches the surface: one for
/// a clear line, a value below one through transparent surfaces, and zero when
/// an opaque surface stops it. A sun passes an infinite distance. A light that
/// casts no shadow never calls it and contributes in full.
pub fn light_contribution(
    light: &DirectionLight,
    point: [f32; 3],
    normal: [f32; 3],
    mut visibility: impl FnMut([f32; 3], f32) -> f32,
) -> [f32; 3] {
    let luminance = luminance(light.color);
    if !light.intensity.is_finite()
        || light.intensity <= 0.0
        || !luminance.is_finite()
        || luminance <= 0.0
    {
        return [0.0; 3];
    }
    let side = light.sample_side();
    let divisor = (side * side) as f32;

    let mut sum = [0.0; 3];
    for sample in 0..side * side {
        let emitter = if light.kind == DirectionKind::Area {
            area_sample(light, sample, side)
        } else {
            light.position
        };

        let (unit, distance, attenuation) = if light.kind == DirectionKind::Directional {
            let Some(unit) = normalize(negate(light.direction)) else {
                continue;
            };
            (unit, f32::INFINITY, 1.0)
        } else {
            let to_light = subtract(emitter, point);
            let distance = length(to_light);
            if !distance.is_finite() || distance < 1e-6 {
                continue;
            }
            let Some(unit) = normalize(to_light) else {
                continue;
            };
            let mut attenuation = distance_attenuation(distance, light.range);
            if light.kind == DirectionKind::Spot {
                attenuation *= spot_attenuation(light, unit);
            } else if light.kind == DirectionKind::Area {
                let Some(axis) = normalize(light.direction) else {
                    continue;
                };
                // The rectangle emits from one face only.
                if dot(axis, negate(unit)) <= 0.0 {
                    continue;
                }
            }
            (unit, distance, attenuation)
        };

        let cosine = dot(normal, unit).max(0.0);
        if cosine == 0.0 {
            continue;
        }
        let weight = light.intensity * luminance * cosine * attenuation / divisor;
        if !weight.is_finite() || weight <= 0.0 {
            continue;
        }
        let transmission = if light.cast_shadows {
            visibility(unit, distance)
        } else {
            1.0
        };
        if !transmission.is_finite() || transmission <= 0.0 {
            continue;
        }
        sum = add(sum, scale(unit, weight * transmission));
    }
    sum
}

/// The direction sum over a whole set, before normalisation.
pub fn direction_sum(
    point: [f32; 3],
    normal: [f32; 3],
    lights: &[DirectionLight],
    mut visibility: impl FnMut(&DirectionLight, [f32; 3], f32) -> f32,
) -> [f32; 3] {
    let mut sum = [0.0; 3];
    for light in lights {
        sum = add(
            sum,
            light_contribution(light, point, normal, |unit, distance| {
                visibility(light, unit, distance)
            }),
        );
    }
    sum
}

/// The stored direction: the normalized sum, or zero when it has no length.
pub fn unit_or_zero(sum: [f32; 3]) -> [f32; 3] {
    normalize(sum).unwrap_or([0.0; 3])
}

/// One sample of an area light's rectangle: the centre of one cell of a grid
/// over its width and height.
fn area_sample(light: &DirectionLight, sample: u32, side: u32) -> [f32; 3] {
    let axis = normalize_or(light.direction, [0.0, 1.0, 0.0]);
    let height_axis = cross(axis, light.width_axis);
    let column = sample % side;
    let row = sample / side;
    let u = (column as f32 + 0.5) / side as f32 - 0.5;
    let v = (row as f32 + 0.5) / side as f32 - 0.5;
    add(
        light.position,
        add(
            scale(light.width_axis, u * light.area[0]),
            scale(height_axis, v * light.area[1]),
        ),
    )
}

/// The distance falloff read by the direction weight.
///
/// A light with a positive range fades to zero at the cut. A distance below a
/// tenth of a metre keeps the inverse square's floor, matching the reference.
fn distance_attenuation(distance: f32, range: f32) -> f32 {
    let inverse = 1.0 / (distance * distance).max(0.01);
    if range > 0.0 {
        let t = (distance / range).min(1.0);
        let inner = (1.0 - t * t * t * t).max(0.0);
        inverse * inner * inner
    } else {
        inverse
    }
}

/// The spot cone's falloff: nothing outside the outer angle, a smooth step
/// across the penumbra and full light inside the inner angle.
fn spot_attenuation(light: &DirectionLight, unit_to_light: [f32; 3]) -> f32 {
    let cosine = dot(light.direction, negate(unit_to_light));
    if cosine < light.outer_cos {
        return 0.0;
    }
    if light.inner_cos <= light.outer_cos {
        return 1.0;
    }
    let t = ((cosine - light.outer_cos) / (light.inner_cos - light.outer_cos)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A vector at unit length, or none below the reference's length floor.
fn normalize(value: [f32; 3]) -> Option<[f32; 3]> {
    let length = length(value);
    if !length.is_finite() || length < 1e-9 {
        None
    } else {
        Some(scale(value, 1.0 / length))
    }
}

fn negate(value: [f32; 3]) -> [f32; 3] {
    [-value[0], -value[1], -value[2]]
}

fn luminance(color: [f32; 3]) -> f32 {
    0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bake::{DirectionSpec, LightGroup, LightMode, SceneRef, Settings};
    use std::collections::BTreeMap;

    fn light(kind: DirectionKind, position: [f32; 3], direction: [f32; 3]) -> DirectionLight {
        DirectionLight {
            name: "test".to_owned(),
            kind,
            position,
            direction,
            color: [1.0, 1.0, 1.0],
            intensity: 1.0,
            range: 0.0,
            cast_shadows: true,
            inner_cos: 1.0,
            outer_cos: -1.0,
            area: [0.0, 0.0],
            width_axis: [0.0; 3],
            samples: AREA_SAMPLES,
        }
    }

    fn direction(point: [f32; 3], normal: [f32; 3], lights: &[DirectionLight]) -> [f32; 3] {
        unit_or_zero(direction_sum(point, normal, lights, |_, _, _| 1.0))
    }

    fn assert_close(actual: [f32; 3], expected: [f32; 3], tolerance: f32) {
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() <= tolerance,
                "{actual:?} is not within {tolerance} of {expected:?}"
            );
        }
    }

    #[test]
    fn a_spot_above_a_plane_points_at_the_spot() {
        let spot = light(DirectionKind::Spot, [0.0, 2.0, 0.0], [0.0, -1.0, 0.0]);
        let unit = direction([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[spot]);
        assert_close(unit, [0.0, 1.0, 0.0], 1e-6);
    }

    #[test]
    fn a_sun_points_back_along_its_travel_direction() {
        // The description stores the direction the light travels.
        let sun = light(DirectionKind::Directional, [0.0; 3], [0.0, -1.0, 0.0]);
        let unit = direction([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[sun]);
        assert_close(unit, [0.0, 1.0, 0.0], 1e-6);

        let low = light(DirectionKind::Directional, [0.0; 3], [0.0, -1.0, -1.0]);
        let unit = direction([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[low]);
        let expected = 1.0 / 2.0_f32.sqrt();
        assert_close(unit, [0.0, expected, expected], 1e-6);
    }

    #[test]
    fn two_lights_mix_in_proportion_to_their_weights() {
        // Mirrored places give equal cosines and distances, so the intensities
        // alone decide the mix: one part left for three parts right.
        let mut left = light(DirectionKind::Point, [-1.0, 2.0, 0.0], [0.0; 3]);
        left.intensity = 1.0;
        let mut right = light(DirectionKind::Point, [1.0, 2.0, 0.0], [0.0; 3]);
        right.intensity = 3.0;
        let unit = direction([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[left, right]);

        let left_unit = [-1.0, 2.0, 0.0];
        let right_unit = [1.0, 2.0, 0.0];
        let sum = [
            left_unit[0] + 3.0 * right_unit[0],
            left_unit[1] + 3.0 * right_unit[1],
            0.0_f32,
        ];
        let magnitude = (sum[0] * sum[0] + sum[1] * sum[1]).sqrt();
        assert_close(unit, [sum[0] / magnitude, sum[1] / magnitude, 0.0], 1e-6);
        assert!(unit[0] > 0.0, "the brighter light pulls the mix");
    }

    #[test]
    fn the_colour_luminance_weights_a_light() {
        // Two equal places: a red light against a green one of the same power.
        // Green carries most of the luminance, so the mix leans to it.
        let mut red = light(DirectionKind::Point, [-1.0, 2.0, 0.0], [0.0; 3]);
        red.color = [1.0, 0.0, 0.0];
        let mut green = light(DirectionKind::Point, [1.0, 2.0, 0.0], [0.0; 3]);
        green.color = [0.0, 1.0, 0.0];
        let unit = direction([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[red, green]);

        // The x parts cancel in proportion to the two luminances. Both places
        // sit at the same distance and cosine, so only the weights differ.
        let red_weight = 0.2126_f32;
        let green_weight = 0.7152_f32;
        let difference = green_weight - red_weight;
        let total = green_weight + red_weight;
        let expected_x = difference / (difference * difference + 4.0 * total * total).sqrt();
        assert!(unit[0] > 0.0, "{unit:?}");
        assert!(
            (unit[0] - expected_x).abs() < 1e-5,
            "the x share is {} against {expected_x}",
            unit[0]
        );
    }

    #[test]
    fn a_range_cut_removes_a_light_beyond_its_reach() {
        let mut near = light(DirectionKind::Point, [0.0, 2.0, 0.0], [0.0; 3]);
        near.range = 1.0;
        // The distance is two metres, beyond the one-metre cut.
        let unit = direction([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[near.clone()]);
        assert_eq!(unit, [0.0; 3], "the light is out of range");

        // Without the cut the same light points at itself.
        let mut unbounded = near.clone();
        unbounded.range = 0.0;
        let unit = direction([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[unbounded]);
        assert_close(unit, [0.0, 1.0, 0.0], 1e-6);
    }

    #[test]
    fn a_blocked_light_leaves_a_zero_direction() {
        let spot = light(DirectionKind::Spot, [0.0, 2.0, 0.0], [0.0, -1.0, 0.0]);
        let sum = direction_sum([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[spot], |_, _, _| 0.0);
        assert_eq!(unit_or_zero(sum), [0.0; 3]);
    }

    #[test]
    fn a_shadowless_light_reaches_through_a_blocker() {
        // A blocker is in the way, but a light that casts no shadow never asks
        // about it and still points the texel.
        let mut spot = light(DirectionKind::Spot, [0.0, 2.0, 0.0], [0.0, -1.0, 0.0]);
        spot.cast_shadows = false;
        let sum = direction_sum(
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            &[spot.clone()],
            |_, _, _| 0.0,
        );
        assert_close(unit_or_zero(sum), [0.0, 1.0, 0.0], 1e-6);

        // The same light with shadows is stopped.
        spot.cast_shadows = true;
        let sum = direction_sum([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[spot], |_, _, _| 0.0);
        assert_eq!(sum, [0.0; 3]);
    }

    #[test]
    fn a_transmission_share_scales_the_contribution() {
        let light = light(DirectionKind::Point, [0.0, 2.0, 0.0], [0.0; 3]);
        let point = [0.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];
        let clear = light_contribution(&light, point, normal, |_, _| 1.0);
        let half = light_contribution(&light, point, normal, |_, _| 0.5);
        let opaque = light_contribution(&light, point, normal, |_, _| 0.0);

        assert!(clear[1] > 0.0);
        assert_close(half, scale(clear, 0.5), 1e-7);
        assert_eq!(opaque, [0.0; 3]);
    }

    #[test]
    fn a_half_alpha_plane_shifts_a_two_light_mix() {
        // One light stands behind a half-alpha plane and one stands clear. The
        // blocked light keeps half its weight, so the mix turns part of the way
        // from the clear light toward the blocked one.
        let mut behind = light(DirectionKind::Point, [-1.0, 2.0, 0.0], [0.0; 3]);
        behind.name = "behind".to_owned();
        behind.cast_shadows = true;
        let mut clear = light(DirectionKind::Point, [3.0, 2.0, 0.0], [0.0; 3]);
        clear.name = "clear".to_owned();
        let point = [0.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];

        let opaque = unit_or_zero(direction_sum(
            point,
            normal,
            &[behind.clone(), clear.clone()],
            |light, _, _| {
                if light.name == behind.name { 0.0 } else { 1.0 }
            },
        ));
        let half = unit_or_zero(direction_sum(
            point,
            normal,
            &[behind.clone(), clear.clone()],
            |light, _, _| {
                if light.name == behind.name { 0.5 } else { 1.0 }
            },
        ));
        let full = unit_or_zero(direction_sum(point, normal, &[behind, clear], |_, _, _| {
            1.0
        }));

        assert!(full[0] < 0.0, "the blocked light pulls left: {full:?}");
        assert!(opaque[0] > 0.0, "only the clear light remains: {opaque:?}");
        assert!(
            half[0] > full[0] && half[0] < opaque[0],
            "the half share sits between the two: full {full:?}, half {half:?}, opaque {opaque:?}"
        );
    }

    #[test]
    fn no_light_leaves_a_zero_direction() {
        assert_eq!(direction([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[]), [0.0; 3]);
    }

    #[test]
    fn a_surface_away_from_every_light_gets_no_direction() {
        let spot = light(DirectionKind::Spot, [0.0, -2.0, 0.0], [0.0, 1.0, 0.0]);
        let unit = direction([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[spot]);
        assert_eq!(unit, [0.0; 3], "the light is behind the surface");
    }

    #[test]
    fn the_area_samples_span_the_rectangles_full_extent() {
        let mut panel = light(DirectionKind::Area, [0.0, 2.0, 0.0], [0.0, -1.0, 0.0]);
        panel.area = [1.0, 0.5];
        panel.width_axis = [0.0, 0.0, 1.0];
        // The width spans z and the height spans x.
        let corner = area_sample(&panel, 0, 2);
        assert_close(corner, [0.125, 2.0, -0.25], 1e-6);
        let opposite = area_sample(&panel, 3, 2);
        assert_close(opposite, [-0.125, 2.0, 0.25], 1e-6);

        // The four samples average to the centre.
        let mut mean = [0.0; 3];
        for sample in 0..4 {
            mean = add(mean, area_sample(&panel, sample, 2));
        }
        assert_close(scale(mean, 0.25), panel.position, 1e-6);
    }

    #[test]
    fn an_area_light_above_a_plane_points_down() {
        let mut panel = light(DirectionKind::Area, [0.0, 2.0, 0.0], [0.0, -1.0, 0.0]);
        panel.area = [1.0, 1.0];
        panel.width_axis = [1.0, 0.0, 0.0];
        let unit = direction([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &[panel]);
        assert_close(unit, [0.0, 1.0, 0.0], 1e-6);
    }

    #[test]
    fn the_spot_cone_falls_from_full_inside_to_zero_outside() {
        let mut spot = light(DirectionKind::Spot, [0.0, 2.0, 0.0], [0.0, -1.0, 0.0]);
        spot.outer_cos = (30.0_f32).to_radians().cos();
        spot.inner_cos = (10.0_f32).to_radians().cos();
        let inside = spot_attenuation(&spot, [0.0, 1.0, 0.0]);
        let outside = spot_attenuation(
            &spot,
            [
                (30.0_f32).to_radians().sin(),
                (30.0_f32).to_radians().cos(),
                0.0,
            ],
        );
        assert_eq!(inside, 1.0);
        assert_eq!(outside, 0.0);

        let midpoint = (spot.inner_cos + spot.outer_cos) * 0.5;
        let cone = [midpoint.acos().sin(), midpoint.acos().cos(), 0.0];
        assert!((spot_attenuation(&spot, cone) - 0.5).abs() < 1e-5);
    }

    fn bake_with(light: Light, direction: Option<DirectionSpec>) -> BakeDescription {
        BakeDescription {
            schema_version: crate::bake::SCHEMA_VERSION,
            scene: SceneRef {
                file: "test.glb".to_owned(),
                unit_scale: 1.0,
            },
            pages: Vec::new(),
            lights: vec![light],
            groups: vec![LightGroup {
                name: "bake".to_owned(),
                mode: LightMode::DirectIndirect,
            }],
            direction,
            settings: Settings::default(),
            sources: BTreeMap::new(),

            materials: BTreeMap::new(),
        }
    }

    fn point_light() -> Light {
        Light {
            name: "lamp".to_owned(),
            kind: LightKind::Point,
            group: Some("bake".to_owned()),
            mode: None,
            position: Some([0.0, 2.0, 0.0]),
            target: None,
            direction: None,
            color: [1.0, 0.5, 0.25],
            watts: 100.0,
            radius: 0.1,
            spot_size_deg: None,
            spot_blend: None,
            range: Some(3.0),
            cast_shadows: false,
            area: None,
            width_direction: None,
        }
    }

    #[test]
    fn the_light_set_follows_the_description_order() {
        let spec = DirectionSpec {
            lights: vec!["lamp".to_owned()],
            weighting: "luminance".to_owned(),
            size: Some(64),
            range_cut: true,
        };
        let bake = bake_with(point_light(), Some(spec));
        let lights = lights_for(&bake, true).expect("the direction lights");
        assert_eq!(lights.len(), 1);
        assert_eq!(lights[0].kind, DirectionKind::Point);
        assert_eq!(lights[0].intensity, 100.0);
        assert_eq!(
            lights[0].range, 3.0,
            "the range cut keeps the declared range"
        );
        // The direction weight ignores the emitting size.
        assert_eq!(lights[0].samples, AREA_SAMPLES);
    }

    #[test]
    fn an_empty_direction_set_uses_the_page_rig() {
        let spec = DirectionSpec {
            lights: Vec::new(),
            weighting: "luminance".to_owned(),
            size: Some(64),
            range_cut: true,
        };
        let mut bake = bake_with(point_light(), Some(spec));
        bake.pages = vec![crate::bake::Page {
            name: "page".to_owned(),
            width: 8,
            height: 8,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            targets: vec!["floor".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            chart_margin_texels: BTreeMap::new(),
            placement: None,
            filter: crate::texture::TextureFilter::Level0EncodedBilinear,
        }];
        let page_lights = bake
            .lights_for_page(&bake.pages[0])
            .expect("the page lights");
        let lights = lights_for_page(&bake, &page_lights, true).expect("the page direction");
        assert_eq!(lights.len(), 1);
        assert_eq!(lights[0].name, "lamp");
    }

    #[test]
    fn turning_the_range_cut_off_reads_every_light_unbounded() {
        let spec = DirectionSpec {
            lights: vec!["lamp".to_owned()],
            weighting: "luminance".to_owned(),
            size: None,
            range_cut: false,
        };
        let bake = bake_with(point_light(), Some(spec));
        let lights = lights_for(&bake, false).expect("the direction lights");
        assert_eq!(lights[0].range, 0.0);
    }

    #[test]
    fn a_direction_light_must_be_declared() {
        let spec = DirectionSpec {
            lights: vec!["missing".to_owned()],
            weighting: "luminance".to_owned(),
            size: None,
            range_cut: true,
        };
        let bake = bake_with(point_light(), Some(spec));
        let error = lights_for(&bake, true).expect_err("the light is missing");
        assert!(error.to_string().contains("missing"), "{error}");
    }

    #[test]
    fn a_description_without_a_direction_set_is_refused() {
        let bake = bake_with(point_light(), None);
        let error = lights_for(&bake, true).expect_err("no direction set");
        assert!(error.to_string().contains("direction light set"), "{error}");
    }

    /// A unit vector that favours no axis: 2-3-6 is a Pythagorean quadruple
    /// with length 7.
    const AXIS: [f32; 3] = [2.0 / 7.0, 3.0 / 7.0, -6.0 / 7.0];

    #[test]
    fn every_kind_has_its_number_and_its_sample_count() {
        let kinds = [
            DirectionKind::Directional,
            DirectionKind::Point,
            DirectionKind::Spot,
            DirectionKind::Area,
        ];
        assert_eq!(kinds.map(DirectionKind::code), [0, 1, 2, 3]);
        let sides = kinds.map(|kind| light(kind, [0.0; 3], [0.0; 3]).sample_side());
        assert_eq!(
            sides,
            [1, 1, 1, AREA_SAMPLES],
            "only a surface is sampled at more than one place"
        );
    }

    /// A light that states no direction, or one with no length, shines straight
    /// down. Each record holds the way the light travels.
    #[test]
    fn a_record_reads_each_kinds_direction() {
        const GIVEN: [f32; 3] = [4.0, 6.0, -12.0];
        let down = [0.0, -1.0, 0.0];
        for (kind, code) in [
            (LightKind::Sun, DirectionKind::Directional),
            (LightKind::Spot, DirectionKind::Spot),
            (LightKind::Area, DirectionKind::Area),
        ] {
            for (given, expected) in [(None, down), (Some([0.0; 3]), down), (Some(GIVEN), AXIS)] {
                let mut light = point_light();
                light.kind = kind;
                light.direction = given;
                light.target = given.map(|given| add(given, [0.0, 2.0, 0.0]));
                let light = record(&light, true);
                assert_eq!(light.kind, code);
                assert_close(light.direction, expected, 1e-6);
            }
        }
    }

    /// The size is the whole angle, so 120 degrees reach 60 from the axis. A
    /// blend of a quarter leaves three quarters of that, 45 degrees, in full
    /// light.
    #[test]
    fn a_record_reads_the_spots_two_cones() {
        let mut spot = point_light();
        spot.kind = LightKind::Spot;
        spot.spot_size_deg = Some(120.0);
        spot.spot_blend = Some(0.25);
        let spot = record(&spot, true);
        assert!((spot.outer_cos - 0.5).abs() < 1e-6, "{}", spot.outer_cos);
        assert!(
            (spot.inner_cos - 0.5_f32.sqrt()).abs() < 1e-6,
            "{}",
            spot.inner_cos
        );
    }

    /// Rec. 709 luminance: white is one, and blue carries 7.22 per cent.
    #[test]
    fn white_has_a_luminance_of_one() {
        assert!((luminance([1.0; 3]) - 1.0).abs() < 1e-6);
        assert_eq!(luminance([0.0, 0.0, 1.0]), 0.0722);
    }

    /// A lamp of 90 watts and a luminance of one half, 1.5 metres along
    /// [`AXIS`].
    fn lamp(kind: DirectionKind, direction: [f32; 3]) -> DirectionLight {
        DirectionLight {
            color: [0.5; 3],
            intensity: 90.0,
            ..light(kind, scale(AXIS, 1.5), direction)
        }
    }

    /// The weight of a point is its power times its luminance, the cosine and
    /// the inverse square: 90 / 2 * 3/7 / 1.5² = 60/7. The surface faces y, so
    /// the cosine is the axis's y part.
    #[test]
    fn a_contribution_is_the_product_of_the_stated_factors() {
        let up = [0.0, 1.0, 0.0];
        let whole = scale(AXIS, 60.0 / 7.0);
        let contribution =
            |light: &DirectionLight| light_contribution(light, [0.0; 3], up, |_, _| 1.0);
        let point = lamp(DirectionKind::Point, [0.0; 3]);
        assert_close(contribution(&point), whole, 1e-4);

        // A sun has no distance: 90 / 2 * 3/7.
        let sun = lamp(DirectionKind::Directional, scale(AXIS, -1.0));
        assert_close(contribution(&sun), scale(AXIS, 135.0 / 7.0), 1e-4);

        // A spot that points straight down sees the surface at a cosine of 3/7,
        // and the smooth step is one half in the middle between its cones.
        let mut spot = lamp(DirectionKind::Spot, [0.0, -1.0, 0.0]);
        spot.outer_cos = 2.0 / 7.0;
        spot.inner_cos = 4.0 / 7.0;
        assert_close(contribution(&spot), scale(whole, 0.5), 1e-4);

        // At a third of the range the fade is (1 - 1/81)².
        let mut ranged = point.clone();
        ranged.range = 4.5;
        assert_close(contribution(&ranged), scale(whole, 6400.0 / 6561.0), 1e-4);
    }

    /// A panel's grid of samples weighs as much as the same number of point
    /// lamps at the centres of its cells that share its power.
    #[test]
    fn an_area_light_is_the_mean_of_points_in_its_cells() {
        let up = [0.0, 1.0, 0.0];
        let centre = [0.4, 1.1, -0.3];
        let mut panel = light(DirectionKind::Area, centre, [0.0, -1.0, 0.0]);
        panel.area = [0.9, 0.6];
        panel.width_axis = [1.0, 0.0, 0.0];
        panel.samples = 3;
        panel.intensity = 90.0;
        let mut points = Vec::new();
        for x in [-0.3, 0.0, 0.3] {
            for z in [-0.2, 0.0, 0.2] {
                let mut point = light(DirectionKind::Point, add(centre, [x, 0.0, z]), [0.0; 3]);
                point.intensity = 10.0;
                points.push(point);
            }
        }
        let mut rays = 0;
        let sum = direction_sum([0.0; 3], up, &[panel], |_, _, _| {
            rays += 1;
            1.0
        });
        assert_eq!(rays, 9);
        let expected = direction_sum([0.0; 3], up, &points, |_, _, _| 1.0);
        assert_close(sum, expected, 1e-4);
    }

    /// The falloff is the inverse square down to a tenth of a metre, and
    /// (1 - (d / r)⁴)² of it under a range r.
    #[test]
    fn the_distance_falloff_keeps_its_floor_and_its_fade() {
        for (distance, range, expected) in [
            (0.5, 0.0, 4.0),
            (4.0, 0.0, 0.0625),
            (0.05, 0.0, 100.0),
            (2.0, 6.0, 0.25 * 6400.0 / 6561.0),
            (3.0, 6.0, 25.0 / 256.0),
            (6.0, 6.0, 0.0),
            (7.0, 6.0, 0.0),
        ] {
            let actual = distance_attenuation(distance, range);
            assert!(
                (actual - expected).abs() <= 1e-6 * expected,
                "{distance} m with a range of {range}: {actual} against {expected}"
            );
        }
    }

    #[test]
    fn a_hard_spot_is_full_up_to_its_edge() {
        let mut spot = light(DirectionKind::Spot, [0.0; 3], [0.0, -1.0, 0.0]);
        let toward = [0.8, 0.6, 0.0];
        for (edge, expected) in [(0.59, 1.0), (0.6, 1.0), (0.61, 0.0)] {
            spot.outer_cos = edge;
            spot.inner_cos = edge;
            assert_eq!(spot_attenuation(&spot, toward), expected, "{edge}");
        }
    }

    /// A micrometre is the least distance with a direction to a light, and a
    /// thousandth of that the least length of a sum.
    #[test]
    fn a_direction_needs_a_length() {
        let up = [0.0, 1.0, 0.0];
        for (distance, apart) in [(9e-7, false), (1e-6, true)] {
            let near = light(DirectionKind::Point, [0.0, distance, 0.0], [0.0; 3]);
            let sum = light_contribution(&near, [0.0; 3], up, |_, _| 1.0);
            assert_eq!(sum[1] > 0.0, apart, "{distance}");
        }
        assert_close(unit_or_zero([1e-9, 0.0, 0.0]), [1.0, 0.0, 0.0], 1e-6);
        assert_eq!(unit_or_zero([9e-10, 0.0, 0.0]), [0.0; 3]);
    }

    /// A light whose weight is not a positive number sends no ray, and a share
    /// that is not a number adds nothing.
    #[test]
    fn only_a_positive_finite_weight_counts() {
        let up = [0.0, 1.0, 0.0];
        let clear = light(DirectionKind::Point, [0.0, 2.0, 0.0], [0.0; 3]);
        let mut out_of_range = clear.clone();
        out_of_range.range = 1.0;
        // The power and the luminance are finite, and their product is not.
        let mut endless = clear.clone();
        endless.intensity = 1e30;
        endless.color = [1e30; 3];
        for light in [out_of_range, endless] {
            let sum = light_contribution(&light, [0.0; 3], up, |_, _| {
                panic!("a light without a weight asked for its visibility")
            });
            assert_eq!(sum, [0.0; 3]);
        }
        let sum = light_contribution(&clear, [0.0; 3], up, |_, _| f32::NAN);
        assert_eq!(sum, [0.0; 3]);
    }
}
