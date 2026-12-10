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

/// The schema version this crate reads and writes.
pub const SCHEMA_VERSION: u32 = 0;

/// A bake description, as JSON beside the scene.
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
    /// The sampling and tracing settings.
    #[serde(default)]
    pub settings: Settings,
    /// Source hashes the game's pipeline records and checks.
    #[serde(default)]
    pub sources: BTreeMap<String, String>,
}

/// The scene file and the working unit scale.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
#[serde(rename_all = "camelCase")]
pub struct Page {
    /// The page's name, such as `room` or `props`.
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
    /// The glTF node names that take light.
    #[serde(default)]
    pub targets: Vec<String>,
    /// The node names that only block or bounce light.
    #[serde(default)]
    pub blockers: Vec<String>,
    /// The target node names that cast no shadow.
    #[serde(default)]
    pub no_shadow_cast: Vec<String>,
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
    /// An area light's width and height in metres.
    #[serde(default)]
    pub area: Option<[f32; 2]>,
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

/// The lights that build the direction map.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectionSpec {
    /// The light names that take part, in a stable order.
    pub lights: Vec<String>,
    /// The weight's name. Only `luminance` is defined today.
    #[serde(default = "luminance")]
    pub weighting: String,
    /// The direction map's texels across and down.
    #[serde(default = "default_direction_size")]
    pub size: u32,
}

/// The sampling and tracing settings, with the game's Cycles values as defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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
    /// The indirect clamp. Zero means no clamp.
    #[serde(default = "default_clamp")]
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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            samples: default_samples(),
            bounces: default_bounces(),
            diffuse_bounces: default_diffuse_bounces(),
            indirect_clamp: default_clamp(),
            seed: default_seed(),
            gain: one(),
            denoise: false,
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
    #[error("could not parse {path}: {source}")]
    Parse {
        path: String,
        source: serde_json::Error,
    },
    #[error("invalid bake description: {0}")]
    Invalid(String),
}

impl BakeDescription {
    /// Read and validate a bake description from a JSON file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, BakeError> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|source| BakeError::Read {
            path: path.display().to_string(),
            source,
        })?;
        let value: Self = serde_json::from_str(&text).map_err(|source| BakeError::Parse {
            path: path.display().to_string(),
            source,
        })?;
        value.validate()?;
        Ok(value)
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
        for light in &self.lights {
            if !names.insert(light.name.as_str()) {
                problems.push(format!("light name {} is repeated", light.name));
            }
        }

        let groups: BTreeSet<&str> = self.groups.iter().map(|g| g.name.as_str()).collect();
        if groups.len() != self.groups.len() {
            problems.push("a light group name is repeated".to_owned());
        }

        for page in &self.pages {
            if page.name.trim().is_empty() {
                problems.push("a page has no name".to_owned());
            }
            if page.width == 0 || page.height == 0 {
                problems.push(format!("page {} has a zero side", page.name));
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
            for &size in &page.sampled_sizes {
                if size == 0 || size > 4096 {
                    problems.push(format!(
                        "page {} has sampled size {size}, outside 1 to 4096",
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
                && !area.iter().all(|side| side.is_finite() && *side > 0.0)
            {
                problems.push(format!("light {} has an invalid area", light.name));
            }
            if let Some(group) = &light.group
                && !groups.contains(group.as_str())
            {
                problems.push(format!(
                    "light {} names group {group}, which is not declared",
                    light.name
                ));
            }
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
            if light.kind == LightKind::Area && light.area.is_none() {
                problems.push(format!("area light {} has no area", light.name));
            }
        }

        if let Some(direction) = &self.direction {
            if direction.lights.is_empty() {
                problems.push("direction.lights is empty".to_owned());
            }
            for name in &direction.lights {
                if !names.contains(name.as_str()) {
                    problems.push(format!(
                        "direction names light {name}, which is not declared"
                    ));
                }
            }
            if direction.weighting != "luminance" {
                problems.push(format!(
                    "direction.weighting {} is not known; use luminance",
                    direction.weighting
                ));
            }
            if direction.size == 0 || direction.size > 4096 {
                problems.push("direction.size must be from 1 to 4096".to_owned());
            }
        }

        if self.settings.samples == 0 {
            problems.push("settings.samples must be above 0".to_owned());
        }
        if self.settings.diffuse_bounces > self.settings.bounces {
            problems.push("settings.diffuseBounces is above settings.bounces".to_owned());
        }
        if !(self.settings.indirect_clamp.is_finite() && self.settings.indirect_clamp >= 0.0) {
            problems.push("settings.indirectClamp must be finite and 0 or more".to_owned());
        }
        if !(self.settings.gain.is_finite() && self.settings.gain >= 0.0) {
            problems.push("settings.gain must be finite and 0 or more".to_owned());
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

fn default_clamp() -> f32 {
    1.0
}

fn default_seed() -> u32 {
    0
}

fn default_direction_size() -> u32 {
    1024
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
                targets: vec!["floor".to_owned()],
                blockers: Vec::new(),
                no_shadow_cast: Vec::new(),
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
            }],
            groups: vec![LightGroup {
                name: "room".to_owned(),
                mode: LightMode::Indirect,
            }],
            direction: Some(DirectionSpec {
                lights: vec!["key".to_owned()],
                weighting: luminance(),
                size: 128,
            }),
            settings: Settings::default(),
            sources: BTreeMap::new(),
        }
    }

    #[test]
    fn a_minimal_description_is_valid() {
        minimal().validate().expect("valid");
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
        value.lights[0].area = Some([1.0, 0.0]);
        let error = value.validate().expect_err("a zero area side");
        assert!(error.to_string().contains("invalid area"), "{error}");

        value.lights[0].area = Some([1.0, f32::NAN]);
        assert!(value.validate().is_err());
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
}
