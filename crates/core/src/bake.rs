//! The versioned bake description.
//!
//! glTF carries the geometry, the materials and the light-map coordinates. It
//! cannot carry which objects are targets, which only block light, the
//! bake-only lights, the light groups, the direction light set, or the Cycles
//! equivalent settings. This document carries them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::document::{self, Misspelling, UnknownField};
use crate::light::{SHORTEST_LENGTH, cross, length, normalize_or};
use crate::names::did_you_mean;
use crate::scene::Scene;

/// The schema version this crate reads and writes.
pub const SCHEMA_VERSION: u32 = 0;

/// The most checked secondary hits one sample path can make in one bounce: a
/// full transparent march plus the shaded surface. It mirrors the kernel's
/// transparent-hit limit.
pub const FOOTPRINT_HITS_PER_BOUNCE: u64 = 17;

/// The largest count one 32-bit footprint counter holds before it wraps.
///
/// The tracer splits a dispatch so a target's real count stays inside a word.
/// A description whose sample count alone would pass this needs more than one
/// word for one texel, which no dispatch split can fix, so validation refuses
/// it.
pub const MAX_FOOTPRINT_HITS_PER_TEXEL: u64 = u32::MAX as u64;

/// A bake description, as JSON beside the scene.
///
/// The scene, the pages, the material overrides and the settings refuse an
/// unknown member. [`BakeDescription::read`] lists the unknown members of the
/// other objects, so a misspelt name is never a silent default.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BakeDescription {
    /// The document's schema version. This crate reads version 0.
    pub schema_version: u32,
    /// The glTF scene and the scale of its world.
    pub scene: SceneRef,
    /// One atlas page per output map.
    #[serde(default)]
    pub pages: Vec<Page>,
    /// Every light in the scene, including bake-only lights.
    #[serde(default)]
    pub lights: Vec<Light>,
    /// The light groups and whether each holds direct light.
    #[serde(default)]
    pub groups: Vec<LightGroup>,
    /// The lights that build the direction map, when the bake makes one.
    #[serde(default)]
    pub direction: Option<DirectionSpec>,
    /// Material input overrides keyed by material name.
    #[serde(default)]
    pub materials: BTreeMap<String, MaterialOverride>,
    /// The sampling and tracing settings.
    #[serde(default)]
    pub settings: Settings,
    /// Source hashes that a pipeline records and checks.
    #[serde(default)]
    pub sources: BTreeMap<String, String>,
}

/// The scene file and the working unit scale.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SceneRef {
    /// The glTF file, relative to the bake description.
    pub file: String,
    /// The metres that one scene unit holds. glTF counts metres, so this is 1
    /// unless the export used another unit.
    #[serde(default = "one")]
    pub unit_scale: f32,
}

/// One light-map page.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Page {
    /// The page's name, such as `atlas` or `detail`.
    pub name: String,
    /// The radiance atlas's texels across.
    pub width: u32,
    /// The radiance atlas's texels down.
    pub height: u32,
    /// The texture coordinate set that holds the light-map coordinates.
    #[serde(default = "one_u32")]
    pub uv_set: u32,
    /// The further page sides that a consumer samples, such as a half-size
    /// direction level. Empty audits only the shipped size.
    #[serde(default)]
    pub sampled_sizes: Vec<u32>,
    /// The chart margin required at each sampled page size, in that size's
    /// texel steps. A size not listed uses the audit's default margin; an empty
    /// map uses the default at every size. A repeated size and an unknown page
    /// field are refused when the description is read.
    #[serde(default, deserialize_with = "deserialize_chart_margin_texels")]
    pub chart_margin_texels: BTreeMap<u32, f32>,
    /// The glTF node names that take light.
    #[serde(default)]
    pub targets: Vec<String>,
    /// The node names that only block or bounce light.
    #[serde(default)]
    pub blockers: Vec<String>,
    /// The target node names that cast no shadow.
    #[serde(default)]
    pub no_shadow_cast: Vec<String>,
    /// The light groups the page bakes. An empty list means every light,
    /// whether it belongs to a group or not, which keeps a description that
    /// predates this field using the whole rig.
    ///
    /// When the page names groups, a light joins the page only when it names
    /// one of them. A light outside every group belongs to no group and is not
    /// selected; the selection records it so the bake can report the loss.
    #[serde(default)]
    pub light_groups: Vec<String>,
    /// How the page's material textures filter their texels.
    ///
    /// The default level-zero encoded bilinear mode matches the Cycles
    /// reference bake. Trilinear and anisotropic modes opt into encoded-space
    /// mip chains and UV-differential level selection. A glTF sampler that
    /// asks for point sampling overrides a slot to nearest.
    #[serde(default)]
    pub filter: crate::texture::TextureFilter,
    /// The placement that maps this page's GLB frame to the engine's world, as
    /// one row-major 4x4 matrix with the translation in the last column. It
    /// applies to the direction map only: radiance is UV-based and needs no
    /// frame. It composes after every per-prop placement the GLB already
    /// carries. The map applies the normalised rotation, because a uniform
    /// scale in the matrix must not scale the vector; a consumer that applies
    /// the raw matrix must normalise the result. None is the identity.
    #[serde(default)]
    pub placement: Option<[[f32; 4]; 4]>,
}

impl Page {
    /// The chart margin this page requires at one sampled size, in that size's
    /// texels. A size the page does not list uses the audit's default.
    pub fn chart_margin_at(&self, size: u32) -> f32 {
        self.chart_margin_texels
            .get(&size)
            .copied()
            .unwrap_or(crate::raster::MARGIN_TEXELS)
    }
}

/// Read the per-size chart margin, refusing a size named twice.
///
/// The map is a JSON object whose keys are page sizes. A standard map read
/// keeps the last value of a repeated key without saying so, which would make
/// a duplicate silent.
fn deserialize_chart_margin_texels<'de, D>(deserializer: D) -> Result<BTreeMap<u32, f32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct MarginVisitor;

    impl<'de> serde::de::Visitor<'de> for MarginVisitor {
        type Value = BTreeMap<u32, f32>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a map from sampled page size to a margin in texels")
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut margins = BTreeMap::new();
            while let Some((size, margin)) = map.next_entry::<u32, f32>()? {
                if margins.insert(size, margin).is_some() {
                    return Err(serde::de::Error::custom(format!(
                        "chartMarginTexels names size {size} more than once"
                    )));
                }
            }
            Ok(margins)
        }
    }

    deserializer.deserialize_map(MarginVisitor)
}

/// A light, with Blender-equivalent values so a Cycles bake can be reproduced.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Light {
    /// The light's name, unique in the document.
    pub name: String,
    /// The light's kind.
    pub kind: LightKind,
    /// The light group that owns the light.
    #[serde(default)]
    pub group: Option<String>,
    /// The light's mode. It falls back to the group's mode.
    #[serde(default)]
    pub mode: Option<LightMode>,
    /// The world position of a point, spot or area light, in scene units.
    #[serde(default)]
    pub position: Option<[f32; 3]>,
    /// The world point a spot light aims at, in scene units.
    #[serde(default)]
    pub target: Option<[f32; 3]>,
    /// The direction that a sun light travels, in the scene's frame.
    #[serde(default)]
    pub direction: Option<[f32; 3]>,
    /// The light's linear colour.
    #[serde(default = "white")]
    pub color: [f32; 3],
    /// The light's radiant power in watts, as Blender stores it.
    pub watts: f32,
    /// The emitting radius in metres. Zero is a point-size emitter.
    #[serde(default)]
    pub radius: f32,
    /// The spot's full cone angle in degrees.
    #[serde(default)]
    pub spot_size_deg: Option<f32>,
    /// The spot's blend, from 0 for a hard edge to 1 for a soft one.
    #[serde(default)]
    pub spot_blend: Option<f32>,
    /// The range cut-off in metres. Cycles ignores it; the field is kept so a
    /// baker can offer the engine's live-light behaviour.
    #[serde(default)]
    pub range: Option<f32>,
    /// True when the light casts shadows.
    #[serde(default = "truth")]
    pub cast_shadows: bool,
    /// An area light's width and height, in scene units.
    #[serde(default)]
    pub area: Option<[f32; 2]>,
    /// The direction of an area light's width side, in the scene's frame. Only
    /// its part in the lamp's plane counts. Without it the width is horizontal,
    /// and along x for a lamp that points straight up or down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width_direction: Option<[f32; 3]>,
}

/// The smallest sine of the angle between an area light's direction and its
/// width direction, about a tenth of a degree. Below it the width's part in the
/// lamp's plane is rounding, not a direction.
const MIN_WIDTH_SINE: f32 = 2e-3;

impl Light {
    /// What is wrong with the light's width direction, if anything.
    ///
    /// A value that is not finite is reported with the light's other vectors.
    fn width_direction_problem(&self) -> Option<String> {
        let width = self.width_direction?;
        let name = &self.name;
        if self.kind != LightKind::Area {
            return Some(format!(
                "light {name} has a widthDirection, which only an area light takes"
            ));
        }
        if width.iter().any(|value| !value.is_finite()) {
            return None;
        }
        let width = normalize_or(width, [0.0; 3]);
        if width == [0.0; 3] {
            return Some(format!("light {name} has a widthDirection of no length"));
        }
        let normal = normalize_or(self.direction.unwrap_or([0.0, -1.0, 0.0]), [0.0, -1.0, 0.0]);
        (length(cross(width, normal)) < MIN_WIDTH_SINE).then(|| {
            format!(
                "light {name} has a widthDirection along its direction; the width lies across it"
            )
        })
    }
}

