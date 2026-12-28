//! The one place that writes a command's result, warnings and errors.
//!
//! Text for people goes to standard output, with warnings and errors on
//! standard error. With `--json` the run writes one JSON object to standard
//! output when it ends, and nothing to standard error.
//!
//! A reader that closes its end of a pipe has seen enough: the rest of the text
//! is dropped and the run goes on. Any other failure to write is reported at
//! the end, because the caller then lacks a result it asked for.

use std::io::{ErrorKind, Write};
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
    Mask(Box<MaskReport>),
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
    /// The first failure to write to a stream that is still open.
    lost: Option<std::io::Error>,
}

/// The text streams of a run.
#[derive(Debug, Clone, Copy)]
enum Stream {
    Output,
    Error,
}

impl Presenter {
    pub fn new(json: bool, command: Option<&'static str>) -> Self {
        Self {
            json,
            command,
            warnings: Vec::new(),
            started: Instant::now(),
            lost: None,
        }
    }

    /// Show one progress event as it happens.
    pub fn progress(&mut self, progress: Progress) {
        if !self.json
            && let Some(line) = text::progress(&progress, self.started.elapsed().as_secs_f64())
        {
            self.print(Stream::Output, &line);
        }
        if let Progress::Warning(warning) = progress {
            self.warn(warning);
        }
    }

    /// Show one warning.
    pub fn warn(&mut self, warning: Warning) {
        if !self.json {
            self.print(Stream::Error, &format!("warning: {}", warning.message));
        }
        self.warnings.push(warning);
    }

    /// End the run with its result or its error.
    ///
    /// The error is the first line that could not be written to a stream that
    /// is still open.
    pub fn finish(mut self, outcome: &Result<Outcome, Box<ErrorReport>>) -> std::io::Result<()> {
        if self.json {
            let object = self.object(outcome);
            self.print(Stream::Output, &object);
        } else {
            match outcome {
                Ok(outcome) => {
                    for line in text::result(outcome) {
                        self.print(Stream::Output, &line);
                    }
                }
                Err(error) => {
                    self.print(Stream::Error, &format!("error: {}", error.message));
                    if let Some(fix) = &error.fix {
                        self.print(Stream::Error, &format!("fix: {fix}"));
                    }
                }
            }
        }
        self.lost.map_or(Ok(()), Err)
    }

    fn print(&mut self, stream: Stream, line: &str) {
        let written = match stream {
            Stream::Output => write_line(std::io::stdout().lock(), line),
            Stream::Error => write_line(std::io::stderr().lock(), line),
        };
        if let Err(error) = written {
            self.lost.get_or_insert(error);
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

/// Write one line. A closed pipe takes no more text, which is not a failure.
fn write_line(mut stream: impl Write, line: &str) -> std::io::Result<()> {
    match writeln!(stream, "{line}").and_then(|()| stream.flush()) {
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        written => written,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn object(presenter: &Presenter, outcome: &Result<Outcome, Box<ErrorReport>>) -> Value {
        serde_json::from_str(&presenter.object(outcome)).expect("one JSON object")
    }

    /// A stream whose every write fails in one way.
    struct Broken(ErrorKind);

    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(self.0.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_closed_pipe_is_no_failure_and_a_full_disk_is() {
        let mut text = Vec::new();
        write_line(&mut text, "a line").expect("an open stream");
        assert_eq!(text, b"a line\n");
        write_line(Broken(ErrorKind::BrokenPipe), "a line").expect("a closed pipe");
        let error = write_line(Broken(ErrorKind::StorageFull), "a line").expect_err("a full disk");
        assert_eq!(error.kind(), ErrorKind::StorageFull);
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
