//! The baker's public library.
//!
//! A caller names a glTF scene, a bake description, one page and an output
//! folder. [`bake`] loads the scene, builds the ray-query structures, traces
//! the page and writes the radiance EXR and the manifest, plus the direction
//! EXR when the description asks for one. The report and the progress values
//! use only plain Rust types; wgpu stays inside the GPU crate.
//!
//! The command line is one caller. The future desktop shell is another; both
//! use the same operation.

use std::error::Error as StdError;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Serialize, Serializer};
use tandoor_core::manifest::FootprintDistanceBuckets;

pub use tandoor_core::RowRange;
pub use tandoor_core::audit_faults::{AuditFault, AuditFaultKind};
pub use tandoor_core::manifest::FootprintPageCheck as PageCheck;

mod bake;
mod claims;
mod device;
mod diagnostics;
mod failure;
mod outputs;
mod page;
mod paths;
mod prepare;
mod validate;
mod warning;

pub use bake::bake;
pub use device::{DeviceInfo, DeviceLimits, SmokeReport, devices, smoke};
pub use diagnostics::{DiagnosticSummary, DiagnosticsSummary, MaskOptions, MaskReport, mask};
pub use failure::ErrorReport;
pub use outputs::write_page_file;
pub use page::{PageSelection, page_index};
pub use tandoor_gpu::{FootprintDistance, TargetFootprintDistance};
pub use validate::{PageValidation, ValidationReport, validate, validate_description};
pub use warning::Warning;

