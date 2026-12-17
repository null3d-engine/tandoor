//! The closed-box bounce series as a public analytic test.
//!
//! A 2 m interior cube with a Principled base colour of 0.5 and specular
//! factor zero, so every bounce is purely diffuse, and a 100 W point lamp at
//! its centre, in an
//! indirect-only group. The stored value is the **incident irradiance divided
//! by pi** at the floor centre: the radiance a white Lambertian floor would
//! leave. It does not include the floor's own albedo,
//! which the engine applies, and it excludes the lamp's direct light. Each
//! check traces one texel beside the floor centre on a 16 x 16 page, so its
//! small footprint average equals the centre value the series states.
//!
//! Derivation of the expected values:
//!
//! - The pure-diffuse box (specular factor zero) is the truncated diffuse
//!   transport series. Its first term is the exact transport integral over the
//!   five hit faces:
//!   `E1 = (rho / pi) * integral L_d(Q) * cos_probe * cos_hit / r_QP^2 dA`,
//!   with `L_d(Q) = P cos_lamp(Q) / (4 pi^2 r_Q^2)`. A 1200 x 1200 midpoint
//!   quadrature on each face gives 0.748024.
//! - Later terms apply the same diffuse transport operator. The public CPU
//!   reference `scripts/closed_box_reference.py` (cosine-weighted paths,
//!   1,000,000 paths, seed 12345, 9 bounces) gives the cumulative means
//!   0.747723, 1.091774, 1.259815 and 1.421037 at 1, 2, 3 and 8 bounces at
//!   the full diffuse albedo 0.5. `DIFFUSE_REFERENCE` holds those values.
//! - The neutral-specular box applies the exact Cycles Principled closure at
//!   each hit: the dielectric GGX lobe with its exact Fresnel, height-
//!   correlated masking-shadowing term and GGX energy-compensation tables,
//!   layered over the remaining diffuse weight. Every vertex keeps both its
//!   diffuse and its specular next-event light, and the path chooses a closure
//!   by the Cycles sample weights and samples the chosen lobe. The same script
//!   gives the first-bounce quadrature 0.754879 and the cumulative means
//!   0.755339, 1.108670, 1.284752 and 1.460558 at 1, 2, 3 and 8 bounces.
//!   `SPECULAR_EXPECTED` holds those values rounded to four decimals. The
//!   path tracer and the kernel sample the same closures, so the box level
//!   keeps the 1.5 per cent tolerance for Monte Carlo and device rounding.
//!
//! The estimator's standard error is about 0.2 per cent at 65,536 samples
//! (one sigma), so the tolerance is 0.5 per cent: about 2.5 sigma, which
//! leaves room for device rounding across the two intersection paths. One
//! extra or missing bounce changes the value by 6 per cent or more at three
//! bounces, so the test still catches a bounce-semantics difference.

use std::collections::BTreeMap;

use tandoor_core::bake::{
    BakeDescription, Light, LightGroup, LightKind, LightMode, Page, SCHEMA_VERSION, SceneRef,
    Settings,
};
use tandoor_core::raster::{Rasterised, rasterise};
use tandoor_core::scene::{AlphaMode, Material, Mesh, Scene};
use tandoor_gpu::{
    TraceInputs, UploadedScene, open_device, skip_without_adapter, trace_page,
    trace_page_with_batch, trace_page_with_batch_unfinalized, upload_scene,
};

