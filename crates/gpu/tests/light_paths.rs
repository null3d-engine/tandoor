//! What light meets on its way: lamps with a size, thin panes, the clamp and
//! the sample batches.
//!
//! Most checks use a closed cavity, a faceted sphere seen from inside. A point
//! on a sphere sees every other point through the same form factor, so light
//! that has left the wall once arrives evenly everywhere and the bounce series
//! has a closed form for any lamp inside:
//!
//! `E / pi = L * sum(rho^k, k = 0..n) + P / (pi A) * sum(rho^k, k = 1..n)`
//!
//! `L` is the wall's own emission, `rho` its diffuse albedo, `P` the lamps'
//! total power, `A` the area of the facets and `n` the bounce count. The lamp's
//! direct light is left out because the lamps are indirect-only. The value does
//! not depend on where a lamp stands, how large it is or how many there are, so
//! a lamp that stops a ray, or counts twice, shows as a missing or extra share.
//!
//! Every page is traced on both ray paths. The batch checks hold whole pages and
//! split ones to the same bytes.

use std::collections::BTreeMap;
use std::ops::Range;

use tandoor_core::bake::{
    BakeDescription, DirectionSpec, Light, LightGroup, LightKind, LightMode, Page, SCHEMA_VERSION,
    SceneRef, Settings,
};
use tandoor_core::closure::{FresnelThinFilm, thin_glass_fresnel};
use tandoor_core::direction::{AREA_SAMPLES, DirectionKind, DirectionLight, lights_for};
use tandoor_core::raster::{Rasterised, rasterise};
use tandoor_core::scene::{AlphaMode, Material, Mesh, Scene};
use tandoor_gpu::{
    DirectionInputs, TraceInputs, TraceReport, UploadedScene, open_device, skip_without_adapter,
    trace_page_with_batch, trace_page_with_limits, upload_scene,
};

const PI: f32 = std::f32::consts::PI;
/// The page side of every fixture here.
const SIDE: u32 = 4;
/// The samples of a cavity probe.
const SAMPLES: u32 = 16_384;
/// The allowed relative error of a cavity probe: above twice the noise of the
/// noisiest one, and far below the share that one stopped ray would cost.
const TOLERANCE: f32 = 0.003;

/// A purely diffuse material that may emit.
fn matte(name: &str, albedo: f32, emission: f32) -> Material {
    Material {
        name: name.to_owned(),
        base_color: [albedo; 3],
        metallic: 0.0,
        specular_factor: 0.0,
        roughness: 1.0,
        emissive: [emission; 3],
        ..Material::default()
    }
}

/// A smooth thin wall of clear or tinted glass.
fn pane_material(ior: f32, tint: [f32; 3]) -> Material {
    Material {
        name: "pane".to_owned(),
        base_color: tint,
        metallic: 0.0,
        specular_factor: 1.0,
        roughness: 0.0,
        ior,
        transmission_weight: 1.0,
        thin_wall: true,
        ..Material::default()
    }
}

fn mesh(name: &str, material: usize, target: bool, group: u32) -> Mesh {
    Mesh {
        name: name.to_owned(),
        positions: Vec::new(),
        normals: Vec::new(),
        light_uvs: Vec::new(),
        material_uvs: Vec::new(),
        indices: Vec::new(),
        material,
        target,
        blocker: !target,
        casts_shadow: true,
        group,
    }
}

/// Add one flat triangle, wound so that its face looks along `facing`.
fn push_triangle(mesh: &mut Mesh, corners: [[f32; 3]; 3], facing: [f32; 3]) {
    let normal = cross(sub(corners[1], corners[0]), sub(corners[2], corners[0]));
    let flip = dot(normal, facing) < 0.0;
    let ordered = if flip {
        [corners[0], corners[2], corners[1]]
    } else {
        corners
    };
    let normal = normalize(if flip { scale(normal, -1.0) } else { normal });
    let base = mesh.positions.len() as u32;
    mesh.positions.extend(ordered);
    mesh.normals.extend([normal; 3]);
    mesh.indices.extend([base, base + 1, base + 2]);
}

/// A horizontal square at one height, facing up or down.
fn push_square(mesh: &mut Mesh, height: f32, half: f32, facing: f32) {
    let corner = |x: f32, z: f32| [x * half, height, z * half];
    let normal = [0.0, facing, 0.0];
    push_triangle(
        mesh,
        [corner(-1.0, -1.0), corner(1.0, -1.0), corner(-1.0, 1.0)],
        normal,
    );
    push_triangle(
        mesh,
        [corner(1.0, 1.0), corner(-1.0, 1.0), corner(1.0, -1.0)],
        normal,
    );
}

/// The facets of a unit sphere: an icosahedron split the given times.
fn sphere_facets(splits: u32) -> Vec<[[f32; 3]; 3]> {
    let g = (1.0 + 5.0_f32.sqrt()) / 2.0;
    let v = [
        [-1.0, g, 0.0],
        [1.0, g, 0.0],
        [-1.0, -g, 0.0],
        [1.0, -g, 0.0],
        [0.0, -1.0, g],
        [0.0, 1.0, g],
        [0.0, -1.0, -g],
        [0.0, 1.0, -g],
        [g, 0.0, -1.0],
        [g, 0.0, 1.0],
        [-g, 0.0, -1.0],
        [-g, 0.0, 1.0],
    ]
    .map(normalize);
    let mut facets: Vec<[[f32; 3]; 3]> = [
        [0, 11, 5],
        [0, 5, 1],
        [0, 1, 7],
        [0, 7, 10],
        [0, 10, 11],
        [1, 5, 9],
        [5, 11, 4],
        [11, 10, 2],
        [10, 7, 6],
        [7, 1, 8],
        [3, 9, 4],
        [3, 4, 2],
        [3, 2, 6],
        [3, 6, 8],
        [3, 8, 9],
        [4, 9, 5],
        [2, 4, 11],
        [6, 2, 10],
        [8, 6, 7],
        [9, 8, 1],
    ]
    .map(|[a, b, c]: [usize; 3]| [v[a], v[b], v[c]])
    .to_vec();
    for _ in 0..splits {
        facets = facets
            .into_iter()
            .flat_map(|[a, b, c]| {
                let ab = normalize(add(a, b));
                let bc = normalize(add(b, c));
                let ca = normalize(add(c, a));
                [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]
            })
            .collect();
    }
    facets
}

/// A closed cavity of radius one, its baked facet, and the facets' area.
struct Cavity {
    scene: Scene,
    area: f32,
}

/// The cavity with one wall material and any extra meshes and their material.
fn cavity(wall: Material, pane: Option<(Material, &[f32])>) -> Cavity {
    let mut floor = mesh("floor", 0, true, 0);
    let mut walls = mesh("walls", 0, false, 1);
    let mut area = 0.0;
    for (index, corners) in sphere_facets(4).into_iter().enumerate() {
        let centre = add(corners[0], add(corners[1], corners[2]));
        area += 0.5
            * length(cross(
                sub(corners[1], corners[0]),
                sub(corners[2], corners[0]),
            ));
        let part = if index == 0 { &mut floor } else { &mut walls };
        push_triangle(part, corners, scale(centre, -1.0));
    }
    floor.light_uvs = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    let mut meshes = vec![floor, walls];
    let mut materials = vec![wall];
    if let Some((material, heights)) = pane {
        meshes.push(pane_mesh(heights));
        materials.push(material);
    }
    Cavity {
        scene: scene(meshes, materials),
        area,
    }
}

/// Square panes across the scene, one for each height, made of material one.
fn pane_mesh(heights: &[f32]) -> Mesh {
    let mut panes = mesh("panes", 1, false, 2);
    for &height in heights {
        push_square(&mut panes, height, 3.0, 1.0);
    }
    panes
}

fn scene(meshes: Vec<Mesh>, materials: Vec<Material>) -> Scene {
    let triangle_count = meshes
        .iter()
        .map(|mesh| mesh.indices.len() as u64 / 3)
        .sum();
    Scene {
        meshes,
        materials,
        images: Vec::new(),
        triangle_count,
    }
}

