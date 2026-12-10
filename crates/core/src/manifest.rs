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
    /// The direction map, when the bake wrote one.
    #[serde(default)]
    pub direction: Option<DirectionRecord>,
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
    /// Triangles whose light-map winding is reversed.
    #[serde(default)]
    pub mirrored_triangles: u64,
    /// Triangles with no light-map area.
    #[serde(default)]
    pub degenerate_triangles: u64,
}

/// Whether the footprint check ran and passed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FootprintStatus {
    /// The trace produced no secondary hits to check.
    #[default]
    NotChecked,
    Passed,
    /// The page's share or one target's share was above its limit.
    Failed,
}

/// The footprint result: secondary hits whose light-map coordinate landed
/// outside every packed chart.
///
/// A secondary hit counts when the kernel shades the hit surface through the
/// page, which is every opaque or partial hit on a target surface along an
/// indirect path. A shadow ray that only finds an occluder is not shaded at the
/// hit and is not counted.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Footprint {
    pub status: FootprintStatus,
    /// Secondary hits on target surfaces.
    pub checked_hits: u64,
    /// Checked hits whose light-map coordinate fell in an uncovered texel, or
    /// outside the page.
    pub outside_chart_hits: u64,
    /// The outside-chart hits as a share of the checked hits.
    pub outside_chart_share: f64,
    /// The page texels that a packed chart covers, as a share of the page.
    pub page_covered_share: f64,
    /// The largest outside-chart share the bake tolerates.
    pub max_outside_chart_share: f32,
    /// The chart mask's bytes, one bit for every page texel.
    #[serde(default)]
    pub chart_mask_bytes: u64,
    /// The result for each target mesh, in mesh order. A target with no
    /// secondary hits is present with zero counts and `notChecked`.
    #[serde(default)]
    pub targets: Vec<TargetFootprintRecord>,
}

/// One target's footprint result.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetFootprintRecord {
    /// The scene mesh index.
    pub mesh: u32,
    /// The target mesh's name.
    pub name: String,
    /// Secondary hits on the target surface.
    pub checked_hits: u64,
    /// Checked hits whose light-map coordinate fell outside every chart.
    pub outside_chart_hits: u64,
    /// The outside-chart hits as a share of the target's checked hits.
    pub outside_chart_share: f64,
    /// Whether the target passed its rule. A target with no hits is
    /// `notChecked`; one with fewer than [`TARGET_MIN_CHECKED_HITS`] hits
    /// cannot fail.
    pub status: FootprintStatus,
}

/// The largest outside-chart share one target may carry before the bake fails,
/// once it has enough checked hits for the share to mean something.
///
/// The demo's worst target reads 0.141 % at a 4096 page (the candlestick) and
/// 1.93 % at a 256 page (a table leg), where chart-edge texels cover a larger
/// share of a small surface. Five per cent leaves the coarse page its noise
/// while a chart missing from the atlas reads as the whole share.
pub const TARGET_MAX_OUTSIDE_CHART_SHARE: f64 = 0.05;

/// The least checked hits a target needs before its share can fail a bake.
///
/// Below this, a few boundary hits can read as a large share on a surface whose
/// lost light is negligible.
pub const TARGET_MIN_CHECKED_HITS: u64 = 16;

/// True when one target's footprint counts fail its rule.
///
/// The rule is **strictly more than** [`TARGET_MAX_OUTSIDE_CHART_SHARE`]: a
/// share equal to the limit passes, the same equality the page rule uses for
/// its own limit. A target with no hits, or too few hits for the share to be
/// meaningful, never fails. A page's whole share is checked separately with the
/// description's limit; a target whose chart covers no texel at all is refused
/// by the chart-existence check before tracing, whatever its hit count.
pub fn target_footprint_fails(checked_hits: u64, outside_chart_hits: u64) -> bool {
    checked_hits >= TARGET_MIN_CHECKED_HITS
        && outside_chart_hits as f64 > TARGET_MAX_OUTSIDE_CHART_SHARE * checked_hits as f64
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

/// The direction map a bake wrote, and what its pass measured.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectionRecord {
    /// The direction EXR beside the radiance file.
    pub file: String,
    /// The map's side in texels.
    pub size: u32,
    /// True when each light's range cut its effect off.
    pub range_cut: bool,
    /// The lights that built the map, in the request's order.
    pub lights: Vec<String>,
    /// The page texels that a packed chart covers.
    pub covered_texels: u64,
    /// The covered texels whose sum had no direction and stayed zero.
    pub zero_vectors: u64,
    /// The zero vectors as a share of the covered texels.
    pub zero_share: f64,
    /// The shadow rays the pass cast.
    pub rays: u64,
    /// The pass's measured time in seconds.
    pub seconds: f64,
    /// True when the pass ran without a nondeterministic step. The direction
    /// pass has no random samples: one shadow ray for each light at each
    /// emitter sample, so the same inputs give the same map.
    pub deterministic: bool,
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
            direction: None,
            outputs: Vec::new(),
            timings: BTreeMap::new(),
            texels: TexelCounts::default(),
            footprint: Footprint::default(),
            warnings: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_fails_only_after_enough_hits_and_a_large_share() {
        assert!(!target_footprint_fails(0, 0), "no hits is not a failure");
        assert!(!target_footprint_fails(15, 15), "too few hits for a share");
        assert!(!target_footprint_fails(16, 0));
        // The rule is strictly more than five per cent: equality passes at an
        // exact share, and one hit more fails.
        assert!(!target_footprint_fails(100, 5), "exactly 5 % passes");
        assert!(target_footprint_fails(100, 6), "6 % fails");
        assert!(!target_footprint_fails(1000, 50), "exactly 5 % passes");
        assert!(target_footprint_fails(1000, 51), "one hit above it");
        assert!(target_footprint_fails(16, 16), "a missing chart");

        // The demo's measured worst targets pass: table_top at 4096 and a
        // table leg and the candlestick at 256.
        assert!(!target_footprint_fails(1_785_333_365, 62_458));
        assert!(!target_footprint_fails(35_199, 678));
        assert!(!target_footprint_fails(17_587, 279));
    }
}
