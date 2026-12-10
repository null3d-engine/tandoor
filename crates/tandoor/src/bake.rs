//! One page bake: load, build, rasterise, trace and write.

use std::path::Path;
use std::time::Instant;

use tandoor_core::bake::{BakeDescription, BakeError as DescriptionError, Page, PageLights};
use tandoor_core::manifest::{
    Adapter, AuditRecord, Calibration, Footprint, FootprintStatus, LightRigGroup, LightRigLight,
    LightRigRecord, Manifest, ModelAuditRecord, Output, PageRecord, SizeAuditRecord, TraceRecord,
};
use tandoor_core::raster::{MARGIN_TEXELS, PageAudit, Rasterised, audit_size, rasterise};
use tandoor_core::scene::Scene;
use tandoor_gpu::{TraceInputs, TraceReport};

use crate::{
    AdapterInfo, BakeError, BakeOptions, BakeReport, BandProgress, CancellationToken,
    NEAR_BLACK_RADIANCE, OutputPaths, PageSummary, Progress, RadianceStats, RasterProgress,
    SceneSummary, StructureSummary, TexelCounts, Timings, TraceMode, TraceSummary, write_file,
};

/// Bake one page and return what it measured.
pub fn bake(
    options: &BakeOptions,
    cancel: &CancellationToken,
    mut progress: impl FnMut(Progress),
) -> Result<BakeReport, BakeError> {
    if cancel.is_cancelled() {
        return Err(BakeError::Cancelled);
    }

    let started = Instant::now();
    let load_started = Instant::now();
    let description = BakeDescription::load(&options.bake).map_err(BakeError::description)?;
    let page = description
        .pages
        .get(options.page)
        .cloned()
        .ok_or(BakeError::PageOutOfRange {
            index: options.page,
            count: description.pages.len(),
        })?;
    if description.direction.is_some() {
        return Err(BakeError::DirectionUnsupported);
    }
    if options
        .shipped_size
        .is_some_and(|size| size == 0 || size > 4096)
    {
        return Err(BakeError::InvalidSize {
            field: "the shipped size",
        });
    }
    if options
        .sampled_sizes
        .iter()
        .any(|&size| size == 0 || size > 4096)
    {
        return Err(BakeError::InvalidSize {
            field: "a sampled size",
        });
    }
    if description.lights.is_empty() {
        return Err(BakeError::NoLights);
    }
    // Scaling moves the scene's lights into metres, so the page's selection
    // reads the scaled description that the tracer will use.
    let traced_description = scale_light_distances(&description, description.scene.unit_scale);
    let page_lights = traced_description
        .lights_for_page(&page)
        .map_err(|error| match error {
            DescriptionError::EmptyPageSelection { page } => BakeError::PageHasNoLights { page },
            other => BakeError::description(other),
        })?;
    let samples = options.samples.unwrap_or(description.settings.samples);
    if samples == 0 {
        return Err(BakeError::ZeroSamples);
    }

    let scene_path = resolve_scene(&options.bake, &description.scene.file, &options.scene)?;
    let scene_hash = hash(&scene_path)?;
    let bake_hash = hash(&options.bake)?;

    let mut scene = Scene::load(&scene_path, &page).map_err(BakeError::scene)?;
    scene.scale(description.scene.unit_scale);
    let load_seconds = load_started.elapsed().as_secs_f64();
    let scene_summary = SceneSummary {
        meshes: scene.meshes.len(),
        targets: scene.targets().count(),
        triangles: scene.triangle_count,
    };
    progress(Progress::Scene(scene_summary.clone()));

    if cancel.is_cancelled() {
        return Err(BakeError::Cancelled);
    }

    let adapters = tandoor_gpu::adapters();
    if adapters.is_empty() {
        return Err(BakeError::NoAdapter);
    }
    if !options.software
        && !adapters.iter().any(|adapter| {
            adapter
                .features
                .contains(tandoor_gpu::Features::EXPERIMENTAL_RAY_QUERY)
        })
    {
        let detail = adapters
            .iter()
            .map(|adapter| adapter.info.name.clone())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(BakeError::NoRayQuery { detail });
    }

    let (adapter, device, queue) =
        tandoor_gpu::open_device(!options.software).map_err(BakeError::gpu)?;
    let info = adapter.get_info();
    let adapter_info = AdapterInfo {
        name: info.name.clone(),
        backend: format!("{:?}", info.backend),
        driver: info.driver.clone(),
        driver_info: info.driver_info.clone(),
        device_type: format!("{:?}", info.device_type),
    };
    progress(Progress::Adapter(adapter_info.clone()));

    let uploaded = if options.software {
        None
    } else {
        Some(tandoor_gpu::upload_scene(&device, &queue, &scene).map_err(BakeError::gpu)?)
    };
    let structures = uploaded.as_ref().map(|uploaded| StructureSummary {
        meshes: uploaded.meshes.len(),
        shadowless: uploaded
            .meshes
            .iter()
            .filter(|mesh| !mesh.casts_shadow)
            .count(),
        input_bytes: uploaded.input_bytes,
        seconds: uploaded.build_time.as_secs_f64(),
    });
    if let Some(structures) = &structures {
        progress(Progress::Structures(structures.clone()));
    }

    if cancel.is_cancelled() {
        return Err(BakeError::Cancelled);
    }

    let raster_started = Instant::now();
    let raster = rasterise(&scene, &page).map_err(BakeError::raster)?;
    let raster_seconds = raster_started.elapsed().as_secs_f64();
    ensure_page_has_texels(&page, &raster)?;
    let shipped_size = options.shipped_size.unwrap_or(page.width.max(page.height));
    let sampled_sizes = resolve_sampled_sizes(options, &page, shipped_size);
    let mut sizes = Vec::with_capacity(sampled_sizes.len());
    for &size in &sampled_sizes {
        let size_audit = if size == page.width && page.width == page.height {
            audit_size(&scene, &raster, size)
        } else {
            let mut sampled_page = page.clone();
            sampled_page.width = size;
            sampled_page.height = size;
            let sampled_raster = rasterise(&scene, &sampled_page).map_err(BakeError::raster)?;
            audit_size(&scene, &sampled_raster, size)
        };
        sizes.push(size_audit);
    }
    let audit = PageAudit {
        sizes,
        zero_area: raster.zero_area.clone(),
    };
    ensure_audit_clean(&page, &audit)?;
    let page_texels = u64::from(page.width) * u64::from(page.height);
    progress(Progress::Rasterised(RasterProgress {
        page: page.name.clone(),
        width: page.width,
        height: page.height,
        page_texels,
        valid_texels: raster.valid_texels(),
        mirrored_triangles: raster.mirrored_triangles,
        degenerate_triangles: raster.degenerate_triangles,
        charts: audit.charts(shipped_size),
        seconds: raster_seconds,
    }));

    if cancel.is_cancelled() {
        return Err(BakeError::Cancelled);
    }
    if !options.software && uploaded.is_none() {
        return Err(BakeError::NoStructures {
            detail: "the scene has no acceleration structures".to_owned(),
        });
    }

    let inputs = TraceInputs {
        uploaded: uploaded.as_ref(),
        scene: &scene,
        raster: &raster,
        bake: &traced_description,
        lights: &page_lights,
    };
    let trace_started = Instant::now();
    let traced = match tandoor_gpu::trace_page(
        &device,
        &queue,
        &inputs,
        samples,
        options.software,
        |band, fraction| {
            progress(Progress::Band(BandProgress {
                rows: band.rows,
                texels: band.texels,
                fraction,
                seconds: band.seconds,
            }));
            !cancel.is_cancelled()
        },
    ) {
        Ok(traced) => traced,
        Err(error) if error.downcast_ref::<tandoor_gpu::Cancelled>().is_some() => {
            return Err(BakeError::Cancelled);
        }
        Err(error) => return Err(BakeError::gpu(error)),
    };
    let trace_wall = trace_started.elapsed().as_secs_f64();
    let bvh_seconds = if traced.software {
        Some(traced.bvh_seconds)
    } else {
        None
    };
    let setup_seconds = (trace_wall - traced.seconds - traced.bvh_seconds).max(0.0);

    let mode = if traced.software {
        TraceMode::Software
    } else {
        TraceMode::Hardware
    };
    let texels = TexelCounts {
        page_texels,
        valid_texels: raster.valid_texels(),
        mirrored_triangles: raster.mirrored_triangles,
        degenerate_triangles: raster.degenerate_triangles,
        charts: audit.charts(shipped_size),
    };
    let radiance = radiance_stats(&traced.radiance);
    ensure_finite_radiance(&page, &traced.radiance, &radiance)?;
    let trace = TraceSummary {
        rays: traced.rays,
        seconds: traced.seconds,
        bands: traced.bands.len(),
        bvh_nodes: traced.bvh_nodes,
        bvh_seconds: traced.bvh_seconds,
    };

    let mut write_seconds = 0.0;
    let output = match &options.output {
        Some(folder) => {
            if cancel.is_cancelled() {
                return Err(BakeError::Cancelled);
            }
            let write_started = Instant::now();
            std::fs::create_dir_all(folder).map_err(|source| BakeError::Write {
                path: folder.display().to_string(),
                source,
            })?;
            let radiance_name = format!("{}.exr", output_stem(&page.name));
            let radiance_path = folder.join(&radiance_name);
            tandoor_core::exr::write_radiance(
                &radiance_path,
                page.width as usize,
                page.height as usize,
                &traced.radiance,
            )
            .map_err(BakeError::exr)?;

            let manifest_path = folder.join("manifest.json");
            let manifest = build_manifest(ManifestInputs {
                adapter: &adapter_info,
                description: &description,
                page: &page,
                lights: &page_lights,
                shipped_size,
                mode,
                samples: traced.samples,
                scene_hash: &scene_hash,
                bake_hash: &bake_hash,
                load_seconds,
                setup_seconds,
                raster_seconds,
                structures: structures.as_ref(),
                raster: &raster,
                traced: &traced,
                audit: &audit,
                radiance: &radiance,
                radiance_file: &radiance_name,
            })?;
            write_file(
                &manifest_path,
                serde_json::to_string_pretty(&manifest).map_err(BakeError::manifest)?,
            )?;
            write_seconds = write_started.elapsed().as_secs_f64();
            Some(OutputPaths {
                radiance: radiance_path,
                manifest: manifest_path,
            })
        }
        None => None,
    };

    let timings = Timings {
        load: load_seconds,
        setup: setup_seconds,
        structures: structures.as_ref().map(|structures| structures.seconds),
        bvh: bvh_seconds,
        raster: raster_seconds,
        trace: traced.seconds,
        write: write_seconds,
        total: started.elapsed().as_secs_f64(),
    };

    Ok(BakeReport {
        mode,
        diffuse_bounces: traced.bounces,
        samples: traced.samples,
        adapter: adapter_info,
        scene: scene_summary,
        page: PageSummary {
            name: page.name,
            width: page.width,
            height: page.height,
        },
        structures,
        texels,
        radiance,
        trace,
        timings,
        output,
    })
}