/// A bake that the library could not run.
///
/// The variants are the facade's own. Core and GPU failures keep their detail
/// as a boxed source, so a caller never names a `tandoor-core` error type.
#[derive(Debug, thiserror::Error)]
pub enum BakeError {
    #[error("{message}")]
    Description {
        message: String,
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },
    #[error("the scene cannot be baked: {message}")]
    Scene {
        message: String,
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },
    #[error("the page could not be rasterised: {message}")]
    Raster {
        message: String,
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },
    #[error("the radiance image could not be written: {message}")]
    Exr {
        message: String,
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },
    #[error("could not read {path}: {source}")]
    Read {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("could not read {path}, which scene.file of the bake description names: {source}")]
    SceneFile {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("could not write {path}: {source}")]
    Write {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("the manifest could not be encoded: {message}")]
    Manifest {
        message: String,
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },
    #[error("page {index} does not exist; the description has {count} page(s)")]
    PageOutOfRange { index: usize, count: usize },
    #[error("no page named {name}; an index is all digits; the description names: {names}")]
    PageNotFound {
        name: String,
        names: String,
        /// The closest page name, when the given one looks like a typo.
        nearest: Option<String>,
    },
    #[error("{selector} is not a valid page index")]
    InvalidPageIndex { selector: String },
    #[error("refusing to overwrite {paths}")]
    OutputExists { paths: String },
    #[error(
        "refusing to replace {path}, which belongs to page {owner}; its manifest names the file"
    )]
    OutputOfAnotherPage { path: String, owner: String },
    #[error("{first} and {second} name the same file; each output needs its own path")]
    DiagnosticPathCollision { first: String, second: String },
    #[error(
        "{path} follows more than {max} symlinks; an over-long or cyclic link chain is not a safe output path"
    )]
    OutputSymlinkChain { path: String, max: usize },
    #[error("the output file {path} has no UTF-8 file name")]
    OutputName { path: String },
    #[error("{path} is the file that tandoor locks; an output needs another name")]
    ReservedOutputName { path: String },
    #[error("another run has held the outputs of {folder} for a minute")]
    OutputLocked { folder: String },
    #[error("{original}; the finished files are kept: {files}")]
    OutputKept {
        #[source]
        original: Box<BakeError>,
        /// Each file and its temporary name.
        files: String,
    },
    #[error("the outputs were only partly written: {message}")]
    OutputPartial { message: String },
    #[error("{original}; also failed to clean up: {cleanup}")]
    OutputCleanup {
        #[source]
        original: Box<BakeError>,
        cleanup: String,
    },
    #[error("the maximum outside-chart share must be from 0 to 1")]
    InvalidFootprintShare,
    #[error("the description names scene file {description}, but the caller gave {provided}")]
    SceneFileMismatch {
        description: String,
        provided: String,
    },
    #[error("the sample count must be above 0")]
    ZeroSamples,
    #[error("invalid row range {start}:{end}: START must be less than END")]
    InvalidRows { start: u32, end: u32 },
    #[error("row range {start}:{end} is outside page {page}: the page has {height} row(s)")]
    RowsOutOfRange {
        page: String,
        start: u32,
        end: u32,
        height: u32,
    },
    #[error(
        "the bake was asked for a direction map, but the description has no direction light set"
    )]
    NoDirectionSpec,
    #[error("{field} must be from 1 to 4096")]
    InvalidSize { field: &'static str },
    #[error("the bake description has no lights, and no emissive surface lights page {page}")]
    NoLights { page: String },
    #[error("page {page} selects no lights, and no emissive surface lights it")]
    PageHasNoLights { page: String },
    #[error("page {page} has no valid texels")]
    EmptyPage { page: String },
    #[error(
        "page {page} target {target} has light-map area but no covered texel; its chart is missing from the atlas"
    )]
    MissingTargetChart {
        page: String,
        /// The mesh without a chart.
        target: String,
        /// The node that holds the mesh.
        node: String,
    },
    #[error("page {page} failed the input audit:\n{}", list_faults(faults))]
    Audit {
        page: String,
        faults: Vec<AuditFault>,
    },
    #[error(
        "page {page} fails the footprint ring: {beyond} of {checked} secondary hit(s) ({share_percent:.6}%) landed beyond the {band_texels:.3}-texel padding ring (ring {ring} texels at {loaded} px), above the {epsilon:.3e} share of checked hits allowed"
    )]
    FootprintBand {
        page: String,
        checked: u64,
        beyond: u64,
        share_percent: f64,
        band_texels: f64,
        ring: u32,
        loaded: u32,
        epsilon: f64,
    },
    #[error(
        "page {page} fails the footprint ring: target {target} has {beyond} of {checked} secondary hit(s) ({share_percent:.6}%) beyond the {band_texels:.3}-texel padding ring, above the {epsilon:.3e} share of checked hits allowed once it has {min_hits} checked hits"
    )]
    FootprintTargetBand {
        page: String,
        /// The mesh with the largest share.
        target: String,
        /// The node that holds the mesh.
        node: String,
        checked: u64,
        beyond: u64,
        share_percent: f64,
        band_texels: f64,
        epsilon: f64,
        min_hits: u64,
    },
    #[error(
        "the trace reported no footprint distance histogram; the banded footprint check cannot run"
    )]
    MissingFootprintDistance,
    #[error(
        "page {page} has {texels} texel(s) with a non-finite radiance:
{details}"
    )]
    NonFiniteRadiance {
        page: String,
        texels: u64,
        details: String,
    },
    #[error("no GPU adapter is available")]
    NoAdapter,
    #[error("no GPU adapter supports ray queries: {detail}")]
    NoRayQuery { detail: String },
    #[error("the hardware path needs acceleration structures: {detail}")]
    NoStructures { detail: String },
    #[error("the run was cancelled")]
    Cancelled,
    #[error("the GPU bake failed: {message}")]
    Gpu {
        message: String,
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },
}

/// The number of faults an audit error's text lists.
const FAULT_LIST_LIMIT: usize = 16;

/// One indented line for each fault, up to the list limit.
fn list_faults(faults: &[AuditFault]) -> String {
    let mut lines: Vec<String> = faults
        .iter()
        .take(FAULT_LIST_LIMIT)
        .map(|fault| format!("  {}", fault.message))
        .collect();
    if faults.len() > FAULT_LIST_LIMIT {
        lines.push(format!("  and {} more", faults.len() - FAULT_LIST_LIMIT));
    }
    lines.join("\n")
}

impl BakeError {
    /// A facade-owned description failure.
    pub(crate) fn description(error: impl StdError + Send + Sync + 'static) -> Self {
        Self::Description {
            message: error.to_string(),
            source: Box::new(error),
        }
    }