/// Half the interior side, in metres: the cube spans -1 to 1 on every axis.
const HALF: f32 = 1.0;
/// The diffuse albedo of every face.
const ALBEDO: f32 = 0.5;
/// The lamp's radiant power, in watts.
const WATTS: f32 = 100.0;
/// The samples for each box probe.
///
/// GitHub's hosted macOS runner exposes an Apple Paravirtual device whose long
/// Metal command buffers are unreliable
/// (https://github.com/actions/runner-images/issues/14836). The light-tree
/// sampling made a 65,536-sample dispatch run too long for that device, so the
/// closed-box series traces its total in smaller batches at [`TRACE_BATCH`].
/// The per-path stream depends only on the global sample index and the sums
/// accumulate in path order, so the batched estimate is bit for bit the single
/// dispatch's; the batch-boundary test checks that identity. The 0.005
/// bounce-series tolerance is about 2.5 standard errors at this total, against
/// about 5 at four times as many. Production pages stay single-dispatch at
/// their own sample counts, and the tiny-batch tests keep the batching
/// mechanics covered.
const SAMPLES: u32 = 65_536;
/// The sample batch for the closed-box bounce and reflectance series.
///
/// Shorter commands finish inside the hosted runner's Metal limit, and the
/// batch boundary leaves the estimate unchanged because each path's stream is
/// keyed by its global sample index and the sums accumulate in path order.
const TRACE_BATCH: u32 = 4_096;
/// About 2.5 standard errors of the 65,536-sample estimate, and far below the
/// 6 per cent that one extra or missing bounce changes at three bounces.
const TOLERANCE: f32 = 0.005;
/// The diffuse bounce count and the CPU reference's value for each.
const EXPECTED: [(u32, f32); 4] = [(1, 0.7477), (2, 1.0918), (3, 1.2598), (8, 1.4210)];

/// The page side for the floor probe. A 16 x 16 chart maps the floor; the
/// traced texel sits one cell off the diagonal beside the floor centre, so its
/// footprint is small and does not cross the triangle boundary. The footprint
/// average is then the floor-centre value the analytic series states.
const PROBE_SIDE: u32 = 16;
/// The probe texel's row and column (u > v, inside one floor triangle).
const PROBE_ROW: u32 = 7;
const PROBE_COLUMN: u32 = 8;
/// The page texel of the probe.
const PROBE_PAGE: u32 = PROBE_ROW * PROBE_SIDE + PROBE_COLUMN;

/// The same series at the neutral specular factor under the bake pass's own
/// semantics.
///
/// The DIFFUSE-indirect pass stores the incident light with the bounce
/// surface's exact Cycles Principled closure: the dielectric GGX lobe with
/// its exact Fresnel, height-correlated masking-shadowing and GGX energy-
/// compensation tables, layered over the diffuse weight that remains after
/// the specular layer's estimated albedo. Every vertex keeps both its diffuse
/// and its specular next-event light, and the path chooses and samples the
/// closures by the Cycles weights. `scripts/closed_box_reference.py` mirrors
/// that closure and gives the first-bounce quadrature 0.754879 and the
/// cumulative means 0.755339, 1.108670, 1.284752 and 1.460558 at 1, 2, 3 and
/// 8 bounces. The diffuse-only series remains the tracer's product-contract
/// check.
///
/// This is a transport and parity check of the bounce series at the pass's
/// own per-bounce closure. The closure's directional reflectance, Fresnel and
/// layer weights are tested against the Cycles tables and formulas by the core
/// closure regressions.
const SPECULAR_EXPECTED: [(u32, f32); 4] = [(1, 0.7553), (2, 1.1087), (3, 1.2848), (8, 1.4606)];

/// One inward-facing quad as four positions, four normals and two triangles.
fn quad(corners: [[f32; 3]; 4], normal: [f32; 3]) -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u32>) {
    (corners.to_vec(), vec![normal; 4], vec![0, 1, 2, 0, 2, 3])
}

/// The closed box: a floor target at y = -1 and five blocker faces, all
/// inward-facing.
fn box_scene() -> Scene {
    box_scene_with(0.0)
}

/// The closed box at one specular factor.
fn box_scene_with(specular_factor: f32) -> Scene {
    box_scene_full([ALBEDO; 3], 0.0, specular_factor)
}

/// A box surface material at one base colour, metalness and specular factor.
fn box_material(name: &str, base_color: [f32; 3], metallic: f32, specular_factor: f32) -> Material {
    Material {
        name: name.to_owned(),
        base_color,
        base_color_alpha: 1.0,
        metallic,
        roughness: 1.0,
        emissive: [0.0; 3],
        alpha_mode: AlphaMode::Opaque,
        alpha_cutoff: 0.5,
        base_color_texture: None,
        metallic_roughness_texture: None,
        specular_factor,
        ior: 1.5,

        ..Material::default()
    }
}