/// The sampled sizes to audit, ascending and with the shipped size included.
///
/// The caller's list and the page's own list are combined. With neither, only
/// the shipped size is audited: Tandoor writes radiance, so it does not impose
/// a coarser direction level unless a consumer of this page samples one.
fn resolve_sampled_sizes(options: &BakeOptions, page: &Page, shipped_size: u32) -> Vec<u32> {
    let mut sizes = options.sampled_sizes.clone();
    sizes.extend(page.sampled_sizes.iter().copied());
    sizes.push(shipped_size);
    sizes.sort_unstable();
    sizes.dedup();
    sizes
}

/// Scale the light positions, targets and emitting distances by the scene's
/// unit scale. A light's wattage is physical, so it does not scale.
fn scale_light_distances(description: &BakeDescription, factor: f32) -> BakeDescription {
    let mut scaled = description.clone();
    if factor == 1.0 {
        return scaled;
    }
    for light in &mut scaled.lights {
        if let Some(position) = &mut light.position {
            for value in position.iter_mut() {
                *value *= factor;
            }
        }
        if let Some(target) = &mut light.target {
            for value in target.iter_mut() {
                *value *= factor;
            }
        }
        light.radius *= factor;
        if let Some(range) = &mut light.range {
            *range *= factor;
        }
        if let Some(area) = &mut light.area {
            area[0] *= factor;
            area[1] *= factor;
        }
    }
    scaled
}