    /// A facade-owned scene failure.
    pub(crate) fn scene(error: impl StdError + Send + Sync + 'static) -> Self {
        Self::Scene {
            message: error.to_string(),
            source: Box::new(error),
        }
    }

    /// A facade-owned raster failure.
    pub(crate) fn raster(error: impl StdError + Send + Sync + 'static) -> Self {
        Self::Raster {
            message: error.to_string(),
            source: Box::new(error),
        }
    }

    /// A facade-owned EXR failure.
    pub(crate) fn exr(error: impl StdError + Send + Sync + 'static) -> Self {
        Self::Exr {
            message: error.to_string(),
            source: Box::new(error),
        }
    }

    /// A facade-owned manifest failure.
    pub(crate) fn manifest(error: impl StdError + Send + Sync + 'static) -> Self {
        Self::Manifest {
            message: error.to_string(),
            source: Box::new(error),
        }
    }

    /// A GPU failure with its detail kept as a source.
    pub(crate) fn gpu(error: anyhow::Error) -> Self {
        Self::Gpu {
            message: format!("{error:#}"),
            source: error.into(),
        }
    }
}

/// Where a bake writes its radiance and manifest.
///
/// The two variants differ only in the radiance file name: a folder uses the
/// page's sanitised name, and a file uses the caller's exact path. Both write
/// `<stem>.manifest.json` beside the radiance file, with its stem, so every
/// page in a folder keeps its own manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputTarget {
    /// A folder that receives the page-named radiance EXR and manifest.
    Folder(PathBuf),
    /// One radiance EXR at this exact path; the manifest goes beside it.
    File(PathBuf),
}

/// How a bake treats a direction map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectionOutput {
    /// Bake the direction map when the description asks for one.
    Description,
    /// Do not bake a direction map, whatever the description asks.
    Off,
    /// Bake the direction map beside the radiance file with the default name.
    Default,
    /// Bake the direction map to this exact file.
    File(PathBuf),
}

impl DirectionOutput {
    /// True when this choice bakes a map regardless of the description.
    pub fn is_enabled(&self) -> bool {
        !matches!(self, Self::Off | Self::Description)
    }
}

/// The inputs to one page bake.
#[derive(Debug, Clone)]
pub struct BakeOptions {
    /// The glTF scene. It must be the file that the description names.
    pub scene: PathBuf,
    /// The bake description, as JSON.
    pub bake: PathBuf,
    /// The page to bake, by index or by name.
    pub page: PageSelection,
    /// The shipped page side for a square map. None uses the bake page's side.
    ///
    /// The audit's per-model density is reported at this size.
    pub shipped_size: Option<u32>,
    /// The page sides the material samples. Empty uses the page's own list.
    ///
    /// Every size is audited for chart overlap and margin; the page's
    /// `sampledSizes` and the shipped size are always added. A consumer that
    /// samples a half-size direction level lists that side in the description.
    pub sampled_sizes: Vec<u32>,
    /// The samples for each texel, or the description's count.
    pub samples: Option<u32>,
    /// Trace with the software hierarchy instead of hardware ray queries.
    ///
    /// This is the two-way choice that the report names as [`TraceMode`]. The
    /// software path needs no ray-query feature.
    pub software: bool,
    /// Write the radiance EXR and the manifest here. None only measures.
    pub output: Option<OutputTarget>,
    /// Replace the page's existing output files instead of refusing.
    ///
    /// A file that another page's manifest names is never replaced.
    pub force: bool,
    /// The largest flat outside-chart share kept as a diagnostic, from 0 to 1.
    /// None uses the description's value. This value no longer decides a bake;
    /// the banded footprint rule does.
    pub max_outside_chart_share: Option<f32>,
    /// Where to write the direction map, when the bake makes one.
    pub direction: DirectionOutput,
    /// The distance-histogram file the caller will write, or None. Some keeps
    /// the histogram in the report and lets the collision guard see the path;
    /// the bake always measures the distances for the ring check.
    pub footprint_distance: Option<PathBuf>,
    /// Write the chart mask and the per-texel raster record. None writes
    /// neither, so a default bake is unchanged.
    pub diagnostics: Option<DiagnosticOptions>,
    /// Trace only the diagnostic row band covering this half-open row range.
    /// None traces the full page and leaves the default path unchanged.
    pub rows: Option<RowRange>,
}