/// The closed box at one base colour, metalness and specular factor.
fn box_scene_full(base_color: [f32; 3], metallic: f32, specular_factor: f32) -> Scene {
    let material = box_material("wall", base_color, metallic, specular_factor);
    box_scene_materials(material.clone(), material)
}

/// The closed box with a separate material on the target floor.
fn box_scene_materials(floor: Material, wall: Material) -> Scene {
    let a = HALF;
    let (floor_positions, floor_normals, floor_indices) = quad(
        [[-a, -a, -a], [-a, -a, a], [a, -a, a], [a, -a, -a]],
        [0.0, 1.0, 0.0],
    );
    let floor_light_uvs = vec![[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];

    let faces = [
        quad(
            [[-a, a, -a], [a, a, -a], [a, a, a], [-a, a, a]],
            [0.0, -1.0, 0.0],
        ),
        quad(
            [[-a, -a, -a], [a, -a, -a], [a, a, -a], [-a, a, -a]],
            [0.0, 0.0, 1.0],
        ),
        quad(
            [[a, -a, a], [-a, -a, a], [-a, a, a], [a, a, a]],
            [0.0, 0.0, -1.0],
        ),
        quad(
            [[-a, -a, a], [-a, -a, -a], [-a, a, -a], [-a, a, a]],
            [1.0, 0.0, 0.0],
        ),
        quad(
            [[a, -a, -a], [a, -a, a], [a, a, a], [a, a, -a]],
            [-1.0, 0.0, 0.0],
        ),
    ];
    let mut box_positions = Vec::with_capacity(20);
    let mut box_normals = Vec::with_capacity(20);
    let mut box_indices = Vec::with_capacity(30);
    for (positions, normals, indices) in faces {
        let base = box_positions.len() as u32;
        box_positions.extend(positions);
        box_normals.extend(normals);
        box_indices.extend(indices.iter().map(|index| base + index));
    }

    Scene {
        meshes: vec![
            Mesh {
                name: "floor".to_owned(),
                positions: floor_positions,
                normals: floor_normals,
                light_uvs: floor_light_uvs,
                material_uvs: Vec::new(),
                indices: floor_indices,
                material: 0,
                target: true,
                blocker: false,
                casts_shadow: true,
                group: 0,
            },
            Mesh {
                name: "box".to_owned(),
                positions: box_positions,
                normals: box_normals,
                light_uvs: Vec::new(),
                material_uvs: Vec::new(),
                indices: box_indices,
                material: 1,
                target: false,
                blocker: true,
                casts_shadow: true,
                group: 1,
            },
        ],
        materials: vec![floor, wall],
        images: Vec::new(),
        triangle_count: 12,
    }
}

/// The box's bake description at one diffuse bounce count.
fn box_bake(bounces: u32) -> BakeDescription {
    BakeDescription {
        schema_version: SCHEMA_VERSION,
        scene: SceneRef {
            file: "box.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: vec![Page {
            name: "box".to_owned(),
            width: PROBE_SIDE,
            height: PROBE_SIDE,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: BTreeMap::new(),
            targets: vec!["floor".to_owned()],
            blockers: vec!["box".to_owned()],
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        }],
        lights: vec![Light {
            name: "lamp".to_owned(),
            kind: LightKind::Point,
            group: Some("room".to_owned()),
            mode: Some(LightMode::Indirect),
            position: Some([0.0, 0.0, 0.0]),
            target: None,
            direction: None,
            color: [1.0; 3],
            watts: WATTS,
            radius: 0.0,
            spot_size_deg: None,
            spot_blend: None,
            range: None,
            cast_shadows: true,
            area: None,
        }],
        groups: vec![LightGroup {
            name: "room".to_owned(),
            mode: LightMode::Indirect,
        }],
        direction: None,
        settings: Settings {
            samples: SAMPLES,
            bounces,
            diffuse_bounces: bounces,
            glossy_bounces: bounces,
            specular_transport: true,
            indirect_clamp: 0.0,
            seed: 0,
            gain: 1.0,
            denoise: false,
            max_outside_chart_share: 0.01,
            ..Settings::default()
        },
        sources: BTreeMap::new(),

        materials: BTreeMap::new(),
    }
}

