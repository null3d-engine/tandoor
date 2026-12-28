//! The command line's grammar and its mapping onto the library's options.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use clap::{ArgAction, Parser, Subcommand};
use tandoor::{DiagnosticOptions, DirectionOutput, OutputTarget, RowRange};

#[derive(Debug, Parser)]
#[command(
    name = "tandoor",
    version,
    about = "A fast, engine-agnostic light-map baker for glTF scenes"
)]
pub struct Cli {
    /// Print one JSON object on standard output in place of the text, with
    /// the result, the warnings and any error.
    #[arg(
        long,
        global = true,
        value_name = "BOOL",
        num_args = 0..=1,
        require_equals = true,
        action = ArgAction::Set,
        default_value_t = false,
        default_missing_value = "true",
        hide_default_value = true,
        hide_possible_values = true
    )]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

/// True when the words of a command line ask for JSON.
///
/// It answers for a command line that does not parse, so it reads the words
/// themselves, up to the `--` that ends the options.
pub fn asks_for_json(words: impl IntoIterator<Item = OsString>) -> bool {
    words
        .into_iter()
        .take_while(|word| word != "--")
        .any(|word| word == "--json" || word == "--json=true")
}

impl Command {
    /// The command's own name, as the JSON output reports it.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Devices => "devices",
            Self::Smoke => "smoke",
            Self::Validate { .. } => "validate",
            Self::Probe { .. } => "probe",
            Self::Mask { .. } => "mask",
            Self::Bake { .. } => "bake",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List the GPU adapters, their features and the limits the baker reads.
    Devices,
    /// Build a triangle's ray-query structures, trace one ray, and read it back.
    Smoke,
    /// Check a bake description against the scene it names, without a GPU.
    Validate {
        /// The bake description, as JSON.
        bake: PathBuf,
        /// Check the description alone and do not open its scene.
        #[arg(long)]
        description_only: bool,
    },
    /// Trace a page and measure it.
    Probe {
        /// The glTF scene.
        scene: PathBuf,
        /// The bake description.
        bake: PathBuf,
        /// The page index in the bake description.
        #[arg(long, default_value_t = 0)]
        page: usize,
        /// The shipped page side in texels. Defaults to the bake page's side.
        #[arg(long)]
        shipped_size: Option<u32>,
        /// A page side the material samples; repeat for each. The page's
        /// sampledSizes and the shipped size are always included.
        #[arg(long = "sampled-size")]
        sampled_sizes: Vec<u32>,
        /// Write the radiance EXR and the manifest to this folder. The path is
        /// always a folder, even when it ends in `.exr`.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Replace the page's existing output files instead of refusing. A file
        /// of another page is never replaced.
        #[arg(long)]
        force: bool,
        /// Trace with the software hierarchy instead of hardware ray queries.
        #[arg(long)]
        software: bool,
        /// Override the bake description's sample count.
        #[arg(long)]
        samples: Option<u32>,
        /// Set the flat outside-chart share reported for diagnostics, from 0
        /// to 1; defaults to the description's value. The banded rule (beyond
        /// the padding ring, with the page and per-target epsilons) decides
        /// pass or fail, so this share never fails a bake.
        #[arg(long, value_parser = parse_share)]
        max_outside_chart_share: Option<f32>,
        /// Also write the direction EXR, when the description asks for one and
        /// an output folder is given. With no value, the file sits beside the
        /// radiance EXR as `<stem>-direction.exr`. A value names the exact
        /// file.
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        direction: Option<String>,
        /// Write the outside-hit distance histogram to this file. Use it
        /// without --out; the diagnostic leaves the bake output and manifest
        /// unchanged.
        #[arg(long, conflicts_with = "out")]
        footprint_distance: Option<PathBuf>,
        /// Write the page's chart mask: one byte for each page texel, 0 or 1,
        /// row 0 at v = 0.
        #[arg(long)]
        mask: Option<PathBuf>,
        /// Write the per-texel raster record: one 12-byte entry for each
        /// shading texel, in page order, holding the page texel, its owner
        /// triangle and its stored barycentrics as little-endian u32 values.
        #[arg(long)]
        raster_record: Option<PathBuf>,
    },
    /// Rasterise one page and write its chart mask without tracing.
    Mask {
        /// The glTF scene.
        scene: PathBuf,
        /// The bake description.
        bake: PathBuf,
        /// The page name, or its zero-based index.
        #[arg(long, default_value = "0", allow_negative_numbers = true)]
        page: String,
        /// The shipped page side in texels. Defaults to the bake page's side.
        #[arg(long)]
        shipped_size: Option<u32>,
        /// A page side the material samples; repeat for each.
        #[arg(long = "sampled-size")]
        sampled_sizes: Vec<u32>,
        /// Write the chart mask here: one byte for each page texel, 0 or 1,
        /// row 0 at v = 0.
        #[arg(long)]
        out: PathBuf,
        /// Write the per-texel raster record here.
        #[arg(long)]
        raster_record: Option<PathBuf>,
        /// Replace an existing file instead of refusing.
        #[arg(long)]
        force: bool,
    },
    /// Bake a page and write its radiance EXR and manifest.
    Bake {
        /// The glTF scene.
        scene: PathBuf,
        /// The bake description.
        bake: PathBuf,
        /// The page name, or its zero-based index.
        #[arg(long, default_value = "0", allow_negative_numbers = true)]
        page: String,
        /// The shipped page side in texels. Defaults to the bake page's side.
        #[arg(long)]
        shipped_size: Option<u32>,
        /// A page side the material samples; repeat for each. The page's
        /// sampledSizes and the shipped size are always included.
        #[arg(long = "sampled-size")]
        sampled_sizes: Vec<u32>,
        /// Write the radiance EXR and the manifest here. A path ending in
        /// `.exr` names the radiance file; the manifest goes beside it.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Replace the page's existing output files instead of refusing. A file
        /// of another page is never replaced.
        #[arg(long)]
        force: bool,
        /// Trace with the software hierarchy instead of hardware ray queries.
        #[arg(long)]
        software: bool,
        /// Override the bake description's sample count.
        #[arg(long)]
        samples: Option<u32>,
        /// Set the flat outside-chart share reported for diagnostics, from 0
        /// to 1; defaults to the description's value. The banded rule (beyond
        /// the padding ring, with the page and per-target epsilons) decides
        /// pass or fail, so this share never fails a bake.
        #[arg(long, value_parser = parse_share)]
        max_outside_chart_share: Option<f32>,
        /// Also write the direction EXR, when the description asks for one and
        /// an output folder is given. With no value, the file sits beside the
        /// radiance EXR as `<stem>-direction.exr`. A value names the exact
        /// file.
        #[arg(long, num_args = 0..=1, default_missing_value = "")]
        direction: Option<String>,
        /// Write the page's chart mask: one byte for each page texel, 0 or 1,
        /// row 0 at v = 0.
        #[arg(long)]
        mask: Option<PathBuf>,
        /// Write the per-texel raster record: one 12-byte entry for each
        /// shading texel, in page order, holding the page texel, its owner
        /// triangle and its stored barycentrics as little-endian u32 values.
        #[arg(long)]
        raster_record: Option<PathBuf>,
        /// Diagnostic row-band probe: trace only the full-width bands that
        /// intersect the page rows START:END (0-based, end-exclusive). The
        /// radiance file keeps full page dimensions with rows outside the
        /// traced full-width bands zero, and the audit, footprint and coverage
        /// checks are diagnostic.
        #[arg(long, value_parser = parse_rows)]
        rows: Option<RowRange>,
    },
}

