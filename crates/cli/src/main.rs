use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tandoor_core::bake::BakeDescription;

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
    /// Trace a page. The Phase 0 tracer lands here.
    Probe {
        /// The glTF scene.
        scene: PathBuf,
        /// The bake description.
        bake: PathBuf,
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
        Command::Devices => {
            let adapters = tandoor_gpu::adapters();
            if adapters.is_empty() {
                println!("no adapters");
                return Ok(());
            }
            for adapter in adapters {
                let info = &adapter.info;
                println!(
                    "{} ({:?}, {:?}) driver {} {}",
                    info.name, info.backend, info.device_type, info.driver, info.driver_info
                );
                println!(
                    "  ray query: {}",
                    adapter
                        .features
                        .contains(tandoor_gpu::Features::EXPERIMENTAL_RAY_QUERY)
                );
                println!(
                    "  limits: max_buffer_size={} max_storage_binding={} max_blas_primitives={} max_tlas_instances={}",
                    adapter.limits.max_buffer_size,
                    adapter.limits.max_storage_buffer_binding_size,
                    adapter.limits.max_blas_primitive_count,
                    adapter.limits.max_tlas_instance_count
                );
            }
        }
        Command::Smoke => {
            let report = tandoor_gpu::ray_query_smoke()?;
            println!(
                "{} ({}) hit={} barycentrics=({:.3}, {:.3})",
                report.adapter,
                report.backend,
                report.hit,
                report.barycentrics[0],
                report.barycentrics[1]
            );
            if !report.hit {
                anyhow::bail!("the ray missed the triangle");
            }
        }
        Command::Validate { bake } => {
            let description = BakeDescription::load(&bake)?;
            println!(
                "valid: {} page(s), {} light(s), {} group(s)",
                description.pages.len(),
                description.lights.len(),
                description.groups.len()
            );
        }
        Command::Probe { .. } => {
            anyhow::bail!("probe is not implemented yet; it is the next Phase 0 step");
        }
        Command::Bake { .. } => {
            anyhow::bail!("bake is not implemented yet; it lands in Phase 1");
        }
    }
    Ok(())
}