/// The opt-in diagnostic files a bake writes beside its radiance.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiagnosticOptions {
    /// The chart-mask file: one byte for each page texel, 0 or 1, row 0 at
    /// v = 0.
    pub mask: Option<PathBuf>,
    /// The raster-record file: one 12-byte entry for each shading texel, in
    /// page order, holding the page texel, its owner triangle and its stored
    /// barycentrics, each as a little-endian `u32`.
    pub raster_record: Option<PathBuf>,
}

impl DiagnosticOptions {
    /// True when neither diagnostic file was asked for.
    pub fn is_empty(&self) -> bool {
        self.mask.is_none() && self.raster_record.is_none()
    }

    /// The files asked for.
    pub(crate) fn paths(&self) -> Vec<&Path> {
        [&self.mask, &self.raster_record]
            .into_iter()
            .filter_map(Option::as_deref)
            .collect()
    }
}

impl BakeOptions {
    /// Options for the first page, with the description's samples.
    pub fn new(scene: impl Into<PathBuf>, bake: impl Into<PathBuf>) -> Self {
        Self {
            scene: scene.into(),
            bake: bake.into(),
            page: PageSelection::Index(0),
            shipped_size: None,
            sampled_sizes: Vec::new(),
            samples: None,
            software: false,
            output: None,
            force: false,
            max_outside_chart_share: None,
            direction: DirectionOutput::Description,
            footprint_distance: None,
            diagnostics: None,
            rows: None,
        }
    }
}

/// A shared flag that stops an operation at its next check.
///
/// Clones share one flag, so the caller can keep one and hand another to the
/// operation.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    /// A token that is not cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask the operation to stop at its next check.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// True when [`cancel`](Self::cancel) has run.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Where a bake has reached.
#[derive(Debug, Clone)]
pub enum Progress {
    /// The GPU that runs the trace.
    Adapter(AdapterInfo),
    /// The scene has loaded and flattened.
    Scene(SceneSummary),
    /// The bake found something that the caller may not expect. The report
    /// repeats every warning; this one still arrives when the bake then fails.
    Warning(Warning),
    /// The acceleration structures are ready.
    Structures(StructureSummary),
    /// The page's light-map charts are rasterised.
    Rasterised(RasterProgress),
    /// One trace band finished.
    Band(BandProgress),
}

/// The path that intersects rays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TraceMode {
    /// Hardware ray queries.
    Hardware,
    /// The software hierarchy over the flat triangles.
    Software,
}

impl TraceMode {
    /// A short name for messages.
    pub fn label(self) -> &'static str {
        match self {
            Self::Hardware => "hardware ray query",
            Self::Software => "software hierarchy",
        }
    }
}

/// The adapter that ran the bake.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterInfo {
    pub name: String,
    pub backend: String,
    pub driver: String,
    pub driver_info: String,
    pub device_type: String,
}

/// The flattened scene's size.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneSummary {
    pub meshes: usize,
    pub targets: usize,
    pub triangles: u64,
}

impl SceneSummary {
    pub(crate) fn of(scene: &tandoor_core::scene::Scene) -> Self {
        Self {
            meshes: scene.meshes.len(),
            targets: scene.targets().count(),
            triangles: scene.triangle_count,
        }
    }
}

/// The hardware acceleration structures' size and build time.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StructureSummary {
    pub meshes: usize,
    pub shadowless: usize,
    pub input_bytes: u64,
    pub seconds: f64,
}

/// The rasteriser's result for one page.
#[derive(Debug, Clone)]
pub struct RasterProgress {
    pub page: String,
    pub width: u32,
    pub height: u32,
    pub page_texels: u64,
    pub valid_texels: u64,
    pub mirrored_triangles: u64,
    pub degenerate_triangles: u64,
    pub charts: u64,
    pub seconds: f64,
}

