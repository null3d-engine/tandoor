//! Adapter discovery, the ray-query smoke test and description validation.

use std::path::Path;

use tandoor_core::bake::BakeDescription;

use crate::BakeError;

/// The limits that decide whether a page fits on an adapter.
#[derive(Debug, Clone, Copy)]
pub struct DeviceLimits {
    pub max_buffer_size: u64,
    pub max_storage_buffer_binding_size: u64,
    pub max_blas_primitive_count: u32,
    pub max_tlas_instance_count: u32,
}

/// One adapter that wgpu can see.
#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
    pub ray_query: bool,
    pub limits: DeviceLimits,
}

/// Every adapter that wgpu can see.
pub fn devices() -> Vec<DeviceInfo> {
    tandoor_gpu::adapters()
        .into_iter()
        .map(|adapter| DeviceInfo {
            name: adapter.info.name,
            backend: format!("{:?}", adapter.info.backend),
            device_type: format!("{:?}", adapter.info.device_type),
            driver: adapter.info.driver,
            driver_info: adapter.info.driver_info,
            ray_query: adapter
                .features
                .contains(tandoor_gpu::Features::EXPERIMENTAL_RAY_QUERY),
            limits: DeviceLimits {
                max_buffer_size: adapter.limits.max_buffer_size,
                max_storage_buffer_binding_size: adapter.limits.max_storage_buffer_binding_size,
                max_blas_primitive_count: adapter.limits.max_blas_primitive_count,
                max_tlas_instance_count: adapter.limits.max_tlas_instance_count,
            },
        })
        .collect()
}

/// The smallest hardware ray-query result.
#[derive(Debug, Clone)]
pub struct SmokeReport {
    pub adapter: String,
    pub backend: String,
    pub hit: bool,
    pub barycentrics: [f32; 2],
}

/// Build one triangle, trace one hardware ray and read the hit back.
pub fn smoke() -> Result<SmokeReport, BakeError> {
    let report = tandoor_gpu::ray_query_smoke().map_err(BakeError::gpu)?;
    Ok(SmokeReport {
        adapter: report.adapter,
        backend: report.backend,
        hit: report.hit,
        barycentrics: report.barycentrics,
    })
}

/// The counts that a valid bake description declares.
#[derive(Debug, Clone)]
pub struct ValidationReport {
    pub pages: usize,
    pub lights: usize,
    pub groups: usize,
}

/// Read and validate a bake description.
pub fn validate(path: impl AsRef<Path>) -> Result<ValidationReport, BakeError> {
    let description = BakeDescription::load(path).map_err(BakeError::description)?;
    Ok(ValidationReport {
        pages: description.pages.len(),
        lights: description.lights.len(),
        groups: description.groups.len(),
    })
}