/// Rasterise the floor chart and keep only the floor-centre probe texel.
fn box_raster(scene: &Scene, bake: &BakeDescription) -> Rasterised {
    let mut raster = rasterise(scene, &bake.pages[0]).expect("raster");
    raster.texels.retain(|texel| texel.page == PROBE_PAGE);
    assert_eq!(
        raster.texels.len(),
        1,
        "the probe texel must be a valid floor chart texel"
    );
    raster
}

#[test]
fn the_closed_box_follows_the_truncated_bounce_series() {
    let scene = box_scene();
    let base = box_bake(1);
    let raster = box_raster(&scene, &base);
    assert_eq!(raster.texels.len(), 1, "the floor probe must be one texel");
    assert_eq!(raster.texels[0].page, PROBE_PAGE);

    // The software hierarchy path needs no ray queries, so it runs on any
    // adapter; only a machine with no adapter at all skips the series.
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the closed-box bounce series");
        return;
    };
    assert_series(
        &device, &queue, &scene, &raster, true, None, &EXPECTED, TOLERANCE,
    );

    // The hardware path needs ray queries. A runner without them still checks
    // the software path above.
    match open_device(true) {
        Ok((_adapter, device, queue)) => {
            let uploaded = upload_scene(&device, &queue, &scene).expect("structures");
            assert_series(
                &device,
                &queue,
                &scene,
                &raster,
                false,
                Some(&uploaded),
                &EXPECTED,
                TOLERANCE,
            );
        }
        Err(error) => {
            eprintln!("skipping the hardware ray-query half of the closed-box series: {error}");
        }
    }
}

#[test]
fn the_specular_closed_box_follows_the_total_reflectance_series() {
    // The reference path tracer mirrors the exact closure, its layer weights
    // and its closure sampling, keeping both the diffuse and specular
    // next-event light at every vertex after a specular continuation. The box
    // level keeps the 1.5 per cent tolerance for Monte Carlo and device
    // rounding.
    const TOLERANCE: f32 = 0.015;
    let scene = box_scene_with(1.0);
    let base = box_bake(1);
    let raster = box_raster(&scene, &base);
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the specular closed-box series");
        return;
    };
    assert_series(
        &device,
        &queue,
        &scene,
        &raster,
        true,
        None,
        &SPECULAR_EXPECTED,
        TOLERANCE,
    );
    match open_device(true) {
        Ok((_adapter, device, queue)) => {
            let uploaded = upload_scene(&device, &queue, &scene).expect("structures");
            assert_series(
                &device,
                &queue,
                &scene,
                &raster,
                false,
                Some(&uploaded),
                &SPECULAR_EXPECTED,
                TOLERANCE,
            );
        }
        Err(error) => {
            eprintln!("skipping the hardware half of the specular closed-box series: {error}");
        }
    }
}

/// The CPU reference's cumulative means at 1, 2, 3 and 8 diffuse bounces,
/// quoted to six figures. The switch test compares against these directly.
const DIFFUSE_REFERENCE: [(u32, f32); 4] = [
    (1, 0.747_723),
    (2, 1.091_774),
    (3, 1.259_815),
    (8, 1.421_037),
];