/// One trace band's result.
#[derive(Debug, Clone)]
pub struct BandProgress {
    pub rows: (u32, u32),
    pub texels: u32,
    /// The fraction of the page's rows that this band completes. A page whose
    /// last rows hold no valid texels can finish below 1.0.
    pub fraction: f32,
    pub seconds: f64,
}

/// One page of a description.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageSummary {
    pub name: String,
    /// The page's zero-based index in the description.
    pub index: usize,
    /// The pages that the description has.
    pub count: usize,
    pub width: u32,
    pub height: u32,
}

/// What the direction pass measured.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectionSummary {
    pub width: u32,
    pub height: u32,
    /// True when each light's range cut its effect off.
    pub range_cut: bool,
    /// The lights that built the map, in the request's order.
    pub lights: Vec<String>,
    /// The page texels that a packed chart covers.
    pub covered_texels: u64,
    /// The covered texels whose stored direction is zero.
    pub zero_vectors: u64,
    /// The zero vectors as a share of the covered texels.
    pub zero_share: f64,
    /// The shadow rays the pass cast.
    pub rays: u64,
    /// The pass's measured time in seconds.
    pub seconds: f64,
}

/// The page's texel counts and chart count.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TexelCounts {
    pub page_texels: u64,
    pub valid_texels: u64,
    pub mirrored_triangles: u64,
    pub degenerate_triangles: u64,
    pub charts: u64,
}

/// The engine's near-black line in linear light at map scale 1: the midpoint
/// between the decodes of sRGB bytes 7 and 8.
pub const NEAR_BLACK_RADIANCE: f64 = 15.0 / (255.0 * 2.0 * 12.92);

/// What the traced radiance holds.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RadianceStats {
    pub lit_texels: u64,
    pub mean_luminance: f64,
    pub max_luminance: f32,
    pub non_finite_texels: u64,
    /// Valid texels whose largest channel is below [`NEAR_BLACK_RADIANCE`].
    pub near_black_texels: u64,
}

/// The trace's cost.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceSummary {
    pub rays: u64,
    pub seconds: f64,
    pub bands: usize,
    pub bvh_nodes: usize,
    pub bvh_seconds: f64,
}

/// Whether the footprint check ran and passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FootprintStatus {
    /// No secondary hit reached a target surface, so nothing was checked.
    NotChecked,
    /// Every outside-chart hit lay within the loader's padding ring, or its
    /// share stayed at or below the epsilon.
    Passed,
    /// A share of the checked hits above the epsilon landed beyond the ring.
    Failed,
}

impl FootprintStatus {
    /// A short name for messages.
    pub fn label(self) -> &'static str {
        match self {
            Self::NotChecked => "not checked",
            Self::Passed => "passed",
            Self::Failed => "failed",
        }
    }
}

/// The footprint check's result for one page.
///
/// A secondary hit on a target surface is shaded through the target's light
/// map. The check counts such hits and the ones whose light-map coordinate
/// lands outside every packed chart, where the map cannot hold their light.
///
/// A bake passes when every outside-chart hit lies within the loader's padding
/// ring, except for a share of the checked hits no larger than the epsilon. The
/// ring is given in texels at the loaded map's resolution and converted to UV,
/// so its width does not depend on the page side. The flat outside-chart shares
/// and their statuses are diagnostics.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FootprintSummary {
    /// Whether the page passed the banded rule. A target that fails its own
    /// part of the rule fails the bake with a named error before a summary is
    /// returned.
    pub status: FootprintStatus,
    /// Why the page check ran or did not. When it did not, the target checks
    /// decide and the page's shares are diagnostics.
    pub page_check: PageCheck,
    /// The pass/fail basis: the loader's padding ring.
    pub basis: &'static str,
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
    /// The ring in bake-page texels.
    pub band_texels: f64,
    /// Secondary hits on target surfaces.
    pub checked_hits: u64,
    /// Checked hits whose light-map coordinate fell outside every chart.
    pub outside_chart_hits: u64,
    /// The outside-chart hits as a share of the checked hits. Diagnostic.
    pub outside_chart_share: f64,
    /// Outside-chart hits beyond the ring.
    pub beyond_band_hits: u64,
    /// The beyond-ring hits as a share of the checked hits.
    pub beyond_band_share: f64,
    /// The page texels that a packed chart covers, as a share of the page.
    pub page_covered_share: f64,
    /// The largest outside-chart share kept as a diagnostic.
    pub max_outside_chart_share: f32,
    /// The page's flat-rule status. Diagnostic; the banded rule decides.
    pub flat_status: FootprintStatus,
    /// The chart mask's bytes, one bit for each page texel.
    pub mask_bytes: u64,
    /// The page's outside-chart hits in each distance band.
    pub distance_buckets: FootprintDistanceBuckets,
    /// Each target's result, in mesh order. A target with no hits is present
    /// with zero counts and a not-checked status.
    pub targets: Vec<TargetFootprintSummary>,
}

