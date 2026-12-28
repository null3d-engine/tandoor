//! The text that people read: each command's result and the progress lines.

use tandoor::{
    BakeReport, DeviceInfo, DiagnosticsSummary, MaskReport, Progress, SmokeReport, TraceMode,
    ValidationReport,
};

use crate::output::Outcome;

/// The lines of a command's result.
pub fn result(outcome: &Outcome) -> Vec<String> {
    match outcome {
        Outcome::Devices(devices) => self::devices(devices),
        Outcome::Smoke(report) => vec![smoke(report)],
        Outcome::Validate(report) => validation(report),
        Outcome::Probe { report, .. } => probe(report),
        Outcome::Bake(report) => bake(report),
        Outcome::Mask(report) => mask(report),
    }
}

/// The line for one progress event. `elapsed` is the seconds since the start.
///
/// A warning has no line here; it goes where the errors go.
pub fn progress(progress: &Progress, elapsed: f64) -> Option<String> {
    Some(match progress {
        Progress::Warning(_) => return None,
        Progress::Adapter(adapter) => {
            format!("adapter: {} ({})", adapter.name, adapter.backend)
        }
        Progress::Scene(scene) => format!(
            "scene: {} meshes, {} targets, {} triangles",
            scene.meshes, scene.targets, scene.triangles
        ),
        Progress::Structures(structures) => format!(
            "structures: {} BLAS, {} shadowless, {:.2} MiB of vertices and indices, built in {:.3} s",
            structures.meshes,
            structures.shadowless,
            structures.input_bytes as f64 / (1024.0 * 1024.0),
            structures.seconds
        ),
        Progress::Rasterised(raster) => format!(
            "page {}: {}x{}, {} valid texels ({:.2}%), {} charts, {} mirrored, {} degenerate, rasterised in {:.3} s",
            raster.page,
            raster.width,
            raster.height,
            raster.valid_texels,
            100.0 * raster.valid_texels as f64 / raster.page_texels.max(1) as f64,
            raster.charts,
            raster.mirrored_triangles,
            raster.degenerate_triangles,
            raster.seconds
        ),
        Progress::Band(band) => format!(
            "  rows {}..{}: {} texels in {:.3} s ({:.1}%) after {elapsed:.2} s",
            band.rows.0,
            band.rows.1,
            band.texels,
            band.seconds,
            f64::from(band.fraction) * 100.0,
        ),
    })
}

fn devices(devices: &[DeviceInfo]) -> Vec<String> {
    if devices.is_empty() {
        return vec!["no adapters".to_owned()];
    }
    devices
        .iter()
        .flat_map(|device| {
            [
                format!(
                    "{} ({}, {}) driver {} {}",
                    device.name,
                    device.backend,
                    device.device_type,
                    device.driver,
                    device.driver_info
                ),
                format!("  ray query: {}", device.ray_query),
                format!(
                    "  limits: max_buffer_size={} max_storage_binding={} max_blas_primitives={} max_tlas_instances={}",
                    device.limits.max_buffer_size,
                    device.limits.max_storage_buffer_binding_size,
                    device.limits.max_blas_primitive_count,
                    device.limits.max_tlas_instance_count
                ),
            ]
        })
        .collect()
}

fn smoke(report: &SmokeReport) -> String {
    format!(
        "{} ({}) hit={} barycentrics=({:.3}, {:.3})",
        report.adapter, report.backend, report.hit, report.barycentrics[0], report.barycentrics[1]
    )
}

fn validation(report: &ValidationReport) -> Vec<String> {
    let mut lines = vec![format!(
        "valid: {} page(s), {} light(s), {} group(s)",
        report.pages, report.lights, report.groups
    )];
    match &report.audits {
        None => lines.push("scene: not read".to_owned()),
        Some(audits) => lines.extend(audits.iter().map(|audit| {
            format!(
                "page {}: {}x{}, {} targets, {} valid texels, {} charts, audit passed",
                audit.page.name,
                audit.page.width,
                audit.page.height,
                audit.scene.targets,
                audit.texels.valid_texels,
                audit.texels.charts
            )
        })),
    }
    lines
}

/// The summary of a finished probe.
fn probe(report: &BakeReport) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "mode: {}, {} diffuse bounce(s), {} samples",
        report.mode.label(),
        report.diffuse_bounces,
        report.samples
    ));
    lines.push(format!(
        "trace: {} rays, {:.2} s ({:.2} Mrays/s) on the {} path, {} bands, radiance buffer {:.1} MiB",
        report.trace.rays,
        report.trace.seconds,
        report.trace.rays as f64 / report.trace.seconds.max(1e-9) / 1e6,
        report.mode.label(),
        report.trace.bands,
        report.texels.page_texels as f64 * 16.0 / (1024.0 * 1024.0)
    ));
    if report.mode == TraceMode::Software {
        lines.push(format!(
            "hierarchy: {} nodes over {} triangles, built in {:.3} s",
            report.trace.bvh_nodes, report.scene.triangles, report.trace.bvh_seconds
        ));
    }
    lines.push(format!(
        "radiance: {} lit texels, mean {:.5}, max {:.5}, {} non-finite",
        report.radiance.lit_texels,
        report.radiance.mean_luminance,
        report.radiance.max_luminance,
        report.radiance.non_finite_texels
    ));
    if let Some(direction) = &report.direction {
        lines.push(format!(
            "direction: {}x{}, {} of {} covered texels zero ({:.2}%), {} rays in {:.3} s",
            direction.width,
            direction.height,
            direction.zero_vectors,
            direction.covered_texels,
            direction.zero_share * 100.0,
            direction.rays,
            direction.seconds
        ));
    }
    if let Some(output) = &report.output {
        lines.push(format!(
            "wrote {} and {}",
            output.radiance.display(),
            output.manifest.display()
        ));
        if let Some(direction) = &output.direction {
            lines.push(format!("wrote {}", direction.display()));
        }
    }
    if let Some(files) = &report.diagnostics {
        lines.extend(diagnostics(files));
    }
    lines
}

