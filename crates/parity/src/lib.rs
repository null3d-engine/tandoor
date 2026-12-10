//! Tandoor's parity comparison harness.
//!
//! A development tool, not a runtime dependency. It reads two linear radiance
//! EXRs, reads a chart mask from an EXR or from a rasterised bake page, and
//! prints the statistics the drop-in gate needs. The crate depends on
//! `tandoor-core` for the mask and uses no GPU code.

pub mod cli;
pub mod error;
pub mod heatmap;
pub mod image;
pub mod stats;

pub use error::ParityError;
pub use image::{Image, Mask, MaskBounds, MaskSource, RowOrder};
pub use stats::{CompareOptions, Report, compare, compare_with};

#[cfg(test)]
mod tests;