/// One target's footprint result.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetFootprintSummary {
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
    /// Whether the target passed the banded rule. A target with no hits is not
    /// checked; one with fewer than the rule's least hits cannot fail.
    pub status: FootprintStatus,
    /// The target's flat-rule status. Diagnostic; the banded rule decides.
    pub flat_status: FootprintStatus,
    /// The target's outside-chart hits in each distance band.
    pub distance_buckets: FootprintDistanceBuckets,
}

/// The measured times, in seconds.
///
/// `setup` is the trace call's work outside the timed bands and the BVH build:
/// buffer allocation, shader compilation and pipeline creation. `structures`
/// is present only when the hardware structures were built; `bvh` only when the
/// software hierarchy was built.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Timings {
    pub load: f64,
    pub setup: f64,
    pub structures: Option<f64>,
    pub bvh: Option<f64>,
    pub raster: f64,
    pub trace: f64,
    /// The direction pass's time, or zero when the bake made no direction map.
    pub direction: f64,
    pub write: f64,
    pub total: f64,
}

/// The files that a bake wrote.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputPaths {
    #[serde(serialize_with = "path_text")]
    pub radiance: PathBuf,
    #[serde(serialize_with = "path_text")]
    pub manifest: PathBuf,
    /// The direction EXR, when the bake made one.
    #[serde(serialize_with = "optional_path_text")]
    pub direction: Option<PathBuf>,
}

/// What a bake measured and produced.
///
/// The mode, bounce counts and sample count are the values the kernel ran, not
/// the description's requested settings.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BakeReport {
    pub mode: TraceMode,
    pub diffuse_bounces: u32,
    pub glossy_bounces: u32,
    pub samples: u32,
    pub adapter: AdapterInfo,
    pub scene: SceneSummary,
    pub page: PageSummary,
    /// The hardware structures, or none when the software path ran.
    pub structures: Option<StructureSummary>,
    pub texels: TexelCounts,
    pub radiance: RadianceStats,
    pub footprint: FootprintSummary,
    pub trace: TraceSummary,
    /// The direction map's result, when the bake made one.
    pub direction: Option<DirectionSummary>,
    /// The outside-hit distance histogram, when the diagnostic was asked for.
    #[serde(skip)]
    pub footprint_distance: Option<FootprintDistance>,
    /// The chart mask and raster record, when the bake wrote them.
    pub diagnostics: Option<DiagnosticsSummary>,
    /// The diagnostic row range, when this was a row-band run.
    pub rows: Option<RowRange>,
    /// The page rows actually traced in a row-band run: the full-width bands
    /// intersecting the requested range.
    pub traced_rows: Option<(u32, u32)>,
    pub timings: Timings,
    pub output: Option<OutputPaths>,
    /// What the bake did with its inputs that the caller may not expect. The
    /// manifest records the same messages.
    ///
    /// The serialised report leaves them out, because a run that fails has
    /// warnings and no report: a caller writes them beside either.
    #[serde(skip)]
    pub warnings: Vec<Warning>,
}

/// Serialise a path as the text that messages show for it.
pub(crate) fn path_text<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&path.display())
}

fn optional_path_text<S: Serializer>(
    path: &Option<PathBuf>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match path {
        Some(path) => serializer.serialize_some(&path.display().to_string()),
        None => serializer.serialize_none(),
    }
}

/// An error once the caller has asked to stop.
pub(crate) fn ensure_running(cancel: &CancellationToken) -> Result<(), BakeError> {
    if cancel.is_cancelled() {
        Err(BakeError::Cancelled)
    } else {
        Ok(())
    }
}