/// Group the two diagnostic paths, or none when neither was asked for.
pub fn diagnostic_options(
    mask: &Option<PathBuf>,
    raster_record: &Option<PathBuf>,
) -> Option<DiagnosticOptions> {
    if mask.is_none() && raster_record.is_none() {
        return None;
    }
    Some(DiagnosticOptions {
        mask: mask.clone(),
        raster_record: raster_record.clone(),
    })
}

/// True when the output path names a radiance file rather than a folder.
fn is_exr(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exr"))
}

/// Parse a share from 0 to 1.
fn parse_share(value: &str) -> Result<f32, String> {
    let share: f32 = value
        .parse()
        .map_err(|_| format!("{value} is not a number"))?;
    if (0.0..=1.0).contains(&share) {
        Ok(share)
    } else {
        Err(format!("{value} is not from 0 to 1"))
    }
}

/// Parse a diagnostic row range `START:END`, zero-based with END excluded.
fn parse_rows(value: &str) -> Result<RowRange, String> {
    value.parse()
}

/// Map `--out` to the facade's output target.
pub fn output_target(out: &Option<PathBuf>) -> Option<OutputTarget> {
    out.as_ref().map(|path| {
        if is_exr(path) {
            OutputTarget::File(path.clone())
        } else {
            OutputTarget::Folder(path.clone())
        }
    })
}