/// The summary of a finished bake.
fn bake(report: &BakeReport) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "mode: {}, {} samples, {} diffuse bounce(s)",
        report.mode.label(),
        report.samples,
        report.diffuse_bounces
    ));
    lines.push(format!(
        "page: {} ({} of {}) {}x{}, {} valid texels, {} charts",
        report.page.name,
        report.page.index + 1,
        report.page.count,
        report.page.width,
        report.page.height,
        report.texels.valid_texels,
        report.texels.charts
    ));
    lines.push(format!(
        "trace: {} rays in {:.3} s, wall {:.3} s",
        report.trace.rays, report.trace.seconds, report.timings.total
    ));
    if let Some(rows) = report.rows {
        let traced = report.traced_rows.unwrap_or((rows.start, rows.end));
        lines.push(format!(
            "rows: requested {}..{}, traced full-width bands {}..{} (diagnostic row-band run; rows outside the traced bands are zero)",
            rows.start, rows.end, traced.0, traced.1
        ));
        lines.push("audit: diagnostic (not enforced for a row-band run)".to_owned());
    } else {
        lines.push("audit: passed".to_owned());
    }
    lines.push(format!("footprint: {}", report.footprint.status.label()));
    if let Some(direction) = &report.direction {
        lines.push(format!(
            "direction: {}x{}, {} lights, {} covered texels, {} zero ({:.2}%), {} rays in {:.3} s",
            direction.width,
            direction.height,
            direction.lights.len(),
            direction.covered_texels,
            direction.zero_vectors,
            direction.zero_share * 100.0,
            direction.rays,
            direction.seconds
        ));
    }
    if let Some(output) = &report.output {
        lines.push(format!("radiance: {}", output.radiance.display()));
        if let Some(direction) = &output.direction {
            lines.push(format!("direction: {}", direction.display()));
        }
        lines.push(format!("manifest: {}", output.manifest.display()));
    } else {
        lines.push("output: none; pass --out to write the radiance and the manifest".to_owned());
    }
    if let Some(files) = &report.diagnostics {
        lines.extend(diagnostics(files));
    }
    lines
}

/// The diagnostic files a run wrote, or the record's digest.
fn diagnostics(diagnostics: &DiagnosticsSummary) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(mask) = &diagnostics.mask {
        lines.push(format!(
            "mask: {} ({} bytes, sha256 {})",
            mask.path.display(),
            mask.bytes,
            mask.sha256
        ));
    }
    if let Some(record) = &diagnostics.raster_record {
        lines.push(format!(
            "raster record: {} ({} bytes, sha256 {})",
            record.path.display(),
            record.bytes,
            record.sha256
        ));
    } else {
        lines.push(format!(
            "raster record digest: {}",
            diagnostics.raster_record_digest
        ));
    }
    lines
}

/// The summary of a raster-only chart mask run.
fn mask(report: &MaskReport) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "page {}: {}x{}, {} page texels, {} valid texels ({:.2}%), {} charts, {} mirrored, {} degenerate",
        report.page.name,
        report.page.width,
        report.page.height,
        report.texels.page_texels,
        report.texels.valid_texels,
        100.0 * report.texels.valid_texels as f64 / report.texels.page_texels.max(1) as f64,
        report.texels.charts,
        report.texels.mirrored_triangles,
        report.texels.degenerate_triangles
    ));
    lines.extend(diagnostics(&report.diagnostics));
    lines
}

#[cfg(test)]
mod tests {
    use tandoor::{DeviceLimits, SceneSummary};

    use super::*;

    #[test]
    fn a_smoke_result_names_the_adapter_and_the_barycentrics() {
        let report = SmokeReport {
            adapter: "test gpu".to_owned(),
            backend: "Vulkan".to_owned(),
            hit: true,
            barycentrics: [0.25, 0.5],
        };
        assert_eq!(
            smoke(&report),
            "test gpu (Vulkan) hit=true barycentrics=(0.250, 0.500)"
        );
    }

    #[test]
    fn the_device_list_names_each_adapter_or_says_there_are_none() {
        assert_eq!(devices(&[]), ["no adapters"]);
        let device = DeviceInfo {
            name: "test gpu".to_owned(),
            backend: "Vulkan".to_owned(),
            device_type: "DiscreteGpu".to_owned(),
            driver: "a driver".to_owned(),
            driver_info: "1.0".to_owned(),
            ray_query: true,
            limits: DeviceLimits {
                max_buffer_size: 4,
                max_storage_buffer_binding_size: 3,
                max_blas_primitive_count: 2,
                max_tlas_instance_count: 1,
            },
        };
        let lines = devices(&[device]);
        assert_eq!(
            lines[0],
            "test gpu (Vulkan, DiscreteGpu) driver a driver 1.0"
        );
        assert_eq!(lines[1], "  ray query: true");
        assert!(lines[2].contains("max_buffer_size=4"), "{}", lines[2]);
    }

    #[test]
    fn a_warning_has_no_progress_line() {
        let warning = tandoor::Warning {
            code: "a_code",
            message: "a message".to_owned(),
            page: None,
            nodes: Vec::new(),
            materials: Vec::new(),
        };
        assert_eq!(progress(&Progress::Warning(warning), 0.0), None);
        let scene = Progress::Scene(SceneSummary {
            meshes: 3,
            targets: 2,
            triangles: 12,
        });
        assert_eq!(
            progress(&scene, 0.0).as_deref(),
            Some("scene: 3 meshes, 2 targets, 12 triangles")
        );
    }
}
