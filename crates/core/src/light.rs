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
        if self.kind == LightKind::Area && self.extent == Extent::Delta {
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
        if distance_squared < 1e-12 {
            return None;
        }
        let distance = distance_squared.sqrt();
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
        if d_sq < 1e-12 {
            return None;
        }
        let d = d_sq.sqrt();
        let light_n = scale(light_to_point, 1.0 / d);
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
        if distance_squared < 1e-12 {
            return None;
        }
        let distance = distance_squared.sqrt();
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
        if distance_squared < 1e-12 {
            return 0.0;
        }
        let distance = distance_squared.sqrt();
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
        if distance_squared < 1e-8 {
            return [0.0; 3];
        }
        let distance = distance_squared.sqrt();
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
        let far_value =
            far.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 2.0, 0.0])[0];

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
        let expected =
            point.contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], point.position)[0];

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
            let value =
                sphere.sampled_contribution_over_pi([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], &sample);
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
}
