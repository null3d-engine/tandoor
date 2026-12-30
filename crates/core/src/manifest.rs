//! The manifest that records what a bake read and what it wrote.
//!
//! The manifest is the baker's own record. It is not part of Null3D's light-map
//! format; the encoder reads the EXR and the glTF, and this file says where they
//! came from.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bake::LightMode;
use crate::texture::TextureFilter;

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
    /// The chart mask and raster record, when the bake wrote them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<DiagnosticsRecord>,
    /// The row band, when the trace was a diagnostic row-band run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<RowBandRecord>,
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
    /// The file's path from the manifest's folder, with forward slashes.
    pub file: String,
    pub kind: String,
    #[serde(default)]
    pub light_group: Option<String>,
    /// The file's SHA-256, as lowercase hexadecimal. A file that has another
    /// one is not the file of this manifest's bake.
    #[serde(default)]
    pub sha256: Option<String>,
}

/// A diagnostic file that a bake wrote on request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticFileRecord {
    /// The file's path from the manifest's folder, with forward slashes.
    pub file: String,
    /// The file's length in bytes.
    pub bytes: u64,
    /// The file's SHA-256, as lowercase hexadecimal.
    pub sha256: String,
}

/// The chart mask and the per-texel raster record.
///
/// Both are opt-in diagnostics. The mask is one byte for each page texel, row 0
/// at v = 0. The raster record has one 12-byte entry for each shading texel, in
/// page order: the page texel, its owner triangle and its stored barycentrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsRecord {
    /// The chart-mask file, when the bake wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<DiagnosticFileRecord>,
    /// The raster-record file, when the bake wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raster_record: Option<DiagnosticFileRecord>,
    /// The raster record's SHA-256. It is present whenever the mask or the
    /// record was asked for, so a reader can compare the chart ownership
    /// without the record file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raster_record_digest: Option<String>,
}

/// The page rows a diagnostic row-band trace ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RowBandRecord {
    /// The first requested row, zero-based.
    pub start: u32,
    /// The row after the last requested row.
    pub end: u32,
    /// The first page row actually traced, at the start of its full-width band.
    pub traced_start: u32,
    /// The row after the last page row actually traced.
    pub traced_end: u32,
    /// Always true: a row-band run is a diagnostic probe, never a gate product.
    pub diagnostic: bool,
}

/// The page that a manifest describes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRecord {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub uv_set: u32,
    /// The page's texture filtering default.
    #[serde(default)]
    pub filter: TextureFilter,
    /// The largest mip level index any material texture bucket allocated.
    #[serde(default)]
    pub texture_max_level: u32,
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
    /// The page's or a target's beyond-band share was above the epsilon.
    Failed,
}

/// How many outside-chart hits fall in each distance band from the nearest
/// chart, measured in bake-page texels.
///
/// The distances are exact Euclidean distances to the nearest covered texel.
/// Each hit counts in the first band that holds it, so the buckets partition
/// the outside-chart hits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FootprintDistanceBuckets {
    /// Hits less than one texel from a chart.
    pub under_one: u64,
    /// Hits from one texel to less than two.
    pub under_two: u64,
    /// Hits from two texels to less than three.
    pub under_three: u64,
    /// Hits from three texels to less than eight.
    pub under_eight: u64,
    /// Hits from eight texels to less than sixteen.
    pub under_sixteen: u64,
    /// Hits sixteen texels or further from a chart.
    pub sixteen_or_more: u64,
}

impl FootprintDistanceBuckets {
    /// Build the record from the kernel's bucket array.
    pub fn from_counts(counts: [u64; 6]) -> Self {
        Self {
            under_one: counts[0],
            under_two: counts[1],
            under_three: counts[2],
            under_eight: counts[3],
            under_sixteen: counts[4],
            sixteen_or_more: counts[5],
        }
    }

    /// The hits across every band.
    pub fn total(&self) -> u64 {
        self.under_one
            + self.under_two
            + self.under_three
            + self.under_eight
            + self.under_sixteen
            + self.sixteen_or_more
    }
}

