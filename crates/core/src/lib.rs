//! The parts of the baker that do not touch the GPU.
//!
//! The scene loader, the bake description, the texel rasteriser, the light
//! table, the EXR writer and the manifest live here. The GPU crate owns the
//! wgpu device, the acceleration structures and the tracers.

pub mod audit_faults;
pub mod bake;
pub mod bvh;
pub mod closure;
mod closure_tables;
pub mod differential;
pub mod direction;
pub mod document;
pub mod exr;
pub mod footprint;
mod gltf_check;
pub mod hash;
pub mod ignored;
pub mod light;
pub mod light_tree;
pub mod manifest;
pub mod names;
pub mod parallel;
pub mod path_rng;
pub mod placement;
pub mod raster;
pub mod scene;
pub mod texture;

/// A half-open range of page rows, with row zero at the top.
///
/// A diagnostic row-band trace runs the full-width bands that intersect this
/// range. The range is zero-based and the end is exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct RowRange {
    /// The first selected row.
    pub start: u32,
    /// The row after the last selected row.
    pub end: u32,
}

impl RowRange {
    /// A range from `start` up to but excluding `end`.
    ///
    /// The range needs at least one row and must not wrap.
    pub fn new(start: u32, end: u32) -> Result<Self, String> {
        if start < end {
            Ok(Self { start, end })
        } else {
            Err(format!("row range {start}:{end} must have START < END"))
        }
    }
}

impl std::str::FromStr for RowRange {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let Some((start, end)) = value.split_once(':') else {
            return Err(format!("row range {value} is not START:END"));
        };
        if end.contains(':') {
            return Err(format!("row range {value} is not START:END"));
        }
        let start: u32 = start
            .parse()
            .map_err(|_| format!("row range {value} needs unsigned integer row indices"))?;
        let end: u32 = end
            .parse()
            .map_err(|_| format!("row range {value} needs unsigned integer row indices"))?;
        Self::new(start, end)
    }
}

/// The baker's version, taken from the crate metadata.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