/// How a light emits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LightKind {
    Point,
    Spot,
    Sun,
    Area,
}

/// Whether a light group contributes direct light to the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LightMode {
    /// The engine draws the light live; the bake keeps only its indirect light.
    Indirect,
    /// The light exists only in the bake; the bake keeps its direct and
    /// indirect light.
    DirectIndirect,
}

impl LightMode {
    /// The mode's name, as the schema spells it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Indirect => "indirect",
            Self::DirectIndirect => "direct-indirect",
        }
    }
}

/// The cosines of a spot light's outer and inner half-angles.
///
/// Cycles sets the inner half-angle to the outer one scaled by one minus the
/// blend. The cone is full inside the inner angle and falls to zero at the
/// outer angle.
pub fn spot_cosines(spot_size_deg: f32, spot_blend: f32) -> (f32, f32) {
    let half_angle = (spot_size_deg * 0.5).to_radians();
    let blend = spot_blend.clamp(0.0, 1.0);
    (half_angle.cos(), (half_angle * (1.0 - blend)).cos())
}

/// A group of lights that share a mode.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LightGroup {
    /// The group's name.
    pub name: String,
    /// Whether the group holds direct light.
    pub mode: LightMode,
}

/// The lights that one page bakes, after its group list and each light's mode.
///
/// The direct pass samples only [`direct_indices`](Self::direct_indices); the
/// indirect bounces sample every light in `lights`. A light's mode decides
/// which passes it reaches, and the page's group list decides whether it
/// reaches the page at all.
#[derive(Debug, Clone)]
pub struct PageLights<'a> {
    /// The selected lights, in bake-description order.
    pub lights: Vec<&'a Light>,
    /// The mode each selected light bakes with, parallel to `lights`.
    pub modes: Vec<LightMode>,
    /// The group names the page uses, in declaration order. A page that names
    /// no groups resolves to every declared group.
    pub groups: Vec<String>,
    /// The mode of each group in `groups`, parallel to it.
    pub group_modes: Vec<LightMode>,
    /// The ungrouped lights a named page left out, in description order. An
    /// empty-list page selects every light and leaves this empty.
    pub excluded_ungrouped: Vec<String>,
}

impl PageLights<'_> {
    /// The number of selected lights.
    pub fn len(&self) -> usize {
        self.lights.len()
    }

    /// True when the page selects no light.
    pub fn is_empty(&self) -> bool {
        self.lights.is_empty()
    }

    /// The selected light indices whose mode bakes direct light.
    ///
    /// An indirect-only light is never in this list, but it stays in `lights`
    /// for the bounces. A zero-power light is named here by its mode, but the
    /// tracer skips it because it contributes nothing; a comparison with the
    /// GPU's direct table must apply the same power filter.
    pub fn direct_indices(&self) -> Vec<usize> {
        self.modes
            .iter()
            .enumerate()
            .filter(|(_, mode)| **mode == LightMode::DirectIndirect)
            .map(|(index, _)| index)
            .collect()
    }

    /// The number of selected lights that bake direct and indirect light.
    pub fn direct_indirect_count(&self) -> usize {
        self.modes
            .iter()
            .filter(|mode| **mode == LightMode::DirectIndirect)
            .count()
    }

    /// The number of selected lights that bake only indirect light.
    pub fn indirect_count(&self) -> usize {
        self.modes
            .iter()
            .filter(|mode| **mode == LightMode::Indirect)
            .count()
    }
}

/// The lights that build the direction map.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectionSpec {
    /// The light names that take part, in a stable order. An empty list uses
    /// the page's selected rig.
    #[serde(default)]
    pub lights: Vec<String>,
    /// The weight's name. Only `luminance` is defined today.
    #[serde(default = "luminance")]
    pub weighting: String,
    /// The direction map's texels across and down. None means half the shipped
    /// page side, so a 2048 page gets 1024.
    #[serde(default)]
    pub size: Option<u32>,
    /// True when each light's range cuts its effect off, as the engine's live
    /// lights do. False reads every light as unbounded.
    #[serde(default = "truth")]
    pub range_cut: bool,
}

impl DirectionSpec {
    /// The direction side this description asks for at a shipped page side.
    pub fn resolved_size(&self, shipped_size: u32) -> u32 {
        self.size.unwrap_or_else(|| (shipped_size / 2).max(1))
    }
}

/// Optional Principled input overrides for a named glTF material.
///
/// glTF extensions carry the standard PBR, clearcoat, sheen, transmission,
/// volume, anisotropy, dispersion and iridescence fields. Blender-only inputs
/// such as subsurface, crisp thin-film parameters, diffuse roughness, explicit
/// coating IOR/tint and normal overrides travel in this block. Every member is
/// optional; omitted members keep the value loaded from the glTF.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialOverride {
    #[serde(default)]
    pub base_color: Option<[f32; 3]>,
    #[serde(default)]
    pub base_color_alpha: Option<f32>,
    #[serde(default)]
    pub metallic: Option<f32>,
    #[serde(default)]
    pub roughness: Option<f32>,
    #[serde(default)]
    pub ior: Option<f32>,
    #[serde(default)]
    pub specular_factor: Option<f32>,
    #[serde(default)]
    pub specular_tint: Option<[f32; 3]>,
    #[serde(default)]
    pub emissive: Option<[f32; 3]>,
    #[serde(default)]
    pub emission_strength: Option<f32>,
    #[serde(default)]
    pub diffuse_roughness: Option<f32>,
    #[serde(default)]
    pub anisotropic: Option<f32>,
    #[serde(default)]
    pub anisotropic_rotation: Option<f32>,
    #[serde(default)]
    pub transmission_weight: Option<f32>,
    #[serde(default)]
    pub transmission_dispersion_scale: Option<f32>,
    #[serde(
        default,
        rename = "transmissionDispersionAbbeNumber",
        alias = "transmissionDispersionAbbe"
    )]
    pub transmission_dispersion_abbe: Option<f32>,
    #[serde(default)]
    pub thin_wall: Option<bool>,
    #[serde(default)]
    pub subsurface_weight: Option<f32>,
    #[serde(default)]
    pub subsurface_radius: Option<[f32; 3]>,
    #[serde(default)]
    pub subsurface_scale: Option<f32>,
    #[serde(default)]
    pub subsurface_anisotropy: Option<f32>,
    #[serde(default)]
    pub subsurface_ior: Option<f32>,
    #[serde(default)]
    pub subsurface_method: Option<crate::closure::SubsurfaceMethod>,
    #[serde(default)]
    pub coat_weight: Option<f32>,
    #[serde(default)]
    pub coat_roughness: Option<f32>,
    #[serde(default)]
    pub coat_ior: Option<f32>,
    #[serde(default)]
    pub coat_tint: Option<[f32; 3]>,
    #[serde(default)]
    pub coat_normal: Option<[f32; 3]>,
    #[serde(default)]
    pub sheen_weight: Option<f32>,
    #[serde(default)]
    pub sheen_roughness: Option<f32>,
    #[serde(default)]
    pub sheen_tint: Option<[f32; 3]>,
    #[serde(default)]
    pub thin_film_thickness: Option<f32>,
    #[serde(default)]
    pub thin_film_ior: Option<f32>,
    #[serde(default)]
    pub normal: Option<[f32; 3]>,
}

impl MaterialOverride {
    /// Check one colour override for finite values.
    fn colour_problems(
        name: &str,
        field: &str,
        value: Option<[f32; 3]>,
        problems: &mut Vec<String>,
    ) {
        if let Some(value) = value
            && value
                .iter()
                .any(|channel| !channel.is_finite() || *channel < 0.0)
        {
            problems.push(format!(
                "material {name} {field} must be finite and non-negative"
            ));
        }
    }

    fn number_problems(
        name: &str,
        field: &str,
        value: Option<f32>,
        range: (f32, f32),
        problems: &mut Vec<String>,
    ) {
        if let Some(value) = value
            && !(value.is_finite() && value >= range.0 && value <= range.1)
        {
            problems.push(format!(
                "material {name} {field} must be finite and from {} to {}",
                range.0, range.1
            ));
        }
    }