/// Why the page-level band check ran or did not.
///
/// The page rule compares a share of the page's checked hits. A page whose
/// target list is a subset has a smaller checked set, so the same residual is a
/// larger share; a page with one target has no cross-target aggregate at all.
/// Below the epsilon's resolution floor the share cannot resolve a failure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FootprintPageCheck {
    /// Two or more targets contributed and the page met the resolution floor.
    #[default]
    Checked,
    /// One target contributed checked hits. The target band decides.
    SingleTarget,
    /// The page's checked hits are below `16 / epsilon`. The target bands
    /// decide.
    BelowResolutionFloor,
    /// The trace covered a diagnostic row band, so the footprint checks are
    /// reported as diagnostics and do not decide the run.
    Diagnostic,
}

/// The footprint result: secondary hits whose light-map coordinate landed
/// outside every packed chart.
///
/// A secondary hit counts when the kernel shades the hit surface through the
/// page, which is every opaque or partial hit on a target surface along an
/// indirect path. A shadow ray that only finds an occluder is not shaded at the
/// hit and is not counted.
///
/// The acceptance rule is the banded rule: every outside-chart hit must lie
/// within the loader's padding ring, except for a share of the checked hits no
/// larger than the epsilon. The ring is given in texels at the loaded map's
/// resolution and converted to UV, so the page side does not change the limit.
/// The flat outside-chart shares and their statuses are diagnostics.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Footprint {
    /// The banded rule's status.
    pub status: FootprintStatus,
    /// Why the page check ran or did not. When it did not, the target checks
    /// decide and the page's shares are diagnostics.
    #[serde(default)]
    pub page_check: FootprintPageCheck,
    /// The pass/fail basis, so a reader can tell which rule the status uses.
    pub basis: String,
    /// The loader's padding ring, in texels at the loaded map's resolution.
    pub ring_texels: u32,
    /// The loaded map's side, which sets the ring's UV width.
    pub loaded_size: u32,
    /// The share of the page's checked hits allowed beyond the ring.
    pub epsilon: f64,
    /// The share of one target's own checked hits allowed beyond the ring.
    pub target_epsilon: f64,
    /// The ring as a UV distance, `ringTexels / loadedSize`.
    pub allowed_uv_distance: f64,
    /// The ring in bake-page texels: the UV distance times the page side.
    pub band_texels: f64,
    /// Secondary hits on target surfaces.
    pub checked_hits: u64,
    /// Checked hits whose light-map coordinate fell in an uncovered texel, or
    /// outside the page.
    pub outside_chart_hits: u64,
    /// The outside-chart hits as a share of the checked hits. Diagnostic.
    pub outside_chart_share: f64,
    /// Outside-chart hits beyond the ring.
    pub beyond_band_hits: u64,
    /// The beyond-ring hits as a share of the checked hits.
    pub beyond_band_share: f64,
    /// The page texels that a packed chart covers, as a share of the page.
    pub page_covered_share: f64,
    /// The largest outside-chart share tolerated as a diagnostic.
    pub max_outside_chart_share: f32,
    /// The page's flat-rule status. Diagnostic; the banded rule decides.
    pub flat_status: FootprintStatus,
    /// The smallest share of checked hits a target needs before its flat share
    /// can report a failure. Diagnostic; the banded rule decides.
    pub target_min_checked_hits: u64,
    /// The largest flat outside-chart share one target tolerates. Diagnostic.
    pub target_max_outside_chart_share: f64,
    /// The chart mask's bytes, one bit for every page texel.
    #[serde(default)]
    pub chart_mask_bytes: u64,
    /// The page's outside-chart hits in each distance band.
    #[serde(default)]
    pub distance_buckets: FootprintDistanceBuckets,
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
    /// Diagnostic.
    pub outside_chart_share: f64,
    /// Outside-chart hits beyond the ring.
    pub beyond_band_hits: u64,
    /// The beyond-ring hits as a share of the target's checked hits.
    pub beyond_band_share: f64,
    /// Whether the target passed the banded rule. A target with no hits is
    /// `notChecked`; one with fewer than [`TARGET_MIN_CHECKED_HITS`] checked
    /// hits cannot fail.
    pub status: FootprintStatus,
    /// The target's flat-rule status. Diagnostic; the banded rule decides.
    pub flat_status: FootprintStatus,
    /// The target's outside-chart hits in each distance band.
    #[serde(default)]
    pub distance_buckets: FootprintDistanceBuckets,
}

/// The largest flat outside-chart share one target may carry in the diagnostic.
///
/// The banded rule decides a bake, not this share. The value stays in the
/// manifest so a reader can compare the diagnostic with the earlier rule.
pub const TARGET_MAX_OUTSIDE_CHART_SHARE: f64 = 0.05;

