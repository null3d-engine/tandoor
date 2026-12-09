use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tandoor_core::bake::BakeDescription;
use tandoor_core::scene::Scene;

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
        /// Write the radiance EXR and the manifest to this folder.
        #[arg(long)]
        out: Option<PathBuf>,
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
        Command::Probe { scene, bake, out } => {
            let description = BakeDescription::load(&bake)?;
            let scene_path = scene;
            let scene = Scene::load(&scene_path, &description)?;
            let (adapter, device, queue) = tandoor_gpu::open_device(true)?;
            let uploaded = tandoor_gpu::upload_scene(&device, &queue, &scene)?;
            let info = adapter.get_info();
            println!("adapter: {} ({:?})", info.name, info.backend);
            println!(
                "scene: {} meshes, {} targets, {} triangles",
                scene.meshes.len(),
                scene.targets().count(),
                scene.triangle_count
            );
            println!(
                "structures: {} BLAS, {} shadowless, {:.2} MiB of vertices and indices, built in {:.3} s",
                uploaded.meshes.len(),
                uploaded
                    .meshes
                    .iter()
                    .filter(|mesh| !mesh.casts_shadow)
                    .count(),
                uploaded.input_bytes as f64 / (1024.0 * 1024.0),
                uploaded.build_time.as_secs_f64()
            );
            let page = description.pages.first().expect("a page");
            let started = std::time::Instant::now();
            let raster = tandoor_core::raster::rasterise(&scene, page)?;
            let total = page.width as u64 * page.height as u64;
            println!(
                "page {}: {}x{}, {} valid texels ({:.2}%), {} mirrored, {} degenerate, rasterised in {:.3} s",
                page.name,
                page.width,
                page.height,
                raster.valid_texels(),
                100.0 * raster.valid_texels() as f64 / total as f64,
                raster.mirrored_triangles,
                raster.degenerate_triangles,
                started.elapsed().as_secs_f64()
            );
            let raster_seconds = started.elapsed().as_secs_f64();
            let samples = description.settings.samples;
            let traced = tandoor_gpu::trace_page(
                &device,
                &queue,
                &uploaded,
                &scene,
                &raster,
                &description,
                samples,
            )?;
            println!(
                "trace: {} samples, {} rays, {:.2} s ({:.2} Mrays/s), {} bands, output {:.1} MiB",
                traced.samples,
                traced.rays,
                traced.seconds,
                traced.rays as f64 / traced.seconds.max(1e-9) / 1e6,
                traced.bands.len(),
                traced.radiance.len() as f64 * 16.0 / (1024.0 * 1024.0)
            );
            let mut lit = 0_u64;
            let mut sum = 0.0_f64;
            let mut maximum = 0.0_f32;
            let mut bad = 0_u64;
            for pixel in &traced.radiance {
                if !pixel[0].is_finite() || !pixel[1].is_finite() || !pixel[2].is_finite() {
                    bad += 1;
                    continue;
                }
                let luminance = 0.2126 * pixel[0] + 0.7152 * pixel[1] + 0.0722 * pixel[2];
                if luminance > 0.0 {
                    lit += 1;
                    sum += luminance as f64;
                    maximum = maximum.max(luminance);
                }
            }
            println!(
                "radiance: {} lit texels, mean {:.5}, max {:.5}, {} non-finite",
                lit,
                sum / lit.max(1) as f64,
                maximum,
                bad
            );
            for band in &traced.bands {
                println!(
                    "  rows {}..{}: {} texels in {:.3} s",
                    band.rows.0, band.rows.1, band.texels, band.seconds
                );
            }
            if let Some(out) = out {
                std::fs::create_dir_all(&out)?;
                let exr_path = out.join("demo.exr");
                tandoor_core::exr::write_radiance(
                    &exr_path,
                    traced.width as usize,
                    traced.height as usize,
                    &traced.radiance,
                )?;
                let mut manifest = tandoor_core::manifest::Manifest::new(tandoor_core::VERSION);
                manifest.adapter = Some(tandoor_core::manifest::Adapter {
                    name: info.name.clone(),
                    backend: format!("{:?}", info.backend),
                    driver: info.driver.clone(),
                    driver_info: info.driver_info.clone(),
                    device_type: format!("{:?}", info.device_type),
                });
                manifest.inputs.insert(
                    "scene".to_owned(),
                    tandoor_core::hash::sha256_file(&scene_path)?,
                );
                manifest
                    .inputs
                    .insert("bake".to_owned(), tandoor_core::hash::sha256_file(&bake)?);
                manifest.settings = serde_json::to_value(&description.settings)?;
                manifest.outputs.push(tandoor_core::manifest::Output {
                    file: "demo.exr".to_owned(),
                    kind: "radiance".to_owned(),
                    light_group: None,
                });
                manifest
                    .timings
                    .insert("structures".to_owned(), uploaded.build_time.as_secs_f64());
                manifest.timings.insert("raster".to_owned(), raster_seconds);
                manifest.timings.insert("trace".to_owned(), traced.seconds);
                manifest.texels.page_texels = total;
                manifest.texels.valid_texels = raster.valid_texels();
                manifest.footprint = tandoor_core::manifest::Footprint {
                    checked_texels: traced.radiance.len() as u64,
                    outside_chart_texels: 0,
                    passed: false,
                };
                manifest.warnings.push(
                    "Phase 0: one bounce, no denoiser, the footprint is not checked".to_owned(),
                );
                let manifest_path = out.join("manifest.json");
                std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;
                println!(
                    "wrote {} and {}",
                    exr_path.display(),
                    manifest_path.display()
                );
            }
        }
        Command::Bake { .. } => {
            anyhow::bail!("bake is not implemented yet; it lands in Phase 1");
        }
    }
    Ok(())
}
