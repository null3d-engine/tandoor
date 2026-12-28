//! The statistics the drop-in gate reads.
//!
//! Definitions, so a number cannot drift from its meaning:
//!
//! - A chart texel is one the mask marks. An exclusion input removes texels
//!   from every statistic; excluded texels are not chart texels for the
//!   statistics. The chart count before exclusion is kept so a gate can see
//!   how much of the chart the exclusion removed.
//! - Luminance is the linear Rec. 709 sum of the RGB channels.
//! - A texel is comparable when its reference luminance is above the small
//!   epsilon. A reference at or below it cannot define a ratio, so it is
//!   excluded from the ratios and the luminance error, and counted as
//!   near-black. Its candidate luminance is still reported: a bright candidate
//!   there is a light leak the gate must see.
//! - A per-channel mean ratio reads a channel only when that channel's
//!   reference value is above the epsilon. It is the mean of the per-texel
//!   ratios. The channel's comparable count and share are reported beside it.
//! - The luminance relative error is `(candidate - reference) / reference`.
//!   The median and the mean are signed, so a one-sided bias keeps its sign.
//!   The 99th percentile is of the absolute error, so the tail cannot hide
//!   behind a sign.
//! - A block ratio is the same per-channel mean over the block's texels. The
//!   maximum deviation is the largest `|ratio - 1|` over every block and
//!   channel.
//! - The comparable share is the comparable texels over the chart texels before
//!   exclusion. The per-channel and near-black shares use the same denominator,
//!   so exclusion lowers them too. A tiny basis, whether from a dark reference
//!   or an exclusion, cannot pass silently: the caller sets a minimum share.

use serde::Serialize;

use crate::error::ParityError;
use crate::image::{Image, Mask};

/// The block side when the caller does not choose one.
pub const DEFAULT_BLOCK: usize = 64;

/// Linear radiance at or below this is near-black for the gate.
pub const DEFAULT_EPSILON: f64 = 1e-4;

/// The share of chart texels that must be comparable for a gate result.
pub const DEFAULT_MIN_COMPARABLE_SHARE: f64 = 0.5;

/// The most chart texels a user exclusion may remove, as a fraction. A mask
/// chosen after the comparison must not remove a large part of the evidence.
pub const DEFAULT_MAX_EXCLUSION_SHARE: f64 = 0.10;

/// The identity floor. Zero leaves every value unchanged.
pub const DEFAULT_FLOOR: f64 = 0.0;

/// Rec. 709 linear-luminance weights.
pub const LUMINANCE_WEIGHTS: [f64; 3] = [0.2126, 0.7152, 0.0722];

/// The linear luminance of an RGB texel.
pub fn luminance(pixel: [f32; 3]) -> f64 {
    LUMINANCE_WEIGHTS[0] * f64::from(pixel[0])
        + LUMINANCE_WEIGHTS[1] * f64::from(pixel[1])
        + LUMINANCE_WEIGHTS[2] * f64::from(pixel[2])
}

/// Apply a runtime floor per channel. Zero is the identity.
pub(crate) fn floored(pixel: [f32; 3], floor: f64) -> [f32; 3] {
    if floor > 0.0 {
        let floor = floor as f32;
        pixel.map(|value| value.max(floor))
    } else {
        pixel
    }
}

/// The settings that shape a comparison.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompareOptions {
    pub block: usize,
    pub epsilon: f64,
    pub min_comparable_share: f64,
    pub max_exclusion_share: f64,
    /// A runtime radiance floor applied to both sides before every statistic.
    /// Zero is the identity.
    pub floor: f64,
}

impl Default for CompareOptions {
    fn default() -> Self {
        Self {
            block: DEFAULT_BLOCK,
            epsilon: DEFAULT_EPSILON,
            min_comparable_share: DEFAULT_MIN_COMPARABLE_SHARE,
            max_exclusion_share: DEFAULT_MAX_EXCLUSION_SHARE,
            floor: DEFAULT_FLOOR,
        }
    }
}

