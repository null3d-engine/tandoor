//! The machine-readable output, and the split between the two text streams.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(arguments: &[&str]) -> Run {
    let output = Command::new(env!("CARGO_BIN_EXE_tandoor"))
        .args(arguments)
        .output()
        .expect("run the command");
    Run {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("text"),
        stderr: String::from_utf8(output.stderr).expect("text"),
    }
}

/// Run with `--json` and read the one object it prints.
fn run_json(arguments: &[&str]) -> (Option<i32>, Value) {
    let mut words = arguments.to_vec();
    words.push("--json");
    let run = run(&words);
    assert_eq!(run.stderr, "", "a JSON run writes no text");
    let value: Value = serde_json::from_str(&run.stdout).unwrap_or_else(|error| {
        panic!(
            "standard output is not one JSON value: {error}\n{}",
            run.stdout
        )
    });
    assert_eq!(value["ok"], json!(run.code == Some(0)));
    assert_eq!(value.get("result").is_some(), run.code == Some(0));
    assert_eq!(value.get("error").is_some(), run.code != Some(0));
    assert!(value["warnings"].is_array(), "{value}");
    (run.code, value)
}

/// True when a failed run has no device to run on.
fn skipped_for_no_device(value: &Value, test: &str) -> bool {
    let no_device = value["error"]["code"] == "no_adapter";
    if no_device {
        tandoor_gpu::skip_without_adapter(format!("{test}: no usable GPU adapter is available"));
    }
    no_device
}

