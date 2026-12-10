//! The parts of the baker that do not touch the GPU.
//!
//! The scene loader, the bake description, the texel rasteriser, the light
//! table, the EXR writer and the manifest live here. The GPU crate owns the
//! wgpu device, the acceleration structures and the tracers.

pub mod bake;
pub mod bvh;
pub mod direction;
pub mod exr;
pub mod footprint;
pub mod hash;
pub mod light;
pub mod manifest;
pub mod placement;
pub mod raster;
pub mod scene;
pub mod texture;

/// The baker's version, taken from the crate metadata.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
