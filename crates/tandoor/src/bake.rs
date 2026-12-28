//! One page bake: load, build, rasterise, trace and write.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::Instant;

use tandoor_core::RowRange;
use tandoor_core::bake::{
    BakeDescription, BakeError as DescriptionError, DirectionSpec, Page, PageLights, Settings,
};
use tandoor_core::footprint::{
    allowed_uv_distance, band_share_fails, band_texels, page_check_reason, target_band_fails,
};
use tandoor_core::manifest::{
    Adapter, AuditRecord, Calibration, DirectionRecord, Footprint, FootprintDistanceBuckets,
    FootprintPageCheck, FootprintStatus, LightRigGroup, LightRigLight, LightRigRecord, Manifest,
    ModelAuditRecord, Output, PageRecord, RowBandRecord, SizeAuditRecord, SubTexelSharesRecord,
    TARGET_MAX_OUTSIDE_CHART_SHARE, TARGET_MIN_CHECKED_HITS, TargetFootprintRecord, TraceRecord,
    target_footprint_fails,
};
use tandoor_core::raster::{
    MARGIN_TEXELS, PageAudit, Rasterised, SceneIslands, audit_size, rasterise_with_islands,
    scene_islands,
};
use tandoor_core::scene::Scene;
use tandoor_gpu::{TraceInputs, TraceReport};

