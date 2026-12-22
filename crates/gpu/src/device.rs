//! Adapter discovery and device creation.

use anyhow::{Context, Result};
use wgpu::{
    Adapter, AdapterInfo, Backends, Device, DeviceDescriptor, Features, Instance,
    InstanceDescriptor, Limits, PowerPreference, Queue, RequestAdapterOptions,
};

/// What one adapter reports.
#[derive(Debug, Clone)]
pub struct AdapterReport {
    pub info: AdapterInfo,
    pub features: Features,
    pub limits: Limits,
}

/// A wgpu instance over every backend this build can use.
pub fn instance() -> Instance {
    let mut descriptor = InstanceDescriptor::new_without_display_handle();
    descriptor.backends = Backends::all();
    Instance::new(descriptor)
}

/// Every adapter that wgpu can see, with its features and limits.
pub fn adapters() -> Vec<AdapterReport> {
    let instance = instance();
    pollster::block_on(instance.enumerate_adapters(Backends::all()))
        .into_iter()
        .map(|adapter| AdapterReport {
            info: adapter.get_info(),
            features: adapter.features(),
            limits: adapter.limits(),
        })
        .collect()
}

/// Open the high-performance adapter with the native limits.
///
/// The baker needs ray queries for its hardware path. A caller that only reads
/// the device may pass false.
pub fn open_device(require_ray_query: bool) -> Result<(Adapter, Device, Queue)> {
    let instance = instance();
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .context("no GPU adapter")?;

    let supported = adapter.features();
    let mut features = Features::empty();
    if require_ray_query {
        features |= Features::EXPERIMENTAL_RAY_QUERY;
    }
    if supported.contains(Features::PASSTHROUGH_SHADERS) {
        features |= Features::PASSTHROUGH_SHADERS;
    }
    if !supported.contains(features) {
        let missing = features & !supported;
        anyhow::bail!(
            "adapter {} does not support {missing:?}",
            adapter.get_info().name
        );
    }

    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        label: Some("tandoor"),
        required_features: features,
        required_limits: adapter.limits(),
        // Ray queries are still experimental in wgpu. The token records that the
        // baker uses them knowingly; the smoke test fails loudly if they do not work.
        experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
        ..Default::default()
    }))
    .context("could not create the device")?;

    Ok((adapter, device, queue))
}