fn lamp(name: &str, kind: LightKind, position: [f32; 3], watts: f32) -> Light {
    Light {
        name: name.to_owned(),
        kind,
        group: Some("lamps".to_owned()),
        mode: None,
        position: Some(position),
        target: None,
        direction: None,
        color: [1.0; 3],
        watts,
        radius: 0.0,
        spot_size_deg: None,
        spot_blend: None,
        range: None,
        cast_shadows: true,
        area: None,
        width_direction: None,
    }
}

fn sphere_lamp(name: &str, position: [f32; 3], radius: f32, watts: f32) -> Light {
    Light {
        radius,
        ..lamp(name, LightKind::Point, position, watts)
    }
}

/// A spot lamp with a size: a 90 degree cone along `axis` with a soft edge.
fn spot_lamp(name: &str, position: [f32; 3], axis: [f32; 3], radius: f32, watts: f32) -> Light {
    Light {
        target: Some(add(position, axis)),
        radius,
        spot_size_deg: Some(90.0),
        spot_blend: Some(0.3),
        ..lamp(name, LightKind::Spot, position, watts)
    }
}

/// A square panel that shines down.
fn panel_lamp(name: &str, position: [f32; 3], side: f32, watts: f32) -> Light {
    Light {
        direction: Some([0.0, -1.0, 0.0]),
        area: Some([side, side]),
        ..lamp(name, LightKind::Area, position, watts)
    }
}

/// A point lamp as the direction pass takes it.
fn direction_lamp(name: &str, position: [f32; 3]) -> DirectionLight {
    DirectionLight {
        name: name.to_owned(),
        kind: DirectionKind::Point,
        position,
        direction: [0.0, -1.0, 0.0],
        color: [1.0; 3],
        intensity: 10.0,
        range: 0.0,
        cast_shadows: true,
        inner_cos: 0.0,
        outer_cos: 0.0,
        area: [0.0; 2],
        width_axis: [0.0; 3],
        samples: AREA_SAMPLES,
    }
}

/// A lamp whose light is too weak to read, for a scene that nothing else lights.
fn spent_lamp() -> Light {
    lamp("spent", LightKind::Point, [0.0, 0.5, 0.0], 1e-12)
}

fn bake(scene: &Scene, lights: Vec<Light>, mode: LightMode, bounces: u32) -> BakeDescription {
    let names = |target: bool| {
        scene
            .meshes
            .iter()
            .filter(|mesh| mesh.target == target)
            .map(|mesh| mesh.name.clone())
            .collect::<Vec<_>>()
    };
    BakeDescription {
        schema_version: SCHEMA_VERSION,
        scene: SceneRef {
            file: "paths.glb".to_owned(),
            unit_scale: 1.0,
        },
        pages: vec![Page {
            name: "paths".to_owned(),
            width: SIDE,
            height: SIDE,
            uv_set: 1,
            sampled_sizes: Vec::new(),
            chart_margin_texels: BTreeMap::new(),
            targets: names(true),
            blockers: names(false),
            no_shadow_cast: Vec::new(),
            light_groups: Vec::new(),
            placement: None,
            filter: tandoor_core::texture::TextureFilter::Level0EncodedBilinear,
        }],
        lights,
        groups: vec![LightGroup {
            name: "lamps".to_owned(),
            mode,
        }],
        direction: None,
        settings: Settings {
            bounces,
            diffuse_bounces: bounces,
            glossy_bounces: bounces,
            indirect_clamp: 0.0,
            ..Settings::default()
        },
        sources: BTreeMap::new(),
        materials: BTreeMap::new(),
    }
}

/// One adapter's device for one of the two ray paths.
struct RayPath {
    label: &'static str,
    software: bool,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

/// Both ray paths that this machine offers, the software one first.
fn ray_paths() -> Vec<RayPath> {
    let mut paths = Vec::new();
    match open_device(false) {
        Ok((_, device, queue)) => paths.push(RayPath {
            label: "software",
            software: true,
            device,
            queue,
        }),
        Err(error) => skip_without_adapter(error),
    }
    match open_device(true) {
        Ok((_, device, queue)) => paths.push(RayPath {
            label: "hardware",
            software: false,
            device,
            queue,
        }),
        Err(error) => tandoor_gpu::skip_without_ray_query_device(error),
    }
    paths
}

/// The sample batch and the dispatch budgets of one trace.
#[derive(Clone, Copy)]
struct Limits {
    batch: u32,
    texels: usize,
    paths: u64,
}

impl RayPath {
    fn upload(&self, scene: &Scene) -> Option<UploadedScene> {
        (!self.software)
            .then(|| upload_scene(&self.device, &self.queue, scene).expect("structures"))
    }

