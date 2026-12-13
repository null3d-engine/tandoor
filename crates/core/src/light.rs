//! The light model shared by the CPU tests and the GPU kernel.
//!
//! Every light in the bake description carries the values that Blender's Cycles
//! reads. A contribution is the light that leaves a white diffuse surface,
//! which is the irradiance divided by pi. The GPU kernel mirrors these formulas
//! in `trace.wgsl`; the analytic tests in this module pin both.
//!
//! A light is sampled at a point on its emitter: the fixed point of a
//! point-like light, the surface of a sphere for a point or spot light with a
//! radius, the rectangle of an area light, or the fixed direction of a sun. The
//! estimator averages the contribution over emitter samples, so a sized light
//! gives the soft shadow that Cycles gives.

use crate::bake::{BakeDescription, Light, LightKind, LightMode, PageLights, spot_cosines};

/// The circle constant that every light formula uses.
pub const PI: f32 = std::f32::consts::PI;

/// How a light emits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extent {
    /// A fixed point or a fixed direction.
    Delta,
    /// A sphere of the light's radius.
    Sphere,
    /// A rectangle of the light's two sizes.
    Rectangle,
}

/// One light, reduced to the values that the model reads.
#[derive(Debug, Clone)]
pub struct LightRecord {
    /// The light's name, unique in the bake description.
    pub name: String,
    /// The light's kind.
    pub kind: LightKind,
    /// Whether the bake keeps this light's direct light.
    pub mode: LightMode,
    /// The light's world position. A sun ignores it.
    pub position: [f32; 3],
    /// The direction this kind reads: toward a sun, the axis of a spot, or the
    /// emitting normal of an area light. A point light leaves it zero.
    pub direction: [f32; 3],
    /// The light's linear colour.
    pub color: [f32; 3],
    /// The power after the bake gain, in watts.
    pub watts: f32,
    /// The emitting radius in metres.
    pub radius: f32,
    /// The cosine of the spot's outer half-angle.
    pub cos_outer: f32,
    /// The reciprocal of the spot's blend width, or zero for a hard edge.
    pub spot_smooth: f32,
    /// The range cut-off in metres, or zero for no cut.
    pub range: f32,
    /// True when the light casts shadows.
    pub cast_shadows: bool,
    /// An area light's width and height in metres.
    pub area: [f32; 2],
    /// The emitter's shape.
    pub extent: Extent,
    /// The expected contribution at the reference point, used to select lights.
    pub selection: f32,
}