/// The least checked hits a target needs before its flat share reports a
/// failure.
///
/// The banded rule uses the same floor for its own per-target check.
pub const TARGET_MIN_CHECKED_HITS: u64 = 16;

/// True when one target's flat outside-chart share is above the diagnostic
/// threshold.
///
/// The rule is **strictly more than** [`TARGET_MAX_OUTSIDE_CHART_SHARE`]: a
/// share equal to the limit reports no failure. A target with no hits, or too
/// few hits for the share to be meaningful, never reports one. This is a
/// diagnostic: the banded rule decides whether a bake fails.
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
    /// The sub-texel shares allowed over every sampled size, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_texel_shares: Option<SubTexelSharesRecord>,
    pub zero_area_triangles: u64,
    /// The scene loader refuses these before a page is rasterised, so a written
    /// manifest holds zero.
    pub texture_uv_set_conflicts: u64,
    pub margin_conflicts: u64,
    /// The default chart margin, in texels, that a sampled size uses when the
    /// page does not declare one for that size.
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
    /// The chart margin this size was audited with, in this size's texels.
    pub margin_texels: f32,
    pub charts: u64,
    pub chart_overlaps: u64,
    /// The sub-texel shares allowed at this size, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_texel_shares: Option<SubTexelSharesRecord>,
    pub margin_conflicts: u64,
    pub worst_margin_texels: Option<f32>,
}

/// Shares the overlap rule allowed at one sampled size.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubTexelSharesRecord {
    /// The shared texel centres, summed over the allowed pairs.
    pub count: u64,
    /// The largest smaller-triangle area among the allowed pairs, in square
    /// texels at the sampled size named by `worst_uv_area_size`. This is the
    /// resolution-loss value: the finer triangle of the pair.
    pub worst_uv_area: f32,
    /// The sampled size whose texels `worst_uv_area` counts.
    pub worst_uv_area_size: u32,
    /// The larger triangle's area for the pair that set `worst_uv_area`, in
    /// square texels at the same size.
    pub worst_larger_area: f32,
    /// The least UV gap of an allowed pair, in texels at the sampled size named
    /// by `worst_gap_size`.
    pub worst_gap: f32,
    /// The sampled size whose texels `worst_gap` counts.
    pub worst_gap_size: u32,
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
    /// The declared page placement matrix, when it had one, including any
    /// uniform scale and translation. The map applies its normalised rotation
    /// from the GLB frame into the engine's world; a consumer that applies this
    /// matrix to a direction must normalise the result. It never touched
    /// radiance.
    #[serde(default)]
    pub placement: Option<[[f32; 4]; 4]>,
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
    /// Why this manifest cannot stand as a gate product, or None when it can.
    ///
    /// A diagnostic row-band manifest names only part of the page. A gate or
    /// parity consumer that accepts manifests must reject it.
    pub fn gate_product_error(&self) -> Option<String> {
        let rows = self.rows.as_ref()?;
        rows.diagnostic.then(|| {
            format!(
                "the manifest records a diagnostic row-band trace (requested rows {}..{}, traced rows {}..{}) and is not a gate product",
                rows.start, rows.end, rows.traced_start, rows.traced_end
            )
        })
    }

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
            diagnostics: None,
            rows: None,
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
    fn a_diagnostic_row_band_manifest_is_not_a_gate_product() {
        let mut manifest = Manifest::new("test");
        assert_eq!(manifest.gate_product_error(), None);
        manifest.rows = Some(RowBandRecord {
            start: 300,
            end: 400,
            traced_start: 256,
            traced_end: 512,
            diagnostic: true,
        });
        let error = manifest.gate_product_error().expect("a band is refused");
        assert!(error.contains("300..400"), "{error}");
        assert!(error.contains("256..512"), "{error}");
        assert!(error.contains("not a gate product"), "{error}");
    }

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

    /// Each count has its own decimal digit, so the total shows every band once.
    #[test]
    fn the_distance_bands_keep_their_order_and_sum_to_the_total() {
        let buckets = FootprintDistanceBuckets::from_counts([1, 20, 300, 4_000, 50_000, 600_000]);
        assert_eq!(
            buckets,
            FootprintDistanceBuckets {
                under_one: 1,
                under_two: 20,
                under_three: 300,
                under_eight: 4_000,
                under_sixteen: 50_000,
                sixteen_or_more: 600_000,
            }
        );
        assert_eq!(buckets.total(), 654_321);
    }
}