    fn trace(
        &self,
        scene: &Scene,
        bake: &BakeDescription,
        raster: &Rasterised,
        samples: u32,
        limits: Option<Limits>,
        direction: Option<DirectionInputs<'_>>,
    ) -> TraceReport {
        let uploaded = self.upload(scene);
        let lights = bake.lights_for_page(&bake.pages[0]).expect("lights");
        let inputs = TraceInputs {
            uploaded: uploaded.as_ref(),
            scene,
            raster,
            bake,
            page_name: "paths",
            lights: &lights,
            direction,
            footprint_distance: false,
            rows: None,
        };
        let (device, queue) = (&self.device, &self.queue);
        match limits {
            None => trace_page_with_batch(
                device,
                queue,
                &inputs,
                samples,
                self.software,
                samples,
                |_, _| true,
            ),
            Some(Limits {
                batch,
                texels,
                paths,
            }) => trace_page_with_limits(
                device,
                queue,
                &inputs,
                samples,
                self.software,
                batch,
                texels,
                paths,
                |_, _| true,
            ),
        }
        .expect("the page traces")
    }
}

/// The mean of the page's covered texels.
fn page_mean(report: &TraceReport, raster: &Rasterised) -> [f32; 3] {
    let mut sum = [0.0_f64; 3];
    for texel in &raster.texels {
        for (sum, &value) in sum.iter_mut().zip(&report.radiance[texel.page as usize]) {
            *sum += f64::from(value);
        }
    }
    sum.map(|sum| (sum / raster.texels.len() as f64) as f32)
}

/// The page mean on each ray path.
fn page_means(
    scene: &Scene,
    bake: &BakeDescription,
    samples: u32,
) -> Vec<(&'static str, [f32; 3])> {
    let raster = rasterise(scene, &bake.pages[0]).expect("raster");
    assert!(!raster.texels.is_empty(), "the page covers no texel");
    ray_paths()
        .iter()
        .map(|path| {
            let report = path.trace(scene, bake, &raster, samples, None, None);
            (path.label, page_mean(&report, &raster))
        })
        .collect()
}

fn assert_same_bytes(one: &TraceReport, other: &TraceReport, label: &str) {
    let bits = |report: &TraceReport| {
        report
            .radiance
            .iter()
            .map(|texel| texel.map(f32::to_bits))
            .collect::<Vec<_>>()
    };
    assert_eq!(bits(one), bits(other), "{label}: the pages differ");
}

fn assert_near(actual: [f32; 3], expected: [f32; 3], tolerance: f32, label: &str) {
    for channel in 0..3 {
        let error = (actual[channel] - expected[channel]) / expected[channel];
        println!(
            "{label} channel {channel}: {:.5} against {:.5} ({:+.3} %)",
            actual[channel],
            expected[channel],
            error * 100.0
        );
    }
    for channel in 0..3 {
        let error = (actual[channel] - expected[channel]) / expected[channel];
        assert!(
            error.abs() <= tolerance,
            "{label} channel {channel}: {actual:?} against {expected:?}"
        );
    }
}

/// `sum(rho^k, k = first..=last)`.
fn series(albedo: f32, first: i32, last: u32) -> f32 {
    (first..=last as i32).map(|power| albedo.powi(power)).sum()
}

/// The share of light that one smooth thin pane passes at an angle, from the
/// core crate's closure formula.
fn pane_share(ior: f32, tint: [f32; 3], cosine: f32) -> [f32; 3] {
    thin_glass_fresnel(ior, [1.0; 3], tint, FresnelThinFilm::default(), cosine).transmittance
}

/// The irradiance over pi that a sphere or spot lamp gives the side of a facet
/// that looks along `facing`, with no light sample and no lamp hit: the mean
/// radiance that rays with cosine-weighted directions meet, over the facet and
/// its hemisphere.
///
/// A point outside the sphere sees `P / (4 pi^2 r^2)`, which a spot's cone
/// limits by the ray's angle to its axis. A point inside sees that radiance
/// whole in every direction. The light comes from the sphere's surface, so a ray
/// that meets a wall first, at the distance that `reach` gives, brings none. The
/// samples are a range of one sequence, so that facets with separate ranges do
/// not repeat each other's error.
fn direct_over_pi(
    corners: [[f32; 3]; 3],
    facing: [f32; 3],
    light: &Light,
    reach: impl Fn([f32; 3], [f32; 3]) -> f32,
    samples: Range<u32>,
) -> f64 {
    let centre = light.position.expect("a position");
    let r_sq = light.radius * light.radius;
    let radiance = light.watts / (4.0 * PI * PI * r_sq);
    let cross = cross(sub(corners[1], corners[0]), sub(corners[2], corners[0]));
    let normal = normalize(scale(cross, dot(cross, facing).signum()));
    let tangent = normalize(sub(corners[1], corners[0]));
    let bitangent = self::cross(normal, tangent);
    // The cone as the bake description defines it.
    let axis = light.target.map(|target| normalize(sub(target, centre)));
    let outer = (light.spot_size_deg.unwrap_or(0.0).to_radians() / 2.0).cos();
    let width = (1.0 - outer) * light.spot_blend.unwrap_or(1.0);
    let count = f64::from(samples.end - samples.start);
    let mut sum = 0.0;
    for index in samples {
        // The four-dimensional additive sequence of the root of x^5 = x + 1.
        let [u, v, w, turn] = [0.856_674_9, 0.733_891_9, 0.628_706_7, 0.538_597_3]
            .map(|step: f64| ((f64::from(index) + 0.5) * step).fract() as f32);
        let (u, v) = if u + v > 1.0 {
            (1.0 - u, 1.0 - v)
        } else {
            (u, v)
        };
        let point = add(
            corners[0],
            add(
                scale(sub(corners[1], corners[0]), u),
                scale(sub(corners[2], corners[0]), v),
            ),
        );
        let (sine, cosine) = (w.sqrt(), (1.0 - w).sqrt());
        let (sin_turn, cos_turn) = (2.0 * PI * turn).sin_cos();
        let direction = add(
            scale(normal, cosine),
            add(
                scale(tangent, sine * cos_turn),
                scale(bitangent, sine * sin_turn),
            ),
        );
        let to_centre = sub(centre, point);
        let along = dot(to_centre, direction);
        let off_ray = sub(to_centre, scale(direction, along));
        let half_chord = (r_sq - dot(off_ray, off_ray)).sqrt();
        let encloses = dot(to_centre, to_centre) <= r_sq;
        let distance = if encloses {
            along + half_chord
        } else {
            along - half_chord
        };
        // A ray that misses the sphere has no chord, and compares false.
        if !(distance > 0.0 && distance < reach(point, direction)) {
            continue;
        }
        if encloses {
            sum += 1.0;
            continue;
        }
        sum += axis.map_or(1.0, |axis| {
            let edge = ((-dot(direction, axis) - outer) / width).clamp(0.0, 1.0);
            f64::from(edge * edge * (3.0 - 2.0 * edge))
        });
    }
    f64::from(radiance) * sum / count
}

/// A spot lamp and its control in every place that a wall can have to a lamp's
/// sphere: clear of it, touching it, or partly inside it. `wall` is a point on
/// the wall and `outward` points through it.
fn lamps_at_a_wall(wall: [f32; 3], outward: [f32; 3]) -> Vec<(&'static str, Light)> {
    const RADIUS: f32 = 0.3;
    const WATTS: f32 = 50.0;
    let inward = scale(outward, -1.0);
    let centre = |distance: f32| add(wall, scale(inward, distance));
    let spot = |distance, axis| spot_lamp("lamp", centre(distance), axis, RADIUS, WATTS);
    vec![
        ("clear", spot(1.0, outward)),
        ("touching", spot(RADIUS, outward)),
        ("overlapping, aimed at the wall", spot(0.15, outward)),
        ("overlapping, aimed away", spot(0.15, inward)),
        (
            "overlapping point lamp",
            sphere_lamp("lamp", centre(0.15), RADIUS, WATTS),
        ),
    ]
}

/// The distance from a point in the cavity to its wall.
fn across_the_cavity(point: [f32; 3], direction: [f32; 3]) -> f32 {
    let along = dot(point, direction);
    (along * along + 1.0 - dot(point, point)).sqrt() - along
}

/// A lamp with a size gives the walls the same light whether the light sample
/// or the bounced ray finds it, wherever its sphere stands to a wall.
///
/// The expected page is the series of the walls' mean direct light, from a
/// plain integral over directions. The lamp stands at the wall opposite the
/// baked facet: a facet does not see itself, so light that gathers on it would
/// leave the closed form.
#[test]
fn a_lamp_that_overlaps_a_wall_keeps_its_light() {
    const ALBEDO: f32 = 0.6;
    const BOUNCES: u32 = 3;
    /// The samples of the integral on each facet.
    const STEPS: u32 = 4_096;
    /// Wider than the shared tolerance: a lamp that touches a wall lights a small
    /// spot that few paths find, and the integral takes the walls as round.
    const TOLERANCE: f32 = 0.01;
    let cavity = cavity(matte("wall", ALBEDO, 0.0), None);
    let facets = sphere_facets(4);
    let [a, b, c] = facets[0];
    let opposite = normalize(scale(add(a, add(b, c)), -1.0));
    for (label, light) in lamps_at_a_wall(opposite, opposite) {
        let mut arriving = 0.0;
        let mut area = 0.0;
        for (index, &corners) in (0_u32..).zip(&facets) {
            let facet = f64::from(length(cross(
                sub(corners[1], corners[0]),
                sub(corners[2], corners[0]),
            )));
            let inward = scale(corners[0], -1.0);
            let steps = index * STEPS..(index + 1) * STEPS;
            arriving += facet * direct_over_pi(corners, inward, &light, across_the_cavity, steps);
            area += facet;
        }
        let expected = (arriving / area) as f32 * series(ALBEDO, 1, BOUNCES);
        let bake = bake(&cavity.scene, vec![light], LightMode::Indirect, BOUNCES);
        for (path, mean) in page_means(&cavity.scene, &bake, SAMPLES) {
            assert_near(mean, [expected; 3], TOLERANCE, &format!("{label} {path}"));
        }
    }
}

/// The direct light of a lamp with a size follows the same integral, on a floor
/// clear of the lamp's sphere, touching it or inside it.
#[test]
fn a_lamp_that_overlaps_the_baked_floor_lights_it() {
    const STEPS: u32 = 1 << 19;
    const SAMPLES: u32 = 1_024;
    let up = [0.0, 1.0, 0.0];
    let scene = floor_under_panes(0.0, pane_material(1.0, [1.0; 3]), &[]);
    let floor = &scene.meshes[0].positions;
    let halves = [
        [floor[0], floor[1], floor[2]],
        [floor[3], floor[4], floor[5]],
    ];
    for (label, light) in lamps_at_a_wall([0.0; 3], [0.0, -1.0, 0.0]) {
        let [one, other] =
            halves.map(|half| direct_over_pi(half, up, &light, |_, _| f32::INFINITY, 0..STEPS));
        let expected = ((one + other) / 2.0) as f32;
        let bake = bake(&scene, vec![light], LightMode::DirectIndirect, 0);
        for (path, mean) in page_means(&scene, &bake, SAMPLES) {
            assert_near(mean, [expected; 3], TOLERANCE, &format!("{label} {path}"));
        }
    }
}

/// A lamp has no body, so its size and place do not change the light that the
/// walls exchange.
#[test]
fn a_large_lamp_keeps_a_closed_rooms_energy() {
    const ALBEDO: f32 = 0.8;
    const BOUNCES: u32 = 8;
    const WATTS: f32 = 50.0;
    let cavity = cavity(matte("wall", ALBEDO, 0.0), None);
    let expected = WATTS / (PI * cavity.area) * series(ALBEDO, 1, BOUNCES);
    for (label, light) in [
        ("sphere", sphere_lamp("lamp", [0.0; 3], 0.5, WATTS)),
        (
            "off-centre sphere",
            sphere_lamp("lamp", [0.2, -0.3, 0.1], 0.4, WATTS),
        ),
        ("panel", panel_lamp("lamp", [0.0, 0.2, 0.0], 1.0, WATTS)),
        ("small sphere", sphere_lamp("lamp", [0.0; 3], 0.02, WATTS)),
    ] {
        let bake = bake(&cavity.scene, vec![light], LightMode::Indirect, BOUNCES);
        for (path, mean) in page_means(&cavity.scene, &bake, SAMPLES) {
            assert_near(mean, [expected; 3], TOLERANCE, &format!("{label} {path}"));
        }
    }
}

/// Every lamp that one ray meets counts once, whether the lamps stand in a row
/// or one inside another.
#[test]
fn several_lamps_on_one_ray_all_count() {
    const ALBEDO: f32 = 0.6;
    const BOUNCES: u32 = 3;
    let cavity = cavity(matte("wall", ALBEDO, 0.0), None);
    for (label, lights) in [
        (
            "nested spheres",
            vec![
                sphere_lamp("outer", [0.0; 3], 0.7, 20.0),
                sphere_lamp("middle", [0.0; 3], 0.5, 30.0),
                sphere_lamp("inner", [0.0; 3], 0.3, 40.0),
            ],
        ),
        (
            "stacked panels",
            vec![
                panel_lamp("top", [0.0, 0.4, 0.0], 1.0, 20.0),
                panel_lamp("middle", [0.0, 0.2, 0.0], 1.0, 30.0),
                panel_lamp("bottom", [0.0, 0.0, 0.0], 1.0, 40.0),
            ],
        ),
    ] {
        let watts: f32 = lights.iter().map(|light| light.watts).sum();
        let expected = watts / (PI * cavity.area) * series(ALBEDO, 1, BOUNCES);
        let bake = bake(&cavity.scene, lights, LightMode::Indirect, BOUNCES);
        for (path, mean) in page_means(&cavity.scene, &bake, SAMPLES) {
            assert_near(mean, [expected; 3], TOLERANCE, &format!("{label} {path}"));
        }
    }
}

/// A lamp in front of an emissive wall hides none of the wall's light, on the
/// last leg as on the others.
#[test]
fn a_lamp_does_not_hide_the_emission_behind_it() {
    const ALBEDO: f32 = 0.5;
    const EMISSION: f32 = 2.0;
    const WATTS: f32 = 10.0;
    let cavity = cavity(matte("wall", ALBEDO, EMISSION), None);
    for bounces in [1, 3] {
        let expected = EMISSION * series(ALBEDO, 0, bounces)
            + WATTS / (PI * cavity.area) * series(ALBEDO, 1, bounces);
        let bake = bake(
            &cavity.scene,
            vec![sphere_lamp("lamp", [0.0; 3], 0.6, WATTS)],
            LightMode::Indirect,
            bounces,
        );
        for (path, mean) in page_means(&cavity.scene, &bake, SAMPLES) {
            assert_near(
                mean,
                [expected; 3],
                TOLERANCE,
                &format!("{bounces} bounces {path}"),
            );
        }
    }
}

/// A pane of index one reflects nothing, so the lamps behind it light the room
/// as if it were not there. The light samples and the forward hits both reach
/// through it, and their weights must still sum to one.
#[test]
fn a_lamp_behind_a_clear_pane_counts_once() {
    const ALBEDO: f32 = 0.6;
    const BOUNCES: u32 = 3;
    const WATTS: f32 = 50.0;
    let cavity = cavity(
        matte("wall", ALBEDO, 0.0),
        Some((pane_material(1.0, [1.0; 3]), &[0.0, 0.01, -0.3])),
    );
    let expected = WATTS / (PI * cavity.area) * series(ALBEDO, 1, BOUNCES);
    for (label, light) in [
        ("sphere", sphere_lamp("lamp", [0.0, 0.1, 0.0], 0.5, WATTS)),
        ("panel", panel_lamp("lamp", [0.0, 0.2, 0.0], 1.0, WATTS)),
        ("point", sphere_lamp("lamp", [0.0, 0.4, 0.0], 0.0, WATTS)),
    ] {
        let bake = bake(&cavity.scene, vec![light], LightMode::Indirect, BOUNCES);
        for (path, mean) in page_means(&cavity.scene, &bake, SAMPLES) {
            assert_near(mean, [expected; 3], TOLERANCE, &format!("{label} {path}"));
        }
    }
}

/// A partly transmitting pane sends lamp light back by its diffuse share, at any
/// lamp size.
///
/// The pane passes the rest of its light without a turn, and the pick between
/// the two counts in the density of the bounced ray. The surroundings are black
/// and the lamp stands between the floor and the pane, so the pane's diffuse
/// light is all that the floor receives. A sphere wholly above a plane gives it
/// `P h / (4 pi^2 d^3)` at any radius.
#[test]
fn a_partly_transmitting_pane_returns_its_diffuse_share() {
    const TINT: f32 = 0.8;
    const TRANSMISSION: f32 = 0.6;
    const PANE: f32 = 0.3;
    const LAMP: f32 = 0.15;
    const WATTS: f32 = 10.0;
    const RINGS: u32 = 4_096;
    let pane = Material {
        transmission_weight: TRANSMISSION,
        specular_factor: 0.0,
        ..pane_material(1.0, [TINT; 3])
    };
    let scene = floor_under_panes(0.0, pane, &[PANE]);
    // Rays that leave lower than the pane's rim meet the black wall first.
    let rim = (1.0 - PANE * PANE).sqrt();
    let mut expected = 0.0;
    for ring in 0..RINGS {
        // Equal steps of the squared sine carry equal cosine weights.
        let sine_squared = (ring as f32 + 0.5) / RINGS as f32;
        let across = PANE * (sine_squared / (1.0 - sine_squared)).sqrt();
        if across < rim {
            let height = PANE - LAMP;
            let distance = across.hypot(height);
            expected += WATTS * height / (4.0 * PI * PI * distance.powi(3)) / RINGS as f32;
        }
    }
    expected *= (1.0 - TRANSMISSION) * TINT;
    for radius in [0.0, 0.05, 0.14] {
        let light = sphere_lamp("lamp", [0.0, LAMP, 0.0], radius, WATTS);
        let bake = bake(&scene, vec![light], LightMode::Indirect, 1);
        for (path, mean) in page_means(&scene, &bake, SAMPLES) {
            assert_near(
                mean,
                [expected; 3],
                TOLERANCE,
                &format!("radius {radius} {path}"),
            );
        }
    }
}

/// A page whose lamps give no light still holds the light of its emissive
/// surfaces, at every bounce.
#[test]
fn emission_needs_no_lamp_with_power() {
    const ALBEDO: f32 = 0.5;
    const EMISSION: f32 = 2.0;
    const BOUNCES: u32 = 3;
    let expected = EMISSION * series(ALBEDO, 0, BOUNCES);
    let plain = cavity(matte("wall", ALBEDO, EMISSION), None);
    // A pane of index one changes no light, and takes the path that handles
    // every material.
    let paned = cavity(
        matte("wall", ALBEDO, EMISSION),
        Some((pane_material(1.0, [1.0; 3]), &[0.0])),
    );
    let black = Light {
        color: [0.0; 3],
        ..sphere_lamp("black", [0.0; 3], 0.3, 10.0)
    };
    for (label, lights) in [
        ("point", vec![lamp("lamp", LightKind::Point, [0.0; 3], 0.0)]),
        ("black", vec![black]),
        (
            "several",
            vec![
                sphere_lamp("sphere", [0.0; 3], 0.3, 0.0),
                panel_lamp("panel", [0.0; 3], 0.5, 0.0),
                lamp("point", LightKind::Point, [0.0; 3], 0.0),
            ],
        ),
    ] {
        for (room, cavity) in [("plain", &plain), ("paned", &paned)] {
            let bake = bake(&cavity.scene, lights.clone(), LightMode::Indirect, BOUNCES);
            for (path, mean) in page_means(&cavity.scene, &bake, 256) {
                assert_near(
                    mean,
                    [expected; 3],
                    TOLERANCE,
                    &format!("{label} {room} {path}"),
                );
            }
        }
    }
}

/// The clamp leaves the emission that a texel sees directly whole and limits
/// each contribution from the second leg on.
#[test]
fn the_clamp_leaves_emission_seen_directly() {
    const EMISSION: f32 = 5.0;
    const LIMIT: f32 = 1.0;
    // A black wall leaves only the light that the texel sees directly.
    let black = cavity(matte("wall", 0.0, EMISSION), None);
    let mut description = bake(&black.scene, Vec::new(), LightMode::Indirect, 1);
    description.settings.indirect_clamp = LIMIT;
    for (path, mean) in page_means(&black.scene, &description, 1_024) {
        assert_near(mean, [EMISSION; 3], 1e-5, &format!("first leg {path}"));
    }

    // One bounce adds the wall's emission after its albedo, 2.5 in each
    // channel, which the clamp holds to the limit.
    const ALBEDO: f32 = 0.5;
    let grey = cavity(matte("wall", ALBEDO, EMISSION), None);
    let mut description = bake(&grey.scene, Vec::new(), LightMode::Indirect, 1);
    for (limit, second) in [(0.0, ALBEDO * EMISSION), (LIMIT, LIMIT)] {
        description.settings.indirect_clamp = limit;
        for (path, mean) in page_means(&grey.scene, &description, 1_024) {
            assert_near(
                mean,
                [EMISSION + second; 3],
                1e-5,
                &format!("clamp {limit} {path}"),
            );
        }
    }
}

/// A black floor in the middle of an emissive cavity, under a stack of panes.
/// A wider black ground takes the light that a pane sends back down.
fn floor_under_panes(emission: f32, material: Material, heights: &[f32]) -> Scene {
    let mut floor = mesh("floor", 0, true, 0);
    push_square(&mut floor, 0.0, 0.01, 1.0);
    floor.light_uvs = vec![
        [0.0, 0.0],
        [0.0, 1.0],
        [1.0, 0.0],
        [1.0, 1.0],
        [1.0, 0.0],
        [0.0, 1.0],
    ];
    let mut ground = mesh("ground", 0, false, 1);
    push_square(&mut ground, -0.001, 3.0, 1.0);
    let mut walls = mesh("walls", 2, false, 1);
    for corners in sphere_facets(3) {
        let centre = add(corners[0], add(corners[1], corners[2]));
        push_triangle(&mut walls, corners, scale(centre, -1.0));
    }
    let mut meshes = vec![floor, ground, walls];
    if !heights.is_empty() {
        meshes.push(pane_mesh(heights));
    }
    scene(
        meshes,
        vec![
            matte("floor", 0.0, 0.0),
            material,
            matte("wall", 0.0, emission),
        ],
    )
}

/// The panes' heights over the floor: close to it, so that no light comes in
/// under them.
const PANE_HEIGHTS: [f32; 3] = [0.002, 0.004, 0.006];

/// Light that a wall sends through a stack of panes keeps the product of the
/// panes' transmissions.
///
/// The surroundings are black, so light that a pane reflects never returns.
/// The irradiance over pi is then the cosine-weighted mean of the transmission
/// to the power of the pane count.
#[test]
fn bounced_light_passes_a_stack_of_panes() {
    const IOR: f32 = 1.5;
    const TINT: [f32; 3] = [0.9, 0.7, 0.4];
    const STEPS: u32 = 20_000;
    for count in 0..=PANE_HEIGHTS.len() {
        let scene = floor_under_panes(1.0, pane_material(IOR, TINT), &PANE_HEIGHTS[..count]);
        let bake = bake(&scene, Vec::new(), LightMode::Indirect, 1);
        let mut expected = [0.0_f64; 3];
        for step in 0..STEPS {
            // Equal steps of the squared sine carry equal cosine weights.
            let sine_squared = (step as f32 + 0.5) / STEPS as f32;
            let share = pane_share(IOR, TINT, (1.0 - sine_squared).sqrt());
            for (expected, share) in expected.iter_mut().zip(share) {
                *expected += f64::from(share.powi(count as i32)) / f64::from(STEPS);
            }
        }
        let expected = expected.map(|value| value as f32);
        for (path, mean) in page_means(&scene, &bake, SAMPLES) {
            assert_near(mean, expected, TOLERANCE, &format!("{count} panes {path}"));
        }
    }
}

/// A shadow ray through panes keeps the product of their transmissions at the
/// ray's own angle.
#[test]
fn a_lamps_direct_light_passes_thin_panes() {
    const IOR: f32 = 1.5;
    const TINT: [f32; 3] = [0.9, 0.7, 0.4];
    for (height, offset) in [(0.8, 0.0), (0.4, 0.6)] {
        let light = lamp("lamp", LightKind::Point, [offset, height, 0.0], 10.0);
        let direct = |count: usize| {
            let scene = floor_under_panes(0.0, pane_material(IOR, TINT), &PANE_HEIGHTS[..count]);
            let bake = bake(&scene, vec![light.clone()], LightMode::DirectIndirect, 0);
            page_means(&scene, &bake, 256)
        };
        let open = direct(0);
        let cosine = height / (height * height + offset * offset).sqrt();
        let share = pane_share(IOR, TINT, cosine);
        for count in 1..=PANE_HEIGHTS.len() {
            for ((path, mean), (_, open)) in direct(count).into_iter().zip(&open) {
                let expected: [f32; 3] = std::array::from_fn(|channel| {
                    open[channel] * share[channel].powi(count as i32)
                });
                // The floor's texels see slightly different angles.
                assert_near(
                    mean,
                    expected,
                    2e-3,
                    &format!("offset {offset}, {count} panes {path}"),
                );
            }
        }
    }
}

/// A floor's light through one pane, from the shadow rays and from the bounced
/// rays.
///
/// A lamp's sphere around the floor and a wall that emits both light the floor
/// evenly from every direction, one through shadow rays and one through bounced
/// rays, so what the pane keeps is one mean over the hemisphere.
struct EvenlyLitPane {
    lamp: (Scene, BakeDescription),
    wall: (Scene, BakeDescription),
}

impl EvenlyLitPane {
    fn new(coat_weight: f32) -> Self {
        const EMISSION: f32 = 1.0;
        const RADIUS: f32 = 0.5;
        let pane = Material {
            coat_weight,
            ..pane_material(1.5, [0.9, 0.7, 0.4])
        };
        let watts = EMISSION * 4.0 * PI * PI * RADIUS * RADIUS;
        let around = sphere_lamp("lamp", [0.0; 3], RADIUS, watts);
        let lit = floor_under_panes(0.0, pane.clone(), &PANE_HEIGHTS[..1]);
        let direct = bake(&lit, vec![around], LightMode::DirectIndirect, 0);
        let emissive = floor_under_panes(EMISSION, pane, &PANE_HEIGHTS[..1]);
        let bounced = bake(&emissive, Vec::new(), LightMode::Indirect, 1);
        Self {
            lamp: (lit, direct),
            wall: (emissive, bounced),
        }
    }

