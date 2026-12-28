//! The machine-readable output, and the split between the two text streams.

use std::path::{Path, PathBuf};
use std::process::Command;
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
        assert!(
            std::env::var("TANDOOR_GPU_REQUIRED").as_deref() != Ok("1"),
            "TANDOOR_GPU_REQUIRED=1 but {test} has no adapter"
        );
        eprintln!("skipping {test}: no usable GPU adapter is available");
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
    assert_eq!(field.stderr.matches("unknown field").count(), 1);
    assert!(field.stderr.contains("`target`"), "{}", field.stderr);
    assert!(
        field.stderr.contains("(did you mean targets?)"),
        "{}",
        field.stderr
    );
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
