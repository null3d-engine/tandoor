//! Failures that stop a comparison.
//!
//! Every failure names the input and the place that caused it. A silent
//! exclusion would let a biased or broken bake pass the gate.

use thiserror::Error;

use tandoor_core::bake::BakeError;
use tandoor_core::raster::RasterError;
use tandoor_core::scene::SceneError;

/// A parity comparison that cannot be trusted.
#[derive(Debug, Error)]
pub enum ParityError {
    #[error("could not read {image} from {path}: {source}")]
    ReadExr {
        image: &'static str,
        path: String,
        source: ::exr::error::Error,
    },
    #[error("{path} holds no channels")]
    NoChannels { path: String },
    #[error("the mask has {samples} samples, but its {width} x {height} page needs {expected}")]
    MaskSamples {
        samples: usize,
        width: usize,
        height: usize,
        expected: usize,
    },
    #[error("could not read {image} from {path}: {source}")]
    ReadFile {
        image: &'static str,
        path: String,
        source: std::io::Error,
    },
    #[error(
        "the candidate chart mask {path} holds {bytes} bytes, but its {width} x {height} page needs {expected}"
    )]
    ChartFileBytes {
        path: String,
        bytes: u64,
        width: usize,
        height: usize,
        expected: usize,
    },
    #[error(
        "the candidate chart mask {path} holds {value} at byte {index}; only 0 or 1 is accepted"
    )]
    ChartFileValue {
        path: String,
        index: usize,
        value: u8,
    },
    #[error("could not write {path}: {source}")]
    Write {
        path: String,
        source: std::io::Error,
    },
    #[error(
        "{image} is {width} x {height}, but the reference is {reference_width} x {reference_height}"
    )]
    SizeMismatch {
        image: &'static str,
        width: usize,
        height: usize,
        reference_width: usize,
        reference_height: usize,
    },
    #[error("{image} has a non-finite value {value} at ({x}, {y})")]
    NonFinite {
        image: &'static str,
        x: usize,
        y: usize,
        value: f32,
    },
    #[error("{image} has a data window at ({x}, {y}); only a data window at (0, 0) is accepted")]
    OffsetDataWindow { image: &'static str, x: i32, y: i32 },
    #[error(
        "{image} has a display window at ({x}, {y}) of {width} x {height}, but its data window is {data_width} x {data_height} at (0, 0)"
    )]
    DisplayWindow {
        image: &'static str,
        x: i32,
        y: i32,
        width: usize,
        height: usize,
        data_width: usize,
        data_height: usize,
    },
    #[error("the mask marks no chart texels")]
    EmptyMask,
    #[error(
        "no chart mask given; pass --mask or --gltf with --bake, or --whole-page for a raw page difference"
    )]
    MaskRequired,
    #[error(
        "only {comparable} of {chart} chart texels are comparable ({share_percent:.2}%), below the minimum of {minimum_percent:.2}%"
    )]
    ComparableShare {
        comparable: u64,
        chart: u64,
        share_percent: f64,
        minimum_percent: f64,
    },
    #[error("the minimum comparable share is {share}, but it must be between 0 and 1")]
    InvalidMinimumShare { share: f64 },
    #[error("the maximum exclusion share is {share}, but it must be between 0 and 1")]
    InvalidMaximumExclusionShare { share: f64 },
    #[error("the floor is {floor}, but it must be finite, non-negative and representable as f32")]
    InvalidFloor { floor: f64 },
    #[error(
        "the exclusion removes {removed} of {chart} chart texels ({share_percent:.2}%), above the maximum of {maximum_percent:.2}%"
    )]
    ExclusionShare {
        removed: u64,
        chart: u64,
        share_percent: f64,
        maximum_percent: f64,
    },
    #[error(
        "no chart texel has reference luminance above {epsilon}; the gate cannot compare this image"
    )]
    NoComparable { epsilon: f64 },
    #[error("the block side is {block}, but it must be at least 1")]
    ZeroBlock { block: usize },
    #[error("the bake description has no page {page}")]
    MissingPage { page: usize },
    #[error(transparent)]
    Bake(#[from] BakeError),
    #[error(transparent)]
    Scene(#[from] SceneError),
    #[error(transparent)]
    Raster(#[from] RasterError),
}