/// The spot cone's attenuation, as Cycles computes it.
///
/// The cone is full inside the outer angle's blend band and zero outside. A
/// zero width is a hard edge.
pub fn spot_attenuation(cos_cone: f32, cos_outer: f32, smooth: f32) -> f32 {
    if smooth <= 0.0 {
        return if cos_cone >= cos_outer { 1.0 } else { 0.0 };
    }
    let x = ((cos_cone - cos_outer) * smooth).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The spot's blend width, which multiplies the cosine distance from the outer
/// edge. Zero means a hard edge.
pub fn spot_smooth_factor(spot_size_deg: f32, spot_blend: f32) -> f32 {
    let (outer, _) = spot_cosines(spot_size_deg, spot_blend);
    let blend = spot_blend.clamp(0.0, 1.0);
    let width = 1.0 - outer;
    if blend <= 0.0 || width <= 1e-6 {
        0.0
    } else {
        1.0 / (width * blend)
    }
}

/// The engine's range window: one inside the cut, falling smoothly to zero at
/// the cut and staying zero beyond it.
pub fn range_window(center_distance: f32, range: f32) -> f32 {
    if range <= 0.0 {
        return 1.0;
    }
    let ratio = center_distance / range;
    let inner = (1.0 - ratio * ratio * ratio * ratio).clamp(0.0, 1.0);
    inner * inner
}

/// Two unit axes that span an area light's rectangle.
///
/// The direction is the emitting normal. The basis is deterministic, so the CPU
/// and the GPU pick the same rectangle for the same normal.
pub fn area_axes(normal: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let normal = normalize_or(normal, [0.0, -1.0, 0.0]);
    let helper = if normal[0].abs() > 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let u = normalize_or(cross(helper, normal), [1.0, 0.0, 0.0]);
    let v = cross(normal, u);
    (u, v)
}

/// The kind's index in the fixed four-way order.
pub fn kind_index(kind: LightKind) -> usize {
    match kind {
        LightKind::Point => 0,
        LightKind::Spot => 1,
        LightKind::Sun => 2,
        LightKind::Area => 3,
    }
}

impl LightRecord {
    /// Sample a point on the emitter.
    ///
    /// The two values are uniform in `[0, 1)`. A delta light always returns its
    /// own position, and a sun returns its position, which the contribution
    /// ignores.
    pub fn sample_emitter(&self, u1: f32, u2: f32) -> [f32; 3] {
        match self.extent {
            Extent::Delta => self.position,
            Extent::Sphere => {
                let z = 1.0 - 2.0 * u1;
                let radius = (1.0 - z * z).max(0.0).sqrt();
                let phi = 2.0 * PI * u2;
                add(
                    self.position,
                    scale([radius * phi.cos(), radius * phi.sin(), z], self.radius),
                )
            }
            Extent::Rectangle => {
                let (u, v) = area_axes(self.direction);
                add(
                    self.position,
                    add(
                        scale(u, (u1 - 0.5) * self.area[0]),
                        scale(v, (u2 - 0.5) * self.area[1]),
                    ),
                )
            }
        }
    }

    /// One emitter sample's contribution to a white surface: irradiance over pi.
    ///
    /// The value is zero when the emitter faces away, when the receiver faces
    /// away, or when a spot or range cut removes it. A sphere sample that faces
    /// away contributes zero, which keeps the average over all attempts exact.
    pub fn contribution_over_pi(
        &self,
        point: [f32; 3],
        normal: [f32; 3],
        emitter: [f32; 3],
    ) -> [f32; 3] {
        if self.watts <= 0.0 {
            return [0.0; 3];
        }
        // An area light with no extent emits nothing; its radiance would be
        // unbounded.
        if self.kind == LightKind::Area && self.extent == Extent::Delta {
            return [0.0; 3];
        }

        if self.kind == LightKind::Sun {
            let cosine = dot(normal, self.direction).max(0.0);
            let value = self.watts / PI * cosine;
            return scale(self.color, value);
        }

        let delta = subtract(emitter, point);
        let distance_squared = dot(delta, delta);
        if distance_squared < 1e-8 {
            return [0.0; 3];
        }
        let distance = distance_squared.sqrt();
        let to_light = scale(delta, 1.0 / distance);
        let cosine = dot(normal, to_light).max(0.0);
        if cosine <= 0.0 {
            return [0.0; 3];
        }

        let mut spot = 1.0;
        if self.kind == LightKind::Spot {
            let cone_cosine = dot(scale(to_light, -1.0), self.direction);
            spot = spot_attenuation(cone_cosine, self.cos_outer, self.spot_smooth);
            if spot <= 0.0 {
                return [0.0; 3];
            }
        }

        let window = range_window(length(subtract(self.position, point)), self.range);
        if window <= 0.0 {
            return [0.0; 3];
        }

        let value = match self.extent {
            Extent::Delta => {
                self.watts / (4.0 * PI * PI * distance_squared) * cosine * spot * window
            }
            Extent::Sphere | Extent::Rectangle => {
                let emitter_normal = if self.extent == Extent::Sphere {
                    normalize_or(subtract(emitter, self.position), self.direction)
                } else {
                    self.direction
                };
                let to_receiver = scale(delta, -1.0 / distance);
                let emitter_cosine = dot(emitter_normal, to_receiver);
                if emitter_cosine <= 0.0 {
                    return [0.0; 3];
                }
                self.watts / (PI * PI) * cosine * emitter_cosine / distance_squared * spot * window
            }
        };
        scale(self.color, value)
    }

    /// The expected contribution at a reference point, used to choose lights.
    ///
    /// The value makes the kinds comparable: a sun's irradiance against a
    /// point's inverse square and an area light's divided square. A spot that
    /// does not reach the reference point weighs less.
    pub fn selection_weight(&self, reference: [f32; 3]) -> f32 {
        let luminance = 0.2126 * self.color[0] + 0.7152 * self.color[1] + 0.0722 * self.color[2];
        if self.watts <= 0.0 || luminance <= 0.0 {
            return 0.0;
        }
        if self.kind == LightKind::Area && self.extent == Extent::Delta {
            return 0.0;
        }
        let distance_squared = length_squared(subtract(self.position, reference))
            .max(self.radius * self.radius)
            .max(1e-4);
        match self.kind {
            LightKind::Sun => self.watts * luminance / PI,
            LightKind::Point | LightKind::Spot => {
                let mut weight = self.watts * luminance / (4.0 * PI * PI * distance_squared);
                if self.kind == LightKind::Spot {
                    let cone_cosine = dot(
                        normalize_or(subtract(reference, self.position), self.direction),
                        self.direction,
                    );
                    weight *=
                        spot_attenuation(cone_cosine, self.cos_outer, self.spot_smooth).max(1e-4);
                }
                weight
            }
            LightKind::Area => self.watts * luminance / (PI * PI * distance_squared),
        }
    }
}

/// Every light in a bake, with the per-kind totals that selection reads.
#[derive(Debug, Clone)]
pub struct LightSet {
    /// The lights, in bake-description order.
    pub lights: Vec<LightRecord>,
    /// The summed selection weight of each kind.
    pub kind_totals: [f32; 4],
    /// The kinds that hold a light with a positive weight, in the fixed order.
    pub used_kinds: Vec<u32>,
}

impl LightSet {
    /// Build the set from every light in a bake description.
    ///
    /// This ignores page selection. A page bake uses
    /// [`build_selected`](Self::build_selected) with the page's
    /// [`lights_for_page`](BakeDescription::lights_for_page) selection; this
    /// method serves tests and whole-rig comparisons.
    pub fn build(bake: &BakeDescription, reference: [f32; 3]) -> Self {
        let lights: Vec<LightRecord> = bake
            .lights
            .iter()
            .map(|light| record(light, bake.settings.gain, bake.resolved_mode(light)))
            .collect();
        Self::from_records(lights, reference)
    }

    /// Build the set from one page's selected lights.
    ///
    /// The selection has already applied the page's group filter and resolved
    /// each light's mode, so the resulting records hold exactly the page's rig.
    pub fn build_selected(selection: &PageLights<'_>, gain: f32, reference: [f32; 3]) -> Self {
        let lights = selection
            .lights
            .iter()
            .zip(&selection.modes)
            .map(|(light, &mode)| record(light, gain, mode))
            .collect();
        Self::from_records(lights, reference)
    }

    /// Fill the per-kind totals that selection reads.
    fn from_records(mut lights: Vec<LightRecord>, reference: [f32; 3]) -> Self {
        let mut kind_totals = [0.0_f32; 4];
        for light in &mut lights {
            light.selection = light.selection_weight(reference);
            kind_totals[kind_index(light.kind)] += light.selection;
        }
        let used_kinds = (0..4_u32)
            .filter(|kind| kind_totals[*kind as usize] > 0.0)
            .collect();

        Self {
            lights,
            kind_totals,
            used_kinds,
        }
    }

    /// The kind that a camera sample's stratum serves.
    ///
    /// The strata take turns, so every kind is sampled at least once whenever
    /// the sample count is at least the kind count.
    pub fn stratum_kind(&self, sample: u32) -> Option<u32> {
        if self.used_kinds.is_empty() {
            return None;
        }
        let slot = sample as usize % self.used_kinds.len();
        Some(self.used_kinds[slot])
    }

    /// Choose a light of one kind, in proportion to its selection weight.
    pub fn choose_in_kind(&self, kind: u32, uniform: f32) -> Option<usize> {
        let total = self.kind_totals[kind as usize];
        if total <= 0.0 {
            return None;
        }
        let target = uniform.clamp(0.0, 0.999_999) * total;
        let mut accumulated = 0.0;
        let mut chosen = None;
        for (index, light) in self.lights.iter().enumerate() {
            if kind_index(light.kind) != kind as usize || light.selection <= 0.0 {
                continue;
            }
            accumulated += light.selection;
            chosen = Some(index);
            if accumulated >= target {
                return Some(index);
            }
        }
        chosen
    }

    /// The weight that turns a chosen light's contribution into an estimate of
    /// its kind's total: the kind's summed weight over the light's weight.
    ///
    /// This reads the page-reference weights. The production estimator selects
    /// at each hit instead; these helpers describe the earlier scheme and let a
    /// test compare the two.
    pub fn stratum_weight(&self, light: usize) -> f32 {
        let record = &self.lights[light];
        if record.selection <= 0.0 {
            0.0
        } else {
            self.kind_totals[kind_index(record.kind)] / record.selection
        }
    }

    /// The summed selection weight of one kind at an arbitrary point.
    ///
    /// A spot that does not reach the point weighs little here even when it
    /// reaches the hit, so the value is computed where the light is evaluated.
    pub fn kind_total_at(&self, kind: u32, point: [f32; 3]) -> f32 {
        self.lights
            .iter()
            .filter(|light| kind_index(light.kind) == kind as usize)
            .map(|light| light.selection_weight(point))
            .sum()
    }

    /// Choose a light of one kind at an arbitrary point.
    ///
    /// Returns the light's index and the reciprocal of the selection density
    /// that produced it. Selecting where the light is evaluated keeps a rare
    /// light's sample near its true contribution, so the indirect clamp acts on
    /// radiance rather than on an inflated inverse weight.
    pub fn choose_in_kind_at(
        &self,
        kind: u32,
        point: [f32; 3],
        uniform: f32,
    ) -> Option<(usize, f32)> {
        let total = self.kind_total_at(kind, point);
        if total <= 0.0 {
            return None;
        }
        let target = uniform.clamp(0.0, 0.999_999) * total;
        let mut accumulated = 0.0;
        let mut chosen = None;
        for (index, light) in self.lights.iter().enumerate() {
            if kind_index(light.kind) != kind as usize {
                continue;
            }
            let weight = light.selection_weight(point);
            if weight <= 0.0 {
                continue;
            }
            accumulated += weight;
            chosen = Some((index, weight));
            if accumulated >= target {
                return Some((index, total / weight));
            }
        }
        chosen.map(|(index, weight)| (index, total / weight))
    }
}

/// The Cycles indirect clamp: scale the whole colour when its summed magnitude
/// passes the limit, so the hue stays.
pub fn clamp_indirect(value: [f32; 3], limit: f32) -> [f32; 3] {
    if limit <= 0.0 {
        return value;
    }
    let magnitude = value[0].abs() + value[1].abs() + value[2].abs();
    if magnitude > limit {
        scale(value, limit / magnitude)
    } else {
        value
    }
}

/// The effective indirect-clamp limit for a bake description's value.
///
/// A description carries the value Blender's scene stores for the clamp, the
/// sidecar value, which is three times the UI value. Cycles multiplies the
/// stored value by three before it clamps, so the effective L1 limit is three
/// times the description's value. Zero stays zero and disables the clamp.
pub fn effective_clamp(clamp: f32) -> f32 {
    clamp * 3.0
}

/// A deterministic random sequence, the same one the kernel runs.
#[derive(Debug, Clone)]
pub struct Random {
    state: u32,
}

impl Random {
    /// Start the sequence from a seed.
    pub fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    /// The next 32-bit value.
    pub fn next_u32(&mut self) -> u32 {
        self.state = self
            .state
            .wrapping_mul(747_796_405)
            .wrapping_add(2_891_336_453);
        let word =
            ((self.state >> ((self.state >> 28) + 4)) ^ self.state).wrapping_mul(277_803_737);
        (word >> 22) ^ word
    }

    /// The next value, uniform in `[0, 1]`.
    pub fn uniform(&mut self) -> f32 {
        self.next_u32() as f32 / 4_294_967_295.0
    }
}

fn record(light: &Light, gain: f32, mode: LightMode) -> LightRecord {
    let (cos_outer, _) = light
        .spot_size_deg
        .map(|degrees| spot_cosines(degrees, light.spot_blend.unwrap_or(0.0)))
        .unwrap_or((0.0, 0.0));
    let spot_smooth = light
        .spot_size_deg
        .map(|degrees| spot_smooth_factor(degrees, light.spot_blend.unwrap_or(0.0)))
        .unwrap_or(0.0);

    let position = light.position.unwrap_or([0.0, 0.0, 0.0]);
    let direction = match light.kind {
        LightKind::Sun => scale(
            normalize_or(
                light.direction.unwrap_or([0.0, -1.0, 0.0]),
                [0.0, -1.0, 0.0],
            ),
            -1.0,
        ),
        LightKind::Spot => normalize_or(
            subtract(light.target.unwrap_or(position), position),
            [0.0, -1.0, 0.0],
        ),
        LightKind::Area => normalize_or(
            light.direction.unwrap_or([0.0, -1.0, 0.0]),
            [0.0, -1.0, 0.0],
        ),
        LightKind::Point => [0.0, 0.0, 0.0],
    };
    let area = light.area.unwrap_or([0.0, 0.0]);
    let extent = match light.kind {
        LightKind::Sun => Extent::Delta,
        LightKind::Area => {
            if area[0] > 0.0 && area[1] > 0.0 {
                Extent::Rectangle
            } else {
                Extent::Delta
            }
        }
        LightKind::Point | LightKind::Spot => {
            if light.radius > 0.0 {
                Extent::Sphere
            } else {
                Extent::Delta
            }
        }
    };
    LightRecord {
        name: light.name.clone(),
        kind: light.kind,
        mode,
        position,
        direction,
        color: light.color,
        watts: light.watts * gain,
        radius: light.radius.max(0.0),
        cos_outer,
        spot_smooth,
        range: light.range.unwrap_or(0.0).max(0.0),
        cast_shadows: light.cast_shadows,
        area,
        extent,
        selection: 0.0,
    }
}

pub(crate) fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn subtract(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn scale(value: [f32; 3], factor: f32) -> [f32; 3] {
    [value[0] * factor, value[1] * factor, value[2] * factor]
}

pub(crate) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(crate) fn length_squared(value: [f32; 3]) -> f32 {
    dot(value, value)
}

pub(crate) fn length(value: [f32; 3]) -> f32 {
    length_squared(value).sqrt()
}

pub(crate) fn normalize_or(value: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let magnitude = length(value);
    if magnitude < 1e-12 {
        fallback
    } else {
        scale(value, 1.0 / magnitude)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bake::{BakeDescription, LightGroup, SceneRef, Settings};
    use std::collections::BTreeMap;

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
            extent: Extent::Delta,
            selection: 0.0,
        }
    }

    fn area_record(size: f32, watts: f32) -> LightRecord {
        LightRecord {
            kind: LightKind::Area,
            direction: [0.0, -1.0, 0.0],
            area: [size, size],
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
        }
    }

    fn spot_light(
        name: &str,
        position: [f32; 3],
        target: [f32; 3],
        spot_size_deg: f32,
        spot_blend: f32,
        watts: f32,
    ) -> Light {
        Light {
            kind: LightKind::Spot,
            target: Some(target),
            spot_size_deg: Some(spot_size_deg),
            spot_blend: Some(spot_blend),
            ..point_light(name, position, watts, None)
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
        let far_value =
            far.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 2.0, 0.0])[0];

        assert_close(near_value, 100.0 / (4.0 * PI * PI), 1e-6);
        assert_close(near_value / far_value, 4.0, 1e-6);
    }

    #[test]
    fn a_sized_point_light_matches_a_point_light() {
        // A sphere emitter's samples, averaged over every attempt, approach the
        // delta light of the same power. The emitter cosine is measured along
        // the line to the receiver, so the distance must divide it.
        let point = record(LightKind::Point, [0.0, 1.5, 0.0], 100.0);
        let mut sphere = point.clone();
        sphere.radius = 0.02;
        sphere.extent = Extent::Sphere;
        let expected =
            point.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], point.position)[0];

        let mut rng = Random::new(3);
        let samples = 1_000_000_u32;
        let mut sum = 0.0_f64;
        for _ in 0..samples {
            let emitter = sphere.sample_emitter(rng.uniform(), rng.uniform());
            sum += f64::from(
                sphere.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], emitter)[0],
            );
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
        let straight =
            light.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0])[0];
        let tilted = light.contribution_over_pi(
            [0.0, 0.0, 0.0],
            [
                std::f32::consts::FRAC_1_SQRT_2,
                std::f32::consts::FRAC_1_SQRT_2,
                0.0,
            ],
            [0.0, 1.0, 0.0],
        )[0];
        let grazing =
            light.contribution_over_pi([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0])[0];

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

    #[test]
    fn a_range_lamp_fades_to_nothing_at_its_cut() {
        assert_close(range_window(0.0, 2.0), 1.0, 1e-6);
        assert_close(range_window(1.0, 2.0), 0.878_906_25, 1e-6);
        assert_eq!(range_window(2.0, 2.0), 0.0);
        assert_eq!(range_window(3.0, 2.0), 0.0);
        assert_eq!(range_window(9.0, 0.0), 1.0, "zero means no cut");

        let mut cut = record(LightKind::Point, [0.0, 1.0, 0.0], 100.0);
        cut.range = 2.0;
        let plain = record(LightKind::Point, [0.0, 1.0, 0.0], 100.0);
        let point = [0.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];
        let cut_value = cut.contribution_over_pi(point, normal, cut.position)[0];
        let plain_value = plain.contribution_over_pi(point, normal, plain.position)[0];
        assert_close(cut_value, plain_value * range_window(1.0, 2.0), 1e-6);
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
            let emitter = light.sample_emitter(rng.uniform(), rng.uniform());
            sum += f64::from(light.contribution_over_pi(point, normal, emitter)[0]);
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
            let emitter = light.sample_emitter(rng.uniform(), rng.uniform());
            if emitter[0] <= edge {
                visible += 1;
            }
        }
        visible as f32 / samples as f32
    }

    #[test]
    fn the_selection_weights_compare_the_kinds() {
        let reference = [0.0, 0.0, 0.0];
        let sun = sun_record([0.0, 1.0, 0.0], 4.0);
        let point = record(LightKind::Point, [2.0, 0.0, 0.0], 800.0);
        let sun_weight = sun.selection_weight(reference);
        let point_weight = point.selection_weight(reference);

        assert_close(sun_weight, 4.0 / PI, 1e-6);
        assert_close(point_weight, 800.0 / (4.0 * PI * PI * 4.0), 1e-5);
        let ratio = point_weight / sun_weight;
        assert!(
            (0.5..10.0).contains(&ratio),
            "the kinds are not comparable: {ratio}"
        );
    }

    #[test]
    fn the_clamp_changes_indirect_only() {
        let groups = vec![LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::DirectIndirect,
        }];
        let mut sun = point_light("sun", [0.0, 0.0, 0.0], 4.0, Some(LightMode::DirectIndirect));
        sun.kind = LightKind::Sun;
        sun.direction = Some([0.0, -1.0, 0.0]);
        sun.position = None;
        sun.group = Some("bake".to_owned());
        let mut point = point_light("point", [0.0, 1.0, 0.0], 400.0, None);
        point.group = Some("bake".to_owned());
        let bake = bake_with(vec![point, sun], groups);

        let set = LightSet::build(&bake, [0.0, 0.0, 0.0]);
        assert_eq!(set.used_kinds.len(), 2, "a point kind and a sun kind");

        let hit = [0.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];
        let contributions: Vec<[f32; 3]> = set
            .lights
            .iter()
            .map(|light| light.contribution_over_pi(hit, normal, light.position))
            .collect();
        assert_close(contributions[0][0], 400.0 / (4.0 * PI * PI), 1e-5);
        assert_close(contributions[1][0], 4.0 / PI, 1e-6);

        let unclamped = stratified_mean(&set, hit, normal, 0.0);
        let clamped = stratified_mean(&set, hit, normal, 1.0);

        let exact_unclamped: f32 = contributions.iter().map(|value| value[0]).sum();
        assert_close(unclamped, exact_unclamped, 1e-4);
        assert!(
            clamped < unclamped * 0.2,
            "the clamp did not bite: {clamped}"
        );

        // The exact clamped expectation: each kind's single light is scaled by
        // the kind's weight over the light's weight, which is one.
        let exact_clamped = 2.0 * clamp_indirect([contributions[0][0]; 3], 1.0)[0];
        assert_close(clamped, exact_clamped, 1e-4);

        let direct_unclamped = direct_estimate(&set, hit, normal);
        let direct_clamped = direct_estimate(&set, hit, normal);
        assert_eq!(direct_unclamped, direct_clamped);
        assert_close(direct_unclamped[0], exact_unclamped, 1e-4);
    }

    #[test]
    fn a_rare_spot_is_not_lost_to_the_clamp() {
        // The dominant spot lights the page-reference point; the rare, brighter
        // spot lights the hit. Weights read at the reference give the rare spot
        // a floor density, so its inverse weight is enormous and the clamp
        // removes it. Weights read at the hit keep its sample near the light it
        // estimates.
        let groups = vec![LightGroup {
            name: "bake".to_owned(),
            mode: LightMode::DirectIndirect,
        }];
        let mut dominant = spot_light(
            "dominant",
            [0.0, 2.0, 0.0],
            [0.0, 0.0, -1.0],
            120.0,
            0.5,
            100.0,
        );
        dominant.group = Some("bake".to_owned());
        let mut rare = spot_light("rare", [0.0, 2.0, 0.0], [0.0, 0.0, 0.0], 10.0, 0.0, 2000.0);
        rare.group = Some("bake".to_owned());
        let bake = bake_with(vec![dominant, rare], groups);
        let set = LightSet::build(&bake, [0.0, 0.0, -1.0]);
        assert_eq!(set.used_kinds, vec![1], "both spots share one kind");

        let hit = [0.0, 0.0, 0.0];
        let normal = [0.0, 1.0, 0.0];
        let exact = selection_expectation(&set, hit, hit, normal, 0.0, true);
        let rare_value = set.lights[1].contribution_over_pi(hit, normal, set.lights[1].position)[0];
        let dominant_value =
            set.lights[0].contribution_over_pi(hit, normal, set.lights[0].position)[0];
        assert!(
            rare_value > dominant_value * 10.0,
            "the rare spot must dominate at the hit: {rare_value} against {dominant_value}"
        );

        // The per-hit sample value is the same whichever spot is chosen here,
        // so its sampled mean is exact. The reference scheme's rare sample has
        // a huge variance, so its expectation is compared analytically.
        let samples = 10_000_u32;
        for limit in [0.0_f32, 100.0, 1.0] {
            let per_hit_expectation = selection_expectation(&set, hit, hit, normal, limit, true);
            let per_hit_mean = simulate_selection(&set, hit, normal, limit, true, samples);
            assert_close3(
                per_hit_mean,
                per_hit_expectation,
                2e-3,
                &format!("per-hit limit {limit}"),
            );
            if limit == 0.0 {
                assert_close3(per_hit_mean, exact, 2e-3, "per-hit unclamped");
                let static_unclamped = selection_expectation(&set, hit, hit, normal, 0.0, false);
                assert_close3(static_unclamped, exact, 2e-3, "reference unclamped");
            }
        }

        // A limit above the physical contributions does not clip the per-hit
        // samples, so the mean is the exact sum. The reference scheme inflates
        // the rare sample and loses it.
        let per_hit_high = selection_expectation(&set, hit, hit, normal, 100.0, true);
        let static_high = selection_expectation(&set, hit, hit, normal, 100.0, false);
        assert_close3(per_hit_high, exact, 2e-3, "per-hit high limit");
        assert!(
            static_high[0] < exact[0] * 0.2,
            "the reference scheme must lose the rare spot: {} against {}",
            static_high[0],
            exact[0]
        );

        // With a clamp that clips physical radiance, the per-hit mean matches
        // the exact clamped expectation.
        let per_hit_low = selection_expectation(&set, hit, hit, normal, 1.0, true);
        let per_hit_low_mean = simulate_selection(&set, hit, normal, 1.0, true, samples);
        assert_close3(per_hit_low_mean, per_hit_low, 2e-3, "per-hit clamped");
    }

    /// The exact mean of a selection scheme, enumerated over its lights.
    fn selection_expectation(
        set: &LightSet,
        weight_point: [f32; 3],
        hit: [f32; 3],
        normal: [f32; 3],
        limit: f32,
        per_hit: bool,
    ) -> [f32; 3] {
        let mut total = [0.0_f32; 3];
        for &kind in &set.used_kinds {
            let weights: Vec<f32> = set
                .lights
                .iter()
                .map(|light| {
                    if kind_index(light.kind) != kind as usize {
                        0.0
                    } else if per_hit {
                        light.selection_weight(weight_point)
                    } else {
                        light.selection
                    }
                })
                .collect();
            let kind_total: f32 = weights.iter().sum();
            if kind_total <= 0.0 {
                continue;
            }
            for (index, light) in set.lights.iter().enumerate() {
                let weight = weights[index];
                if weight <= 0.0 {
                    continue;
                }
                let value = light.contribution_over_pi(hit, normal, light.position);
                let clamped = clamp_indirect(scale(value, kind_total / weight), limit);
                let probability = weight / kind_total;
                for (total, &value) in total.iter_mut().zip(clamped.iter()) {
                    *total += probability * value;
                }
            }
        }
        total
    }

    /// A sampled mean of a selection scheme, for comparison with its exact mean.
    fn simulate_selection(
        set: &LightSet,
        hit: [f32; 3],
        normal: [f32; 3],
        limit: f32,
        per_hit: bool,
        samples: u32,
    ) -> [f32; 3] {
        let mut rng = Random::new(0x00C0_FFEE);
        let mut sums = [[0.0_f64; 3]; 4];
        let mut counts = [0_u32; 4];
        for sample in 0..samples {
            let kind = set.stratum_kind(sample).expect("a kind");
            counts[kind as usize] += 1;
            let chosen = if per_hit {
                set.choose_in_kind_at(kind, hit, rng.uniform())
            } else {
                set.choose_in_kind(kind, rng.uniform())
                    .map(|index| (index, set.stratum_weight(index)))
            };
            let Some((index, weight)) = chosen else {
                continue;
            };
            let light = &set.lights[index];
            let value = scale(
                light.contribution_over_pi(hit, normal, light.position),
                weight,
            );
            let clamped = clamp_indirect(value, limit);
            let sums = &mut sums[kind as usize];
            for (sum, &value) in sums.iter_mut().zip(clamped.iter()) {
                *sum += f64::from(value);
            }
        }
        let mut total = [0.0_f32; 3];
        for &kind in &set.used_kinds {
            let count = counts[kind as usize];
            if count > 0 {
                let kind_sums = &sums[kind as usize];
                for (total, &sum) in total.iter_mut().zip(kind_sums.iter()) {
                    *total += (sum / f64::from(count)) as f32;
                }
            }
        }
        total
    }

    fn assert_close3(actual: [f32; 3], expected: [f32; 3], tolerance: f32, label: &str) {
        for channel in 0..3 {
            let allowed = tolerance * expected[channel].abs().max(1.0);
            assert!(
                (actual[channel] - expected[channel]).abs() <= allowed,
                "{label}: channel {channel} is {} against {}",
                actual[channel],
                expected[channel]
            );
        }
    }

    fn stratified_mean(set: &LightSet, point: [f32; 3], normal: [f32; 3], limit: f32) -> f32 {
        let mut rng = Random::new(0x5EED);
        let samples = 1_000_u32;
        let mut sums = [0.0_f64; 4];
        let mut counts = [0_u32; 4];
        for sample in 0..samples {
            let kind = set.stratum_kind(sample).expect("a kind");
            let light_index = set.choose_in_kind(kind, rng.uniform()).expect("a light");
            let light = &set.lights[light_index];
            let value = light.contribution_over_pi(point, normal, light.position);
            let weight = set.stratum_weight(light_index);
            let scaled = scale(value, weight);
            sums[kind as usize] += f64::from(clamp_indirect(scaled, limit)[0]);
            counts[kind as usize] += 1;
        }
        let mut total = 0.0_f32;
        for kind in &set.used_kinds {
            total += (sums[*kind as usize] / f64::from(counts[*kind as usize])) as f32;
        }
        total
    }

    fn direct_estimate(set: &LightSet, point: [f32; 3], normal: [f32; 3]) -> [f32; 3] {
        let mut total = [0.0_f32; 3];
        for light in &set.lights {
            if light.mode != LightMode::DirectIndirect || light.watts <= 0.0 {
                continue;
            }
            let emitter = light.position;
            let value = light.contribution_over_pi(point, normal, emitter);
            total = add(total, value);
        }
        total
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

    #[test]
    fn an_area_basis_is_deterministic() {
        let normal = [0.0, -1.0, 0.0];
        let (u, v) = area_axes(normal);
        assert_close(dot(u, v), 0.0, 1e-6);
        assert_close(dot(u, normal), 0.0, 1e-6);
        assert_close(dot(v, normal), 0.0, 1e-6);
        assert_close(length(u), 1.0, 1e-6);
        assert_close(length(v), 1.0, 1e-6);
        assert_eq!(area_axes(normal), (u, v));
    }
}
