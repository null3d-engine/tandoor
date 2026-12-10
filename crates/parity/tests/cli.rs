//! End-to-end checks of the `tandoor-parity` binary.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// A temporary folder removed when the test ends.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("tandoor-parity-cli-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create the temporary folder");
        Self { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn write_scaled(path: &Path, width: usize, height: usize, scale: f32) {
    let data: Vec<[f32; 4]> = (0..width * height)
        .map(|index| {
            let value = (1.0 + index as f32 * 0.001) * scale;
            [value, value * 0.5, value * 0.25, 1.0]
        })
        .collect();
    tandoor_core::exr::write_radiance(path, width, height, &data).expect("write radiance");
}

fn write_dark_page(path: &Path, width: usize, height: usize, bright_rows: usize) {
    let data: Vec<[f32; 4]> = (0..width * height)
        .map(|index| {
            let value = if index / width < bright_rows {
                1.0
            } else {
                0.0
            };
            [value, value, value, 1.0]
        })
        .collect();
    tandoor_core::exr::write_radiance(path, width, height, &data).expect("write radiance");
}

fn write_exclusion(
    path: &Path,
    width: usize,
    height: usize,
    lit: impl Fn(usize, usize) -> bool + Sync,
) {
    use ::exr::image::{Blocks, Encoding, Image as ExrImage, SpecificChannels};
    use ::exr::math::Vec2 as ExrVec2;
    use ::exr::meta::attribute::{Compression, LineOrder};
    use ::exr::prelude::WritableImage;

    let channels = SpecificChannels::build()
        .with_channel::<f32>("Y")
        .with_pixel_fn(|position: ExrVec2<usize>| {
            let value = if lit(position.x(), position.y()) {
                1.0
            } else {
                0.0
            };
            (value,)
        });
    let encoding = Encoding {
        compression: Compression::ZIP16,
        blocks: Blocks::ScanLines,
        line_order: LineOrder::Increasing,
    };
    ExrImage::from_encoded_channels((width, height), encoding, channels)
        .write()
        .to_file(path)
        .expect("write the exclusion mask");
}

fn write_floor_page(path: &Path, low: f32) {
    let data: Vec<[f32; 4]> = (0..16)
        .map(|index| {
            let value = if index == 0 { low } else { 1.0 };
            [value, value, value, 1.0]
        })
        .collect();
    tandoor_core::exr::write_radiance(path, 4, 4, &data).expect("write radiance");
}

fn run(arguments: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_tandoor-parity"))
        .args(arguments)
        .output()
        .expect("run the command")
}

#[test]
fn the_command_writes_the_report_and_heatmap() {
    let dir = TempDir::new();
    let reference = dir.join("reference.exr");
    let candidate = dir.join("candidate.exr");
    let report = dir.join("report.json");
    let heatmap = dir.join("difference.ppm");
    write_scaled(&reference, 8, 8, 1.0);
    write_scaled(&candidate, 8, 8, 1.01);

    let output = run(&[
        "compare",
        "--reference",
        reference.to_str().expect("a path"),
        "--candidate",
        candidate.to_str().expect("a path"),
        "--whole-page",
        "--json",
        report.to_str().expect("a path"),
        "--heatmap",
        heatmap.to_str().expect("a path"),
    ]);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("reference: 8 x 8"));
    assert!(stdout.contains("line order increasing"));
    assert!(stdout.contains("channel mean ratio"));
    assert!(stdout.contains("texels, 100.00%"));
    assert!(stdout.contains("whole page"));
    assert!(stdout.contains("heatmap:"));
    assert!(stderr.contains("warning:"), "stderr: {stderr}");

    let text = std::fs::read_to_string(&report).expect("read the report");
    let value: serde_json::Value = serde_json::from_str(&text).expect("parse the report");
    assert_eq!(value["chart_texels"], 64);
    assert_eq!(value["comparable_texels"], 64);
    assert_eq!(value["comparable_share"], 1.0);
    assert_eq!(value["min_comparable_share"], 0.5);
    assert_eq!(value["max_exclusion_share"], 0.1);
    assert_eq!(value["blocks"]["count"], 1);
    assert_eq!(value["near_black"]["texels"], 0);
    assert_eq!(value["channel_comparable"][0], 64);
    let ratio = value["channel_mean_ratio"][0]
        .as_f64()
        .expect("the red ratio");
    assert!((ratio - 1.01).abs() < 1e-6);

    let ppm = std::fs::read(&heatmap).expect("read the heatmap");
    assert!(ppm.starts_with(b"P6\n8 8\n255\n"));
}

