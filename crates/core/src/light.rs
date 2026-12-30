//! The light model shared by the CPU tests and the GPU kernel.
//!
//! Every light in the bake description carries the values that Blender's Cycles
//! reads. A contribution is the light that leaves a white diffuse surface,
//! which is the irradiance divided by pi. The GPU kernel mirrors these formulas
//! in `trace.wgsl`; the analytic tests in this module pin both.
//!
//! A light is sampled at a point on its emitter in solid angle: the fixed point
//! of a point-like light, the visible cone of a sphere for a point or spot
//! light with a radius, the uniform rectangle of an area light converted from
//! area to solid angle, or the fixed direction of a sun. The selection density
//! comes from the Cycles-equivalent light tree in `light_tree`.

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

/// One sample on a light's emitter, with the solid-angle PDF that produced it.
///
/// The contribution is `strength * eval_fac * attenuation * cos / (pi * pdf)`,
/// matching Cycles' `light_sample` result where `pdf` is the emitter's
/// solid-angle density before the selection density is multiplied in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmitterSample {
    /// The sampled point on the emitter, which the shadow ray aims at.
    pub position: [f32; 3],
    /// The unit direction from the shading point toward the light.
    pub direction: [f32; 3],
    /// The distance to the sampled point, or infinity for a sun.
    pub distance: f32,
    /// The emitter normal at the sampled point.
    pub emitter_normal: [f32; 3],
    /// The solid-angle density of the emitter distribution.
    pub pdf: f32,
    /// The radiance conversion factor: emitted radiance is `strength * eval_fac`.
    pub eval_fac: f32,
    /// The spot or spread attenuation at the sample.
    pub attenuation: f32,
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
    /// The range cut-off in metres. Cycles ignores it and the light model
    /// does not apply it; the field is kept for the description schema.
    pub range: f32,
    /// True when the light casts shadows.
    pub cast_shadows: bool,
    /// An area light's width and height in metres.
    pub area: [f32; 2],
    /// The unit direction of an area light's width side, in the lamp's plane.
    /// Every other kind leaves it zero.
    pub width_axis: [f32; 3],
    /// The emitter's shape.
    pub extent: Extent,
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

/// The horizontal length of a unit direction below which an area light counts
/// as pointing straight up or down.
const VERTICAL_LIMIT: f32 = 1e-4;

