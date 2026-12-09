//! The wgpu device and the hardware ray-query smoke test.

pub mod device;
pub mod smoke;

pub use device::{AdapterReport, adapters, open_device};
pub use smoke::{SmokeReport, ray_query_smoke};
pub use wgpu::Features;
