//! The wgpu device and the hardware ray-query smoke test.

pub mod device;
pub mod footprint_distance;
mod host_hash;
pub mod scene;
pub mod smoke;
pub mod trace;

pub use device::{AdapterReport, adapters, open_device};
pub use scene::{UploadedScene, upload_scene};
pub use smoke::{SmokeReport, ray_query_smoke};
pub use trace::{
    BandTiming, Cancelled, DirectionInputs, DirectionTrace, FootprintCounts, FootprintDistance,
    ProbeHit, ProbeRay, ProbeRayKind, SAMPLE_BATCH, TargetFootprint, TargetFootprintDistance,
    TextureBucketMemory, TextureMemory, TextureRoleMemory, TraceInputs, TraceReport,
    probe_ray_hits, probe_ray_hits_kind, shader_source, texture_memory, trace_page,
    trace_page_with_batch, trace_page_with_batch_unfinalized, trace_page_with_limits,
};
pub use wgpu::Features;

/// True when the test run requires a GPU adapter.
///
/// CI sets `TANDOOR_GPU_REQUIRED=1` on a runner with a real adapter, so the
/// software trace path cannot pass by skipping.
pub fn gpu_required() -> bool {
    std::env::var("TANDOOR_GPU_REQUIRED").is_ok_and(|value| value == "1")
}

/// Stop a test because no adapter or device is available.
///
/// Fails when [`gpu_required`] is true, so a required run reports the missing
/// GPU instead of passing. Otherwise it prints the reason and returns.
pub fn skip_without_adapter(reason: impl std::fmt::Display) {
    assert!(
        !gpu_required(),
        "TANDOOR_GPU_REQUIRED=1 but the GPU path is unavailable: {reason}"
    );
    eprintln!("skipping: {reason}");
}

/// Stop a hardware ray-query test because the adapter lacks the feature.
///
/// A runner may have a working adapter without ray tracing, so this skip stands
/// even when a GPU is required. The software path is still enforced through
/// [`skip_without_adapter`].
pub fn skip_without_ray_queries(reason: impl std::fmt::Display) {
    eprintln!("skipping the hardware ray-query test: {reason}");
}

/// Stop a test that needs both an adapter and ray queries.
///
/// A missing adapter fails when a GPU is required. An adapter without ray
/// queries skips, because a runner can provide the software path only.
pub fn skip_without_ray_query_device(reason: impl std::fmt::Display) {
    if adapters().is_empty() {
        skip_without_adapter("no GPU adapter is available");
    } else {
        skip_without_ray_queries(reason);
    }
}
