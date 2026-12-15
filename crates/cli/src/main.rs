use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use tandoor::{
    BakeOptions, BakeReport, CancellationToken, DiagnosticOptions, DirectionOutput,
    FootprintStatus, MaskOptions, MaskReport, OutputTarget, PageSelection, Progress, RowRange,
    SmokeReport, TraceMode, ValidationReport, bake, devices, mask, smoke, validate,
};

#[derive(Debug, Parser)]
#[command(
    name = "tandoor",
    version,
    about = "A fast, engine-agnostic light-map baker for glTF scenes"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List the GPU adapters, their features and the limits the baker reads.
    Devices,
    /// Build a triangle's ray-query structures, trace one ray, and read it back.
    Smoke,
    /// Read and validate a bake description.
    Validate {
        /// The bake description, as JSON.
        bake: PathBuf,
    },
    /// Trace a page and measure it.
    Probe {
        /// The glTF scene.
        scene: PathBuf,
        /// The bake description.
        bake: PathBuf,
        /// The page index in the bake description.
        #[arg(long, default_value_t = 0)]
        page: usize,
        /// The shipped page side in texels. Defaults to the bake page's side.
        #[arg(long)]
        shipped_size: Option<u32>,
        /// A page side the material samples; repeat for each. The page's
        /// sampledSizes and the shipped size are always included.
        #[arg(long = "sampled-size")]
        sampled_sizes: Vec<u32>,
        /// Write the radiance EXR and the manifest to this folder. The path is
        /// always a folder, even when it ends in `.exr`.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Replace existing output files instead of refusing.
        #[arg(long)]
        force: bool,
        /// Trace with the software hierarchy instead of hardware ray queries.
        #[arg(long)]
        software: bool,
        /// Override the bake description's sample count.
        #[arg(long)]
        samples: Option<u32>,
        /// Set the flat outside-chart share reported for diagnostics, from 0
        /// to 1; defaults to the description's value. The banded rule (beyond
        /// the padding ring, with the page and per-target epsilons) decides
        /// pass or fail, so this share never fails a bake.
        #[arg(long, value_parser = parse_share)]
        max_outside_chart_share: Option<f32>,
        /// Also write the direction EXR, when the description asks for one and
        /// an output folder is given. With no value, the file sits beside the
        /// radiance EXR as `<stem>-direction.exr`. A value names the exact
        /// file.
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        direction: Option<String>,
        /// Write the outside-hit distance histogram to this file. Use it
        /// without --out; the diagnostic leaves the bake output and manifest
        /// unchanged.
        #[arg(long)]
        footprint_distance: Option<PathBuf>,
        /// Write the page's chart mask: one byte for each page texel, 0 or 1,
        /// row 0 at v = 0.
        #[arg(long)]
        mask: Option<PathBuf>,
        /// Write the per-texel raster record: one 12-byte entry for each
        /// shading texel, in page order, holding the page texel, its owner
        /// triangle and its stored barycentrics as little-endian u32 values.
        #[arg(long)]
        raster_record: Option<PathBuf>,
    },
    /// Rasterise one page and write its chart mask without tracing.
    Mask {
        /// The glTF scene.
        scene: PathBuf,
        /// The bake description.
        bake: PathBuf,
        /// The page name, or its zero-based index.
        #[arg(long, default_value = "0", allow_negative_numbers = true)]
        page: String,
        /// The shipped page side in texels. Defaults to the bake page's side.
        #[arg(long)]
        shipped_size: Option<u32>,
        /// A page side the material samples; repeat for each.
        #[arg(long = "sampled-size")]
        sampled_sizes: Vec<u32>,
        /// Write the chart mask here: one byte for each page texel, 0 or 1,
        /// row 0 at v = 0.
        #[arg(long)]
        out: PathBuf,
        /// Write the per-texel raster record here.
        #[arg(long)]
        raster_record: Option<PathBuf>,
        /// Replace an existing file instead of refusing.
        #[arg(long)]
        force: bool,
    },
    /// Bake a page and write its radiance EXR and manifest.
    Bake {
        /// The glTF scene.
        scene: PathBuf,
        /// The bake description.
        bake: PathBuf,
        /// The page name, or its zero-based index.
        #[arg(long, default_value = "0", allow_negative_numbers = true)]
        page: String,
        /// The shipped page side in texels. Defaults to the bake page's side.
        #[arg(long)]
        shipped_size: Option<u32>,
        /// A page side the material samples; repeat for each. The page's
        /// sampledSizes and the shipped size are always included.
        #[arg(long = "sampled-size")]
        sampled_sizes: Vec<u32>,
        /// Write the radiance EXR and the manifest here. A path ending in
        /// `.exr` names the radiance file; the manifest goes beside it.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Replace existing output files instead of refusing.
        #[arg(long)]
        force: bool,
        /// Trace with the software hierarchy instead of hardware ray queries.
        #[arg(long)]
        software: bool,
        /// Override the bake description's sample count.
        #[arg(long)]
        samples: Option<u32>,
        /// Set the flat outside-chart share reported for diagnostics, from 0
        /// to 1; defaults to the description's value. The banded rule (beyond
        /// the padding ring, with the page and per-target epsilons) decides
        /// pass or fail, so this share never fails a bake.
        #[arg(long, value_parser = parse_share)]
        max_outside_chart_share: Option<f32>,
        /// Also write the direction EXR, when the description asks for one and
        /// an output folder is given. With no value, the file sits beside the
        /// radiance EXR as `<stem>-direction.exr`. A value names the exact
        /// file.
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        direction: Option<String>,
        /// Write the page's chart mask: one byte for each page texel, 0 or 1,
        /// row 0 at v = 0.
        #[arg(long)]
        mask: Option<PathBuf>,
        /// Write the per-texel raster record: one 12-byte entry for each
        /// shading texel, in page order, holding the page texel, its owner
        /// triangle and its stored barycentrics as little-endian u32 values.
        #[arg(long)]
        raster_record: Option<PathBuf>,
        /// Diagnostic row-band probe: trace only the full-width bands that
        /// intersect the page rows START:END (0-based, end-exclusive). The
        /// radiance file keeps full page dimensions with rows outside the
        /// traced full-width bands zero, and the audit, footprint and coverage
        /// checks are diagnostic.
        #[arg(long, value_parser = parse_rows)]
        rows: Option<RowRange>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Devices => print_devices(),
        Command::Smoke => {
            let report = smoke()?;
            println!("{}", smoke_report(&report));
            smoke_outcome(&report)?;
        }
        Command::Validate { bake: path } => print_validation(&validate(&path)?),
        Command::Probe {
            scene,
            bake: description,
            page,
            shipped_size,
            sampled_sizes,
            out,
            force,
            software,
            samples,
            max_outside_chart_share,
            direction,
            footprint_distance,
            mask,
            raster_record,
        } => {
            if footprint_distance.is_some() && out.is_some() {
                anyhow::bail!("--footprint-distance writes its own file; omit --out");
            }
            let options = BakeOptions {
                scene,
                bake: description,
                page: PageSelection::Index(page),
                shipped_size,
                sampled_sizes,
                samples,
                software,
                output: out.map(OutputTarget::Folder),
                force,
                max_outside_chart_share,
                direction: direction_option(&direction),
                footprint_distance: footprint_distance.clone(),
                diagnostics: diagnostic_options(&mask, &raster_record),
                rows: None,
            };
            let cancel = install_cancellation()?;
            let mut presenter = ProgressPrinter::new();
            let report = run_bake(&options, &cancel, |progress| presenter.print(progress))?;
            ensure_not_cancelled_late(&cancel)?;
            print_report(&report);
            if let Some(path) = footprint_distance {
                write_footprint_distance(&path, &report)?;
                if report.footprint.status == FootprintStatus::Failed {
                    anyhow::bail!(
                        "page {} fails the footprint check; the distance histogram is in {}",
                        report.page.name,
                        path.display()
                    );
                }
            }
        }
        Command::Bake {
            scene,
            bake: description,
            page,
            shipped_size,
            sampled_sizes,
            out,
            force,
            software,
            samples,
            max_outside_chart_share,
            direction,
            mask,
            raster_record,
            rows,
        } => {
            let page = PageSelection::from_selector(&page)?;
            let options = BakeOptions {
                scene,
                bake: description,
                page,
                shipped_size,
                sampled_sizes,
                samples,
                software,
                output: output_target(&out),
                force,
                max_outside_chart_share,
                direction: direction_option(&direction),
                footprint_distance: None,
                diagnostics: diagnostic_options(&mask, &raster_record),
                rows,
            };
            let cancel = install_cancellation()?;
            let mut presenter = ProgressPrinter::new();
            let report = run_bake(&options, &cancel, |progress| presenter.print(progress))?;
            ensure_not_cancelled_late(&cancel)?;
            print_bake_report(&report);
        }
        Command::Mask {
            scene,
            bake: description,
            page,
            shipped_size,
            sampled_sizes,
            out,
            raster_record,
            force,
        } => {
            let page = PageSelection::from_selector(&page)?;
            let options = MaskOptions {
                scene,
                bake: description,
                page,
                shipped_size,
                sampled_sizes,
                direction: DirectionOutput::Description,
                mask: out,
                raster_record,
                force,
            };
            let report = mask(&options).map_err(anyhow::Error::from)?;
            print_mask_report(&report);
        }
    }
    Ok(())
}