/// The diffuse-only switch removes the specular lobe completely.
///
/// With the switch off there is no specular share to subtract, so the bounce
/// surface keeps the full diffuse albedo 0.5. Neither the direct light's
/// specular reflection nor the specular continuation may enter, so the stored
/// value must match the diffuse-only series that
/// `scripts/closed_box_reference.py` gives at that albedo (quadrature
/// 0.748024). The same input traced twice must give the same value bit for
/// bit.
#[test]
fn the_diffuse_only_switch_returns_the_diffuse_series() {
    let scene = box_scene_with(1.0);
    let mut bake = box_bake(1);
    bake.settings.specular_transport = false;
    let raster = box_raster(&scene, &bake);
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the diffuse-only closed box");
        return;
    };

    let mut first_value = None;
    for &(bounces, expected) in &DIFFUSE_REFERENCE {
        bake.settings.bounces = bounces;
        bake.settings.diffuse_bounces = bounces;
        bake.settings.glossy_bounces = bounces;
        let lights = bake
            .lights_for_page(&bake.pages[0])
            .expect("the page's lights");
        let inputs = TraceInputs {
            uploaded: None,
            scene: &scene,
            raster: &raster,
            bake: &bake,
            page_name: "box",
            lights: &lights,
            direction: None,
            footprint_distance: false,
            rows: None,
        };
        let report =
            trace_page(&device, &queue, &inputs, SAMPLES, true, |_, _| true).expect("trace");
        let value = report.radiance[PROBE_PAGE as usize][0];
        assert!(value.is_finite(), "bounces {bounces}: {value}");
        let relative = (value - expected).abs() / expected;
        assert!(
            relative <= TOLERANCE,
            "bounces {bounces} in diffuse-only mode: {value:.6} against {expected:.6} ({:.3}%)",
            relative * 100.0
        );
        if bounces == 1 {
            let again = trace_page(&device, &queue, &inputs, SAMPLES, true, |_, _| true)
                .expect("trace again");
            assert_eq!(
                report.radiance[PROBE_PAGE as usize], again.radiance[PROBE_PAGE as usize],
                "the same diffuse-only input must repeat bit for bit"
            );
            first_value = Some(value);
        }
    }
    assert!(first_value.is_some(), "the one-bounce term ran");
}

/// The one-specular series at the neutral specular factor: the exact closure's
/// diffuse and specular next-event light at each hit, with no specular
/// continuation. `scripts/closed_box_reference.py` mirrors that estimator and
/// gives the cumulative means below.
const ONE_SPECULAR_EXPECTED: [(u32, f32); 4] = [
    (1, 0.754_602),
    (2, 1.095_795),
    (3, 1.258_974),
    (8, 1.409_424),
];

#[test]
fn the_one_specular_default_follows_its_series() {
    let scene = box_scene_with(1.0);
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the one-specular closed box");
        return;
    };
    for &(bounces, expected) in &ONE_SPECULAR_EXPECTED {
        let mut bake = box_bake(bounces);
        bake.settings.glossy_bounces = 0;
        assert!(
            bake.settings.specular_transport,
            "the default carries the one reflection"
        );
        let raster = box_raster(&scene, &bake);
        let lights = bake
            .lights_for_page(&bake.pages[0])
            .expect("the page's lights");
        let inputs = TraceInputs {
            uploaded: None,
            scene: &scene,
            raster: &raster,
            bake: &bake,
            page_name: "box",
            lights: &lights,
            direction: None,
            footprint_distance: false,
            rows: None,
        };
        let report =
            trace_page(&device, &queue, &inputs, SAMPLES, true, |_, _| true).expect("trace");
        let value = report.radiance[PROBE_PAGE as usize][0];
        let relative = (value - expected).abs() / expected;
        assert!(
            relative <= TOLERANCE,
            "bounces {bounces} in one-specular mode: {value:.6} against {expected:.6} ({:.3}%)",
            relative * 100.0
        );
        if bounces == 1 {
            let again = trace_page(&device, &queue, &inputs, SAMPLES, true, |_, _| true)
                .expect("trace again");
            assert_eq!(
                report.radiance[PROBE_PAGE as usize], again.radiance[PROBE_PAGE as usize],
                "the same one-specular input must repeat bit for bit"
            );
        }
    }
}