use crate::claims::{MANIFEST_SUFFIX, ensure_unclaimed};
use crate::{
    AdapterInfo, BakeError, BakeOptions, BakeReport, BandProgress, CancellationToken,
    DiagnosticsSummary, DirectionOutput, DirectionSummary,
    FootprintStatus as ReportFootprintStatus, FootprintSummary, NEAR_BLACK_RADIANCE, OutputPaths,
    OutputTarget, PageCheck, PageSelection, PageSummary, Progress, RadianceStats, RasterProgress,
    SceneSummary, StructureSummary, TargetFootprintSummary, TexelCounts, Timings, TraceMode,
    TraceSummary, write_file,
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
    let page = select_page(&description, &options.page)?;
    if let Some(rows) = options.rows {
        if rows.start >= rows.end {
            return Err(BakeError::InvalidRows {
                start: rows.start,
                end: rows.end,
            });
        }
        if rows.end > page.height {
            return Err(BakeError::RowsOutOfRange {
                page: page.name.clone(),
                start: rows.start,
                end: rows.end,
                height: page.height,
            });
        }
    }
    check_sizes(options.shipped_size, &options.sampled_sizes)?;
    if description.lights.is_empty() {
        return Err(BakeError::NoLights);
    }
    let shipped_size = options.shipped_size.unwrap_or(page.width.max(page.height));
    let direction_spec = description.direction.clone();
    let direction_size = direction_size(&options.direction, direction_spec.as_ref(), shipped_size)?;
    // The page's placement rotates the direction map into the engine's world.
    // Validation has already accepted the matrix; this keeps the contract for
    // a page built in memory.
    let placement = match page.placement {
        Some(matrix) => Some(
            tandoor_core::placement::Placement::from_matrix(matrix)
                .map_err(BakeError::description)?,
        ),
        None => None,
    };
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
    let max_outside_chart_share = options
        .max_outside_chart_share
        .unwrap_or(description.settings.max_outside_chart_share);
    if !(0.0..=1.0).contains(&max_outside_chart_share) {
        return Err(BakeError::InvalidFootprintShare);
    }
    let planned = options
        .output
        .as_ref()
        .map(|target| plan_output(target, &page, direction_size, &options.direction))
        .transpose()?;
    let written = planned_output_paths(planned.as_ref(), options.footprint_distance.as_deref());
    let diagnostic_files = options
        .diagnostics
        .iter()
        .flat_map(|files| [files.mask.as_deref(), files.raster_record.as_deref()])
        .flatten();
    let files: Vec<&Path> = written
        .iter()
        .map(|(_, path)| *path)
        .chain(diagnostic_files)
        .collect();
    // A claimed file is refused whatever `force` says, so it is named first.
    ensure_unclaimed(&files, &page.name)?;
    if let Some(planned) = &planned {
        ensure_outputs_free(planned, options.force)?;
    }
    if let Some(diagnostics) = &options.diagnostics {
        crate::diagnostics::ensure_diagnostics_free(
            [
                diagnostics.mask.as_deref(),
                diagnostics.raster_record.as_deref(),
            ],
            options.force,
        )?;
    }
    crate::diagnostics::check_diagnostic_paths(options.diagnostics.as_ref(), &written)?;

    let scene_path = resolve_scene(&options.bake, &description.scene.file, &options.scene)?;
    let scene_hash = hash(&scene_path)?;
    let bake_hash = hash(&options.bake)?;

    let mut scene = Scene::load_with_materials(&scene_path, &page, &description.materials)
        .map_err(BakeError::scene)?;
    scene.scale(description.scene.unit_scale);
    let load_seconds = load_started.elapsed().as_secs_f64();
    let scene_summary = SceneSummary {
        meshes: scene.meshes.len(),
        targets: scene.targets().count(),
        triangles: scene.triangle_count,
    };
    let target_warnings = target_material_warnings(&scene);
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

    let prepared = rasterise_page(
        &scene,
        &page,
        &options.sampled_sizes,
        shipped_size,
        direction_size,
        options.rows.is_some(),
    )?;
    let islands = prepared.islands;
    let raster = prepared.raster;
    let raster_seconds = prepared.seconds;
    let audit = prepared.audit;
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
    let diagnostics =
        crate::diagnostics::write_page_diagnostics(&raster, options.diagnostics.as_ref())?;
    if !options.software && uploaded.is_none() {
        return Err(BakeError::NoStructures {
            detail: "the scene has no acceleration structures".to_owned(),
        });
    }

    let direction_lights = match (&direction_spec, direction_size) {
        (Some(spec), Some(_)) => Some(
            tandoor_core::direction::lights_for_page(
                &traced_description,
                &page_lights,
                spec.range_cut,
            )
            .map_err(BakeError::description)?,
        ),
        _ => None,
    };
    // The direction page carries its own targets, UVs and covered mask at the
    // direction size. It shares the scene, the structures and the light rig.
    let direction_raster = match direction_size {
        Some(size) => {
            let mut direction_page = page.clone();
            direction_page.width = size;
            direction_page.height = size;
            Some(
                rasterise_with_islands(&scene, &direction_page, &islands)
                    .map_err(BakeError::raster)?,
            )
        }
        None => None,
    };
    let direction = direction_raster
        .as_ref()
        .zip(direction_lights.as_ref())
        .map(|(raster, lights)| tandoor_gpu::DirectionInputs { raster, lights });

    let inputs = TraceInputs {
        uploaded: uploaded.as_ref(),
        scene: &scene,
        raster: &raster,
        bake: &traced_description,
        page_name: page.name.as_str(),
        lights: &page_lights,
        direction,
        // The ring check needs the distance map on every bake. The option
        // only decides whether the histogram stays in the report.
        footprint_distance: true,
        rows: options.rows,
    };
    let trace_started = Instant::now();
    let mut traced = match tandoor_gpu::trace_page(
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

    // Rotate the direction map into the engine's world. Radiance is UV-based
    // and frame-independent, so it stays in the GLB frame. A translation and a
    // uniform scale leave a unit direction unchanged; the rotation does not.
    if let (Some(direction), Some(placement)) = (traced.direction.as_mut(), placement)
        && !placement.is_identity()
    {
        for vector in &mut direction.directions {
            let unit = placement.rotate([vector[0], vector[1], vector[2]]);
            vector[0] = unit[0];
            vector[1] = unit[1];
            vector[2] = unit[2];
            vector[3] = 0.0;
        }
    }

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
    let full_radiance = radiance_stats(&traced.radiance);
    ensure_finite_radiance(&page, &traced.radiance, &full_radiance)?;
    // A row-band run reports radiance statistics over the traced rows only;
    // the rows outside the traced full-width bands are zero.
    let radiance = if options.rows.is_some() {
        let start = traced.traced_rows.0 as usize * page.width as usize;
        let end = traced.traced_rows.1 as usize * page.width as usize;
        radiance_stats(&traced.radiance[start..end])
    } else {
        full_radiance
    };
    let footprint = if options.rows.is_some() {
        footprint_summary_mode(
            &page,
            &scene,
            &raster,
            &traced,
            &traced_description.settings,
            max_outside_chart_share,
            true,
        )?
    } else {
        footprint_summary(
            &page,
            &scene,
            &raster,
            &traced,
            &traced_description.settings,
            max_outside_chart_share,
        )?
    };
    let trace = TraceSummary {
        rays: traced.rays,
        seconds: traced.seconds,
        bands: traced.bands.len(),
        bvh_nodes: traced.bvh_nodes,
        bvh_seconds: traced.bvh_seconds,
    };
    // The manifest names the set the pass actually read, which is the request's
    // list or, when it names none, the page's selected rig.
    let resolved_direction_lights: Vec<String> = direction_lights
        .as_ref()
        .map(|lights| lights.iter().map(|light| light.name.clone()).collect())
        .unwrap_or_default();
    let direction_summary = match (&traced.direction, &direction_spec) {
        (Some(pass), Some(spec)) => Some(DirectionSummary {
            width: pass.width,
            height: pass.height,
            range_cut: spec.range_cut,
            lights: resolved_direction_lights,
            covered_texels: pass.covered_texels,
            zero_vectors: pass.zero_vectors,
            zero_share: if pass.covered_texels == 0 {
                0.0
            } else {
                pass.zero_vectors as f64 / pass.covered_texels as f64
            },
            rays: pass.rays,
            seconds: pass.seconds,
        }),
        _ => None,
    };

    let mut write_seconds = 0.0;
    let output = match &planned {
        Some(planned) => {
            if cancel.is_cancelled() {
                return Err(BakeError::Cancelled);
            }
            let write_started = Instant::now();
            std::fs::create_dir_all(&planned.folder).map_err(|source| BakeError::Write {
                path: planned.folder.display().to_string(),
                source,
            })?;

            let direction_record = match (&planned.direction_name, &direction_summary) {
                (Some(file), Some(summary)) => Some((file.as_str(), summary)),
                _ => None,
            };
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
                footprint: &footprint,
                audit: &audit,
                radiance: &radiance,
                radiance_file: &planned.radiance_name,
                direction: direction_record,
                diagnostics: diagnostics.as_ref(),
                rows: options.rows,
                target_warnings: &target_warnings,
            })?;
            let direction_data = match (&traced.direction, &planned.direction) {
                (Some(pass), Some(_)) => Some((
                    pass.directions.as_slice(),
                    pass.width as usize,
                    pass.height as usize,
                )),
                _ => None,
            };
            write_outputs(
                planned,
                &manifest,
                &traced.radiance,
                page.width as usize,
                page.height as usize,
                direction_data,
            )?;
            write_seconds = write_started.elapsed().as_secs_f64();
            Some(OutputPaths {
                radiance: planned.radiance.clone(),
                manifest: planned.manifest.clone(),
                direction: planned.direction.clone(),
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
        direction: traced
            .direction
            .as_ref()
            .map_or(0.0, |direction| direction.seconds),
        write: write_seconds,
        total: started.elapsed().as_secs_f64(),
    };

    Ok(BakeReport {
        mode,
        diffuse_bounces: traced.bounces,
        glossy_bounces: traced_description.settings.glossy_bounces,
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
        footprint,
        trace,
        direction: direction_summary,
        footprint_distance: if options.footprint_distance.is_some() {
            traced.footprint_distance.clone()
        } else {
            None
        },
        diagnostics,
        rows: options.rows,
        traced_rows: options.rows.map(|_| traced.traced_rows),
        timings,
        output,
    })
}

/// Resolve the requested page and return its copy.
pub(crate) fn select_page(
    description: &BakeDescription,
    selection: &PageSelection,
) -> Result<Page, BakeError> {
    let index = match selection {
        PageSelection::Index(index) => crate::page::check_index(description, *index)?,
        PageSelection::Name(name) => crate::page::resolve_name(description, name)?,
    };
    description
        .pages
        .get(index)
        .cloned()
        .ok_or(BakeError::PageOutOfRange {
            index,
            count: description.pages.len(),
        })
}

/// The output files the collision guard sees: the planned bake files and the
/// distance histogram the caller writes.
fn planned_output_paths<'a>(
    planned: Option<&'a PlannedOutput>,
    footprint_distance: Option<&'a Path>,
) -> Vec<(&'static str, &'a Path)> {
    let mut paths = Vec::new();
    if let Some(planned) = planned {
        paths.push(("the radiance file", planned.radiance.as_path()));
        paths.push(("the manifest", planned.manifest.as_path()));
        if let Some(direction) = &planned.direction {
            paths.push(("the direction file", direction.as_path()));
        }
    }
    if let Some(path) = footprint_distance {
        paths.push(("the footprint distance file", path));
    }
    paths
}

/// The side of the direction map that the chosen output asks for.
pub(crate) fn direction_size(
    output: &DirectionOutput,
    spec: Option<&DirectionSpec>,
    shipped_size: u32,
) -> Result<Option<u32>, BakeError> {
    let enabled = match output {
        DirectionOutput::Off => false,
        DirectionOutput::Description => spec.is_some(),
        DirectionOutput::Default | DirectionOutput::File(_) => true,
    };
    if enabled && spec.is_none() {
        return Err(BakeError::NoDirectionSpec);
    }
    let size = enabled
        .then(|| spec.map(|spec| spec.resolved_size(shipped_size)))
        .flatten();
    if let Some(size) = size
        && (size == 0 || size > 4096)
    {
        return Err(BakeError::InvalidSize {
            field: "the direction size",
        });
    }
    Ok(size)
}

/// Refuse a page side outside the rasteriser's range.
pub(crate) fn check_sizes(
    shipped_size: Option<u32>,
    sampled_sizes: &[u32],
) -> Result<(), BakeError> {
    if shipped_size.is_some_and(|size| size == 0 || size > 4096) {
        return Err(BakeError::InvalidSize {
            field: "the shipped size",
        });
    }
    if sampled_sizes.iter().any(|&size| size == 0 || size > 4096) {
        return Err(BakeError::InvalidSize {
            field: "a sampled size",
        });
    }
    Ok(())
}

/// One page's rasterised charts and the input audit that needs no device.
pub(crate) struct PageRaster {
    pub(crate) raster: Rasterised,
    /// The light-map island of each triangle, for a direction page at another
    /// side.
    pub(crate) islands: SceneIslands,
    pub(crate) audit: PageAudit,
    pub(crate) seconds: f64,
}

/// Rasterise a page and run the audits that do not need a device.
///
/// The islands depend on the scene's UV and 3D topology, not on a page side, so
/// they are built once and shared with every sampled size.
pub(crate) fn rasterise_page(
    scene: &Scene,
    page: &Page,
    sampled_sizes: &[u32],
    shipped_size: u32,
    direction_size: Option<u32>,
    diagnostic: bool,
) -> Result<PageRaster, BakeError> {
    let islands = scene_islands(scene).map_err(BakeError::raster)?;
    let raster_started = Instant::now();
    let raster = rasterise_with_islands(scene, page, &islands).map_err(BakeError::raster)?;
    let seconds = raster_started.elapsed().as_secs_f64();
    ensure_page_has_texels(page, &raster)?;
    let sizes_to_audit = resolve_sampled_sizes(sampled_sizes, page, shipped_size, direction_size);
    let mut sizes = Vec::with_capacity(sizes_to_audit.len());
    for &size in &sizes_to_audit {
        let margin = page.chart_margin_at(size);
        let size_audit = if size == page.width && page.width == page.height {
            audit_size(scene, &raster, size, margin)
        } else {
            let mut sampled_page = page.clone();
            sampled_page.width = size;
            sampled_page.height = size;
            let sampled_raster = rasterise_with_islands(scene, &sampled_page, &islands)
                .map_err(BakeError::raster)?;
            audit_size(scene, &sampled_raster, size, margin)
        };
        sizes.push(size_audit);
    }
    let audit = PageAudit {
        sizes,
        zero_area: raster.zero_area.clone(),
    };
    if !diagnostic {
        ensure_audit_clean(page, &audit)?;
        // A chart that overlaps another is an audit fault and is reported as
        // one. Once the atlas is clean, a target with area but no covered texel
        // is a chart missing from the page, whatever its hit count.
        ensure_target_charts_are_covered(page, scene, &raster)?;
    }
    Ok(PageRaster {
        raster,
        islands,
        audit,
        seconds,
    })
}

/// The sampled sizes to audit, ascending and with the shipped size included.
///
/// The caller's list and the page's own list are combined. The direction page
/// side is added when the bake makes a direction map: charts that are disjoint
/// at the radiance size can share a texel at the coarser direction size.
fn resolve_sampled_sizes(
    caller_sizes: &[u32],
    page: &Page,
    shipped_size: u32,
    direction_size: Option<u32>,
) -> Vec<u32> {
    let mut sizes = caller_sizes.to_vec();
    sizes.extend(page.sampled_sizes.iter().copied());
    sizes.push(shipped_size);
    if let Some(size) = direction_size {
        sizes.push(size);
    }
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

/// The number of failing texels one non-finite error names.
///
/// A page can fail on thousands of texels; the count above the list carries
/// the rest, so the message stays readable and the first sites are exact.
const NON_FINITE_LIST_LIMIT: usize = 16;

fn ensure_finite_radiance(
    page: &Page,
    radiance: &[[f32; 4]],
    stats: &RadianceStats,
) -> Result<(), BakeError> {
    if stats.non_finite_texels == 0 {
        return Ok(());
    }
    let width = page.width.max(1);
    let mut lines = Vec::new();
    for (index, pixel) in radiance.iter().enumerate() {
        if pixel[..3].iter().all(|channel| channel.is_finite()) {
            continue;
        }
        let texel = index as u32;
        lines.push(format!(
            "texel {texel} (row {}, column {})",
            texel / width,
            texel % width
        ));
        if lines.len() == NON_FINITE_LIST_LIMIT {
            break;
        }
    }
    let listed = lines.len();
    let mut details = lines.join("\n");
    if stats.non_finite_texels as usize > listed {
        details.push_str(&format!(
            "\n... and {} more",
            stats.non_finite_texels as usize - listed
        ));
    }
    Err(BakeError::NonFiniteRadiance {
        page: page.name.clone(),
        texels: stats.non_finite_texels,
        details,
    })
}

/// Refuse a page whose secondary hits land outside the loader's padding ring
/// more often than the epsilon allows, over the page or at any target.
///
/// The loader pads every packed chart by a ring of texels, given at the loaded
/// map's resolution. A hit within that ring finds the light it samples, so the
/// allowed distance is the ring's UV width: `ringTexels / loadedSize`. The page
/// side converts that width to page texels, which makes the same hit pass or
/// fail whatever the page size. The flat outside-chart shares are recorded as
/// diagnostics and do not decide a bake.
fn footprint_summary(
    page: &Page,
    scene: &Scene,
    raster: &Rasterised,
    traced: &TraceReport,
    settings: &Settings,
    limit: f32,
) -> Result<FootprintSummary, BakeError> {
    footprint_summary_mode(page, scene, raster, traced, settings, limit, false)
}

/// The footprint summary for a full page or a diagnostic row band.
///
/// A diagnostic row-band trace reports its band's counts but never fails the
/// run on them, because the rest of the page is zero and the counts cover only
/// the traced rows.
fn footprint_summary_mode(
    page: &Page,
    scene: &Scene,
    raster: &Rasterised,
    traced: &TraceReport,
    settings: &Settings,
    limit: f32,
    diagnostic: bool,
) -> Result<FootprintSummary, BakeError> {
    let distance = traced
        .footprint_distance
        .as_ref()
        .ok_or(BakeError::MissingFootprintDistance)?;
    let counts = traced.footprint;
    let ring_texels = settings.footprint_ring_texels;
    let loaded_size = settings.footprint_loaded_size;
    let epsilon = settings.footprint_epsilon;
    let target_epsilon = settings.footprint_target_epsilon;
    let page_side = raster.width;
    let allowed_uv = allowed_uv_distance(ring_texels, loaded_size);
    let band = band_texels(ring_texels, loaded_size, page_side);

    let targets: Vec<TargetFootprintSummary> = traced
        .targets
        .iter()
        .enumerate()
        .map(|(index, target)| {
            let target_distance = &distance.targets[index];
            let beyond = target_distance.beyond_band_hits;
            TargetFootprintSummary {
                mesh: target.mesh,
                name: scene.meshes[target.mesh as usize].name.clone(),
                checked_hits: target.checked_hits,
                outside_chart_hits: target.outside_chart_hits,
                outside_chart_share: target.outside_share(),
                beyond_band_hits: beyond,
                beyond_band_share: share_of(target.checked_hits, beyond),
                status: if diagnostic {
                    ReportFootprintStatus::NotChecked
                } else {
                    band_target_status(target.checked_hits, beyond, target_epsilon)
                },
                flat_status: if diagnostic {
                    ReportFootprintStatus::NotChecked
                } else {
                    target_status(target.checked_hits, target.outside_chart_hits)
                },
                distance_buckets: FootprintDistanceBuckets::from_counts(target_distance.buckets),
            }
        })
        .collect();

    let contributing_targets = targets
        .iter()
        .filter(|target| target.checked_hits > 0)
        .count();
    let page_check = if diagnostic {
        FootprintPageCheck::Diagnostic
    } else {
        page_check_reason(contributing_targets, counts.checked_hits, epsilon)
    };

    let beyond = distance.beyond_band_hits;
    if !diagnostic
        && page_check == PageCheck::Checked
        && band_share_fails(counts.checked_hits, beyond, epsilon)
    {
        return Err(BakeError::FootprintBand {
            page: page.name.clone(),
            checked: counts.checked_hits,
            beyond,
            share_percent: share_of(counts.checked_hits, beyond) * 100.0,
            band_texels: band,
            ring: ring_texels,
            loaded: loaded_size,
            epsilon,
        });
    }
    if !diagnostic
        && let Some(worst) = targets
            .iter()
            .filter(|target| target.status == ReportFootprintStatus::Failed)
            .max_by(|left, right| {
                left.beyond_band_share
                    .total_cmp(&right.beyond_band_share)
                    .then(left.beyond_band_hits.cmp(&right.beyond_band_hits))
                    .then(right.mesh.cmp(&left.mesh))
            })
    {
        return Err(BakeError::FootprintTargetBand {
            page: page.name.clone(),
            target: worst.name.clone(),
            checked: worst.checked_hits,
            beyond: worst.beyond_band_hits,
            share_percent: worst.beyond_band_share * 100.0,
            band_texels: band,
            epsilon: target_epsilon,
            min_hits: TARGET_MIN_CHECKED_HITS,
        });
    }

    let share = counts.outside_share();
    // A page whose check did not run reports that, never a pass. The target
    // checks already decided the bake; the page shares stay as diagnostics.
    let status = if diagnostic {
        ReportFootprintStatus::NotChecked
    } else if page_check == PageCheck::Checked {
        band_page_status(counts.checked_hits, beyond, epsilon)
    } else {
        ReportFootprintStatus::NotChecked
    };
    let flat_failed = (share as f32) > limit
        || targets
            .iter()
            .any(|target| target.flat_status == ReportFootprintStatus::Failed);
    let flat_status = if diagnostic || counts.checked_hits == 0 {
        ReportFootprintStatus::NotChecked
    } else if flat_failed {
        ReportFootprintStatus::Failed
    } else {
        ReportFootprintStatus::Passed
    };
    Ok(FootprintSummary {
        status,
        page_check,
        basis: "paddingRing",
        ring_texels,
        loaded_size,
        epsilon,
        target_epsilon,
        allowed_uv_distance: allowed_uv,
        band_texels: band,
        checked_hits: counts.checked_hits,
        outside_chart_hits: counts.outside_chart_hits,
        outside_chart_share: share,
        beyond_band_hits: beyond,
        beyond_band_share: share_of(counts.checked_hits, beyond),
        page_covered_share: raster.covered_share(),
        max_outside_chart_share: limit,
        flat_status,
        mask_bytes: counts.mask_bytes,
        distance_buckets: FootprintDistanceBuckets::from_counts(distance.buckets),
        targets,
    })
}

/// A count as a share of the checked hits, without dividing by zero.
fn share_of(checked_hits: u64, hits: u64) -> f64 {
    if checked_hits == 0 {
        0.0
    } else {
        hits as f64 / checked_hits as f64
    }
}

/// The page's status under the banded rule.
fn band_page_status(checked_hits: u64, beyond: u64, epsilon: f64) -> ReportFootprintStatus {
    if checked_hits == 0 {
        ReportFootprintStatus::NotChecked
    } else if band_share_fails(checked_hits, beyond, epsilon) {
        ReportFootprintStatus::Failed
    } else {
        ReportFootprintStatus::Passed
    }
}

/// One target's status under the banded rule.
fn band_target_status(checked_hits: u64, beyond: u64, epsilon: f64) -> ReportFootprintStatus {
    if checked_hits == 0 {
        ReportFootprintStatus::NotChecked
    } else if target_band_fails(checked_hits, beyond, epsilon) {
        ReportFootprintStatus::Failed
    } else {
        ReportFootprintStatus::Passed
    }
}

/// The same footprint status in the manifest's type.
fn manifest_status(status: ReportFootprintStatus) -> FootprintStatus {
    match status {
        ReportFootprintStatus::NotChecked => FootprintStatus::NotChecked,
        ReportFootprintStatus::Passed => FootprintStatus::Passed,
        ReportFootprintStatus::Failed => FootprintStatus::Failed,
    }
}

/// One target's status under its own rule.
fn target_status(checked_hits: u64, outside_chart_hits: u64) -> ReportFootprintStatus {
    if checked_hits == 0 {
        ReportFootprintStatus::NotChecked
    } else if target_footprint_fails(checked_hits, outside_chart_hits) {
        ReportFootprintStatus::Failed
    } else {
        ReportFootprintStatus::Passed
    }
}

/// Refuse a target whose light-map area is nonzero but whose chart covers no
/// page texel.
///
/// The page-wide share cannot catch this when the surface is rarely hit, and
/// the per-target rule is deliberately silent below its hit floor. A chart
/// that covers nothing is missing from the atlas however few hits it takes:
/// the target's light has no representation at all.
fn ensure_target_charts_are_covered(
    page: &Page,
    scene: &Scene,
    raster: &Rasterised,
) -> Result<(), BakeError> {
    let mut covered = vec![0_u64; scene.meshes.len()];
    for &owner in &raster.owners {
        if owner == u32::MAX {
            continue;
        }
        let mesh = raster.triangles[owner as usize].mesh as usize;
        if let Some(count) = covered.get_mut(mesh) {
            *count += 1;
        }
    }
    for triangle in &raster.triangles {
        let mesh = triangle.mesh as usize;
        if !scene.meshes[mesh].target || covered.get(mesh).is_none_or(|count| *count > 0) {
            continue;
        }
        let [a, b, c] = triangle.uvs;
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
        if area.abs() > 1e-20 {
            return Err(BakeError::MissingTargetChart {
                page: page.name.clone(),
                target: scene.meshes[mesh].name.clone(),
            });
        }
    }
    Ok(())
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
pub(crate) fn resolve_scene(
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

/// The targets whose material is a full metal with no metallic-roughness
/// image.
///
/// glTF's `metallicFactor` defaults to one, so a material that omits it is a
/// full metal. Such a target's texels store zero by the map's convention, and
/// the engine supplies the metal response live. The warning names each target
/// so an unexpected empty map has a stated cause.
fn target_material_warnings(scene: &Scene) -> Vec<String> {
    scene
        .meshes
        .iter()
        .filter(|mesh| mesh.target)
        .filter_map(|mesh| {
            let material = &scene.materials[mesh.material];
            (material.metallic >= 1.0 && material.metallic_roughness_texture.is_none()).then(|| {
                format!(
                    "target {} is a full metal with no metallic-roughness image; its texels store zero and the engine supplies the metal response live",
                    mesh.name
                )
            })
        })
        .collect()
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
    footprint: &'a FootprintSummary,
    audit: &'a PageAudit,
    radiance: &'a RadianceStats,
    radiance_file: &'a str,
    direction: Option<(&'a str, &'a DirectionSummary)>,
    diagnostics: Option<&'a DiagnosticsSummary>,
    rows: Option<RowRange>,
    target_warnings: &'a [String],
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
        "glossyBounces": inputs.description.settings.glossy_bounces,
        "specularTransport": inputs.description.settings.specular_transport,
        "seed": inputs.description.settings.seed,
        "indirectClamp": inputs.description.settings.indirect_clamp,
        "gain": inputs.description.settings.gain,
        "maxOutsideChartShare": inputs.footprint.max_outside_chart_share,
        "footprintRingTexels": inputs.description.settings.footprint_ring_texels,
        "footprintLoadedSize": inputs.description.settings.footprint_loaded_size,
        "footprintEpsilon": inputs.description.settings.footprint_epsilon,
        "footprintTargetEpsilon": inputs.description.settings.footprint_target_epsilon,
        "textureFilter": inputs.page.filter.label(),
        "textureMaxLevel": inputs.traced.texture_max_level,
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
        filter: inputs.page.filter,
        texture_max_level: inputs.traced.texture_max_level,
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
        sub_texel_shares: inputs
            .audit
            .sub_texel_shares()
            .map(|shares| SubTexelSharesRecord {
                count: shares.count,
                worst_uv_area: shares.worst_uv_area,
                worst_uv_area_size: shares.worst_uv_area_size,
                worst_larger_area: shares.worst_larger_area,
                worst_gap: shares.worst_gap,
                worst_gap_size: shares.worst_gap_size,
            }),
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
                margin_texels: size.margin_texels,
                charts: size.charts,
                chart_overlaps: size.overlaps.len() as u64,
                sub_texel_shares: size.sub_texel_shares.map(|shares| SubTexelSharesRecord {
                    count: shares.count,
                    worst_uv_area: shares.worst_uv_area,
                    worst_uv_area_size: shares.worst_uv_area_size,
                    worst_larger_area: shares.worst_larger_area,
                    worst_gap: shares.worst_gap,
                    worst_gap_size: shares.worst_gap_size,
                }),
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
    let traced_texels = u64::from(inputs.raster.width)
        * u64::from(inputs.traced.traced_rows.1 - inputs.traced.traced_rows.0);
    manifest.calibration = Some(Calibration {
        radiance: "linear E/pi".to_owned(),
        near_black_radiance: NEAR_BLACK_RADIANCE,
        near_black_texels: inputs.radiance.near_black_texels,
        near_black_share: inputs.radiance.near_black_texels as f64 / traced_texels.max(1) as f64,
        intensity_convention: "map scale times material intensity".to_owned(),
        unit_scale: inputs.description.scene.unit_scale,
    });
    manifest.outputs.push(Output {
        file: inputs.radiance_file.to_owned(),
        kind: "radiance".to_owned(),
        light_group: None,
    });
    manifest.diagnostics = inputs
        .diagnostics
        .map(crate::diagnostics::manifest_diagnostics);
    manifest.rows = inputs.rows.map(|rows| RowBandRecord {
        start: rows.start,
        end: rows.end,
        traced_start: inputs.traced.traced_rows.0,
        traced_end: inputs.traced.traced_rows.1,
        diagnostic: true,
    });
    if let Some((file, direction)) = inputs.direction {
        manifest.direction = Some(DirectionRecord {
            file: file.to_owned(),
            size: direction.width,
            range_cut: direction.range_cut,
            lights: direction.lights.clone(),
            covered_texels: direction.covered_texels,
            zero_vectors: direction.zero_vectors,
            zero_share: direction.zero_share,
            rays: direction.rays,
            seconds: direction.seconds,
            deterministic: true,
            placement: inputs.page.placement,
        });
        manifest.outputs.push(Output {
            file: file.to_owned(),
            kind: "direction".to_owned(),
            light_group: None,
        });
        manifest
            .timings
            .insert("direction".to_owned(), direction.seconds);
    }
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
    // The hardware path now also builds a hierarchy, but the recorded timing
    // names the software path's structure, which the report labels.
    if matches!(inputs.mode, TraceMode::Software) && inputs.traced.bvh_seconds > 0.0 {
        manifest
            .timings
            .insert("bvh".to_owned(), inputs.traced.bvh_seconds);
    }
    manifest.texels.page_texels = u64::from(inputs.raster.width) * u64::from(inputs.raster.height);
    manifest.texels.valid_texels = inputs.raster.valid_texels();
    manifest.texels.mirrored_triangles = inputs.raster.mirrored_triangles;
    manifest.texels.degenerate_triangles = inputs.raster.degenerate_triangles;
    // A written manifest comes from a bake that passed the limits. The status
    // still reports the comparison so a reader does not depend on that.
    manifest.footprint = Footprint {
        status: manifest_status(inputs.footprint.status),
        page_check: inputs.footprint.page_check,
        basis: inputs.footprint.basis.to_owned(),
        ring_texels: inputs.footprint.ring_texels,
        loaded_size: inputs.footprint.loaded_size,
        epsilon: inputs.footprint.epsilon,
        target_epsilon: inputs.footprint.target_epsilon,
        allowed_uv_distance: inputs.footprint.allowed_uv_distance,
        band_texels: inputs.footprint.band_texels,
        checked_hits: inputs.footprint.checked_hits,
        outside_chart_hits: inputs.footprint.outside_chart_hits,
        outside_chart_share: inputs.footprint.outside_chart_share,
        beyond_band_hits: inputs.footprint.beyond_band_hits,
        beyond_band_share: inputs.footprint.beyond_band_share,
        page_covered_share: inputs.footprint.page_covered_share,
        max_outside_chart_share: inputs.footprint.max_outside_chart_share,
        flat_status: manifest_status(inputs.footprint.flat_status),
        target_min_checked_hits: TARGET_MIN_CHECKED_HITS,
        target_max_outside_chart_share: TARGET_MAX_OUTSIDE_CHART_SHARE,
        chart_mask_bytes: inputs.footprint.mask_bytes,
        distance_buckets: inputs.footprint.distance_buckets,
        targets: inputs
            .footprint
            .targets
            .iter()
            .map(|target| TargetFootprintRecord {
                mesh: target.mesh,
                name: target.name.clone(),
                checked_hits: target.checked_hits,
                outside_chart_hits: target.outside_chart_hits,
                outside_chart_share: target.outside_chart_share,
                beyond_band_hits: target.beyond_band_hits,
                beyond_band_share: target.beyond_band_share,
                status: manifest_status(target.status),
                flat_status: manifest_status(target.flat_status),
                distance_buckets: target.distance_buckets,
            })
            .collect(),
    };
    manifest
        .warnings
        .push("Phase 0: no denoiser; the back-facing count is not measured".to_owned());
    if let Some(rows) = inputs.rows {
        manifest.warnings.push(format!(
            "diagnostic row-band trace: requested rows {}..{}, traced full-width bands cover rows {}..{}; rows outside the traced bands are zero and the audit, footprint and coverage checks are diagnostic",
            rows.start, rows.end, inputs.traced.traced_rows.0, inputs.traced.traced_rows.1
        ));
    }
    manifest
        .warnings
        .extend(inputs.target_warnings.iter().cloned());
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

/// The output files that a bake will write.
struct PlannedOutput {
    folder: PathBuf,
    radiance: PathBuf,
    manifest: PathBuf,
    radiance_name: String,
    /// The direction EXR, when the bake makes one.
    direction: Option<PathBuf>,
    /// The direction file's name in its folder.
    direction_name: Option<String>,
}

/// Plan the radiance, direction and manifest paths for a target.
fn plan_output(
    target: &OutputTarget,
    page: &Page,
    direction_size: Option<u32>,
    direction_output: &DirectionOutput,
) -> Result<PlannedOutput, BakeError> {
    let (folder, radiance, radiance_name) = match target {
        OutputTarget::Folder(folder) => {
            let radiance_name = format!("{}.exr", output_stem(&page.name));
            let radiance = folder.join(&radiance_name);
            (folder.clone(), radiance, radiance_name)
        }
        OutputTarget::File(file) => {
            let radiance_name = file
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| BakeError::OutputName {
                    path: file.display().to_string(),
                })?
                .to_owned();
            (output_folder(file), file.clone(), radiance_name)
        }
    };
    let manifest = folder.join(format!(
        "{}{MANIFEST_SUFFIX}",
        radiance_stem(&radiance_name)
    ));
    let (direction, direction_name) = match (direction_size, direction_output) {
        (Some(_), DirectionOutput::File(file)) => {
            let name = file
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| BakeError::OutputName {
                    path: file.display().to_string(),
                })?
                .to_owned();
            (Some(file.clone()), Some(name))
        }
        (Some(_), _) => {
            let name = format!("{}-direction.exr", radiance_stem(&radiance_name));
            (Some(folder.join(&name)), Some(name))
        }
        (None, _) => (None, None),
    };
    Ok(PlannedOutput {
        folder,
        radiance,
        manifest,
        radiance_name,
        direction,
        direction_name,
    })
}

/// The stem of a radiance file's name, without its extension.
fn radiance_stem(radiance_name: &str) -> String {
    Path::new(radiance_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("radiance")
        .to_owned()
}

/// The folder that holds an output file.
fn output_folder(file: &Path) -> PathBuf {
    file.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

/// Refuse to replace output files unless the caller asked.
fn ensure_outputs_free(planned: &PlannedOutput, force: bool) -> Result<(), BakeError> {
    if force {
        return Ok(());
    }
    let existing: Vec<String> = [
        Some(&planned.radiance),
        Some(&planned.manifest),
        planned.direction.as_ref(),
    ]
    .into_iter()
    .flatten()
    .filter(|path| path.exists())
    .map(|path| path.display().to_string())
    .collect();
    if existing.is_empty() {
        return Ok(());
    }
    Err(BakeError::OutputExists {
        paths: existing.join(", "),
    })
}

/// A unique temporary path in the final file's folder.
fn temporary_path(final_path: &Path) -> PathBuf {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let name = final_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let sequence = SEQUENCE.fetch_add(1, AtomicOrdering::Relaxed);
    final_path.with_file_name(format!(
        ".{name}.{}.{sequence}.tandoor-tmp",
        std::process::id()
    ))
}

/// Remove a temporary file and record any failure other than its absence.
fn remove_temporary(path: &Path, problems: &mut Vec<String>) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) => {}
        Err(error) => problems.push(format!(
            "could not remove the temporary {}: {error}",
            path.display()
        )),
    }
}

/// Keep the original failure and add the cleanup failures to its message.
fn with_cleanup(error: BakeError, problems: Vec<String>) -> BakeError {
    if problems.is_empty() {
        error
    } else {
        BakeError::OutputCleanup {
            original: Box::new(error),
            cleanup: problems.join("; "),
        }
    }
}

/// Write the radiance, the direction and the manifest as one set.
///
/// Every file is written under a temporary name in the destination folder and
/// renamed into place, radiance first, direction next and manifest last. A
/// failure before the renames removes the temporaries and leaves the previous
/// files unchanged. A failure between the renames removes the remaining
/// temporaries and reports the files that survived, so a mixed set is never
/// reported as success. A temporary that cannot be removed is named in the
/// returned error.
///
/// Unix rename replaces an existing destination atomically. A platform that
/// refuses to rename over an existing file fails here instead of removing the
/// old file first, so the error names the files that survived.
fn write_outputs(
    planned: &PlannedOutput,
    manifest: &Manifest,
    radiance: &[[f32; 4]],
    width: usize,
    height: usize,
    direction: Option<(&[[f32; 4]], usize, usize)>,
) -> Result<(), BakeError> {
    let radiance_temp = temporary_path(&planned.radiance);
    let manifest_temp = temporary_path(&planned.manifest);
    let direction_temp = match (&planned.direction, direction) {
        (Some(path), Some((data, direction_width, direction_height))) => Some((
            temporary_path(path),
            path,
            data,
            direction_width,
            direction_height,
        )),
        _ => None,
    };
    let mut temps = vec![radiance_temp.as_path(), manifest_temp.as_path()];
    if let Some((temp, ..)) = &direction_temp {
        temps.push(temp.as_path());
    }

    if let Err(error) = tandoor_core::exr::write_radiance(&radiance_temp, width, height, radiance) {
        let mut problems = Vec::new();
        for temp in &temps {
            remove_temporary(temp, &mut problems);
        }
        return Err(with_cleanup(BakeError::exr(error), problems));
    }
    if let Some((temp, _, data, direction_width, direction_height)) = &direction_temp
        && let Err(error) =
            tandoor_core::exr::write_direction(temp, *direction_width, *direction_height, data)
    {
        let mut problems = Vec::new();
        for temp in &temps {
            remove_temporary(temp, &mut problems);
        }
        return Err(with_cleanup(BakeError::exr(error), problems));
    }
    let manifest_json = match serde_json::to_string_pretty(manifest) {
        Ok(json) => json,
        Err(error) => {
            let mut problems = Vec::new();
            for temp in &temps {
                remove_temporary(temp, &mut problems);
            }
            return Err(with_cleanup(BakeError::manifest(error), problems));
        }
    };
    if let Err(error) = write_file(&manifest_temp, manifest_json) {
        let mut problems = Vec::new();
        for temp in &temps {
            remove_temporary(temp, &mut problems);
        }
        return Err(with_cleanup(error, problems));
    }
    if let Err(source) = std::fs::rename(&radiance_temp, &planned.radiance) {
        let mut problems = Vec::new();
        for temp in &temps {
            remove_temporary(temp, &mut problems);
        }
        return Err(with_cleanup(
            BakeError::Write {
                path: planned.radiance.display().to_string(),
                source,
            },
            problems,
        ));
    }
    if let Some((temp, path, ..)) = &direction_temp
        && let Err(source) = std::fs::rename(temp, path)
    {
        let mut problems = Vec::new();
        for candidate in &temps {
            remove_temporary(candidate, &mut problems);
        }
        return Err(with_cleanup(
            BakeError::OutputPartial {
                message: format!(
                    "the radiance file {} was written, but the direction file {} was not replaced; the previous manifest, if any, is unchanged: {source}",
                    planned.radiance.display(),
                    path.display()
                ),
            },
            problems,
        ));
    }
    if let Err(source) = std::fs::rename(&manifest_temp, &planned.manifest) {
        let mut problems = Vec::new();
        for temp in &temps {
            remove_temporary(temp, &mut problems);
        }
        let written = match &planned.direction {
            Some(direction) => format!(
                "the radiance file {} and the direction file {} were written",
                planned.radiance.display(),
                direction.display()
            ),
            None => format!(
                "the radiance file {} was written",
                planned.radiance.display()
            ),
        };
        return Err(with_cleanup(
            BakeError::OutputPartial {
                message: format!(
                    "{written}, but the manifest {} was not replaced; the previous manifest, if any, is unchanged: {source}",
                    planned.manifest.display()
                ),
            },
            problems,
        ));
    }
    Ok(())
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

/// A scene whose meshes are all targets, with the given names.
#[cfg(test)]
fn test_scene(names: &[&str]) -> Scene {
    Scene {
        meshes: names
            .iter()
            .map(|name| tandoor_core::scene::Mesh {
                name: (*name).to_owned(),
                positions: Vec::new(),
                normals: Vec::new(),
                light_uvs: Vec::new(),
                material_uvs: Vec::new(),
                indices: Vec::new(),
                material: 0,
                target: true,
                blocker: false,
                casts_shadow: true,
                group: 0,
            })
            .collect(),
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fully metal target names its zero map; a partial or textured metal
    /// does not.
    #[test]
    fn a_full_metal_target_names_the_zero_map() {
        use tandoor_core::scene::{AlphaMode, Material};
        use tandoor_core::texture::{MaterialTextureRef, TextureTransform, WrapMode};

        let mut scene = test_scene(&["floor", "wall"]);
        let texture = MaterialTextureRef {
            image: 0,
            uv_set: 0,
            wrap: [WrapMode::Repeat; 2],
            transform: TextureTransform::default(),
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        };
        scene.materials.push(Material {
            name: "metal".to_owned(),
            base_color: [0.5; 3],
            base_color_alpha: 1.0,
            metallic: 1.0,
            roughness: 0.5,
            emissive: [0.0; 3],
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            specular_factor: 1.0,
            ior: 1.5,
            base_color_texture: None,
            metallic_roughness_texture: None,

            ..Material::default()
        });
        let warnings = target_material_warnings(&scene);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("floor"), "{warnings:?}");

        scene.materials[0].metallic = 0.5;
        assert!(target_material_warnings(&scene).is_empty());

        scene.materials[0].metallic = 1.0;
        scene.materials[0].metallic_roughness_texture = Some(texture);
        assert!(target_material_warnings(&scene).is_empty());
    }

    fn flat_triangle(mesh: u32, uvs: [[f32; 2]; 3]) -> tandoor_core::raster::Triangle {
        tandoor_core::raster::Triangle {
            positions: [[0.0; 3]; 3],
            normals: [[0.0; 3]; 3],
            uvs,
            material: 0,
            mesh,
            group: mesh,
        }
    }

    fn raster_with(
        triangles: Vec<tandoor_core::raster::Triangle>,
        texels: Vec<tandoor_core::raster::Texel>,
    ) -> Rasterised {
        let mut owners = vec![u32::MAX; 64];
        for texel in &texels {
            owners[texel.page as usize] = texel.triangle;
        }
        Rasterised {
            width: 8,
            height: 8,
            triangles,
            texels,
            covered: vec![0xFF; 8],
            mesh_triangle_start: Vec::new(),
            mirrored_triangles: 0,
            degenerate_triangles: 0,
            owners,
            islands: Vec::new(),
            overlaps: Vec::new(),
            zero_area: Vec::new(),
        }
    }

    fn texel_at(page: u32, triangle: u32) -> tandoor_core::raster::Texel {
        tandoor_core::raster::Texel {
            page,
            triangle,
            bary: 0,
        }
    }

    #[test]
    fn a_target_with_area_but_no_covered_texel_is_a_named_error() {
        let page = test_page();
        let scene = test_scene(&["floor", "plate"]);
        let full = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
        let area = [[0.1, 0.1], [0.2, 0.1], [0.1, 0.2]];
        let triangles = vec![flat_triangle(0, full), flat_triangle(1, area)];

        // Only the floor has a covered texel, so the plate's chart is missing.
        let raster = raster_with(triangles.clone(), vec![texel_at(0, 0)]);
        let error = ensure_target_charts_are_covered(&page, &scene, &raster)
            .expect_err("the plate chart is missing");
        assert!(matches!(
            error,
            BakeError::MissingTargetChart { ref target, .. } if target == "plate"
        ));
        assert!(error.to_string().contains("plate"), "{error}");

        // One covered texel for the plate passes.
        let covered = raster_with(triangles.clone(), vec![texel_at(0, 0), texel_at(1, 1)]);
        ensure_target_charts_are_covered(&page, &scene, &covered).expect("the plate is covered");

        // A zero-area chart is the zero-area audit's fault, not this check.
        let flat = vec![flat_triangle(0, full), flat_triangle(1, [[0.5, 0.5]; 3])];
        ensure_target_charts_are_covered(&page, &scene, &raster_with(flat, vec![texel_at(0, 0)]))
            .expect("no light-map area");
    }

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
            islands: Vec::new(),
            overlaps: Vec::new(),
            zero_area: Vec::new(),
        };
        let page = Page {
            name: "props".to_owned(),
            width: 8,
            height: 8,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: Default::default(),
            targets: vec!["panel".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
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
            chart_margin_texels: Default::default(),
            targets: vec!["panel".to_owned()],
            blockers: Vec::new(),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        }
    }

    /// An 8 x 8 page whose mask covers every texel.
    fn covered_raster() -> Rasterised {
        Rasterised {
            width: 8,
            height: 8,
            triangles: Vec::new(),
            texels: Vec::new(),
            covered: vec![0xFF; 8],
            mesh_triangle_start: Vec::new(),
            mirrored_triangles: 0,
            degenerate_triangles: 0,
            owners: vec![u32::MAX; 64],
            islands: Vec::new(),
            overlaps: Vec::new(),
            zero_area: Vec::new(),
        }
    }

    /// A trace report for the footprint tests. The distance record matches the
    /// page and target counts it is paired with.
    fn footprint_report(
        checked: u64,
        outside: u64,
        beyond: u64,
        targets: Vec<tandoor_gpu::TargetFootprint>,
        target_distances: Vec<tandoor_gpu::TargetFootprintDistance>,
        page_buckets: [u64; 6],
    ) -> TraceReport {
        let page_beyond = beyond;
        TraceReport {
            width: 8,
            height: 8,
            samples: 1,
            bounces: 1,
            light_count: 0,
            direct_count: 0,
            software: true,
            radiance: vec![[0.0; 4]; 64],
            rays: 0,
            seconds: 0.0,
            bands: Vec::new(),
            traced_rows: (0, 8),
            footprint: tandoor_gpu::FootprintCounts {
                checked_hits: checked,
                outside_chart_hits: outside,
                mask_bytes: 8,
            },
            targets,
            bvh_nodes: 0,
            bvh_seconds: 0.0,
            direction: None,
            footprint_distance: Some(tandoor_gpu::FootprintDistance {
                targets: target_distances,
                buckets: page_buckets,
                beyond_band_hits: page_beyond,
            }),
            texture_max_level: 0,
        }
    }

    fn band_settings(ring: u32, loaded: u32, epsilon: f64, target_epsilon: f64) -> Settings {
        Settings {
            footprint_ring_texels: ring,
            footprint_loaded_size: loaded,
            footprint_epsilon: epsilon,
            footprint_target_epsilon: target_epsilon,
            ..Settings::default()
        }
    }

    /// A page report whose two targets split its checked and beyond hits. The
    /// scene must name `floor` then `vase`.
    fn split_report(
        page_checked: u64,
        page_outside: u64,
        page_beyond: u64,
        target_checked: [u64; 2],
        target_outside: [u64; 2],
        target_beyond: [u64; 2],
    ) -> TraceReport {
        let names = ["floor", "vase"];
        let targets = target_checked
            .iter()
            .enumerate()
            .map(|(mesh, &checked_hits)| tandoor_gpu::TargetFootprint {
                mesh: mesh as u32,
                checked_hits,
                outside_chart_hits: target_outside[mesh],
            })
            .collect();
        let target_distances = target_checked
            .iter()
            .enumerate()
            .map(|(mesh, _)| tandoor_gpu::TargetFootprintDistance {
                mesh: mesh as u32,
                name: names[mesh].to_owned(),
                buckets: buckets(target_outside[mesh], target_beyond[mesh]),
                beyond_band_hits: target_beyond[mesh],
            })
            .collect();
        footprint_report(
            page_checked,
            page_outside,
            page_beyond,
            targets,
            target_distances,
            buckets(page_outside, page_beyond),
        )
    }

    /// The six bands for a count whose beyond hits sit in the furthest band.
    fn buckets(outside: u64, beyond: u64) -> [u64; 6] {
        [outside - beyond, 0, 0, 0, 0, beyond]
    }

    #[test]
    fn a_diagnostic_row_band_footprint_summary_never_fails() {
        let page = test_page();
        let scene = test_scene(&["floor", "vase"]);
        let raster = covered_raster();
        let settings = band_settings(0, 8, 0.0, 0.01);
        let report = split_report(1_000_000, 10, 6, [500_000, 500_000], [5, 5], [4, 2]);
        assert!(
            footprint_summary(&page, &scene, &raster, &report, &settings, 1.0).is_err(),
            "the full-page rule must fail on these beyond hits"
        );
        let summary = footprint_summary_mode(&page, &scene, &raster, &report, &settings, 1.0, true)
            .expect("a diagnostic row band never fails on footprint counts");
        assert_eq!(summary.status, ReportFootprintStatus::NotChecked);
        assert_eq!(summary.page_check, FootprintPageCheck::Diagnostic);
        assert_eq!(summary.flat_status, ReportFootprintStatus::NotChecked);
        assert_eq!(summary.beyond_band_hits, 6);
        assert!(
            summary
                .targets
                .iter()
                .all(|target| target.status == ReportFootprintStatus::NotChecked
                    && target.flat_status == ReportFootprintStatus::NotChecked)
        );
    }

    #[test]
    fn the_banded_rule_passes_inside_the_ring_and_fails_beyond_it() {
        let page = test_page();
        let scene = test_scene(&["floor", "vase"]);
        let raster = covered_raster();
        // A ring of 2 texels at an 8-texel map is a quarter of the UV square,
        // which is 2 texels of the 8-texel page.
        let settings = band_settings(2, 8, 0.1, 0.01);
        let report = |beyond: u64| {
            let first = beyond / 2;
            let second = beyond - first;
            split_report(
                1_000_000,
                beyond.max(20),
                beyond,
                [500_000, 500_000],
                [first.max(10), second.max(10)],
                [first, second],
            )
        };

        let summary = footprint_summary(&page, &scene, &raster, &report(0), &settings, 1.0)
            .expect("every outside hit is inside the ring");
        assert_eq!(summary.status, ReportFootprintStatus::Passed);
        assert_eq!(summary.page_check, PageCheck::Checked);
        assert!((summary.allowed_uv_distance - 0.25).abs() < 1e-12);
        assert!((summary.band_texels - 2.0).abs() < 1e-12);
        assert_eq!(summary.beyond_band_hits, 0);

        let error = footprint_summary(&page, &scene, &raster, &report(200_000), &settings, 1.0)
            .expect_err("a fifth of the hits beyond the ring");
        assert!(matches!(
            error,
            BakeError::FootprintBand {
                checked: 1_000_000,
                beyond: 200_000,
                ..
            }
        ));
        assert!(error.to_string().contains("padding ring"), "{error}");
    }

    #[test]
    fn a_zero_page_epsilon_fails_on_one_beyond_hit() {
        let page = test_page();
        let scene = test_scene(&["floor", "vase"]);
        let raster = covered_raster();
        // A zero epsilon has an exact floor, so the page check runs with two
        // contributing targets and refuses any beyond-band hit.
        let settings = band_settings(1, 8, 0.0, 0.01);
        let report = |beyond| {
            split_report(
                1_000_000,
                10,
                beyond,
                [500_000, 500_000],
                [5, 5],
                [beyond, 0],
            )
        };

        let summary = footprint_summary(&page, &scene, &raster, &report(0), &settings, 1.0)
            .expect("no hit is beyond the ring");
        assert_eq!(summary.page_check, PageCheck::Checked);
        assert_eq!(summary.status, ReportFootprintStatus::Passed);

        let error = footprint_summary(&page, &scene, &raster, &report(1), &settings, 1.0)
            .expect_err("a zero epsilon refuses one beyond hit");
        assert!(matches!(
            error,
            BakeError::FootprintBand {
                checked: 1_000_000,
                beyond: 1,
                ..
            }
        ));
    }

    #[test]
    fn a_band_share_at_the_epsilon_passes_and_one_hit_above_fails() {
        let page = test_page();
        let scene = test_scene(&["floor", "vase"]);
        let raster = covered_raster();
        let settings = band_settings(1, 8, 0.002, 0.01);
        let report = |beyond: u64| {
            let first = beyond / 2;
            let second = beyond - first;
            split_report(
                1_000_000,
                beyond.max(10),
                beyond,
                [500_000, 500_000],
                [first.max(5), second.max(5)],
                [first, second],
            )
        };

        let summary = footprint_summary(&page, &scene, &raster, &report(2_000), &settings, 1.0)
            .expect("two thousand hits are exactly the epsilon");
        assert_eq!(summary.status, ReportFootprintStatus::Passed);
        assert_eq!(summary.page_check, PageCheck::Checked);
        assert!((summary.beyond_band_share - 0.002).abs() < 1e-12);

        let error = footprint_summary(&page, &scene, &raster, &report(2_001), &settings, 1.0)
            .expect_err("one hit above the epsilon");
        assert!(matches!(
            error,
            BakeError::FootprintBand { beyond: 2_001, .. }
        ));
    }

    #[test]
    fn a_target_beyond_the_ring_is_a_named_error_with_its_floor() {
        let page = test_page();
        let scene = test_scene(&["floor", "vase"]);
        let raster = covered_raster();
        let settings = band_settings(1, 8, 0.01, 0.01);
        // A single contributing target leaves the page not checked; the target
        // rule is the one that decides.
        let report = |checked, beyond, buckets| {
            footprint_report(
                checked,
                0,
                beyond,
                vec![tandoor_gpu::TargetFootprint {
                    mesh: 1,
                    checked_hits: checked,
                    outside_chart_hits: 0,
                }],
                vec![tandoor_gpu::TargetFootprintDistance {
                    mesh: 1,
                    name: "vase".to_owned(),
                    buckets,
                    beyond_band_hits: beyond,
                }],
                buckets,
            )
        };

        let summary = footprint_summary(
            &page,
            &scene,
            &raster,
            &report(100, 0, [0; 6]),
            &settings,
            1.0,
        )
        .expect("the target is inside the ring");
        assert_eq!(summary.status, ReportFootprintStatus::NotChecked);
        assert_eq!(summary.page_check, PageCheck::SingleTarget);
        assert_eq!(summary.targets[0].status, ReportFootprintStatus::Passed);

        let error = footprint_summary(
            &page,
            &scene,
            &raster,
            &report(16, 1, [0, 0, 0, 0, 1, 0]),
            &settings,
            1.0,
        )
        .expect_err("the target is beyond the ring");
        assert!(matches!(
            error,
            BakeError::FootprintTargetBand { ref target, beyond: 1, .. } if target == "vase"
        ));
        assert!(error.to_string().contains("padding ring"), "{error}");

        // Below the hit floor a target cannot fail, however many hits lie
        // beyond the ring.
        let summary = footprint_summary(
            &page,
            &scene,
            &raster,
            &report(15, 15, [0, 0, 0, 0, 15, 0]),
            &settings,
            1.0,
        )
        .expect("too few hits to judge");
        assert_eq!(summary.targets[0].status, ReportFootprintStatus::Passed);
    }

    #[test]
    fn a_one_target_page_is_not_checked_and_the_target_band_decides() {
        let page = test_page();
        let scene = test_scene(&["trim_panel"]);
        let raster = covered_raster();
        let report = |beyond| {
            footprint_report(
                4_000_000,
                100_000,
                beyond,
                vec![tandoor_gpu::TargetFootprint {
                    mesh: 0,
                    checked_hits: 4_000_000,
                    outside_chart_hits: 100_000,
                }],
                vec![tandoor_gpu::TargetFootprintDistance {
                    mesh: 0,
                    name: "trim_panel".to_owned(),
                    buckets: buckets(100_000, beyond),
                    beyond_band_hits: beyond,
                }],
                buckets(100_000, beyond),
            )
        };

        // Ten beyond hits of four million checked are 2.5e-6, above the page
        // epsilon but far below the target epsilon. With one target there is no
        // cross-target aggregate, so the page is not checked and the target
        // decides.
        let summary = footprint_summary(
            &page,
            &scene,
            &raster,
            &report(10),
            &band_settings(1, 8, 2e-6, 1e-3),
            1.0,
        )
        .expect("the target band decides");
        assert_eq!(summary.status, ReportFootprintStatus::NotChecked);
        assert_eq!(summary.page_check, PageCheck::SingleTarget);
        assert!(summary.beyond_band_share > 2e-6);
        assert_eq!(summary.targets[0].status, ReportFootprintStatus::Passed);

        // A larger residual fails the target's own band.
        let error = footprint_summary(
            &page,
            &scene,
            &raster,
            &report(5_000),
            &band_settings(1, 8, 2e-6, 1e-3),
            1.0,
        )
        .expect_err("the target's own share exceeds its epsilon");
        assert!(matches!(
            error,
            BakeError::FootprintTargetBand { ref target, beyond: 5_000, .. }
                if target == "trim_panel"
        ));
    }

    #[test]
    fn a_page_below_the_resolution_floor_is_not_checked() {
        let page = test_page();
        let scene = test_scene(&["floor", "vase"]);
        let raster = covered_raster();
        // A million checked hits are below the eight million that 2e-6 needs to
        // allow the target floor. Five beyond hits are 5e-6 of the page, over
        // the page epsilon if the page ran.
        let report = || split_report(1_000_000, 20, 5, [600_000, 400_000], [12, 8], [3, 2]);
        let summary = footprint_summary(
            &page,
            &scene,
            &raster,
            &report(),
            &band_settings(1, 8, 2e-6, 1e-3),
            1.0,
        )
        .expect("the target bands decide");
        assert_eq!(summary.status, ReportFootprintStatus::NotChecked);
        assert_eq!(summary.page_check, PageCheck::BelowResolutionFloor);
        assert!((summary.beyond_band_share - 5e-6).abs() < 1e-15);
        assert!(
            summary
                .targets
                .iter()
                .all(|target| target.status == ReportFootprintStatus::Passed)
        );
    }

    #[test]
    fn a_page_residual_uses_the_page_and_target_epsilons_separately() {
        let page = test_page();
        let scene = test_scene(&["trim_panel", "wall"]);
        let raster = covered_raster();
        // Ten million checked hits over two targets put the page above the
        // eight-million floor. Three beyond hits of ten million are 3e-7, under
        // the page epsilon. All three sit on one target, where its own 5,000
        // checked hits make the share 6e-4, over the page epsilon and under the
        // target epsilon.
        let report = || {
            split_report(
                10_000_000,
                40_000,
                3,
                [5_000, 9_995_000],
                [900, 39_100],
                [3, 0],
            )
        };

        // Rename the two target records to match the scene.
        let mut value = report();
        value.footprint_distance.as_mut().expect("distance").targets[0].name =
            "trim_panel".to_owned();

        let summary = footprint_summary(
            &page,
            &scene,
            &raster,
            &value,
            &band_settings(8, 2048, 2e-6, 1e-3),
            1.0,
        )
        .expect("the accepted residual");
        assert_eq!(summary.page_check, PageCheck::Checked);
        assert_eq!(summary.status, ReportFootprintStatus::Passed);
        assert_eq!(summary.targets[0].status, ReportFootprintStatus::Passed);
        assert!((summary.beyond_band_share - 3.0 / 10_000_000.0).abs() < 1e-15);
        assert!((summary.targets[0].beyond_band_share - 3.0 / 5_000.0).abs() < 1e-15);

        // Reusing the page epsilon for the target would fail the residual that
        // the page epsilon deliberately accepts.
        let error = footprint_summary(
            &page,
            &scene,
            &raster,
            &report(),
            &band_settings(8, 2048, 2e-6, 2e-6),
            1.0,
        )
        .expect_err("the target's own share exceeds the page epsilon");
        assert!(matches!(
            error,
            BakeError::FootprintTargetBand { ref target, beyond: 3, .. }
                if target == "trim_panel"
        ));
    }

    #[test]
    fn a_flat_share_above_its_limit_is_recorded_but_does_not_fail_the_bake() {
        let page = test_page();
        let scene = test_scene(&["floor", "vase"]);
        let raster = covered_raster();
        let settings = band_settings(1, 8, 0.0, 0.0);

        // Every hit is inside the ring, so the banded rule passes. The flat
        // shares are far above their limits and must stay diagnostics.
        let summary = footprint_summary(
            &page,
            &scene,
            &raster,
            &footprint_report(
                100,
                100,
                0,
                vec![tandoor_gpu::TargetFootprint {
                    mesh: 0,
                    checked_hits: 100,
                    outside_chart_hits: 100,
                }],
                vec![tandoor_gpu::TargetFootprintDistance {
                    mesh: 0,
                    name: "floor".to_owned(),
                    buckets: [100, 0, 0, 0, 0, 0],
                    beyond_band_hits: 0,
                }],
                [100, 0, 0, 0, 0, 0],
            ),
            &settings,
            0.01,
        )
        .expect("the banded rule decides");
        assert_eq!(summary.status, ReportFootprintStatus::NotChecked);
        assert_eq!(summary.page_check, PageCheck::SingleTarget);
        assert_eq!(summary.flat_status, ReportFootprintStatus::Failed);
        assert_eq!(
            summary.targets[0].flat_status,
            ReportFootprintStatus::Failed
        );
        assert!((summary.outside_chart_share - 1.0).abs() < 1e-12);
        assert_eq!(summary.distance_buckets.under_one, 100);
        assert_eq!(summary.mask_bytes, 8);

        // No secondary hits leaves the check unrun, never a divide by zero.
        let empty = footprint_summary(
            &page,
            &scene,
            &raster,
            &footprint_report(0, 0, 0, Vec::new(), Vec::new(), [0; 6]),
            &settings,
            0.0,
        )
        .expect("no hits");
        assert_eq!(empty.status, ReportFootprintStatus::NotChecked);
        assert_eq!(empty.outside_chart_share, 0.0);
    }

    #[test]
    fn a_missing_distance_report_cannot_run_the_banded_rule() {
        let page = test_page();
        let scene = test_scene(&[]);
        let raster = covered_raster();
        let mut report = footprint_report(10, 0, 0, Vec::new(), Vec::new(), [0; 6]);
        report.footprint_distance = None;
        let error = footprint_summary(
            &page,
            &scene,
            &raster,
            &report,
            &band_settings(1, 8, 0.0, 0.0),
            1.0,
        )
        .expect_err("no distance report");
        assert!(matches!(error, BakeError::MissingFootprintDistance));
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
        let message = error.to_string();
        assert!(message.contains("has 2 texel(s)"), "{message}");
        assert!(message.contains("texel 1 (row 1, column 0)"), "{message}");
        assert!(message.contains("texel 2 (row 2, column 0)"), "{message}");
    }

    #[test]
    fn an_audit_fault_is_a_named_error() {
        let audit = PageAudit {
            sizes: vec![tandoor_core::raster::SizeAudit {
                size: 8,
                margin_texels: MARGIN_TEXELS,
                charts: 1,
                sub_texel_shares: None,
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
            resolve_sampled_sizes(&options.sampled_sizes, &test_page(), 4096, None),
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
            resolve_sampled_sizes(&options.sampled_sizes, &page, 4096, None),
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
    use tandoor_core::raster::{
        MarginConflict, ModelAudit, SizeAudit, SubTexelShares, TriangleOverlap,
    };
    use tandoor_gpu::{BandTiming, FootprintCounts};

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
            islands: Vec::new(),
            overlaps: Vec::new(),
            zero_area: Vec::new(),
        }
    }

    fn audit() -> PageAudit {
        PageAudit {
            sizes: vec![SizeAudit {
                size: 32,
                margin_texels: MARGIN_TEXELS,
                charts: 2,
                sub_texel_shares: Some(SubTexelShares {
                    count: 5,
                    worst_uv_area: 0.25,
                    worst_uv_area_size: 32,
                    worst_larger_area: 0.75,
                    worst_gap: 0.5,
                    worst_gap_size: 32,
                }),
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
            light_count: 0,
            direct_count: 0,
            software,
            radiance: vec![[0.5, 0.25, 0.0, 1.0]; 16],
            rays: 100,
            seconds: 1.0,
            bands: vec![BandTiming {
                rows: (0, 4),
                texels: 16,
                seconds: 1.0,
            }],
            traced_rows: (0, 4),
            footprint: FootprintCounts {
                checked_hits: 8,
                outside_chart_hits: 0,
                mask_bytes: 256,
            },
            targets: vec![tandoor_gpu::TargetFootprint {
                mesh: 0,
                checked_hits: 8,
                outside_chart_hits: 0,
            }],
            bvh_nodes: if software { 7 } else { 0 },
            bvh_seconds,
            direction: None,
            footprint_distance: Some(tandoor_gpu::FootprintDistance {
                targets: vec![tandoor_gpu::TargetFootprintDistance {
                    mesh: 0,
                    name: "floor".to_owned(),
                    buckets: [0; 6],
                    beyond_band_hits: 0,
                }],
                buckets: [0; 6],
                beyond_band_hits: 0,
            }),
            texture_max_level: 0,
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
        manifest_with(description, mode, structures, bvh_seconds, None, None)
    }

    fn manifest_with(
        description: &BakeDescription,
        mode: TraceMode,
        structures: Option<&StructureSummary>,
        bvh_seconds: f64,
        diagnostics: Option<&DiagnosticsSummary>,
        rows: Option<RowRange>,
    ) -> Manifest {
        let page = description.pages[0].clone();
        let lights = description.lights_for_page(&page).expect("the page lights");
        let scene = test_scene(&["floor"]);
        let raster = raster();
        let audit = audit();
        let stats = radiance();
        let trace = traced(mode == TraceMode::Software, bvh_seconds);
        let footprint =
            footprint_summary(&page, &scene, &raster, &trace, &description.settings, 0.01)
                .expect("the footprint");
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
            footprint: &footprint,
            audit: &audit,
            radiance: &stats,
            radiance_file: "demo.exr",
            direction: None,
            diagnostics,
            rows,
            target_warnings: &[],
        })
        .expect("the manifest is built")
    }

    #[test]
    fn the_manifest_json_records_the_diagnostic_files_and_digest() {
        let folder = std::env::temp_dir().join(format!(
            "tandoor-manifest-diagnostics-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("a clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&folder).expect("create the folder");
        let mask_path = folder.join("page-mask.bin");
        let record_path = folder.join("page-record.bin");
        let requested = crate::DiagnosticOptions {
            mask: Some(mask_path.clone()),
            raster_record: Some(record_path.clone()),
        };
        let summary = crate::diagnostics::write_page_diagnostics(&raster(), Some(&requested))
            .expect("write the diagnostics")
            .expect("the run asked for them");
        let value = serde_json::to_value(manifest_with(
            &description(),
            TraceMode::Hardware,
            None,
            0.0,
            Some(&summary),
            None,
        ))
        .expect("serialise the manifest");
        assert_eq!(value["diagnostics"]["mask"]["file"], "page-mask.bin");
        assert_eq!(
            value["diagnostics"]["mask"]["bytes"],
            std::fs::metadata(&mask_path).expect("the mask").len()
        );
        assert_eq!(
            value["diagnostics"]["mask"]["sha256"],
            tandoor_core::hash::sha256_file(&mask_path).expect("hash the mask")
        );
        assert_eq!(
            value["diagnostics"]["rasterRecord"]["file"],
            "page-record.bin"
        );
        assert_eq!(
            value["diagnostics"]["rasterRecord"]["bytes"],
            std::fs::metadata(&record_path).expect("the record").len()
        );
        assert_eq!(
            value["diagnostics"]["rasterRecord"]["sha256"],
            tandoor_core::hash::sha256_file(&record_path).expect("hash the record")
        );
        assert_eq!(
            value["diagnostics"]["rasterRecordDigest"],
            value["diagnostics"]["rasterRecord"]["sha256"]
        );

        let default =
            serde_json::to_value(manifest(&description(), TraceMode::Hardware, None, 0.0))
                .expect("serialise the default manifest");
        assert!(
            default.get("diagnostics").is_none(),
            "a default manifest must not name a diagnostic file"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn the_collision_guard_sees_the_footprint_distance_file() {
        let page = description().pages[0].clone();
        let folder = std::env::temp_dir().join(format!(
            "tandoor-collision-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("a clock")
                .as_nanos()
        ));
        let planned = plan_output(
            &OutputTarget::Folder(folder),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("plan the output");
        let histogram = std::env::temp_dir().join("page-footprint.txt");
        let paths = planned_output_paths(Some(&planned), Some(histogram.as_path()));
        assert!(
            paths
                .iter()
                .any(|(role, path)| *role == "the footprint distance file" && *path == histogram),
            "the histogram path is missing from {paths:?}"
        );
        let diagnostics = crate::DiagnosticOptions {
            mask: Some(histogram.clone()),
            raster_record: None,
        };
        let error = crate::diagnostics::check_diagnostic_paths(Some(&diagnostics), &paths)
            .expect_err("the mask names the histogram");
        assert!(error.to_string().contains("footprint distance"), "{error}");
    }

    #[test]
    fn the_direction_size_follows_the_output_choice() {
        let spec = DirectionSpec {
            lights: vec!["key".to_owned()],
            weighting: "luminance".to_owned(),
            size: Some(8),
            range_cut: true,
        };
        assert_eq!(
            direction_size(&DirectionOutput::Off, Some(&spec), 32).expect("off"),
            None
        );
        assert_eq!(
            direction_size(&DirectionOutput::Description, Some(&spec), 32).expect("description"),
            Some(8)
        );
        assert_eq!(
            direction_size(&DirectionOutput::Description, None, 32).expect("no spec"),
            None
        );
        assert!(matches!(
            direction_size(&DirectionOutput::Default, None, 32),
            Err(BakeError::NoDirectionSpec)
        ));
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
        assert_eq!(value.settings["glossyBounces"], 8);
        assert_eq!(
            value.settings["specularTransport"],
            description.settings.specular_transport
        );
        assert_eq!(
            value.settings["indirectClamp"], description.settings.indirect_clamp,
            "the manifest keeps the stored description value, not the effective limit"
        );
        assert_eq!(value.settings["indirectClamp"].as_f64(), Some(1.0));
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
                LightRigGroup {
                    name: "daylight".to_owned(),
                    mode: LightMode::DirectIndirect,
                },
            ]
        );
        assert_eq!(rig.light_count, 14);
        assert_eq!(rig.lights.len(), 14);
        assert_eq!(
            rig.lights[0],
            LightRigLight {
                name: "key".to_owned(),
                group: Some("room".to_owned()),
                mode: LightMode::Indirect,
            }
        );
        assert_eq!(
            rig.lights[11],
            LightRigLight {
                name: "sun".to_owned(),
                group: Some("daylight".to_owned()),
                mode: LightMode::DirectIndirect,
            }
        );
        assert_eq!(
            rig.lights[12],
            LightRigLight {
                name: "window_sky".to_owned(),
                group: Some("daylight".to_owned()),
                mode: LightMode::DirectIndirect,
            }
        );
        assert_eq!(
            rig.lights[13],
            LightRigLight {
                name: "spill".to_owned(),
                group: Some("spill".to_owned()),
                mode: LightMode::DirectIndirect,
            }
        );
        assert_eq!(rig.direct_indirect, 3);
        assert_eq!(rig.indirect, 11);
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
        let shares = audit.sizes[0]
            .sub_texel_shares
            .expect("the size's sub-texel shares");
        assert_eq!(shares.count, 5);
        assert_eq!(shares.worst_uv_area, 0.25);
        assert_eq!(shares.worst_uv_area_size, 32);
        assert_eq!(shares.worst_larger_area, 0.75);
        assert_eq!(shares.worst_gap, 0.5);
        assert_eq!(shares.worst_gap_size, 32);
        let total = audit.sub_texel_shares.expect("the page's sub-texel shares");
        assert_eq!(total.count, 5);
        assert_eq!(total.worst_uv_area, 0.25);
        assert_eq!(total.worst_uv_area_size, 32);
        assert_eq!(total.worst_larger_area, 0.75);
        assert_eq!(total.worst_gap, 0.5);
        assert_eq!(total.worst_gap_size, 32);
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
        let scene = test_scene(&["floor"]);
        let summary = footprint_summary(
            &description.pages[0],
            &scene,
            &raster(),
            &traced(false, 0.0),
            &description.settings,
            0.01,
        )
        .expect("the footprint");
        assert_eq!(
            summary.status,
            ReportFootprintStatus::NotChecked,
            "one target leaves the page check unrun"
        );
        assert_eq!(summary.page_check, PageCheck::SingleTarget);
        assert_eq!(summary.targets.len(), 1);
        assert_eq!(summary.targets[0].name, "floor");
        assert_eq!(summary.targets[0].checked_hits, 8);
        assert_eq!(summary.targets[0].status, ReportFootprintStatus::Passed);
        assert_eq!(value.footprint.targets.len(), 1);
        assert_eq!(value.footprint.targets[0].name, "floor");
        assert_eq!(value.footprint.targets[0].mesh, 0);
        assert_eq!(value.footprint.targets[0].status, FootprintStatus::Passed);
        assert_eq!(
            value.footprint.status,
            FootprintStatus::NotChecked,
            "the manifest records the same status"
        );
        assert_eq!(
            value.footprint.page_check,
            tandoor_core::manifest::FootprintPageCheck::SingleTarget
        );
        assert_eq!(value.footprint.checked_hits, 8);
        assert_eq!(value.footprint.outside_chart_hits, 0);
        assert_eq!(value.footprint.outside_chart_share, 0.0);
        assert_eq!(value.footprint.page_covered_share, 0.0);
        assert_eq!(value.footprint.max_outside_chart_share, 0.01);
        assert_eq!(value.footprint.chart_mask_bytes, 256);
        let written_limit = value.settings["maxOutsideChartShare"]
            .as_f64()
            .expect("the written limit");
        assert!((written_limit - 0.01).abs() < 1e-9, "{written_limit}");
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
    fn a_row_band_manifest_marks_the_run_diagnostic() {
        let value = serde_json::to_value(manifest_with(
            &description(),
            TraceMode::Software,
            None,
            0.0,
            None,
            Some(RowRange {
                start: 256,
                end: 512,
            }),
        ))
        .expect("serialise the manifest");
        assert_eq!(
            value["rows"],
            serde_json::json!({
                "start": 256,
                "end": 512,
                "tracedStart": 0,
                "tracedEnd": 4,
                "diagnostic": true
            })
        );
        assert!(
            value["warnings"]
                .as_array()
                .expect("warnings")
                .iter()
                .any(|warning| warning
                    .as_str()
                    .is_some_and(|text| text.contains("diagnostic row-band trace"))),
            "{value}"
        );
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
        let scene = test_scene(&["floor"]);
        let raster = raster();
        let trace = traced(false, 0.0);
        let footprint =
            footprint_summary(&page, &scene, &raster, &trace, &description.settings, 0.01)
                .expect("the footprint");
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
            footprint: &footprint,
            audit: &empty,
            radiance: &stats,
            radiance_file: "demo.exr",
            direction: None,
            diagnostics: None,
            rows: None,
            target_warnings: &[],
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

    #[test]
    fn a_folder_target_plans_the_page_file_and_manifest() {
        let page = description().pages[0].clone();
        let planned = plan_output(
            &OutputTarget::Folder(PathBuf::from("out")),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the folder plan");
        assert_eq!(planned.folder, PathBuf::from("out"));
        assert_eq!(planned.radiance, PathBuf::from("out/demo.exr"));
        assert_eq!(planned.manifest, PathBuf::from("out/demo.manifest.json"));
        assert_eq!(planned.radiance_name, "demo.exr");
    }

    #[test]
    fn a_file_target_keeps_the_requested_name() {
        let page = description().pages[0].clone();
        let planned = plan_output(
            &OutputTarget::File(PathBuf::from("out/room.exr")),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the file plan");
        assert_eq!(planned.folder, PathBuf::from("out"));
        assert_eq!(planned.radiance, PathBuf::from("out/room.exr"));
        assert_eq!(planned.manifest, PathBuf::from("out/room.manifest.json"));
        assert_eq!(planned.radiance_name, "room.exr");
    }

    #[test]
    fn a_file_without_a_folder_plans_the_working_folder() {
        let page = description().pages[0].clone();
        let planned = plan_output(
            &OutputTarget::File(PathBuf::from("room.exr")),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the file plan");
        assert_eq!(planned.folder, PathBuf::from("."));
        assert_eq!(planned.manifest, PathBuf::from("./room.manifest.json"));
    }

    #[test]
    fn existing_outputs_are_refused_without_force() {
        let folder = temp_path("output-refusal");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let page = description().pages[0].clone();
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let radiance = folder.join("demo.exr");
        let manifest = folder.join("demo.manifest.json");
        std::fs::write(&radiance, b"keep the radiance").expect("write the radiance");
        std::fs::write(&manifest, b"keep the manifest").expect("write the manifest");

        let error = ensure_outputs_free(&planned, false).expect_err("existing outputs");
        assert_eq!(
            error.to_string(),
            format!(
                "refusing to overwrite {}, {}; pass --force to replace it",
                radiance.display(),
                manifest.display()
            )
        );
        ensure_outputs_free(&planned, true).expect("force replaces");
        assert_eq!(
            std::fs::read(&radiance).expect("read the radiance"),
            b"keep the radiance"
        );
        assert_eq!(
            std::fs::read(&manifest).expect("read the manifest"),
            b"keep the manifest"
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn an_existing_file_target_is_refused() {
        let folder = temp_path("file-refusal");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let file = folder.join("room.exr");
        std::fs::write(&file, b"keep").expect("write the file");
        let page = description().pages[0].clone();
        let planned = plan_output(
            &OutputTarget::File(file.clone()),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");

        let error = ensure_outputs_free(&planned, false).expect_err("an existing file");
        assert_eq!(
            error.to_string(),
            format!(
                "refusing to overwrite {}; pass --force to replace it",
                file.display()
            )
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    fn leftovers(folder: &Path) -> Vec<String> {
        std::fs::read_dir(folder)
            .expect("read the folder")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("tandoor-tmp"))
            .collect()
    }

    #[test]
    fn the_output_pair_is_written_without_temporaries() {
        let folder = temp_path("pair");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &description().pages[0],
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let manifest = Manifest::new(tandoor_core::VERSION);

        write_outputs(&planned, &manifest, &[[0.5, 0.25, 0.0, 1.0]; 4], 2, 2, None)
            .expect("the pair is written");

        assert!(planned.radiance.is_file(), "the radiance is written");
        assert!(planned.manifest.is_file(), "the manifest is written");
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_failed_manifest_rename_reports_the_written_radiance() {
        let folder = temp_path("partial");
        std::fs::create_dir_all(folder.join("demo.manifest.json")).expect("the manifest directory");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &description().pages[0],
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let manifest = Manifest::new(tandoor_core::VERSION);

        let error = write_outputs(&planned, &manifest, &[[0.0; 4]; 4], 2, 2, None)
            .expect_err("the manifest rename fails");

        assert!(matches!(error, BakeError::OutputPartial { .. }), "{error}");
        assert!(planned.radiance.is_file(), "the radiance survived");
        assert!(
            folder.join("demo.manifest.json").is_dir(),
            "the manifest path was not replaced"
        );
        assert!(
            error.to_string().contains("the radiance file"),
            "the error names what survived: {error}"
        );
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    fn planned_with(folder: &Path, radiance: PathBuf, manifest: PathBuf) -> PlannedOutput {
        PlannedOutput {
            folder: folder.to_path_buf(),
            radiance,
            manifest,
            radiance_name: "demo.exr".to_owned(),
            direction: None,
            direction_name: None,
        }
    }

    fn planned_with_direction(
        folder: &Path,
        radiance: PathBuf,
        manifest: PathBuf,
        direction: PathBuf,
    ) -> PlannedOutput {
        PlannedOutput {
            folder: folder.to_path_buf(),
            radiance,
            manifest,
            radiance_name: "demo.exr".to_owned(),
            direction: Some(direction),
            direction_name: Some("demo-direction.exr".to_owned()),
        }
    }

    #[test]
    fn a_radiance_write_failure_leaves_no_temporaries() {
        let folder = temp_path("radiance-write-fail");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let blocker = folder.join("blocker");
        std::fs::write(&blocker, b"file").expect("write the blocker");
        let planned = planned_with(
            &folder,
            blocker.join("demo.exr"),
            folder.join("demo.manifest.json"),
        );
        let manifest = Manifest::new(tandoor_core::VERSION);

        let error = write_outputs(&planned, &manifest, &[[0.0; 4]; 4], 2, 2, None)
            .expect_err("the radiance write fails");

        assert!(matches!(error, BakeError::Exr { .. }), "{error}");
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_manifest_write_failure_leaves_no_temporaries() {
        let folder = temp_path("manifest-write-fail");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let blocker = folder.join("blocker");
        std::fs::write(&blocker, b"file").expect("write the blocker");
        let planned = planned_with(
            &folder,
            folder.join("demo.exr"),
            blocker.join("demo.manifest.json"),
        );
        let manifest = Manifest::new(tandoor_core::VERSION);

        let error = write_outputs(&planned, &manifest, &[[0.0; 4]; 4], 2, 2, None)
            .expect_err("the manifest write fails");

        assert!(matches!(error, BakeError::Write { .. }), "{error}");
        assert!(
            !planned.radiance.exists(),
            "no radiance file is left behind"
        );
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_radiance_rename_failure_leaves_no_temporaries() {
        let folder = temp_path("radiance-rename-fail");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &description().pages[0],
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        std::fs::create_dir_all(&planned.radiance).expect("a directory at the radiance path");
        let manifest = Manifest::new(tandoor_core::VERSION);

        let error = write_outputs(&planned, &manifest, &[[0.0; 4]; 4], 2, 2, None)
            .expect_err("the radiance rename fails");

        assert!(matches!(error, BakeError::Write { .. }), "{error}");
        assert!(planned.radiance.is_dir(), "the blocking directory stays");
        assert!(!planned.manifest.exists(), "no manifest is written");
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_manifest_rename_replaces_an_existing_file() {
        let folder = temp_path("manifest-replace");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &description().pages[0],
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        std::fs::write(&planned.manifest, b"old").expect("write the old manifest");
        let manifest = Manifest::new(tandoor_core::VERSION);

        write_outputs(&planned, &manifest, &[[0.0; 4]; 4], 2, 2, None)
            .expect("the pair is written over the old manifest");

        let text = std::fs::read_to_string(&planned.manifest).expect("read the manifest");
        assert!(text.contains("\"format\""), "the manifest was replaced");
        assert!(!text.contains("old"), "the old manifest is gone");
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_cleanup_failure_is_named() {
        let folder = temp_path("cleanup-fail");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let blocked = folder.join("blocked");
        std::fs::create_dir_all(&blocked).expect("a directory at the temporary path");

        let mut problems = Vec::new();
        remove_temporary(&blocked, &mut problems);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("could not remove the temporary"),
            "{problems:?}"
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_cleanup_failure_keeps_the_original_error() {
        let error = with_cleanup(BakeError::ZeroSamples, vec!["cleanup detail".to_owned()]);

        assert!(matches!(error, BakeError::OutputCleanup { .. }), "{error}");
        assert!(
            error
                .to_string()
                .contains("the sample count must be above 0"),
            "{error}"
        );
        assert!(error.to_string().contains("cleanup detail"), "{error}");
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
    #[test]
    fn a_folder_target_plans_the_direction_name() {
        let page = description().pages[0].clone();
        let planned = plan_output(
            &OutputTarget::Folder(PathBuf::from("out")),
            &page,
            Some(16),
            &DirectionOutput::Description,
        )
        .expect("the folder plan");
        assert_eq!(
            planned.direction,
            Some(PathBuf::from("out/demo-direction.exr"))
        );
        assert_eq!(
            planned.direction_name.as_deref(),
            Some("demo-direction.exr")
        );
    }

    #[test]
    fn a_file_target_plans_the_direction_beside_it() {
        let page = description().pages[0].clone();
        let planned = plan_output(
            &OutputTarget::File(PathBuf::from("out/room.exr")),
            &page,
            Some(16),
            &DirectionOutput::Description,
        )
        .expect("the file plan");
        assert_eq!(
            planned.direction,
            Some(PathBuf::from("out/room-direction.exr"))
        );
    }

    #[test]
    fn a_named_direction_path_is_kept() {
        let page = description().pages[0].clone();
        let planned = plan_output(
            &OutputTarget::Folder(PathBuf::from("out")),
            &page,
            Some(16),
            &DirectionOutput::File(PathBuf::from("out/custom.exr")),
        )
        .expect("the named plan");
        assert_eq!(planned.direction, Some(PathBuf::from("out/custom.exr")));
        assert_eq!(planned.direction_name.as_deref(), Some("custom.exr"));
    }

    #[test]
    fn a_bake_without_a_direction_plans_no_direction_file() {
        let page = description().pages[0].clone();
        let planned = plan_output(
            &OutputTarget::Folder(PathBuf::from("out")),
            &page,
            None,
            &DirectionOutput::Description,
        )
        .expect("the plan");
        assert!(planned.direction.is_none());
        assert!(planned.direction_name.is_none());
    }

    #[test]
    fn an_existing_direction_file_is_refused() {
        let folder = temp_path("direction-refusal");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let page = description().pages[0].clone();
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &page,
            Some(16),
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let direction = planned.direction.clone().expect("a direction path");
        std::fs::write(&direction, b"keep").expect("write the direction");

        let error = ensure_outputs_free(&planned, false).expect_err("an existing direction");
        assert!(error.to_string().contains("demo-direction.exr"), "{error}");
        assert_eq!(
            std::fs::read(&direction).expect("read the direction"),
            b"keep"
        );

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_direction_file_is_written_with_the_pair() {
        let folder = temp_path("direction-pair");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &description().pages[0],
            Some(2),
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let direction_path = planned.direction.clone().expect("a direction path");
        let manifest = Manifest::new(tandoor_core::VERSION);
        let direction = [[0.0_f32, 1.0, 0.0, 0.0]; 4];

        write_outputs(
            &planned,
            &manifest,
            &[[0.5, 0.25, 0.0, 1.0]; 4],
            2,
            2,
            Some((&direction, 2, 2)),
        )
        .expect("the set is written");

        assert!(planned.radiance.is_file());
        assert!(direction_path.is_file());
        assert!(planned.manifest.is_file());
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_direction_write_failure_leaves_no_temporaries() {
        let folder = temp_path("direction-write-fail");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let blocker = folder.join("blocker");
        std::fs::write(&blocker, b"file").expect("write the blocker");
        let planned = planned_with_direction(
            &folder,
            folder.join("demo.exr"),
            folder.join("demo.manifest.json"),
            blocker.join("demo-direction.exr"),
        );
        let manifest = Manifest::new(tandoor_core::VERSION);
        let direction = [[0.0_f32, 1.0, 0.0, 0.0]; 4];

        let error = write_outputs(
            &planned,
            &manifest,
            &[[0.0; 4]; 4],
            2,
            2,
            Some((&direction, 2, 2)),
        )
        .expect_err("the direction write fails");

        assert!(matches!(error, BakeError::Exr { .. }), "{error}");
        assert!(!planned.radiance.exists(), "no radiance is left behind");
        assert!(!planned.manifest.exists());
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_direction_rename_failure_reports_the_radiance() {
        let folder = temp_path("direction-rename-fail");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &description().pages[0],
            Some(2),
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let direction_path = planned.direction.clone().expect("a direction path");
        std::fs::create_dir_all(&direction_path).expect("a directory at the direction path");
        let manifest = Manifest::new(tandoor_core::VERSION);
        let direction = [[0.0_f32, 1.0, 0.0, 0.0]; 4];

        let error = write_outputs(
            &planned,
            &manifest,
            &[[0.0; 4]; 4],
            2,
            2,
            Some((&direction, 2, 2)),
        )
        .expect_err("the direction rename fails");

        assert!(matches!(error, BakeError::OutputPartial { .. }), "{error}");
        assert!(planned.radiance.is_file(), "the radiance survived");
        assert!(!planned.manifest.exists(), "no manifest is written");
        assert!(
            error.to_string().contains("the direction file"),
            "the error names the direction: {error}"
        );
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_manifest_rename_failure_reports_the_radiance_and_direction() {
        let folder = temp_path("direction-manifest-fail");
        std::fs::create_dir_all(&folder).expect("the temp folder");
        let planned = plan_output(
            &OutputTarget::Folder(folder.clone()),
            &description().pages[0],
            Some(2),
            &DirectionOutput::Description,
        )
        .expect("the plan");
        let direction_path = planned.direction.clone().expect("a direction path");
        std::fs::create_dir_all(&planned.manifest).expect("a directory at the manifest path");
        let manifest = Manifest::new(tandoor_core::VERSION);
        let direction = [[0.0_f32, 1.0, 0.0, 0.0]; 4];

        let error = write_outputs(
            &planned,
            &manifest,
            &[[0.0; 4]; 4],
            2,
            2,
            Some((&direction, 2, 2)),
        )
        .expect_err("the manifest rename fails");

        assert!(matches!(error, BakeError::OutputPartial { .. }), "{error}");
        assert!(planned.radiance.is_file(), "the radiance survived");
        assert!(direction_path.is_file(), "the direction survived");
        let message = error.to_string();
        assert!(message.contains("the radiance file"), "{message}");
        assert!(message.contains("the direction file"), "{message}");
        assert!(leftovers(&folder).is_empty(), "{:?}", leftovers(&folder));

        let _ = std::fs::remove_dir_all(&folder);
    }
    #[test]
    fn the_manifest_records_the_page_texture_filter() {
        let mut description = description();
        let default_manifest = manifest(&description, TraceMode::Software, None, 0.0);
        let page = default_manifest.page.as_ref().expect("page record");
        assert_eq!(
            page.filter,
            tandoor_core::texture::TextureFilter::Level0EncodedBilinear
        );
        assert_eq!(page.texture_max_level, 0);
        assert_eq!(
            default_manifest.settings["textureFilter"],
            "level0_encoded_bilinear"
        );
        description.pages[0].filter = tandoor_core::texture::TextureFilter::Anisotropic;
        let anisotropic = manifest(&description, TraceMode::Software, None, 0.0);
        assert_eq!(
            anisotropic.page.as_ref().expect("page record").filter,
            tandoor_core::texture::TextureFilter::Anisotropic
        );
        assert_eq!(anisotropic.settings["textureFilter"], "anisotropic");
    }
}