/// Group the two diagnostic paths, or none when neither was asked for.
fn diagnostic_options(
    mask: &Option<PathBuf>,
    raster_record: &Option<PathBuf>,
) -> Option<DiagnosticOptions> {
    if mask.is_none() && raster_record.is_none() {
        return None;
    }
    Some(DiagnosticOptions {
        mask: mask.clone(),
        raster_record: raster_record.clone(),
    })
}

/// A cancellation token that Ctrl-C sets.
fn install_cancellation() -> Result<CancellationToken> {
    let cancel = CancellationToken::new();
    let handler = cancel.clone();
    ctrlc::set_handler(move || handler.cancel()).context("could not install the Ctrl-C handler")?;
    Ok(cancel)
}

fn run_bake(
    options: &BakeOptions,
    cancel: &CancellationToken,
    progress: impl FnMut(Progress),
) -> Result<BakeReport> {
    bake(options, cancel, progress).map_err(anyhow::Error::from)
}

/// True when the output path names a radiance file rather than a folder.
fn is_exr(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exr"))
}

/// Parse a share from 0 to 1.
fn parse_share(value: &str) -> std::result::Result<f32, String> {
    let share: f32 = value
        .parse()
        .map_err(|_| format!("{value} is not a number"))?;
    if (0.0..=1.0).contains(&share) {
        Ok(share)
    } else {
        Err(format!("{value} is not from 0 to 1"))
    }
}

