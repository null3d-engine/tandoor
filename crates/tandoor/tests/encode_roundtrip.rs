//! The encode round trip: a linear bake through Null3D's pinned encoder.
//!
//! The fixture is one white quad under one point light. The light's value at a
//! texel has an analytic form, the light that leaves a white diffuse surface:
//!
//! ```text
//! E / pi = P / (4 pi^2 r^2) * cos
//! ```
//!
//! The baker writes that linear value to an EXR. The encoder normalises it,
//! writes sRGB bytes and records the scale that turns a decoded byte back into
//! the linear value. This test decodes every byte, multiplies by the scale and
//! compares the result with the analytic value. It never reads a reference
//! image: a shared mistake on both sides could pass a comparison against one.
//!
//! The encoder keeps every covered texel at or above sRGB byte 8, so a texel
//! at or below that near-black line was lifted and cannot match the analytic
//! value. The test leaves those out and reports how many there were. The
//! tolerance is relative plus absolute, because one byte is coarse in linear
//! terms near black.
//!
//! The bake runs on the software path, which needs no ray-query feature, so a
//! machine with any GPU adapter can run it.
//!
//! The test needs `bunx` for the pinned encoder. It skips, with a message, when
//! `bunx` is missing and `TANDOOR_ENCODE` is not `1`. CI sets `TANDOOR_ENCODE=1`,
//! where a missing tool or adapter fails instead of skipping.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use tandoor::{
    BakeOptions, CancellationToken, OutputTarget, PageSelection, TraceMode, bake, devices,
};

/// The fixture's page side, in texels.
const PAGE: usize = 32;
/// The fixture's point light position, in the glTF y-up frame.
const LIGHT: [f64; 3] = [0.8, 1.5, 0.8];
/// The fixture's light power, in watts.
const WATTS: f64 = 200.0;
/// The relative error a correct encode may carry, from the byte quantisation.
const RELATIVE_TOLERANCE: f64 = 0.02;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/analytic")
}

fn encode_required() -> bool {
    std::env::var("TANDOOR_ENCODE").is_ok_and(|value| value == "1")
}