/// Trace the box's floor probe on the software path.
fn trace_box_value(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &Scene,
    raster: &Rasterised,
    bake: &BakeDescription,
    samples: u32,
) -> [f32; 4] {
    let lights = bake
        .lights_for_page(&bake.pages[0])
        .expect("the page's lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene,
        raster,
        bake,
        page_name: "box",
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    trace_page(device, queue, &inputs, samples, true, |_, _| true)
        .expect("trace")
        .radiance[PROBE_PAGE as usize]
}

/// The primary presence: a full metal stores zero, a partial metal stores E/pi.
#[test]
fn the_primary_presence_zeroes_a_full_metal_and_keeps_a_partial_metal() {
    let bake = box_bake(1);
    let raster = box_raster(&box_scene_full([ALBEDO; 3], 0.0, 1.0), &bake);
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the metal primary presence");
        return;
    };
    let samples = 65_536;

    // A full metal has no diffuse closure, so its texel stores zero.
    for base in [[ALBEDO; 3], [0.8, 0.5, 0.3]] {
        let scene = box_scene_full(base, 1.0, 1.0);
        let value = trace_box_value(&device, &queue, &scene, &raster, &bake, samples);
        assert_eq!(
            value,
            [0.0, 0.0, 0.0, 1.0],
            "a full metal stores zero: {value:?}"
        );
    }

    // A partial metal stores the incident field: the primary's own closure
    // does not enter the stored value, so a half-metal floor reads the same as
    // a dielectric one.
    let dielectric = box_scene_materials(
        box_material("floor", [ALBEDO; 3], 0.0, 1.0),
        box_material("wall", [ALBEDO; 3], 0.0, 1.0),
    );
    let half_metal = box_scene_materials(
        box_material("floor", [ALBEDO; 3], 0.5, 1.0),
        box_material("wall", [ALBEDO; 3], 0.0, 1.0),
    );
    let field = trace_box_value(&device, &queue, &dielectric, &raster, &bake, samples);
    let partial = trace_box_value(&device, &queue, &half_metal, &raster, &bake, samples);
    assert!(field[0] > 0.0, "the dielectric field is lit: {field:?}");
    assert_eq!(partial, field, "a partial metal stores E/pi");
}

/// A sample batch boundary leaves the estimate unchanged.
///
/// The per-path stream is a function of the global sample index, so a page
/// traced in batches covers the same paths as one dispatch, and the per-kind
/// sums accumulate in global path order, so the additions and their grouping
/// are identical. The result is bit for bit the single dispatch's.
#[test]
fn a_sample_batch_boundary_leaves_the_estimate_unchanged() {
    let scene = box_scene();
    let bake = box_bake(2);
    let raster = box_raster(&scene, &bake);
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the sample batch boundary");
        return;
    };
    let lights = bake
        .lights_for_page(&bake.pages[0])
        .expect("the page's lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: "box",
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let trace = |samples: u32, batch: u32| {
        trace_page_with_batch(&device, &queue, &inputs, samples, true, batch, |_, _| true)
            .expect("trace")
            .radiance[PROBE_PAGE as usize]
    };
    // A total equal to one batch, a zero remainder, a one-sample remainder,
    // many batches and a one-sample batch all reproduce the single dispatch
    // bit for bit.
    for (samples, batch) in [
        (16, 16),
        (16, 8),
        (64, 16),
        (65, 16),
        (100, 7),
        (8, 1),
        (64, 64),
    ] {
        let single = trace(samples, samples);
        let batched = trace(samples, batch);
        assert_eq!(
            single, batched,
            "samples {samples} in batches of {batch} changed the estimate"
        );
        assert_eq!(batched[3], 1.0, "the stored weight must be one");
    }
}

/// A full-metal target at eight glossy bounces stays finite and stores zero.
///
/// A non-finite indirect estimate at a full-metal primary is multiplied by the
/// zero presence and becomes NaN. The visible-normal sampling and the
/// multiple-scatter mixture bound each bounce's weight, so the estimate stays
/// inside the f32 range.
#[test]
fn a_full_metal_box_at_eight_glossy_bounces_stays_finite() {
    let mut scene = box_scene_full([1.0; 3], 1.0, 1.0);
    for material in &mut scene.materials {
        material.roughness = 0.3;
    }
    let bake = box_bake(8);
    let raster = box_raster(&scene, &bake);
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the metal finite run");
        return;
    };
    let lights = bake
        .lights_for_page(&bake.pages[0])
        .expect("the page's lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: "box",
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let report = trace_page(&device, &queue, &inputs, SAMPLES, true, |_, _| true).expect("trace");
    let value = report.radiance[PROBE_PAGE as usize];
    assert!(
        value[..3].iter().all(|channel| channel.is_finite()),
        "the metal estimate is not finite: {value:?}"
    );
    assert_eq!(
        value[..3],
        [0.0, 0.0, 0.0],
        "a full metal primary stores zero"
    );
}