/// Everything a gate needs from one comparison.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub width: usize,
    pub height: usize,
    pub block_size: usize,
    pub epsilon: f64,
    /// The least comparable share the caller accepted.
    pub min_comparable_share: f64,
    pub page_texels: u64,
    /// The chart texels after the user exclusion removes its texels. This is
    /// the statistics basis: every count below uses it.
    pub chart_texels: u64,
    /// The chart texels the chart mask marked before any exclusion.
    pub chart_texels_before_exclusion: u64,
    /// The share of page texels outside the chart mask. It does not include
    /// the user exclusion; see `exclusion`.
    pub excluded_share: f64,
    /// The most chart-texel share a user exclusion may remove.
    pub max_exclusion_share: f64,
    /// The consumer exclusion input, when one was supplied.
    pub exclusion: Option<Exclusion>,
    /// The runtime radiance floor applied to both sides before every
    /// statistic. Zero is the identity.
    pub floor: f64,
    /// Texels with a channel below the floor, counted before flooring.
    pub below_floor: BelowFloor,
    /// Chart texels with reference luminance above the epsilon.
    pub comparable_texels: u64,
    /// Comparable texels over the chart texels before exclusion.
    pub comparable_share: f64,
    pub reference_below_epsilon: u64,
    /// Chart texels whose reference luminance is near-black, over the chart
    /// texels before exclusion. Excluded texels stay in the denominator.
    pub reference_near_black_share: f64,
    pub candidate_below_epsilon: u64,
    pub both_below_epsilon: u64,
    /// Comparable texels whose candidate luminance is at or below the epsilon.
    pub candidate_below_epsilon_compared: u64,
    /// The candidate light in reference-near-black texels.
    pub near_black: NearBlackLeak,
    pub channel_mean_ratio: [Option<f64>; 3],
    /// Texels behind each channel mean ratio.
    pub channel_comparable: [u64; 3],
    /// Each channel's comparable count over the chart texels before exclusion.
    pub channel_comparable_share: [f64; 3],
    pub luminance_error: LuminanceError,
    pub worst_texel: WorstTexel,
    pub blocks: BlockTable,
}

/// The texels a consumer exclusion input removed from the statistics.
#[derive(Debug, Clone, Serialize)]
pub struct Exclusion {
    /// Page texels the exclusion input marks.
    pub texels: u64,
    /// Chart texels the exclusion removes from every statistic.
    pub chart_texels: u64,
    /// `texels` over the page texels.
    pub page_share: f64,
    /// `chart_texels` over the chart texels before exclusion.
    pub chart_share: f64,
}

/// Texels whose channels fall below the runtime floor, counted before the
/// floor is applied. A texel is below the floor when any channel is below it.
/// The floor makes a sub-floor difference invisible to the ratios, so these
/// counts are the only report of it.
#[derive(Debug, Clone, Serialize)]
pub struct BelowFloor {
    /// Chart texels after exclusion with a reference channel below the floor.
    pub reference: u64,
    /// Chart texels after exclusion with a candidate channel below the floor.
    pub candidate: u64,
    /// The reference and the candidate both have a channel below the floor.
    pub both: u64,
    /// The reference or the candidate has a channel below the floor.
    pub either: u64,
    /// The reference count over the chart texels after exclusion.
    pub reference_share: f64,
    /// The candidate count over the chart texels after exclusion.
    pub candidate_share: f64,
    /// The both count over the chart texels after exclusion.
    pub both_share: f64,
    /// The either count over the chart texels after exclusion.
    pub either_share: f64,
}

/// The candidate light that a reference-near-black region would otherwise hide.
#[derive(Debug, Clone, Serialize)]
pub struct NearBlackLeak {
    /// Chart texels with reference luminance at or below the epsilon.
    pub texels: u64,
    /// Those texels whose candidate luminance is above the epsilon.
    pub candidate_above_epsilon: u64,
    /// The mean candidate luminance over the near-black reference texels.
    pub candidate_luminance_mean: Option<f64>,
    /// The mean candidate luminance over the near-black reference texels whose
    /// candidate is above the epsilon.
    pub candidate_luminance_mean_above_epsilon: Option<f64>,
    /// The largest candidate luminance over the near-black reference texels.
    pub candidate_luminance_max: Option<f64>,
    /// The texel with the largest candidate luminance.
    pub worst: Option<NearBlackTexel>,
}