fn temp_folder(tag: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let folder = std::env::temp_dir().join(format!(
        "tandoor-json-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&folder).expect("the folder");
    folder
}

/// The analytic description, edited, in its own folder. It still names the
/// fixture's scene.
fn edited(folder: &Path, edit: impl FnOnce(&mut Value)) -> String {
    let analytic = fixtures().join("analytic");
    let text = std::fs::read_to_string(analytic.join("analytic.bake.json")).expect("the fixture");
    let mut value: Value = serde_json::from_str(&text).expect("the fixture's JSON");
    value["scene"]["file"] = json!(analytic.join("analytic.gltf"));
    edit(&mut value);
    let path = folder.join("bake.json");
    std::fs::write(&path, value.to_string()).expect("write the description");
    path.display().to_string()
}

fn fixture(name: &str) -> String {
    fixtures().join(name).display().to_string()
}

#[test]
fn validate_prints_its_result_as_one_object() {
    let (code, value) = run_json(&["validate", &fixture("analytic/analytic.bake.json")]);
    assert_eq!(code, Some(0));
    assert_eq!(value["command"], "validate");
    assert_eq!(value["result"]["pages"], 1);
    let page = &value["result"]["audits"][0];
    assert_eq!(page["page"]["name"], "analytic");
    assert_eq!(page["texels"]["pageTexels"], 32 * 32);
}

#[test]
fn a_misspelt_name_is_an_error_object_with_a_fix() {
    let folder = temp_folder("name");
    let bake = edited(&folder, |value| {
        value["pages"][0]["targets"] = json!(["flor"]);
    });
    let (code, value) = run_json(&["validate", &bake]);
    assert_eq!(code, Some(1));
    assert_eq!(
        value["error"],
        json!({
            "code": "unknown_name",
            "message": "the scene cannot be baked: target flor of page analytic is not a mesh node in the glTF",
            "page": "analytic",
            "nodes": ["flor"],
            "materials": [],
            "fix": "use floor in place of flor"
        })
    );

    let (code, value) = run_json(&["validate", "--description-only", &bake]);
    assert_eq!(code, Some(0), "the description alone is sound");
    assert_eq!(value["result"]["audits"], Value::Null);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_text_error_is_printed_once_with_its_fix() {
    let folder = temp_folder("once");
    let bake = edited(&folder, |value| {
        value["pages"][0]["targets"] = json!(["flor"]);
    });
    let named = run(&["validate", &bake]);
    assert_eq!(named.code, Some(1));
    assert_eq!(named.stdout, "");
    assert_eq!(
        named.stderr,
        "error: the scene cannot be baked: target flor of page analytic is not a mesh node in the glTF\nfix: use floor in place of flor\n"
    );

    let bake = edited(&folder, |value| {
        let page = value["pages"][0].as_object_mut().expect("the page");
        let targets = page.remove("targets").expect("the targets");
        page.insert("target".to_owned(), targets);
    });
    let field = run(&["validate", &bake]);
    assert_eq!(field.code, Some(1));
    assert!(
        field.stderr.contains("unknown field `target`")
            && field
                .stderr
                .ends_with("(did you mean targets?)\nfix: use targets in place of target\n"),
        "{}",
        field.stderr
    );
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn an_unknown_field_is_a_warning() {
    let folder = temp_folder("unknown");
    let bake = edited(&folder, |value| {
        value["$schema"] = json!("bake-description.schema.json");
        value["note"] = json!("kept by a pipeline");
        value["lights"][0]["spotSizDeg"] = json!(40.0);
    });
    let text = run(&["validate", &bake]);
    assert_eq!(text.code, Some(0), "{}", text.stderr);
    assert_eq!(
        text.stderr,
        "warning: unknown field lights[0].spotSizDeg (did you mean spotSizeDeg?); the bake does not read it\nwarning: unknown field note; the bake does not read it\n"
    );
    for option in [None, Some("--description-only")] {
        let mut arguments = vec!["validate", &bake];
        arguments.extend(option);
        let (code, value) = run_json(&arguments);
        assert_eq!(code, Some(0), "{value}");
        let codes: Vec<&Value> = value["warnings"]
            .as_array()
            .expect("the warnings")
            .iter()
            .map(|warning| &warning["code"])
            .collect();
        assert_eq!(codes, ["unknown_field", "unknown_field"], "{option:?}");
    }
    let _ = std::fs::remove_dir_all(&folder);
}

/// The scene, the pages, the material overrides and the settings are closed.
#[test]
fn an_unknown_setting_is_an_error_with_a_fix_when_it_is_sure() {
    let folder = temp_folder("closed");
    for (name, fix) in [
        ("sampels", json!("use samples in place of sampels")),
        ("note", Value::Null),
    ] {
        let bake = edited(&folder, |value| {
            let settings = value["settings"].as_object_mut().expect("the settings");
            settings.remove("samples");
            settings.insert(name.to_owned(), json!(4));
        });
        let (code, value) = run_json(&["validate", &bake]);
        assert_eq!(code, Some(1), "{value}");
        assert_eq!(value["error"]["code"], "description_syntax");
        let message = value["error"]["message"].as_str().expect("a message");
        assert!(
            message.contains(&format!("unknown field `{name}`")),
            "{message}"
        );
        assert_eq!(value["error"]["fix"], fix);
    }
    let _ = std::fs::remove_dir_all(&folder);
}

/// The committed description of the site's night picture, whose generator
/// leaves a note in it.
#[test]
fn the_sites_night_description_validates() {
    let night = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../site/public/demo/site-night.bake.json")
        .display()
        .to_string();
    let (code, value) = run_json(&["validate", "--description-only", &night]);
    assert_eq!(code, Some(0), "{value}");
    assert_eq!(value["warnings"][0]["code"], "unknown_field");
}

#[test]
fn the_json_option_takes_a_value() {
    let bake = fixture("analytic/analytic.bake.json");
    for arguments in [
        ["validate", &bake, "--json=true"],
        ["--json=true", "validate", &bake],
        ["--json", "validate", &bake],
    ] {
        let run = run(&arguments);
        assert_eq!((run.code, run.stderr.as_str()), (Some(0), ""));
        let value: Value = serde_json::from_str(&run.stdout).expect("one object");
        assert_eq!(value["ok"], true, "{arguments:?}");
    }
    let text = run(&["validate", &bake, "--json=false"]);
    assert_eq!(text.code, Some(0));
    assert!(text.stdout.starts_with("valid: "), "{}", text.stdout);

    let refused = run(&["validate", "--json=true"]);
    assert_eq!((refused.code, refused.stderr.as_str()), (Some(2), ""));
    let value: Value = serde_json::from_str(&refused.stdout).expect("one object");
    assert_eq!(value["error"]["code"], "usage");
    // After `--` the word is a file name.
    let named = run(&["validate", "--", "--json", "extra"]);
    assert_eq!((named.code, named.stdout.as_str()), (Some(2), ""));
    assert!(named.stderr.contains("Usage:"), "{}", named.stderr);
}

#[test]
fn a_broken_scene_is_an_error_object() {
    let folder = temp_folder("broken");
    let bake = edited(&folder, |value| {
        value["scene"]["file"] = json!("scene.gltf")
    });
    let analytic = fixtures().join("analytic");
    std::fs::copy(analytic.join("analytic.bin"), folder.join("analytic.bin")).expect("the buffer");
    let text = std::fs::read_to_string(analytic.join("analytic.gltf")).expect("the fixture");
    for (pointer, broken, fault) in [
        (
            "/accessors/4/count",
            json!(600),
            "the index list reaches past",
        ),
        (
            "/accessors/3/count",
            json!(1),
            "TEXCOORD_1 has 1 value(s) for 4",
        ),
        (
            "/accessors/1/count",
            json!(1),
            "NORMAL has 1 value(s) for 4",
        ),
        ("/buffers/0/uri", json!("gone.bin"), "buffer 0 (gone.bin)"),
    ] {
        let mut scene: Value = serde_json::from_str(&text).expect("the fixture's JSON");
        *scene.pointer_mut(pointer).expect("the member") = broken;
        std::fs::write(folder.join("scene.gltf"), scene.to_string()).expect("write the scene");
        let (code, value) = run_json(&["validate", &bake]);
        assert_eq!(code, Some(1), "{pointer}: {value}");
        let message = value["error"]["message"].as_str().expect("a message");
        assert!(message.contains(fault), "{pointer}: {message}");
    }
    let mut scene: Value = serde_json::from_str(&text).expect("the fixture's JSON");
    scene["nodes"][0]["children"] = json!([0]);
    std::fs::write(folder.join("scene.gltf"), scene.to_string()).expect("write the scene");
    let (code, value) = run_json(&["validate", &bake]);
    assert_eq!(code, Some(1), "{value}");
    assert_eq!(value["error"]["nodes"], json!(["floor"]));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_warning_goes_to_standard_error_or_into_the_object() {
    let folder = temp_folder("warning");
    let bake = edited(&folder, |value| value["settings"]["denoise"] = json!(true));
    let text = run(&["validate", &bake]);
    assert_eq!(text.code, Some(0));
    assert!(
        text.stdout.starts_with("valid: 1 page(s)"),
        "{}",
        text.stdout
    );
    assert!(
        text.stdout.contains("page analytic: 32x32"),
        "{}",
        text.stdout
    );
    assert!(
        text.stderr.starts_with("warning: settings.denoise is true"),
        "{}",
        text.stderr
    );
    assert_eq!(text.stderr.lines().count(), 1);

    let (_, value) = run_json(&["validate", &bake]);
    assert_eq!(value["warnings"][0]["code"], "ignored_denoise");
    assert_eq!(
        value["result"].get("warnings"),
        None,
        "they are not repeated"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn refused_arguments_are_an_error_object_with_the_usage_exit_code() {
    let (code, value) = run_json(&["validate"]);
    assert_eq!(code, Some(2));
    assert_eq!(value["command"], Value::Null);
    assert_eq!(value["error"]["code"], "usage");
    assert!(
        value["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("<BAKE>")),
        "{value}"
    );

    let text = run(&["validate"]);
    assert_eq!(text.code, Some(2));
    assert!(text.stderr.contains("Usage:"), "{}", text.stderr);
    let help = run(&["validate", "--json", "--help"]);
    assert_eq!(help.code, Some(0));
    assert!(
        help.stdout.contains("--description-only"),
        "{}",
        help.stdout
    );
}

#[test]
fn devices_and_smoke_print_objects() {
    let (code, value) = run_json(&["devices"]);
    assert_eq!(code, Some(0));
    for device in value["result"].as_array().expect("a list") {
        assert!(device["rayQuery"].is_boolean(), "{device}");
        assert!(device["limits"]["maxBufferSize"].is_u64(), "{device}");
    }

    let (code, value) = run_json(&["smoke"]);
    if code == Some(0) {
        assert_eq!(value["result"]["hit"], true);
    } else {
        assert!(value["error"]["code"].is_string(), "{value}");
    }
}

#[test]
fn mask_prints_its_files() {
    let folder = temp_folder("mask");
    let mask = folder.join("mask.bin").display().to_string();
    let scene = fixture("analytic/analytic.gltf");
    let bake = fixture("analytic/analytic.bake.json");
    let arguments = ["mask", &scene, &bake, "--out", &mask];
    let (code, value) = run_json(&arguments);
    assert_eq!(code, Some(0), "{value}");
    assert_eq!(value["result"]["diagnostics"]["mask"]["path"], mask);
    assert_eq!(value["result"]["diagnostics"]["mask"]["bytes"], 32 * 32);

    let (code, value) = run_json(&arguments);
    assert_eq!(code, Some(1));
    assert_eq!(value["error"]["code"], "output_exists");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn bake_and_probe_print_only_the_final_object() {
    let folder = temp_folder("bake");
    let out = folder.join("out").display().to_string();
    let scene = fixture("analytic/analytic.gltf");
    let bake = fixture("analytic/analytic.bake.json");
    let quick = ["--software", "--samples", "1"];
    let mut arguments = vec!["bake", &scene, &bake, "--out", &out];
    arguments.extend(quick);
    let (code, value) = run_json(&arguments);
    if skipped_for_no_device(&value, "the JSON bake") {
        return;
    }
    assert_eq!(code, Some(0), "{value}");
    let result = &value["result"];
    assert_eq!(result["mode"], "software");
    assert_eq!(result["samples"], 1);
    assert_eq!(result["page"]["name"], "analytic");
    let manifest = result["output"]["manifest"].as_str().expect("the manifest");
    assert!(manifest.ends_with("analytic.manifest.json"), "{manifest}");
    assert!(Path::new(manifest).is_file());

    let table = folder.join("distances.txt").display().to_string();
    let mut arguments = vec!["probe", &scene, &bake, "--footprint-distance", &table];
    arguments.extend(quick);
    let (code, value) = run_json(&arguments);
    assert_eq!(code, Some(0), "{value}");
    assert_eq!(value["result"]["footprintDistance"], table);
    assert_eq!(value["result"]["mode"], "software");
    assert!(Path::new(&table).is_file());
    let _ = std::fs::remove_dir_all(&folder);
}

/// A reader that has seen enough does not stop a bake.
#[test]
fn a_closed_pipe_does_not_stop_a_bake() {
    let folder = temp_folder("pipe");
    let scene = fixture("analytic/analytic.gltf");
    let bake = edited(&folder, |value| value["note"] = json!("a warning"));
    for (name, option) in [("text", None), ("json", Some("--json"))] {
        let out = folder.join(name);
        let mut child = Command::new(env!("CARGO_BIN_EXE_tandoor"))
            .args(["bake", &scene, &bake, "--software", "--samples", "1"])
            .args(option)
            .arg("--out")
            .arg(&out)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the bake");
        drop(child.stdout.take());
        drop(child.stderr.take());
        let status = child.wait().expect("the bake");
        if devices_are_missing() {
            tandoor_gpu::skip_without_adapter("the closed pipe: no GPU adapter is available");
            return;
        }
        assert_eq!(status.code(), Some(0), "{name}");
        for file in ["analytic.exr", "analytic.manifest.json"] {
            assert!(out.join(file).is_file(), "{name}: {file}");
        }
    }
    let _ = std::fs::remove_dir_all(&folder);
}

fn devices_are_missing() -> bool {
    run_json(&["devices"]).1["result"]
        .as_array()
        .is_none_or(Vec::is_empty)
}

/// A result that the disk has no room for is a failure.
#[cfg(target_os = "linux")]
#[test]
fn a_result_that_cannot_be_written_fails_the_run() {
    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .expect("the full device");
    let output = Command::new(env!("CARGO_BIN_EXE_tandoor"))
        .args([
            "validate",
            "--json",
            &fixture("analytic/analytic.bake.json"),
        ])
        .stdout(full)
        .output()
        .expect("run the command");
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(
        text.starts_with("error: could not write the output"),
        "{text}"
    );
}

/// A command that waits for its description, which a named pipe delivers.
#[cfg(unix)]
struct Waiting {
    child: std::process::Child,
    pipe: std::fs::File,
    folder: PathBuf,
}

#[cfg(unix)]
impl Waiting {
    fn start(tag: &str, arguments: &[&str]) -> Self {
        let folder = temp_folder(tag);
        let path = folder.join("bake.json");
        let made = Command::new("mkfifo").arg(&path).status().expect("mkfifo");
        assert!(made.success());
        let child = Command::new(env!("CARGO_BIN_EXE_tandoor"))
            .arg(arguments[0])
            .args(&arguments[1..])
            .arg(&path)
            .arg("--json")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the command");
        // This returns once the command reads its description, which it does
        // after it has its Ctrl-C handler.
        let pipe = std::fs::File::options()
            .write(true)
            .open(&path)
            .expect("the pipe");
        Self {
            child,
            pipe,
            folder,
        }
    }

    fn interrupt(&self) {
        let sent = Command::new("kill")
            .args(["-INT", &self.child.id().to_string()])
            .status()
            .expect("kill");
        assert!(sent.success());
        // The handler runs on its own thread.
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    /// Deliver the description, and return the exit code and the output.
    fn finish(mut self) -> (Option<i32>, String) {
        use std::io::Write;

        let text = std::fs::read(fixtures().join("analytic/analytic.bake.json"));
        // A command that has ended reads nothing.
        let _ = self.pipe.write_all(&text.expect("the fixture"));
        drop(self.pipe);
        let output = self.child.wait_with_output().expect("the command");
        let _ = std::fs::remove_dir_all(&self.folder);
        (
            output.status.code(),
            String::from_utf8(output.stdout).expect("text"),
        )
    }
}

#[cfg(unix)]
#[test]
fn ctrl_c_ends_a_validation_and_a_mask_with_an_error_object() {
    let scene = fixture("analytic/analytic.gltf");
    let folder = temp_folder("mask-interrupt");
    let mask = folder.join("mask.bin");
    let mask_text = mask.display().to_string();
    let commands: [&[&str]; 2] = [&["validate"], &["mask", "--out", &mask_text, &scene]];
    for arguments in commands {
        let run = Waiting::start("interrupt", arguments);
        run.interrupt();
        let (code, text) = run.finish();
        assert_eq!(code, Some(1), "{arguments:?}: {text}");
        let value: Value = serde_json::from_str(&text).expect("one object");
        assert_eq!(value["error"]["code"], "cancelled", "{arguments:?}");
        assert_eq!(value["command"], arguments[0]);
    }
    assert!(!mask.exists(), "a cancelled mask writes nothing");
    let _ = std::fs::remove_dir_all(&folder);
}

/// Another run holds the output folder.
#[cfg(unix)]
#[test]
fn ctrl_c_ends_the_wait_for_another_runs_lock() {
    let folder = temp_folder("lock-wait");
    let lock = std::fs::File::create(folder.join(".tandoor.lock")).expect("the lock file");
    lock.lock().expect("hold the lock");
    let mask = folder.join("mask.bin").display().to_string();
    let scene = fixture("analytic/analytic.gltf");
    let bake = fixture("analytic/analytic.bake.json");
    let child = Command::new(env!("CARGO_BIN_EXE_tandoor"))
        .args(["mask", "--json", "--out", &mask, &scene, &bake])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the mask");
    // Without the signal, the wait is a minute.
    std::thread::sleep(std::time::Duration::from_secs(1));
    let started = std::time::Instant::now();
    let sent = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(sent.success());
    let output = child.wait_with_output().expect("the mask");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(output.status.code(), Some(1));
    let value: Value = serde_json::from_slice(&output.stdout).expect("one object");
    assert_eq!(value["error"]["code"], "cancelled");
    drop(lock);
    let _ = std::fs::remove_dir_all(&folder);
}

/// A shell can point standard output at a file. The file holds what the
/// program prints, in order, and nothing appears beside it or beside the link.
#[cfg(target_os = "linux")]
#[test]
fn standard_output_in_a_file_takes_a_table_and_a_mask() {
    if devices_are_missing() {
        tandoor_gpu::skip_without_adapter("the table: no GPU adapter is available");
        return;
    }
    let folder = temp_folder("standard-output");
    let log = folder.join("log");
    let link = folder.join("link");
    std::os::unix::fs::symlink("/dev/stdout", &link).expect("a link");
    let scene = fixture("analytic/analytic.gltf");
    let bake = fixture("analytic/analytic.bake.json");
    let quick = ["--software", "--samples", "1"];
    for path in ["/dev/stdout", &link.display().to_string()] {
        let status = Command::new(env!("CARGO_BIN_EXE_tandoor"))
            .args(["probe", &scene, &bake, "--footprint-distance", path])
            .args(quick)
            .stdout(std::fs::File::create(&log).expect("the log"))
            .status()
            .expect("run the probe");
        assert_eq!(status.code(), Some(0));
        let text = std::fs::read_to_string(&log).expect("text without holes");
        let (table, summary) = (text.find("distance metric:"), text.find("mode: software"));
        assert!(table.is_some() && summary.is_some(), "{text}");
        assert!(!text.contains('\0'), "{text}");
        assert!(link.is_symlink());
        let files = std::fs::read_dir(&folder).expect("the folder").count();
        assert_eq!(files, 2, "the log and the link only");
    }
    let status = Command::new(env!("CARGO_BIN_EXE_tandoor"))
        .args(["mask", &scene, &bake, "--out", "/dev/stdout"])
        .stdout(std::fs::File::create(&log).expect("the log"))
        .status()
        .expect("run the mask");
    assert_eq!(status.code(), Some(0), "a stream needs no --force");
    let bytes = std::fs::read(&log).expect("the log");
    assert!(
        bytes[..64].iter().all(|byte| *byte <= 1),
        "the mask comes first"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

#[cfg(unix)]
#[test]
fn a_second_ctrl_c_ends_the_program_at_once() {
    let run = Waiting::start("second-interrupt", &["validate"]);
    run.interrupt();
    run.interrupt();
    let (code, text) = run.finish();
    assert_eq!((code, text.as_str()), (Some(130), ""));
}