/// Parse a diagnostic row range `START:END`, zero-based with END excluded.
fn parse_rows(value: &str) -> std::result::Result<RowRange, String> {
    value.parse()
}

/// Map `--out` to the facade's output target.
fn output_target(out: &Option<PathBuf>) -> Option<OutputTarget> {
    out.as_ref().map(|path| {
        if is_exr(path) {
            OutputTarget::File(path.clone())
        } else {
            OutputTarget::Folder(path.clone())
        }
    })
}

/// Map `--direction` to the facade's direction choice.
///
/// Absent uses the description's request; an empty value asks for the default
/// name; any other value names the exact file.
fn direction_option(value: &Option<String>) -> DirectionOutput {
    match value {
        None => DirectionOutput::Description,
        Some(path) if path.is_empty() => DirectionOutput::Default,
        Some(path) => DirectionOutput::File(PathBuf::from(path)),
    }
}

/// Report a cancellation that arrived while the facade wrote the outputs.
fn ensure_not_cancelled_late(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        anyhow::bail!(
            "the bake was cancelled while the outputs were written; check the output folder for a complete radiance and manifest pair"
        );
    }
    Ok(())
}

/// The progress lines that both the probe and the bake print.
struct ProgressPrinter {
    started: Instant,
}

impl ProgressPrinter {
    fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }

    fn print(&mut self, progress: Progress) {
        match progress {
            Progress::Adapter(adapter) => {
                println!("adapter: {} ({})", adapter.name, adapter.backend);
            }
            Progress::Scene(scene) => {
                println!(
                    "scene: {} meshes, {} targets, {} triangles",
                    scene.meshes, scene.targets, scene.triangles
                );
            }
            Progress::Structures(structures) => {
                println!(
                    "structures: {} BLAS, {} shadowless, {:.2} MiB of vertices and indices, built in {:.3} s",
                    structures.meshes,
                    structures.shadowless,
                    structures.input_bytes as f64 / (1024.0 * 1024.0),
                    structures.seconds
                );
            }
            Progress::Rasterised(raster) => {
                println!(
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
                );
            }
            Progress::Band(band) => {
                println!(
                    "  rows {}..{}: {} texels in {:.3} s ({:.1}%) after {:.2} s",
                    band.rows.0,
                    band.rows.1,
                    band.texels,
                    band.seconds,
                    f64::from(band.fraction) * 100.0,
                    self.started.elapsed().as_secs_f64()
                );
            }
        }
    }
}