fn ensure_audit_clean(page: &Page, audit: &PageAudit) -> Result<(), BakeError> {
    if audit.is_clean() {
        return Ok(());
    }
    Err(BakeError::Audit {
        page: page.name.clone(),
        message: audit.message(),
    })
}

fn ensure_finite_radiance(
    page: &Page,
    radiance: &[[f32; 4]],
    stats: &RadianceStats,
) -> Result<(), BakeError> {
    if stats.non_finite_texels == 0 {
        return Ok(());
    }
    let first_texel = radiance
        .iter()
        .position(|pixel| !pixel[..3].iter().all(|channel| channel.is_finite()))
        .unwrap_or(0) as u32;
    Err(BakeError::NonFiniteRadiance {
        page: page.name.clone(),
        texels: stats.non_finite_texels,
        first_texel,
    })
}

fn ensure_page_has_texels(page: &Page, raster: &Rasterised) -> Result<(), BakeError> {
    if raster.valid_texels() == 0 {
        return Err(BakeError::EmptyPage {
            page: page.name.clone(),
        });
    }
    Ok(())
}

/// Resolve the description's scene file beside the description and require the
/// caller's scene to be the same file.
fn resolve_scene(
    description_path: &Path,
    named: &str,
    provided: &Path,
) -> Result<std::path::PathBuf, BakeError> {
    let base = description_path.parent().unwrap_or_else(|| Path::new("."));
    let named_path = base.join(named);
    let named = std::fs::canonicalize(&named_path).map_err(|source| BakeError::Read {
        path: named_path.display().to_string(),
        source,
    })?;
    let provided = std::fs::canonicalize(provided).map_err(|source| BakeError::Read {
        path: provided.display().to_string(),
        source,
    })?;
    if named != provided {
        return Err(BakeError::SceneFileMismatch {
            description: named.display().to_string(),
            provided: provided.display().to_string(),
        });
    }
    Ok(provided)
}

struct ManifestInputs<'a> {
    adapter: &'a AdapterInfo,
    description: &'a BakeDescription,
    page: &'a Page,
    lights: &'a PageLights<'a>,
    shipped_size: u32,
    mode: TraceMode,
    samples: u32,
    scene_hash: &'a str,
    bake_hash: &'a str,
    load_seconds: f64,
    setup_seconds: f64,
    raster_seconds: f64,
    structures: Option<&'a StructureSummary>,
    raster: &'a Rasterised,
    traced: &'a TraceReport,
    audit: &'a PageAudit,
    radiance: &'a RadianceStats,
    radiance_file: &'a str,
}