    /// Validate the override's numeric limits.
    pub fn validate(&self, name: &str, problems: &mut Vec<String>) {
        Self::colour_problems(name, "baseColor", self.base_color, problems);
        Self::colour_problems(name, "specularTint", self.specular_tint, problems);
        Self::colour_problems(name, "emissive", self.emissive, problems);
        Self::colour_problems(name, "coatTint", self.coat_tint, problems);
        Self::colour_problems(name, "sheenTint", self.sheen_tint, problems);
        Self::colour_problems(name, "subsurfaceRadius", self.subsurface_radius, problems);
        Self::number_problems(
            name,
            "baseColorAlpha",
            self.base_color_alpha,
            (0.0, 1.0),
            problems,
        );
        Self::number_problems(name, "metallic", self.metallic, (0.0, 1.0), problems);
        Self::number_problems(name, "roughness", self.roughness, (0.0, 1.0), problems);
        Self::number_problems(name, "ior", self.ior, (1e-5, f32::MAX), problems);
        Self::number_problems(
            name,
            "specularFactor",
            self.specular_factor,
            (0.0, 2.0),
            problems,
        );
        Self::number_problems(
            name,
            "emissionStrength",
            self.emission_strength,
            (0.0, f32::MAX),
            problems,
        );
        Self::number_problems(
            name,
            "diffuseRoughness",
            self.diffuse_roughness,
            (0.0, 1.0),
            problems,
        );
        Self::number_problems(name, "anisotropic", self.anisotropic, (0.0, 1.0), problems);
        if let Some(value) = self.anisotropic_rotation
            && !value.is_finite()
        {
            problems.push(format!(
                "material {name} anisotropicRotation must be finite"
            ));
        }
        for (field, value) in [
            ("transmissionWeight", self.transmission_weight),
            (
                "transmissionDispersionScale",
                self.transmission_dispersion_scale,
            ),
            ("subsurfaceWeight", self.subsurface_weight),
            ("subsurfaceAnisotropy", self.subsurface_anisotropy),
            ("coatWeight", self.coat_weight),
            ("coatRoughness", self.coat_roughness),
            ("sheenWeight", self.sheen_weight),
            ("sheenRoughness", self.sheen_roughness),
        ] {
            Self::number_problems(name, field, value, (0.0, 1.0), problems);
        }
        Self::number_problems(
            name,
            "subsurfaceScale",
            self.subsurface_scale,
            (0.0, f32::MAX),
            problems,
        );
        Self::number_problems(
            name,
            "subsurfaceIor",
            self.subsurface_ior,
            (1.01, 3.8),
            problems,
        );
        Self::number_problems(
            name,
            "transmissionDispersionAbbeNumber",
            self.transmission_dispersion_abbe,
            (0.0, f32::MAX),
            problems,
        );
        Self::number_problems(name, "coatIor", self.coat_ior, (1.0, f32::MAX), problems);
        if let Some(value) = self.thin_film_thickness
            && !(value.is_finite() && value >= 0.0)
        {
            problems.push(format!(
                "material {name} thinFilmThickness must be finite and non-negative"
            ));
        }
        if let Some(value) = self.thin_film_ior
            && !(value.is_finite() && value > 0.0)
        {
            problems.push(format!(
                "material {name} thinFilmIor must be finite and positive"
            ));
        }
        for (field, value) in [("coatNormal", self.coat_normal), ("normal", self.normal)] {
            if let Some(value) = value
                && value.iter().any(|component| !component.is_finite())
            {
                problems.push(format!("material {name} {field} must be finite"));
            }
        }
    }
}

/// The sampling and tracing settings, with Cycles-compatible values as defaults.
///
/// The object refuses an unknown member: a misspelled or snake_case setting is
/// a named parse error, never a silent default.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    /// Samples for each texel.
    #[serde(default = "default_samples")]
    pub samples: u32,
    /// Total bounces.
    #[serde(default = "default_bounces")]
    pub bounces: u32,
    /// Diffuse bounces.
    #[serde(default = "default_diffuse_bounces")]
    pub diffuse_bounces: u32,
    /// Glossy continuation bounces.
    ///
    /// The depth a path may follow the specular lobe. The direct light at each
    /// hit carries one specular reflection whatever this depth; the value caps
    /// only the continuation beyond it. The default 0 is the one-specular
    /// mode: one reflection at each hit and no continuation, the caustics-on
    /// component a diffuse-indirect reference carries. A full-look bake sets
    /// an explicit depth.
    #[serde(default = "default_glossy_bounces")]
    pub glossy_bounces: u32,
    /// True to carry the specular reflection at each hit.
    ///
    /// The reflection is the caustics-on component of a diffuse-indirect
    /// reference. False removes the reflection and the continuation, tracing
    /// diffuse transport only as a diagnostic. True with an explicit glossy
    /// depth above zero is the full-look mode. The default is true.
    #[serde(default = "truth")]
    pub specular_transport: bool,
    /// True to store a target's light times its own alpha.
    ///
    /// False, the default, stores the light that arrives at the target, whatever
    /// its alpha is, so a consumer applies the alpha once. The setting changes
    /// only what a texel stores. Every path keeps alpha as coverage.
    #[serde(default)]
    pub premultiply_alpha: bool,
    /// The indirect clamp, a third of the largest channel sum that one
    /// contribution to a texel's incident light over pi keeps.
    ///
    /// It limits the light samples, lamp hits and emission that a path collects
    /// after its first leg, and the light samples at the first surface it
    /// meets. A clamp darkens the page, so the default is zero, which turns it
    /// off.
    #[serde(default)]
    pub indirect_clamp: f32,
    /// The sampling seed.
    #[serde(default = "default_seed")]
    pub seed: u32,
    /// A gain on every bake light's power.
    #[serde(default = "one")]
    pub gain: f32,
    /// True to denoise the radiance after tracing.
    #[serde(default)]
    pub denoise: bool,
    /// The largest flat share of checked secondary hits that may land outside
    /// a packed chart, kept as a diagnostic.
    ///
    /// A secondary hit on a target surface is shaded through the target's
    /// light map. When the hit's light-map coordinate falls in a texel that no
    /// chart covers, the map holds no value for the light there. The banded
    /// footprint rule decides a bake; this value and its status stay in the
    /// manifest for comparison.
    #[serde(default = "default_max_outside_chart_share")]
    pub max_outside_chart_share: f32,
    /// The loader's padding ring, in texels at [`footprint_loaded_size`].
    ///
    /// A hit outside a packed chart is harmless while its light-map coordinate
    /// lies within this distance: the loader's padded edge supplies a value.
    #[serde(default = "default_footprint_ring_texels")]
    pub footprint_ring_texels: u32,
    /// The loaded map side, in texels, that the ring is measured at.
    ///
    /// The allowance is a UV distance, so the ring converts to a different
    /// number of bake-page texels at every page size.
    #[serde(default = "default_footprint_loaded_size")]
    pub footprint_loaded_size: u32,
    /// The share of the page's checked hits allowed beyond the ring, from 0 to
    /// 1.
    ///
    /// A page share at this epsilon passes; one beyond it fails the page. A
    /// small target can concentrate a page's whole residual on its own hits, so
    /// [`footprint_target_epsilon`] judges a target.
    #[serde(default = "default_footprint_epsilon")]
    pub footprint_epsilon: f64,
    /// The share of one target's own checked hits allowed beyond the ring, from
    /// 0 to 1.
    ///
    /// The per-target floor of [`crate::manifest::TARGET_MIN_CHECKED_HITS`]
    /// still applies. A value above the page epsilon is deliberate: a page-wide
    /// residual can sit on one small target, and the target's own hits make the
    /// share larger.
    #[serde(default = "default_footprint_target_epsilon")]
    pub footprint_target_epsilon: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            samples: default_samples(),
            bounces: default_bounces(),
            diffuse_bounces: default_diffuse_bounces(),
            glossy_bounces: default_glossy_bounces(),
            specular_transport: truth(),
            premultiply_alpha: false,
            indirect_clamp: 0.0,
            seed: default_seed(),
            gain: one(),
            denoise: false,
            max_outside_chart_share: default_max_outside_chart_share(),
            footprint_ring_texels: default_footprint_ring_texels(),
            footprint_loaded_size: default_footprint_loaded_size(),
            footprint_epsilon: default_footprint_epsilon(),
            footprint_target_epsilon: default_footprint_target_epsilon(),
        }
    }
}

/// A bake description that this crate could not read or accept.
#[derive(Debug, Error)]
pub enum BakeError {
    #[error("could not read {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("could not parse {path}: {source}{}", spelling_hint(source, misspelling.as_ref()))]
    Parse {
        path: String,
        source: serde_json::Error,
        /// The misspelt word that caused the fault, when there is one.
        misspelling: Option<Misspelling>,
    },
    #[error("invalid bake description: {0}")]
    Invalid(String),
    /// A description that breaks a rule and holds members that nothing reads.
    /// One of them may be the reason.
    #[error("{fault}; it also holds {}", join(unknown))]
    InvalidWithUnknown {
        fault: Box<BakeError>,
        unknown: Vec<UnknownField>,
    },
}

/// The end of a parse error's message. It names the misspelt word when the
/// error itself does not.
fn spelling_hint(source: &serde_json::Error, misspelling: Option<&Misspelling>) -> String {
    let Some(Misspelling { name, nearest }) = misspelling else {
        return String::new();
    };
    if source.to_string().contains(&format!("`{name}`")) {
        format!(" (did you mean {nearest}?)")
    } else {
        format!(" (did you mean {nearest} in place of {name}?)")
    }
}