/// The smoke test's one-line report.
fn smoke_report(report: &SmokeReport) -> String {
    format!(
        "{} ({}) hit={} barycentrics=({:.3}, {:.3})",
        report.adapter, report.backend, report.hit, report.barycentrics[0], report.barycentrics[1]
    )
}

/// The error that a missed smoke ray is.
fn smoke_outcome(report: &SmokeReport) -> Result<()> {
    if !report.hit {
        anyhow::bail!("the ray missed the triangle");
    }
    Ok(())
}

fn print_devices() {
    let adapters = devices();
    if adapters.is_empty() {
        println!("no adapters");
        return;
    }
    for adapter in adapters {
        println!(
            "{} ({}, {}) driver {} {}",
            adapter.name, adapter.backend, adapter.device_type, adapter.driver, adapter.driver_info
        );
        println!("  ray query: {}", adapter.ray_query);
        println!(
            "  limits: max_buffer_size={} max_storage_binding={} max_blas_primitives={} max_tlas_instances={}",
            adapter.limits.max_buffer_size,
            adapter.limits.max_storage_buffer_binding_size,
            adapter.limits.max_blas_primitive_count,
            adapter.limits.max_tlas_instance_count
        );
    }
}

fn print_validation(report: &ValidationReport) {
    println!(
        "valid: {} page(s), {} light(s), {} group(s)",
        report.pages, report.lights, report.groups
    );
}

