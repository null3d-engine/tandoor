//! The raster-only chart mask command and the files it writes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use tandoor::{
    BakeError, CancellationToken, DirectionOutput, MaskOptions, MaskReport, PageSelection, mask,
};
use tandoor_core::bake::BakeDescription;
use tandoor_core::raster::{rasterise_with_islands, scene_islands};
use tandoor_core::scene::Scene;

fn fixture_folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/analytic")
}

fn temp_folder(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "tandoor-mask-test-{tag}-{}-{id}",
        std::process::id()
    ));
    std::fs::create_dir_all(&path).expect("create the temporary folder");
    path
}

fn mask_options(folder: &Path, force: bool) -> MaskOptions {
    let fixtures = fixture_folder();
    MaskOptions {
        scene: fixtures.join("analytic.gltf"),
        bake: fixtures.join("analytic.bake.json"),
        page: PageSelection::Index(0),
        shipped_size: None,
        sampled_sizes: Vec::new(),
        direction: DirectionOutput::Description,
        mask: folder.join("analytic-mask.bin"),
        raster_record: Some(folder.join("analytic-record.bin")),
        force,
    }
}

fn run_mask(options: &MaskOptions) -> Result<MaskReport, BakeError> {
    mask(options, &CancellationToken::new(), |_| {})
}

#[test]
fn the_raster_only_counts_match_a_direct_rasterisation() {
    let folder = temp_folder("counts");
    let options = mask_options(&folder, false);
    let report = run_mask(&options).expect("rasterise the analytic page");

    let description = BakeDescription::load(&options.bake).expect("load the description");
    let page = description.pages[0].clone();
    let scene = Scene::load(&options.scene, &page).expect("load the scene");
    let islands = scene_islands(&scene).expect("build the islands");
    let raster = rasterise_with_islands(&scene, &page, &islands).expect("rasterise the page");

    assert_eq!(report.page.name, page.name);
    assert_eq!(report.texels.page_texels, 32 * 32);
    assert_eq!(report.texels.valid_texels, raster.valid_texels());
    assert_eq!(report.texels.mirrored_triangles, raster.mirrored_triangles);
    assert_eq!(
        report.texels.degenerate_triangles,
        raster.degenerate_triangles
    );
    assert!(report.texels.charts > 0);

    let bytes = std::fs::read(&options.mask).expect("read the mask");
    assert_eq!(bytes.len(), 32 * 32);
    for (index, byte) in bytes.iter().enumerate() {
        let x = (index % 32) as u32;
        let y = (index / 32) as u32;
        assert_eq!(
            *byte == 1,
            raster.is_covered(x, y),
            "the mask names texel ({x}, {y}) differently"
        );
    }
    let record = std::fs::read(options.raster_record.as_ref().expect("the record path"))
        .expect("read the record");
    assert_eq!(record.len() % 12, 0);
    assert_eq!(
        record.len(),
        raster.texels.len() * 12,
        "one entry for each shading texel"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn one_path_for_both_files_is_refused() {
    let folder = temp_folder("collision");
    let mut options = mask_options(&folder, false);
    options.raster_record = Some(options.mask.clone());
    let error = run_mask(&options).expect_err("one path cannot hold two files");
    assert!(error.to_string().contains("name the same file"), "{error}");
    assert!(!options.mask.exists(), "no file is written");

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn an_existing_mask_needs_force() {
    let folder = temp_folder("existing");
    let options = mask_options(&folder, false);
    std::fs::write(&options.mask, b"keep").expect("write the existing mask");
    let error = run_mask(&options).expect_err("the mask exists");
    assert!(
        error.to_string().contains("refusing to overwrite"),
        "{error}"
    );
    assert_eq!(
        std::fs::read(&options.mask).expect("read the mask"),
        b"keep"
    );

    let options = mask_options(&folder, true);
    run_mask(&options).expect("force replaces the mask");
    assert!(
        std::fs::read(&options.mask).expect("read the mask").len() == 32 * 32,
        "the mask is replaced"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_mask_refuses_a_material_override_that_a_bake_refuses() {
    let folder = temp_folder("override");
    let mut options = mask_options(&folder, false);
    let text = std::fs::read_to_string(&options.bake).expect("the description");
    let mut value: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    value["scene"]["file"] = serde_json::json!(options.scene);
    value["materials"] = serde_json::json!({ "whit": { "roughness": 0.5 } });
    options.bake = folder.join("bake.json");
    std::fs::write(&options.bake, value.to_string()).expect("write the description");

    let error = run_mask(&options).expect_err("an unknown material");
    let report = tandoor::ErrorReport::from(&error);
    assert_eq!(report.code, "unknown_name");
    assert_eq!(report.materials, ["whit"]);
    assert_eq!(report.fix.as_deref(), Some("use white in place of whit"));
    assert!(!options.mask.exists(), "a refused run writes nothing");

    let _ = std::fs::remove_dir_all(&folder);
}

/// A manifest of the page `kitchen` that names one file, and that file.
fn kitchen_file(folder: &Path, name: &str) -> PathBuf {
    let manifest = serde_json::json!({
        "format": "tandoor.manifest",
        "page": { "name": "kitchen" },
        "outputs": [{ "file": name, "kind": "radiance" }]
    });
    std::fs::write(folder.join("kitchen.manifest.json"), manifest.to_string())
        .expect("the manifest");
    let file = folder.join(name);
    std::fs::write(&file, b"kept").expect("the file");
    file
}

#[test]
fn a_mask_does_not_replace_another_pages_file() {
    let folder = temp_folder("another-page");
    let kept = kitchen_file(&folder, "analytic-mask.bin");
    for force in [false, true] {
        let error = run_mask(&mask_options(&folder, force)).expect_err("the kitchen's file");
        assert!(
            matches!(&error, BakeError::OutputOfAnotherPage { owner, .. } if owner == "kitchen"),
            "force {force}: {error}"
        );
    }
    assert_eq!(std::fs::read(&kept).expect("the file"), b"kept");
    assert!(!folder.join("analytic-record.bin").exists());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_cancelled_mask_writes_nothing() {
    let folder = temp_folder("cancelled");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let error = mask(&mask_options(&folder, false), &cancel, |_| {}).expect_err("a cancelled run");
    assert!(matches!(error, BakeError::Cancelled), "{error}");
    assert_eq!(std::fs::read_dir(&folder).expect("the folder").count(), 0);
    let _ = std::fs::remove_dir_all(&folder);
}