fn join(unknown: &[UnknownField]) -> String {
    unknown
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

impl BakeDescription {
    /// Read and validate a bake description from a JSON file.
    ///
    /// A caller that reports to a person uses [`read`](Self::read), which also
    /// lists the members that nothing reads.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, BakeError> {
        Self::read(path).map(|(description, _)| description)
    }

    /// Read and validate a bake description, and list its unknown members.
    pub fn read(path: impl AsRef<Path>) -> Result<(Self, Vec<UnknownField>), BakeError> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|source| BakeError::Read {
            path: path.display().to_string(),
            source,
        })?;
        let (value, unknown) =
            document::parse(&text).map_err(|(source, misspelling)| BakeError::Parse {
                path: path.display().to_string(),
                source,
                misspelling,
            })?;
        match value.validate() {
            Ok(()) => Ok((value, unknown)),
            Err(fault) if unknown.is_empty() => Err(fault),
            Err(fault) => Err(BakeError::InvalidWithUnknown {
                fault: Box::new(fault),
                unknown,
            }),
        }
    }

    /// The declared mode of a named group, if the group exists.
    pub fn group_mode(&self, name: &str) -> Option<LightMode> {
        self.groups
            .iter()
            .find(|group| group.name == name)
            .map(|group| group.mode)
    }

    /// The mode one light bakes with.
    ///
    /// A light that names a group takes the group's mode. A light outside every
    /// group takes its own mode, defaulting to indirect. The light's own mode
    /// never overrides a group's; validation refuses a pair that disagrees.
    pub fn resolved_mode(&self, light: &Light) -> LightMode {
        if let Some(name) = &light.group
            && let Some(mode) = self.group_mode(name)
        {
            return mode;
        }
        light.mode.unwrap_or(LightMode::Indirect)
    }

    /// True when a scene's emissive surfaces bring light to a page.
    ///
    /// A page takes emission from the surfaces that a bounce hits, so it needs
    /// a diffuse bounce as well as an emissive surface.
    pub fn emission_lights(&self, scene: &Scene) -> bool {
        self.settings.diffuse_bounces > 0 && scene.emits_light()
    }

    /// Resolve the lights one page bakes.
    ///
    /// The page's group list filters the rig, and each selected light's mode
    /// says which passes it reaches. An absent or empty list selects every
    /// light, grouped or not. Every group name the page or a light names must
    /// be declared: a light whose group is missing is an error, never a silent
    /// drop. A named page records the ungrouped lights it leaves out. The
    /// selection may be empty: emissive surfaces can light a page alone, and
    /// only its scene shows them ([`Self::emission_lights`]).
    pub fn lights_for_page<'a>(&'a self, page: &Page) -> Result<PageLights<'a>, BakeError> {
        let mut problems = Vec::new();
        let named = self.page_group_selection(page, &mut problems);
        for light in &self.lights {
            self.light_group_problems(light, &mut problems);
        }

        if !problems.is_empty() {
            return Err(BakeError::Invalid(problems.join("; ")));
        }

        let mut lights = Vec::new();
        let mut modes = Vec::new();
        let mut excluded_ungrouped = Vec::new();
        for light in &self.lights {
            let selected = match &named {
                None => true,
                Some(names) => light
                    .group
                    .as_deref()
                    .is_some_and(|group| names.contains(group)),
            };
            if selected {
                lights.push(light);
                modes.push(self.resolved_mode(light));
            } else if light.group.is_none() {
                // A named page cannot reach a light outside every group. Keep
                // its name so the bake can report the loss.
                excluded_ungrouped.push(light.name.clone());
            }
        }

        let selected_groups: Vec<&LightGroup> = self
            .groups
            .iter()
            .filter(|group| {
                named
                    .as_ref()
                    .is_none_or(|names| names.contains(group.name.as_str()))
            })
            .collect();
        let groups = selected_groups
            .iter()
            .map(|group| group.name.clone())
            .collect();
        let group_modes = selected_groups.iter().map(|group| group.mode).collect();

        Ok(PageLights {
            lights,
            modes,
            groups,
            group_modes,
            excluded_ungrouped,
        })
    }

    /// Collect the problems in a page's group list and return the declared
    /// names it selects. None means the page names no groups and takes every
    /// one.
    fn page_group_selection<'p>(
        &self,
        page: &'p Page,
        problems: &mut Vec<String>,
    ) -> Option<BTreeSet<&'p str>> {
        if page.light_groups.is_empty() {
            return None;
        }
        let mut named = BTreeSet::new();
        for name in &page.light_groups {
            if name.trim().is_empty() {
                problems.push(format!("page {} has an empty light group name", page.name));
            } else if self.group_mode(name).is_none() {
                problems.push(format!(
                    "page {} names group {name}, which is not declared{}",
                    page.name,
                    self.group_hint(name, &page.light_groups)
                ));
            } else if !named.insert(name.as_str()) {
                problems.push(format!("page {} names group {name} twice", page.name));
            }
        }
        Some(named)
    }

    /// The declared group nearest to an undeclared name, as a message's end.
    /// `listed` holds the names beside the undeclared one.
    fn group_hint(&self, name: &str, listed: &[String]) -> String {
        did_you_mean(
            name,
            self.groups
                .iter()
                .map(|group| group.name.as_str())
                .filter(|group| !listed.iter().any(|name| name == group)),
        )
    }

    /// Collect the problems in a light's group reference and mode.
    fn light_group_problems(&self, light: &Light, problems: &mut Vec<String>) {
        let Some(group) = &light.group else {
            return;
        };
        if group.trim().is_empty() {
            problems.push(format!("light {} has an empty group name", light.name));
            return;
        }
        let Some(group_mode) = self.group_mode(group) else {
            problems.push(format!(
                "light {} names group {group}, which is not declared{}",
                light.name,
                self.group_hint(group, &[])
            ));
            return;
        };
        if let Some(own) = light.mode
            && own != group_mode
        {
            problems.push(format!(
                "light {} has mode {}, but group {group} is {}",
                light.name,
                own.label(),
                group_mode.label()
            ));
        }
    }

    /// Check the references and the ranges that this schema fixes.
    pub fn validate(&self) -> Result<(), BakeError> {
        let mut problems = Vec::new();

        if self.schema_version != SCHEMA_VERSION {
            problems.push(format!(
                "schemaVersion is {}, but this baker reads {SCHEMA_VERSION}",
                self.schema_version
            ));
        }
        if self.scene.file.trim().is_empty() {
            problems.push("scene.file is empty".to_owned());
        }
        if !(self.scene.unit_scale.is_finite() && self.scene.unit_scale > 0.0) {
            problems.push("scene.unitScale must be finite and above 0".to_owned());
        }
        if self.pages.is_empty() {
            problems.push("pages is empty".to_owned());
        }

        let mut names = BTreeSet::new();
        for (index, light) in self.lights.iter().enumerate() {
            if light.name.trim().is_empty() {
                problems.push(format!("light {index} has an empty name"));
            } else if !names.insert(light.name.as_str()) {
                problems.push(format!("light name {} is repeated", light.name));
            }
        }

        let mut group_names = BTreeSet::new();
        for (index, group) in self.groups.iter().enumerate() {
            if group.name.trim().is_empty() {
                problems.push(format!("light group {index} has an empty name"));
            } else if !group_names.insert(group.name.as_str()) {
                problems.push(format!("light group name {} is repeated", group.name));
            }
        }

        let mut page_names = BTreeSet::new();
        for page in &self.pages {
            if page.name.trim().is_empty() {
                problems.push("a page has no name".to_owned());
            } else if !page_names.insert(page.name.as_str()) {
                problems.push(format!("page name {} is repeated", page.name));
            }
            if page.width == 0 || page.height == 0 {
                problems.push(format!("page {} has a zero side", page.name));
            }
            if page.width != page.height {
                problems.push(format!(
                    "page {} must be square; the footprint ring converts one UV distance with one page side",
                    page.name
                ));
            }
            if page.width > 4096 || page.height > 4096 {
                problems.push(format!("page {} is larger than 4096 x 4096", page.name));
            }
            if page.uv_set > 1 {
                problems.push(format!(
                    "page {} names uvSet {}, but only 0 and 1 exist",
                    page.name, page.uv_set
                ));
            }
            if let Some(placement) = page.placement
                && let Err(error) = crate::placement::Placement::from_matrix(placement)
            {
                problems.push(format!("page {} placement {error}", page.name));
            }
            for &size in &page.sampled_sizes {
                if size == 0 || size > 4096 {
                    problems.push(format!(
                        "page {} has sampled size {size}, outside 1 to 4096",
                        page.name
                    ));
                }
            }
            for (&size, &margin) in &page.chart_margin_texels {
                if size == 0 || size > 4096 {
                    problems.push(format!(
                        "page {} has chart margin size {size}, outside 1 to 4096",
                        page.name
                    ));
                }
                if !(margin.is_finite() && margin > 0.0) {
                    problems.push(format!(
                        "page {} has chart margin {margin}, which is not above 0",
                        page.name
                    ));
                }
            }
            if page.targets.is_empty() {
                problems.push(format!("page {} has no targets", page.name));
            }
            if page.targets.iter().any(|name| name.trim().is_empty()) {
                problems.push(format!("page {} has an empty target name", page.name));
            }
            if page.blockers.iter().any(|name| name.trim().is_empty()) {
                problems.push(format!("page {} has an empty blocker name", page.name));
            }
            if page
                .no_shadow_cast
                .iter()
                .any(|name| name.trim().is_empty())
            {
                problems.push(format!(
                    "page {} has an empty no-shadow-cast name",
                    page.name
                ));
            }
            self.page_group_selection(page, &mut problems);
        }

        for light in &self.lights {
            if !(light.watts.is_finite() && light.watts >= 0.0) {
                problems.push(format!("light {} has an invalid power", light.name));
            }
            if !(light.radius.is_finite() && light.radius >= 0.0) {
                problems.push(format!("light {} has an invalid radius", light.name));
            }
            if light
                .color
                .iter()
                .any(|channel| !(channel.is_finite() && *channel >= 0.0))
            {
                problems.push(format!("light {} has an invalid colour", light.name));
            }
            for (label, point) in [
                ("position", light.position),
                ("target", light.target),
                ("direction", light.direction),
                ("widthDirection", light.width_direction),
            ] {
                if let Some(point) = point
                    && point.iter().any(|value| !value.is_finite())
                {
                    problems.push(format!("light {} has a non-finite {label}", light.name));
                }
            }
            if let Some(size) = light.spot_size_deg
                && !(size.is_finite() && size > 0.0 && size <= 180.0)
            {
                problems.push(format!(
                    "light {} has spotSizeDeg {size}, outside 0 to 180",
                    light.name
                ));
            }
            if let Some(blend) = light.spot_blend
                && !(blend.is_finite() && (0.0..=1.0).contains(&blend))
            {
                problems.push(format!(
                    "light {} has spotBlend {blend}, outside 0 to 1",
                    light.name
                ));
            }
            if let Some(range) = light.range
                && !(range.is_finite() && range > 0.0)
            {
                problems.push(format!(
                    "light {} has range {range}, which is not above 0",
                    light.name
                ));
            }
            if let Some(area) = light.area
                && !area.iter().all(|side| {
                    let metres = side * self.scene.unit_scale;
                    metres.is_finite() && metres >= SHORTEST_LENGTH
                })
            {
                problems.push(format!(
                    "light {} has an invalid area {area:?}; each side needs at least \
                     {SHORTEST_LENGTH:e} m after scene.unitScale",
                    light.name
                ));
            }
            self.light_group_problems(light, &mut problems);
            match light.kind {
                LightKind::Point | LightKind::Spot | LightKind::Area => {
                    if light.position.is_none() {
                        problems.push(format!("light {} has no position", light.name));
                    }
                }
                LightKind::Sun => {
                    if light.direction.is_none() {
                        problems.push(format!("light {} has no direction", light.name));
                    }
                }
            }
            if light.kind == LightKind::Spot {
                if light.spot_size_deg.is_none() || light.spot_blend.is_none() {
                    problems.push(format!(
                        "spot light {} needs spotSizeDeg and spotBlend",
                        light.name
                    ));
                }
                if light.target.is_none() {
                    problems.push(format!("spot light {} has no target", light.name));
                }
            }
            if let Some(problem) = light.width_direction_problem() {
                problems.push(problem);
            }
            if light.kind == LightKind::Area && light.area.is_none() {
                problems.push(format!("area light {} has no area", light.name));
            }
        }

        if let Some(direction) = &self.direction {
            let mut direction_names = BTreeSet::new();
            for name in &direction.lights {
                if name.trim().is_empty() {
                    problems.push("direction has an empty light name".to_owned());
                } else if !names.contains(name.as_str()) {
                    problems.push(format!(
                        "direction names light {name}, which is not declared{}",
                        did_you_mean(
                            name,
                            names
                                .iter()
                                .copied()
                                .filter(|known| !direction.lights.iter().any(|name| name == known))
                        )
                    ));
                } else if !direction_names.insert(name.as_str()) {
                    problems.push(format!("direction names light {name} twice"));
                }
            }
            if direction.weighting != "luminance" {
                problems.push(format!(
                    "direction.weighting {} is not known; use luminance",
                    direction.weighting
                ));
            }
            if let Some(size) = direction.size
                && (size == 0 || size > 4096)
            {
                problems.push("direction.size must be from 1 to 4096".to_owned());
            }
        }

        for (name, material) in &self.materials {
            if name.trim().is_empty() {
                problems.push("a material override has an empty name".to_owned());
            }
            material.validate(name, &mut problems);
        }

        if self.settings.samples == 0 {
            problems.push("settings.samples must be above 0".to_owned());
        }
        if self.settings.diffuse_bounces > self.settings.bounces {
            problems.push("settings.diffuseBounces is above settings.bounces".to_owned());
        }
        if self.settings.glossy_bounces > self.settings.bounces {
            problems.push("settings.glossyBounces is above settings.bounces".to_owned());
        }
        let footprint_hits_per_texel = u64::from(self.settings.samples)
            .saturating_mul(u64::from(self.settings.diffuse_bounces) + 1)
            .saturating_mul(FOOTPRINT_HITS_PER_BOUNCE);
        if footprint_hits_per_texel > MAX_FOOTPRINT_HITS_PER_TEXEL {
            problems.push(format!(
                "settings.samples and settings.diffuseBounces would need more than one 32-bit footprint counter for a single texel; keep samples times (diffuseBounces + 1) at most {}",
                MAX_FOOTPRINT_HITS_PER_TEXEL / FOOTPRINT_HITS_PER_BOUNCE
            ));
        }
        if !(self.settings.indirect_clamp.is_finite() && self.settings.indirect_clamp >= 0.0) {
            problems.push("settings.indirectClamp must be finite and 0 or more".to_owned());
        }
        if !(self.settings.gain.is_finite() && self.settings.gain >= 0.0) {
            problems.push("settings.gain must be finite and 0 or more".to_owned());
        }
        if !(self.settings.max_outside_chart_share.is_finite()
            && (0.0..=1.0).contains(&self.settings.max_outside_chart_share))
        {
            problems
                .push("settings.maxOutsideChartShare must be finite and from 0 to 1".to_owned());
        }
        if self.settings.footprint_ring_texels > 4096 {
            problems.push("settings.footprintRingTexels must be at most 4096".to_owned());
        }
        if !(1..=4096).contains(&self.settings.footprint_loaded_size) {
            problems.push("settings.footprintLoadedSize must be from 1 to 4096".to_owned());
        }
        if !(self.settings.footprint_epsilon.is_finite()
            && (0.0..=1.0).contains(&self.settings.footprint_epsilon))
        {
            problems.push("settings.footprintEpsilon must be finite and from 0 to 1".to_owned());
        }
        if !(self.settings.footprint_target_epsilon.is_finite()
            && (0.0..=1.0).contains(&self.settings.footprint_target_epsilon))
        {
            problems
                .push("settings.footprintTargetEpsilon must be finite and from 0 to 1".to_owned());
        }

        if problems.is_empty() {
            Ok(())
        } else {
            Err(BakeError::Invalid(problems.join("; ")))
        }
    }
}