/// The brightest candidate texel in a reference-near-black region.
#[derive(Debug, Clone, Serialize)]
pub struct NearBlackTexel {
    pub x: usize,
    pub y: usize,
    pub reference: [f32; 3],
    pub candidate: [f32; 3],
    pub reference_luminance: f64,
    pub candidate_luminance: f64,
}

/// The signed and tail measures of the luminance relative error.
#[derive(Debug, Clone, Serialize)]
pub struct LuminanceError {
    /// The nearest-rank median. Negative means the candidate is darker.
    pub median: f64,
    /// The signed mean; its sign is the direction of a bias.
    pub mean: f64,
    /// The nearest-rank 99th percentile of the absolute error.
    pub p99_absolute: f64,
}

/// The texel with the largest absolute luminance relative error.
#[derive(Debug, Clone, Serialize)]
pub struct WorstTexel {
    pub x: usize,
    pub y: usize,
    pub reference: [f32; 3],
    pub candidate: [f32; 3],
    pub reference_luminance: f64,
    pub candidate_luminance: f64,
    pub relative_error: f64,
}

/// The block ratios across the page.
#[derive(Debug, Clone, Serialize)]
pub struct BlockTable {
    pub size: usize,
    pub columns: usize,
    pub rows: usize,
    /// Every grid cell, including cells with no chart texels.
    pub count: usize,
    pub max_deviation: Option<BlockDeviation>,
    pub blocks: Vec<Block>,
}

/// One block's per-channel mean ratio.
#[derive(Debug, Clone, Serialize)]
pub struct Block {
    pub x: usize,
    pub y: usize,
    pub texels: u64,
    /// Texels behind each channel mean ratio.
    pub comparable: [u64; 3],
    pub mean_ratio: [Option<f64>; 3],
}

/// The block and channel with the largest departure from unity.
#[derive(Debug, Clone, Serialize)]
pub struct BlockDeviation {
    pub x: usize,
    pub y: usize,
    pub channel: usize,
    pub ratio: f64,
    pub deviation: f64,
}

/// Compare two pages over the chart texels only.
pub fn compare(
    reference: &Image,
    candidate: &Image,
    mask: &Mask,
    options: &CompareOptions,
) -> Result<Report, ParityError> {
    compare_with(reference, candidate, mask, None, options)
}

