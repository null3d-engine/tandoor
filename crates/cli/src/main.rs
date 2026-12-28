//! The `tandoor` command: it reads the arguments, runs one library operation
//! and hands the result to the presenter.

use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use clap::error::ErrorKind;
use tandoor::{
    BakeError, BakeOptions, BakeReport, CancellationToken, DirectionOutput, ErrorReport,
    MaskOptions, OutputTarget, PageSelection, SmokeReport, bake, devices, mask, smoke, validate,
    validate_description,
};

use args::{Cli, Command, diagnostic_options, direction_option, output_target};
use output::{Outcome, Presenter};

mod args;
mod histogram;
mod output;
mod text;

/// The exit code for arguments that the parser refuses.
const USAGE_EXIT_CODE: u8 = 2;

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return refuse_arguments(&error),
    };
    let mut presenter = Presenter::new(cli.json, Some(cli.command.name()));
    let outcome = run(cli.command, &mut presenter);
    presenter.finish(&outcome);
    match outcome {
        Ok(_) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

/// Report arguments that the parser refused, or print the help it was asked
/// for.
fn refuse_arguments(error: &clap::Error) -> ExitCode {
    let help = matches!(
        error.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
    );
    if help || !std::env::args_os().any(|argument| argument == "--json") {
        error.exit();
    }
    // The arguments did not parse, so the command they mean is not known.
    Presenter::new(true, None).finish(&Err(Box::new(usage_error(error))));
    ExitCode::from(USAGE_EXIT_CODE)
}

/// The parser's message and its tip, without the usage text.
fn usage_error(error: &clap::Error) -> ErrorReport {
    let text = error.render().to_string();
    let mut parts = text.split("\n\n").map(str::trim);
    let message = parts.next().unwrap_or_default();
    let report = ErrorReport::new("usage", message.trim_start_matches("error: "));
    match parts.find_map(|part| part.strip_prefix("tip: ")) {
        Some(tip) => report.fix(tip),
        None => report,
    }
}

fn run(command: Command, presenter: &mut Presenter) -> Result<Outcome, Box<ErrorReport>> {
    match command {
        Command::Devices => Ok(Outcome::Devices(devices())),
        Command::Smoke => Ok(Outcome::Smoke(require_hit(smoke()?)?)),
        Command::Validate {
            bake,
            description_only,
        } => {
            let report = if description_only {
                validate_description(&bake)
            } else {
                validate(&bake)
            }?;
            for warning in &report.warnings {
                presenter.warn(warning.clone());
            }
            Ok(Outcome::Validate(report))
        }
        Command::Probe {
            scene,
            bake: description,
            page,
            shipped_size,
            sampled_sizes,
            out,
            force,
            software,
            samples,
            max_outside_chart_share,
            direction,
            footprint_distance,
            mask,
            raster_record,
        } => {
            let options = BakeOptions {
                scene,
                bake: description,
                page: PageSelection::Index(page),
                shipped_size,
                sampled_sizes,
                samples,
                software,
                output: out.map(OutputTarget::Folder),
                force,
                max_outside_chart_share,
                direction: direction_option(&direction),
                footprint_distance: footprint_distance.clone(),
                diagnostics: diagnostic_options(&mask, &raster_record),
                rows: None,
            };
            let report = run_bake(&options, &install_cancellation()?, presenter)?;
            if let Some(path) = &footprint_distance {
                write_histogram(path, &report)?;
            }
            Ok(Outcome::Probe {
                report: Box::new(report),
                footprint_distance: footprint_distance.map(|path| path.display().to_string()),
            })
        }
        Command::Bake {
            scene,
            bake: description,
            page,
            shipped_size,
            sampled_sizes,
            out,
            force,
            software,
            samples,
            max_outside_chart_share,
            direction,
            mask,
            raster_record,
            rows,
        } => {
            let options = BakeOptions {
                scene,
                bake: description,
                page: PageSelection::from_selector(&page)?,
                shipped_size,
                sampled_sizes,
                samples,
                software,
                output: output_target(&out),
                force,
                max_outside_chart_share,
                direction: direction_option(&direction),
                footprint_distance: None,
                diagnostics: diagnostic_options(&mask, &raster_record),
                rows,
            };
            let report = run_bake(&options, &install_cancellation()?, presenter)?;
            Ok(Outcome::Bake(Box::new(report)))
        }
        Command::Mask {
            scene,
            bake: description,
            page,
            shipped_size,
            sampled_sizes,
            out,
            raster_record,
            force,
        } => Ok(Outcome::Mask(mask(&MaskOptions {
            scene,
            bake: description,
            page: PageSelection::from_selector(&page)?,
            shipped_size,
            sampled_sizes,
            direction: DirectionOutput::Description,
            mask: out,
            raster_record,
            force,
        })?)),
    }
}

/// A missed smoke ray is a failure of the machine's hardware path.
fn require_hit(report: SmokeReport) -> Result<SmokeReport, Box<ErrorReport>> {
    if report.hit {
        return Ok(report);
    }
    Err(Box::new(ErrorReport::new(
        "smoke_missed",
        format!(
            "the ray missed the triangle on {} ({})",
            report.adapter, report.backend
        ),
    )))
}

/// A cancellation token that Ctrl-C sets.
fn install_cancellation() -> Result<CancellationToken, Box<ErrorReport>> {
    let cancel = CancellationToken::new();
    let handler = cancel.clone();
    ctrlc::set_handler(move || handler.cancel()).map_err(|error| {
        ErrorReport::new(
            "signal_handler",
            format!("could not install the Ctrl-C handler: {error}"),
        )
    })?;
    Ok(cancel)
}

fn run_bake(
    options: &BakeOptions,
    cancel: &CancellationToken,
    presenter: &mut Presenter,
) -> Result<BakeReport, Box<ErrorReport>> {
    let report = bake(options, cancel, |progress| presenter.progress(progress))?;
    ensure_not_cancelled_late(cancel)?;
    Ok(report)
}

/// Report a cancellation that arrived while the library wrote the outputs.
fn ensure_not_cancelled_late(cancel: &CancellationToken) -> Result<(), Box<ErrorReport>> {
    if cancel.is_cancelled() {
        return Err(Box::new(ErrorReport::new(
            "cancelled",
            "the bake was cancelled while the outputs were written; check the output folder for a complete radiance and manifest pair",
        )));
    }
    Ok(())
}

/// Write the footprint distance table.
fn write_histogram(path: &Path, report: &BakeReport) -> Result<(), Box<ErrorReport>> {
    let distance = report
        .footprint_distance
        .as_ref()
        .ok_or(BakeError::MissingFootprintDistance)?;
    std::fs::write(path, histogram::table(report, distance)).map_err(|source| {
        BakeError::Write {
            path: path.display().to_string(),
            source,
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn smoke_report(hit: bool) -> SmokeReport {
        SmokeReport {
            adapter: "test gpu".to_owned(),
            backend: "Vulkan".to_owned(),
            hit,
            barycentrics: [0.25, 0.5],
        }
    }

    #[test]
    fn a_missed_ray_is_an_error() {
        require_hit(smoke_report(true)).expect("a hit is not an error");
        let error = require_hit(smoke_report(false)).expect_err("a miss");
        assert_eq!(error.code, "smoke_missed");
        assert_eq!(
            error.message,
            "the ray missed the triangle on test gpu (Vulkan)"
        );
    }

    #[test]
    fn a_cancelled_bake_reports_its_name_and_writes_no_output() {
        let folder =
            std::env::temp_dir().join(format!("tandoor-cli-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let token = CancellationToken::new();
        token.cancel();
        let mut options = BakeOptions::new("scene.gltf", "bake.json");
        options.output = Some(OutputTarget::Folder(folder.clone()));

        let mut presenter = Presenter::new(true, Some("bake"));
        let error = run_bake(&options, &token, &mut presenter).expect_err("a cancelled bake");
        assert_eq!(error.code, "cancelled");
        assert_eq!(error.message, "the bake was cancelled");
        assert!(!folder.exists(), "a cancelled bake writes nothing");
    }

    #[test]
    fn a_late_cancellation_is_reported() {
        let token = CancellationToken::new();
        token.cancel();
        let error = ensure_not_cancelled_late(&token).expect_err("a late cancel");
        assert!(
            error.message.contains("while the outputs were written"),
            "the error is {}",
            error.message
        );
    }

    #[test]
    fn a_usage_error_keeps_the_message_and_the_tip() {
        let error = Cli::try_parse_from(["tandoor", "bake", "a", "b", "--sofware"])
            .expect_err("a misspelt option");
        let report = usage_error(&error);
        assert_eq!(report.code, "usage");
        assert_eq!(report.message, "unexpected argument '--sofware' found");
        assert_eq!(
            report.fix.as_deref(),
            Some("a similar argument exists: '--software'")
        );
        let error = Cli::try_parse_from(["tandoor", "mask", "a", "b"]).expect_err("no --out");
        let report = usage_error(&error);
        assert!(report.message.contains("--out <OUT>"), "{}", report.message);
        assert_eq!(report.fix, None);
    }
}
