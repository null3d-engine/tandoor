use super::*;
use crate::audit_faults::audit_faults;
use crate::bake::{BakeDescription, Page};
use crate::scene::{Mesh, Scene};
use std::path::{Path, PathBuf};

fn demo_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo")
}

#[test]
fn the_demo_page_rasterises() {
    let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
    let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
    let mut page = bake.pages[0].clone();
    page.width = 256;
    page.height = 256;
    let raster = rasterise(&scene, &page).expect("raster");

    assert!(!raster.texels.is_empty());
    assert_eq!(raster.covered.len(), 256 * 256 / 8);
    assert_eq!(raster.triangles.len(), scene.triangle_count as usize);
    assert!(raster.valid_texels() > 0);
    for texel in &raster.texels {
        let triangle = raster.triangles[texel.triangle as usize];
        assert!(scene.meshes[triangle.mesh as usize].target);
    }
}

fn mesh(name: &str, z: f32, target: bool, light_uvs: Vec<[f32; 2]>) -> Mesh {
    Mesh {
        name: name.to_owned(),
        positions: vec![[0.0, 0.0, z], [1.0, 0.0, z], [0.0, 1.0, z]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        light_uvs,
        material_uvs: Vec::new(),
        indices: vec![0, 1, 2],
        material: 0,
        target,
        blocker: !target,
        casts_shadow: true,
        group: 0,
    }
}

#[test]
fn a_blocker_needs_no_light_map_coordinates() {
    let scene = Scene {
        meshes: vec![
            mesh("panel", 0.0, true, vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]),
            mesh("column", -1.0, false, Vec::new()),
        ],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = Page {
        name: "test".to_owned(),
        width: 8,
        height: 8,
        uv_set: 1,
        sampled_sizes: Vec::new(),
        chart_margin_texels: Default::default(),
        targets: vec!["panel".to_owned()],
        blockers: vec!["column".to_owned()],
        no_shadow_cast: Vec::new(),
        light_groups: Vec::new(),
        placement: None,
        filter: crate::texture::TextureFilter::Level0EncodedBilinear,
    };

    let raster = rasterise(&scene, &page).expect("a blocker needs no light-map coordinates");
    assert_eq!(raster.triangles.len(), 2);
    assert_eq!(raster.triangles[1].uvs, [[0.0, 0.0]; 3]);
    assert!(!raster.texels.is_empty());
}

/// Light-map coordinates beyond any integer cover no texel of the page.
#[test]
fn coordinates_far_off_the_page_do_not_overflow() {
    let texels = |uvs: Vec<[f32; 2]>| {
        let scene = Scene {
            meshes: vec![mesh("panel", 0.0, true, uvs)],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 1,
        };
        let raster = rasterise(&scene, &small_page(8, 8, &["panel"])).expect("the page");
        raster.valid_texels()
    };
    assert_eq!(
        texels(vec![[-1e30, -1e30], [-1e20, -1e30], [-1e30, -1e20]]),
        0
    );
    assert_eq!(texels(vec![[1e30, 1e30], [1e20, 1e30], [1e30, 1e20]]), 0);
}

#[test]
fn a_page_rasterises_only_its_own_targets() {
    let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
    let path = demo_dir().join("demo-room.glb");

    let mut first = bake.pages[0].clone();
    first.targets = vec!["floor".to_owned()];
    first.blockers = Vec::new();
    first.no_shadow_cast = Vec::new();
    first.width = 128;
    first.height = 128;
    first.uv_set = 1;

    let mut second = first.clone();
    second.targets = vec!["wall_east".to_owned()];
    second.uv_set = 0;

    let first_scene = Scene::load(&path, &first).expect("first page");
    let second_scene = Scene::load(&path, &second).expect("second page");
    let first_raster = rasterise(&first_scene, &first).expect("first raster");
    let second_raster = rasterise(&second_scene, &second).expect("second raster");

    assert!(!first_raster.texels.is_empty());
    assert!(!second_raster.texels.is_empty());
    for texel in &first_raster.texels {
        let triangle = first_raster.triangles[texel.triangle as usize];
        assert_eq!(first_scene.meshes[triangle.mesh as usize].name, "floor");
    }
    for texel in &second_raster.texels {
        let triangle = second_raster.triangles[texel.triangle as usize];
        assert_eq!(
            second_scene.meshes[triangle.mesh as usize].name,
            "wall_east"
        );
    }

    // The ceiling's material carries no textures, so its light-map set may
    // be 0 without tripping the texture audit.
    let mut ceiling = first.clone();
    ceiling.targets = vec!["ceiling".to_owned()];
    let mut ceiling_uv0 = ceiling.clone();
    ceiling_uv0.uv_set = 0;
    let uv0_scene = Scene::load(&path, &ceiling_uv0).expect("uv set 0");
    let uv1_scene = Scene::load(&path, &ceiling).expect("uv set 1");
    let uv0_raster = rasterise(&uv0_scene, &ceiling_uv0).expect("uv set 0 raster");
    let uv1_raster = rasterise(&uv1_scene, &ceiling).expect("uv set 1 raster");
    let uv_0: Vec<u32> = uv0_raster.texels.iter().map(|texel| texel.page).collect();
    let uv_1: Vec<u32> = uv1_raster.texels.iter().map(|texel| texel.page).collect();
    assert_ne!(uv_0, uv_1, "the UV set must change the raster output");
}

#[test]
fn a_target_outside_the_atlas_has_no_texels() {
    let scene = Scene {
        meshes: vec![mesh(
            "panel",
            0.0,
            true,
            vec![[2.0, 2.0], [3.0, 2.0], [2.0, 3.0]],
        )],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let page = Page {
        name: "test".to_owned(),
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
        filter: crate::texture::TextureFilter::Level0EncodedBilinear,
    };

    let raster = rasterise(&scene, &page).expect("raster");
    assert!(raster.texels.is_empty());
}

fn small_page(width: u32, height: u32, targets: &[&str]) -> Page {
    Page {
        name: "test".to_owned(),
        width,
        height,
        uv_set: 1,
        sampled_sizes: Vec::new(),
        chart_margin_texels: Default::default(),
        targets: targets.iter().map(|name| (*name).to_owned()).collect(),
        blockers: Vec::new(),
        no_shadow_cast: Vec::new(),
        light_groups: Vec::new(),
        placement: None,
        filter: crate::texture::TextureFilter::Level0EncodedBilinear,
    }
}

fn audit_page_at(scene: &Scene, raster: &Rasterised, size: u32) -> PageAudit {
    PageAudit {
        sizes: vec![audit_size(scene, raster, size, MARGIN_TEXELS)],
        zero_area: raster.zero_area.clone(),
    }
}

#[test]
fn a_texel_whose_centre_is_inside_is_claimed() {
    // All four sub-samples of texel (7, 0) fall outside this triangle, but
    // its centre is inside. The centre claim must keep the texel, and the
    // stored barycentrics must name the centre rather than a sub-sample.
    let uv = [[0.961045, 0.02], [0.02, 0.749911], [0.6845201, 0.6279915]];
    let scene = Scene {
        meshes: vec![mesh("panel", 0.0, true, uv.to_vec())],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let page = small_page(8, 13, &["panel"]);
    let centre = Vec2::new(7.5 / 8.0, 0.5 / 13.0);
    assert!(barycentric(centre, uv[0], uv[1], uv[2]).is_some());
    for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
        let sample = Vec2::new((7.0 + sx) / 8.0, sy / 13.0);
        assert!(
            barycentric(sample, uv[0], uv[1], uv[2]).is_none(),
            "sub-sample ({sx}, {sy}) unexpectedly lies inside"
        );
    }

    let raster = rasterise(&scene, &page).expect("raster");
    assert!(raster.is_covered(7, 0));
    let texel = raster
        .texels
        .iter()
        .find(|texel| texel.page == 7)
        .expect("the centre claims the texel");
    assert_eq!(texel.triangle, 0);

    let first = (texel.bary & 0xffff) as f32 / 65535.0;
    let second = (texel.bary >> 16) as f32 / 65535.0;
    let third = 1.0 - first - second;
    let reconstructed = Vec2::new(
        third * uv[0][0] + first * uv[1][0] + second * uv[2][0],
        third * uv[0][1] + first * uv[1][1] + second * uv[2][1],
    );
    assert!(
        (reconstructed - centre).length() < 1e-4,
        "the stored barycentrics name {reconstructed:?}, not the centre {centre:?}"
    );
}

#[test]
fn a_sub_texel_triangle_claims_its_centroid_texel() {
    // This triangle's light-map area is tiny but not zero. No texel centre
    // or sub-sample falls inside it, so the centroid fallback must keep it.
    // The sampled point is the triangle's closest point to the texel
    // centre, not the centroid: the centre is far outside the tiny
    // triangle and the clamped barycentrics land on the nearest edge.
    let uv = [[0.50, 0.50], [0.501, 0.50], [0.50, 0.501]];
    let scene = Scene {
        meshes: vec![mesh("panel", 0.0, true, uv.to_vec())],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let page = small_page(8, 8, &["panel"]);

    let raster = rasterise(&scene, &page).expect("raster");
    assert_eq!(raster.texels.len(), 1);
    let texel = raster.texels[0];
    assert_eq!(texel.triangle, 0);
    assert_eq!(texel.page, 4 * 8 + 4);
    assert!(raster.is_covered(4, 4));

    let first = (texel.bary & 0xffff) as f32 / 65535.0;
    let second = (texel.bary >> 16) as f32 / 65535.0;
    let third = 1.0 - first - second;
    let reconstructed = Vec2::new(
        third * uv[0][0] + first * uv[1][0] + second * uv[2][0],
        third * uv[0][1] + first * uv[1][1] + second * uv[2][1],
    );
    // The closest point is the midpoint of the B-C edge.
    let closest = Vec2::new((uv[1][0] + uv[2][0]) / 2.0, (uv[1][1] + uv[2][1]) / 2.0);
    assert!(
        (reconstructed - closest).length() < 1e-4,
        "the stored barycentrics name {reconstructed:?}, not the closest point {closest:?}"
    );
    assert!(
        third < 1e-3,
        "the clamped point lies on the edge, not at the centroid"
    );
    assert!((first - 0.5).abs() < 1e-3 && (second - 0.5).abs() < 1e-3);

    let audit = audit_page_at(&scene, &raster, 8);
    assert!(
        audit.zero_area.is_empty(),
        "a sub-texel triangle is not a zero-area fault"
    );
    assert_eq!(audit.charts(8), 1);
}

#[test]
fn a_centroid_claim_samples_the_closest_point_to_the_texel_centre() {
    // The triangle's centroid is in texel (4, 4) but the texel centre is
    // just outside across the hypotenuse. The chart claim must stay, and
    // the sampled point must be the closest point on the triangle (the
    // midpoint of the hypotenuse), not the centroid.
    let uv = [[0.50, 0.50], [0.60, 0.50], [0.50, 0.60]];
    let positions = [[0.50, 0.50, 0.0], [0.60, 0.50, 0.0], [0.50, 0.60, 0.0]];
    let scene = Scene {
        meshes: vec![panel("wall", positions, uv, 0)],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let page = small_page(8, 8, &["wall"]);
    let raster = rasterise(&scene, &page).expect("raster");

    assert!(
        raster.is_covered(4, 4),
        "the centroid keeps the chart texel"
    );
    let texel = raster
        .texels
        .iter()
        .find(|texel| texel.page == 4 * 8 + 4)
        .expect("the centroid claim samples the texel");
    assert_eq!(texel.triangle, 0);

    let first = (texel.bary & 0xffff) as f32 / 65535.0;
    let second = (texel.bary >> 16) as f32 / 65535.0;
    let third = 1.0 - first - second;
    let reconstructed = Vec2::new(
        third * uv[0][0] + first * uv[1][0] + second * uv[2][0],
        third * uv[0][1] + first * uv[1][1] + second * uv[2][1],
    );
    let closest = Vec2::new(0.55, 0.55);
    assert!(
        (reconstructed - closest).length() < 1e-4,
        "the stored barycentrics name {reconstructed:?}, not the closest point {closest:?}"
    );
    assert!(third < 1e-3, "the closest point lies on the hypotenuse");
    assert!((first - 0.5).abs() < 1e-3 && (second - 0.5).abs() < 1e-3);
}

#[test]
fn the_closest_point_is_the_perpendicular_foot_in_a_sliver() {
    // The barycentric clamp gives the cevian foot near the far vertex;
    // the true closest point is the perpendicular foot on the long edge.
    let a = [0.0, 0.0];
    let b = [10.0, 0.0];
    let c = [0.0, 0.001];
    let point = Vec2::new(3.3125, 0.0625);
    let weights = raw_weights(point, a, b, c).expect("the raw weights");
    assert!(weights[0] < 0.0, "the premise: {weights:?}");

    let bary = closest_barycentric(point, a, b, c).expect("the closest point");
    let reconstructed = Vec2::new(
        bary[0] * a[0] + bary[1] * b[0] + bary[2] * c[0],
        bary[0] * a[1] + bary[1] * b[1] + bary[2] * c[1],
    );
    let foot = Vec2::new(3.3125, 0.000_668_75);
    assert!(
        (reconstructed - foot).length() < 1e-4,
        "the closest point is {reconstructed:?}, not the perpendicular foot {foot:?}"
    );
    assert!((bary[0]).abs() < 1e-4);
    assert!((bary[1] - 0.33125).abs() < 1e-4 && (bary[2] - 0.66875).abs() < 1e-4);
    // The clamp lands near the far vertex, about 3.3 UV units away.
    assert!((reconstructed - Vec2::new(0.052_7, 0.000_995)).length() > 3.0);
}

#[test]
fn the_closest_point_is_the_perpendicular_foot_in_a_scalene_triangle() {
    let a = [0.0, 0.0];
    let b = [1.0, 0.0];
    let c = [0.2, 0.8];
    let point = Vec2::new(0.9, 0.5);
    let bary = closest_barycentric(point, a, b, c).expect("the closest point");
    let reconstructed = Vec2::new(
        bary[0] * a[0] + bary[1] * b[0] + bary[2] * c[0],
        bary[0] * a[1] + bary[1] * b[1] + bary[2] * c[1],
    );
    let foot = Vec2::new(0.7, 0.3);
    assert!(
        (reconstructed - foot).length() < 1e-4,
        "the closest point is {reconstructed:?}, not {foot:?}"
    );
    assert!((bary[0]).abs() < 1e-4);
    assert!((bary[1] - 0.625).abs() < 1e-4 && (bary[2] - 0.375).abs() < 1e-4);
    let edge = Vec2::new(c[0] - b[0], c[1] - b[1]);
    assert!(
        (point - reconstructed).dot(edge).abs() < 1e-4,
        "the residual is not perpendicular to the B-C edge"
    );
}

#[test]
fn a_point_just_outside_takes_the_edge_foot_not_the_clamped_point() {
    // The point sits eight tenths of a millionth of a UV unit below the
    // B-C edge, inside the tolerance the old inside test allowed. The
    // true foot is on that edge; clamping the negative A weight alone
    // would move the stored point along the A-C weights instead.
    let a = [2.0, 1.0];
    let b = [0.0, 0.0];
    let c = [2.0, 0.0];
    let point = Vec2::new(1.0, -8.0e-7);
    let raw = raw_weights(point, a, b, c).expect("the raw weights");
    assert!(
        raw[0] < 0.0 && raw[0] > -1e-6,
        "the premise: the point is just outside: {raw:?}"
    );
    assert!(
        barycentric(point, a, b, c).is_none(),
        "the inside test must reject a negative weight"
    );

    let bary = closest_barycentric(point, a, b, c).expect("the closest point");
    assert!(
        bary.iter().all(|weight| *weight >= 0.0),
        "the closest point holds a negative weight: {bary:?}"
    );
    assert!(bary[0].abs() < 1e-7, "the point lies on the edge: {bary:?}");
    let reconstructed = Vec2::new(
        bary[0] * a[0] + bary[1] * b[0] + bary[2] * c[0],
        bary[0] * a[1] + bary[1] * b[1] + bary[2] * c[1],
    );
    assert!(
        (reconstructed - Vec2::new(1.0, 0.0)).length() < 1e-7,
        "the closest point is {reconstructed:?}, not the edge foot"
    );

    let clamped = Vec2::new(raw[1] * b[0] + raw[2] * c[0], raw[1] * b[1] + raw[2] * c[1]);
    assert!(
        (reconstructed - clamped).length() > 5e-7,
        "the stored point is the clamped point {clamped:?}, not the foot"
    );
}

#[test]
fn a_two_negative_point_can_still_closest_an_edge() {
    // Two negative weights do not imply the vertex: the true closest
    // point is on the C-A edge, while the clamp returns vertex A.
    let a = [0.0, 0.0];
    let b = [1.0, 0.0];
    let c = [-0.9, 0.1];
    let point = Vec2::new(-0.2, -0.05);
    let weights = raw_weights(point, a, b, c).expect("the raw weights");
    assert!(
        weights[1] < 0.0 && weights[2] < 0.0,
        "the premise: {weights:?}"
    );

    let bary = closest_barycentric(point, a, b, c).expect("the closest point");
    let reconstructed = Vec2::new(
        bary[0] * a[0] + bary[1] * b[0] + bary[2] * c[0],
        bary[0] * a[1] + bary[1] * b[1] + bary[2] * c[1],
    );
    let foot = Vec2::new(-0.192, 0.021_34);
    assert!(
        (reconstructed - foot).length() < 1e-3,
        "the closest point is {reconstructed:?}, not {foot:?}"
    );
    assert!((bary[1]).abs() < 1e-4, "the point is on the C-A edge");
    assert!((bary[0] - 0.786_585).abs() < 1e-3 && (bary[2] - 0.213_415).abs() < 1e-3);
}

#[test]
fn a_two_negative_point_can_closest_the_vertex() {
    // The right-angle vertex region: both negative weights, and the true
    // closest point is the vertex A.
    let a = [0.0, 0.0];
    let b = [1.0, 0.0];
    let c = [0.0, 1.0];
    let point = Vec2::new(-0.1, -0.1);
    let weights = raw_weights(point, a, b, c).expect("the raw weights");
    assert!(
        weights[1] < 0.0 && weights[2] < 0.0,
        "the premise: {weights:?}"
    );

    let bary = closest_barycentric(point, a, b, c).expect("the closest point");
    let reconstructed = Vec2::new(
        bary[0] * a[0] + bary[1] * b[0] + bary[2] * c[0],
        bary[0] * a[1] + bary[1] * b[1] + bary[2] * c[1],
    );
    assert!((reconstructed - Vec2::ZERO).length() < 1e-4);
    assert!((bary[0] - 1.0).abs() < 1e-4 && bary[1].abs() < 1e-4 && bary[2].abs() < 1e-4);
}

#[test]
fn a_centroid_claim_and_a_centre_claim_overlap_in_both_orders() {
    // The tiny chart's centroid texel is also the large chart's centre
    // texel. Whichever triangle runs first, the pair must be recorded.
    let tiny = vec![[0.50, 0.50], [0.501, 0.50], [0.50, 0.501]];
    let large = vec![[0.4, 0.4], [0.9, 0.4], [0.4, 0.9]];
    for (label, first, second) in [
        ("large first", &large, &tiny),
        ("tiny first", &tiny, &large),
    ] {
        let scene = Scene {
            meshes: vec![
                mesh("first", 0.0, true, first.clone()),
                mesh("second", 0.0, true, second.clone()),
            ],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(8, 8, &["first", "second"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        assert_eq!(audit.overlaps.len(), 1, "{label}: {:?}", audit.overlaps);
        let overlap = audit.overlaps[0];
        assert_eq!((overlap.first, overlap.second), (0, 1), "{label}");
        assert!(overlap.texels >= 1, "{label}");
    }
}

#[test]
fn a_large_chart_and_a_sliver_share_is_allowed() {
    // The large island claims texel (4, 5). The tiny island is outside its
    // UV area but its centroid falls in that texel. The allowance is
    // one-sided: the large triangle may be well above one square texel as
    // long as the sliver is below it.
    let uvs = vec![
        [0.4, 0.4],
        [0.9, 0.4],
        [0.4, 0.9],
        [0.613, 0.729],
        [0.617, 0.729],
        [0.613, 0.733],
    ];
    let positions = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.01, 0.0, 1.0],
        [0.0, 0.01, 1.0],
    ];
    let scene = Scene {
        meshes: vec![two_triangle_mesh(positions, uvs)],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = small_page(8, 8, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
    assert!(audit.overlaps.is_empty(), "{:?}", audit.overlaps);
    let shares = audit.sub_texel_shares.expect("the share is recorded");
    assert_eq!(shares.count, 1);
    assert!(
        (shares.worst_uv_area - 0.000512).abs() < 1e-8,
        "{}",
        shares.worst_uv_area
    );
    assert!(
        (shares.worst_larger_area - 8.0).abs() < 1e-4,
        "{}",
        shares.worst_larger_area
    );
    assert!(shares.worst_gap > 0.0, "{}", shares.worst_gap);
}

#[test]
fn a_sub_texel_same_mesh_share_is_allowed() {
    // Two tiny triangles of one engine mesh, in different UV islands.
    // Neither covers a texel centre, so both centroids fall in texel
    // (4, 4) on an 8 x 8 page. The share is resolution rounding.
    let uvs = vec![
        [0.55, 0.55],
        [0.56, 0.55],
        [0.55, 0.56],
        [0.57, 0.57],
        [0.58, 0.57],
        [0.57, 0.58],
    ];
    let positions = vec![
        [0.0, 0.0, 0.0],
        [0.01, 0.0, 0.0],
        [0.0, 0.01, 0.0],
        [0.0, 0.0, 1.0],
        [0.01, 0.0, 1.0],
        [0.0, 0.01, 1.0],
    ];
    let scene = Scene {
        meshes: vec![two_triangle_mesh(positions, uvs)],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = small_page(8, 8, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
    assert!(audit.overlaps.is_empty(), "{:?}", audit.overlaps);
    let shares = audit.sub_texel_shares.expect("the share is recorded");
    assert_eq!(shares.count, 1);
    assert!(
        (shares.worst_uv_area - 0.0032).abs() < 1e-6,
        "{}",
        shares.worst_uv_area
    );
    assert!(
        (shares.worst_larger_area - 0.0032).abs() < 1e-6,
        "{}",
        shares.worst_larger_area
    );
    assert!(
        (shares.worst_gap - 0.169706).abs() < 1e-4,
        "{}",
        shares.worst_gap
    );
}

#[test]
fn a_sub_texel_share_between_two_engine_meshes_is_refused() {
    let uvs = [
        [[0.55, 0.55], [0.56, 0.55], [0.55, 0.56]],
        [[0.57, 0.57], [0.58, 0.57], [0.57, 0.58]],
    ];
    let positions = [
        [[0.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0]],
        [[0.0, 0.0, 1.0], [0.01, 0.0, 1.0], [0.0, 0.01, 1.0]],
    ];
    let scene = Scene {
        meshes: vec![
            panel("first", positions[0], uvs[0], 0),
            panel("second", positions[1], uvs[1], 1),
        ],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = small_page(8, 8, &["first", "second"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
    assert_eq!(audit.overlaps.len(), 1, "{:?}", audit.overlaps);
    assert!(audit.sub_texel_shares.is_none());
}

#[test]
fn a_large_large_non_weld_share_is_refused() {
    // Two different islands of one engine mesh, both at least one square
    // texel at 8 x 8, disjoint interiors, no shared UV edge or vertex and
    // no shared 3D edge. The classifier must reach its final refusal; a
    // regression that returned the share unconditionally fails here.
    let first = Triangle {
        positions: [[0.05, 0.05, 0.0], [0.45, 0.05, 0.0], [0.05, 0.45, 0.0]],
        normals: [[0.0, 0.0, 1.0]; 3],
        uvs: [[0.05, 0.05], [0.45, 0.05], [0.05, 0.45]],
        material: 0,
        mesh: 0,
        group: 0,
    };
    let second = Triangle {
        positions: [[0.55, 0.55, 1.0], [0.95, 0.55, 1.0], [0.55, 0.95, 1.0]],
        normals: [[0.0, 0.0, 1.0]; 3],
        uvs: [[0.55, 0.55], [0.95, 0.55], [0.55, 0.95]],
        material: 0,
        mesh: 1,
        group: 0,
    };
    assert_eq!(
        classify_overlap(&first, &second, false, 8),
        OverlapVerdict::Fault
    );
    assert_eq!(
        classify_overlap(&second, &first, false, 8),
        OverlapVerdict::Fault
    );
}

#[test]
fn the_page_share_record_aggregates_the_sizes() {
    let size = |size, shares| SizeAudit {
        size,
        margin_texels: MARGIN_TEXELS,
        charts: 1,
        sub_texel_shares: shares,
        overlaps: Vec::new(),
        margin_conflicts: Vec::new(),
        models: Vec::new(),
        worst_margin_texels: None,
    };
    let audit = PageAudit {
        sizes: vec![
            size(
                1024,
                Some(SubTexelShares {
                    count: 2,
                    worst_uv_area: 0.2,
                    worst_uv_area_size: 1024,
                    worst_larger_area: 0.6,
                    worst_gap: 0.5,
                    worst_gap_size: 1024,
                }),
            ),
            size(
                2048,
                Some(SubTexelShares {
                    count: 3,
                    worst_uv_area: 0.4,
                    worst_uv_area_size: 2048,
                    worst_larger_area: 0.9,
                    worst_gap: 0.3,
                    worst_gap_size: 2048,
                }),
            ),
            size(4096, None),
        ],
        zero_area: Vec::new(),
    };
    let shares = audit.sub_texel_shares().expect("the page record");
    assert_eq!(shares.count, 5);
    assert_eq!(shares.worst_uv_area, 0.4);
    assert_eq!(shares.worst_uv_area_size, 2048);
    assert_eq!(shares.worst_larger_area, 0.9);
    assert_eq!(shares.worst_gap, 0.3);
    assert_eq!(shares.worst_gap_size, 2048);
    assert!(PageAudit::default().sub_texel_shares().is_none());
}

#[test]
fn two_charts_one_empty_texel_apart_at_2048_fail_the_margin() {
    let scene = chart_scene();
    // One empty column separates the two chart blocks, so the distance is
    // two texel steps and the pair is well inside the 8-texel margin.
    let raster = chart_raster(2048, 2048, &[(10, 10, 0), (13, 10, 1)]);
    let audit = audit_size(&scene, &raster, 2048, MARGIN_TEXELS);
    assert_eq!(audit.margin_conflicts.len(), 1);
    assert_eq!(audit.margin_conflicts[0].distance, 2);
}

#[test]
fn a_sub_sample_only_texel_is_not_chart() {
    // The large triangle's centre misses texel (6, 2) but a sub-sample
    // reaches it. The sub-sample is the internal shading fallback, not a
    // chart claim.
    let uvs = vec![
        [0.40977886, 0.6265412],
        [0.6703892, 0.68303543],
        [0.8599608, 0.10520345],
    ];
    let scene = Scene {
        meshes: vec![mesh("panel", 0.0, true, uvs.clone())],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let page = small_page(8, 8, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    assert!(!raster.is_covered(6, 2), "a sub-sample is not chart");
    let texel = raster
        .texels
        .iter()
        .find(|texel| texel.page == 2 * 8 + 6)
        .expect("the shading fallback still emits the point");
    assert_eq!(texel.triangle, 0);

    let first = (texel.bary & 0xffff) as f32 / 65535.0;
    let second = (texel.bary >> 16) as f32 / 65535.0;
    let third = 1.0 - first - second;
    let reconstructed = Vec2::new(
        third * uvs[0][0] + first * uvs[1][0] + second * uvs[2][0],
        third * uvs[0][1] + first * uvs[1][1] + second * uvs[2][1],
    );
    let centre = Vec2::new(6.5 / 8.0, 2.5 / 8.0);
    let expected = closest_barycentric(centre, uvs[0], uvs[1], uvs[2]).expect("the closest point");
    let closest = Vec2::new(
        expected[0] * uvs[0][0] + expected[1] * uvs[1][0] + expected[2] * uvs[2][0],
        expected[0] * uvs[0][1] + expected[1] * uvs[1][1] + expected[2] * uvs[2][1],
    );
    assert!(
        (reconstructed - closest).length() < 1e-4,
        "the stored barycentrics name {reconstructed:?}, not the closest point {closest:?}"
    );
    assert!(!raster.is_covered(6, 2), "the chart bit stays false");
}

#[test]
fn a_centre_on_a_shared_edge_counts_once() {
    let uvs = vec![
        [0.2, 0.3125],
        [0.6, 0.3125],
        [0.4, 0.6],
        [0.2, 0.3125],
        [0.4, 0.1],
        [0.6, 0.3125],
    ];
    let positions = vec![
        [0.2, 0.3125, 0.0],
        [0.6, 0.3125, 0.0],
        [0.4, 0.6, 0.0],
        [0.2, 0.3125, 0.0],
        [0.4, 0.1, 0.0],
        [0.6, 0.3125, 0.0],
    ];
    let scene = Scene {
        meshes: vec![two_triangle_mesh(positions, uvs)],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = small_page(8, 8, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let texel = 2 * 8 + 2;
    assert!(raster.is_covered(2, 2), "the shared-edge centre is chart");
    assert_eq!(
        raster.overlaps.len(),
        1,
        "the later triangle records one pair"
    );
    assert!(raster.overlaps[0].texels >= 1);
    assert_ne!(raster.owners[texel], u32::MAX);
    let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
    assert!(audit.overlaps.is_empty(), "a shared 3D edge is exempt");
}

#[test]
fn a_one_texel_chart_gets_its_centroid() {
    let scene = Scene {
        meshes: vec![mesh(
            "panel",
            0.0,
            true,
            vec![[0.55, 0.55], [0.56, 0.55], [0.55, 0.56]],
        )],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let page = small_page(8, 8, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    assert!(raster.is_covered(4, 4), "the centroid texel is chart");
    assert_eq!(raster.covered_texels(), 1);
    assert!(raster.texels.iter().any(|texel| texel.page == 4 * 8 + 4));
}

#[test]
fn a_large_chart_still_gets_its_centroid() {
    // The chart is 1.68 texels at this page. The engine's chart rule marks
    // every target triangle's centroid, so texel (10, 4) is chart even
    // though no centre falls in it.
    let uv = [
        [0.6287354, 0.02],
        [0.63781863, 0.43624339],
        [0.614059, 0.89402544],
    ];
    let scene = Scene {
        meshes: vec![mesh("panel", 0.0, true, uv.to_vec())],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let page = small_page(16, 10, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    assert!(
        raster.is_covered(10, 4),
        "every target triangle's centroid is chart"
    );
    assert!(raster.texels.iter().any(|texel| texel.page == 4 * 16 + 10));
}

#[test]
fn same_island_sub_texel_triangles_do_not_fail_the_overlap_audit() {
    // Four triangles in one light-map island. The large triangle claims
    // texel (4, 4). The tiny triangle shares that texel by its centroid,
    // but it connects to the large triangle only through the two middle
    // triangles, so the pair shares no edge or vertex and the interiors do
    // not meet. The island test exempts the pair.
    let uvs = vec![
        [0.5, 0.5],
        [0.625, 0.5],
        [0.5, 0.625],
        [0.625, 0.5],
        [0.5, 0.625],
        [0.55, 0.6],
        [0.55, 0.6],
        [0.625, 0.5],
        [0.56, 0.61],
        [0.55, 0.6],
        [0.56, 0.61],
        [0.552, 0.608],
    ];
    let positions = vec![
        [5.0, 5.0, 0.0],
        [6.25, 5.0, 0.0],
        [5.0, 6.25, 0.0],
        [6.25, 5.0, 0.0],
        [5.0, 6.25, 0.0],
        [5.5, 6.0, 0.0],
        [5.5, 6.0, 0.0],
        [6.25, 5.0, 0.0],
        [5.6, 6.1, 0.0],
        [5.5, 6.0, 0.0],
        [5.6, 6.1, 0.0],
        [5.52, 6.08, 0.0],
    ];
    let scene = Scene {
        meshes: vec![Mesh {
            name: "panel".to_owned(),
            normals: vec![[0.0, 0.0, 1.0]; 12],
            positions,
            light_uvs: uvs,
            material_uvs: Vec::new(),
            indices: (0..12).collect(),
            material: 0,
            target: true,
            blocker: false,
            casts_shadow: true,
            group: 0,
        }],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 4,
    };
    let page = small_page(8, 8, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_page_at(&scene, &raster, 8);
    assert!(
        audit.is_clean(),
        "{:?}",
        audit_faults(&audit, &scene, &raster)
    );
    // One island's own rounding is accepted without a record. Only the parts
    // of different islands are counted as shares.
    assert!(!raster.overlaps.is_empty());
    assert!(audit.sizes[0].sub_texel_shares.is_none());
}

#[test]
fn two_primitives_of_one_engine_mesh_pass_the_margin() {
    // Both flattened primitives belong to one glTF node, so the engine sees
    // one mesh; its own parts are not held apart by the margin.
    let mut scene = chart_scene();
    scene.meshes[1].group = scene.meshes[0].group;
    let raster = chart_raster(2048, 2048, &[(10, 10, 0), (13, 10, 1)]);
    let audit = audit_size(&scene, &raster, 2048, MARGIN_TEXELS);
    assert!(
        audit.margin_conflicts.is_empty(),
        "{:?}",
        audit.margin_conflicts
    );
}

#[test]
fn a_declared_margin_is_used_at_its_size() {
    // A 7-texel gap passes a declared 7 and fails the default 8.
    let scene = chart_scene();
    let raster = chart_raster(4096, 4096, &[(10, 10, 0), (18, 10, 1)]);
    let declared = audit_size(&scene, &raster, 4096, 7.0);
    assert!(
        declared.margin_conflicts.is_empty(),
        "{:?}",
        declared.margin_conflicts
    );
    let default = audit_size(&scene, &raster, 4096, MARGIN_TEXELS);
    assert_eq!(default.margin_conflicts.len(), 1);
    assert_eq!(default.margin_texels, MARGIN_TEXELS);
}

#[test]
fn a_per_size_margin_map_passes_each_size() {
    let scene = chart_scene();
    for (size, second, margin) in [(4096, 18, 7.0), (2048, 15, 4.0), (1024, 13, 2.0)] {
        let raster = chart_raster(size, size, &[(10, 10, 0), (second, 10, 1)]);
        let audit = audit_size(&scene, &raster, size, margin);
        assert!(
            audit.margin_conflicts.is_empty(),
            "size {size}: {:?}",
            audit.margin_conflicts
        );
        assert_eq!(audit.margin_texels, margin);
    }
}

#[test]
fn an_overlapping_chart_is_found() {
    let mut first = mesh("first", 0.0, true, vec![[0.1, 0.1], [0.9, 0.1], [0.1, 0.9]]);
    let mut second = mesh(
        "second",
        0.0,
        true,
        vec![[0.11, 0.11], [0.89, 0.11], [0.11, 0.89]],
    );
    first.material = 2;
    second.material = 3;
    second.group = first.group + 1;
    let scene = Scene {
        meshes: vec![first, second],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = small_page(64, 64, &["first", "second"]);

    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_page_at(&scene, &raster, 64);
    assert!(!audit.sizes[0].overlaps.is_empty(), "the charts overlap");
    assert_eq!(audit.sizes[0].overlaps[0].first, 0);
    assert_eq!(audit.sizes[0].overlaps[0].second, 1);
    let faults = audit_faults(&audit, &scene, &raster);
    assert_eq!(faults.len(), 1);
    assert_eq!(faults[0].nodes, ["first", "second"]);
    assert!(
        faults[0]
            .message
            .starts_with("at 64 texels: first (material 2) and second (material 3) overlap;"),
        "{}",
        faults[0].message
    );
    assert_eq!(audit.chart_overlaps(), 1);
}

#[test]
fn a_visible_triangle_without_light_map_area_is_found() {
    let scene = Scene {
        meshes: vec![mesh("panel", 0.0, true, vec![[0.5, 0.5]; 3])],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let page = small_page(8, 8, &["panel"]);

    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_page_at(&scene, &raster, 8);
    assert_eq!(audit.zero_area.len(), 1);
    assert_eq!(audit.zero_area[0].triangle, 0);
    let faults = audit_faults(&audit, &scene, &raster);
    assert_eq!(
        faults[0].message,
        "panel (material 0) has 1 triangle(s) with no light-map area, first triangle 0"
    );
    assert_eq!(faults[0].nodes, ["panel"]);
}

#[test]
fn a_collinear_triangle_is_not_a_chart_fault() {
    let mut panel = mesh("panel", 0.0, true, vec![[0.5, 0.5]; 3]);
    panel.positions = vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
    let scene = Scene {
        meshes: vec![panel],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let page = small_page(8, 8, &["panel"]);

    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_page_at(&scene, &raster, 8);
    assert!(audit.zero_area.is_empty());
    assert_eq!(raster.degenerate_triangles, 1);
}

#[test]
fn a_collapsed_target_still_covers_its_light_map_island() {
    let mut panel = mesh("panel", 0.0, true, vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]);
    panel.positions = vec![[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let scene = Scene {
        meshes: vec![panel],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let page = small_page(8, 8, &["panel"]);

    let raster = rasterise(&scene, &page).expect("raster");
    assert_eq!(raster.degenerate_triangles, 1);
    assert_eq!(raster.texels.len(), 36);
    assert!(raster.texels.iter().all(|texel| texel.triangle == 0));
    assert_eq!(raster.islands[0], u32::MAX);
    for texel in &raster.texels {
        let index = texel.page as usize;
        assert_ne!(raster.covered[index / 8] & (1 << (index % 8)), 0);
        assert_eq!(raster.owners[index], 0);
    }
}

/// A raster with two 2 x 2 chart blocks whose owners name triangles 0 and 1.
fn chart_raster(width: u32, height: u32, blocks: &[(u32, u32, u32)]) -> Rasterised {
    let cells = width as usize * height as usize;
    let mut covered = vec![0_u8; cells.div_ceil(8)];
    let mut owners = vec![u32::MAX; cells];
    let mut texels = Vec::new();
    for &(x0, y0, triangle) in blocks {
        for y in y0..y0 + 2 {
            for x in x0..x0 + 2 {
                let index = (y * width + x) as usize;
                covered[index / 8] |= 1 << (index % 8);
                owners[index] = triangle;
                texels.push(Texel {
                    page: y * width + x,
                    triangle,
                    bary: 0,
                });
            }
        }
    }
    let triangle = |material: u32, mesh: u32| Triangle {
        positions: [[0.0; 3]; 3],
        normals: [[0.0; 3]; 3],
        uvs: [[0.0; 2]; 3],
        material,
        mesh,
        group: mesh,
    };
    Rasterised {
        width,
        height,
        triangles: vec![triangle(2, 0), triangle(3, 1)],
        texels,
        covered,
        mesh_triangle_start: vec![0, 1],
        mirrored_triangles: 0,
        degenerate_triangles: 0,
        owners,
        islands: vec![0, 1],
        overlaps: Vec::new(),
        zero_area: Vec::new(),
    }
}

fn chart_scene() -> Scene {
    let mut first = mesh("first", 0.0, true, Vec::new());
    let mut second = mesh("second", 1.0, true, Vec::new());
    first.group = 0;
    second.group = 1;
    Scene {
        meshes: vec![first, second],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    }
}

#[test]
fn the_covered_share_counts_the_marked_texels() {
    let raster = chart_raster(1024, 1024, &[(10, 10, 0), (13, 10, 1)]);
    assert_eq!(raster.covered_texels(), 8, "two 2 x 2 blocks");
    let share = raster.covered_share();
    let expected = 8.0 / (1024.0 * 1024.0);
    assert!((share - expected).abs() < 1e-12, "{share}");
    assert_eq!(Rasterised::covered_share(&chart_raster(0, 0, &[])), 0.0);
}

#[test]
fn a_sub_sample_edge_texel_does_not_change_the_model_density() {
    // One chart texel plus one sub-sample-only edge texel: the fallback
    // shades both, but the density counts only the chart texel.
    let scene = Scene {
        meshes: vec![mesh(
            "panel",
            0.0,
            true,
            vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
        )],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 1,
    };
    let mut covered = vec![0_u8; 8];
    covered[0] |= 1;
    let mut owners = vec![u32::MAX; 64];
    owners[0] = 0;
    let raster = Rasterised {
        width: 8,
        height: 8,
        triangles: vec![Triangle {
            positions: [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: [[0.0, 0.0, 1.0]; 3],
            uvs: [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            material: 0,
            mesh: 0,
            group: 0,
        }],
        texels: vec![
            Texel {
                page: 0,
                triangle: 0,
                bary: 0,
            },
            Texel {
                page: 1,
                triangle: 0,
                bary: 0,
            },
        ],
        covered,
        mesh_triangle_start: vec![0],
        mirrored_triangles: 0,
        degenerate_triangles: 0,
        owners,
        islands: vec![0],
        overlaps: Vec::new(),
        zero_area: Vec::new(),
    };
    assert_eq!(raster.covered_texels(), 1, "one chart texel");
    assert_eq!(raster.shading_texels(), 2, "one of them sub-sample only");

    let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
    let model = audit
        .models
        .iter()
        .find(|model| model.mesh == 0)
        .expect("the panel");
    // One chart texel over the triangle's 0.5 m2, not two shading points.
    assert!((model.density - 2.0).abs() < 1e-9, "{}", model.density);
}

#[test]
fn charts_are_counted_and_a_close_pair_is_found() {
    // The margin is 8 texels at every sampled size. The blocks are two
    // texels apart.
    let scene = chart_scene();
    let raster = chart_raster(1024, 1024, &[(10, 10, 0), (13, 10, 1)]);
    let audit = audit_size(&scene, &raster, 1024, MARGIN_TEXELS);
    assert_eq!(audit.charts, 2);
    assert_eq!(audit.margin_conflicts.len(), 1);
    let conflict = audit.margin_conflicts[0];
    assert_eq!(conflict.distance, 2);
    assert_eq!(conflict.first_triangle, 0);
    assert_eq!(conflict.second_triangle, 1);
    assert_eq!(conflict.first_material, 2);
    assert_eq!(conflict.second_material, 3);
    let page = audit_page_at(&scene, &raster, 1024);
    let faults = audit_faults(&page, &scene, &raster);
    assert_eq!(faults.len(), 1);
    assert!(
        faults[0].message.contains(
            "are 2 texel(s) apart, closer than the 8-texel margin; 1 chart pair(s), first at triangles 0 and 1"
        ),
        "{}",
        faults[0].message
    );
}

#[test]
fn a_pair_that_passes_at_2048_fails_at_1024() {
    // Eight texels apart at 2048 equals the margin; the same layout is four
    // texels apart at 1024 and fails.
    let scene = chart_scene();
    let at_2048 = chart_raster(2048, 2048, &[(10, 10, 0), (19, 10, 1)]);
    let audit_2048 = audit_size(&scene, &at_2048, 2048, MARGIN_TEXELS);
    assert!(audit_2048.margin_conflicts.is_empty());

    let at_1024 = chart_raster(1024, 1024, &[(5, 5, 0), (10, 5, 1)]);
    let audit_1024 = audit_size(&scene, &at_1024, 1024, MARGIN_TEXELS);
    assert_eq!(audit_1024.margin_conflicts.len(), 1);
    assert_eq!(audit_1024.margin_conflicts[0].distance, 4);
    let model = audit_1024
        .models
        .iter()
        .find(|model| model.mesh == 0)
        .expect("the first model");
    assert!((model.worst_margin_texels.expect("a margin") - 4.0).abs() < 1e-6);
}

#[test]
fn the_demo_page_passes_the_shipped_audit() {
    let bake = BakeDescription::load(demo_dir().join("demo-room.bake.json")).expect("bake");
    let scene = Scene::load(demo_dir().join("demo-room.glb"), &bake.pages[0]).expect("scene");
    let mut page = bake.pages[0].clone();
    page.width = 2048;
    page.height = 2048;

    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_page_at(&scene, &raster, 2048);
    assert!(
        audit.is_clean(),
        "{:?}",
        audit_faults(&audit, &scene, &raster)
    );
    assert!(audit.charts(2048) > 0);
    let models = audit.models(2048);
    assert!(!models.is_empty());
    assert!(models.iter().any(|model| model.density > 0.0));
}

#[test]
fn charts_farther_than_the_margin_are_clean() {
    let scene = chart_scene();
    let raster = chart_raster(1024, 1024, &[(10, 10, 0), (30, 10, 1)]);
    let audit = audit_size(&scene, &raster, 1024, MARGIN_TEXELS);
    assert_eq!(audit.charts, 2);
    assert!(audit.margin_conflicts.is_empty());
}

fn stacked_scene(name: &str) -> Scene {
    let uvs = vec![[0.1, 0.1], [0.9, 0.1], [0.1, 0.9]];
    Scene {
        meshes: vec![
            mesh("first", 0.0, true, uvs.clone()),
            mesh(name, 0.0, true, uvs),
        ],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    }
}

#[test]
fn stacked_meshes_at_one_placement_are_found() {
    let scene = stacked_scene("second");
    let page = small_page(64, 64, &["first", "second"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_size(&scene, &raster, 64, MARGIN_TEXELS);
    assert_eq!(audit.overlaps.len(), 1);
    assert_eq!(audit.overlaps[0].first, 0);
    assert_eq!(audit.overlaps[0].second, 1);
}

#[test]
fn one_mesh_instanced_twice_at_one_placement_is_found() {
    let scene = stacked_scene("first");
    let page = small_page(64, 64, &["first"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_size(&scene, &raster, 64, MARGIN_TEXELS);
    assert_eq!(audit.overlaps.len(), 1);
    assert_eq!(audit.overlaps[0].first, 0);
    assert_eq!(audit.overlaps[0].second, 1);
}

fn two_triangle_mesh(positions: Vec<[f32; 3]>, uvs: Vec<[f32; 2]>) -> Mesh {
    Mesh {
        name: "panel".to_owned(),
        normals: vec![[0.0, 0.0, 1.0]; positions.len()],
        positions,
        light_uvs: uvs,
        material_uvs: Vec::new(),
        indices: vec![0, 1, 2, 3, 4, 5],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group: 0,
    }
}

/// One single-triangle primitive in one engine mesh.
fn panel(name: &str, positions: [[f32; 3]; 3], uvs: [[f32; 2]; 3], group: u32) -> Mesh {
    Mesh {
        name: name.to_owned(),
        normals: vec![[0.0, 0.0, 1.0]; 3],
        positions: positions.to_vec(),
        light_uvs: uvs.to_vec(),
        material_uvs: Vec::new(),
        indices: vec![0, 1, 2],
        material: 0,
        target: true,
        blocker: false,
        casts_shadow: true,
        group,
    }
}

/// One chart split across two primitives of one engine mesh.
fn seam_scene() -> Scene {
    Scene {
        meshes: vec![
            panel(
                "first",
                [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
                0,
            ),
            panel(
                "second",
                [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
                [[1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                0,
            ),
        ],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    }
}

fn two_triangle_audit(positions: Vec<[f32; 3]>, uvs: Vec<[f32; 2]>) -> (Rasterised, SizeAudit) {
    let scene = Scene {
        meshes: vec![two_triangle_mesh(positions, uvs)],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = small_page(64, 64, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_size(&scene, &raster, 64, MARGIN_TEXELS);
    (raster, audit)
}

#[test]
fn a_uv_weld_across_distinct_3d_positions_is_a_fault() {
    // The triangles share the UV edge (1,0)-(0,1) but lie on different
    // planes. The UV interiors are disjoint; only the shared light-map edge
    // claims texel centres together. The UV-only weld must not make them
    // one island.
    let uvs = vec![
        [0.0, 0.0],
        [1.0, 0.0],
        [0.0, 1.0],
        [1.0, 0.0],
        [0.0, 1.0],
        [1.0, 1.0],
    ];
    let positions = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 0.0, 1.0],
        [0.0, 1.0, 1.0],
        [1.0, 1.0, 1.0],
    ];
    let (raster, audit) = two_triangle_audit(positions, uvs);
    assert_ne!(
        raster.islands[0], raster.islands[1],
        "a UV-only weld is not one island"
    );
    assert_eq!(
        audit.overlaps.len(),
        1,
        "the shared texel claims are refused"
    );
}

#[test]
fn a_sub_texel_uv_only_weld_is_allowed_and_recorded() {
    // Both triangles are below one square texel at the sampled size and
    // share a texel, but their shared UV edge is not a shared 3D edge. The
    // one-sided allowance records the sub-texel weld; it is not a fault.
    let uvs = vec![
        [0.5, 0.5],
        [0.56, 0.5],
        [0.5, 0.56],
        [0.56, 0.5],
        [0.5, 0.56],
        [0.56, 0.56],
    ];
    let positions = vec![
        [0.5, 0.5, 0.0],
        [0.56, 0.5, 0.0],
        [0.5, 0.56, 0.0],
        [0.56, 0.5, 1.0],
        [0.5, 0.56, 1.0],
        [0.56, 0.56, 1.0],
    ];
    let scene = Scene {
        meshes: vec![two_triangle_mesh(positions, uvs)],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = small_page(8, 8, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
    assert!(audit.overlaps.is_empty(), "{:?}", audit.overlaps);
    let shares = audit.sub_texel_shares.expect("the weld is recorded");
    assert_eq!(shares.count, 1);
    assert!((shares.worst_uv_area - 0.1152).abs() < 1e-6);
    assert!((shares.worst_larger_area - 0.1152).abs() < 1e-6);
}

#[test]
fn a_weld_share_is_allowed_at_a_coarse_size_and_refused_at_a_finer_one() {
    // One square split by its diagonal into two UV-only weld triangles.
    // Each triangle is 0.512 square texels at 8 x 8 and 2.048 at 16 x 16,
    // so the smaller triangle crosses the one-texel threshold.
    let side = 0.126_491_1_f32;
    let uvs = vec![
        [0.45, 0.45],
        [0.45 + side, 0.45],
        [0.45 + side, 0.45 + side],
        [0.45, 0.45],
        [0.45 + side, 0.45 + side],
        [0.45, 0.45 + side],
    ];
    let positions = vec![
        [0.45, 0.45, 0.0],
        [0.45 + side, 0.45, 0.0],
        [0.45 + side, 0.45 + side, 0.0],
        [0.45, 0.45, 1.0],
        [0.45 + side, 0.45 + side, 1.0],
        [0.45, 0.45 + side, 1.0],
    ];
    let scene = Scene {
        meshes: vec![two_triangle_mesh(positions, uvs)],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    for (size, allowed) in [(8, true), (16, false)] {
        let page = small_page(size, size, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");
        let audit = audit_size(&scene, &raster, size, MARGIN_TEXELS);
        if allowed {
            assert!(audit.overlaps.is_empty(), "{size}: {:?}", audit.overlaps);
            let shares = audit.sub_texel_shares.expect("the weld is recorded");
            assert!(
                shares.worst_uv_area < 1.0,
                "{size}: {}",
                shares.worst_uv_area
            );
        } else {
            assert!(!audit.overlaps.is_empty(), "{size}: no fault");
            assert!(audit.sub_texel_shares.is_none());
        }
    }
}

#[test]
fn two_centroid_claims_in_one_texel_record_the_pair_in_both_orders() {
    // Both texel centres miss the shared texel, and each triangle's
    // centroid falls in it. The first centroid claims the texel and the
    // second records the pair, so the raw pair comes from two centroid
    // claims, not from a sub-sample. The smaller triangle is below one
    // square texel, so the audit allows the pair as a sub-texel share.
    let large_uvs = [[0.45, 0.45], [0.62, 0.45], [0.45, 0.62]];
    let large_positions = [[0.45, 0.45, 0.0], [0.62, 0.45, 0.0], [0.45, 0.62, 0.0]];
    let tiny_uvs = [[0.53, 0.54], [0.55, 0.54], [0.54, 0.55]];
    let tiny_positions = [[0.53, 0.54, 1.0], [0.55, 0.54, 1.0], [0.54, 0.55, 1.0]];
    for (label, (first, second)) in [
        (
            "large first",
            ((large_positions, large_uvs), (tiny_positions, tiny_uvs)),
        ),
        (
            "tiny first",
            ((tiny_positions, tiny_uvs), (large_positions, large_uvs)),
        ),
    ] {
        let scene = Scene {
            meshes: vec![
                panel("first", first.0, first.1, 0),
                panel("second", second.0, second.1, 0),
            ],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(8, 8, &["first", "second"]);
        let raster = rasterise(&scene, &page).expect("raster");
        assert_eq!(
            raster.overlaps.len(),
            1,
            "{label}: the raw pair is recorded"
        );
        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        assert!(audit.overlaps.is_empty(), "{label}: {:?}", audit.overlaps);
        let shares = audit.sub_texel_shares.expect("the share is recorded");
        assert_eq!(shares.count, 1, "{label}");
    }
}

#[test]
fn a_single_common_uv_vertex_is_exempt_in_both_orders() {
    // One common UV point, no shared edge, different 3D positions. The
    // pair is recorded raw and exempted by the one-vertex rule.
    let first_uvs = [[0.5, 0.5], [0.56, 0.5], [0.5, 0.56]];
    let first_positions = [[0.5, 0.5, 0.0], [0.56, 0.5, 0.0], [0.5, 0.56, 0.0]];
    let second_uvs = [[0.56, 0.5], [0.60, 0.54], [0.56, 0.58]];
    let second_positions = [[0.56, 0.5, 1.0], [0.60, 0.54, 1.0], [0.56, 0.58, 1.0]];
    for (label, (first, second)) in [
        (
            "first first",
            ((first_positions, first_uvs), (second_positions, second_uvs)),
        ),
        (
            "second first",
            ((second_positions, second_uvs), (first_positions, first_uvs)),
        ),
    ] {
        let scene = Scene {
            meshes: vec![
                panel("first", first.0, first.1, 0),
                panel("second", second.0, second.1, 0),
            ],
            materials: Vec::new(),
            images: Vec::new(),
            triangle_count: 2,
        };
        let page = small_page(8, 8, &["first", "second"]);
        let raster = rasterise(&scene, &page).expect("raster");
        assert_eq!(raster.overlaps.len(), 1, "{label}: raw");
        let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
        assert!(audit.overlaps.is_empty(), "{label}: {:?}", audit.overlaps);
        assert!(audit.sub_texel_shares.is_none(), "{label}: not a share");
    }
}

#[test]
fn a_reversed_sub_texel_uv_only_weld_is_allowed() {
    // The shared UV edge is traversed in the opposite direction. The weld
    // check must match either winding; the sub-texel pair is allowed.
    let uvs = vec![
        [0.5, 0.5],
        [0.56, 0.5],
        [0.5, 0.56],
        [0.5, 0.56],
        [0.56, 0.5],
        [0.56, 0.56],
    ];
    let positions = vec![
        [0.5, 0.5, 0.0],
        [0.56, 0.5, 0.0],
        [0.5, 0.56, 0.0],
        [0.5, 0.56, 1.0],
        [0.56, 0.5, 1.0],
        [0.56, 0.56, 1.0],
    ];
    let scene = Scene {
        meshes: vec![two_triangle_mesh(positions, uvs)],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = small_page(8, 8, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
    assert!(audit.overlaps.is_empty(), "{:?}", audit.overlaps);
    assert_eq!(
        audit.sub_texel_shares.expect("the weld is recorded").count,
        1
    );
}

#[test]
fn a_reversed_large_uv_only_weld_is_a_fault() {
    // The same reversed winding with triangles above one square texel at
    // the sampled size is a fault.
    let uvs = vec![
        [0.0, 0.0],
        [1.0, 0.0],
        [0.0, 1.0],
        [0.0, 1.0],
        [1.0, 0.0],
        [1.0, 1.0],
    ];
    let positions = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 1.0, 1.0],
        [1.0, 0.0, 1.0],
        [1.0, 1.0, 1.0],
    ];
    let (_, audit) = two_triangle_audit(positions, uvs);
    assert_eq!(audit.overlaps.len(), 1, "{:?}", audit.overlaps);
    assert!(audit.sub_texel_shares.is_none());
}

#[test]
fn a_corner_touch_with_overlapping_uv_areas_fails() {
    let uvs = vec![
        [0.1, 0.1],
        [0.9, 0.1],
        [0.1, 0.9],
        [0.1, 0.1],
        [0.9, 0.1],
        [0.1, 0.9],
    ];
    let positions = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 1.0],
        [0.0, 1.0, 1.0],
    ];
    let (_, audit) = two_triangle_audit(positions, uvs);
    assert_eq!(audit.overlaps.len(), 1, "a shared corner does not exempt");
}

#[test]
fn two_adjacent_triangles_sharing_a_3d_edge_pass() {
    let uvs = vec![
        [0.0, 0.0],
        [1.0, 0.0],
        [0.0, 1.0],
        [1.0, 0.0],
        [1.0, 1.0],
        [0.0, 1.0],
    ];
    let positions = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    let (_, audit) = two_triangle_audit(positions, uvs);
    assert!(audit.overlaps.is_empty());
}

#[test]
fn a_chart_split_across_two_primitives_of_one_node_joins_across_the_seam() {
    let scene = seam_scene();
    let page = small_page(64, 64, &["first", "second"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_size(&scene, &raster, 64, MARGIN_TEXELS);
    assert_eq!(raster.islands[0], raster.islands[1]);
    assert!(audit.overlaps.is_empty(), "{:?}", audit.overlaps);
}

/// One usable triangle and one collapsed target triangle that shares a UV
/// edge with it.
fn sliver_scene() -> Scene {
    Scene {
        meshes: vec![Mesh {
            name: "panel".to_owned(),
            normals: vec![[0.0, 0.0, 1.0]; 6],
            positions: vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
            ],
            light_uvs: vec![
                [0.0, 0.0],
                [0.5, 0.0],
                [0.0, 0.5],
                [0.5, 0.0],
                [0.0, 0.5],
                [0.75, 0.75],
            ],
            material_uvs: Vec::new(),
            indices: vec![0, 1, 2, 3, 4, 5],
            material: 0,
            target: true,
            blocker: false,
            casts_shadow: true,
            group: 0,
        }],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    }
}

#[test]
fn a_collapsed_sliver_cannot_carry_island_identity() {
    // The first triangle has a UV edge shared with the sliver. The sliver
    // is collapsed in world space, so it is skipped by the rasteriser and
    // must not join the chart through a UV-only edge.
    let scene = sliver_scene();
    let page = small_page(64, 64, &["panel"]);
    let raster = rasterise(&scene, &page).expect("raster");
    assert_ne!(raster.islands[0], u32::MAX);
    assert_eq!(
        raster.islands[1],
        u32::MAX,
        "a collapsed sliver carries no island"
    );
    assert_eq!(raster.degenerate_triangles, 1);
}

#[test]
fn reused_islands_must_leave_a_skipped_target_unassigned() {
    let scene = sliver_scene();
    let page = small_page(64, 64, &["panel"]);
    let valid = scene_islands(&scene).expect("islands");
    assert_eq!(valid.labels(), &[0, u32::MAX][..]);
    let labelled = SceneIslands { labels: vec![0, 0] };
    let error = rasterise_with_islands(&scene, &page, &labelled)
        .expect_err("a skipped target must not carry a label");
    assert!(matches!(
        error,
        RasterError::IslandLabel {
            triangle: 1,
            label: 0
        }
    ));
}

#[test]
fn scene_islands_are_page_independent_and_can_be_reused() {
    let scene = seam_scene();
    let page = small_page(64, 64, &["first", "second"]);
    let islands = scene_islands(&scene).expect("islands");
    let raster = rasterise(&scene, &page).expect("raster");
    assert_eq!(raster.islands, islands.labels());
    let reused = rasterise_with_islands(&scene, &page, &islands).expect("reused islands");
    assert_eq!(reused.islands, islands.labels());
    let short = SceneIslands { labels: vec![0] };
    let error = rasterise_with_islands(&scene, &page, &short).expect_err("short labels");
    assert!(matches!(
        error,
        RasterError::IslandCount {
            expected: 2,
            found: 1
        }
    ));
    let out_of_range = SceneIslands { labels: vec![0, 7] };
    let error = rasterise_with_islands(&scene, &page, &out_of_range).expect_err("out of range");
    assert!(matches!(
        error,
        RasterError::IslandLabel {
            triangle: 1,
            label: 7
        }
    ));
}

#[test]
fn reused_islands_must_leave_a_blocker_unassigned() {
    let scene = Scene {
        meshes: vec![
            mesh("panel", 0.0, true, vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]),
            mesh("column", -1.0, false, Vec::new()),
        ],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = small_page(64, 64, &["panel"]);
    let labelled = SceneIslands { labels: vec![0, 0] };
    let error = rasterise_with_islands(&scene, &page, &labelled).expect_err("blocker label");
    assert!(matches!(
        error,
        RasterError::IslandLabel {
            triangle: 1,
            label: 0
        }
    ));
    let valid = SceneIslands {
        labels: vec![0, u32::MAX],
    };
    assert!(rasterise_with_islands(&scene, &page, &valid).is_ok());
}

#[test]
fn an_intra_island_fold_across_a_crease_passes() {
    // The triangles share the 3D edge (1,0,0)-(0,1,0) and the UV edge
    // (1,0)-(0,1), so they are one island. The crease leaves the UV
    // interiors disjoint.
    let uvs = vec![
        [0.0, 0.0],
        [1.0, 0.0],
        [0.0, 1.0],
        [1.0, 0.0],
        [0.0, 1.0],
        [1.0, 1.0],
    ];
    let positions = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 1.0, 0.5],
    ];
    let (raster, audit) = two_triangle_audit(positions, uvs);
    assert_eq!(raster.islands[0], raster.islands[1]);
    assert!(audit.overlaps.is_empty());
}

#[test]
fn an_intra_island_fold_with_overlapping_uv_interiors_fails() {
    // The triangles share the 3D edge (0,0,0)-(1,0,0) and its UV edge, so
    // they are one island. The second triangle's third corner falls inside
    // the first, so the UV interiors overlap. The island exemption must not
    // run before the UV-area overlap test.
    let uvs = vec![
        [0.1, 0.1],
        [0.9, 0.1],
        [0.1, 0.9],
        [0.9, 0.1],
        [0.1, 0.1],
        [0.5, 0.5],
    ];
    let positions = vec![
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 1.0],
    ];
    let (raster, audit) = two_triangle_audit(positions, uvs);
    assert_eq!(raster.islands[0], raster.islands[1]);
    assert_eq!(audit.overlaps.len(), 1, "the folded interiors overlap");
}

use proptest::prelude::*;

fn large_triangle() -> impl Strategy<Value = [[f32; 2]; 3]> {
    (
        (0.1_f32..=0.9, 0.1_f32..=0.9),
        (0.1_f32..=0.9, 0.1_f32..=0.9),
        (0.1_f32..=0.9, 0.1_f32..=0.9),
    )
        .prop_map(|(a, b, c)| [[a.0, a.1], [b.0, b.1], [c.0, c.1]])
}

fn overlaps_for(first: &[[f32; 2]; 3], second: &[[f32; 2]; 3]) -> Vec<(u32, u32, u64)> {
    let scene = Scene {
        meshes: vec![
            mesh("first", 0.0, true, first.to_vec()),
            mesh("second", 0.0, true, second.to_vec()),
        ],
        materials: Vec::new(),
        images: Vec::new(),
        triangle_count: 2,
    };
    let page = small_page(8, 8, &["first", "second"]);
    let raster = rasterise(&scene, &page).expect("raster");
    let audit = audit_size(&scene, &raster, 8, MARGIN_TEXELS);
    audit
        .overlaps
        .iter()
        .map(|overlap| (overlap.first, overlap.second, overlap.texels))
        .collect()
}

#[test]
fn a_sub_sample_centroid_case_records_nothing_in_both_orders() {
    // The tiny chart's centroid claims a texel that the large chart
    // reaches only by sub-samples, never by a texel centre. Under the
    // centre rule a sub-sample writes the shading fallback only and
    // never sets the chart bit, so the two charts share no chart texel
    // and the audit records no pair in either triangle order.
    let large: [[f32; 2]; 3] = [
        [0.40977886, 0.6265412],
        [0.6703892, 0.68303543],
        [0.8599608, 0.10520345],
    ];
    let u = 0.14349394_f32;
    let v = 0.12080303_f32;
    let w = 1.0 - u - v;
    let point = [
        u * large[0][0] + v * large[1][0] + w * large[2][0],
        u * large[0][1] + v * large[1][1] + w * large[2][1],
    ];
    let tiny: [[f32; 2]; 3] = std::array::from_fn(|index| {
        [
            point[0] + (large[index][0] - point[0]) * 0.001,
            point[1] + (large[index][1] - point[1]) * 0.001,
        ]
    });
    let forwards = overlaps_for(&large, &tiny);
    let backwards = overlaps_for(&tiny, &large);
    assert_eq!(
        forwards, backwards,
        "forwards {forwards:?} backwards {backwards:?}"
    );
    assert!(
        forwards.is_empty(),
        "the sub-sample centroid case records nothing, got {forwards:?}"
    );
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    #[test]
    fn a_sub_texel_chart_inside_a_larger_chart_records_the_pair_in_both_orders(
        large in large_triangle(),
        u in 0.1_f32..=0.4,
        v in 0.1_f32..=0.4,
    ) {
        let area = |uv: &[[f32; 2]; 3]| {
            (uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1])
                - (uv[2][0] - uv[0][0]) * (uv[1][1] - uv[0][1])
        };
        prop_assume!(area(&large).abs() > 0.05);
        let w = 1.0 - u - v;
        prop_assume!(w > 0.1);
        let point = [
            u * large[0][0] + v * large[1][0] + w * large[2][0],
            u * large[0][1] + v * large[1][1] + w * large[2][1],
        ];
        let tiny: [[f32; 2]; 3] = std::array::from_fn(|index| {
            [
                point[0] + (large[index][0] - point[0]) * 0.001,
                point[1] + (large[index][1] - point[1]) * 0.001,
            ]
        });
        let texel = (
            (point[0] * 8.0).floor() as i64,
            (point[1] * 8.0).floor() as i64,
        );
        prop_assume!(texel.0 >= 0 && texel.0 < 8 && texel.1 >= 0 && texel.1 < 8);
        let centre = [
            (texel.0 as f32 + 0.5) / 8.0,
            (texel.1 as f32 + 0.5) / 8.0,
        ];
        prop_assume!(
            barycentric(Vec2::from_array(centre), large[0], large[1], large[2]).is_some()
        );

        // The tiny chart must be small enough that no texel centre or
        // sub-sample falls inside it, so only the centroid claim can keep
        // it.
        let inside = |sample: [f32; 2]| {
            barycentric(Vec2::from_array(sample), tiny[0], tiny[1], tiny[2]).is_some()
        };
        let min_u = tiny.iter().map(|p| p[0]).fold(f32::MAX, f32::min);
        let max_u = tiny.iter().map(|p| p[0]).fold(f32::MIN, f32::max);
        let min_v = tiny.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
        let max_v = tiny.iter().map(|p| p[1]).fold(f32::MIN, f32::max);
        for y in (min_v * 8.0).floor() as i64 - 1..=(max_v * 8.0).ceil() as i64 + 1 {
            for x in (min_u * 8.0).floor() as i64 - 1..=(max_u * 8.0).ceil() as i64 + 1 {
                if !(0..8).contains(&x) || !(0..8).contains(&y) {
                    continue;
                }
                prop_assume!(!inside([(x as f32 + 0.5) / 8.0, (y as f32 + 0.5) / 8.0]));
                for (sx, sy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                    prop_assume!(!inside([(x as f32 + sx) / 8.0, (y as f32 + sy) / 8.0]));
                }
            }
        }

        // The tiny triangle's own centroid must fall in the same texel as
        // the sampled point; otherwise the two orders keep different
        // texels and the symmetry check is not meaningful.
        let tiny_centroid = [
            (tiny[0][0] + tiny[1][0] + tiny[2][0]) / 3.0,
            (tiny[0][1] + tiny[1][1] + tiny[2][1]) / 3.0,
        ];
        prop_assume!(
            (tiny_centroid[0] * 8.0).floor() as i64 == texel.0
                && (tiny_centroid[1] * 8.0).floor() as i64 == texel.1
        );

        let forwards = overlaps_for(&large, &tiny);
        let backwards = overlaps_for(&tiny, &large);
        prop_assert_eq!(
            forwards.clone(),
            backwards.clone(),
            "forwards {:?} backwards {:?}",
            forwards,
            backwards
        );
        prop_assert!(!forwards.is_empty(), "the pair must be recorded");
    }
}

/// A scene whose meshes each hold one triangle, listed with its light-map
/// coordinates and its engine mesh.
fn flat_panels(panels: &[([[f32; 2]; 3], u32)]) -> Scene {
    let meshes: Vec<Mesh> = panels
        .iter()
        .enumerate()
        .map(|(index, &(uvs, group))| Mesh {
            group,
            ..mesh("panel", index as f32, true, uvs.to_vec())
        })
        .collect();
    Scene {
        triangle_count: meshes.len() as u64,
        meshes,
        materials: Vec::new(),
        images: Vec::new(),
    }
}

/// One triangle for the pair tests, with the 3D position of each corner.
fn uv_triangle(uvs: [[f32; 2]; 3], positions: [[f32; 3]; 3]) -> Triangle {
    Triangle {
        positions,
        normals: [[0.0, 0.0, 1.0]; 3],
        uvs,
        material: 0,
        mesh: 0,
        group: 0,
    }
}

/// The point that a texel's packed barycentrics name in its triangle.
fn shaded_point(texel: &Texel, uvs: &[[f32; 2]; 3]) -> [f64; 2] {
    let second = f64::from(texel.bary & 0xffff) / 65535.0;
    let third = f64::from(texel.bary >> 16) / 65535.0;
    let weights = [1.0 - second - third, second, third];
    std::array::from_fn(|axis| {
        (0..3)
            .map(|corner| weights[corner] * f64::from(uvs[corner][axis]))
            .sum()
    })
}

fn uv_distance(first: [f64; 2], second: [f64; 2]) -> f64 {
    (first[0] - second[0]).hypot(first[1] - second[1])
}

/// The least distance from a point to dense samples of a triangle's outline. No
/// point of the triangle that is closest to the point can be farther than this.
fn sampled_outline_distance(point: [f64; 2], uvs: &[[f32; 2]; 3]) -> f64 {
    let mut least = f64::INFINITY;
    for corner in 0..3 {
        let from = uvs[corner].map(f64::from);
        let to = uvs[(corner + 1) % 3].map(f64::from);
        for step in 0..=400 {
            let share = f64::from(step) / 400.0;
            let sample = [0, 1].map(|axis| from[axis] * (1.0 - share) + to[axis] * share);
            least = least.min(uv_distance(point, sample));
        }
    }
    least
}

/// Each texel of a 13 x 9 page against an inside test in whole numbers.
///
/// The corners sit on a 1/64 grid, so a common denominator turns every centre,
/// sub-sample and corner into an integer and the side of each edge is exact.
#[test]
fn each_texel_follows_an_exact_inside_test() {
    const WIDTH: i64 = 13;
    const HEIGHT: i64 = 9;
    let charts: [[[i64; 2]; 3]; 7] = [
        [[10, 7], [55, 19], [23, 58]],
        [[50, 9], [12, 30], [41, 60]],
        [[5, 5], [61, 30], [58, 32]],
        // Charts that leave the page on every side.
        [[40, -20], [90, 33], [20, 51]],
        [[-30, 10], [30, -15], [25, 70]],
        // The centroid is off the page in one direction only.
        [[50, 21], [92, 25], [80, 50]],
        [[20, 50], [33, 92], [50, 80]],
    ];
    for chart in charts {
        let uvs = chart.map(|corner| corner.map(|value| value as f32 / 64.0));
        let scene = flat_panels(&[(uvs, 0)]);
        let page = small_page(WIDTH as u32, HEIGHT as u32, &["panel"]);
        let raster = rasterise(&scene, &page).expect("raster");

        // The sample at quarter steps of a texel; two quarters is the centre.
        let inside = |x: i64, y: i64, quarters: [i64; 2]| {
            let point = [
                (4 * x + quarters[0]) * 64 * HEIGHT,
                (4 * y + quarters[1]) * 64 * WIDTH,
            ];
            let corners = chart.map(|corner| corner.map(|value| value * 4 * WIDTH * HEIGHT));
            let sides = [0, 1, 2].map(|index| {
                let from = corners[index];
                let to = corners[(index + 1) % 3];
                (to[0] - from[0]) * (point[1] - from[1]) - (to[1] - from[1]) * (point[0] - from[0])
            });
            assert!(
                sides.iter().all(|side| *side != 0),
                "a sample of {chart:?} lies on an edge, where rounding decides"
            );
            sides.iter().all(|side| *side > 0) || sides.iter().all(|side| *side < 0)
        };
        let centroid = [0, 1].map(|axis| chart.iter().map(|corner| corner[axis]).sum::<i64>());
        let centroid_texel = [
            (centroid[0] * WIDTH).div_euclid(192),
            (centroid[1] * HEIGHT).div_euclid(192),
        ];

        let mut chart_texels = 0;
        let mut texels = raster.texels.iter().peekable();
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let at = format!("texel ({x}, {y}) of {chart:?}");
                let index = (y * WIDTH + x) as u32;
                let centre_inside = inside(x, y, [2, 2]);
                let chart_texel = centre_inside || centroid_texel == [x, y];
                chart_texels += u64::from(chart_texel);
                let sampled = [[1, 1], [3, 1], [1, 3], [3, 3]]
                    .into_iter()
                    .any(|quarters| inside(x, y, quarters));

                assert_eq!(raster.is_covered(x as u32, y as u32), chart_texel, "{at}");
                let owner = if chart_texel { 0 } else { u32::MAX };
                assert_eq!(raster.owners[index as usize], owner, "{at}");
                let texel = texels.next_if(|texel| texel.page == index);
                assert_eq!(texel.is_some(), chart_texel || sampled, "{at}");
                let Some(texel) = texel else { continue };

                let centre = [
                    (x as f64 + 0.5) / WIDTH as f64,
                    (y as f64 + 0.5) / HEIGHT as f64,
                ];
                // The packed weights are never negative, so the point is in the
                // triangle. It is the closest one when no sample is closer.
                let distance = uv_distance(shaded_point(texel, &uvs), centre);
                let limit = if centre_inside {
                    0.0
                } else {
                    sampled_outline_distance(centre, &uvs)
                };
                assert!(
                    distance < limit + 5e-5,
                    "{at} is shaded {distance} from its centre, not {limit}"
                );
            }
        }
        assert!(texels.next().is_none(), "a point outside {chart:?}'s page");
        assert_eq!(raster.valid_texels(), chart_texels, "{chart:?}");
    }
}

#[test]
fn the_first_of_two_equal_shading_claims_stays() {
    // Each chart holds two sub-samples of texel (3, 3) on its own side and
    // neither holds the centre. The list order decides which one shades it.
    let left = [[0.1, 0.2], [0.42, 0.2], [0.42, 0.7]];
    let right = [[0.45, 0.2], [0.9, 0.2], [0.45, 0.7]];
    for (first, second) in [(left, right), (right, left)] {
        let scene = flat_panels(&[(first, 0), (second, 1)]);
        let raster = rasterise(&scene, &small_page(8, 8, &["panel"])).expect("raster");
        assert!(!raster.is_covered(3, 3));
        let shared: Vec<u32> = raster
            .texels
            .iter()
            .filter(|texel| texel.page == 3 * 8 + 3)
            .map(|texel| texel.triangle)
            .collect();
        assert_eq!(shared, [0], "one point, from the first chart");
    }
}

#[test]
fn a_texel_range_spans_the_chart_and_one_texel_more() {
    // On ten texels, 0.33 to 0.58 touches texels 3 to 5; the range rounds the
    // far coordinate up and adds one texel at each end.
    assert_eq!(texel_range(0.33, 0.58, 10), 2..=7);
    // The page's own first and last texel bound it.
    assert_eq!(texel_range(-3.0, 0.31, 10), 0..=5);
    assert_eq!(texel_range(0.77, 4.0, 10), 6..=9);
    // A chart that is off the page reaches no texel.
    assert!(texel_range(1.4, 1.6, 10).is_empty());
    assert!(texel_range(-1.6, -1.4, 10).is_empty());
}

#[test]
fn a_page_one_texel_wide_or_high_keeps_its_chart() {
    let uvs = [[0.0, 0.0], [3.0, 0.0], [0.0, 3.0]];
    for (width, height) in [(1, 5), (5, 1)] {
        let raster = rasterise(
            &flat_panels(&[(uvs, 0)]),
            &small_page(width, height, &["panel"]),
        )
        .expect("raster");
        assert_eq!(raster.covered_texels(), 5, "{width} x {height}");
    }
    for (width, height) in [(0, 5), (5, 0)] {
        let page = small_page(width, height, &["panel"]);
        assert!(matches!(
            rasterise(&flat_panels(&[(uvs, 0)]), &page),
            Err(RasterError::ZeroSide { .. })
        ));
    }
}

#[test]
fn a_reversed_chart_is_mirrored() {
    // The box around this triangle is 0.5 by 0.8, and the three right
    // triangles outside it hold 0.05, 0.09 and 0.08, so its area is 0.18.
    let uvs = [[0.2, 0.1], [0.7, 0.3], [0.4, 0.9]];
    assert!((uv_determinant(uvs) - 0.36).abs() < 1e-6);
    let mirrored = |uvs| {
        flat_scene(&flat_panels(&[(uvs, 0)]))
            .expect("one triangle")
            .mirrored_triangles
    };
    for start in 0..3 {
        let turned = [0, 1, 2].map(|corner| uvs[(start + corner) % 3]);
        assert!((uv_determinant(turned) - 0.36).abs() < 1e-6);
        assert_eq!(mirrored(turned), 0);
        let [a, b, c] = turned;
        assert!((uv_determinant([a, c, b]) + 0.36).abs() < 1e-6);
        assert_eq!(mirrored([a, c, b]), 1);
    }
}

#[test]
fn every_solver_shares_one_area_limit() {
    // One side is the limit itself and the other is one, so twice the area is
    // exactly the limit. The triangle keeps its area at the limit and has none
    // below it, for the raster skip and for each solver.
    let sliver = |side: f32| [[0.0, 0.0], [side, 0.0], [0.0, 1.0]];
    let solve = |side| raw_weights(Vec2::new(0.0, 0.25), [0.0, 0.0], [side, 0.0], [0.0, 1.0]);
    let zero_area = |side| {
        let flat = flat_scene(&flat_panels(&[(sliver(side), 0)])).expect("one triangle");
        assert_eq!(flat.usable[0], flat.zero_area.is_empty());
        flat.zero_area.len()
    };
    assert_eq!(zero_area(UV_EPSILON), 0);
    assert_eq!(solve(UV_EPSILON), Some([0.75, 0.0, 0.25]));
    assert_eq!(zero_area(UV_EPSILON * 0.5), 1);
    assert_eq!(solve(UV_EPSILON * 0.5), None);

    // The page's one texel centre lies on the long edge. A mesh collapsed to a
    // point in space covers that texel by the same limit.
    let covers = |side: f32| {
        let chart = [[0.0, 0.0], [side, 0.0], [1.0, 1.0]];
        let mut scene = flat_panels(&[(chart, 0)]);
        scene.meshes[0].positions = vec![[0.0; 3]; 3];
        let raster = rasterise(&scene, &small_page(1, 1, &["panel"])).expect("raster");
        raster.is_covered(0, 0)
    };
    assert!(covers(UV_EPSILON));
    assert!(!covers(UV_EPSILON * 0.5));

    // A triangle overlaps itself by its whole area.
    let overlap = |first, second| {
        uv_overlap_area(
            &uv_triangle(first, [[0.0; 3]; 3]),
            &uv_triangle(second, [[0.0; 3]; 3]),
        )
    };
    let at_limit = sliver(UV_EPSILON);
    assert_eq!(overlap(at_limit, at_limit), f64::from(UV_EPSILON) * 0.5);
    let below = sliver(UV_EPSILON * 0.5);
    assert_eq!(overlap(below, below), 0.0);
    let point = [[0.3, 0.2]; 3];
    let around = [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0]];
    assert_eq!(overlap(around, point), 0.0, "a point has no area to share");

    // The upright line x = limit / 2 halves the flat segment. A segment along
    // the line has no single crossing, so its own end stands for one.
    let limit = f64::from(UV_EPSILON);
    let line = ([limit * 0.5, 0.0], [limit * 0.5, 1.0]);
    let crossing = line_intersection([0.0, 0.0], [limit, 0.0], line.0, line.1);
    assert_eq!(crossing, [limit * 0.5, 0.0]);
    let along = line_intersection([limit * 0.5, 0.2], [limit * 0.5, 0.7], line.0, line.1);
    assert_eq!(along, [limit * 0.5, 0.7]);
}

#[test]
fn a_triangle_at_the_world_limit_is_collapsed() {
    // Half of 2e-7 times one is the limit, 1e-7 square metres. A triangle of
    // that area has no surface: it is degenerate, and a chart without area is
    // no fault for it.
    let load = |corners: [[f32; 3]; 3], uvs: [[f32; 2]; 3]| {
        let mut scene = flat_panels(&[(uvs, 0)]);
        scene.meshes[0].positions = corners.to_vec();
        flat_scene(&scene).expect("one triangle")
    };
    let flat = |side: f32, uvs| load([[0.0; 3], [side, 0.0, 0.0], [0.0, 1.0, 0.0]], uvs);
    let chart = [[0.2, 0.1], [0.7, 0.3], [0.4, 0.9]];
    let point = [[0.2, 0.1]; 3];
    for side in [2e-7, 1.2e-7] {
        assert_eq!(flat(side, chart).usable, [false]);
        assert!(flat(side, point).zero_area.is_empty());
    }
    assert_eq!(flat(2.2e-7, chart).usable, [true]);
    assert_eq!(flat(2.2e-7, point).zero_area.len(), 1);
    // Three corners on one line have no area, however far from the origin.
    let line = [[1.0, 2.0, 3.0], [1.0, 4.0, 3.0], [1.0, 3.0, 3.0]];
    assert_eq!(load(line, chart).usable, [false]);
}

#[test]
fn a_model_density_divides_by_its_world_area_wherever_it_stands() {
    // Two right triangles with legs 3 and 4, so 6 square metres each, away
    // from the origin and along different axes. A collapsed third mesh covers
    // texels but has no area to divide by.
    let positions = [
        [[7.0, -2.0, 5.0], [10.0, -2.0, 5.0], [7.0, 2.0, 5.0]],
        [[-6.0, 8.0, 3.0], [-6.0, 11.0, 3.0], [-6.0, 8.0, 7.0]],
        [[2.0, 2.0, 2.0]; 3],
    ];
    let uvs = [
        [[0.05, 0.05], [0.45, 0.05], [0.05, 0.45]],
        [[0.55, 0.05], [0.95, 0.05], [0.95, 0.45]],
        [[0.05, 0.55], [0.45, 0.95], [0.05, 0.95]],
    ];
    let mut scene = flat_panels(&[(uvs[0], 0), (uvs[1], 1), (uvs[2], 2)]);
    for (mesh, corners) in scene.meshes.iter_mut().zip(positions) {
        mesh.positions = corners.to_vec();
    }
    let raster = rasterise(&scene, &small_page(32, 32, &["panel"])).expect("raster");
    let audit = audit_size(&scene, &raster, 32, MARGIN_TEXELS);
    assert_eq!(audit.models.len(), 3);
    for model in &audit.models {
        let texels = raster
            .owners
            .iter()
            .filter(|owner| **owner == model.mesh)
            .count();
        assert!(texels > 50, "{texels}");
        let area = if model.mesh == 2 { f64::INFINITY } else { 6.0 };
        assert!((model.density - texels as f64 / area).abs() < 1e-5);
    }
}

#[test]
fn an_island_needs_the_same_edge_in_uv_and_in_space() {
    // The pair shares the edge B-C in both spaces. Each case moves one corner
    // of the second triangle, in one coordinate, on one side only.
    let uvs = [[0.1, 0.2], [0.6, 0.3], [0.3, 0.8]];
    let positions = [[1.0, 2.0, 3.0], [4.0, 2.5, 3.5], [1.5, 6.0, 4.5]];
    let first = uv_triangle(uvs, positions);
    let second = uv_triangle(
        [[0.9, 0.9], uvs[2], uvs[1]],
        [[5.0, 7.0, 6.0], positions[2], positions[1]],
    );
    let joined = |second: Triangle| {
        let labels = uv_islands(&[first, second], &[true, true]);
        assert_eq!(labels[0], 0);
        labels[1] == 0
    };
    assert!(joined(second));
    for axis in 0..2 {
        let mut moved = second;
        moved.uvs[1][axis] += 0.01;
        assert!(!joined(moved), "UV axis {axis}");
        moved.uvs[1][axis] = second.uvs[1][axis] + 1e-6;
        assert!(joined(moved), "a tenth of the weld on UV axis {axis}");
    }
    for axis in 0..3 {
        let mut moved = second;
        moved.positions[1][axis] += 0.01;
        assert!(!joined(moved), "position axis {axis}");
    }

    // One corner in common, in both spaces, is not an edge.
    let mut corner = second;
    corner.uvs[2] = [0.95, 0.5];
    corner.positions[2] = [9.0, 1.0, 2.0];
    assert!(!joined(corner));
}

#[test]
fn a_page_with_one_kind_of_fault_is_not_clean() {
    let overlap = TriangleOverlap {
        first: 0,
        second: 1,
        first_material: 0,
        second_material: 0,
        texels: 4,
    };
    let conflict = MarginConflict {
        first_chart: 0,
        second_chart: 1,
        distance: 3,
        first_triangle: 0,
        first_material: 0,
        second_triangle: 1,
        second_material: 0,
    };
    let page = |overlaps: [usize; 2], conflicts: [usize; 2], zero_area: usize| PageAudit {
        sizes: [0, 1]
            .map(|index| SizeAudit {
                size: 512 << index,
                margin_texels: MARGIN_TEXELS,
                charts: 2,
                sub_texel_shares: None,
                overlaps: vec![overlap; overlaps[index]],
                margin_conflicts: vec![conflict; conflicts[index]],
                models: Vec::new(),
                worst_margin_texels: None,
            })
            .to_vec(),
        zero_area: vec![
            ZeroAreaTriangle {
                triangle: 0,
                material: 0,
            };
            zero_area
        ],
    };
    assert!(page([0, 0], [0, 0], 0).is_clean());
    assert!(!page([0, 0], [0, 0], 1).is_clean());
    assert!(!page([0, 1], [0, 0], 0).is_clean());
    assert!(!page([0, 0], [0, 1], 0).is_clean());

    let faulty = page([2, 3], [4, 7], 0);
    assert_eq!(faulty.chart_overlaps(), 5);
    assert_eq!(faulty.margin_conflicts(), 11);
}

#[test]
fn the_first_of_two_equal_worst_shares_is_kept() {
    let share = |size, larger, gap| {
        Some(SubTexelShares {
            count: 1,
            worst_uv_area: 0.25,
            worst_uv_area_size: size,
            worst_larger_area: larger,
            worst_gap: gap,
            worst_gap_size: size,
        })
    };
    let size = |size, sub_texel_shares| SizeAudit {
        size,
        margin_texels: MARGIN_TEXELS,
        charts: 1,
        sub_texel_shares,
        overlaps: Vec::new(),
        margin_conflicts: Vec::new(),
        models: Vec::new(),
        worst_margin_texels: None,
    };
    let page = PageAudit {
        sizes: vec![
            size(256, share(256, 3.0, 0.5)),
            size(512, share(512, 9.0, 0.5)),
        ],
        zero_area: Vec::new(),
    };
    let record = page.sub_texel_shares().expect("two shares");
    assert_eq!(
        record,
        SubTexelShares {
            count: 2,
            ..share(256, 3.0, 0.5).expect("a share")
        }
    );

    // The same rule inside one size: both pairs hold the same small triangle,
    // with a different larger one.
    let small = [[0.51, 0.51], [0.52, 0.51], [0.51, 0.52]];
    let scene = flat_panels(&[
        (small, 0),
        ([[0.53, 0.53], [0.6, 0.53], [0.53, 0.6]], 0),
        ([[0.53, 0.56], [0.55, 0.56], [0.53, 0.58]], 0),
    ]);
    let mut raster = rasterise(&scene, &small_page(8, 8, &["panel"])).expect("raster");
    let pair = |second| TriangleOverlap {
        first: 0,
        second,
        first_material: 0,
        second_material: 0,
        texels: 1,
    };
    for (order, larger) in [([1, 2], 0.0049), ([2, 1], 0.0004)] {
        raster.overlaps = order.map(pair).to_vec();
        let shares = audit_size(&scene, &raster, 8, MARGIN_TEXELS)
            .sub_texel_shares
            .expect("two sub-texel shares");
        assert_eq!(shares.count, 2);
        // Half the product of the legs, on a page of 64 texels.
        assert!((shares.worst_uv_area - 0.00005 * 64.0).abs() < 1e-6);
        assert!((shares.worst_larger_area - larger * 0.5 * 64.0).abs() < 1e-5);
    }
}

/// A fixed sequence of pseudo-random numbers below a bound.
fn sequence() -> impl FnMut(u32) -> u32 {
    let mut state = 0x9e37_79b9_u32;
    move |bound| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 16) % bound
    }
}

fn chebyshev(first: usize, second: usize, width: usize) -> usize {
    (first % width)
        .abs_diff(second % width)
        .max((first / width).abs_diff(second / width))
}

/// A 19 x 13 raster with random blocks of three meshes. The first two meshes
/// are one engine mesh.
fn random_blocks(next: &mut impl FnMut(u32) -> u32, blocks: u32) -> (Scene, Rasterised) {
    let mut scene = flat_panels(&[([[0.0; 2]; 3], 4), ([[0.0; 2]; 3], 4), ([[0.0; 2]; 3], 9)]);
    scene.meshes[1].material = 1;
    let mut raster = chart_raster(19, 13, &[]);
    raster.triangles = (0..3)
        .map(|mesh| Triangle {
            material: mesh + 5,
            mesh,
            ..uv_triangle([[0.0; 2]; 3], [[0.0; 3]; 3])
        })
        .collect();
    raster.islands = vec![0, 1, 2];
    for block in 0..blocks {
        let owner = (block + next(2)) % 3;
        let (x0, y0) = (next(17), next(11));
        for y in y0..(y0 + 1 + next(4)).min(13) {
            for x in x0..(x0 + 1 + next(5)).min(19) {
                let index = (y * 19 + x) as usize;
                raster.covered[index / 8] |= 1 << (index % 8);
                raster.owners[index] = owner;
            }
        }
    }
    (scene, raster)
}

/// Labels by repeated passes: each texel takes the least index among itself
/// and the texels of its engine mesh that touch it, until nothing changes.
fn relabelled(raster: &Rasterised, groups: &[u32]) -> Vec<u32> {
    let width = raster.width as usize;
    let cells = raster.owners.len();
    let group = |index: usize| groups.get(raster.owners[index] as usize);
    let mut least: Vec<usize> = (0..cells).collect();
    loop {
        let before = least.clone();
        for cell in 0..cells {
            for other in 0..cells {
                if chebyshev(cell, other, width) == 1
                    && group(cell).is_some()
                    && group(cell) == group(other)
                {
                    least[cell] = least[cell].min(least[other]);
                }
            }
        }
        if least == before {
            break;
        }
    }
    let mut firsts: Vec<usize> = (0..cells)
        .filter(|&cell| group(cell).is_some() && least[cell] == cell)
        .collect();
    firsts.sort_unstable();
    (0..cells)
        .map(|cell| match group(cell) {
            Some(_) => firsts.binary_search(&least[cell]).expect("a chart") as u32,
            None => u32::MAX,
        })
        .collect()
}

/// Every audited margin against the distance between all texel pairs.
#[test]
fn margins_match_the_distance_of_every_texel_pair() {
    let mut next = sequence();
    let (mut touching, mut apart, mut near) = (0, 0, 0);
    for round in 0..60 {
        let (scene, raster) = random_blocks(&mut next, 2 + round % 4);
        let groups = [4, 4, 9];
        let labels = relabelled(&raster, &groups);
        let charts = labels.iter().filter(|label| **label != u32::MAX).max();
        // Both margins hold the same whole distances, from one to five.
        let margin = if round % 2 == 0 { 5.5 } else { 6.0 };
        let audit = audit_size(&scene, &raster, 19, margin);
        assert_eq!(audit.charts, charts.map_or(0, |last| u64::from(last + 1)));
        assert_eq!(chart_labels(&raster, &groups).1, labels);

        // The least distance between two charts of different engine meshes.
        let mut pairs: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for first in 0..labels.len() {
            for second in 0..labels.len() {
                let key = (labels[first], labels[second]);
                if key.0 >= key.1 || key.1 == u32::MAX {
                    continue;
                }
                let owners = [raster.owners[first], raster.owners[second]];
                if groups[owners[0] as usize] != groups[owners[1] as usize] {
                    let least = pairs.entry(key).or_insert(usize::MAX);
                    *least = (*least).min(chebyshev(first, second, 19));
                }
            }
        }
        let worst = pairs.values().copied().min();
        touching += usize::from(worst == Some(1));
        near += usize::from(worst.is_some_and(|least| (2..=5).contains(&least)));
        apart += usize::from(worst.is_some_and(|least| least > 5));
        let within = worst.filter(|least| *least <= 5).map(|least| least as f32);
        assert_eq!(audit.worst_margin_texels, within, "round {round}");

        // The quick search over the whole page finds the charts of those pairs.
        let firsts = chart_labels(&raster, &groups).2;
        let page = SurfaceCharts::new(&raster, &labels, &firsts, &groups);
        for margin in 1..=12_u8 {
            let is_near = |chart: usize| {
                pairs.iter().any(|(&(first, second), &distance)| {
                    [first, second].contains(&(chart as u32)) && distance < usize::from(margin)
                })
            };
            let expected: Vec<bool> = (0..firsts.len()).map(is_near).collect();
            let found = page.near_another_mesh(margin.into());
            assert_eq!(found, expected, "round {round}, margin {margin}");
        }

        // The list holds every pair within the margin, also a pair with a third
        // chart between the two.
        let listed: BTreeMap<(u32, u32), usize> = audit
            .margin_conflicts
            .iter()
            .map(|conflict| {
                let key = (conflict.first_chart, conflict.second_chart);
                (key, conflict.distance as usize)
            })
            .collect();
        pairs.retain(|_, distance| *distance <= 5);
        assert_eq!(listed, pairs, "round {round}");
        assert_eq!(audit.margin_conflicts.len(), listed.len());
        for conflict in &audit.margin_conflicts {
            let key = (conflict.first_chart, conflict.second_chart);
            for (chart, triangle, material) in [
                (key.0, conflict.first_triangle, conflict.first_material),
                (key.1, conflict.second_triangle, conflict.second_material),
            ] {
                let first = labels.iter().position(|label| *label == chart);
                assert_eq!(triangle, raster.owners[first.expect("the chart")]);
                assert_eq!(material, triangle + 5);
            }
        }
        for model in &audit.models {
            let least = audit
                .margin_conflicts
                .iter()
                .filter(|conflict| {
                    [conflict.first_triangle, conflict.second_triangle].contains(&model.mesh)
                })
                .map(|conflict| conflict.distance as f32)
                .min_by(f32::total_cmp);
            assert_eq!(model.worst_margin_texels, least);
        }
    }
    assert!(
        touching > 5 && near > 5 && apart > 5,
        "{touching} {near} {apart}"
    );
}

#[test]
fn a_margin_is_known_up_to_its_limit() {
    // The second block moves right one texel at a time, from touching the
    // first to well past the margin. Every distance below the margin is a
    // conflict; from the margin on no pair came within it.
    let scene = chart_scene();
    for distance in 1..20 {
        let raster = chart_raster(40, 16, &[(3, 5, 0), (4 + distance, 6, 1)]);
        let audit = audit_size(&scene, &raster, 40, 6.0);
        let conflicts: Vec<u32> = audit.margin_conflicts.iter().map(|c| c.distance).collect();
        assert_eq!(audit.charts, 2);
        if distance < 6 {
            assert_eq!(conflicts, [distance]);
            assert_eq!(audit.worst_margin_texels, Some(distance as f32));
        } else {
            assert!(conflicts.is_empty(), "{distance}: {conflicts:?}");
            assert_eq!(audit.worst_margin_texels, None, "{distance}");
        }
    }
}

#[test]
fn a_collapsed_chart_takes_no_part_in_the_margin() {
    // The middle block belongs to a triangle with no island. It neither
    // conflicts with its neighbours nor hides that they are too close.
    let scene = chart_scene();
    let mut raster = chart_raster(24, 8, &[(4, 3, 0), (7, 3, 2), (10, 3, 1)]);
    raster.triangles.push(raster.triangles[1]);
    raster.islands.push(u32::MAX);
    let audit = audit_size(&scene, &raster, 24, MARGIN_TEXELS);
    assert_eq!(
        audit.margin_conflicts.len(),
        1,
        "{:?}",
        audit.margin_conflicts
    );
    let conflict = audit.margin_conflicts[0];
    assert_eq!((conflict.first_triangle, conflict.second_triangle), (0, 1));
    assert_eq!(conflict.distance, 5);

    // Attached to a chart with a surface, its texels join that chart but still
    // show nothing, so the distance is the one between the two surfaces.
    let mut raster = chart_raster(24, 8, &[(4, 3, 0), (8, 3, 2), (10, 3, 1)]);
    raster.triangles.push(raster.triangles[1]);
    raster.islands.push(u32::MAX);
    let audit = audit_size(&scene, &raster, 24, MARGIN_TEXELS);
    assert_eq!(audit.charts, 2);
    assert_eq!(audit.margin_conflicts.len(), 1);
    assert_eq!(audit.margin_conflicts[0].distance, 5);
    assert_eq!(audit.margin_conflicts[0].second_triangle, 1);
}

#[test]
fn neighbours_are_the_touching_texels_in_page_order() {
    let (width, height) = (5, 4);
    for index in 0..width * height {
        let mut visited = Vec::new();
        for_neighbours(index, width as u32, height as u32, |cell| {
            visited.push(cell)
        });
        let touching: Vec<usize> = (0..width * height)
            .filter(|&cell| chebyshev(index, cell, width) == 1)
            .collect();
        assert_eq!(visited, touching, "around {index}");
    }
}

/// A scalene triangle, its area of 0.18, and unrelated 3D corners.
const SCALENE: [[f32; 2]; 3] = [[0.2, 0.1], [0.7, 0.3], [0.4, 0.9]];
const SCALENE_AREA: f64 = 0.18;
const CORNERS: [[f32; 3]; 3] = [[1.0, 2.0, 3.0], [4.0, 2.5, 3.5], [1.5, 6.0, 4.5]];

/// The six orders of a triangle's corners.
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [1, 2, 0],
    [2, 0, 1],
    [0, 2, 1],
    [2, 1, 0],
    [1, 0, 2],
];

#[test]
fn an_overlap_area_has_its_known_value() {
    let centroid = [0, 1].map(|axis| SCALENE.iter().map(|corner| corner[axis]).sum::<f32>() / 3.0);
    // A triangle and its half turn about the centroid share two thirds of its
    // area. A step of a share s along one edge leaves (1 - s) squared. A copy
    // half the size about the centroid is a quarter, all inside.
    let half_turn = SCALENE.map(|corner| [0, 1].map(|axis| 2.0 * centroid[axis] - corner[axis]));
    let step = |share: f32| {
        SCALENE.map(|corner| {
            [0, 1].map(|axis| corner[axis] + share * (SCALENE[1][axis] - SCALENE[0][axis]))
        })
    };
    let half = SCALENE.map(|corner| [0, 1].map(|axis| (centroid[axis] + corner[axis]) / 2.0));
    for (other, share) in [
        (SCALENE, 1.0),
        (half_turn, 2.0 / 3.0),
        (step(0.3), 0.49),
        (step(-0.6), 0.16),
        (step(1.1), 0.0),
        (half, 0.25),
    ] {
        for first in ORDERS {
            for second in ORDERS {
                let first = uv_triangle(first.map(|corner| SCALENE[corner]), CORNERS);
                let second = uv_triangle(second.map(|corner| other[corner]), CORNERS);
                for area in [
                    uv_overlap_area(&first, &second),
                    uv_overlap_area(&second, &first),
                ] {
                    assert!(
                        (area - SCALENE_AREA * share).abs() < 1e-7,
                        "{area} is not {share} of the triangle"
                    );
                }
            }
        }
    }
}

#[test]
fn a_gap_is_the_distance_from_a_corner_to_the_facing_edge() {
    // The other triangle points one corner at a place along an edge, straight
    // out from it, so the gap is that corner's distance from the edge.
    let gap = 0.04;
    for edge in 0..3 {
        let from = SCALENE[edge].map(f64::from);
        let to = SCALENE[(edge + 1) % 3].map(f64::from);
        let along = [0, 1].map(|axis| (to[axis] - from[axis]) / uv_distance(from, to));
        let outward = [along[1], -along[0]];
        let place = |share: f64, out: f64, side: f64| {
            [0, 1].map(|axis| {
                (from[axis] * (1.0 - share)
                    + to[axis] * share
                    + out * outward[axis]
                    + side * along[axis]) as f32
            })
        };
        let pointed = [
            place(0.35, gap, 0.0),
            place(0.35, 0.3, 0.05),
            place(0.35, 0.3, -0.07),
        ];
        for order in ORDERS {
            let first = uv_triangle(SCALENE, CORNERS);
            let second = uv_triangle(order.map(|corner| pointed[corner]), CORNERS);
            for texels in [
                uv_gap_texels(&first, &second, 70),
                uv_gap_texels(&second, &first, 70),
            ] {
                assert!((texels - gap * 70.0).abs() < 1e-5, "edge {edge}: {texels}");
            }
        }
    }
}

#[test]
fn a_segment_distance_ends_at_the_corners() {
    let (a, b) = ([0.5, 0.25], [4.5, 3.25]);
    // The segment runs along (4, 3) / 5, so (-3, 4) / 5 is straight out.
    for (point, distance) in [
        ([2.5 - 1.2, 1.75 + 1.6], 2.0),
        ([0.5 - 3.0, 0.25 - 4.0], 5.0),
        ([4.5 + 5.0, 3.25 + 12.0], 13.0),
    ] {
        assert!((uv_point_segment_distance(point, a, b) - distance).abs() < 1e-12);
        assert!((uv_point_segment_distance(point, b, a) - distance).abs() < 1e-12);
    }
    // A segment without length is its one point.
    let point = [0.5 - 5.0, 0.25 + 12.0];
    assert!((uv_point_segment_distance(point, a, a) - 13.0).abs() < 1e-12);
    let hair = [a[0] + 1e-16, a[1]];
    assert!((uv_point_segment_distance(point, a, hair) - 13.0).abs() < 1e-12);
}

/// The second triangle of a pair that shares the first one's edge between two
/// corners, with its own third corner, in one of the six corner orders.
fn edge_partner(corners: [usize; 2], order: [usize; 3]) -> Triangle {
    let uvs = [SCALENE[corners[0]], SCALENE[corners[1]], [0.95, 0.05]];
    let positions = [CORNERS[corners[0]], CORNERS[corners[1]], [9.0, 8.0, 7.0]];
    uv_triangle(
        order.map(|corner| uvs[corner]),
        order.map(|corner| positions[corner]),
    )
}

#[test]
fn a_shared_edge_is_found_in_every_corner_order() {
    let first = uv_triangle(SCALENE, CORNERS);
    for corners in [[0, 1], [1, 2], [2, 0]] {
        for order in ORDERS {
            let second = edge_partner(corners, order);
            assert!(shared_3d_edge(&first, &second));
            assert!(!uv_only_weld(&first, &second), "one edge in both spaces");
            assert_eq!(common_uv_vertices(&first, &second), 2);

            // Lift one end of the edge: the UV edge is still shared, the 3D
            // edge is not.
            for end in corners {
                let mut lifted = second;
                for position in &mut lifted.positions {
                    if *position == CORNERS[end] {
                        position[2] += 1.0;
                    }
                }
                assert!(!shared_3d_edge(&first, &lifted));
                assert!(uv_only_weld(&first, &lifted));
                assert!(uv_only_weld(&lifted, &first));

                // Move the other end's UV as well: no edge is shared at all.
                for uv in &mut lifted.uvs {
                    if *uv == SCALENE[end] {
                        uv[1] += 0.1;
                    }
                }
                assert!(!uv_only_weld(&first, &lifted));
                assert_eq!(common_uv_vertices(&first, &lifted), 1);
            }
        }
    }
    let same = uv_triangle(SCALENE, CORNERS);
    assert_eq!(common_uv_vertices(&first, &same), 3);
    let other_mesh = Triangle { group: 1, ..same };
    assert!(shared_3d_edge(&first, &same) && !shared_3d_edge(&first, &other_mesh));
}

#[test]
fn a_weld_forgives_rounding_in_each_coordinate_and_no_more() {
    // The corners meet at the origin of each space, where a step is exact.
    let first = uv_triangle(
        [[0.0, 0.0], [0.7, 0.3], [0.4, 0.9]],
        [[0.0, 0.0, 0.0], CORNERS[1], CORNERS[2]],
    );
    let second = uv_triangle(
        [[0.0, 0.0], [0.7, 0.3], [0.95, 0.05]],
        [[0.0, 0.0, 0.0], CORNERS[1], [9.0, 8.0, 7.0]],
    );
    let mut lifted = second;
    lifted.positions[1][2] += 1.0;
    for sign in [1.0, -1.0] {
        for axis in 0..3 {
            let moved = |step: f32| {
                let mut moved = second;
                moved.positions[0][axis] = step * sign;
                moved
            };
            assert!(shared_3d_edge(&first, &moved(5e-7)));
            assert!(!uv_only_weld(&first, &moved(5e-7)));
            for step in [1e-6, 3e-6, 0.5] {
                assert!(!shared_3d_edge(&first, &moved(step)), "{step} on {axis}");
                assert!(uv_only_weld(&first, &moved(step)), "{step} on {axis}");
            }
        }
        for axis in 0..2 {
            let moved = |step: f32| {
                let mut moved = lifted;
                moved.uvs[0][axis] = step * sign;
                moved
            };
            assert!(uv_only_weld(&first, &moved(5e-6)));
            assert_eq!(common_uv_vertices(&first, &moved(5e-7)), 2);
            for step in [3e-5, 0.5] {
                assert!(!uv_only_weld(&first, &moved(step)), "{step} on {axis}");
            }
            for step in [1e-6, 3e-6, 0.5] {
                assert_eq!(common_uv_vertices(&first, &moved(step)), 1);
            }
        }
    }
}

#[test]
fn an_overlap_of_exactly_the_limit_is_round_off() {
    // The small triangle lies inside the large one, so they share its whole
    // area. The slant takes away what float32 rounding adds to the height, and
    // the area is the limit itself.
    let twice = 2.0 * UV_OVERLAP_EPSILON;
    let (width, slant) = (1.0_f32 / 1024.0, 2.7e-5_f32);
    let height = (twice / f64::from(width)) as f32;
    let lift = ((f64::from(width) * f64::from(height) - twice) / f64::from(slant)) as f32;
    let around = uv_triangle([[-0.5, -0.5], [0.9, -0.4], [-0.4, 0.9]], CORNERS);
    let far = CORNERS.map(|corner| corner.map(|value| value + 20.0));
    let small = |width: f32| uv_triangle([[0.0, 0.0], [width, lift], [slant, height]], far);
    assert_eq!(uv_overlap_area(&small(width), &around), UV_OVERLAP_EPSILON);
    let verdict = |width| classify_overlap(&small(width), &around, false, 8);
    assert_eq!(verdict(width), OverlapVerdict::SubTexelShare);
    assert_eq!(verdict(width * 1.001), OverlapVerdict::Fault);
}

#[test]
fn each_exemption_accepts_a_pair_on_its_own() {
    // Both triangles are above one square texel on a page of 8, so a pair with
    // no rule in its favour is a fault.
    let far = [[5.0, 9.0, 1.0], [8.0, 9.0, 1.0], [5.0, 7.0, 2.0]];
    let beside = [[0.75, 0.35], [0.95, 0.4], [0.8, 0.95]];
    let first = uv_triangle(SCALENE, CORNERS);
    let verdict = |second: &Triangle, same_island| {
        let verdict = classify_overlap(&first, second, same_island, 8);
        assert_eq!(verdict, classify_overlap(second, &first, same_island, 8));
        verdict
    };
    let stranger = uv_triangle(beside, far);
    assert_eq!(verdict(&stranger, false), OverlapVerdict::Fault);
    assert_eq!(verdict(&stranger, true), OverlapVerdict::Accepted);
    let hinged = uv_triangle(beside, [CORNERS[0], CORNERS[1], far[2]]);
    assert_eq!(verdict(&hinged, false), OverlapVerdict::Accepted);
    let corner = uv_triangle([SCALENE[1], beside[1], beside[2]], far);
    assert_eq!(verdict(&corner, false), OverlapVerdict::Accepted);
}

#[test]
fn one_square_texel_is_not_sub_texel() {
    // Legs of an eighth and a quarter hold 1/64 of the page, one texel of 64.
    let first = uv_triangle(SCALENE, CORNERS);
    let far = [[5.0, 9.0, 1.0], [8.0, 9.0, 1.0], [5.0, 7.0, 2.0]];
    let texel = uv_triangle([[0.75, 0.0], [0.875, 0.0], [0.75, 0.25]], far);
    assert_eq!(uv_area_texels(&texel, 8), 1.0);
    // The weld runs along the texel's long leg.
    let weld = uv_triangle(
        [[0.75, 0.0], [0.75, 0.25], [0.5, 0.0]],
        [[1.0, 2.0, 3.0], [4.0, 2.0, 3.0], [1.0, 5.0, 3.0]],
    );
    assert!(uv_only_weld(&texel, &weld));
    for (other, texels) in [(&first, SCALENE_AREA * 64.0), (&weld, 2.0)] {
        assert!((uv_area_texels(other, 8) - texels).abs() < 1e-5);
        assert_eq!(
            classify_overlap(&texel, other, false, 8),
            OverlapVerdict::Fault
        );
        assert_eq!(
            classify_overlap(&texel, other, false, 7),
            OverlapVerdict::SubTexelShare
        );
    }
}

#[test]
fn the_closest_point_is_the_nearest_of_the_whole_triangle() {
    // Points on a grid around the triangle, inside it and beside every edge
    // and corner. An inside point is its own closest point.
    for order in ORDERS {
        let uvs = order.map(|corner| SCALENE[corner]);
        let mut inside = 0;
        for (x, y) in (0..11).flat_map(|x| (0..11).map(move |y| (x, y))) {
            let point = [0.03 + 0.09 * x as f32, 0.02 + 0.1 * y as f32];
            let weights = closest_barycentric(Vec2::from_array(point), uvs[0], uvs[1], uvs[2])
                .expect("the triangle has area");
            let found = [0, 1].map(|axis| {
                (0..3)
                    .map(|corner| f64::from(weights[corner]) * f64::from(uvs[corner][axis]))
                    .sum::<f64>()
            });
            assert!((weights.iter().sum::<f32>() - 1.0).abs() < 1e-5);
            assert!(weights.iter().all(|weight| *weight >= 0.0));
            let distance = uv_distance(found, point.map(f64::from));
            let limit = if contains_uv(point, uvs) {
                inside += 1;
                0.0
            } else {
                sampled_outline_distance(point.map(f64::from), &uvs)
            };
            assert!(distance < limit + 1e-6, "{point:?}: {distance}");
        }
        assert!(inside > 10, "{inside}");
    }
}

#[test]
fn an_edge_too_short_to_divide_by_keeps_its_corners_apart() {
    // Two corners are 9e-11 apart, so the edge between them has no usable
    // length, but the triangle still has area. The nearer corner is the one
    // that faces the point, whichever corner of the list it is.
    let near = [0.0, 0.0];
    let twin = [0.0, 9e-11];
    let far = [-3e-10, 0.0];
    let point = Vec2::new(1e-10, -1e-10);
    for order in ORDERS {
        let corners = order.map(|corner| [near, twin, far][corner]);
        let weights =
            closest_barycentric(point, corners[0], corners[1], corners[2]).expect("an area");
        for (corner, weight) in order.into_iter().zip(weights) {
            assert_eq!(weight, if corner == 0 { 1.0 } else { 0.0 }, "{order:?}");
        }
    }
}