/// Store a file, naming the path on failure.
pub(crate) fn write_file(path: &Path, contents: impl AsRef<[u8]>) -> Result<(), BakeError> {
    std::fs::write(path, contents).map_err(|source| BakeError::Write {
        path: path.display().to_string(),
        source,
    })
}

/// The locks of a disk that has none.
#[cfg(test)]
pub(crate) const NO_LOCKS: claims::Locking = claims::Locking {
    try_lock: |_| {
        Err(std::fs::TryLockError::Error(
            std::io::ErrorKind::Unsupported.into(),
        ))
    },
    ..claims::Locking::SYSTEM
};

/// A new, empty folder for one test.
#[cfg(test)]
pub(crate) fn test_folder(tag: &str) -> PathBuf {
    use std::sync::atomic::AtomicU32;

    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let folder = std::env::temp_dir().join(format!(
        "tandoor-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("the folder");
    folder
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    fn source(error: &BakeError) -> String {
        error.source().map(ToString::to_string).unwrap_or_default()
    }

    #[test]
    fn the_error_constructors_keep_the_detail() {
        let error = BakeError::description(std::io::Error::other("description detail"));
        assert!(matches!(error, BakeError::Description { .. }));
        assert!(error.to_string().contains("description detail"));
        assert_eq!(source(&error), "description detail");

        let error = BakeError::scene(std::io::Error::other("scene detail"));
        assert!(matches!(error, BakeError::Scene { .. }));
        assert!(error.to_string().contains("scene detail"));

        let error = BakeError::raster(std::io::Error::other("raster detail"));
        assert!(matches!(error, BakeError::Raster { .. }));
        assert!(error.to_string().contains("raster detail"));

        let error = BakeError::exr(std::io::Error::other("exr detail"));
        assert!(matches!(error, BakeError::Exr { .. }));
        assert!(error.to_string().contains("exr detail"));

        let error = BakeError::manifest(std::io::Error::other("manifest detail"));
        assert!(matches!(error, BakeError::Manifest { .. }));
        assert!(error.to_string().contains("manifest detail"));

        let error = BakeError::gpu(anyhow::anyhow!("gpu detail"));
        assert!(matches!(error, BakeError::Gpu { .. }));
        assert!(error.to_string().contains("gpu detail"));
        assert!(source(&error).contains("gpu detail"));
    }

    #[test]
    fn a_cancellation_token_is_shared_between_clones() {
        let token = CancellationToken::new();
        let clone = token.clone();
        assert!(!token.is_cancelled());
        clone.cancel();
        assert!(token.is_cancelled());
        assert!(clone.is_cancelled());
    }

    #[test]
    fn the_trace_modes_have_labels() {
        assert_eq!(TraceMode::Hardware.label(), "hardware ray query");
        assert_eq!(TraceMode::Software.label(), "software hierarchy");
    }

    #[test]
    fn the_footprint_statuses_have_labels() {
        assert_eq!(FootprintStatus::NotChecked.label(), "not checked");
        assert_eq!(FootprintStatus::Passed.label(), "passed");
        assert_eq!(FootprintStatus::Failed.label(), "failed");
    }

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_path(tag: &str) -> PathBuf {
        let count = COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("tandoor-lib-{tag}-{}-{count}", std::process::id()))
    }

    #[test]
    fn write_file_stores_the_bytes_and_names_a_failure() {
        let path = temp_path("write");
        write_file(&path, b"radiance").expect("the file is written");
        assert_eq!(std::fs::read(&path).expect("read it back"), b"radiance");
        let _ = std::fs::remove_file(&path);

        let directory = temp_path("directory");
        std::fs::create_dir(&directory).expect("create a directory");
        let error = write_file(&directory, b"radiance").expect_err("a directory is not a file");
        let _ = std::fs::remove_dir(&directory);
        match error {
            BakeError::Write { path: named, .. } => {
                assert!(named.contains("tandoor-lib-directory"))
            }
            other => panic!("expected a write error, got {other:?}"),
        }
    }
}