#[test]
fn a_comparison_without_a_mask_source_fails() {
    let dir = TempDir::new();
    let reference = dir.join("reference.exr");
    let candidate = dir.join("candidate.exr");
    write_scaled(&reference, 8, 8, 1.0);
    write_scaled(&candidate, 8, 8, 1.0);

    let output = run(&[
        "compare",
        "--reference",
        reference.to_str().expect("a path"),
        "--candidate",
        candidate.to_str().expect("a path"),
    ]);

    assert!(!output.status.success(), "a missing mask must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no chart mask given"), "stderr: {stderr}");
}

#[test]
fn a_size_mismatch_exits_non_zero() {
    let dir = TempDir::new();
    let reference = dir.join("reference.exr");
    let candidate = dir.join("candidate.exr");
    write_scaled(&reference, 8, 8, 1.0);
    write_scaled(&candidate, 4, 4, 1.0);

    let output = run(&[
        "compare",
        "--reference",
        reference.to_str().expect("a path"),
        "--candidate",
        candidate.to_str().expect("a path"),
        "--whole-page",
    ]);

    assert!(!output.status.success(), "a size mismatch must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("but the reference is"), "stderr: {stderr}");
}

#[test]
fn a_low_comparable_share_exits_non_zero() {
    let dir = TempDir::new();
    let reference = dir.join("reference.exr");
    let candidate = dir.join("candidate.exr");
    write_dark_page(&reference, 8, 8, 1);
    write_dark_page(&candidate, 8, 8, 1);

    let output = run(&[
        "compare",
        "--reference",
        reference.to_str().expect("a path"),
        "--candidate",
        candidate.to_str().expect("a path"),
        "--whole-page",
    ]);

    assert!(!output.status.success(), "a tiny basis must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("below the minimum"), "stderr: {stderr}");

    let relaxed = run(&[
        "compare",
        "--reference",
        reference.to_str().expect("a path"),
        "--candidate",
        candidate.to_str().expect("a path"),
        "--whole-page",
        "--min-comparable-share",
        "0.0",
    ]);
    assert!(
        relaxed.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&relaxed.stderr)
    );
}

#[test]
fn an_exclusion_mask_narrows_the_statistics() {
    let dir = TempDir::new();
    let reference = dir.join("reference.exr");
    let candidate = dir.join("candidate.exr");
    let exclusion = dir.join("exclude.exr");
    let report = dir.join("report.json");
    let heatmap = dir.join("difference.ppm");
    write_dark_page(&reference, 4, 4, 4);
    write_dark_page(&candidate, 4, 4, 4);
    write_exclusion(&exclusion, 4, 4, |x, _| x == 0);

    let output = run(&[
        "compare",
        "--reference",
        reference.to_str().expect("a path"),
        "--candidate",
        candidate.to_str().expect("a path"),
        "--whole-page",
        "--exclude",
        exclusion.to_str().expect("a path"),
        "--max-exclusion-share",
        "1.0",
        "--json",
        report.to_str().expect("a path"),
        "--heatmap",
        heatmap.to_str().expect("a path"),
    ]);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("exclude: EXR mask"), "stdout: {stdout}");
    assert!(
        stdout.contains("user exclusion: 4 texels marked"),
        "stdout: {stdout}"
    );

    let text = std::fs::read_to_string(&report).expect("read the report");
    let value: serde_json::Value = serde_json::from_str(&text).expect("parse the report");
    assert_eq!(value["chart_texels_before_exclusion"], 16);
    assert_eq!(value["chart_texels"], 12);
    assert_eq!(value["exclusion"]["texels"], 4);
    assert_eq!(value["exclusion"]["chart_texels"], 4);
    assert!((value["exclusion"]["page_share"].as_f64().unwrap() - 0.25).abs() < 1e-12);
    assert!((value["exclusion"]["chart_share"].as_f64().unwrap() - 0.25).abs() < 1e-12);

    let ppm = std::fs::read(&heatmap).expect("read the heatmap");
    let header = b"P6\n4 4\n255\n";
    assert_eq!(&ppm[..header.len()], header);
    let pixels = &ppm[header.len()..];
    assert_eq!(&pixels[0..3], &[0, 0, 0], "the excluded texel is black");
    assert_eq!(
        &pixels[3..6],
        &[128, 128, 128],
        "the compared texel keeps the no-change grey"
    );
}

