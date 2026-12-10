//! The baker's public library.
//!
//! A caller names a glTF scene, a bake description, one page and an output
//! folder. [`bake`] loads the scene, builds the ray-query structures, traces
//! the page and writes the radiance EXR and the manifest. The report and the
//! progress values use only plain Rust types; wgpu stays inside the GPU crate.
//!
//! The command line is one caller. The future desktop shell is another; both
//! use the same operation.

use std::error::Error as StdError;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

mod bake;
mod device;

pub use bake::bake;
pub use device::{
    DeviceInfo, DeviceLimits, SmokeReport, ValidationReport, devices, smoke, validate,
};

/// A bake that the library could not run.
///
/// The variants are the facade's own. Core and GPU failures keep their detail
/// as a boxed source, so a caller never names a `tandoor-core` error type.
#[derive(Debug, thiserror::Error)]
pub enum BakeError {
    #[error("the bake description is invalid: {message}")]
    Description {
        message: String,
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },
    #[error("the scene could not be read: {message}")]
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
    #[error("the description names scene file {description}, but the caller gave {provided}")]
    SceneFileMismatch {
        description: String,
        provided: String,
    },
    #[error("the sample count must be above 0")]
    ZeroSamples,
    #[error(
        "the bake description requests a direction map, but direction output is not implemented"
    )]
    DirectionUnsupported,
    #[error("{field} must be from 1 to 4096")]
    InvalidSize { field: &'static str },
    #[error("the bake description has no lights")]
    NoLights,
    #[error("page {page} selects no lights; check its lightGroups")]
    PageHasNoLights { page: String },
    #[error("page {page} has no valid texels; check its targets and UV set")]
    EmptyPage { page: String },
    #[error("page {page} failed the input audit: {message}")]
    Audit { page: String, message: String },
    #[error(
        "page {page} has {texels} texel(s) with a non-finite radiance; the first is texel {first_texel}"
    )]
    NonFiniteRadiance {
        page: String,
        texels: u64,
        first_texel: u32,
    },
    #[error("no GPU adapter is available")]
    NoAdapter,
    #[error("no GPU adapter supports ray queries, so use the software path: {detail}")]
    NoRayQuery { detail: String },
    #[error("the hardware path needs acceleration structures: {detail}")]
    NoStructures { detail: String },
    #[error("the bake was cancelled")]
    Cancelled,
    #[error("the GPU bake failed: {message}")]
    Gpu {
        message: String,
        #[source]
        source: Box<dyn StdError + Send + Sync>,
    },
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

/// The inputs to one page bake.
#[derive(Debug, Clone)]
pub struct BakeOptions {
    /// The glTF scene. It must be the file that the description names.
    pub scene: PathBuf,
    /// The bake description, as JSON.
    pub bake: PathBuf,
    /// The page's index in the bake description.
    pub page: usize,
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
    pub output: Option<PathBuf>,
}

impl BakeOptions {
    /// Options for the first page, with the description's samples.
    pub fn new(scene: impl Into<PathBuf>, bake: impl Into<PathBuf>) -> Self {
        Self {
            scene: scene.into(),
            bake: bake.into(),
            page: 0,
            shipped_size: None,
            sampled_sizes: Vec::new(),
            samples: None,
            software: false,
            output: None,
        }
    }
}

/// A shared flag that stops a trace between bands.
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
    /// The acceleration structures are ready.
    Structures(StructureSummary),
    /// The page's light-map charts are rasterised.
    Rasterised(RasterProgress),
    /// One trace band finished.
    Band(BandProgress),
}

/// The path that intersects rays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone)]
pub struct AdapterInfo {
    pub name: String,
    pub backend: String,
    pub driver: String,
    pub driver_info: String,
    pub device_type: String,
}

/// The flattened scene's size.
#[derive(Debug, Clone)]
pub struct SceneSummary {
    pub meshes: usize,
    pub targets: usize,
    pub triangles: u64,
}

/// The hardware acceleration structures' size and build time.
#[derive(Debug, Clone)]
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

/// The page that was baked.
#[derive(Debug, Clone)]
pub struct PageSummary {
    pub name: String,
    pub width: u32,
    pub height: u32,
}

/// The page's texel counts and chart count.
#[derive(Debug, Clone)]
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
#[derive(Debug, Clone, Default)]
pub struct RadianceStats {
    pub lit_texels: u64,
    pub mean_luminance: f64,
    pub max_luminance: f32,
    pub non_finite_texels: u64,
    /// Valid texels whose largest channel is below [`NEAR_BLACK_RADIANCE`].
    pub near_black_texels: u64,
}

/// The trace's cost.
#[derive(Debug, Clone)]
pub struct TraceSummary {
    pub rays: u64,
    pub seconds: f64,
    pub bands: usize,
    pub bvh_nodes: usize,
    pub bvh_seconds: f64,
}

/// The measured times, in seconds.
///
/// `setup` is the trace call's work outside the timed bands and the BVH build:
/// buffer allocation, shader compilation and pipeline creation. `structures`
/// is present only when the hardware structures were built; `bvh` only when the
/// software hierarchy was built.
#[derive(Debug, Clone, Default)]
pub struct Timings {
    pub load: f64,
    pub setup: f64,
    pub structures: Option<f64>,
    pub bvh: Option<f64>,
    pub raster: f64,
    pub trace: f64,
    pub write: f64,
    pub total: f64,
}

/// The files that a bake wrote.
#[derive(Debug, Clone)]
pub struct OutputPaths {
    pub radiance: PathBuf,
    pub manifest: PathBuf,
}

/// What a bake measured and produced.
///
/// The mode, diffuse bounce count and sample count are the values the kernel
/// ran, not the description's requested settings.
#[derive(Debug, Clone)]
pub struct BakeReport {
    pub mode: TraceMode,
    pub diffuse_bounces: u32,
    pub samples: u32,
    pub adapter: AdapterInfo,
    pub scene: SceneSummary,
    pub page: PageSummary,
    /// The hardware structures, or none when the software path ran.
    pub structures: Option<StructureSummary>,
    pub texels: TexelCounts,
    pub radiance: RadianceStats,
    pub trace: TraceSummary,
    pub timings: Timings,
    pub output: Option<OutputPaths>,
}

/// Store a file, naming the path on failure.
pub(crate) fn write_file(path: &Path, contents: impl AsRef<[u8]>) -> Result<(), BakeError> {
    std::fs::write(path, contents).map_err(|source| BakeError::Write {
        path: path.display().to_string(),
        source,
    })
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