fn one() -> f32 {
    1.0
}

fn one_u32() -> u32 {
    1
}

fn truth() -> bool {
    true
}

fn white() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn luminance() -> String {
    "luminance".to_owned()
}

fn default_samples() -> u32 {
    1024
}

fn default_bounces() -> u32 {
    10
}

fn default_diffuse_bounces() -> u32 {
    8
}

fn default_glossy_bounces() -> u32 {
    0
}

fn default_seed() -> u32 {
    0
}

/// One per cent of checked secondary hits.
///
/// The reference scene's charts cover their surfaces, so its share is near
/// zero. Chart edges and sub-texel slivers can still put a hit's interpolated
/// coordinate in an uncovered texel. A missing or misplaced chart is a much
/// larger fault than this allowance.
fn default_max_outside_chart_share() -> f32 {
    0.01
}

/// The loader's padding ring at the shipped 2048 map.
///
/// The loader pads eight texels; the same UV band is two texels at a 512 page,
/// eight at 2048 and sixteen at 4096.
fn default_footprint_ring_texels() -> u32 {
    crate::footprint::DEFAULT_RING_TEXELS
}

fn default_footprint_loaded_size() -> u32 {
    crate::footprint::DEFAULT_LOADED_SIZE
}

/// A page's beyond-ring share is a few hits in its millions of checked hits, so
/// the default accepts a small gutter residual while a lost chart stays far
/// above it.
fn default_footprint_epsilon() -> f64 {
    crate::footprint::DEFAULT_EPSILON
}