/// Write the outside-hit distance histogram as a text table.
fn write_footprint_distance(path: &Path, report: &BakeReport) -> Result<()> {
    let Some(distance) = &report.footprint_distance else {
        anyhow::bail!("the footprint distance diagnostic did not run");
    };
    const BUCKETS: [&str; 6] = ["0-1", "1-2", "2-3", "3-8", "8-16", ">16"];
    let checked = report.footprint.checked_hits;
    let outside = report.footprint.outside_chart_hits;
    let mut text = String::new();
    let _ = writeln!(
        text,
        "page {} {}x{}, {} samples",
        report.page.name, report.page.width, report.page.height, report.samples
    );
    let _ = writeln!(
        text,
        "checked {checked} outside {outside} share {:.4}%",
        report.footprint.outside_chart_share * 100.0
    );
    let _ = writeln!(
        text,
        "distance metric: containing texel centre to nearest chart texel centre, in {}-page texels; buckets below 1, 2, 3, 8 and 16, else 16 or more; at half the page side these edges halve",
        report.page.width
    );
    let _ = writeln!(
        text,
        "diagnostic memory: distance map {} bytes, buckets {} bytes",
        u64::from(report.page.width) * u64::from(report.page.height) * 4,
        (distance.targets.len() as u64 + 1) * distance.buckets.len() as u64 * 4
    );
    let _ = writeln!(text);
    let _ = writeln!(text, "page\tcount\tshare of outside\tshare of checked");
    for (index, bucket) in BUCKETS.iter().enumerate() {
        let count = distance.buckets[index];
        let share_outside = if outside == 0 {
            0.0
        } else {
            count as f64 / outside as f64 * 100.0
        };
        let share_checked = if checked == 0 {
            0.0
        } else {
            count as f64 / checked as f64 * 100.0
        };
        let _ = writeln!(
            text,
            "{bucket}\t{count}\t{share_outside:.4}%\t{share_checked:.6}%"
        );
    }
    let total: u64 = distance.buckets.iter().sum();
    let _ = writeln!(text, "total\t{total}");

    let _ = writeln!(text);
    let _ = writeln!(
        text,
        "target\tchecked\toutside\toutside share\t{}",
        BUCKETS.join("\t")
    );
    for target in &distance.targets {
        let Some(summary) = report
            .footprint
            .targets
            .iter()
            .find(|entry| entry.mesh == target.mesh)
        else {
            continue;
        };
        let counts: Vec<String> = target.buckets.iter().map(ToString::to_string).collect();
        let _ = writeln!(
            text,
            "{}\t{}\t{}\t{:.4}%\t{}",
            target.name,
            summary.checked_hits,
            summary.outside_chart_hits,
            summary.outside_chart_share * 100.0,
            counts.join("\t")
        );
    }

    let _ = writeln!(text);
    let _ = writeln!(
        text,
        "target bucket shares of the target's outside hits\t{}",
        BUCKETS.join("\t")
    );
    for target in &distance.targets {
        let outside: u64 = target.buckets.iter().sum();
        let shares: Vec<String> = target
            .buckets
            .iter()
            .map(|&count| {
                if outside == 0 {
                    "0.0000%".to_owned()
                } else {
                    format!("{:.4}%", count as f64 / outside as f64 * 100.0)
                }
            })
            .collect();
        let _ = writeln!(text, "{}\t{}", target.name, shares.join("\t"));
    }

    std::fs::write(path, text).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

fn print_report(report: &BakeReport) {
    println!(
        "mode: {}, {} diffuse bounce(s), {} samples",
        report.mode.label(),
        report.diffuse_bounces,
        report.samples
    );
    println!(
        "trace: {} rays, {:.2} s ({:.2} Mrays/s) on the {} path, {} bands, radiance buffer {:.1} MiB",
        report.trace.rays,
        report.trace.seconds,
        report.trace.rays as f64 / report.trace.seconds.max(1e-9) / 1e6,
        report.mode.label(),
        report.trace.bands,
        report.texels.page_texels as f64 * 16.0 / (1024.0 * 1024.0)
    );
    if report.mode == TraceMode::Software {
        println!(
            "hierarchy: {} nodes over {} triangles, built in {:.3} s",
            report.trace.bvh_nodes, report.scene.triangles, report.trace.bvh_seconds
        );
    }
    println!(
        "radiance: {} lit texels, mean {:.5}, max {:.5}, {} non-finite",
        report.radiance.lit_texels,
        report.radiance.mean_luminance,
        report.radiance.max_luminance,
        report.radiance.non_finite_texels
    );
    if let Some(direction) = &report.direction {
        println!(
            "direction: {}x{}, {} of {} covered texels zero ({:.2}%), {} rays in {:.3} s",
            direction.width,
            direction.height,
            direction.zero_vectors,
            direction.covered_texels,
            direction.zero_share * 100.0,
            direction.rays,
            direction.seconds
        );
    }
    if let Some(output) = &report.output {
        println!(
            "wrote {} and {}",
            output.radiance.display(),
            output.manifest.display()
        );
        if let Some(direction) = &output.direction {
            println!("wrote {}", direction.display());
        }
    }
    if let Some(diagnostics) = &report.diagnostics {
        print_diagnostics(diagnostics);
    }
}

/// The summary of a finished bake.
fn print_bake_report(report: &BakeReport) {
    println!(
        "mode: {}, {} samples, {} diffuse bounce(s)",
        report.mode.label(),
        report.samples,
        report.diffuse_bounces
    );
    println!(
        "page: {} {}x{}, {} valid texels, {} charts",
        report.page.name,
        report.page.width,
        report.page.height,
        report.texels.valid_texels,
        report.texels.charts
    );
    println!(
        "trace: {} rays in {:.3} s, wall {:.3} s",
        report.trace.rays, report.trace.seconds, report.timings.total
    );
    if let Some(rows) = report.rows {
        let traced = report.traced_rows.unwrap_or((rows.start, rows.end));
        println!(
            "rows: requested {}..{}, traced full-width bands {}..{} (diagnostic row-band run; rows outside the traced bands are zero)",
            rows.start, rows.end, traced.0, traced.1
        );
        println!("audit: diagnostic (not enforced for a row-band run)");
    } else {
        println!("audit: passed");
    }
    println!("footprint: {}", report.footprint.status.label());
    if let Some(direction) = &report.direction {
        println!(
            "direction: {}x{}, {} lights, {} covered texels, {} zero ({:.2}%), {} rays in {:.3} s",
            direction.width,
            direction.height,
            direction.lights.len(),
            direction.covered_texels,
            direction.zero_vectors,
            direction.zero_share * 100.0,
            direction.rays,
            direction.seconds
        );
    }
    if let Some(output) = &report.output {
        println!("radiance: {}", output.radiance.display());
        if let Some(direction) = &output.direction {
            println!("direction: {}", direction.display());
        }
        println!("manifest: {}", output.manifest.display());
    } else {
        println!("output: none; pass --out to write the radiance and the manifest");
    }
    if let Some(diagnostics) = &report.diagnostics {
        print_diagnostics(diagnostics);
    }
}

/// Print the diagnostic files a run wrote, or the record's digest.
fn print_diagnostics(diagnostics: &tandoor::DiagnosticsSummary) {
    if let Some(mask) = &diagnostics.mask {
        println!(
            "mask: {} ({} bytes, sha256 {})",
            mask.path.display(),
            mask.bytes,
            mask.sha256
        );
    }
    if let Some(record) = &diagnostics.raster_record {
        println!(
            "raster record: {} ({} bytes, sha256 {})",
            record.path.display(),
            record.bytes,
            record.sha256
        );
    } else {
        println!("raster record digest: {}", diagnostics.raster_record_digest);
    }
}

/// The summary of a raster-only chart mask run.
fn print_mask_report(report: &MaskReport) {
    println!(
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
    );
    print_diagnostics(&report.diagnostics);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hit_names_the_adapter_and_the_barycentrics() {
        let report = SmokeReport {
            adapter: "test gpu".to_owned(),
            backend: "Vulkan".to_owned(),
            hit: true,
            barycentrics: [0.25, 0.5],
        };
        assert_eq!(
            smoke_report(&report),
            "test gpu (Vulkan) hit=true barycentrics=(0.250, 0.500)"
        );
        smoke_outcome(&report).expect("a hit is not an error");
    }

    #[test]
    fn a_miss_is_an_error() {
        let report = SmokeReport {
            adapter: "test gpu".to_owned(),
            backend: "Vulkan".to_owned(),
            hit: false,
            barycentrics: [0.0, 0.0],
        };
        assert!(smoke_report(&report).contains("hit=false"));
        let error = smoke_outcome(&report).expect_err("a miss");
        assert_eq!(error.to_string(), "the ray missed the triangle");
    }

    #[test]
    fn an_out_path_ending_in_exr_is_a_file_target() {
        assert!(is_exr(Path::new("out/room.exr")));
        assert!(is_exr(Path::new("out/ROOM.EXR")));
        assert!(!is_exr(Path::new("out")));
        assert!(!is_exr(Path::new("out/room")));

        let file = Some(PathBuf::from("out/room.exr"));
        assert_eq!(
            output_target(&file),
            Some(OutputTarget::File(PathBuf::from("out/room.exr")))
        );
        let folder = Some(PathBuf::from("out"));
        assert_eq!(
            output_target(&folder),
            Some(OutputTarget::Folder(PathBuf::from("out")))
        );
        assert_eq!(output_target(&None), None);
    }

    #[test]
    fn the_rows_parser_takes_a_half_open_range() {
        assert_eq!(parse_rows("0:1"), Ok(RowRange { start: 0, end: 1 }));
        assert_eq!(
            parse_rows("256:512"),
            Ok(RowRange {
                start: 256,
                end: 512
            })
        );
        for rejected in [
            "5:5", "5:3", "abc", "0", "0:1:2", "0:", ":1", "-1:2", "0:1.5", "",
        ] {
            assert!(parse_rows(rejected).is_err(), "{rejected} must be refused");
        }
    }

    #[test]
    fn the_footprint_share_parser_takes_zero_to_one() {
        assert_eq!(parse_share("0.01"), Ok(0.01));
        assert_eq!(parse_share("0"), Ok(0.0));
        assert_eq!(parse_share("1"), Ok(1.0));
        for rejected in ["1.5", "-0.1", "abc", "NaN", "inf"] {
            assert!(parse_share(rejected).is_err(), "{rejected} must be refused");
        }
    }

    #[test]
    fn a_cancelled_token_is_reported_with_its_named_message() {
        let token = CancellationToken::new();
        token.cancel();
        let options = BakeOptions::new("scene.gltf", "bake.json");
        let error = run_bake(&options, &token, |_| {}).expect_err("a cancelled bake");
        assert_eq!(error.to_string(), "the bake was cancelled");
    }

    #[test]
    fn a_cancelled_token_writes_no_output() {
        let folder =
            std::env::temp_dir().join(format!("tandoor-cli-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let token = CancellationToken::new();
        token.cancel();
        let mut options = BakeOptions::new("scene.gltf", "bake.json");
        options.output = Some(OutputTarget::Folder(folder.clone()));

        let error = run_bake(&options, &token, |_| {}).expect_err("a cancelled bake");
        assert_eq!(error.to_string(), "the bake was cancelled");
        assert!(!folder.exists(), "a cancelled bake writes nothing");
    }

    #[test]
    fn a_late_cancellation_is_reported() {
        let token = CancellationToken::new();
        token.cancel();
        let error = ensure_not_cancelled_late(&token).expect_err("a late cancel");
        assert!(
            error.to_string().contains("while the outputs were written"),
            "the error is {error}"
        );
    }
}