/// Map `--direction` to the facade's direction choice.
///
/// Absent uses the description's request; an empty value asks for the default
/// name; any other value names the exact file.
pub fn direction_option(value: &Option<String>) -> DirectionOutput {
    match value {
        None => DirectionOutput::Description,
        Some(path) if path.is_empty() => DirectionOutput::Default,
        Some(path) => DirectionOutput::File(PathBuf::from(path)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_out_path_ending_in_exr_is_a_file_target() {
        assert!(is_exr(Path::new("out/room.exr")));
        assert!(is_exr(Path::new("out/ROOM.EXR")));
        assert!(!is_exr(Path::new("out")));
        assert!(!is_exr(Path::new("out/room")));

        let file = Some(PathBuf::from("out/room.exr"));
        assert_eq!(
            output_target(&file),
            Some(OutputTarget::File(PathBuf::from("out/room.exr")))
        );
        let folder = Some(PathBuf::from("out"));
        assert_eq!(
            output_target(&folder),
            Some(OutputTarget::Folder(PathBuf::from("out")))
        );
        assert_eq!(output_target(&None), None);
    }

    #[test]
    fn the_rows_parser_takes_a_half_open_range() {
        assert_eq!(parse_rows("0:1"), Ok(RowRange { start: 0, end: 1 }));
        assert_eq!(
            parse_rows("256:512"),
            Ok(RowRange {
                start: 256,
                end: 512
            })
        );
        for rejected in [
            "5:5", "5:3", "abc", "0", "0:1:2", "0:", ":1", "-1:2", "0:1.5", "",
        ] {
            assert!(parse_rows(rejected).is_err(), "{rejected} must be refused");
        }
    }

    #[test]
    fn the_footprint_share_parser_takes_zero_to_one() {
        assert_eq!(parse_share("0.01"), Ok(0.01));
        assert_eq!(parse_share("0"), Ok(0.0));
        assert_eq!(parse_share("1"), Ok(1.0));
        for rejected in ["1.5", "-0.1", "abc", "NaN", "inf"] {
            assert!(parse_share(rejected).is_err(), "{rejected} must be refused");
        }
    }

    #[test]
    fn each_command_reports_its_own_name() {
        use clap::CommandFactory;

        for command in Cli::command().get_subcommands() {
            let name = command.get_name();
            let mut words = vec!["tandoor", name];
            if name != "devices" && name != "smoke" {
                words.push("bake.json");
            }
            if !["devices", "smoke", "validate"].contains(&name) {
                words.push("again.json");
            }
            if name == "mask" {
                words.extend(["--out", "mask.bin"]);
            }
            let cli = Cli::try_parse_from(words).expect("the least arguments");
            assert_eq!(cli.command.name(), name);
        }
    }
}