/// Compare two pages, removing the texels a consumer exclusion marks.
///
/// Excluded texels are not chart texels for any statistic. The comparable and
/// per-channel shares use the chart texels before exclusion, so an exclusion
/// that removes much of the chart lowers the share and cannot hide a small
/// basis.
pub fn compare_with(
    reference: &Image,
    candidate: &Image,
    mask: &Mask,
    exclude: Option<&Mask>,
    options: &CompareOptions,
) -> Result<Report, ParityError> {
    if options.block == 0 {
        return Err(ParityError::ZeroBlock {
            block: options.block,
        });
    }
    if !(0.0..=1.0).contains(&options.min_comparable_share) {
        return Err(ParityError::InvalidMinimumShare {
            share: options.min_comparable_share,
        });
    }
    if !(0.0..=1.0).contains(&options.max_exclusion_share) {
        return Err(ParityError::InvalidMaximumExclusionShare {
            share: options.max_exclusion_share,
        });
    }
    if !(options.floor.is_finite() && options.floor >= 0.0 && options.floor <= f64::from(f32::MAX))
    {
        return Err(ParityError::InvalidFloor {
            floor: options.floor,
        });
    }
    check_size(
        "the candidate",
        candidate.width,
        candidate.height,
        reference,
    )?;
    check_size("the mask", mask.width, mask.height, reference)?;
    if let Some(exclude) = exclude {
        check_size(
            "the exclusion mask",
            exclude.width,
            exclude.height,
            reference,
        )?;
    }
    reference.check_finite("the reference")?;
    candidate.check_finite("the candidate")?;

    let width = reference.width;
    let height = reference.height;
    let page_texels = (width * height) as u64;
    let chart_before = mask.chart_texels();
    if chart_before == 0 {
        return Err(ParityError::EmptyMask);
    }
    let excluded_from_chart = exclude.map_or(0, |exclude| {
        (0..width * height)
            .filter(|&index| mask.chart[index] && exclude.chart[index])
            .count() as u64
    });
    let chart_texels = chart_before - excluded_from_chart;
    if chart_texels == 0 {
        // The exclusion removed every chart texel, so no basis remains.
        return Err(ParityError::ComparableShare {
            comparable: 0,
            chart: chart_before,
            share_percent: 0.0,
            minimum_percent: options.min_comparable_share * 100.0,
        });
    }
    let exclusion_share = excluded_from_chart as f64 / chart_before as f64;
    if exclusion_share > options.max_exclusion_share {
        return Err(ParityError::ExclusionShare {
            removed: excluded_from_chart,
            chart: chart_before,
            share_percent: exclusion_share * 100.0,
            maximum_percent: options.max_exclusion_share * 100.0,
        });
    }

    let blocks_x = width.div_ceil(options.block);
    let blocks_y = height.div_ceil(options.block);
    let mut accumulators = vec![BlockAccumulator::default(); blocks_x * blocks_y];

    let mut channel_ratio_sum = [0.0_f64; 3];
    let mut channel_ratio_count = [0_u64; 3];
    let mut errors: Vec<f64> = Vec::new();
    let mut below = BelowEpsilon::default();
    let mut below_floor = BelowFloorAccumulator::default();
    let mut leak = NearBlackAccumulator::default();
    let mut worst: Option<(usize, f64)> = None;
    let floor_applies = options.floor > 0.0;
    let floor = options.floor as f32;

    for index in 0..width * height {
        if !mask.chart[index] || exclude.is_some_and(|exclude| exclude.chart[index]) {
            continue;
        }
        let raw_reference = reference.pixels[index];
        let raw_candidate = candidate.pixels[index];
        if floor_applies {
            // Count the sub-floor texels before raising the values. A bias
            // beneath the floor is invisible to every ratio, so these counts
            // report it.
            let reference_below = raw_reference.iter().any(|&value| value < floor);
            let candidate_below = raw_candidate.iter().any(|&value| value < floor);
            below_floor.reference += u64::from(reference_below);
            below_floor.candidate += u64::from(candidate_below);
            below_floor.both += u64::from(reference_below && candidate_below);
            below_floor.either += u64::from(reference_below || candidate_below);
        }
        let reference_pixel = floored(raw_reference, options.floor);
        let candidate_pixel = floored(raw_candidate, options.floor);
        let reference_luminance = luminance(reference_pixel);
        let candidate_luminance = luminance(candidate_pixel);

        let reference_near_black = reference_luminance <= options.epsilon;
        let candidate_near_black = candidate_luminance <= options.epsilon;
        below.reference += u64::from(reference_near_black);
        below.candidate += u64::from(candidate_near_black);
        below.both += u64::from(reference_near_black && candidate_near_black);

        let block_column = (index % width) / options.block;
        let block_row = (index / width) / options.block;
        let block = &mut accumulators[block_row * blocks_x + block_column];
        block.texels += 1;

        for channel in 0..3 {
            let reference_value = f64::from(reference_pixel[channel]);
            if reference_value > options.epsilon {
                let ratio = f64::from(candidate_pixel[channel]) / reference_value;
                channel_ratio_sum[channel] += ratio;
                channel_ratio_count[channel] += 1;
                block.ratio_sum[channel] += ratio;
                block.ratio_count[channel] += 1;
            }
        }

        if reference_near_black {
            // A bright candidate here is a light leak. Keep its magnitude so
            // the gate cannot miss it.
            leak.texels += 1;
            leak.candidate_luminance_sum += candidate_luminance;
            if !candidate_near_black {
                leak.candidate_above_epsilon += 1;
                leak.candidate_above_sum += candidate_luminance;
            }
            if leak
                .max
                .is_none_or(|(value, _)| candidate_luminance > value)
            {
                leak.max = Some((candidate_luminance, index));
            }
            continue;
        }

        let relative_error = (candidate_luminance - reference_luminance) / reference_luminance;
        errors.push(relative_error);
        if candidate_near_black {
            below.candidate_compared += 1;
        }
        if worst.is_none_or(|(_, value)| relative_error.abs() > value.abs()) {
            worst = Some((index, relative_error));
        }
    }

    let comparable_texels = errors.len() as u64;
    if comparable_texels == 0 {
        return Err(ParityError::NoComparable {
            epsilon: options.epsilon,
        });
    }
    let comparable_share = comparable_texels as f64 / chart_before as f64;
    if comparable_share < options.min_comparable_share {
        return Err(ParityError::ComparableShare {
            comparable: comparable_texels,
            chart: chart_before,
            share_percent: comparable_share * 100.0,
            minimum_percent: options.min_comparable_share * 100.0,
        });
    }

    let mean = errors.iter().sum::<f64>() / comparable_texels as f64;
    let median = order_statistic(&mut errors, 0.5, f64::total_cmp);
    let p99_absolute = order_statistic(&mut errors, 0.99, |a, b| a.abs().total_cmp(&b.abs())).abs();

    let (worst_index, relative_error) = worst.expect("a comparable texel was found");
    let worst_reference = floored(reference.pixels[worst_index], options.floor);
    let worst_candidate = floored(candidate.pixels[worst_index], options.floor);
    let worst_texel = WorstTexel {
        x: worst_index % width,
        y: worst_index / width,
        reference: worst_reference,
        candidate: worst_candidate,
        reference_luminance: luminance(worst_reference),
        candidate_luminance: luminance(worst_candidate),
        relative_error,
    };

    let channel_mean_ratio = std::array::from_fn(|channel| {
        (channel_ratio_count[channel] > 0)
            .then(|| channel_ratio_sum[channel] / channel_ratio_count[channel] as f64)
    });
    let channel_comparable_share =
        std::array::from_fn(|channel| channel_ratio_count[channel] as f64 / chart_before as f64);

    let mut blocks = Vec::with_capacity(accumulators.len());
    let mut max_deviation: Option<BlockDeviation> = None;
    for row in 0..blocks_y {
        for column in 0..blocks_x {
            let accumulator = &accumulators[row * blocks_x + column];
            let mean_ratio: [Option<f64>; 3] = std::array::from_fn(|channel| {
                (accumulator.ratio_count[channel] > 0).then(|| {
                    accumulator.ratio_sum[channel] / accumulator.ratio_count[channel] as f64
                })
            });
            for (channel, ratio) in mean_ratio.iter().enumerate() {
                let Some(ratio) = *ratio else {
                    continue;
                };
                let deviation = ratio - 1.0;
                if max_deviation
                    .as_ref()
                    .is_none_or(|current| deviation.abs() > current.deviation.abs())
                {
                    max_deviation = Some(BlockDeviation {
                        x: column,
                        y: row,
                        channel,
                        ratio,
                        deviation,
                    });
                }
            }
            blocks.push(Block {
                x: column,
                y: row,
                texels: accumulator.texels,
                comparable: accumulator.ratio_count,
                mean_ratio,
            });
        }
    }

    let near_black = NearBlackLeak {
        texels: leak.texels,
        candidate_above_epsilon: leak.candidate_above_epsilon,
        candidate_luminance_mean: if leak.texels > 0 {
            Some(leak.candidate_luminance_sum / leak.texels as f64)
        } else {
            None
        },
        candidate_luminance_mean_above_epsilon: if leak.candidate_above_epsilon > 0 {
            Some(leak.candidate_above_sum / leak.candidate_above_epsilon as f64)
        } else {
            None
        },
        candidate_luminance_max: leak.max.map(|(value, _)| value),
        worst: leak.max.map(|(value, index)| {
            let reference_pixel = floored(reference.pixels[index], options.floor);
            let candidate_pixel = floored(candidate.pixels[index], options.floor);
            NearBlackTexel {
                x: index % width,
                y: index / width,
                reference: reference_pixel,
                candidate: candidate_pixel,
                reference_luminance: luminance(reference_pixel),
                candidate_luminance: value,
            }
        }),
    };

    let exclusion = exclude.map(|exclude| {
        let texels = exclude.chart_texels();
        Exclusion {
            texels,
            chart_texels: excluded_from_chart,
            page_share: texels as f64 / page_texels as f64,
            chart_share: excluded_from_chart as f64 / chart_before as f64,
        }
    });
    let excluded = page_texels - chart_before;
    Ok(Report {
        width,
        height,
        block_size: options.block,
        epsilon: options.epsilon,
        min_comparable_share: options.min_comparable_share,
        page_texels,
        chart_texels,
        chart_texels_before_exclusion: chart_before,
        excluded_share: excluded as f64 / page_texels as f64,
        max_exclusion_share: options.max_exclusion_share,
        exclusion,
        floor: options.floor,
        below_floor: BelowFloor {
            reference: below_floor.reference,
            candidate: below_floor.candidate,
            both: below_floor.both,
            either: below_floor.either,
            reference_share: below_floor.reference as f64 / chart_texels as f64,
            candidate_share: below_floor.candidate as f64 / chart_texels as f64,
            both_share: below_floor.both as f64 / chart_texels as f64,
            either_share: below_floor.either as f64 / chart_texels as f64,
        },
        comparable_texels,
        comparable_share,
        reference_below_epsilon: below.reference,
        reference_near_black_share: below.reference as f64 / chart_before as f64,
        candidate_below_epsilon: below.candidate,
        both_below_epsilon: below.both,
        candidate_below_epsilon_compared: below.candidate_compared,
        near_black,
        channel_mean_ratio,
        channel_comparable: channel_ratio_count,
        channel_comparable_share,
        luminance_error: LuminanceError {
            median,
            mean,
            p99_absolute,
        },
        worst_texel,
        blocks: BlockTable {
            size: options.block,
            columns: blocks_x,
            rows: blocks_y,
            count: blocks.len(),
            max_deviation,
            blocks,
        },
    })
}

