//! The `tandoor-parity compare` command line.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};

use crate::error::ParityError;
use crate::heatmap::{self, write_heatmap};
use crate::image::{Image, Mask};
use crate::stats::{
    CompareOptions, DEFAULT_BLOCK, DEFAULT_FLOOR, DEFAULT_MAX_EXCLUSION_SHARE,
    DEFAULT_MIN_COMPARABLE_SHARE, Report, compare_with,
};

const CHANNELS: [&str; 3] = ["R", "G", "B"];

/// Compare two linear radiance EXRs over chart texels only.
#[derive(Debug, Parser)]
#[command(
    name = "tandoor-parity",
    version,
    about = "Compare two linear radiance EXRs over chart texels only"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print the statistics needed for the drop-in parity gate.
    Compare(CompareArgs),
}

#[derive(Debug, Args)]
pub struct CompareArgs {
    /// The reference linear radiance EXR.
    #[arg(long)]
    pub reference: PathBuf,
    /// The candidate linear radiance EXR.
    #[arg(long)]
    pub candidate: PathBuf,
    /// A mask EXR: the first channel decides, and a non-zero sample is a chart
    /// texel.
    #[arg(long, conflicts_with_all = ["gltf", "bake", "page", "whole_page"])]
    pub mask: Option<PathBuf>,
    /// The glTF scene. Needs --bake; --page picks the page.
    #[arg(long, requires = "bake", conflicts_with = "whole_page")]
    pub gltf: Option<PathBuf>,
    /// The bake description. Needs --gltf.
    #[arg(long, requires = "gltf", conflicts_with = "whole_page")]
    pub bake: Option<PathBuf>,
    /// The page index in the bake description.
    #[arg(
        long,
        default_value_t = 0,
        requires = "bake",
        conflicts_with = "whole_page"
    )]
    pub page: usize,
    /// Compare every page texel instead of the chart texels. A raw difference,
    /// not a gate result.
    #[arg(long, conflicts_with_all = ["mask", "gltf", "bake", "page"])]
    pub whole_page: bool,
    /// The candidate's own chart mask, as `tandoor mask --out` writes it: one
    /// byte for each texel, 0 or 1, row 0 at v = 0. The comparison reads the
    /// reference mask restricted to the texels this mask marks.
    #[arg(long, conflicts_with = "whole_page")]
    pub candidate_mask: Option<PathBuf>,
    /// A mask EXR whose non-zero samples leave every statistic. Use it for the
    /// consumer's zero-filled or post-process texels.
    #[arg(long)]
    pub exclude: Option<PathBuf>,
    /// The block side for the regional ratio table, in texels.
    #[arg(long, default_value_t = DEFAULT_BLOCK)]
    pub block: usize,
    /// The least share of chart texels that must have a comparable reference.
    #[arg(long, default_value_t = DEFAULT_MIN_COMPARABLE_SHARE)]
    pub min_comparable_share: f64,
    /// The most chart texels the exclusion may remove, as a fraction of the
    /// chart before exclusion.
    #[arg(long, default_value_t = DEFAULT_MAX_EXCLUSION_SHARE)]
    pub max_exclusion_share: f64,
    /// A runtime radiance floor applied per channel to both sides before every
    /// statistic. Zero is the identity.
    #[arg(long, default_value_t = DEFAULT_FLOOR)]
    pub floor: f64,
    /// Write the difference heatmap as a binary PPM.
    #[arg(long)]
    pub heatmap: Option<PathBuf>,
    /// Write the full report as JSON.
    #[arg(long)]
    pub json: Option<PathBuf>,
}

/// Parse the command line and run the command.
pub fn run() -> Result<()> {
    execute(Cli::parse())
}

/// Run a parsed command.
pub fn execute(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Compare(args) => compare_command(args),
    }
}