fn build_manifest(inputs: ManifestInputs<'_>) -> Result<Manifest, BakeError> {
    let mut manifest = Manifest::new(tandoor_core::VERSION);
    manifest.adapter = Some(Adapter {
        name: inputs.adapter.name.clone(),
        backend: inputs.adapter.backend.clone(),
        driver: inputs.adapter.driver.clone(),
        driver_info: inputs.adapter.driver_info.clone(),
        device_type: inputs.adapter.device_type.clone(),
    });
    for (name, value) in &inputs.description.sources {
        manifest.inputs.insert(name.clone(), value.clone());
    }
    manifest
        .inputs
        .insert("scene".to_owned(), inputs.scene_hash.to_owned());
    manifest
        .inputs
        .insert("bake".to_owned(), inputs.bake_hash.to_owned());
    let mode = match inputs.mode {
        TraceMode::Hardware => "hardware",
        TraceMode::Software => "software",
    };
    manifest.settings = serde_json::json!({
        "mode": mode,
        "samples": inputs.samples,
        "diffuseBounces": inputs.traced.bounces,
        "seed": inputs.description.settings.seed,
        "indirectClamp": inputs.description.settings.indirect_clamp,
        "gain": inputs.description.settings.gain,
        "denoise": false,
    });
    manifest.trace = Some(TraceRecord {
        mode: mode.to_owned(),
        diffuse_bounces: inputs.traced.bounces,
        samples: inputs.samples,
        bvh_nodes: inputs.traced.bvh_nodes as u64,
    });
    manifest.page = Some(PageRecord {
        name: inputs.page.name.clone(),
        width: inputs.page.width,
        height: inputs.page.height,
        uv_set: inputs.page.uv_set,
        light_rig: Some(LightRigRecord {
            groups: inputs
                .lights
                .groups
                .iter()
                .zip(&inputs.lights.group_modes)
                .map(|(name, &mode)| LightRigGroup {
                    name: name.clone(),
                    mode,
                })
                .collect(),
            lights: inputs
                .lights
                .lights
                .iter()
                .zip(&inputs.lights.modes)
                .map(|(light, &mode)| LightRigLight {
                    name: light.name.clone(),
                    group: light.group.clone(),
                    mode,
                })
                .collect(),
            light_count: inputs.lights.len() as u64,
            direct_indirect: inputs.lights.direct_indirect_count() as u64,
            indirect: inputs.lights.indirect_count() as u64,
            excluded_ungrouped: inputs.lights.excluded_ungrouped.clone(),
        }),
    });
    let coarsest_size = inputs
        .audit
        .coarsest()
        .map_or(inputs.shipped_size, |size| size.size);
    manifest.audit = Some(AuditRecord {
        shipped_size: inputs.shipped_size,
        bake_size: inputs.page.width.max(inputs.page.height),
        sampled_sizes: inputs.audit.sizes.iter().map(|size| size.size).collect(),
        coarsest_size,
        chart_overlaps: inputs.audit.chart_overlaps(),
        zero_area_triangles: inputs.audit.zero_area.len() as u64,
        texture_uv_set_conflicts: 0,
        margin_conflicts: inputs.audit.margin_conflicts(),
        margin_texels: MARGIN_TEXELS,
        worst_margin_texels: inputs.audit.worst_margin_texels(),
        sizes: inputs
            .audit
            .sizes
            .iter()
            .map(|size| SizeAuditRecord {
                size: size.size,
                charts: size.charts,
                chart_overlaps: size.overlaps.len() as u64,
                margin_conflicts: size.margin_conflicts.len() as u64,
                worst_margin_texels: size.worst_margin_texels,
            })
            .collect(),
        models: inputs
            .audit
            .models(inputs.shipped_size)
            .iter()
            .map(|model| ModelAuditRecord {
                mesh: model.mesh,
                name: model.name.clone(),
                density: model.density,
                worst_margin_texels: model.worst_margin_texels,
            })
            .collect(),
    });
    let page_texels = u64::from(inputs.raster.width) * u64::from(inputs.raster.height);
    manifest.calibration = Some(Calibration {
        radiance: "linear E/pi".to_owned(),
        near_black_radiance: NEAR_BLACK_RADIANCE,
        near_black_texels: inputs.radiance.near_black_texels,
        near_black_share: inputs.radiance.near_black_texels as f64 / page_texels.max(1) as f64,
        intensity_convention: "map scale times material intensity".to_owned(),
        unit_scale: inputs.description.scene.unit_scale,
    });
    manifest.outputs.push(Output {
        file: inputs.radiance_file.to_owned(),
        kind: "radiance".to_owned(),
        light_group: None,
    });
    manifest
        .timings
        .insert("load".to_owned(), inputs.load_seconds);
    manifest
        .timings
        .insert("setup".to_owned(), inputs.setup_seconds);
    if let Some(structures) = inputs.structures {
        manifest
            .timings
            .insert("structures".to_owned(), structures.seconds);
    }
    manifest
        .timings
        .insert("raster".to_owned(), inputs.raster_seconds);
    manifest
        .timings
        .insert("trace".to_owned(), inputs.traced.seconds);
    if inputs.traced.bvh_seconds > 0.0 {
        manifest
            .timings
            .insert("bvh".to_owned(), inputs.traced.bvh_seconds);
    }
    manifest.texels.page_texels = u64::from(inputs.raster.width) * u64::from(inputs.raster.height);
    manifest.texels.valid_texels = inputs.raster.valid_texels();
    manifest.texels.mirrored_triangles = inputs.raster.mirrored_triangles;
    manifest.texels.degenerate_triangles = inputs.raster.degenerate_triangles;
    manifest.footprint = Footprint {
        status: FootprintStatus::NotChecked,
        checked_texels: 0,
        outside_chart_texels: 0,
    };
    manifest.warnings.push(
        "Phase 0: no denoiser; the footprint and back-facing counts are not measured".to_owned(),
    );
    if !inputs.lights.excluded_ungrouped.is_empty() {
        manifest.warnings.push(format!(
            "page {} names groups and leaves {} ungrouped light(s) out: {}",
            inputs.page.name,
            inputs.lights.excluded_ungrouped.len(),
            inputs.lights.excluded_ungrouped.join(", ")
        ));
    }
    Ok(manifest)
}

fn hash(path: &Path) -> Result<String, BakeError> {
    tandoor_core::hash::sha256_file(path).map_err(|source| BakeError::Read {
        path: path.display().to_string(),
        source,
    })
}

