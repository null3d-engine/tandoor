//! The difference heatmap, written as a binary PPM.
//!
//! The colour scale is fixed so two runs are read the same way: grey is no
//! change, red is a candidate at least ten per cent brighter, and blue is a
//! candidate at least ten per cent darker. Values between the ends are linear.
//! A texel the mask excludes is black. A chart texel whose reference and
//! candidate are both near-black has no defined ratio, so it is magenta. A
//! chart texel whose reference is near-black but whose candidate is bright is
//! a light leak and takes an orange-to-white scale, so the leak cannot hide.

use std::path::Path;

use crate::error::ParityError;
use crate::image::{Image, Mask};
use crate::stats::luminance;

/// The relative error at which the heatmap reaches full red or blue.
pub const HEATMAP_LIMIT: f64 = 0.10;

/// The candidate luminance at which the leak scale reaches white.
pub const LEAK_LIMIT: f64 = 1.0;

/// A texel the mask excludes.
pub const UNCOVERED: [u8; 3] = [0, 0, 0];
/// A chart texel with no defined ratio and no leak: both values are near-black.
pub const BELOW_EPSILON: [u8; 3] = [255, 0, 255];
/// The middle of the change scale.
pub const NO_CHANGE: [u8; 3] = [128, 128, 128];
/// A reference-near-black texel with a candidate at the epsilon.
pub const LEAK_ORANGE: [u8; 3] = [255, 128, 0];

/// Write the difference heatmap as a binary PPM with the fixed scale.
pub fn write_heatmap(
    path: &Path,
    reference: &Image,
    candidate: &Image,
    mask: &Mask,
    epsilon: f64,
    floor: f64,
) -> Result<(), ParityError> {
    if !(floor.is_finite() && floor >= 0.0 && floor <= f64::from(f32::MAX)) {
        return Err(ParityError::InvalidFloor { floor });
    }
    crate::stats::check_size(
        "the candidate",
        candidate.width,
        candidate.height,
        reference,
    )?;
    crate::stats::check_size("the mask", mask.width, mask.height, reference)?;
    reference.check_finite("the reference")?;
    candidate.check_finite("the candidate")?;

    let width = reference.width;
    let height = reference.height;
    let mut bytes = Vec::with_capacity(width * height * 3 + 32);
    bytes.extend_from_slice(format!("P6\n{width} {height}\n255\n").as_bytes());
    for index in 0..width * height {
        let colour = if !mask.chart[index] {
            UNCOVERED
        } else {
            let reference_pixel = crate::stats::floored(reference.pixels[index], floor);
            let candidate_pixel = crate::stats::floored(candidate.pixels[index], floor);
            let reference_luminance = luminance(reference_pixel);
            let candidate_luminance = luminance(candidate_pixel);
            if reference_luminance <= epsilon {
                if candidate_luminance <= epsilon {
                    BELOW_EPSILON
                } else {
                    leak_colour(candidate_luminance, epsilon)
                }
            } else {
                let relative_error =
                    (candidate_luminance - reference_luminance) / reference_luminance;
                heat_colour(relative_error)
            }
        };
        bytes.extend_from_slice(&colour);
    }
    std::fs::write(path, bytes).map_err(|source| ParityError::Write {
        path: path.display().to_string(),
        source,
    })
}

/// The legend printed beside a heatmap.
pub fn legend(width: usize, height: usize, epsilon: f64, floor: f64) -> String {
    let floor_line = if floor > 0.0 {
        format!("\n  floor {floor}: values below it are raised before the difference")
    } else {
        String::new()
    };
    format!(
        "heatmap: {width} x {height} PPM, luminance relative error, grey 0, full red +{limit:.0}%, full blue -{limit:.0}%\n  black = not a chart texel or excluded by --exclude\n  magenta = chart texel with reference and candidate luminance at or below {epsilon:.0e}\n  orange to white = chart texel with reference at or below {epsilon:.0e} and a bright candidate, scaled logarithmically by candidate luminance from just above {epsilon:.0e} (orange) to {white:.1} (white){floor_line}",
        limit = HEATMAP_LIMIT * 100.0,
        white = LEAK_LIMIT,
    )
}

/// Map a signed relative error onto the fixed change scale.
fn heat_colour(relative_error: f64) -> [u8; 3] {
    if !relative_error.is_finite() {
        return BELOW_EPSILON;
    }
    let scaled = (relative_error / HEATMAP_LIMIT).clamp(-1.0, 1.0);
    if scaled >= 0.0 {
        [
            128 + (127.0 * scaled).round() as u8,
            (128.0 * (1.0 - scaled)).round() as u8,
            (128.0 * (1.0 - scaled)).round() as u8,
        ]
    } else {
        let amount = -scaled;
        [
            (128.0 * (1.0 - amount)).round() as u8,
            (128.0 * (1.0 - amount)).round() as u8,
            128 + (127.0 * amount).round() as u8,
        ]
    }
}

/// Map a candidate luminance in a reference-near-black texel from orange to
/// white on a logarithmic scale, so a small leak above the epsilon is visible
/// and a large one saturates.
fn leak_colour(candidate_luminance: f64, epsilon: f64) -> [u8; 3] {
    if !candidate_luminance.is_finite() {
        return LEAK_ORANGE;
    }
    let low = epsilon.max(f64::MIN_POSITIVE);
    let span = (LEAK_LIMIT / low).log10();
    if !(span.is_finite() && span > 0.0) {
        return LEAK_ORANGE;
    }
    let amount = ((candidate_luminance / low).log10() / span).clamp(0.0, 1.0);
    [
        255,
        (128.0 + 127.0 * amount).round() as u8,
        (255.0 * amount).round() as u8,
    ]
}