/// A missing final write names every texel it left unwritten.
///
/// The batched write stores its coverage as an alpha of one with the radiance.
/// Leaving the write out must fail the trace and name the texel, so the check
/// proves the write ran rather than trusting a counter.
#[test]
fn a_missing_final_write_is_a_named_error() {
    let scene = box_scene();
    let bake = box_bake(2);
    let raster = box_raster(&scene, &bake);
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the missing finalize test");
        return;
    };
    let lights = bake
        .lights_for_page(&bake.pages[0])
        .expect("the page's lights");
    let inputs = TraceInputs {
        uploaded: None,
        scene: &scene,
        raster: &raster,
        bake: &bake,
        page_name: "box",
        lights: &lights,
        direction: None,
        footprint_distance: false,
        rows: None,
    };
    let error =
        trace_page_with_batch_unfinalized(&device, &queue, &inputs, 64, true, 16, true, |_, _| {
            true
        })
        .expect_err("a missing final write must fail");
    let message = error.to_string();
    assert!(
        message.contains("the final write did not reach 1 of 1 shaded texel(s) on page box"),
        "{message}"
    );
    assert!(
        message.contains(&format!(
            "texel {PROBE_PAGE} (row {PROBE_ROW}, column {PROBE_COLUMN})"
        )),
        "{message}"
    );
    assert!(
        message.contains("the first holds [0.0, 0.0, 0.0, 0.0]"),
        "{message}"
    );
}

/// The continuation depth changes the result and then saturates.
///
/// A black dielectric keeps only the specular lobe, so every path continuation
/// is a specular reflection. One continuation adds the specular light that the
/// first hit reflects toward another surface; the energy past that depth is
/// below the estimate's noise, as the lobe's reflectance is small.
#[test]
fn the_glossy_continuation_stops_at_its_depth() {
    let scene = box_scene_full([0.0; 3], 0.0, 1.0);
    let base = box_bake(8);
    let raster = box_raster(&scene, &base);
    let Ok((_adapter, device, queue)) = open_device(false) else {
        skip_without_adapter("no GPU adapter for the glossy continuation depth");
        return;
    };

    let value = |glossy: u32| {
        let mut bake = box_bake(8);
        bake.settings.glossy_bounces = glossy;
        trace_box_value(&device, &queue, &scene, &raster, &bake, SAMPLES)[0]
    };

    let none = value(0);
    let one = value(1);
    let many = value(8);
    assert!(
        one > none * 1.005,
        "one continuation must add energy: {one:.6} against {none:.6}"
    );
    assert!(
        (many - one).abs() <= 0.01 * one,
        "the continuation must saturate by depth two: {many:.6} against {one:.6}"
    );
}

/// Check the bounce series on one intersection path.
#[allow(clippy::too_many_arguments)]
fn assert_series(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &Scene,
    raster: &Rasterised,
    software: bool,
    uploaded: Option<&UploadedScene>,
    expected_values: &[(u32, f32)],
    tolerance: f32,
) {
    for &(bounces, expected) in expected_values {
        let bake = box_bake(bounces);
        let lights = bake
            .lights_for_page(&bake.pages[0])
            .expect("the page's lights");
        let inputs = TraceInputs {
            uploaded,
            scene,
            raster,
            bake: &bake,
            page_name: "box",
            lights: &lights,
            direction: None,
            footprint_distance: false,
            rows: None,
        };
        let report = trace_page_with_batch(
            device,
            queue,
            &inputs,
            SAMPLES,
            software,
            TRACE_BATCH,
            |_, _| true,
        )
        .expect("trace");
        assert_eq!(report.light_count, 1, "bounces {bounces}");
        assert_eq!(
            report.direct_count, 0,
            "an indirect-only lamp never reaches the direct pass"
        );

        // The incident E/pi at the floor; the floor's own albedo is not part
        // of the stored value.
        let value = report.radiance[PROBE_PAGE as usize][0];
        assert!(value.is_finite(), "bounces {bounces}: {value}");
        let relative = (value - expected).abs() / expected;
        assert!(
            relative <= tolerance,
            "bounces {bounces} on the {} path: {value:.6} against {expected:.4} ({:.3}%)",
            if software { "software" } else { "hardware" },
            100.0 * relative
        );
    }
}