fn compare_command(args: CompareArgs) -> Result<()> {
    let reference = Image::read(&args.reference, "the reference")
        .with_context(|| format!("could not compare {}", args.reference.display()))?;
    let candidate = Image::read(&args.candidate, "the candidate")?;
    let mask = resolve_mask(&args, &reference)?;
    let mask = match &args.candidate_mask {
        Some(path) => {
            let candidate_mask = Mask::read_chart_file(path, candidate.width, candidate.height)?;
            mask.intersect(
                &candidate_mask,
                format!("restricted to the candidate chart mask {}", path.display()),
            )?
        }
        None => mask,
    };
    let exclude = args
        .exclude
        .as_deref()
        .map(|path| Mask::read_as(path, "the exclusion mask"))
        .transpose()?;
    let options = CompareOptions {
        block: args.block,
        epsilon: crate::stats::DEFAULT_EPSILON,
        min_comparable_share: args.min_comparable_share,
        max_exclusion_share: args.max_exclusion_share,
        floor: args.floor,
    };
    let report = compare_with(&reference, &candidate, &mask, exclude.as_ref(), &options)?;
    println!(
        "{}",
        summary(&report, &reference, &candidate, &mask, exclude.as_ref())
    );

    if let Some(path) = &args.heatmap {
        let heatmap_mask = match &exclude {
            Some(exclude) => mask.without(exclude)?,
            None => mask.clone(),
        };
        write_heatmap(
            path,
            &reference,
            &candidate,
            &heatmap_mask,
            options.epsilon,
            options.floor,
        )?;
        println!(
            "{}",
            heatmap::legend(report.width, report.height, options.epsilon, options.floor)
        );
    }
    if let Some(path) = &args.json {
        let text = serde_json::to_string_pretty(&report)
            .context("could not serialize the parity report")?;
        std::fs::write(path, text)
            .with_context(|| format!("could not write {}", path.display()))?;
        println!("JSON: {}", path.display());
    }
    Ok(())
}

fn resolve_mask(args: &CompareArgs, reference: &Image) -> Result<Mask> {
    if let Some(path) = args.mask.as_deref() {
        return Ok(Mask::read(path)?);
    }
    if let Some(gltf) = args.gltf.as_deref() {
        let bake = args
            .bake
            .as_deref()
            .context("--gltf needs --bake to name the page")?;
        return Ok(Mask::from_bake(gltf, bake, args.page)?);
    }
    if args.whole_page {
        eprintln!("warning: --whole-page compares every page texel, not the chart texels only");
        return Ok(Mask::whole(reference.width, reference.height));
    }
    Err(ParityError::MaskRequired.into())
}