/// The unit direction of an area light's width side, in the lamp's plane.
///
/// `direction` is the emitting normal. `width` is the direction that the
/// description gives the side; its part along the normal does not count. With
/// no such direction the side is horizontal, and along x for a lamp that points
/// straight up or down. Blender turns a lamp that has no roll the same way.
///
/// This is the one definition of a rectangle's sides: the light tree, both ways
/// to sample the lamp and the direction map read its result.
pub fn area_width_axis(direction: [f32; 3], width: Option<[f32; 3]>) -> [f32; 3] {
    let normal = normalize_or(direction, [0.0, -1.0, 0.0]);
    let along = |side: [f32; 3]| {
        let side = subtract(side, scale(normal, dot(side, normal)));
        normalize_or(side, [0.0; 3])
    };
    if let Some(width) = width {
        return along(normalize_or(width, [0.0; 3]));
    }
    let horizontal = [-normal[2], 0.0, normal[0]];
    if length(horizontal) < VERTICAL_LIMIT {
        along([1.0, 0.0, 0.0])
    } else {
        along(horizontal)
    }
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
    /// Sample the emitter with the Cycles distribution for its kind.
    ///
    /// Point and spot lights with a radius sample the visible cone of their
    /// sphere and report the solid-angle density; radius-zero lights use their
    /// fixed point with the area-to-solid-angle density; area lights sample
    /// their rectangle uniformly and convert the area density to solid angle;
    /// a sun returns its fixed direction. None means the sample cannot
    /// contribute (behind the emitter, or outside a spot cone).
    pub fn sample(
        &self,
        point: [f32; 3],
        normal: [f32; 3],
        u1: f32,
        u2: f32,
        has_transmission: bool,
    ) -> Option<EmitterSample> {
        let u1 = u1.clamp(0.0, 1.0);
        let u2 = u2.clamp(0.0, 1.0);
        if self.watts <= 0.0 {
            return None;
        }
        match self.kind {
            LightKind::Sun => Some(EmitterSample {
                position: self.position,
                direction: normalize_or(self.direction, [0.0, 0.0, 1.0]),
                distance: f32::INFINITY,
                emitter_normal: scale(normalize_or(self.direction, [0.0, 0.0, 1.0]), -1.0),
                pdf: 1.0,
                eval_fac: 1.0,
                attenuation: 1.0,
            }),
            LightKind::Point | LightKind::Spot if self.extent == Extent::Sphere => {
                self.sample_sphere(point, normal, u1, u2, has_transmission)
            }
            LightKind::Area if self.extent == Extent::Rectangle => {
                self.sample_rectangle(point, u1, u2)
            }
            LightKind::Point | LightKind::Spot => self.sample_delta(point, has_transmission),
            LightKind::Area => None,
        }
    }

    /// The width and height sides of an area light's rectangle, as vectors of
    /// their full length.
    pub fn area_sides(&self) -> ([f32; 3], [f32; 3]) {
        let normal = normalize_or(self.direction, [0.0, -1.0, 0.0]);
        (
            scale(self.width_axis, self.area[0]),
            scale(cross(normal, self.width_axis), self.area[1]),
        )
    }

    /// True when a point lies inside the light's emitting sphere.
    fn encloses(&self, point: [f32; 3]) -> bool {
        self.extent == Extent::Sphere
            && length_squared(subtract(point, self.position)) <= self.radius * self.radius
    }

    /// The share of the light that leaves it toward a point, along a direction
    /// from the point to the light.
    ///
    /// Only a spot has a cone, and the cone limits what its sphere sends
    /// outward: a point inside the sphere sees the whole emission in every
    /// direction.
    fn attenuation(&self, point: [f32; 3], direction: [f32; 3]) -> f32 {
        if self.kind != LightKind::Spot || self.encloses(point) {
            return 1.0;
        }
        let cone_cosine = dot(scale(direction, -1.0), self.direction);
        spot_attenuation(cone_cosine, self.cos_outer, self.spot_smooth)
    }

    /// Sample a fixed point emitter with no radius.
    fn sample_delta(&self, point: [f32; 3], _has_transmission: bool) -> Option<EmitterSample> {
        let delta = subtract(self.position, point);
        let distance_squared = length_squared(delta);
        let distance = distance_squared.sqrt();
        if distance < SHORTEST_LENGTH {
            return None;
        }
        let direction = scale(delta, 1.0 / distance);
        let attenuation = self.attenuation(point, direction);
        if attenuation <= 0.0 {
            return None;
        }
        Some(EmitterSample {
            position: self.position,
            direction,
            distance,
            emitter_normal: scale(direction, -1.0),
            pdf: distance_squared,
            eval_fac: 1.0 / (4.0 * PI),
            attenuation,
        })
    }

    /// Sample a finite sphere emitter with Cycles' uniform cone distribution.
    fn sample_sphere(
        &self,
        point: [f32; 3],
        normal: [f32; 3],
        u1: f32,
        u2: f32,
        has_transmission: bool,
    ) -> Option<EmitterSample> {
        let radius = self.radius;
        if radius <= 0.0 {
            return None;
        }
        let r_sq = radius * radius;
        let light_to_point = subtract(point, self.position);
        let d_sq = length_squared(light_to_point);
        let d = d_sq.sqrt();
        if d.max(radius) < SHORTEST_LENGTH {
            return None;
        }
        // The centre has no direction to the point. It sees the sphere at one
        // distance on every side, which a zero vector gives below.
        let light_n = normalize_or(light_to_point, [0.0; 3]);
        let eval_fac = 1.0 / (4.0 * PI * PI * r_sq);
        if d_sq > r_sq {
            let one_minus_cos = sin_sqr_to_one_minus_cos(r_sq / d_sq);
            let axis = scale(light_n, -1.0);
            let (direction, cos_theta, pdf) = sample_uniform_cone(axis, one_minus_cos, u1, u2);
            let inside = (r_sq - d_sq + d_sq * cos_theta * cos_theta).max(0.0);
            let t = d * cos_theta - inside.sqrt();
            if t <= 0.0 || t.is_nan() {
                return None;
            }
            let hit = add(point, scale(direction, t));
            let emitter_normal = normalize_or(subtract(hit, self.position), direction);
            let position = add(self.position, scale(emitter_normal, radius));
            let attenuation = self.attenuation(point, direction);
            if attenuation <= 0.0 {
                return None;
            }
            Some(EmitterSample {
                position,
                direction,
                distance: t,
                emitter_normal,
                pdf,
                eval_fac,
                attenuation,
            })
        } else {
            let (direction, pdf) = if has_transmission {
                (sample_uniform_sphere(u1, u2), 1.0 / (4.0 * PI))
            } else {
                sample_cosine_hemisphere(normal, u1, u2)
            };
            let cos_theta = -dot(direction, light_n);
            let inside = (r_sq - d_sq + d_sq * cos_theta * cos_theta).max(0.0);
            let t = d * cos_theta + inside.sqrt();
            if t <= 0.0 || t.is_nan() {
                return None;
            }
            let hit = add(point, scale(direction, t));
            let emitter_normal = normalize_or(subtract(hit, self.position), direction);
            let position = add(self.position, scale(emitter_normal, radius));
            Some(EmitterSample {
                position,
                direction,
                distance: t,
                emitter_normal,
                pdf,
                eval_fac,
                attenuation: self.attenuation(point, direction),
            })
        }
    }

    /// Sample an area light's rectangle uniformly in area and convert the
    /// density to solid angle.
    fn sample_rectangle(&self, point: [f32; 3], u1: f32, u2: f32) -> Option<EmitterSample> {
        let area = self.area[0] * self.area[1];
        if area <= 0.0 {
            return None;
        }
        let (width, height) = self.area_sides();
        let position = add(
            self.position,
            add(scale(width, u1 - 0.5), scale(height, u2 - 0.5)),
        );
        let delta = subtract(position, point);
        let distance_squared = length_squared(delta);
        let distance = distance_squared.sqrt();
        if distance < SHORTEST_LENGTH {
            return None;
        }
        let direction = scale(delta, 1.0 / distance);
        let emitter_normal = normalize_or(self.direction, [0.0, -1.0, 0.0]);
        let emitter_cosine = dot(emitter_normal, scale(direction, -1.0));
        if emitter_cosine <= 0.0 {
            return None;
        }
        let pdf = distance_squared / (area * emitter_cosine);
        Some(EmitterSample {
            position,
            direction,
            distance,
            emitter_normal,
            pdf,
            eval_fac: 1.0 / (PI * area),
            attenuation: 1.0,
        })
    }

    /// The emitted radiance of one sample, in linear RGB.
    pub fn emitted_radiance(&self, sample: &EmitterSample) -> [f32; 3] {
        scale(
            self.color,
            self.watts * sample.eval_fac * sample.attenuation,
        )
    }

    /// One emitter sample's contribution to a white surface: irradiance over pi.
    ///
    /// The emitter's own PDF divides the sample, so the caller supplies the
    /// selection PDF separately.
    pub fn sampled_contribution_over_pi(
        &self,
        _point: [f32; 3],
        normal: [f32; 3],
        sample: &EmitterSample,
    ) -> [f32; 3] {
        if self.watts <= 0.0 || sample.pdf <= 0.0 {
            return [0.0; 3];
        }
        let cosine = dot(normal, sample.direction).max(0.0);
        if cosine <= 0.0 {
            return [0.0; 3];
        }
        let value = self.watts * sample.eval_fac * sample.attenuation * cosine / (PI * sample.pdf);
        scale(self.color, value)
    }

    /// The emitter's solid-angle PDF for a hit or direction at a shading point.
    ///
    /// This is the density of the NEE distribution for the emitted direction,
    /// used as the light side of the MIS balance for a forward hit.
    pub fn emitter_pdf_solid(
        &self,
        point: [f32; 3],
        normal: [f32; 3],
        emitter_point: [f32; 3],
        has_transmission: bool,
    ) -> f32 {
        if self.watts <= 0.0 {
            return 0.0;
        }
        let delta = subtract(emitter_point, point);
        let distance_squared = length_squared(delta);
        let distance = distance_squared.sqrt();
        if distance < SHORTEST_LENGTH {
            return 0.0;
        }
        let direction = scale(delta, 1.0 / distance);
        match self.kind {
            LightKind::Sun => 1.0,
            LightKind::Point | LightKind::Spot if self.extent == Extent::Sphere => {
                let radius = self.radius;
                let r_sq = radius * radius;
                let d_sq = length_squared(subtract(point, self.position));
                if d_sq > r_sq {
                    let one_minus_cos = sin_sqr_to_one_minus_cos(r_sq / d_sq);
                    1.0 / (2.0 * PI * one_minus_cos)
                } else if has_transmission {
                    1.0 / (4.0 * PI)
                } else {
                    dot(normal, direction).max(0.0) / PI
                }
            }
            LightKind::Area if self.extent == Extent::Rectangle => {
                let area = self.area[0] * self.area[1];
                if area <= 0.0 {
                    return 0.0;
                }
                let emitter_normal = normalize_or(self.direction, [0.0, -1.0, 0.0]);
                let emitter_cosine = dot(emitter_normal, scale(direction, -1.0));
                if emitter_cosine <= 0.0 {
                    0.0
                } else {
                    distance_squared / (area * emitter_cosine)
                }
            }
            _ => distance_squared,
        }
    }

    /// One emitter sample's contribution to a white surface: irradiance over pi.
    ///
    /// The value is zero when the emitter faces away, when the receiver faces
    /// away, or when a spot removes it. A sphere sample that faces away
    /// contributes zero, which keeps the average over all attempts exact.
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
        let distance = distance_squared.sqrt();
        if distance < SHORTEST_LENGTH {
            return [0.0; 3];
        }
        let to_light = scale(delta, 1.0 / distance);
        let cosine = dot(normal, to_light).max(0.0);
        if cosine <= 0.0 {
            return [0.0; 3];
        }

        let spot = self.attenuation(point, to_light);
        if spot <= 0.0 {
            return [0.0; 3];
        }

        let value = match self.extent {
            Extent::Delta => self.watts / (4.0 * PI * PI * distance_squared) * cosine * spot,
            Extent::Sphere | Extent::Rectangle => {
                // A sphere sends its light outward, and inward to a point that
                // it encloses.
                let emitter_normal = if self.encloses(point) {
                    normalize_or(subtract(self.position, emitter), self.direction)
                } else if self.extent == Extent::Sphere {
                    normalize_or(subtract(emitter, self.position), self.direction)
                } else {
                    self.direction
                };
                let to_receiver = scale(delta, -1.0 / distance);
                let emitter_cosine = dot(emitter_normal, to_receiver);
                if emitter_cosine <= 0.0 {
                    return [0.0; 3];
                }
                self.watts / (PI * PI) * cosine * emitter_cosine / distance_squared * spot
            }
        };
        scale(self.color, value)
    }
}

