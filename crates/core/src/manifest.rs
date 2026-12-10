//! The manifest that records what a bake read and what it wrote.
//!
//! The manifest is the baker's own record. It is not part of Null3D's light-map
//! format; the encoder reads the EXR and the glTF, and this file says where they
//! came from.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bake::LightMode;

/// The manifest's format name.
pub const FORMAT: &str = "tandoor.manifest";

/// The manifest's schema version.
pub const SCHEMA_VERSION: u32 = 0;

/// One bake's record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// The format name, `tandoor.manifest`.
    pub format: String,
    /// The manifest's schema version.
    pub schema_version: u32,
    /// The baker's name and version.
    pub baker: Baker,
    /// The GPU that ran the bake, when one did.
    #[serde(default)]
    pub adapter: Option<Adapter>,
    /// Hashes of every input, keyed by a stable name.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    /// The settings the tracer ran with.
    #[serde(default)]
    pub settings: serde_json::Value,
    /// What the tracer actually ran, when this manifest comes from a trace.
    #[serde(default)]
    pub trace: Option<TraceRecord>,
    /// The page that this manifest describes.
    #[serde(default)]
    pub page: Option<PageRecord>,
    /// The input audit's counts.
    #[serde(default)]
    pub audit: Option<AuditRecord>,
    /// The page's radiance calibration.
    #[serde(default)]
    pub calibration: Option<Calibration>,
    /// The files the bake wrote.
    #[serde(default)]
    pub outputs: Vec<Output>,
    /// The measured times, in seconds.
    #[serde(default)]
    pub timings: BTreeMap<String, f64>,
    /// The texel counts.
    #[serde(default)]
    pub texels: TexelCounts,
    /// The footprint result: light that landed outside a packed chart.
    #[serde(default)]
    pub footprint: Footprint,
    /// Anything the bake wants the reader to know.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// The baker's identity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Baker {
    pub name: String,
    pub version: String,
}

/// The adapter that ran the bake.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Adapter {
    pub name: String,
    pub backend: String,
    pub driver: String,
    pub driver_info: String,
    pub device_type: String,
}

/// The values the tracer actually ran with.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceRecord {
    /// The intersection path: `hardware` or `software`.
    pub mode: String,
    /// The diffuse bounces the kernel traced.
    pub diffuse_bounces: u32,
    /// The samples for each texel.
    pub samples: u32,
    /// The software hierarchy's node count, or 0 for the hardware path.
    #[serde(default)]
    pub bvh_nodes: u64,
}

/// One output file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    pub file: String,
    pub kind: String,
    #[serde(default)]
    pub light_group: Option<String>,
}

/// The page that a manifest describes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRecord {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub uv_set: u32,
    /// The light rig the page traced with, when this manifest comes from a
    /// trace.
    #[serde(default)]
    pub light_rig: Option<LightRigRecord>,
}

/// The lights one page baked, after its group filter and each light's mode.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LightRigRecord {
    /// The resolved groups, in declaration order, each with its mode. A page
    /// that names no groups resolves to every declared group.
    pub groups: Vec<LightRigGroup>,
    /// The selected lights, in description order.
    pub lights: Vec<LightRigLight>,
    /// The selected light count, which is the length of `lights`.
    pub light_count: u64,
    /// How many selected lights bake direct and indirect light. The direct
    /// pass samples those with positive power.
    pub direct_indirect: u64,
    /// How many selected lights bake only indirect light.
    pub indirect: u64,
    /// Ungrouped lights a named page left out, in description order.
    #[serde(default)]
    pub excluded_ungrouped: Vec<String>,
}

/// One resolved light group and the mode every light in it bakes with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LightRigGroup {
    pub name: String,
    pub mode: LightMode,
}

/// One selected light and the group and mode the bake resolved for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LightRigLight {
    pub name: String,
    /// The light's group, or none for a light outside every group.
    pub group: Option<String>,
    pub mode: LightMode,
}

/// How many texels a page held and how the charts triangulated.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TexelCounts {
    pub page_texels: u64,
    pub valid_texels: u64,
    /// Not measured yet. The rasteriser counts mirrored triangles, not texels.
    pub back_facing: u64,
    /// Not measured yet. The footprint check is not implemented.
    pub outside_chart: u64,
    /// Triangles whose light-map winding is reversed.
    #[serde(default)]
    pub mirrored_triangles: u64,
    /// Triangles with no light-map area.
    #[serde(default)]
    pub degenerate_triangles: u64,
}

/// Whether the footprint check ran.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FootprintStatus {
    /// The secondary-hit test is not implemented.
    #[default]
    NotChecked,
    Passed,
    Failed,
}

/// The footprint result: light that landed outside a packed chart.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Footprint {
    pub status: FootprintStatus,
    pub checked_texels: u64,
    pub outside_chart_texels: u64,
}

/// One model's share of a shared page.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelAuditRecord {
    pub mesh: u32,
    pub name: String,
    /// Shipped chart texels for each square metre of world surface.
    pub density: f64,
    /// The least distance from one of the model's charts to another chart, in
    /// shipped texels. None means no pair came within the padding ring.
    #[serde(default)]
    pub worst_margin_texels: Option<f32>,
}

/// The page audit's counts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditRecord {
    pub shipped_size: u32,
    pub bake_size: u32,
    /// The sizes the audit rasterised, ascending; the first is the coarsest.
    pub sampled_sizes: Vec<u32>,
    pub coarsest_size: u32,
    pub chart_overlaps: u64,
    pub zero_area_triangles: u64,
    /// The scene loader refuses these before a page is rasterised, so a written
    /// manifest holds zero.
    pub texture_uv_set_conflicts: u64,
    pub margin_conflicts: u64,
    /// Tandoor's chart margin at every sampled size, in that size's texels.
    pub margin_texels: f32,
    /// The least margin at the coarsest sampled size.
    pub worst_margin_texels: Option<f32>,
    pub sizes: Vec<SizeAuditRecord>,
    #[serde(default)]
    pub models: Vec<ModelAuditRecord>,
}

/// One sampled size's audit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SizeAuditRecord {
    pub size: u32,
    pub charts: u64,
    pub chart_overlaps: u64,
    pub margin_conflicts: u64,
    pub worst_margin_texels: Option<f32>,
}

/// The page's radiance calibration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Calibration {
    /// The radiance encoding: `linear E/pi`.
    pub radiance: String,
    /// The engine's near-black line in linear light at map scale 1: the midpoint
    /// between the decodes of sRGB bytes 7 and 8.
    pub near_black_radiance: f64,
    /// Page texels whose largest channel is below the line.
    pub near_black_texels: u64,
    /// That count as a share of the page's texels.
    pub near_black_share: f64,
    /// How the engine turns the map into light: `map scale times material intensity`.
    pub intensity_convention: String,
    /// The scene's unit scale.
    pub unit_scale: f32,
}

impl Manifest {
    /// A manifest for a run that has not yet written outputs.
    pub fn new(version: &str) -> Self {
        Self {
            format: FORMAT.to_owned(),
            schema_version: SCHEMA_VERSION,
            baker: Baker {
                name: "tandoor".to_owned(),
                version: version.to_owned(),
            },
            adapter: None,
            inputs: BTreeMap::new(),
            settings: serde_json::Value::Null,
            trace: None,
            page: None,
            audit: None,
            calibration: None,
            outputs: Vec::new(),
            timings: BTreeMap::new(),
            texels: TexelCounts::default(),
            footprint: Footprint::default(),
            warnings: Vec::new(),
        }
    }
}