/// The one-screen summary. The block table stays in the JSON report.
pub fn summary(
    report: &Report,
    reference: &Image,
    candidate: &Image,
    mask: &Mask,
    exclude: Option<&Mask>,
) -> String {
    let mut text = String::new();
    text.push_str(&format!(
        "tandoor-parity compare: {} x {}\n",
        report.width, report.height
    ));
    text.push_str(&format!("reference: {}\n", reference.describe()));
    text.push_str(&format!("candidate: {}\n", candidate.describe()));
    text.push_str(&format!("mask: {}\n", mask.describe()));
    if let Some(exclude) = exclude {
        text.push_str(&format!("exclude: {}\n", exclude.describe_exclusion()));
    }
    text.push_str(&format!("page texels: {}\n", report.page_texels));
    text.push_str(&format!(
        "chart mask: {} texels ({:.2}% of the page); outside the chart: {} ({:.2}% of the page)\n",
        report.chart_texels_before_exclusion,
        share(
            report.chart_texels_before_exclusion as f64,
            report.page_texels as f64
        ),
        report.page_texels - report.chart_texels_before_exclusion,
        report.excluded_share * 100.0
    ));
    match &report.exclusion {
        Some(exclusion) => text.push_str(&format!(
            "user exclusion: {} texels marked ({:.2}% of the page); removed from the chart: {} ({:.2}% of the chart before exclusion)\n",
            exclusion.texels,
            exclusion.page_share * 100.0,
            exclusion.chart_texels,
            exclusion.chart_share * 100.0
        )),
        None => text.push_str("user exclusion: none\n"),
    }
    text.push_str(&format!(
        "chart texels after exclusion: {} of {} ({:.2}% of the chart before exclusion)\n",
        report.chart_texels,
        report.chart_texels_before_exclusion,
        share(
            report.chart_texels as f64,
            report.chart_texels_before_exclusion as f64
        )
    ));
    if report.floor > 0.0 {
        text.push_str(&format!(
            "floor: {:.6} (values below the floor are raised on both sides before every statistic)\n",
            report.floor
        ));
        text.push_str(&format!(
            "below floor before flooring: reference {} ({:.2}% of the after chart); candidate {} ({:.2}%); both {} ({:.2}%); either {} ({:.2}%)\n",
            report.below_floor.reference,
            report.below_floor.reference_share * 100.0,
            report.below_floor.candidate,
            report.below_floor.candidate_share * 100.0,
            report.below_floor.both,
            report.below_floor.both_share * 100.0,
            report.below_floor.either,
            report.below_floor.either_share * 100.0
        ));
    } else {
        text.push_str("floor: 0.000000 (identity; no below-floor counts)\n");
    }
    text.push_str(&format!(
        "comparable texels: {} of {} after exclusion ({:.2}% of the after chart; {:.2}% of the chart before exclusion); minimum {:.2}% of the chart before exclusion\n",
        report.comparable_texels,
        report.chart_texels,
        share(report.comparable_texels as f64, report.chart_texels as f64),
        report.comparable_share * 100.0,
        report.min_comparable_share * 100.0
    ));
    text.push_str(&format!(
        "near-black chart texels: {} of {} after exclusion ({:.2}% of the after chart; {:.2}% of the chart before exclusion); candidate above epsilon there: {}\n",
        report.near_black.texels,
        report.chart_texels,
        share(report.near_black.texels as f64, report.chart_texels as f64),
        report.reference_near_black_share * 100.0,
        report.near_black.candidate_above_epsilon
    ));
    if report.near_black.texels == 0 {
        text.push_str("near-black leak: none (no near-black chart texels)\n");
    } else if report.near_black.candidate_above_epsilon == 0 {
        text.push_str(&format!(
            "near-black leak: none (candidate at or below epsilon in all {} near-black chart texels)\n",
            report.near_black.texels
        ));
    } else if let Some(worst) = &report.near_black.worst {
        text.push_str(&format!(
            "near-black leak: candidate luminance mean {}, mean above epsilon {}, max {} at ({}, {}) reference {} candidate {}\n",
            optional(report.near_black.candidate_luminance_mean),
            optional(report.near_black.candidate_luminance_mean_above_epsilon),
            optional(report.near_black.candidate_luminance_max),
            worst.x,
            worst.y,
            pixel(worst.reference),
            pixel(worst.candidate)
        ));
    }
    text.push_str(&format!(
        "candidate near-black texels: {}; both near-black: {}; candidate near-black among compared: {}\n",
        report.candidate_below_epsilon,
        report.both_below_epsilon,
        report.candidate_below_epsilon_compared
    ));
    text.push_str(&format!(
        "channel mean ratio (candidate / reference): R {} ({} texels, {:.2}% of the chart before exclusion), G {} ({} texels, {:.2}%), B {} ({} texels, {:.2}%)\n",
        optional(report.channel_mean_ratio[0]),
        report.channel_comparable[0],
        report.channel_comparable_share[0] * 100.0,
        optional(report.channel_mean_ratio[1]),
        report.channel_comparable[1],
        report.channel_comparable_share[1] * 100.0,
        optional(report.channel_mean_ratio[2]),
        report.channel_comparable[2],
        report.channel_comparable_share[2] * 100.0
    ));
    text.push_str(&format!(
        "luminance relative error: median {:+.6}, mean {:+.6}, p99 |error| {:.6}\n",
        report.luminance_error.median,
        report.luminance_error.mean,
        report.luminance_error.p99_absolute
    ));
    let worst = &report.worst_texel;
    text.push_str(&format!(
        "worst texel: ({}, {}) reference {} candidate {} relative error {:+.6}\n",
        worst.x,
        worst.y,
        pixel(worst.reference),
        pixel(worst.candidate),
        worst.relative_error
    ));
    match &report.blocks.max_deviation {
        Some(deviation) => text.push_str(&format!(
            "{}x{} blocks: {}, max |ratio - 1| {:.6} at block ({}, {}) channel {} (ratio {:.6})",
            report.blocks.size,
            report.blocks.size,
            report.blocks.count,
            deviation.deviation.abs(),
            deviation.x,
            deviation.y,
            CHANNELS[deviation.channel],
            deviation.ratio
        )),
        None => text.push_str(&format!(
            "{}x{} blocks: {}, no block has a defined ratio",
            report.blocks.size, report.blocks.size, report.blocks.count
        )),
    }
    text
}

fn optional(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".to_owned(), |value| format!("{value:.6}"))
}

/// A percentage of a whole, or zero when the whole is empty.
fn share(part: f64, whole: f64) -> f64 {
    if whole > 0.0 {
        part / whole * 100.0
    } else {
        0.0
    }
}

fn pixel(pixel: [f32; 3]) -> String {
    format!("({:.6}, {:.6}, {:.6})", pixel[0], pixel[1], pixel[2])
}
