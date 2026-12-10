use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use tandoor::{
    BakeOptions, BakeReport, Progress, SmokeReport, TraceMode, ValidationReport, bake, devices,
    smoke, validate,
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
        /// Write the radiance EXR and the manifest to this folder.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Trace with the software hierarchy instead of hardware ray queries.
        #[arg(long)]
        software: bool,
        /// Override the bake description's sample count.
        #[arg(long)]
        samples: Option<u32>,
    },
    /// Bake a page. Phase 1.
    Bake {
        /// The glTF scene.
        scene: PathBuf,
        /// The bake description.
        bake: PathBuf,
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
            software,
            samples,
        } => {
            let options = BakeOptions {
                scene,
                bake: description,
                page,
                shipped_size,
                sampled_sizes,
                samples,
                software,
                output: out,
            };
            let cancel = tandoor::CancellationToken::new();
            let handler = cancel.clone();
            ctrlc::set_handler(move || handler.cancel())
                .context("could not install the Ctrl-C handler")?;
            let report = bake(&options, &cancel, print_progress)?;
            print_report(&report);
        }
        Command::Bake { .. } => {
            anyhow::bail!("bake is not implemented yet; it lands in Phase 1");
        }
    }
    Ok(())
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

fn print_progress(progress: Progress) {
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
                "  rows {}..{}: {} texels in {:.3} s ({:.0}%)",
                band.rows.0,
                band.rows.1,
                band.texels,
                band.seconds,
                100.0 * band.fraction
            );
        }
    }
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
    if let Some(output) = &report.output {
        println!(
            "wrote {} and {}",
            output.radiance.display(),
            output.manifest.display()
        );
    }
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
}