fn bunx_available() -> bool {
    Command::new("bunx")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// A temporary folder that removes itself when the test ends, even on failure.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "tandoor-encode-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).expect("create the scratch folder");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The sRGB transfer function's decode, for one byte.
fn srgb_decode(byte: u8) -> f64 {
    let value = f64::from(byte) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// The sRGB transfer function's encode, the mistake a double encode would make.
fn srgb_encode(value: f64) -> f64 {
    let value = value.clamp(0.0, 1.0);
    if value <= 0.003_130_8 {
        12.92 * value
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// The linear light that sRGB byte 8 decodes to, which is the encoder's
/// near-black floor. Every covered texel keeps at least this much light, so a
/// texel dimmer than this cannot be compared with the analytic value.
fn near_black_floor() -> f64 {
    srgb_decode(8)
}

/// The texel that the light's position projects onto.
///
/// The corner nearest the light is (1, 0, 1). The light-map coordinates map it
/// to u = 1 and v = 0, the page's top-right corner, so v = 0 is the top row.
/// The light sits in from that corner, and this is the texel under it.
fn light_texel(width: usize, height: usize) -> (usize, usize) {
    let u = (LIGHT[0] + 1.0) / 2.0;
    let v = (1.0 - LIGHT[2]) / 2.0;
    (
        (u * width as f64).floor() as usize,
        (v * height as f64).floor() as usize,
    )
}

/// The analytic light at one texel's centre.
///
/// The light-map coordinates map the quad's x to u and its minus z to v, so a
/// texel centre gives the world point that the baker shaded.
fn analytic_radiance(column: usize, row: usize, width: usize, height: usize) -> f64 {
    let u = (column as f64 + 0.5) / width as f64;
    let v = (row as f64 + 0.5) / height as f64;
    let point = [2.0 * u - 1.0, 0.0, 1.0 - 2.0 * v];
    let delta = [
        LIGHT[0] - point[0],
        LIGHT[1] - point[1],
        LIGHT[2] - point[2],
    ];
    let distance_squared = delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2];
    let cosine = delta[1] / distance_squared.sqrt();
    WATTS / (4.0 * std::f64::consts::PI * std::f64::consts::PI * distance_squared) * cosine
}

#[test]
fn a_bake_decodes_back_to_the_analytic_light() {
    let started = Instant::now();
    if !bunx_available() {
        assert!(
            !encode_required(),
            "bunx is not on PATH, and TANDOOR_ENCODE=1 requires the pinned Null3D encoder"
        );
        eprintln!(
            "skipping the encode round trip: bunx is not on PATH; set TANDOOR_ENCODE=1 to require it"
        );
        return;
    }
    if devices().is_empty() {
        assert!(
            !encode_required(),
            "no GPU adapter is available, and TANDOOR_ENCODE=1 requires the software bake to run"
        );
        tandoor_gpu::skip_without_adapter("the encode round trip: no GPU adapter is available");
        return;
    }

    let fixture = fixture_dir();
    let model = fixture.join("analytic.gltf");
    let scratch = Scratch::new("roundtrip");
    let exr_dir = scratch.path().join("bake");
    let options = BakeOptions {
        scene: model.clone(),
        bake: fixture.join("analytic.bake.json"),
        page: PageSelection::Index(0),
        shipped_size: None,
        sampled_sizes: Vec::new(),
        samples: None,
        software: true,
        output: Some(OutputTarget::Folder(exr_dir)),
        force: false,
        max_outside_chart_share: None,
        direction: tandoor::DirectionOutput::Description,
        footprint_distance: None,
        diagnostics: None,
        rows: None,
    };
    let report = bake(&options, &CancellationToken::new(), |_| {}).expect("bake the fixture");
    assert_eq!(
        report.mode,
        TraceMode::Software,
        "the round trip must run the software path"
    );
    assert_eq!(
        (report.page.width, report.page.height),
        (PAGE as u32, PAGE as u32)
    );
    let exr = report
        .output
        .expect("the bake wrote an output folder")
        .radiance;

    let metadata_path = scratch.path().join("encoded.json");
    let encoded = Command::new("bunx")
        .args(["@null3d/cli@0.2.8", "assets", "lightmap", "encode"])
        .arg(&exr)
        .arg(&metadata_path)
        .arg("--gltf")
        .arg(&model)
        .args([
            "--uv",
            "1",
            "--encoding",
            "rgb8",
            "--percentile",
            "99.9",
            "--target",
            "0.9",
        ])
        .output()
        .expect("run the pinned encoder");
    assert!(
        encoded.status.success(),
        "the encoder failed:\n{}\n{}",
        String::from_utf8_lossy(&encoded.stdout),
        String::from_utf8_lossy(&encoded.stderr)
    );

    let metadata: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&metadata_path).expect("read the metadata"))
            .expect("parse the metadata");
    let width = metadata["width"].as_u64().expect("width") as usize;
    let height = metadata["height"].as_u64().expect("height") as usize;
    assert_eq!((width, height), (PAGE, PAGE));
    assert_eq!(metadata["encoding"], "rgb8");
    let scale = metadata["scale"].as_f64().expect("scale");
    assert!(scale > 0.0 && scale.is_finite(), "scale is {scale}");
    let payload_name = metadata["radianceFile"]
        .as_str()
        .expect("the metadata names its radiance payload");
    let payload = std::fs::read(metadata_path.with_file_name(payload_name))
        .expect("read the radiance payload");
    assert_eq!(
        payload.len(),
        width * height * 3,
        "rgb8 bytes for every texel"
    );

    let texels = width * height;
    let floor = near_black_floor();
    let mut errors = Vec::with_capacity(texels);
    let mut compared = 0usize;
    let mut excluded = 0usize;
    let mut ratio_sum = 0.0;
    let mut double_gap_sum = 0.0;
    let mut double_gap_min = f64::INFINITY;
    // The worst texel: relative error, its column and row, the decoded value
    // and the analytic value.
    let mut worst = (0.0_f64, (0_usize, 0_usize), 0.0_f64, 0.0_f64);
    let mut brightest = (0.0_f64, (0_usize, 0_usize));
    let mut brightest_expected = (0.0_f64, (0_usize, 0_usize));

    for row in 0..height {
        for column in 0..width {
            let at = (row * width + column) * 3;
            let bytes = &payload[at..at + 3];
            assert_eq!(
                (bytes[0], bytes[1], bytes[2]),
                (bytes[0], bytes[0], bytes[0]),
                "a white light gives equal channels at column {column} and row {row}"
            );
            assert_ne!(
                bytes[0], 0,
                "the quad covers the whole page, so the texel at column {column} and row {row} must carry light"
            );

            let decoded = srgb_decode(bytes[0]) * scale;
            let expected = analytic_radiance(column, row, width, height);
            if decoded > brightest.0 {
                brightest = (decoded, (column, row));
            }
            if expected > brightest_expected.0 {
                brightest_expected = (expected, (column, row));
            }

            // A texel at or below the near-black floor was lifted to it, so it
            // no longer carries the analytic light. Leave it out and count it.
            if expected <= floor {
                excluded += 1;
                continue;
            }
            compared += 1;

            let error = (decoded - expected).abs();
            let relative = error / expected;
            let allowance = RELATIVE_TOLERANCE * expected + floor;
            assert!(
                error <= allowance,
                "the texel at column {column} and row {row} decodes to {decoded:.6} but the analytic value is {expected:.6}; the error {error:.6} is above the allowance {allowance:.6}"
            );
            errors.push(relative);
            ratio_sum += decoded / expected;
            if relative > worst.0 {
                worst = (relative, (column, row), decoded, expected);
            }

            // A double encode would write the sRGB encoding of the normalised
            // value a second time. Decoding it once leaves the wrong light.
            let double_encoded = srgb_encode(expected / scale) * scale;
            let gap = (decoded - double_encoded).abs() / double_encoded;
            double_gap_sum += gap;
            double_gap_min = double_gap_min.min(gap);
        }
    }

    assert!(
        compared > 0,
        "no texel is above the encoder's near-black floor of {floor:.6}"
    );
    errors.sort_by(f64::total_cmp);
    let median = errors[errors.len() / 2];
    let mean_ratio = ratio_sum / compared as f64;
    let double_gap_mean = double_gap_sum / compared as f64;
    let excluded_share = 100.0 * excluded as f64 / texels as f64;

    eprintln!(
        "encode round trip: compared {compared} of {texels} texels ({excluded} below the near-black floor, {excluded_share:.1} per cent); worst {:.4} relative / {:.6} absolute at ({}, {}): decoded {:.6}, analytic {:.6}; median {:.4}; mean ratio {:.6}; double-encode gap mean {:.3} min {:.3}; {:.1} s",
        worst.0,
        (worst.2 - worst.3).abs(),
        worst.1.0,
        worst.1.1,
        worst.2,
        worst.3,
        median,
        mean_ratio,
        double_gap_mean,
        double_gap_min,
        started.elapsed().as_secs_f64()
    );

    // The loop asserts the tolerance on every texel above the floor: a
    // relative share plus one byte's worth at the near-black line, where a step
    // is coarse in linear terms. The line above reports the worst as numbers.

    // The byte search is unbiased over many texels, so the mean ratio sits on
    // one. This bound is far tighter than any per-texel bound.
    assert!(
        (mean_ratio - 1.0).abs() < 0.002,
        "the mean ratio is {mean_ratio:.6}, which is not one within 0.2 per cent"
    );

    // The light stands over the top-right corner of the page: the corner
    // nearest it, at x = 1 and z = 1, maps to u = 1 and v = 0, so v = 0 is the
    // top row. The light is set in from that corner, so the peak is the texel
    // under the light rather than the edge texel. Pin the exact texel and row.
    let expected_peak = light_texel(width, height);
    assert_eq!(
        brightest.1, expected_peak,
        "the brightest texel must be the one under the light, in row {} of the top rows",
        expected_peak.1
    );
    assert_eq!(
        brightest_expected.1, expected_peak,
        "the analytic brightest texel must be the one under the light"
    );

    // A 32 x 32 peak can spread over a few texels, so also pin its direction
    // with a strict inequality. One row toward the lit corner must be brighter
    // than the mirror row on the other side of the page; a vertical flip swaps
    // them.
    let toward_corner = expected_peak
        .1
        .checked_sub(1)
        .expect("the light must project below the top row");
    let mirror_row = height - 1 - toward_corner;
    let decode_at = |column: usize, row: usize| {
        let at = (row * width + column) * 3;
        srgb_decode(payload[at]) * scale
    };
    let toward = decode_at(expected_peak.0, toward_corner);
    let mirror = decode_at(expected_peak.0, mirror_row);
    assert!(
        toward > 1.5 * mirror,
        "the row toward the lit corner ({toward:.6}) must be brighter than its page mirror ({mirror:.6})"
    );

    // A double encode would overshoot most texels by tens of per cent. Even the
    // least affected texel differs by several per cent, so these bounds tell the
    // correct pipeline from the double-encoded one.
    assert!(
        double_gap_mean > 0.1,
        "the decoded light is too close to a double encode: mean gap {double_gap_mean:.3}"
    );
    assert!(
        double_gap_min > 0.02,
        "the decoded light is too close to a double encode: the least gap is {double_gap_min:.3}"
    );
}