fn output_stem(page: &str) -> String {
    let stem: String = page
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect();
    if stem.trim_matches('-').is_empty() {
        "radiance".to_owned()
    } else {
        stem
    }
}

fn radiance_stats(radiance: &[[f32; 4]]) -> RadianceStats {
    let mut stats = RadianceStats::default();
    let mut sum = 0.0_f64;
    for pixel in radiance {
        if !pixel[..3].iter().all(|channel| channel.is_finite()) {
            stats.non_finite_texels += 1;
            continue;
        }
        let largest = pixel[0].max(pixel[1]).max(pixel[2]);
        if f64::from(largest) < NEAR_BLACK_RADIANCE {
            stats.near_black_texels += 1;
        }
        let luminance = 0.2126 * f64::from(pixel[0])
            + 0.7152 * f64::from(pixel[1])
            + 0.0722 * f64::from(pixel[2]);
        if luminance > 0.0 {
            stats.lit_texels += 1;
            sum += luminance;
            stats.max_luminance = stats.max_luminance.max(luminance as f32);
        }
    }
    if stats.lit_texels > 0 {
        stats.mean_luminance = sum / stats.lit_texels as f64;
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_page_is_a_named_error() {
        let raster = Rasterised {
            width: 8,
            height: 8,
            triangles: Vec::new(),
            texels: Vec::new(),
            covered: vec![0; 8],
            mesh_triangle_start: Vec::new(),
            mirrored_triangles: 0,
            degenerate_triangles: 0,
            owners: vec![u32::MAX; 64],
            overlaps: Vec::new(),
            zero_area: Vec::new(),
        };
        let page = Page {
            name: "props".to_owned(),
            width: 8,
            height: 8,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            targets: vec!["panel".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
        };
        assert!(ensure_page_has_texels(&page, &raster).is_err());
    }

    fn test_page() -> Page {
        Page {
            name: "demo".to_owned(),
            width: 1,
            height: 1,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            targets: vec!["panel".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
        }
    }

    #[test]
    fn a_non_finite_radiance_is_a_named_error() {
        let radiance = [
            [0.0, 0.0, 0.0, 1.0],
            [f32::NAN, 0.0, 0.0, 1.0],
            [f32::INFINITY, 0.0, 0.0, 1.0],
        ];
        let stats = radiance_stats(&radiance);
        assert_eq!(stats.non_finite_texels, 2);

        let error = ensure_finite_radiance(&test_page(), &radiance, &stats)
            .expect_err("a non-finite texel");
        assert!(matches!(
            error,
            BakeError::NonFiniteRadiance {
                texels: 2,
                first_texel: 1,
                ..
            }
        ));
    }

    #[test]
    fn an_audit_fault_is_a_named_error() {
        let audit = PageAudit {
            sizes: vec![tandoor_core::raster::SizeAudit {
                size: 8,
                charts: 1,
                overlaps: vec![tandoor_core::raster::TriangleOverlap {
                    first: 1,
                    second: 2,
                    first_material: 3,
                    second_material: 4,
                    texels: 5,
                }],
                margin_conflicts: Vec::new(),
                models: Vec::new(),
                worst_margin_texels: None,
            }],
            zero_area: Vec::new(),
        };
        let error = ensure_audit_clean(&test_page(), &audit).expect_err("an audit fault");
        assert!(matches!(error, BakeError::Audit { .. }));
        assert!(
            error
                .to_string()
                .contains("triangles 1 (material 3) and 2 (material 4)")
        );
    }

    #[test]
    fn the_sampled_sizes_default_to_the_shipped_size() {
        let options = BakeOptions::new("scene.gltf", "bake.json");
        assert_eq!(
            resolve_sampled_sizes(&options, &test_page(), 4096),
            vec![4096]
        );
    }

    #[test]
    fn the_page_and_option_sampled_sizes_are_combined() {
        let mut page = test_page();
        page.sampled_sizes = vec![2048, 4096];
        let mut options = BakeOptions::new("scene.gltf", "bake.json");
        options.sampled_sizes = vec![1024];
        assert_eq!(
            resolve_sampled_sizes(&options, &page, 4096),
            vec![1024, 2048, 4096]
        );
    }

    #[test]
    fn scaling_lights_moves_distances_and_keeps_power() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/demo/demo-room.bake.json");
        let original = BakeDescription::load(path).expect("bake");
        let scaled = scale_light_distances(&original, 3.0);

        for (scaled, original) in scaled.lights.iter().zip(&original.lights) {
            assert_eq!(scaled.watts, original.watts);
            assert_eq!(scaled.color, original.color);
            assert_eq!(scaled.direction, original.direction);
            assert_eq!(scaled.spot_size_deg, original.spot_size_deg);
            assert_eq!(scaled.spot_blend, original.spot_blend);
            assert!((scaled.radius - original.radius * 3.0).abs() < 1e-6);
            if let (Some(after), Some(before)) = (scaled.position, original.position) {
                for (&after, &before) in after.iter().zip(before.iter()) {
                    assert!((after - before * 3.0).abs() < 1e-5);
                }
            }
            if let (Some(after), Some(before)) = (scaled.target, original.target) {
                for (&after, &before) in after.iter().zip(before.iter()) {
                    assert!((after - before * 3.0).abs() < 1e-5);
                }
            }
            if let (Some(after), Some(before)) = (scaled.range, original.range) {
                assert!((after - before * 3.0).abs() < 1e-5);
            }
            if let (Some(after), Some(before)) = (scaled.area, original.area) {
                assert!((after[0] - before[0] * 3.0).abs() < 1e-5);
                assert!((after[1] - before[1] * 3.0).abs() < 1e-5);
            }
        }
    }
}

#[cfg(test)]
mod report_tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use tandoor_core::bake::LightMode;
    use tandoor_core::raster::{MarginConflict, ModelAudit, SizeAudit, TriangleOverlap};
    use tandoor_gpu::BandTiming;

    use super::*;

    fn raster() -> Rasterised {
        Rasterised {
            width: 4,
            height: 4,
            triangles: Vec::new(),
            texels: Vec::new(),
            covered: vec![0; 2],
            mesh_triangle_start: Vec::new(),
            mirrored_triangles: 2,
            degenerate_triangles: 1,
            owners: vec![u32::MAX; 16],
            overlaps: Vec::new(),
            zero_area: Vec::new(),
        }
    }

    fn audit() -> PageAudit {
        PageAudit {
            sizes: vec![SizeAudit {
                size: 32,
                charts: 2,
                overlaps: vec![TriangleOverlap {
                    first: 0,
                    second: 1,
                    first_material: 0,
                    second_material: 1,
                    texels: 3,
                }],
                margin_conflicts: vec![MarginConflict {
                    first_chart: 0,
                    second_chart: 1,
                    distance: 4,
                    first_triangle: 0,
                    first_material: 0,
                    second_triangle: 1,
                    second_material: 1,
                }],
                models: vec![ModelAudit {
                    mesh: 0,
                    name: "floor".to_owned(),
                    density: 1.5,
                    worst_margin_texels: Some(12.0),
                }],
                worst_margin_texels: Some(12.0),
            }],
            zero_area: vec![tandoor_core::raster::ZeroAreaTriangle {
                triangle: 3,
                material: 1,
            }],
        }
    }

    fn adapter() -> AdapterInfo {
        AdapterInfo {
            name: "test adapter".to_owned(),
            backend: "Vulkan".to_owned(),
            driver: "test driver".to_owned(),
            driver_info: "1.0".to_owned(),
            device_type: "Cpu".to_owned(),
        }
    }

    fn traced(software: bool, bvh_seconds: f64) -> TraceReport {
        TraceReport {
            width: 4,
            height: 4,
            samples: 3,
            bounces: 2,
            software,
            radiance: vec![[0.5, 0.25, 0.0, 1.0]; 16],
            rays: 100,
            seconds: 1.0,
            bands: vec![BandTiming {
                rows: (0, 4),
                texels: 16,
                seconds: 1.0,
            }],
            bvh_nodes: if software { 7 } else { 0 },
            bvh_seconds,
        }
    }

    fn radiance() -> RadianceStats {
        RadianceStats {
            lit_texels: 4,
            mean_luminance: 0.25,
            max_luminance: 0.5,
            non_finite_texels: 1,
            near_black_texels: 3,
        }
    }

    fn description() -> BakeDescription {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/demo/demo-room.bake.json");
        let mut description = BakeDescription::load(path).expect("bake");
        description
            .sources
            .insert("fixture".to_owned(), "fixture-hash".to_owned());
        description
    }

    fn manifest(
        description: &BakeDescription,
        mode: TraceMode,
        structures: Option<&StructureSummary>,
        bvh_seconds: f64,
    ) -> Manifest {
        let page = description.pages[0].clone();
        let lights = description.lights_for_page(&page).expect("the page lights");
        let raster = raster();
        let audit = audit();
        let stats = radiance();
        let trace = traced(mode == TraceMode::Software, bvh_seconds);
        build_manifest(ManifestInputs {
            adapter: &adapter(),
            description,
            page: &page,
            lights: &lights,
            shipped_size: 32,
            mode,
            samples: trace.samples,
            scene_hash: "scene-hash",
            bake_hash: "bake-hash",
            load_seconds: 0.1,
            setup_seconds: 0.2,
            raster_seconds: 0.3,
            structures,
            raster: &raster,
            traced: &trace,
            audit: &audit,
            radiance: &stats,
            radiance_file: "demo.exr",
        })
        .expect("the manifest is built")
    }

    #[test]
    fn a_software_manifest_records_the_trace_and_audit() {
        let description = description();
        let value = manifest(&description, TraceMode::Software, None, 0.5);

        assert_eq!(value.format, tandoor_core::manifest::FORMAT);
        assert_eq!(
            value.adapter.as_ref().expect("adapter").name,
            "test adapter"
        );
        assert_eq!(value.trace.as_ref().expect("trace").mode, "software");
        assert_eq!(value.trace.as_ref().expect("trace").bvh_nodes, 7);
        assert_eq!(value.settings["mode"], "software");
        assert_eq!(value.settings["samples"], 3);
        assert_eq!(value.settings["diffuseBounces"], 2);
        assert_eq!(value.settings["denoise"], false);

        let rig = value
            .page
            .as_ref()
            .expect("page")
            .light_rig
            .as_ref()
            .expect("light rig");
        assert_eq!(
            rig.groups,
            vec![
                LightRigGroup {
                    name: "room".to_owned(),
                    mode: LightMode::Indirect,
                },
                LightRigGroup {
                    name: "spill".to_owned(),
                    mode: LightMode::DirectIndirect,
                },
            ]
        );
        assert_eq!(rig.light_count, 13);
        assert_eq!(rig.lights.len(), 13);
        assert_eq!(
            rig.lights[0],
            LightRigLight {
                name: "key".to_owned(),
                group: Some("room".to_owned()),
                mode: LightMode::Indirect,
            }
        );
        assert_eq!(
            rig.lights[12],
            LightRigLight {
                name: "spill".to_owned(),
                group: Some("spill".to_owned()),
                mode: LightMode::DirectIndirect,
            }
        );
        assert_eq!(rig.direct_indirect, 1);
        assert_eq!(rig.indirect, 12);
        assert!(rig.excluded_ungrouped.is_empty());

        let audit = value.audit.as_ref().expect("audit");
        assert_eq!(audit.shipped_size, 32);
        assert_eq!(audit.bake_size, description.pages[0].width);
        assert_eq!(audit.sampled_sizes, vec![32]);
        assert_eq!(audit.coarsest_size, 32);
        assert_eq!(audit.chart_overlaps, 1);
        assert_eq!(audit.zero_area_triangles, 1);
        assert_eq!(audit.margin_conflicts, 1);
        assert_eq!(audit.margin_texels, MARGIN_TEXELS);
        assert_eq!(audit.worst_margin_texels, Some(12.0));
        assert_eq!(audit.sizes[0].size, 32);
        assert_eq!(audit.sizes[0].charts, 2);
        assert_eq!(audit.sizes[0].chart_overlaps, 1);
        assert_eq!(audit.sizes[0].margin_conflicts, 1);
        assert_eq!(audit.sizes[0].worst_margin_texels, Some(12.0));
        assert_eq!(audit.models[0].name, "floor");
        assert_eq!(audit.models[0].density, 1.5);
        assert_eq!(audit.models[0].worst_margin_texels, Some(12.0));

        let calibration = value.calibration.as_ref().expect("calibration");
        assert_eq!(calibration.radiance, "linear E/pi");
        assert_eq!(calibration.unit_scale, description.scene.unit_scale);
        assert_eq!(calibration.near_black_texels, 3);
        let page_texels = f64::from(4 * 4);
        assert!((calibration.near_black_share - 3.0 / page_texels).abs() < 1e-12);

        assert_eq!(value.texels.page_texels, 16);
        assert_eq!(value.texels.valid_texels, 0);
        assert_eq!(value.texels.mirrored_triangles, 2);
        assert_eq!(value.texels.degenerate_triangles, 1);
        assert_eq!(value.footprint.status, FootprintStatus::NotChecked);
        assert!(value.warnings[0].contains("no denoiser"));

        assert_eq!(value.outputs[0].file, "demo.exr");
        assert_eq!(value.outputs[0].kind, "radiance");
        assert_eq!(value.timings["load"], 0.1);
        assert_eq!(value.timings["setup"], 0.2);
        assert_eq!(value.timings["raster"], 0.3);
        assert_eq!(value.timings["trace"], 1.0);
        assert_eq!(value.timings["bvh"], 0.5);
        assert!(!value.timings.contains_key("structures"));

        assert_eq!(value.inputs["fixture"], "fixture-hash");
        assert_eq!(value.inputs["scene"], "scene-hash");
        assert_eq!(value.inputs["bake"], "bake-hash");
    }

    #[test]
    fn the_manifest_records_the_pages_resolved_groups() {
        let mut description = description();
        description.pages[0].light_groups = vec!["spill".to_owned()];
        let value = manifest(&description, TraceMode::Hardware, None, 0.0);
        let rig = value
            .page
            .as_ref()
            .expect("page")
            .light_rig
            .as_ref()
            .expect("light rig");
        assert_eq!(
            rig.groups,
            vec![LightRigGroup {
                name: "spill".to_owned(),
                mode: LightMode::DirectIndirect,
            }]
        );
        assert_eq!(
            rig.lights,
            vec![LightRigLight {
                name: "spill".to_owned(),
                group: Some("spill".to_owned()),
                mode: LightMode::DirectIndirect,
            }]
        );
        assert_eq!(rig.light_count, 1);
        assert_eq!(rig.direct_indirect, 1);
        assert_eq!(rig.indirect, 0);
        assert!(rig.excluded_ungrouped.is_empty());
    }

    #[test]
    fn the_manifest_names_the_ungrouped_lights_a_page_leaves_out() {
        let mut description = description();
        let mut stray = description.lights[0].clone();
        stray.name = "stray".to_owned();
        stray.group = None;
        stray.mode = Some(LightMode::DirectIndirect);
        description.lights.push(stray);
        description.pages[0].light_groups = vec!["spill".to_owned()];

        let value = manifest(&description, TraceMode::Software, None, 0.0);
        let rig = value
            .page
            .as_ref()
            .expect("page")
            .light_rig
            .as_ref()
            .expect("light rig");
        assert_eq!(rig.excluded_ungrouped, vec!["stray"]);
        assert_eq!(rig.light_count, 1);
        assert_eq!(rig.lights.len(), 1);
        assert!(
            value
                .warnings
                .iter()
                .any(|warning| warning.contains("stray")),
            "the warning must name the dropped light: {:?}",
            value.warnings
        );
    }

    #[test]
    fn a_hardware_manifest_records_the_structures() {
        let description = description();
        let structures = StructureSummary {
            meshes: 4,
            shadowless: 1,
            input_bytes: 2048,
            seconds: 0.4,
        };
        let value = manifest(&description, TraceMode::Hardware, Some(&structures), 0.0);

        assert_eq!(value.trace.as_ref().expect("trace").mode, "hardware");
        assert_eq!(value.settings["mode"], "hardware");
        assert_eq!(value.timings["structures"], 0.4);
        assert!(!value.timings.contains_key("bvh"));
    }

    #[test]
    fn a_manifest_without_a_sampled_size_uses_the_shipped_one() {
        let description = description();
        let page = description.pages[0].clone();
        let lights = description.lights_for_page(&page).expect("the page lights");
        let raster = raster();
        let trace = traced(false, 0.0);
        let stats = radiance();
        let empty = PageAudit::default();
        let value = build_manifest(ManifestInputs {
            adapter: &adapter(),
            description: &description,
            page: &page,
            lights: &lights,
            shipped_size: 512,
            mode: TraceMode::Hardware,
            samples: 1,
            scene_hash: "scene",
            bake_hash: "bake",
            load_seconds: 0.0,
            setup_seconds: 0.0,
            raster_seconds: 0.0,
            structures: None,
            raster: &raster,
            traced: &trace,
            audit: &empty,
            radiance: &stats,
            radiance_file: "demo.exr",
        })
        .expect("the manifest is built");

        let audit = value.audit.as_ref().expect("audit");
        assert_eq!(audit.coarsest_size, 512);
        assert!(audit.sampled_sizes.is_empty());
        assert!(audit.models.is_empty());
        assert_eq!(audit.worst_margin_texels, None);
    }

    #[test]
    fn the_radiance_statistics_count_the_lit_and_the_near_black() {
        let radiance = [
            [0.0, 0.0, 0.0, 1.0],
            [0.5, 0.5, 0.5, 1.0],
            [1.0, 2.0, 3.0, 1.0],
            [f32::NAN, 0.0, 0.0, 1.0],
        ];
        let stats = radiance_stats(&radiance);
        assert_eq!(stats.non_finite_texels, 1);
        assert_eq!(stats.near_black_texels, 1);
        assert_eq!(stats.lit_texels, 2);
        let second = 0.2126 * 0.5 + 0.7152 * 0.5 + 0.0722 * 0.5;
        let third = 0.2126 + 0.7152 * 2.0 + 0.0722 * 3.0;
        assert!((stats.mean_luminance - (second + third) / 2.0).abs() < 1e-12);
        assert!((f64::from(stats.max_luminance) - third).abs() < 1e-6);

        let empty = radiance_stats(&[]);
        assert_eq!(empty.lit_texels, 0);
        assert_eq!(empty.mean_luminance, 0.0);
        assert_eq!(empty.max_luminance, 0.0);
        assert_eq!(empty.non_finite_texels, 0);
        assert_eq!(empty.near_black_texels, 0);
    }

    #[test]
    fn the_page_name_becomes_a_safe_file_stem() {
        assert_eq!(output_stem("room"), "room");
        assert_eq!(output_stem("wall east/1"), "wall-east-1");
        assert_eq!(output_stem("a_b-c"), "a_b-c");
        assert_eq!(output_stem("  "), "radiance");
        assert_eq!(output_stem("///"), "radiance");
    }

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_path(tag: &str) -> std::path::PathBuf {
        let count = COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "tandoor-report-{tag}-{}-{count}",
            std::process::id()
        ))
    }

    #[test]
    fn the_scene_must_be_the_file_the_description_names() {
        let named = temp_path("named.glb");
        let other = temp_path("other.glb");
        std::fs::write(&named, b"named").expect("write the named scene");
        std::fs::write(&other, b"other").expect("write the other scene");
        let description = temp_path("bake.json");

        let same = resolve_scene(&description, named.to_str().expect("a path"), &named)
            .expect("the named file is the provided file");
        assert_eq!(same, std::fs::canonicalize(&named).expect("canonical"));

        let error = resolve_scene(&description, named.to_str().expect("a path"), &other)
            .expect_err("the provided file is not the named one");
        assert!(matches!(error, BakeError::SceneFileMismatch { .. }));

        let missing = temp_path("missing.glb");
        let error = resolve_scene(&description, missing.to_str().expect("a path"), &named)
            .expect_err("the named file does not exist");
        assert!(matches!(error, BakeError::Read { .. }));

        let error = resolve_scene(&description, named.to_str().expect("a path"), &missing)
            .expect_err("the provided file does not exist");
        assert!(matches!(error, BakeError::Read { .. }));

        let _ = std::fs::remove_file(&named);
        let _ = std::fs::remove_file(&other);
    }

    #[test]
    fn hashing_names_a_file_it_cannot_read() {
        let file = temp_path("hash");
        std::fs::write(&file, b"abc").expect("write the input");
        let value = hash(&file).expect("hash the file");
        assert_eq!(
            value,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_file(&file);

        let directory = temp_path("directory");
        std::fs::create_dir(&directory).expect("create a directory");
        let error = hash(&directory).expect_err("a directory has no hash");
        let _ = std::fs::remove_dir(&directory);
        assert!(matches!(error, BakeError::Read { .. }));
    }

    #[test]
    fn a_description_source_is_copied_into_the_manifest() {
        let mut description = description();
        description
            .sources
            .insert("second".to_owned(), "second-hash".to_owned());
        let value = manifest(&description, TraceMode::Software, None, 0.0);
        assert_eq!(value.inputs["second"], "second-hash");
    }
}
