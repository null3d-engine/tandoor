//! The wgpu device and the hardware ray-query smoke test.

pub mod device;
pub mod scene;
pub mod smoke;
pub mod trace;

pub use device::{AdapterReport, adapters, open_device};
pub use scene::{UploadedScene, upload_scene};
pub use smoke::{SmokeReport, ray_query_smoke};
pub use trace::{BandTiming, TraceReport, trace_page};
pub use wgpu::Features;