/// Every light in a bake, with the light tree built from it.
#[derive(Debug, Clone)]
pub struct LightSet {
    /// The lights, in bake-description order.
    pub lights: Vec<LightRecord>,
    /// The Cycles-equivalent light tree over the contributing lights.
    pub tree: crate::light_tree::LightTree,
}

impl LightSet {
    /// Build the set from every light in a bake description.
    ///
    /// This ignores page selection. A page bake uses
    /// [`build_selected`](Self::build_selected) with the page's
    /// [`lights_for_page`](BakeDescription::lights_for_page) selection; this
    /// method serves tests and whole-rig comparisons.
    pub fn build(bake: &BakeDescription, _reference: [f32; 3]) -> Self {
        let lights: Vec<LightRecord> = bake
            .lights
            .iter()
            .map(|light| record(light, bake.settings.gain, bake.resolved_mode(light)))
            .collect();
        Self::from_records(lights)
    }

    /// Build the set from one page's selected lights.
    ///
    /// The selection has already applied the page's group filter and resolved
    /// each light's mode, so the resulting records hold exactly the page's rig.
    pub fn build_selected(selection: &PageLights<'_>, gain: f32, _reference: [f32; 3]) -> Self {
        let lights = selection
            .lights
            .iter()
            .zip(&selection.modes)
            .map(|(light, &mode)| record(light, gain, mode))
            .collect();
        Self::from_records(lights)
    }

