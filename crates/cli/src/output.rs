//! The one place that writes a command's result, warnings and errors.
//!
//! Text for people goes to standard output, with warnings and errors on
//! standard error. With `--json` the run writes one JSON object to standard
//! output when it ends, and nothing to standard error.

use std::time::Instant;

use serde::Serialize;
use tandoor::{
    BakeReport, DeviceInfo, ErrorReport, MaskReport, Progress, SmokeReport, ValidationReport,
    Warning,
};

use crate::text;

/// What a command that succeeded returns.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum Outcome {
    Devices(Vec<DeviceInfo>),
    Smoke(SmokeReport),
    Validate(ValidationReport),
    #[serde(rename_all = "camelCase")]
    Probe {
        #[serde(flatten)]
        report: Box<BakeReport>,
        /// The distance histogram that the command wrote.
        #[serde(skip_serializing_if = "Option::is_none")]
        footprint_distance: Option<String>,
    },
    Bake(Box<BakeReport>),
    Mask(MaskReport),
}

/// The JSON object that a run prints.
///
/// `result` is present when `ok` is true, and `error` when it is false.
#[derive(Debug, Serialize)]
struct Envelope<'a> {
    ok: bool,
    command: Option<&'a str>,
    warnings: &'a [Warning],
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'a Outcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a ErrorReport>,
}

/// Writes one run in the format that the caller chose.
pub struct Presenter {
    json: bool,
    /// The command's name. None when the arguments name no command.
    command: Option<&'static str>,
    warnings: Vec<Warning>,
    started: Instant,
}

impl Presenter {
    pub fn new(json: bool, command: Option<&'static str>) -> Self {
        Self {
            json,
            command,
            warnings: Vec::new(),
            started: Instant::now(),
        }
    }

    /// Show one progress event as it happens.
    pub fn progress(&mut self, progress: Progress) {
        if !self.json
            && let Some(line) = text::progress(&progress, self.started.elapsed().as_secs_f64())
        {
            println!("{line}");
        }
        if let Progress::Warning(warning) = progress {
            self.warn(warning);
        }
    }

    /// Show one warning.
    pub fn warn(&mut self, warning: Warning) {
        if !self.json {
            eprintln!("warning: {}", warning.message);
        }
        self.warnings.push(warning);
    }

    /// End the run with its result or its error.
    pub fn finish(&self, outcome: &Result<Outcome, Box<ErrorReport>>) {
        if self.json {
            println!("{}", self.object(outcome));
            return;
        }
        match outcome {
            Ok(outcome) => {
                for line in text::result(outcome) {
                    println!("{line}");
                }
            }
            Err(error) => {
                eprintln!("error: {}", error.message);
                if let Some(fix) = &error.fix {
                    eprintln!("fix: {fix}");
                }
            }
        }
    }

    fn object(&self, outcome: &Result<Outcome, Box<ErrorReport>>) -> String {
        let envelope = Envelope {
            ok: outcome.is_ok(),
            command: self.command,
            warnings: &self.warnings,
            result: outcome.as_ref().ok(),
            error: outcome.as_ref().err().map(Box::as_ref),
        };
        serde_json::to_string_pretty(&envelope)
            .expect("the reports hold only strings, numbers, lists and string-keyed maps")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn object(presenter: &Presenter, outcome: &Result<Outcome, Box<ErrorReport>>) -> Value {
        serde_json::from_str(&presenter.object(outcome)).expect("one JSON object")
    }

    fn warning() -> Warning {
        Warning {
            code: "a_code",
            message: "a message".to_owned(),
            page: Some("hall".to_owned()),
            nodes: vec!["floor".to_owned()],
            materials: Vec::new(),
        }
    }

    #[test]
    fn a_success_holds_the_result_and_no_error() {
        let presenter = Presenter::new(true, Some("smoke"));
        let outcome = Ok(Outcome::Smoke(SmokeReport {
            adapter: "test gpu".to_owned(),
            backend: "Vulkan".to_owned(),
            hit: true,
            barycentrics: [0.25, 0.5],
        }));
        assert_eq!(
            object(&presenter, &outcome),
            json!({
                "ok": true,
                "command": "smoke",
                "warnings": [],
                "result": {
                    "adapter": "test gpu",
                    "backend": "Vulkan",
                    "hit": true,
                    "barycentrics": [0.25, 0.5]
                }
            })
        );
    }

    #[test]
    fn a_failure_keeps_the_warnings_that_came_before_it() {
        let mut presenter = Presenter::new(true, Some("bake"));
        presenter.progress(Progress::Warning(warning()));
        let outcome = Err(Box::new(
            ErrorReport::new("a_failure", "it failed").fix("do this"),
        ));
        assert_eq!(
            object(&presenter, &outcome),
            json!({
                "ok": false,
                "command": "bake",
                "warnings": [{
                    "code": "a_code",
                    "message": "a message",
                    "page": "hall",
                    "nodes": ["floor"],
                    "materials": []
                }],
                "error": {
                    "code": "a_failure",
                    "message": "it failed",
                    "page": null,
                    "nodes": [],
                    "materials": [],
                    "fix": "do this"
                }
            })
        );
    }
}