    /// The light that the shadow rays carry, on each ray path.
    fn direct(&self) -> Vec<(&'static str, [f32; 3])> {
        page_means(&self.lamp.0, &self.lamp.1, SAMPLES)
    }

    /// Check that the bounced rays carry the same light as the shadow rays, and
    /// return the latter.
    fn check_both_kinds(&self, label: &str) -> Vec<(&'static str, [f32; 3])> {
        let direct = self.direct();
        let bounced = page_means(&self.wall.0, &self.wall.1, SAMPLES);
        for ((path, direct), (_, bounced)) in direct.iter().zip(&bounced) {
            assert_near(*direct, *bounced, TOLERANCE, &format!("{label} {path}"));
        }
        direct
    }
}

/// A bare pane passes a shadow ray and a bounced ray the same share.
#[test]
fn a_bare_pane_passes_both_kinds_of_ray_alike() {
    EvenlyLitPane::new(0.0).check_both_kinds("bare");
}

/// A coated pane passes a shadow ray and a bounced ray the same share, below the
/// share of a bare pane.
#[test]
fn a_coated_pane_passes_both_kinds_of_ray_alike() {
    let coated = EvenlyLitPane::new(1.0).check_both_kinds("coated");
    let bare = EvenlyLitPane::new(0.0).direct();
    for ((path, coated), (_, bare)) in coated.iter().zip(&bare) {
        // The coat reflects 4 % at normal incidence and more at an angle.
        assert!(
            coated[0] < 0.96 * bare[0],
            "{path}: coated {coated:?}, bare {bare:?}"
        );
    }
}

/// The diffuse-only mode has no transmission, so a pane passes light to
/// neither kind of ray.
#[test]
fn a_pane_stops_light_without_specular_transport() {
    let scene = floor_under_panes(1.0, pane_material(1.5, [1.0; 3]), &PANE_HEIGHTS[..1]);
    let light = lamp("lamp", LightKind::Point, [0.0, 0.8, 0.0], 10.0);
    let mut bake = bake(&scene, vec![light], LightMode::DirectIndirect, 1);
    bake.settings.specular_transport = false;
    for (path, mean) in page_means(&scene, &bake, 256) {
        assert_eq!(mean, [0.0; 3], "{path}");
    }
}

/// The direction map weighs a lamp behind a pane by the light that arrives.
#[test]
fn the_direction_of_a_lamp_behind_a_pane_follows_its_share() {
    const IOR: f32 = 1.5;
    let tint = [0.9, 0.7, 0.4];
    let mut scene = floor_under_panes(0.0, pane_material(IOR, tint), &[]);
    // The pane covers one side only: one lamp shines through it.
    let mut pane = mesh("panes", 1, false, 2);
    push_triangle(
        &mut pane,
        [[-0.1, 0.0, -4.0], [-0.1, 0.0, 4.0], [-0.1, 4.0, 0.0]],
        [1.0, 0.0, 0.0],
    );
    scene.meshes.push(pane);
    scene.triangle_count += 1;
    let lights = [
        direction_lamp("behind", [-0.5, 0.5, 0.0]),
        direction_lamp("open", [0.5, 0.5, 0.0]),
    ];
    let bake = bake(&scene, vec![spent_lamp()], LightMode::Indirect, 1);
    let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
    // The rays meet the upright pane at 45 degrees.
    let share = pane_share(IOR, tint, 0.5_f32.sqrt());
    let luminance = share[0] * 0.2126 + share[1] * 0.7152 + share[2] * 0.0722;
    let expected = (1.0 - luminance) / (1.0 + luminance);
    for path in ray_paths() {
        let report = path.trace(
            &scene,
            &bake,
            &raster,
            16,
            None,
            Some(DirectionInputs {
                raster: &raster,
                lights: &lights,
            }),
        );
        let direction = report.direction.expect("a direction map");
        // The four middle texels surround the floor's centre.
        let mut slope = 0.0;
        for texel in [5_usize, 6, 9, 10] {
            let vector = direction.directions[texel];
            slope += vector[0] / vector[1] / 4.0;
        }
        println!("{}: slope {slope:.4} against {expected:.4}", path.label);
        assert!(
            (slope - expected).abs() < 5e-3,
            "{}: slope {slope} against {expected}",
            path.label
        );
    }
}

/// Traces one description on both ray paths, whole and at each limit, and
/// checks that no split changes a stored byte or a ray.
fn assert_splits_agree(
    scene: &Scene,
    bake: &BakeDescription,
    samples: u32,
    limits: &[Limits],
    check: impl Fn(&TraceReport, Limits, &str),
) {
    let raster = rasterise(scene, &bake.pages[0]).expect("raster");
    for path in ray_paths() {
        let whole = path.trace(scene, bake, &raster, samples, None, None);
        assert!(
            page_mean(&whole, &raster).iter().all(|&value| value > 0.0),
            "{}: the page holds light",
            path.label
        );
        for &limits in limits {
            let label = format!("{} batch {}", path.label, limits.batch);
            let split = path.trace(scene, bake, &raster, samples, Some(limits), None);
            assert_same_bytes(&whole, &split, &label);
            assert_eq!(whole.rays, split.rays, "{label}: the split changes no ray");
            assert_eq!(
                whole.capped_rays, split.capped_rays,
                "{label}: the split changes no capped ray"
            );
            check(&split, limits, &label);
        }
    }
}

/// The heights of a stack of panes over the floor.
fn stack_heights(count: usize) -> Vec<f32> {
    (1..=count).map(|index| index as f32 * 0.002).collect()
}

/// The report counts each path and shadow ray that the crossing limit ends, at
/// any batch size and on both ray paths, and none in a stack within the limit.
#[test]
fn the_report_counts_the_rays_that_the_crossing_limit_ends() {
    const SAMPLES: u32 = 256;
    const SPLIT: Limits = Limits {
        batch: 7,
        texels: 3,
        paths: 512,
    };
    let clear = pane_material(1.0, [1.0; 3]);
    let mut veil = matte("veil", 0.0, 0.0);
    veil.alpha_mode = AlphaMode::Blend;
    veil.base_color_alpha = 0.05;
    for (material, bounces) in [(clear, 1), (veil, 0)] {
        for (count, capped) in [(16_usize, false), (17, true), (20, true)] {
            let label = format!("{count} of {}", material.name);
            let scene = floor_under_panes(1.0, material.clone(), &stack_heights(count));
            let light = lamp("lamp", LightKind::Point, [0.0, 0.8, 0.0], 10.0);
            let bake = bake(&scene, vec![light], LightMode::DirectIndirect, bounces);
            let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
            let mut counts = Vec::new();
            for path in ray_paths() {
                let label = format!("{label} {}", path.label);
                let whole = path.trace(&scene, &bake, &raster, SAMPLES, None, None);
                let split = path.trace(&scene, &bake, &raster, SAMPLES, Some(SPLIT), None);
                assert_eq!(whole.capped_rays, split.capped_rays, "{label}: a split");
                let light = page_mean(&whole, &raster)[0];
                assert_eq!(light > 0.0, !capped || bounces > 0, "{label}: {light}");
                counts.push(whole.capped_rays);
                if !capped {
                    assert_eq!(whole.capped_rays, 0, "{label}");
                    continue;
                }
                // A capped ray is traced once for each surface up to the 17th,
                // which ends it. Every shadow ray meets the whole stack; a few
                // paths leave so low that they reach the wall under a pane.
                let stacks = whole.rays / 17;
                if bounces == 0 {
                    assert_eq!(whole.capped_rays, stacks, "{label}");
                } else {
                    let share = whole.capped_rays as f64 / stacks as f64;
                    assert!((0.99..1.0).contains(&share), "{label}: {share}");
                }
            }
            assert!(
                counts.windows(2).all(|pair| pair[0] == pair[1]),
                "{label}: the ray paths count {counts:?}"
            );
        }
    }
}

/// The direction pass counts its own capped shadow rays.
#[test]
fn the_direction_pass_counts_the_rays_that_the_crossing_limit_ends() {
    let light = direction_lamp("lamp", [0.0, 0.8, 0.0]);
    for (count, capped) in [(16_usize, false), (17, true)] {
        let scene = floor_under_panes(0.0, pane_material(1.0, [1.0; 3]), &stack_heights(count));
        let bake = bake(&scene, vec![spent_lamp()], LightMode::Indirect, 0);
        let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
        let expected = if capped {
            raster.texels.len() as u64
        } else {
            0
        };
        for path in ray_paths() {
            let inputs = DirectionInputs {
                raster: &raster,
                lights: std::slice::from_ref(&light),
            };
            let report = path.trace(&scene, &bake, &raster, 1, None, Some(inputs));
            let direction = report.direction.expect("a direction map");
            assert_eq!(
                direction.capped_rays, expected,
                "{count} panes {}",
                path.label
            );
        }
    }
}

/// The path budget bounds the direct light of a dispatch as it bounds its
/// paths, and no split changes a stored byte.
#[test]
fn the_dispatch_budget_covers_direct_light() {
    const SAMPLES: u32 = 256;
    const LIMITS: [Limits; 4] = [
        Limits {
            batch: SAMPLES,
            texels: 16,
            paths: 512,
        },
        Limits {
            batch: 1,
            texels: 16,
            paths: 512,
        },
        Limits {
            batch: 7,
            texels: 3,
            paths: 512,
        },
        Limits {
            batch: 100,
            texels: 16,
            paths: 1_600,
        },
    ];
    let cavity = cavity(matte("wall", 0.5, 0.0), None);
    let lights = vec![
        sphere_lamp("sphere", [0.2, 0.1, 0.0], 0.2, 10.0),
        panel_lamp("panel", [-0.2, 0.3, 0.1], 0.5, 20.0),
    ];
    let bake = bake(&cavity.scene, lights, LightMode::DirectIndirect, 0);
    assert_splits_agree(
        &cavity.scene,
        &bake,
        SAMPLES,
        &LIMITS,
        |split, limits, label| {
            // Each direct sample casts at most one shadow ray here.
            assert!(
                split.peak_dispatch_rays <= limits.paths,
                "{label}: one dispatch cast {} rays, over its budget of {} samples",
                split.peak_dispatch_rays,
                limits.paths
            );
        },
    );
}

/// Direct light, lamps on a ray, panes, emission and the clamp together store
/// the same bytes at any batch size.
#[test]
fn a_mixed_page_stores_the_same_bytes_in_batches() {
    const LIMITS: [Limits; 2] = [
        Limits {
            batch: 7,
            texels: 3,
            paths: u64::MAX,
        },
        Limits {
            batch: 64,
            texels: 16,
            paths: 512,
        },
    ];
    let cavity = cavity(
        matte("wall", 0.5, 0.5),
        Some((pane_material(1.5, [0.9, 0.7, 0.4]), &[0.0, -0.2])),
    );
    let lights = vec![
        sphere_lamp("sphere", [0.2, 0.1, 0.0], 0.4, 10.0),
        panel_lamp("panel", [-0.2, 0.3, 0.1], 0.5, 20.0),
    ];
    let mut bake = bake(&cavity.scene, lights, LightMode::DirectIndirect, 2);
    bake.settings.indirect_clamp = 1.0;
    assert_splits_agree(&cavity.scene, &bake, 256, &LIMITS, |_, _, _| {});
}

/// Add a sphere of one material, with its faces outward.
fn push_sphere(mesh: &mut Mesh, centre: [f32; 3], radius: f32) {
    for corners in sphere_facets(3) {
        let facing = add(corners[0], add(corners[1], corners[2]));
        let corners = corners.map(|corner| add(centre, scale(corner, radius)));
        push_triangle(mesh, corners, facing);
    }
}

/// A white material whose only lobe is a plain diffuse one.
fn white(name: &str) -> Material {
    matte(name, 1.0, 0.0)
}

/// Rough glass that keeps no light.
fn white_glass(roughness: f32) -> Material {
    Material {
        roughness,
        specular_factor: 1.0,
        transmission_weight: 1.0,
        ..white("glass")
    }
}

/// White materials that hold every lobe between them.
fn white_bodies() -> Vec<(&'static str, Material)> {
    vec![
        ("glass 0.05", white_glass(0.05)),
        ("glass 0.5", white_glass(0.5)),
        ("glass 1", white_glass(1.0)),
        (
            "stretched glass 0.5",
            Material {
                anisotropic: 0.3,
                ..white_glass(0.5)
            },
        ),
        (
            "thin glass 0.5",
            Material {
                thin_wall: true,
                ..white_glass(0.5)
            },
        ),
        (
            "metal 0.5",
            Material {
                metallic: 1.0,
                roughness: 0.5,
                ..white("metal")
            },
        ),
        (
            "dielectric 0.5 over diffuse",
            Material {
                roughness: 0.5,
                specular_factor: 1.0,
                ..white("plastic")
            },
        ),
        (
            "rough diffuse",
            Material {
                diffuse_roughness: 0.8,
                ..white("clay")
            },
        ),
        (
            "sheen",
            Material {
                sheen_weight: 1.0,
                sheen_roughness: 0.5,
                sheen_tint: [1.0; 3],
                ..white("cloth")
            },
        ),
        (
            "subsurface",
            Material {
                subsurface_weight: 1.0,
                subsurface_radius: [0.05; 3],
                subsurface_scale: 1.0,
                ..white("wax")
            },
        ),
    ]
}

/// A white body in an evenly lit room does not show: it returns as much light
/// as it stands in front of, whatever its lobes do with the directions.
///
/// The walls emit one and reflect nothing, so every texel reads one.
///
/// Each test takes every second body, so that the two can run at the same time.
#[test]
fn a_white_body_vanishes_in_an_even_room() {
    check_bodies_in_an_even_room(white_bodies().into_iter().step_by(2));
}

#[test]
fn the_other_white_bodies_vanish_in_an_even_room() {
    check_bodies_in_an_even_room(white_bodies().into_iter().skip(1).step_by(2));
}

fn check_bodies_in_an_even_room(bodies: impl Iterator<Item = (&'static str, Material)>) {
    const BOUNCES: u32 = 32;
    const SAMPLES: u32 = 2_048;
    for (label, material) in bodies {
        let cavity = cavity(matte("wall", 0.0, 1.0), None).scene;
        let mut body = mesh("body", 1, false, 2);
        push_sphere(&mut body, [0.0; 3], 0.6);
        let mut meshes = cavity.meshes;
        meshes.push(body);
        let mut materials = cavity.materials;
        materials.push(material);
        let scene = scene(meshes, materials);
        let bake = bake(&scene, Vec::new(), LightMode::Indirect, BOUNCES);
        for (path, mean) in page_means(&scene, &bake, SAMPLES) {
            assert_near(mean, [1.0; 3], 0.01, &format!("{label} {path}"));
        }
    }
}

/// The same body does not show inside a lamp that surrounds it either. Here the
/// light samples at the body carry their share of the light, so a value that no
/// bounced ray samples would show as added light.
///
/// The baked floor is black and too small to shade the body. Each test takes
/// every second body, so that the two can run at the same time.
#[test]
fn a_white_body_vanishes_inside_a_lamp() {
    check_bodies_inside_a_lamp(white_bodies().into_iter().step_by(2));
}

#[test]
fn the_other_white_bodies_vanish_inside_a_lamp() {
    check_bodies_inside_a_lamp(white_bodies().into_iter().skip(1).step_by(2));
}

fn check_bodies_inside_a_lamp(bodies: impl Iterator<Item = (&'static str, Material)>) {
    const BOUNCES: u32 = 32;
    const SAMPLES: u32 = 2_048;
    const RADIUS: f32 = 10.0;
    // The power of a sphere of this radius with a radiance of one.
    let watts = 4.0 * (PI * RADIUS).powi(2);
    for (label, material) in bodies {
        let mut body = mesh("body", 1, false, 2);
        push_sphere(&mut body, [0.0, 0.8, 0.0], 0.6);
        let scene = scene(
            vec![floor_speck(), body],
            vec![matte("floor", 0.0, 0.0), material],
        );
        let lamp = sphere_lamp("lamp", [0.0; 3], RADIUS, watts);
        let bake = bake(&scene, vec![lamp], LightMode::DirectIndirect, BOUNCES);
        for (path, mean) in page_means(&scene, &bake, SAMPLES) {
            assert_near(mean, [1.0; 3], 0.01, &format!("{label} {path}"));
        }
    }
}

/// A baked floor around the origin that is too small to shade anything.
fn floor_speck() -> Mesh {
    // A third of its side.
    const T: f32 = 1e-3;
    let mut floor = mesh("floor", 0, true, 0);
    push_triangle(
        &mut floor,
        [[-T, 0.0, -T], [2.0 * T, 0.0, -T], [-T, 0.0, 2.0 * T]],
        [0.0, 1.0, 0.0],
    );
    floor.light_uvs = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    floor
}

/// A lamp three times as wide as high, with its true width side.
struct Banner {
    label: &'static str,
    direction: [f32; 3],
    /// What the description says of the width side.
    width_direction: Option<[f32; 3]>,
    /// The unit direction that the width side then has.
    width: [f32; 3],
}

/// The sides of every banner, in metres.
const BANNER: [f32; 2] = [3.0, 1.0];

/// Their centre. From the origin every one of them looks different with its two
/// sides swapped: the floor's light changes by 13 per cent or more.
const BANNER_CENTRE: [f32; 3] = [1.2, 1.9, -0.4];

/// Banners that point each way, with and without a stated roll. Each one lights
/// the origin from [`BANNER_CENTRE`].
fn banners() -> Vec<Banner> {
    let slant = 0.5_f32.sqrt();
    let banner = |label, direction, width_direction, width| Banner {
        label,
        direction,
        width_direction,
        width,
    };
    let (x, y, z) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
    let down = [0.0, -1.0, 0.0];
    let sloped = [0.0, -slant, slant];
    vec![
        banner("down", down, None, x),
        banner("down, width along z", down, Some(z), z),
        banner(
            "down, turned",
            down,
            Some([1.0, 0.0, 1.0]),
            [slant, 0.0, slant],
        ),
        banner("down, tilted width", down, Some([0.0, 4.0, 2.0]), z),
        banner("toward +z", z, None, x),
        banner("toward +z, upright", z, Some(y), y),
        banner("toward -x", [-1.0, 0.0, 0.0], None, z),
        banner("toward -x, upright", [-1.0, 0.0, 0.0], Some(y), y),
        banner("sloped", sloped, None, x),
        banner("sloped, turned", sloped, Some(y), [0.0, slant, slant]),
    ]
}

impl Banner {
    fn lamp(&self, watts: f32) -> Light {
        Light {
            direction: Some(self.direction),
            width_direction: self.width_direction,
            area: Some(BANNER),
            ..lamp("banner", LightKind::Area, BANNER_CENTRE, watts)
        }
    }

    /// The point at a share of the width and the height from the centre.
    fn point(&self, along: f32, up: f32) -> [f32; 3] {
        let height = cross(self.direction, self.width);
        let side = scale(self.width, along * BANNER[0]);
        add(BANNER_CENTRE, add(side, scale(height, up * BANNER[1])))
    }

    /// The irradiance over pi at the origin of a floor that faces up, from
    /// Lambert's sum over the edges of a polygon of even radiance.
    fn floor_light(&self, watts: f32) -> f32 {
        let corners = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)]
            .map(|(along, up)| self.point(along, up));
        assert!(corners.iter().all(|corner| corner[1] > 0.0));
        let radiance = watts / (PI * BANNER[0] * BANNER[1]);
        let mut sum = 0.0;
        for (index, &corner) in corners.iter().enumerate() {
            let (a, b) = (normalize(corner), normalize(corners[(index + 1) % 4]));
            sum += dot(a, b).acos() * normalize(cross(a, b))[1];
        }
        radiance * sum.abs() / (2.0 * PI)
    }

    /// The banner that a level mirror at a height puts in this one's place. The
    /// mirror stands low enough to keep it below the floor, out of plain sight.
    fn reflected(&self, mirror: f32, watts: f32) -> Light {
        let flip = |[x, y, z]: [f32; 3]| [x, -y, z];
        let centre = flip(BANNER_CENTRE);
        Light {
            direction: Some(flip(self.direction)),
            width_direction: Some(flip(self.width)),
            position: Some([centre[0], centre[1] + 2.0 * mirror, centre[2]]),
            ..self.lamp(watts)
        }
    }
}

/// The light samples of a lamp cover the rectangle that the description states.
#[test]
fn a_lamps_sides_lie_where_the_description_puts_them() {
    const WATTS: f32 = 100.0;
    let scene = scene(vec![floor_speck()], vec![matte("floor", 0.0, 0.0)]);
    for banner in banners() {
        let expected = banner.floor_light(WATTS);
        let lights = vec![banner.lamp(WATTS)];
        let bake = bake(&scene, lights, LightMode::DirectIndirect, 0);
        for (path, mean) in page_means(&scene, &bake, 4_096) {
            let label = format!("{} {path}", banner.label);
            assert_near(mean, [expected; 3], 0.005, &label);
        }
    }
}

/// A ray meets a lamp in the same rectangle. The floor sees each lamp only in a
/// smooth mirror, which no light sample can use.
#[test]
fn a_ray_meets_a_lamp_where_its_sides_lie() {
    const WATTS: f32 = 100.0;
    const MIRROR: f32 = 0.15;
    let silver = Material {
        metallic: 1.0,
        roughness: 0.0,
        specular_factor: 1.0,
        ..white("silver")
    };
    let mut mirror = mesh("mirror", 1, false, 2);
    push_square(&mut mirror, MIRROR, 50.0, -1.0);
    let scene = scene(
        vec![floor_speck(), mirror],
        vec![matte("floor", 0.0, 0.0), silver],
    );
    for banner in banners() {
        let expected = banner.floor_light(WATTS);
        let lights = vec![banner.reflected(MIRROR, WATTS)];
        let bake = bake(&scene, lights, LightMode::Indirect, 2);
        for (path, mean) in page_means(&scene, &bake, SAMPLES) {
            let label = format!("{} {path}", banner.label);
            assert_near(mean, [expected; 3], 0.03, &label);
        }
    }
}

/// The direction map reads the same rectangle: its grid of samples points where
/// four lamps at the centres of the rectangle's quarters point.
#[test]
fn the_direction_map_reads_a_lamps_sides() {
    let scene = scene(vec![floor_speck()], vec![matte("floor", 0.0, 0.0)]);
    for banner in banners() {
        let mut bake = bake(&scene, vec![banner.lamp(10.0)], LightMode::Indirect, 1);
        bake.direction = Some(DirectionSpec {
            lights: vec!["banner".to_owned()],
            weighting: "luminance".to_owned(),
            range_cut: true,
            size: None,
        });
        let raster = rasterise(&scene, &bake.pages[0]).expect("raster");
        let panel = lights_for(&bake, true).expect("the lamp");
        let quarters = [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)]
            .map(|(along, up)| direction_lamp("quarter", banner.point(along, up)));
        for path in ray_paths() {
            let map = |lights: &[DirectionLight]| {
                let direction = DirectionInputs {
                    raster: &raster,
                    lights,
                };
                path.trace(&scene, &bake, &raster, 1, None, Some(direction))
                    .direction
                    .expect("a direction map")
                    .directions[5]
            };
            let (actual, expected) = (map(&panel), map(&quarters));
            for axis in 0..3 {
                assert!(
                    (actual[axis] - expected[axis]).abs() < 1e-5,
                    "{} {}: {actual:?} against {expected:?}",
                    banner.label,
                    path.label
                );
            }
        }
    }
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(value: [f32; 3], factor: f32) -> [f32; 3] {
    value.map(|part| part * factor)
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(value: [f32; 3]) -> f32 {
    dot(value, value).sqrt()
}

fn normalize(value: [f32; 3]) -> [f32; 3] {
    scale(value, 1.0 / length(value))
}