#[test]
fn an_exclusion_over_the_cap_exits_non_zero() {
    let dir = TempDir::new();
    let reference = dir.join("reference.exr");
    let candidate = dir.join("candidate.exr");
    let exclusion = dir.join("exclude.exr");
    write_dark_page(&reference, 4, 4, 4);
    write_dark_page(&candidate, 4, 4, 4);
    // Four of sixteen chart texels is 25 per cent, above the default 10.
    write_exclusion(&exclusion, 4, 4, |x, _| x == 0);

    let output = run(&[
        "compare",
        "--reference",
        reference.to_str().expect("a path"),
        "--candidate",
        candidate.to_str().expect("a path"),
        "--whole-page",
        "--exclude",
        exclusion.to_str().expect("a path"),
    ]);

    assert!(!output.status.success(), "an over-cap exclusion must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("above the maximum"), "stderr: {stderr}");
    assert!(stderr.contains("4 of 16 chart texels"), "stderr: {stderr}");
}

#[test]
fn a_floor_hides_a_sub_floor_difference() {
    let dir = TempDir::new();
    let reference = dir.join("reference.exr");
    let candidate = dir.join("candidate.exr");
    let report = dir.join("report.json");
    write_floor_page(&reference, 0.01);
    write_floor_page(&candidate, 0.09);

    let output = run(&[
        "compare",
        "--reference",
        reference.to_str().expect("a path"),
        "--candidate",
        candidate.to_str().expect("a path"),
        "--whole-page",
        "--floor",
        "0.1",
        "--json",
        report.to_str().expect("a path"),
    ]);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("floor: 0.100000"), "stdout: {stdout}");
    assert!(
        stdout.contains("below floor before flooring"),
        "stdout: {stdout}"
    );

    let text = std::fs::read_to_string(&report).expect("read the report");
    let value: serde_json::Value = serde_json::from_str(&text).expect("parse the report");
    assert_eq!(value["floor"], 0.1);
    assert_eq!(value["below_floor"]["reference"], 1);
    assert_eq!(value["below_floor"]["candidate"], 1);
    assert_eq!(value["below_floor"]["both"], 1);
    assert_eq!(value["below_floor"]["either"], 1);
    let ratio = value["channel_mean_ratio"][0]
        .as_f64()
        .expect("the red ratio");
    assert!((ratio - 1.0).abs() < 1e-9, "ratio {ratio}");
    assert_eq!(value["worst_texel"]["relative_error"], 0.0);
}

#[test]
fn the_candidate_mask_restricts_the_chart_set() {
    let dir = TempDir::new();
    let reference = dir.join("reference.exr");
    let candidate = dir.join("candidate.exr");
    let reference_mask = dir.join("reference-mask.exr");
    let candidate_mask = dir.join("candidate-mask.bin");
    let report = dir.join("report.json");
    write_scaled(&reference, 4, 4, 1.0);
    write_scaled(&candidate, 4, 4, 1.01);
    // The reference holds columns 0 and 1 of the top two rows.
    write_exclusion(&reference_mask, 4, 4, |x, y| x < 2 && y < 2);
    // The candidate holds columns 1 and 2 of the same rows, so two texels are
    // in both sets.
    let mut chart = vec![0_u8; 16];
    for y in 0..2 {
        for x in 1..3 {
            chart[y * 4 + x] = 1;
        }
    }
    std::fs::write(&candidate_mask, chart).expect("write the candidate mask");

    let output = run(&[
        "compare",
        "--reference",
        reference.to_str().expect("a path"),
        "--candidate",
        candidate.to_str().expect("a path"),
        "--mask",
        reference_mask.to_str().expect("a path"),
        "--candidate-mask",
        candidate_mask.to_str().expect("a path"),
        "--json",
        report.to_str().expect("a path"),
    ]);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("chart mask: 2 texels"), "stdout: {stdout}");
    assert!(
        stdout.contains("restricted to the candidate chart mask"),
        "stdout: {stdout}"
    );
    let text = std::fs::read_to_string(&report).expect("read the report");
    let value: serde_json::Value = serde_json::from_str(&text).expect("parse the report");
    assert_eq!(value["chart_texels_before_exclusion"], 2);
}