/// A page's residual can sit on one target, where its own checked hits make the
/// share larger. One per thousand accepts that concentration while a whole
/// chart's loss stays far above it.
fn default_footprint_target_epsilon() -> f64 {
    crate::footprint::DEFAULT_TARGET_EPSILON
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal() -> BakeDescription {
        BakeDescription {
            schema_version: SCHEMA_VERSION,
            scene: SceneRef {
                file: "demo.glb".to_owned(),
                unit_scale: 1.0,
            },
            pages: vec![Page {
                name: "demo".to_owned(),
                width: 256,
                height: 256,
                uv_set: 1,
                sampled_sizes: Vec::new(),
                chart_margin_texels: Default::default(),
                targets: vec!["floor".to_owned()],
                blockers: Vec::new(),
                no_shadow_cast: Vec::new(),
                light_groups: Vec::new(),
                placement: None,
                filter: crate::texture::TextureFilter::Level0EncodedBilinear,
            }],
            lights: vec![Light {
                name: "key".to_owned(),
                kind: LightKind::Point,
                group: Some("room".to_owned()),
                mode: None,
                position: Some([0.0, 1.0, 0.0]),
                target: None,
                direction: None,
                color: white(),
                watts: 100.0,
                radius: 0.0,
                spot_size_deg: None,
                spot_blend: None,
                range: None,
                cast_shadows: true,
                area: None,
                width_direction: None,
            }],
            groups: vec![LightGroup {
                name: "room".to_owned(),
                mode: LightMode::Indirect,
            }],
            direction: Some(DirectionSpec {
                lights: vec!["key".to_owned()],
                weighting: luminance(),
                size: Some(128),
                range_cut: true,
            }),
            settings: Settings::default(),
            sources: BTreeMap::new(),

            materials: BTreeMap::new(),
        }
    }

    #[test]
    fn a_minimal_description_is_valid() {
        minimal().validate().expect("valid");
    }

    fn grouped_light(name: &str, group: &str, mode: Option<LightMode>) -> Light {
        Light {
            name: name.to_owned(),
            kind: LightKind::Point,
            group: Some(group.to_owned()),
            mode,
            position: Some([0.0, 1.0, 0.0]),
            target: None,
            direction: None,
            color: white(),
            watts: 100.0,
            radius: 0.0,
            spot_size_deg: None,
            spot_blend: None,
            range: None,
            cast_shadows: true,
            area: None,
            width_direction: None,
        }
    }

    fn two_group_bake() -> BakeDescription {
        let mut value = minimal();
        value.groups = vec![
            LightGroup {
                name: "room".to_owned(),
                mode: LightMode::Indirect,
            },
            LightGroup {
                name: "spill".to_owned(),
                mode: LightMode::DirectIndirect,
            },
        ];
        value.lights = vec![
            grouped_light("key", "room", None),
            grouped_light("fill", "room", None),
            grouped_light("spill", "spill", None),
        ];
        value
    }

    #[test]
    fn a_page_without_a_group_list_keeps_every_light() {
        let value = two_group_bake();
        let selection = value.lights_for_page(&value.pages[0]).expect("selection");
        assert_eq!(selection.lights.len(), 3);
        assert_eq!(selection.groups, vec!["room", "spill"]);
        assert_eq!(
            selection.group_modes,
            vec![LightMode::Indirect, LightMode::DirectIndirect]
        );
        assert!(selection.excluded_ungrouped.is_empty());
        assert_eq!(selection.indirect_count(), 2);
        assert_eq!(selection.direct_indirect_count(), 1);
    }

    #[test]
    fn two_pages_with_disjoint_groups_use_disjoint_lights() {
        let value = two_group_bake();
        let mut first = value.pages[0].clone();
        first.light_groups = vec!["room".to_owned()];
        let mut second = value.pages[0].clone();
        second.light_groups = vec!["spill".to_owned()];

        let first = value.lights_for_page(&first).expect("room selection");
        let second = value.lights_for_page(&second).expect("spill selection");
        let first_names: Vec<&str> = first
            .lights
            .iter()
            .map(|light| light.name.as_str())
            .collect();
        let second_names: Vec<&str> = second
            .lights
            .iter()
            .map(|light| light.name.as_str())
            .collect();
        assert_eq!(first_names, vec!["key", "fill"]);
        assert_eq!(second_names, vec!["spill"]);
        assert!(first_names.iter().all(|name| !second_names.contains(name)));
        assert_eq!(first.groups, vec!["room"]);
        assert_eq!(second.groups, vec!["spill"]);
    }

    #[test]
    fn a_page_that_names_a_missing_group_is_refused() {
        let mut value = two_group_bake();
        value.pages[0].light_groups = vec!["missing".to_owned()];
        let error = value
            .validate()
            .expect_err("the page names a missing group");
        assert!(
            error
                .to_string()
                .contains("page demo names group missing, which is not declared"),
            "{error}"
        );

        let error = value
            .lights_for_page(&value.pages[0])
            .expect_err("selection refuses the missing group");
        assert!(error.to_string().contains("missing"), "{error}");
    }

    #[test]
    fn a_light_mode_cannot_disagree_with_its_group() {
        let mut value = two_group_bake();
        value.lights[0].mode = Some(LightMode::DirectIndirect);
        let error = value
            .validate()
            .expect_err("the light contradicts its group");
        assert!(
            error
                .to_string()
                .contains("light key has mode direct-indirect, but group room is indirect"),
            "{error}"
        );

        value.lights[0].mode = Some(LightMode::Indirect);
        value
            .validate()
            .expect("a light that agrees with its group is valid");
    }

    #[test]
    fn the_direct_pass_never_takes_an_indirect_only_light() {
        let value = two_group_bake();
        let selection = value.lights_for_page(&value.pages[0]).expect("selection");
        assert_eq!(selection.direct_indices(), vec![2]);
        assert_eq!(selection.lights[2].name, "spill");
        assert_eq!(selection.modes[0], LightMode::Indirect);
        assert_eq!(selection.modes[2], LightMode::DirectIndirect);
    }

    #[test]
    fn a_page_may_select_no_lights() {
        let mut value = two_group_bake();
        value.groups.push(LightGroup {
            name: "empty".to_owned(),
            mode: LightMode::Indirect,
        });
        value.pages[0].light_groups = vec!["empty".to_owned()];
        let selection = value.lights_for_page(&value.pages[0]).expect("selection");
        assert!(selection.is_empty());
        assert_eq!(selection.groups, vec!["empty"]);
    }

    #[test]
    fn a_reversed_page_group_list_resolves_in_declaration_order() {
        let value = two_group_bake();
        let mut page = value.pages[0].clone();
        page.light_groups = vec!["spill".to_owned(), "room".to_owned()];
        let selection = value.lights_for_page(&page).expect("selection");
        assert_eq!(selection.groups, vec!["room", "spill"]);
        assert_eq!(
            selection.group_modes,
            vec![LightMode::Indirect, LightMode::DirectIndirect]
        );
    }

    #[test]
    fn an_ungrouped_light_uses_its_own_mode_on_an_empty_list_page() {
        let mut value = two_group_bake();
        value.lights.push(Light {
            name: "stray".to_owned(),
            group: None,
            mode: Some(LightMode::DirectIndirect),
            ..grouped_light("stray", "room", None)
        });
        let selection = value.lights_for_page(&value.pages[0]).expect("selection");
        let index = selection
            .lights
            .iter()
            .position(|light| light.name == "stray")
            .expect("the stray light");
        assert_eq!(selection.modes[index], LightMode::DirectIndirect);
        assert!(selection.direct_indices().contains(&index));
        assert!(selection.excluded_ungrouped.is_empty());
    }

    #[test]
    fn a_light_outside_the_named_groups_is_not_selected() {
        let mut value = two_group_bake();
        value.lights.push(Light {
            name: "stray".to_owned(),
            group: None,
            mode: Some(LightMode::DirectIndirect),
            ..grouped_light("stray", "room", None)
        });
        value.pages[0].light_groups = vec!["spill".to_owned()];
        let selection = value.lights_for_page(&value.pages[0]).expect("selection");
        assert_eq!(selection.lights.len(), 1);
        assert_eq!(selection.lights[0].name, "spill");
        assert_eq!(selection.excluded_ungrouped, vec!["stray"]);
    }

    #[test]
    fn the_demo_page_resolves_every_group() {
        let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo");
        let value = BakeDescription::load(demo.join("demo-room.bake.json")).expect("bake");
        let selection = value
            .lights_for_page(&value.pages[0])
            .expect("the demo page selection");
        assert_eq!(selection.groups, vec!["room", "spill", "daylight"]);
        assert_eq!(selection.lights.len(), value.lights.len());
        assert_eq!(selection.lights.len(), 14, "the demo rig holds 14 lights");
        assert_eq!(selection.indirect_count(), 11);
        assert_eq!(selection.direct_indirect_count(), 3);
    }

    #[test]
    fn a_direction_light_must_exist() {
        let mut value = minimal();
        value.direction.as_mut().unwrap().lights = vec!["missing".to_owned()];
        assert!(value.validate().is_err());
    }

    #[test]
    fn a_spot_needs_a_cone_and_a_target() {
        let mut value = minimal();
        value.lights[0].kind = LightKind::Spot;
        assert!(value.validate().is_err());
    }

    #[test]
    fn a_page_cannot_exceed_the_atlas_limit() {
        let mut value = minimal();
        value.pages[0].width = 8192;
        assert!(value.validate().is_err());
    }

    #[test]
    fn a_sampled_size_must_be_on_the_page() {
        let mut value = minimal();
        value.pages[0].sampled_sizes = vec![1024, 0];
        let error = value.validate().expect_err("a zero sampled size");
        assert!(error.to_string().contains("sampled size 0"));

        value.pages[0].sampled_sizes = vec![8192];
        assert!(value.validate().is_err());

        value.pages[0].sampled_sizes = vec![4096];
        assert!(value.validate().is_ok());
    }

    #[test]
    fn a_chart_margin_map_resolves_each_sampled_size() {
        let mut value = minimal();
        value.pages[0].chart_margin_texels =
            BTreeMap::from([(4096, 7.0), (2048, 4.0), (1024, 2.0)]);
        let page = &value.pages[0];
        assert_eq!(page.chart_margin_at(4096), 7.0);
        assert_eq!(page.chart_margin_at(2048), 4.0);
        assert_eq!(page.chart_margin_at(1024), 2.0);
        assert_eq!(page.chart_margin_at(512), crate::raster::MARGIN_TEXELS);
        assert_eq!(
            minimal().pages[0].chart_margin_at(2048),
            crate::raster::MARGIN_TEXELS
        );
    }

    #[test]
    fn a_chart_margin_map_reads_camel_case_json() {
        let page: Page = serde_json::from_str(
            r#"{"name":"room","width":8,"height":8,"chartMarginTexels":{"4096":7.5}}"#,
        )
        .expect("page");
        assert_eq!(page.chart_margin_at(4096), 7.5);
        assert_eq!(page.chart_margin_at(2048), crate::raster::MARGIN_TEXELS);
    }

    #[test]
    fn a_margin_map_rejects_a_typo_or_a_snake_case_name() {
        let typo = serde_json::from_str::<Page>(
            r#"{"name":"room","width":8,"height":8,"chartMarginsTexels":{"4096":7.5}}"#,
        )
        .expect_err("a misspelled field");
        assert!(typo.to_string().contains("unknown field"), "{typo}");

        let snake = serde_json::from_str::<Page>(
            r#"{"name":"room","width":8,"height":8,"chart_margin_texels":{"4096":7.5}}"#,
        )
        .expect_err("a snake_case field");
        assert!(snake.to_string().contains("unknown field"), "{snake}");
    }

    #[test]
    fn a_margin_map_rejects_a_repeated_size() {
        let error = serde_json::from_str::<Page>(
            r#"{"name":"room","width":8,"height":8,"chartMarginTexels":{"4096":7.5,"4096":4.0}}"#,
        )
        .expect_err("a repeated size");
        let message = error.to_string();
        assert!(
            message.contains("4096") && message.contains("more than once"),
            "{message}"
        );
    }

    #[test]
    fn a_chart_margin_must_be_positive_and_on_a_page_size() {
        let mut value = minimal();

        value.pages[0].chart_margin_texels = BTreeMap::from([(0, 4.0)]);
        let error = value.validate().expect_err("a zero size");
        assert!(error.to_string().contains("chart margin size 0"), "{error}");

        value.pages[0].chart_margin_texels = BTreeMap::from([(8192, 4.0)]);
        let error = value.validate().expect_err("a size above the page limit");
        assert!(
            error.to_string().contains("chart margin size 8192"),
            "{error}"
        );

        value.pages[0].chart_margin_texels = BTreeMap::from([(4096, 0.0)]);
        let error = value.validate().expect_err("a zero margin");
        assert!(error.to_string().contains("chart margin 0"), "{error}");

        value.pages[0].chart_margin_texels = BTreeMap::from([(4096, -1.0)]);
        assert!(value.validate().is_err());

        value.pages[0].chart_margin_texels = BTreeMap::from([(4096, f32::NAN)]);
        assert!(value.validate().is_err());

        value.pages[0].chart_margin_texels = BTreeMap::from([(4096, 7.0)]);
        assert!(value.validate().is_ok());
    }

    #[test]
    fn a_spot_size_must_be_above_zero_and_at_most_180() {
        let mut value = minimal();
        value.lights[0].kind = LightKind::Spot;
        value.lights[0].target = Some([0.0, 0.0, 0.0]);
        value.lights[0].spot_size_deg = Some(0.0);
        value.lights[0].spot_blend = Some(0.5);
        let error = value.validate().expect_err("a zero spot size");
        assert!(error.to_string().contains("spotSizeDeg 0"), "{error}");

        value.lights[0].spot_size_deg = Some(181.0);
        let error = value.validate().expect_err("a cone over 180");
        assert!(error.to_string().contains("spotSizeDeg 181"), "{error}");

        value.lights[0].spot_size_deg = Some(45.0);
        assert!(value.validate().is_ok());
    }

    #[test]
    fn a_spot_blend_must_lie_in_the_unit_interval() {
        let mut value = minimal();
        value.lights[0].spot_blend = Some(1.5);
        let error = value.validate().expect_err("a blend above 1");
        assert!(error.to_string().contains("spotBlend 1.5"), "{error}");

        value.lights[0].spot_blend = Some(-0.1);
        assert!(value.validate().is_err());
    }

    #[test]
    fn a_light_range_must_be_positive() {
        let mut value = minimal();
        value.lights[0].range = Some(0.0);
        let error = value.validate().expect_err("a zero range");
        assert!(error.to_string().contains("range 0"), "{error}");

        value.lights[0].range = Some(f32::INFINITY);
        assert!(value.validate().is_err());

        value.lights[0].range = Some(4.0);
        assert!(value.validate().is_ok());
    }

    #[test]
    fn an_area_light_needs_positive_sides() {
        let mut value = minimal();
        value.lights[0].kind = LightKind::Area;
        for side in [0.0, -1.0, 9e-13, f32::NAN, f32::INFINITY] {
            value.lights[0].area = Some([1.0, side]);
            let error = value.validate().expect_err("an invalid side");
            assert!(error.to_string().contains("invalid area"), "{error}");
        }
        // The limit is in metres, which the scale of the scene gives.
        for (scale, side, valid) in [
            (1.0, 1e-12, true),
            (1e-3, 5e-10, false),
            (1e-3, 2e-9, true),
            (1e3, 5e-13, true),
        ] {
            value.scene.unit_scale = scale;
            value.lights[0].area = Some([side, 1.0]);
            let refused = format!("{:?}", value.validate()).contains("invalid area");
            assert_eq!(refused, !valid, "a side of {side} at {scale}");
        }
    }

    #[test]
    fn a_light_colour_must_be_finite_and_nonnegative() {
        let mut value = minimal();
        value.lights[0].color = [-0.1, 1.0, 1.0];
        let error = value.validate().expect_err("a negative colour");
        assert!(error.to_string().contains("invalid colour"), "{error}");

        value.lights[0].color = [1.0, f32::NAN, 1.0];
        assert!(value.validate().is_err());
    }

    #[test]
    fn a_light_position_must_be_finite() {
        let mut value = minimal();
        value.lights[0].position = Some([0.0, f32::INFINITY, 0.0]);
        assert!(value.validate().is_err());
    }

    #[test]
    fn the_sample_and_bounce_ranges_are_enforced() {
        let mut value = minimal();
        value.settings.samples = 0;
        assert!(value.validate().is_err());

        value.settings.samples = 1;
        value.settings.bounces = 1;
        value.settings.diffuse_bounces = 2;
        assert!(value.validate().is_err());
    }

    #[test]
    fn the_gain_and_unit_scale_ranges_are_enforced() {
        let mut value = minimal();
        value.settings.gain = -1.0;
        assert!(value.validate().is_err());

        value.settings.gain = 1.0;
        value.scene.unit_scale = f32::INFINITY;
        assert!(value.validate().is_err());
    }

    #[test]
    fn a_spot_matches_the_gltf_exporters_cones() {
        let demo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo");
        let bake = BakeDescription::load(demo.join("demo-room.bake.json")).expect("bake");
        let (document, _buffers, _images) = gltf::import(demo.join("demo-room.glb")).expect("glb");

        let mut exported = std::collections::HashMap::new();
        for light in document.lights().expect("KHR_lights_punctual lights") {
            if let gltf::khr_lights_punctual::Kind::Spot {
                inner_cone_angle,
                outer_cone_angle,
            } = light.kind()
            {
                exported.insert(
                    light.name().expect("a light name").to_owned(),
                    (inner_cone_angle, outer_cone_angle),
                );
            }
        }

        let mut checked = 0;
        for light in &bake.lights {
            let Some(&(inner_angle, outer_angle)) = exported.get(&light.name) else {
                continue;
            };
            let size = light.spot_size_deg.expect("a spot size");
            let blend = light.spot_blend.expect("a spot blend");
            let (outer_cosine, inner_cosine) = spot_cosines(size, blend);
            assert!(
                (outer_cosine - outer_angle.cos()).abs() < 1e-5,
                "{} outer cone",
                light.name
            );
            assert!(
                (inner_cosine - inner_angle.cos()).abs() < 1e-5,
                "{} inner cone",
                light.name
            );
            checked += 1;
        }
        assert_eq!(checked, 4, "the demo has four spot lights");
    }
    #[test]
    fn a_page_filter_round_trips_every_mode_and_defaults_to_level_zero() {
        use crate::texture::TextureFilter;
        let omitted: Page = serde_json::from_str(r#"{"name":"room","width":8,"height":8}"#)
            .expect("a page without a filter");
        assert_eq!(omitted.filter, TextureFilter::Level0EncodedBilinear);
        let explicit: Page = serde_json::from_str(
            r#"{"name":"room","width":8,"height":8,"filter":"level0_encoded_bilinear"}"#,
        )
        .expect("an explicit reference filter");
        assert_eq!(omitted.filter, explicit.filter);
        assert_eq!(
            serde_json::to_value(&omitted).expect("page json"),
            serde_json::to_value(&explicit).expect("page json"),
            "an omitted filter resolves to the explicit reference description"
        );
        for (name, mode) in [
            (
                "level0_encoded_bilinear",
                TextureFilter::Level0EncodedBilinear,
            ),
            ("trilinear", TextureFilter::Trilinear),
            ("anisotropic", TextureFilter::Anisotropic),
            ("nearest", TextureFilter::Nearest),
        ] {
            let json = format!(r#"{{"name":"room","width":8,"height":8,"filter":"{name}"}}"#);
            let page: Page = serde_json::from_str(&json).expect("a valid filter mode");
            assert_eq!(page.filter, mode);
            assert_eq!(page.filter.label(), name);
            assert_eq!(name.parse::<TextureFilter>().expect("parse"), mode);
        }
        let error = serde_json::from_str::<Page>(
            r#"{"name":"room","width":8,"height":8,"filter":"trilinear_mip"}"#,
        )
        .expect_err("unknown filter modes are refused");
        assert!(error.to_string().contains("unknown variant"), "{error}");
        assert_eq!(
            [
                TextureFilter::Level0EncodedBilinear.code(),
                TextureFilter::Trilinear.code(),
                TextureFilter::Anisotropic.code(),
                TextureFilter::Nearest.code(),
            ],
            [0, 1, 2, 3]
        );
        assert!(TextureFilter::Trilinear.uses_mips());
        assert!(TextureFilter::Anisotropic.uses_mips());
        assert!(!TextureFilter::Level0EncodedBilinear.uses_mips());
        assert!(!TextureFilter::Nearest.uses_mips());
    }

    #[test]
    fn a_page_counts_the_lights_it_selects() {
        let value = two_group_bake();
        let selection = value.lights_for_page(&value.pages[0]).expect("selection");
        assert_eq!(selection.len(), 3);
        assert!(!selection.is_empty());
    }

    #[test]
    fn a_margin_map_that_is_no_map_says_what_it_should_be() {
        let error = serde_json::from_str::<Page>(
            r#"{"name":"room","width":8,"height":8,"chartMarginTexels":7.5}"#,
        )
        .expect_err("a number in place of the map");
        assert!(
            error
                .to_string()
                .contains("expected a map from sampled page size to a margin in texels"),
            "{error}"
        );
    }

    #[test]
    fn emission_needs_an_emissive_surface_and_a_diffuse_bounce() {
        let folder =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/analytic");
        let mut value =
            BakeDescription::load(folder.join("analytic.bake.json")).expect("the description");
        let mut scene =
            Scene::load(folder.join("analytic.gltf"), &value.pages[0]).expect("the scene");
        for (emissive, bounces, expected) in [
            ([0.0; 3], 1, false),
            ([0.0, 0.2, 0.0], 0, false),
            ([0.0, 0.2, 0.0], 1, true),
            ([0.0, 0.2, 0.0], 8, true),
        ] {
            scene.materials[0].emissive = emissive;
            scene.materials[0].emission_strength = 1.0;
            value.settings.diffuse_bounces = bounces;
            assert_eq!(
                value.emission_lights(&scene),
                expected,
                "{emissive:?} with {bounces} bounce(s)"
            );
        }
    }

    /// A 32-bit counter holds 17 hits for each of 252,645,135 path segments and
    /// no more: 17 * 252,645,135 is 2³² - 1.
    #[test]
    fn a_footprint_counter_may_be_filled_to_its_last_hit() {
        let mut value = minimal();
        value.settings.diffuse_bounces = 2;
        value.settings.samples = 252_645_135 / 3;
        value.validate().expect("the counter's largest value");
        value.settings.samples += 1;
        let error = value.validate().expect_err("one sample more");
        assert!(error.to_string().contains("at most 252645135"), "{error}");
    }

    /// Two thousandths is the least sine between the width and the direction.
    /// A width of `sine` to one has that sine once it has unit length.
    #[test]
    fn a_width_direction_may_lean_up_to_the_stated_angle() {
        let mut lamp = minimal().lights.remove(0);
        lamp.kind = LightKind::Area;
        lamp.direction = Some([0.0, -1.0, 0.0]);
        let limit = 2.000_004e-3_f32;
        for (sine, refused) in [(limit.next_down(), true), (limit, false)] {
            lamp.width_direction = Some([sine, 1.0, 0.0]);
            assert_eq!(lamp.width_direction_problem().is_some(), refused, "{sine}");
        }
        assert_eq!(normalize_or([limit, 1.0, 0.0], [0.0; 3])[0], MIN_WIDTH_SINE);
    }

    /// The problems that one edit of an empty override gives.
    fn override_problems(edit: impl FnOnce(&mut MaterialOverride)) -> Vec<String> {
        let mut material = MaterialOverride::default();
        edit(&mut material);
        let mut problems = Vec::new();
        material.validate("oak", &mut problems);
        problems
    }

    /// Every number of an override takes both ends of its range and nothing
    /// past them. A range that ends at the largest float refuses infinity.
    #[test]
    fn an_override_number_stays_in_its_range() {
        type Field = fn(&mut MaterialOverride) -> &mut Option<f32>;
        let share = (0.0, 1.0);
        let positive = (0.0_f32.next_up(), f32::MAX);
        let fields: [(&str, Field, (f32, f32)); 23] = [
            ("baseColorAlpha", |value| &mut value.base_color_alpha, share),
            ("metallic", |value| &mut value.metallic, share),
            ("roughness", |value| &mut value.roughness, share),
            ("ior", |value| &mut value.ior, (1e-5, f32::MAX)),
            (
                "specularFactor",
                |value| &mut value.specular_factor,
                (0.0, 2.0),
            ),
            (
                "emissionStrength",
                |value| &mut value.emission_strength,
                (0.0, f32::MAX),
            ),
            (
                "diffuseRoughness",
                |value| &mut value.diffuse_roughness,
                share,
            ),
            ("anisotropic", |value| &mut value.anisotropic, share),
            (
                "anisotropicRotation",
                |value| &mut value.anisotropic_rotation,
                (f32::MIN, f32::MAX),
            ),
            (
                "transmissionWeight",
                |value| &mut value.transmission_weight,
                share,
            ),
            (
                "transmissionDispersionScale",
                |value| &mut value.transmission_dispersion_scale,
                share,
            ),
            (
                "transmissionDispersionAbbeNumber",
                |value| &mut value.transmission_dispersion_abbe,
                (0.0, f32::MAX),
            ),
            (
                "subsurfaceWeight",
                |value| &mut value.subsurface_weight,
                share,
            ),
            (
                "subsurfaceScale",
                |value| &mut value.subsurface_scale,
                (0.0, f32::MAX),
            ),
            (
                "subsurfaceAnisotropy",
                |value| &mut value.subsurface_anisotropy,
                share,
            ),
            (
                "subsurfaceIor",
                |value| &mut value.subsurface_ior,
                (1.01, 3.8),
            ),
            ("coatWeight", |value| &mut value.coat_weight, share),
            ("coatRoughness", |value| &mut value.coat_roughness, share),
            ("coatIor", |value| &mut value.coat_ior, (1.0, f32::MAX)),
            ("sheenWeight", |value| &mut value.sheen_weight, share),
            ("sheenRoughness", |value| &mut value.sheen_roughness, share),
            (
                "thinFilmThickness",
                |value| &mut value.thin_film_thickness,
                (0.0, f32::MAX),
            ),
            ("thinFilmIor", |value| &mut value.thin_film_ior, positive),
        ];
        for (name, field, (low, high)) in fields {
            let problems = |number| override_problems(|value| *field(value) = Some(number));
            for number in [low, high] {
                assert_eq!(problems(number), [""; 0], "{name} {number}");
            }
            for number in [low.next_down(), high.next_up(), f32::NAN] {
                let found = problems(number);
                assert_eq!(found.len(), 1, "{name} {number}");
                assert!(
                    found[0].starts_with(&format!("material oak {name} must be finite")),
                    "{found:?}"
                );
            }
        }
    }

    #[test]
    fn an_override_colour_is_finite_and_not_negative() {
        type Field = fn(&mut MaterialOverride) -> &mut Option<[f32; 3]>;
        let fields: [(&str, Field); 6] = [
            ("baseColor", |value| &mut value.base_color),
            ("specularTint", |value| &mut value.specular_tint),
            ("emissive", |value| &mut value.emissive),
            ("coatTint", |value| &mut value.coat_tint),
            ("sheenTint", |value| &mut value.sheen_tint),
            ("subsurfaceRadius", |value| &mut value.subsurface_radius),
        ];
        for (name, field) in fields {
            let problems =
                |channel| override_problems(|value| *field(value) = Some([0.5, channel, 2.0]));
            for channel in [0.0, f32::MAX] {
                assert_eq!(problems(channel), [""; 0], "{name} {channel}");
            }
            for channel in [0.0_f32.next_down(), f32::INFINITY, f32::NAN] {
                assert_eq!(
                    problems(channel),
                    [format!(
                        "material oak {name} must be finite and non-negative"
                    )],
                );
            }
        }
    }
}
