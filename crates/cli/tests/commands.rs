//! The command line's own commands, run as a child process.

use std::path::PathBuf;
use std::process::Command;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn tandoor() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tandoor"))
}

fn output(command: &mut Command) -> (bool, String, String) {
    let output = command.output().expect("run the command");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn validate_reports_the_description() {
    let (ok, stdout, stderr) = output(
        tandoor()
            .arg("validate")
            .arg(fixtures().join("demo/demo-room.bake.json")),
    );
    assert!(ok, "validate failed: {stderr}");
    assert!(stdout.contains("valid: "), "the report is {stdout:?}");
    assert!(stdout.contains("page(s)"));
    assert!(stdout.contains("light(s)"));
    assert!(stdout.contains("group(s)"));
}

#[test]
fn validate_names_a_missing_file() {
    let missing = std::env::temp_dir().join("tandoor-cli-missing.bake.json");
    let (ok, _stdout, stderr) = output(tandoor().arg("validate").arg(&missing));
    assert!(!ok, "a missing file must fail");
    assert!(stderr.contains("could not read"), "the error is {stderr:?}");
}

#[test]
fn bake_is_not_implemented_yet() {
    let (ok, _stdout, stderr) = output(tandoor().arg("bake").arg("scene.glb").arg("bake.json"));
    assert!(!ok, "bake must fail while it is unimplemented");
    assert!(
        stderr.contains("not implemented"),
        "the error is {stderr:?}"
    );
}

#[test]
fn devices_lists_the_adapters_or_says_there_are_none() {
    let (ok, stdout, stderr) = output(tandoor().arg("devices"));
    assert!(ok, "devices failed: {stderr}");
    assert!(
        stdout.contains("ray query:") || stdout.contains("no adapters"),
        "the output is {stdout:?}"
    );
}

/// True when the run requires a GPU adapter.
fn gpu_required() -> bool {
    std::env::var("TANDOOR_GPU_REQUIRED").is_ok_and(|value| value == "1")
}

/// True when the error names an environment that has no usable device.
fn no_device(stderr: &str) -> bool {
    [
        "no GPU adapter",
        "could not create the device",
        "does not support",
    ]
    .iter()
    .any(|needle| stderr.contains(needle))
}

/// Run the analytic fixture through the software path.
fn probe() -> (bool, String, String) {
    let analytic = fixtures().join("analytic");
    output(
        tandoor()
            .arg("probe")
            .arg(analytic.join("analytic.gltf"))
            .arg(analytic.join("analytic.bake.json"))
            .args(["--samples", "1", "--software"]),
    )
}

#[test]
fn probe_traces_the_analytic_fixture() {
    let (ok, stdout, stderr) = probe();
    if !ok {
        // CI without a device skips the GPU tests; name that rather than fail.
        assert!(
            no_device(&stderr),
            "the probe failed for another reason: {stderr}"
        );
        assert!(
            !gpu_required(),
            "TANDOOR_GPU_REQUIRED=1 but the probe has no adapter: {stderr}"
        );
        eprintln!("skipping the probe: no usable GPU adapter is available");
        return;
    }
    assert!(stdout.contains("mode: software hierarchy"), "{stdout}");
    assert!(stdout.contains("radiance:"), "{stdout}");
    assert!(stdout.contains("page analytic:"), "{stdout}");
    assert!(stdout.contains("rows "), "{stdout}");
}

#[test]
fn probe_writes_the_radiance_and_the_manifest() {
    let analytic = fixtures().join("analytic");
    let folder = std::env::temp_dir().join(format!(
        "tandoor-cli-probe-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock")
            .as_nanos()
    ));
    let (ok, stdout, stderr) = output(
        tandoor()
            .arg("probe")
            .arg(analytic.join("analytic.gltf"))
            .arg(analytic.join("analytic.bake.json"))
            .args(["--samples", "1", "--software"])
            .arg("--out")
            .arg(&folder),
    );
    if !ok {
        assert!(
            no_device(&stderr),
            "the probe failed for another reason: {stderr}"
        );
        assert!(
            !gpu_required(),
            "TANDOOR_GPU_REQUIRED=1 but the probe has no adapter: {stderr}"
        );
        eprintln!("skipping the written output: no usable GPU adapter is available");
        return;
    }

    assert!(stdout.contains("wrote "), "{stdout}");
    assert!(folder.join("analytic.exr").is_file());
    assert!(folder.join("manifest.json").is_file());
    let manifest = std::fs::read_to_string(folder.join("manifest.json")).expect("manifest");
    assert!(manifest.contains("\"mode\": \"software\""), "{manifest}");
    assert!(manifest.contains("\"name\": \"analytic\""), "{manifest}");

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn smoke_reports_a_hit_or_skips_without_ray_queries() {
    let (ok, stdout, stderr) = output(tandoor().arg("smoke"));
    if ok {
        assert!(stdout.contains("hit="), "the report is {stdout:?}");
    } else {
        assert!(
            no_device(&stderr) || stderr.contains("ray queries"),
            "the smoke test failed for another reason: {stderr}"
        );
        // A runner may have an adapter without ray tracing. That skip stands
        // even when a GPU is required; the software path is enforced above.
        let ray_query_missing =
            stderr.contains("EXPERIMENTAL_RAY_QUERY") || stderr.contains("ray queries");
        assert!(
            ray_query_missing || !gpu_required(),
            "TANDOOR_GPU_REQUIRED=1 but the smoke test has no device: {stderr}"
        );
        eprintln!("skipping the smoke test: no adapter with ray queries");
    }
}

#[test]
fn probe_refuses_a_scene_the_description_does_not_name() {
    let analytic = fixtures().join("analytic");
    let (ok, _stdout, stderr) = output(
        tandoor()
            .arg("probe")
            .arg(fixtures().join("demo/demo-room.glb"))
            .arg(analytic.join("analytic.bake.json"))
            .args(["--samples", "1", "--software"]),
    );
    assert!(!ok, "a different scene must be refused");
    assert!(
        stderr.contains("but the caller gave"),
        "the error is {stderr:?}"
    );
}