    /// Build the light tree over the records.
    fn from_records(lights: Vec<LightRecord>) -> Self {
        let tree = crate::light_tree::LightTree::build(&lights);
        Self { lights, tree }
    }
}

/// The power heuristic used by Cycles for multiple importance sampling.
pub fn power_heuristic(primary: f32, secondary: f32) -> f32 {
    let primary_sq = primary * primary;
    let secondary_sq = secondary * secondary;
    let total = primary_sq + secondary_sq;
    if total > 0.0 { primary_sq / total } else { 0.0 }
}

/// Whether a light's emitter is finite and takes part in forward-hit MIS.
///
/// Cycles sets `SHADER_USE_MIS` on a radius-sampled point or spot light and on
/// a non-degenerate area light; delta lamps and suns do not intersect a path
/// and always carry weight one.
pub fn has_emitter_mis(light: &LightRecord) -> bool {
    light.kind != LightKind::Sun && light.extent != Extent::Delta
}

pub use crate::light_tree::{LightTree, LightTreeEmitter, LightTreeNode, LightTreeSample};

/// The indirect clamp: scale the whole colour when its summed magnitude passes
/// the limit, so the hue stays.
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
/// A description carries the value on the scale of a Blender scene's setting:
/// the average of the three channels. The limit on their sum is three times
/// that. The kernel applies it to the incident light over pi, without the
/// receiver's colour, while Blender applies it after that colour, so the same
/// value cuts more here the darker the receiver is. Zero stays zero and
/// disables the clamp.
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
    let width_axis = match light.kind {
        LightKind::Area => area_width_axis(direction, light.width_direction),
        LightKind::Point | LightKind::Spot | LightKind::Sun => [0.0; 3],
    };
    // An emitter below the shortest length has no size. The limit is the one of
    // a direction, and it keeps every square and its inverse in the range of f32.
    let has_size = |length: f32| length >= SHORTEST_LENGTH;
    let extent = match light.kind {
        LightKind::Sun => Extent::Delta,
        LightKind::Area => {
            if area.into_iter().all(has_size) {
                Extent::Rectangle
            } else {
                Extent::Delta
            }
        }
        LightKind::Point | LightKind::Spot => {
            if has_size(light.radius) {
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
        radius: Some(light.radius)
            .filter(|radius| has_size(*radius))
            .unwrap_or(0.0),
        cos_outer,
        spot_smooth,
        range: light.range.unwrap_or(0.0).max(0.0),
        cast_shadows: light.cast_shadows,
        area,
        width_axis,
        extent,
    }
}

/// `sin_sqr_to_one_minus_cos` from Cycles: `1 - cos` from `sin^2`.
pub fn sin_sqr_to_one_minus_cos(sin_sqr: f32) -> f32 {
    let value = sin_sqr.clamp(0.0, 1.0);
    value / (1.0 + (1.0 - value).max(0.0).sqrt())
}

/// Sample a uniform disk point in [0, 1]^2 with polar coordinates.
fn sample_disk(u1: f32, u2: f32) -> [f32; 2] {
    let radius = u1.sqrt();
    let phi = 2.0 * PI * u2;
    [radius * phi.cos(), radius * phi.sin()]
}

/// Sample a direction uniformly in a cone around `axis`.
///
/// `one_minus_cos_angle` is `1 - cos(angle)`, which avoids cancellation at
/// small cone angles. The returned density is per solid angle.
pub fn sample_uniform_cone(
    axis: [f32; 3],
    one_minus_cos_angle: f32,
    u1: f32,
    u2: f32,
) -> ([f32; 3], f32, f32) {
    if one_minus_cos_angle > 0.0 {
        let xy = sample_disk(u1, u2);
        let r2 = xy[0] * xy[0] + xy[1] * xy[1];
        let cos_theta = 1.0 - r2 * one_minus_cos_angle;
        let scale_factor = (one_minus_cos_angle * (2.0 - one_minus_cos_angle * r2))
            .max(0.0)
            .sqrt();
        let (tangent, bitangent) = orthonormals(axis);
        let direction = normalize_or(
            add(
                add(
                    scale(tangent, xy[0] * scale_factor),
                    scale(bitangent, xy[1] * scale_factor),
                ),
                scale(axis, cos_theta),
            ),
            axis,
        );
        let pdf = 1.0 / (2.0 * PI * one_minus_cos_angle);
        (direction, cos_theta, pdf)
    } else {
        (axis, 1.0, 1.0)
    }
}

/// Two unit vectors across a unit axis, for the directions around it.
pub fn orthonormals(normal: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    let helper = if normal[0].abs() > 0.9 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let tangent = normalize_or(cross(helper, normal), [1.0, 0.0, 0.0]);
    let bitangent = cross(normal, tangent);
    (tangent, bitangent)
}

/// Sample a unit vector uniformly over the sphere.
pub fn sample_uniform_sphere(u1: f32, u2: f32) -> [f32; 3] {
    let z = 1.0 - 2.0 * u1.clamp(0.0, 1.0);
    let radius = (1.0 - z * z).max(0.0).sqrt();
    let phi = 2.0 * PI * u2.clamp(0.0, 1.0);
    [radius * phi.cos(), radius * phi.sin(), z]
}

/// Sample a cosine-weighted direction around a normal.
pub fn sample_cosine_hemisphere(normal: [f32; 3], u1: f32, u2: f32) -> ([f32; 3], f32) {
    let radius = u1.clamp(0.0, 1.0).sqrt();
    let phi = 2.0 * PI * u2.clamp(0.0, 1.0);
    let x = radius * phi.cos();
    let y = radius * phi.sin();
    let z = (1.0 - u1.clamp(0.0, 1.0)).max(0.0).sqrt();
    let (tangent, bitangent) = orthonormals(normal);
    let direction = normalize_or(
        add(
            add(scale(tangent, x), scale(bitangent, y)),
            scale(normal, z),
        ),
        normal,
    );
    (direction, z / PI)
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

/// A vector shorter than this has no direction. A lamp sample that is nearer
/// than this, in metres, is at the shading point itself and gives it no light.
pub(crate) const SHORTEST_LENGTH: f32 = 1e-12;

pub(crate) fn normalize_or(value: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let magnitude = length(value);
    if magnitude < SHORTEST_LENGTH {
        fallback
    } else {
        scale(value, 1.0 / magnitude)
    }
}

#[cfg(test)]
mod tests;