#[derive(Debug, Clone, Default)]
struct BlockAccumulator {
    texels: u64,
    ratio_sum: [f64; 3],
    ratio_count: [u64; 3],
}

#[derive(Debug, Clone, Copy, Default)]
struct BelowEpsilon {
    reference: u64,
    candidate: u64,
    both: u64,
    candidate_compared: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct BelowFloorAccumulator {
    reference: u64,
    candidate: u64,
    both: u64,
    either: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct NearBlackAccumulator {
    texels: u64,
    candidate_above_epsilon: u64,
    candidate_luminance_sum: f64,
    candidate_above_sum: f64,
    max: Option<(f64, usize)>,
}

pub(crate) fn check_size(
    image: &'static str,
    width: usize,
    height: usize,
    reference: &Image,
) -> Result<(), ParityError> {
    if width != reference.width || height != reference.height {
        return Err(ParityError::SizeMismatch {
            image,
            width,
            height,
            reference_width: reference.width,
            reference_height: reference.height,
        });
    }
    Ok(())
}

/// The nearest-rank order statistic of a slice. The rank is
/// `ceil(fraction * len)`, counted from one, so the result is always one of
/// the measured values. Selection is linear on average, which keeps a
/// full-page comparison from sorting millions of values.
fn order_statistic(
    values: &mut [f64],
    fraction: f64,
    compare: impl FnMut(&f64, &f64) -> std::cmp::Ordering,
) -> f64 {
    let rank = ((fraction * values.len() as f64).ceil() as usize).clamp(1, values.len());
    *values.select_nth_unstable_by(rank - 1, compare).1
}
