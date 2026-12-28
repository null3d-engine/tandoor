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

use std::io::Write as _;

/// The hardware that a test run must not skip for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Required {
    gpu: bool,
    ray_query: bool,
}

impl Required {
    /// Read the two variables. Ray queries need an adapter, so requiring them
    /// requires a GPU as well.
    fn from_values(gpu: Option<&str>, ray_query: Option<&str>) -> Self {
        let ray_query = ray_query == Some("1");
        Self {
            gpu: ray_query || gpu == Some("1"),
            ray_query,
        }
    }

    fn from_env() -> Self {
        let read = |name| std::env::var(name).ok();
        Self::from_values(
            read("TANDOOR_GPU_REQUIRED").as_deref(),
            read("TANDOOR_RAY_QUERY_REQUIRED").as_deref(),
        )
    }

    /// Fail when this run may not pass without an adapter.
    fn allow_missing_adapter(self, reason: &str) {
        assert!(
            !self.gpu,
            "this run requires a GPU but the GPU path is unavailable: {reason}"
        );
    }

    /// Fail when this run may not pass without ray queries.
    fn allow_missing_ray_queries(self, reason: &str) {
        assert!(
            !self.ray_query,
            "TANDOOR_RAY_QUERY_REQUIRED=1 but the hardware path is unavailable: {reason}"
        );
    }
}

/// Name the skipped test and its reason in the run's output.
///
/// The test harness hides what a passing test prints with `eprintln!`. Writing
/// to the stream itself keeps the skip in the log.
fn report_skip(reason: &str) {
    let thread = std::thread::current();
    let line = skip_line(thread.name().unwrap_or("unnamed"), reason);
    // A closed stream must not turn a skip into a failure.
    let _ = std::io::stderr().write_all(line.as_bytes());
}

/// The one log line of a skip, written whole so parallel tests cannot split it.
fn skip_line(test: &str, reason: &str) -> String {
    format!(
        "skipping {test}: {}\n",
        reason.trim_end().replace('\n', " ")
    )
}

/// True when the test run requires a GPU adapter.
///
/// CI sets `TANDOOR_GPU_REQUIRED=1` on a runner with a real adapter, so the
/// software trace path cannot pass by skipping. `TANDOOR_RAY_QUERY_REQUIRED=1`
/// requires the adapter too.
pub fn gpu_required() -> bool {
    Required::from_env().gpu
}

/// True when the test run requires an adapter with ray queries.
///
/// CI sets `TANDOOR_RAY_QUERY_REQUIRED=1` on a runner whose driver has them, so
/// the hardware trace path cannot pass by skipping.
pub fn ray_query_required() -> bool {
    Required::from_env().ray_query
}

/// Stop a test because no adapter or device is available.
///
/// Fails when [`gpu_required`] is true, so a required run reports the missing
/// GPU instead of passing. Otherwise it prints the reason and returns.
pub fn skip_without_adapter(reason: impl std::fmt::Display) {
    let reason = reason.to_string();
    Required::from_env().allow_missing_adapter(&reason);
    report_skip(&reason);
}

/// Stop a hardware ray-query test because the adapter lacks the feature.
///
/// Fails when [`ray_query_required`] is true. A run that requires only a GPU
/// may skip here, because a runner can provide the software path alone.
pub fn skip_without_ray_queries(reason: impl std::fmt::Display) {
    let reason = reason.to_string();
    Required::from_env().allow_missing_ray_queries(&reason);
    report_skip(&reason);
}

/// Stop a test that needs both an adapter and ray queries.
///
/// A missing adapter fails when a GPU is required, and a missing ray-query
/// feature fails when ray queries are.
pub fn skip_without_ray_query_device(reason: impl std::fmt::Display) {
    if adapters().is_empty() {
        skip_without_adapter("no GPU adapter is available");
    } else {
        skip_without_ray_queries(reason);
    }
}

/// Open the device for the hardware half of a test, or skip that half.
pub fn open_ray_query_device(half: &str) -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    match open_device(true) {
        Ok(parts) => Some(parts),
        Err(error) => {
            skip_without_ray_query_device(format!("{half}: {error:#}"));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_requires_only_what_its_variables_ask_for() {
        let required = |gpu, ray_query| Required { gpu, ray_query };
        assert_eq!(Required::from_values(None, None), required(false, false));
        assert_eq!(
            Required::from_values(Some("0"), Some("")),
            required(false, false)
        );
        assert_eq!(
            Required::from_values(Some("1"), None),
            required(true, false)
        );
        assert_eq!(Required::from_values(None, Some("1")), required(true, true));
    }

    #[test]
    fn a_run_without_requirements_skips() {
        let required = Required::from_values(None, None);
        required.allow_missing_adapter("no adapter");
        required.allow_missing_ray_queries("no ray queries");
        Required::from_values(Some("1"), None).allow_missing_ray_queries("no ray queries");
    }

    #[test]
    #[should_panic(expected = "the GPU path is unavailable: no adapter")]
    fn a_required_gpu_makes_a_missing_adapter_fail() {
        Required::from_values(Some("1"), None).allow_missing_adapter("no adapter");
    }

    #[test]
    #[should_panic(expected = "the hardware path is unavailable: no ray queries")]
    fn required_ray_queries_make_a_missing_feature_fail() {
        Required::from_values(None, Some("1")).allow_missing_ray_queries("no ray queries");
    }

    #[test]
    #[should_panic(expected = "the GPU path is unavailable: no adapter")]
    fn required_ray_queries_make_a_missing_adapter_fail() {
        Required::from_values(None, Some("1")).allow_missing_adapter("no adapter");
    }

    #[test]
    fn a_skip_is_one_line_that_names_the_test_and_the_reason() {
        assert_eq!(
            skip_line("the_probe", "no adapter\nwas found\n"),
            "skipping the_probe: no adapter was found\n"
        );
    }
}
