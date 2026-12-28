//! The command line's own commands, run as a child process.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn tandoor() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tandoor"))
}

fn output(command: &mut Command) -> (ExitStatus, String, String) {
    let output = command.output().expect("run the command");
    (
        output.status,
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Read a radiance EXR's dimensions and RGB rows.
fn read_exr(path: &Path) -> ((usize, usize), Vec<Vec<[f32; 3]>>) {
    use exr::prelude::{ReadChannels, ReadLayers, ReadSpecificChannel};

    let image = exr::prelude::read()
        .no_deep_data()
        .largest_resolution_level()
        .specific_channels()
        .required("R")
        .required("G")
        .required("B")
        .collect_pixels(
            |resolution, _| vec![vec![[0.0_f32; 3]; resolution.width()]; resolution.height()],
            |pixels, position, (red, green, blue): (f32, f32, f32)| {
                pixels[position.y()][position.x()] = [red, green, blue];
            },
        )
        .all_layers()
        .all_attributes()
        .from_file(path)
        .expect("read the radiance");
    let layer = image.layer_data.first().expect("one layer");
    let size = (layer.size.width(), layer.size.height());
    let rows = layer.channel_data.pixels.clone();
    (size, rows)
}

#[test]
fn validate_reports_the_description() {
    let (status, stdout, stderr) = output(
        tandoor()
            .arg("validate")
            .arg(fixtures().join("demo/demo-room.bake.json")),
    );
    assert_eq!(status.code(), Some(0), "validate failed: {stderr}");
    assert!(stdout.contains("valid: "), "the report is {stdout:?}");
    assert!(stdout.contains("page(s)"));
    assert!(stdout.contains("light(s)"));
    assert!(stdout.contains("group(s)"));
}

#[test]
fn validate_names_a_missing_file() {
    let missing = std::env::temp_dir().join("tandoor-cli-missing.bake.json");
    let (status, _stdout, stderr) = output(tandoor().arg("validate").arg(&missing));
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(stderr.contains("could not read"), "the error is {stderr:?}");
}

#[test]
fn devices_lists_the_adapters_or_says_there_are_none() {
    let (status, stdout, stderr) = output(tandoor().arg("devices"));
    assert_eq!(status.code(), Some(0), "devices failed: {stderr}");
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

/// A probe command for the analytic fixture.
fn probe_command() -> Command {
    let analytic = fixtures().join("analytic");
    let mut command = tandoor();
    command
        .arg("probe")
        .arg(analytic.join("analytic.gltf"))
        .arg(analytic.join("analytic.bake.json"))
        .args(["--samples", "1", "--software"]);
    command
}

/// Run the analytic fixture through the software path.
fn probe() -> (ExitStatus, String, String) {
    output(&mut probe_command())
}

#[test]
fn probe_traces_the_analytic_fixture() {
    let (status, stdout, stderr) = probe();
    if !status.success() {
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
    assert_eq!(status.code(), Some(0));
    assert!(stdout.contains("mode: software hierarchy"), "{stdout}");
    assert!(stdout.contains("radiance:"), "{stdout}");
    assert!(stdout.contains("page analytic:"), "{stdout}");
    assert!(stdout.contains("rows "), "{stdout}");
    assert!(stdout.contains("after "), "{stdout}");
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
    let (status, stdout, stderr) = output(
        tandoor()
            .arg("probe")
            .arg(analytic.join("analytic.gltf"))
            .arg(analytic.join("analytic.bake.json"))
            .args(["--samples", "1", "--software"])
            .arg("--out")
            .arg(&folder),
    );
    if !status.success() {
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

    assert_eq!(status.code(), Some(0));
    assert!(stdout.contains("wrote "), "{stdout}");
    assert!(folder.join("analytic.exr").is_file());
    assert!(folder.join("analytic.manifest.json").is_file());
    let manifest =
        std::fs::read_to_string(folder.join("analytic.manifest.json")).expect("manifest");
    assert!(manifest.contains("\"mode\": \"software\""), "{manifest}");
    assert!(manifest.contains("\"name\": \"analytic\""), "{manifest}");

    let _ = std::fs::remove_dir_all(&folder);
}

/// The distance histogram takes its own file and leaves the bake unchanged.
#[test]
fn probe_writes_the_footprint_distance_table() {
    let distance = temp_folder("probe-footprint").with_extension("txt");
    let (status, _stdout, stderr) =
        output(probe_command().arg("--footprint-distance").arg(&distance));
    if !status.success() {
        assert!(
            no_device(&stderr),
            "the probe failed for another reason: {stderr}"
        );
        assert!(
            !gpu_required(),
            "TANDOOR_GPU_REQUIRED=1 but the probe has no adapter: {stderr}"
        );
        eprintln!("skipping the footprint distance: no usable GPU adapter is available");
        return;
    }

    assert_eq!(status.code(), Some(0));
    let table = std::fs::read_to_string(&distance).expect("the distance table");
    assert!(table.contains("distance metric:"), "{table}");
    assert!(
        table.contains("page\tcount\tshare of outside\tshare of checked"),
        "{table}"
    );
    assert!(
        table.contains("target\tchecked\toutside\toutside share"),
        "{table}"
    );
    assert!(table.contains("total\t"), "{table}");

    let _ = std::fs::remove_file(&distance);
}

#[test]
fn smoke_reports_a_hit_or_skips_without_ray_queries() {
    let (status, stdout, stderr) = output(tandoor().arg("smoke"));
    if status.success() {
        assert_eq!(status.code(), Some(0));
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
    let (status, _stdout, stderr) = output(
        tandoor()
            .arg("probe")
            .arg(fixtures().join("demo/demo-room.glb"))
            .arg(analytic.join("analytic.bake.json"))
            .args(["--samples", "1", "--software"]),
    );
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("but the caller gave"),
        "the error is {stderr:?}"
    );
}

#[test]
fn probe_refuses_an_existing_output_without_force() {
    let folder = temp_folder("probe-existing");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let page_file = folder.join("analytic.exr");
    std::fs::write(&page_file, b"keep").expect("write the page file");

    let (status, _stdout, stderr) = output(probe_command().arg("--out").arg(&folder));
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("refusing to overwrite"),
        "the error is {stderr:?}"
    );
    assert_eq!(
        std::fs::read(&page_file).expect("read the page file"),
        b"keep",
        "the existing file must not change"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn probe_force_replaces_an_existing_output() {
    let folder = temp_folder("probe-force");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let page_file = folder.join("analytic.exr");
    std::fs::write(&page_file, b"old").expect("write the page file");

    let (status, _stdout, stderr) =
        output(probe_command().arg("--force").arg("--out").arg(&folder));
    if !status.success() {
        if skipped_for_no_device(&stderr, "the forced probe") {
            return;
        }
        panic!("the forced probe failed: {stderr}");
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    let written = std::fs::read(&page_file).expect("read the written file");
    assert!(
        written.starts_with(&[0x76, 0x2f, 0x31, 0x01]),
        "the target is not an EXR"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

/// A path that no other test uses.
fn temp_folder(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "tandoor-cli-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock")
            .as_nanos()
    ))
}

fn analytic() -> PathBuf {
    fixtures().join("analytic")
}

/// True when the run failed only because the machine has no usable GPU.
fn skipped_for_no_device(stderr: &str, test: &str) -> bool {
    if !no_device(stderr) {
        return false;
    }
    assert!(
        !gpu_required(),
        "TANDOOR_GPU_REQUIRED=1 but {test} has no adapter: {stderr}"
    );
    eprintln!("skipping {test}: no usable GPU adapter is available");
    true
}

/// A bake command for the analytic fixture.
fn bake_command() -> Command {
    let mut command = tandoor();
    command
        .arg("bake")
        .arg(analytic().join("analytic.gltf"))
        .arg(analytic().join("analytic.bake.json"))
        .args(["--samples", "1", "--software"]);
    command
}

#[test]
fn bake_runs_the_analytic_fixture_and_writes_both_files() {
    let folder = temp_folder("bake");
    let (status, stdout, stderr) = output(
        bake_command()
            .args(["--page", "analytic"])
            .arg("--out")
            .arg(&folder),
    );
    if !status.success() {
        if skipped_for_no_device(&stderr, "the analytic bake") {
            return;
        }
        panic!("the analytic bake failed: {stderr}");
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    for line in [
        "mode: software hierarchy",
        "samples",
        "bounce(s)",
        "valid texels",
        "charts",
        "rays",
        "trace:",
        "audit: passed",
        "footprint: ",
        "radiance: ",
        "manifest: ",
    ] {
        assert!(
            stdout.contains(line),
            "the summary has no {line:?}:\n{stdout}"
        );
    }
    assert!(stdout.contains("100.0%) after"), "{stdout}");
    assert!(folder.join("analytic.exr").is_file(), "{stdout}");
    assert!(folder.join("analytic.manifest.json").is_file(), "{stdout}");
    let manifest =
        std::fs::read_to_string(folder.join("analytic.manifest.json")).expect("manifest");
    assert!(manifest.contains("\"mode\": \"software\""), "{manifest}");

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn bake_reports_the_footprint_without_output() {
    let (status, stdout, stderr) = output(&mut bake_command());
    if !status.success() {
        if skipped_for_no_device(&stderr, "the no-output bake") {
            return;
        }
        panic!("the no-output bake failed: {stderr}");
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(stdout.contains("footprint: not checked"), "{stdout}");
    assert!(stdout.contains("output: none"), "{stdout}");
}

#[test]
fn bake_writes_an_exr_named_by_the_output() {
    let folder = temp_folder("named-exr");
    let file = folder.join("room.exr");
    let (status, stdout, stderr) = output(bake_command().arg("--out").arg(&file));
    if !status.success() {
        if skipped_for_no_device(&stderr, "the named EXR bake") {
            return;
        }
        panic!("the named EXR bake failed: {stderr}");
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(file.is_file(), "the requested file is missing:\n{stdout}");
    assert!(
        folder.join("room.manifest.json").is_file(),
        "the manifest is missing:\n{stdout}"
    );
    assert!(
        !folder.join("analytic.exr").exists(),
        "the exact-file target leaves no page-named intermediate"
    );
    assert!(
        stdout.contains(&file.display().to_string()),
        "the summary does not name the requested file:\n{stdout}"
    );
    let manifest =
        std::fs::read_to_string(folder.join("room.manifest.json")).expect("the manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["outputs"][0]["file"], "room.exr", "{manifest}");

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn bake_refuses_an_existing_file_target_without_force() {
    let folder = temp_folder("existing-file");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let file = folder.join("room.exr");
    std::fs::write(&file, b"keep").expect("write the target");

    let (status, _stdout, stderr) = output(bake_command().arg("--out").arg(&file));
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("refusing to overwrite"),
        "the error is {stderr:?}"
    );
    assert!(stderr.contains("room.exr"), "the error is {stderr:?}");
    assert_eq!(
        std::fs::read(&file).expect("read the target"),
        b"keep",
        "the existing file must not change"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn bake_refuses_an_existing_folder_target_without_force() {
    let folder = temp_folder("existing-folder");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let manifest = folder.join("analytic.manifest.json");
    std::fs::write(&manifest, b"keep").expect("write the manifest");

    let (status, _stdout, stderr) = output(bake_command().arg("--out").arg(&folder));
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("refusing to overwrite"),
        "the error is {stderr:?}"
    );
    assert_eq!(
        std::fs::read(&manifest).expect("read the manifest"),
        b"keep",
        "the existing manifest must not change"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn bake_refuses_when_both_targets_exist() {
    let folder = temp_folder("both-targets");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let radiance = folder.join("analytic.exr");
    let manifest = folder.join("analytic.manifest.json");
    std::fs::write(&radiance, b"keep the radiance").expect("write the radiance");
    std::fs::write(&manifest, b"keep the manifest").expect("write the manifest");

    let (status, _stdout, stderr) = output(bake_command().arg("--out").arg(&folder));
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("refusing to overwrite"),
        "the error is {stderr:?}"
    );
    assert!(stderr.contains("analytic.exr"), "the error is {stderr:?}");
    assert!(
        stderr.contains("analytic.manifest.json"),
        "the error is {stderr:?}"
    );
    assert_eq!(
        std::fs::read(&radiance).expect("read the radiance"),
        b"keep the radiance",
        "the existing radiance must not change"
    );
    assert_eq!(
        std::fs::read(&manifest).expect("read the manifest"),
        b"keep the manifest",
        "the existing manifest must not change"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

#[cfg(unix)]
static SIGINT_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Spawn a command with piped output and return after it prints its first
/// line. The line proves that the child installed its Ctrl-C handler and began
/// the bake; a fixed sleep can end before that under load, in which case the
/// default SIGINT action kills the child instead of cancelling it. The stdout
/// is drained on a thread so a full pipe cannot block the child.
#[cfg(unix)]
fn spawn_and_wait_for_first_output(
    command: &mut Command,
) -> (std::process::Child, std::thread::JoinHandle<Vec<u8>>) {
    use std::io::Read;

    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the command");
    let mut stdout = child.stdout.take().expect("the child's stdout");
    let (ready, waiting) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut collected = Vec::new();
        let mut chunk = [0_u8; 4096];
        let mut announced = false;
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) | Err(_) => {
                    let _ = ready.send(());
                    break;
                }
                Ok(count) => {
                    collected.extend_from_slice(&chunk[..count]);
                    if !announced {
                        announced = true;
                        let _ = ready.send(());
                    }
                }
            }
        }
        collected
    });
    waiting
        .recv_timeout(Duration::from_secs(60))
        .expect("the command printed no output");
    (child, reader)
}

#[cfg(unix)]
#[test]
fn probe_stops_on_sigint_without_output() {
    let _guard = SIGINT_TESTS.lock().expect("the SIGINT test lock");
    let folder = temp_folder("probe-sigint");
    let mut command = tandoor();
    command
        .arg("probe")
        .arg(fixtures().join("demo/demo-room.glb"))
        .arg(fixtures().join("demo/demo-room.bake.json"))
        .args(["--samples", "1", "--software"])
        .arg("--out")
        .arg(&folder);
    let (child, reader) = spawn_and_wait_for_first_output(&mut command);

    let _ = Command::new("kill")
        .arg("-INT")
        .arg(child.id().to_string())
        .status();
    let output = child.wait_with_output().expect("wait for the probe");
    reader.join().expect("the stdout reader");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    if no_device(&stderr) {
        assert!(
            !gpu_required(),
            "TANDOOR_GPU_REQUIRED=1 but the SIGINT probe has no adapter: {stderr}"
        );
        eprintln!("skipping the SIGINT probe: no usable GPU adapter is available");
        return;
    }
    assert_eq!(output.status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("the bake was cancelled"),
        "the error is {stderr:?}"
    );
    assert!(
        !folder.join("demo.exr").exists(),
        "a cancelled probe writes no radiance"
    );
    assert!(
        !folder.join("demo.manifest.json").exists(),
        "a cancelled probe writes no manifest"
    );
}

#[cfg(unix)]
#[test]
fn bake_stops_on_sigint_without_output() {
    let _guard = SIGINT_TESTS.lock().expect("the SIGINT test lock");
    let folder = temp_folder("sigint");
    let mut command = tandoor();
    command
        .arg("bake")
        .arg(fixtures().join("demo/demo-room.glb"))
        .arg(fixtures().join("demo/demo-room.bake.json"))
        .args(["--samples", "1", "--software"])
        .arg("--out")
        .arg(&folder);
    let (child, reader) = spawn_and_wait_for_first_output(&mut command);

    let _ = Command::new("kill")
        .arg("-INT")
        .arg(child.id().to_string())
        .status();
    let output = child.wait_with_output().expect("wait for the bake");
    reader.join().expect("the stdout reader");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    if no_device(&stderr) {
        assert!(
            !gpu_required(),
            "TANDOOR_GPU_REQUIRED=1 but the SIGINT bake has no adapter: {stderr}"
        );
        eprintln!("skipping the SIGINT bake: no usable GPU adapter is available");
        return;
    }
    assert_eq!(output.status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("the bake was cancelled"),
        "the error is {stderr:?}"
    );
    assert!(
        !folder.join("demo.exr").exists(),
        "a cancelled bake writes no radiance"
    );
    assert!(
        !folder.join("demo.manifest.json").exists(),
        "a cancelled bake writes no manifest"
    );
}

#[test]
fn bake_force_replaces_an_existing_target() {
    let folder = temp_folder("force");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let file = folder.join("room.exr");
    std::fs::write(&file, b"old").expect("write the target");

    let (status, _stdout, stderr) = output(bake_command().arg("--force").arg("--out").arg(&file));
    if !status.success() {
        if skipped_for_no_device(&stderr, "the forced bake") {
            return;
        }
        panic!("the forced bake failed: {stderr}");
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    let written = std::fs::read(&file).expect("read the written file");
    assert!(
        written.starts_with(&[0x76, 0x2f, 0x31, 0x01]),
        "the target is not an EXR"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn bake_sanitises_the_page_name_for_the_folder_output() {
    let folder = temp_folder("sanitised");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let mut description: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(analytic().join("analytic.bake.json")).expect("the fixture"),
    )
    .expect("the fixture is JSON");
    description["pages"][0]["name"] = serde_json::json!("wall east/1");
    description["scene"]["file"] =
        serde_json::json!(analytic().join("analytic.gltf").display().to_string());
    let bake = folder.join("sanitised.bake.json");
    std::fs::write(&bake, serde_json::to_string(&description).expect("JSON"))
        .expect("write the description");

    let (status, stdout, stderr) = output(
        tandoor()
            .arg("bake")
            .arg(analytic().join("analytic.gltf"))
            .arg(&bake)
            .args(["--samples", "1", "--software"])
            .arg("--out")
            .arg(&folder),
    );
    if !status.success() {
        if skipped_for_no_device(&stderr, "the sanitised-name bake") {
            return;
        }
        panic!("the sanitised-name bake failed: {stderr}");
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(
        folder.join("wall-east-1.exr").is_file(),
        "the sanitised stem is missing:\n{stdout}"
    );
    assert!(
        folder.join("wall-east-1.manifest.json").is_file(),
        "{stdout}"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn bake_names_an_unknown_page() {
    let (status, _stdout, stderr) = output(bake_command().args(["--page", "missing"]));
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("no page named missing"),
        "the error is {stderr:?}"
    );
    assert!(stderr.contains("analytic"), "the error is {stderr:?}");
}

#[test]
fn bake_rejects_a_decimal_page_as_a_name() {
    let (status, _stdout, stderr) = output(bake_command().args(["--page", "1.5"]));
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("no page named 1.5"),
        "the error is {stderr:?}"
    );
    assert!(stderr.contains("analytic"), "the error is {stderr:?}");
}

#[test]
fn bake_rejects_a_signed_page_as_a_name() {
    for selector in ["-1", "+7"] {
        let (status, _stdout, stderr) = output(bake_command().args(["--page", selector]));
        assert_eq!(
            status.code(),
            Some(1),
            "the error for {selector} is {stderr:?}"
        );
        assert!(
            stderr.contains(&format!("no page named {selector}")),
            "the error for {selector} is {stderr:?}"
        );
        assert!(
            stderr.contains("analytic"),
            "the error for {selector} names no page: {stderr:?}"
        );
    }
}

#[test]
fn bake_rejects_an_invalid_or_out_of_range_row_band() {
    for rejected in ["5:3", "5:5", "abc", "0:1:2"] {
        let (status, _stdout, stderr) = output(bake_command().args(["--rows", rejected]));
        assert_eq!(status.code(), Some(2), "the error is {stderr:?}");
        assert!(
            stderr.contains("row range"),
            "the error for {rejected} is {stderr:?}"
        );
    }
    for rejected in ["0:33", "32:33", "0:4097"] {
        let (status, _stdout, stderr) = output(bake_command().args(["--rows", rejected]));
        assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
        assert!(
            stderr.contains("outside page"),
            "the error for {rejected} is {stderr:?}"
        );
    }
}

#[test]
fn bake_names_a_page_index_out_of_range() {
    let (status, _stdout, stderr) = output(bake_command().args(["--page", "99"]));
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("page 99 does not exist"),
        "the error is {stderr:?}"
    );
}

/// The analytic description with a direction request.
fn direction_description(tag: &str) -> (PathBuf, PathBuf) {
    let folder = temp_folder(tag);
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let mut description: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(analytic().join("analytic.bake.json")).expect("the fixture"),
    )
    .expect("the fixture is JSON");
    description["scene"]["file"] =
        serde_json::json!(analytic().join("analytic.gltf").display().to_string());
    description["direction"] = serde_json::json!({
        "lights": ["lamp"],
        "weighting": "luminance",
        "size": 8,
        "rangeCut": true
    });
    let path = folder.join("direction.bake.json");
    std::fs::write(&path, serde_json::to_string(&description).expect("JSON"))
        .expect("write the description");
    (folder, path)
}

/// The manifest that a direction run wrote.
fn direction_manifest(output_folder: &Path) -> serde_json::Value {
    let manifest = std::fs::read_to_string(output_folder.join("analytic.manifest.json"))
        .expect("the manifest is written");
    serde_json::from_str(&manifest).expect("the manifest is JSON")
}

#[test]
fn bake_writes_a_default_direction_map_beside_the_radiance() {
    let (description_folder, description) = direction_description("dir-default");
    let output_folder = temp_folder("dir-default-out");
    let (status, stdout, stderr) = output(
        tandoor()
            .arg("bake")
            .arg(analytic().join("analytic.gltf"))
            .arg(&description)
            .args(["--samples", "1", "--software", "--direction"])
            .arg("--out")
            .arg(&output_folder),
    );
    if !status.success() {
        if skipped_for_no_device(&stderr, "the default direction bake") {
            let _ = std::fs::remove_dir_all(&description_folder);
            return;
        }
        panic!("the default direction bake failed: {stderr}");
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    let direction_file = output_folder.join("analytic-direction.exr");
    assert!(direction_file.is_file(), "{stdout}");
    assert!(stdout.contains("direction:"), "{stdout}");
    assert!(
        stdout.contains(&direction_file.display().to_string()),
        "the summary names the direction file:\n{stdout}"
    );
    let value = direction_manifest(&output_folder);
    assert_eq!(value["direction"]["file"], "analytic-direction.exr");
    assert_eq!(value["direction"]["size"], 8);
    assert_eq!(value["direction"]["lights"], serde_json::json!(["lamp"]));
    assert!(
        value["outputs"]
            .as_array()
            .expect("the outputs")
            .iter()
            .any(|output| output["kind"] == "direction"
                && output["file"] == "analytic-direction.exr"),
        "{value}"
    );

    let _ = std::fs::remove_dir_all(&description_folder);
    let _ = std::fs::remove_dir_all(&output_folder);
}

#[test]
fn bake_writes_a_named_direction_file() {
    let (description_folder, description) = direction_description("dir-named");
    let output_folder = temp_folder("dir-named-out");
    let named = output_folder.join("custom-direction.exr");
    let (status, stdout, stderr) = output(
        tandoor()
            .arg("bake")
            .arg(analytic().join("analytic.gltf"))
            .arg(&description)
            .args(["--samples", "1", "--software"])
            .arg("--direction")
            .arg(&named)
            .arg("--out")
            .arg(&output_folder),
    );
    if !status.success() {
        if skipped_for_no_device(&stderr, "the named direction bake") {
            let _ = std::fs::remove_dir_all(&description_folder);
            return;
        }
        panic!("the named direction bake failed: {stderr}");
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(named.is_file(), "{stdout}");
    assert!(
        !output_folder.join("analytic-direction.exr").exists(),
        "a named file is not also written under the default name"
    );
    assert!(stdout.contains(&named.display().to_string()), "{stdout}");
    let value = direction_manifest(&output_folder);
    assert_eq!(value["direction"]["file"], "custom-direction.exr");

    let _ = std::fs::remove_dir_all(&description_folder);
    let _ = std::fs::remove_dir_all(&output_folder);
}

#[test]
fn bake_writes_the_description_direction_map_without_the_flag() {
    let (description_folder, description) = direction_description("dir-description");
    let output_folder = temp_folder("dir-description-out");
    let (status, stdout, stderr) = output(
        tandoor()
            .arg("bake")
            .arg(analytic().join("analytic.gltf"))
            .arg(&description)
            .args(["--samples", "1", "--software"])
            .arg("--out")
            .arg(&output_folder),
    );
    if !status.success() {
        if skipped_for_no_device(&stderr, "the description direction bake") {
            let _ = std::fs::remove_dir_all(&description_folder);
            return;
        }
        panic!("the description direction bake failed: {stderr}");
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(
        output_folder.join("analytic-direction.exr").is_file(),
        "{stdout}"
    );
    assert!(stdout.contains("direction:"), "{stdout}");
    let value = direction_manifest(&output_folder);
    assert_eq!(value["direction"]["file"], "analytic-direction.exr");

    let _ = std::fs::remove_dir_all(&description_folder);
    let _ = std::fs::remove_dir_all(&output_folder);
}

#[test]
fn probe_writes_a_default_direction_map_and_reports_it() {
    let (description_folder, description) = direction_description("probe-dir");
    let output_folder = temp_folder("probe-dir-out");
    let (status, stdout, stderr) = output(
        tandoor()
            .arg("probe")
            .arg(analytic().join("analytic.gltf"))
            .arg(&description)
            .args(["--samples", "1", "--software", "--direction"])
            .arg("--out")
            .arg(&output_folder),
    );
    if !status.success() {
        if skipped_for_no_device(&stderr, "the direction probe") {
            let _ = std::fs::remove_dir_all(&description_folder);
            return;
        }
        panic!("the direction probe failed: {stderr}");
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    let direction_file = output_folder.join("analytic-direction.exr");
    assert!(direction_file.is_file(), "{stdout}");
    assert!(stdout.contains("direction:"), "{stdout}");
    assert!(
        stdout.contains(&direction_file.display().to_string()),
        "the report names the direction file:\n{stdout}"
    );
    let value = direction_manifest(&output_folder);
    assert_eq!(value["direction"]["file"], "analytic-direction.exr");

    let _ = std::fs::remove_dir_all(&description_folder);
    let _ = std::fs::remove_dir_all(&output_folder);
}

#[test]
fn probe_reports_the_hardware_structures_when_available() {
    let analytic = fixtures().join("analytic");
    let (status, stdout, stderr) = output(
        tandoor()
            .arg("probe")
            .arg(analytic.join("analytic.gltf"))
            .arg(analytic.join("analytic.bake.json"))
            .args(["--samples", "1"]),
    );
    if !status.success() {
        assert!(
            no_device(&stderr) || stderr.contains("ray queries"),
            "the hardware probe failed for another reason: {stderr}"
        );
        let ray_query_missing = stderr.contains("ray queries");
        assert!(
            ray_query_missing || !gpu_required(),
            "TANDOOR_GPU_REQUIRED=1 but the hardware probe has no device: {stderr}"
        );
        eprintln!("skipping the hardware probe: no adapter with ray queries");
        return;
    }

    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(stdout.contains("structures:"), "{stdout}");
}

#[test]
fn bake_refuses_a_direction_choice_without_a_request() {
    let folder = temp_folder("direction");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let bake = folder.join("direction.bake.json");
    let mut description: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(analytic().join("analytic.bake.json")).expect("the fixture"),
    )
    .expect("the fixture is JSON");
    description["scene"]["file"] =
        serde_json::json!(analytic().join("analytic.gltf").display().to_string());
    std::fs::write(&bake, serde_json::to_string(&description).expect("JSON"))
        .expect("write the description");

    let (status, _stdout, stderr) = output(
        tandoor()
            .arg("bake")
            .arg(analytic().join("analytic.gltf"))
            .arg(&bake)
            .args(["--samples", "1", "--software", "--direction"]),
    );
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("no direction light set"),
        "the error is {stderr:?}"
    );

    // A named path asks for a map just as the bare flag does.
    let (status, _stdout, stderr) = output(
        tandoor()
            .arg("bake")
            .arg(analytic().join("analytic.gltf"))
            .arg(&bake)
            .args(["--samples", "1", "--software"])
            .arg("--direction")
            .arg("custom-direction.exr"),
    );
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(
        stderr.contains("no direction light set"),
        "the error is {stderr:?}"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn bake_refuses_an_audit_fault() {
    let folder = temp_folder("overlap");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let mut gltf: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(analytic().join("analytic.gltf")).expect("the fixture"),
    )
    .expect("the fixture is JSON");
    gltf["nodes"]
        .as_array_mut()
        .expect("the fixture's nodes")
        .push(serde_json::json!({ "name": "floor_copy", "mesh": 0 }));
    gltf["scenes"][0]["nodes"]
        .as_array_mut()
        .expect("the fixture's scene")
        .push(serde_json::json!(1));
    let scene = folder.join("analytic.gltf");
    std::fs::write(&scene, serde_json::to_string(&gltf).expect("JSON")).expect("write the scene");
    std::fs::copy(analytic().join("analytic.bin"), folder.join("analytic.bin"))
        .expect("copy the geometry");

    let mut description: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(analytic().join("analytic.bake.json")).expect("the fixture"),
    )
    .expect("the fixture is JSON");
    description["pages"][0]["targets"] = serde_json::json!(["floor", "floor_copy"]);
    let bake = folder.join("overlap.bake.json");
    std::fs::write(&bake, serde_json::to_string(&description).expect("JSON"))
        .expect("write the description");

    let (status, _stdout, stderr) =
        output(
            tandoor()
                .arg("bake")
                .arg(&scene)
                .arg(&bake)
                .args(["--samples", "1", "--software"]),
        );
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    if skipped_for_no_device(&stderr, "the audit fault") {
        let _ = std::fs::remove_dir_all(&folder);
        return;
    }
    assert!(
        stderr.contains("failed the input audit")
            || stderr.contains("has light-map area but no covered texel"),
        "the error is {stderr:?}"
    );
    if stderr.contains("failed the input audit") {
        assert!(
            stderr.contains("floor_copy (material white) overlap;"),
            "the error is {stderr:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&folder);
}

/// Build a copy of the analytic scene whose duplicate target overlaps the
/// floor's charts, so the full-page audit fails.
fn overlapping_row_band_fixture(folder: &Path, height: u32) -> (PathBuf, PathBuf) {
    let analytic = analytic();
    let mut gltf: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(analytic.join("analytic.gltf")).expect("the fixture"),
    )
    .expect("the fixture is JSON");
    gltf["nodes"]
        .as_array_mut()
        .expect("the fixture's nodes")
        .push(serde_json::json!({ "name": "floor_copy", "mesh": 0 }));
    gltf["scenes"][0]["nodes"]
        .as_array_mut()
        .expect("the fixture's scene")
        .push(serde_json::json!(1));
    let scene = folder.join("overlap.gltf");
    std::fs::write(&scene, serde_json::to_string(&gltf).expect("JSON")).expect("write the scene");
    std::fs::copy(analytic.join("analytic.bin"), folder.join("analytic.bin"))
        .expect("copy the geometry");

    let mut description: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(analytic.join("analytic.bake.json")).expect("the fixture"),
    )
    .expect("the fixture is JSON");
    description["scene"]["file"] = serde_json::json!(scene.display().to_string());
    description["pages"][0]["width"] = serde_json::json!(height);
    description["pages"][0]["height"] = serde_json::json!(height);
    description["pages"][0]["targets"] = serde_json::json!(["floor", "floor_copy"]);
    description["settings"]["samples"] = serde_json::json!(1);
    let bake = folder.join("overlap.bake.json");
    std::fs::write(&bake, serde_json::to_string(&description).expect("JSON"))
        .expect("write the description");
    (scene, bake)
}

#[test]
fn bake_row_band_writes_a_full_page_diagnostic_exr_despite_audit_faults() {
    let folder = temp_folder("row-band-audit");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let (scene, bake) = overlapping_row_band_fixture(&folder, 512);

    // The input audit still refuses this page without a row band, and the
    // mask command proves it without a device.
    let mask = folder.join("mask.bin");
    let (status, _stdout, stderr) = output(
        tandoor()
            .arg("mask")
            .arg(&scene)
            .arg(&bake)
            .arg("--out")
            .arg(&mask),
    );
    assert_eq!(status.code(), Some(1), "the audit must fail: {stderr:?}");
    assert!(
        stderr.contains("failed the input audit") || stderr.contains("no covered texel"),
        "the error is {stderr:?}"
    );

    let output_folder = folder.join("out");
    let (status, stdout, stderr) = output(
        tandoor()
            .arg("bake")
            .arg(&scene)
            .arg(&bake)
            .args(["--samples", "1", "--software", "--rows", "300:400"])
            .arg("--out")
            .arg(&output_folder),
    );
    if !status.success() {
        if skipped_for_no_device(&stderr, "the row-band audit bake") {
            let _ = std::fs::remove_dir_all(&folder);
            return;
        }
        panic!("the row-band bake failed: {stderr}");
    }
    assert_eq!(status.code(), Some(0), "{stderr}");
    assert!(
        stdout.contains("rows: requested 300..400, traced full-width bands 256..512"),
        "{stdout}"
    );
    assert!(stdout.contains("audit: diagnostic"), "{stdout}");

    let manifest =
        std::fs::read_to_string(output_folder.join("analytic.manifest.json")).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(
        value["rows"],
        serde_json::json!({
            "start": 300,
            "end": 400,
            "tracedStart": 256,
            "tracedEnd": 512,
            "diagnostic": true
        })
    );
    assert_eq!(value["footprint"]["status"], "notChecked");
    assert_eq!(value["footprint"]["pageCheck"], "diagnostic");
    assert!(
        value["warnings"]
            .as_array()
            .expect("warnings")
            .iter()
            .any(|warning| warning
                .as_str()
                .is_some_and(|text| text.contains("rows outside the traced bands are zero"))),
        "{manifest}"
    );
    let near_black = value["calibration"]["nearBlackTexels"]
        .as_u64()
        .expect("near-black texels");
    let near_black_share = value["calibration"]["nearBlackShare"]
        .as_f64()
        .expect("near-black share");
    assert!(
        (near_black_share - near_black as f64 / (512.0 * 256.0)).abs() < 1e-12,
        "the calibration share must divide by the traced rows only: {manifest}"
    );

    let ((width, height), rows) = read_exr(&output_folder.join("analytic.exr"));
    assert_eq!((width, height), (512, 512), "the EXR keeps full page dims");
    assert!(
        rows[..256]
            .iter()
            .all(|row| row.iter().all(|pixel| *pixel == [0.0; 3])),
        "rows outside the traced band must be zero"
    );
    assert!(
        rows[256..]
            .iter()
            .any(|row| row.iter().any(|pixel| *pixel != [0.0; 3])),
        "the traced band must hold radiance"
    );

    let _ = std::fs::remove_dir_all(&folder);
}

/// Build a copy of the analytic scene with a target whose chart lies outside
/// the page, so the full-page target-chart coverage check fails.
fn missing_chart_row_band_fixture(folder: &Path) -> (PathBuf, PathBuf) {
    let analytic = analytic();
    let mut bin = std::fs::read(analytic.join("analytic.bin")).expect("the fixture binary");
    let uv_offset = bin.len() as u64;
    for uv in [[2.0_f32, 2.0], [3.0, 2.0], [2.0, 3.0], [3.0, 3.0]] {
        for channel in uv {
            bin.extend_from_slice(&channel.to_le_bytes());
        }
    }
    std::fs::write(folder.join("analytic.bin"), &bin).expect("write the binary");
    let mut gltf: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(analytic.join("analytic.gltf")).expect("the fixture"),
    )
    .expect("the fixture is JSON");
    gltf["buffers"][0]["byteLength"] = serde_json::json!(bin.len());
    gltf["bufferViews"]
        .as_array_mut()
        .expect("bufferViews")
        .push(serde_json::json!({
            "buffer": 0,
            "byteOffset": uv_offset,
            "byteLength": 32,
            "target": 34962
        }));
    gltf["accessors"]
        .as_array_mut()
        .expect("accessors")
        .push(serde_json::json!({
            "bufferView": 5,
            "componentType": 5126,
            "count": 4,
            "type": "VEC2"
        }));
    gltf["meshes"]
        .as_array_mut()
        .expect("meshes")
        .push(serde_json::json!({
            "name": "offpage",
            "primitives": [{
                "attributes": {
                    "POSITION": 0,
                    "NORMAL": 1,
                    "TEXCOORD_0": 2,
                    "TEXCOORD_1": 5
                },
                "indices": 4,
                "material": 0
            }]
        }));
    gltf["nodes"]
        .as_array_mut()
        .expect("nodes")
        .push(serde_json::json!({ "name": "offpage", "mesh": 1 }));
    gltf["scenes"][0]["nodes"]
        .as_array_mut()
        .expect("scene nodes")
        .push(serde_json::json!(1));
    let scene = folder.join("missing-chart.gltf");
    std::fs::write(&scene, serde_json::to_string(&gltf).expect("JSON")).expect("write scene");

    let mut description: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(analytic.join("analytic.bake.json")).expect("the fixture"),
    )
    .expect("the fixture is JSON");
    description["scene"]["file"] = serde_json::json!(scene.display().to_string());
    description["pages"][0]["targets"] = serde_json::json!(["floor", "offpage"]);
    description["settings"]["samples"] = serde_json::json!(1);
    let bake = folder.join("missing-chart.bake.json");
    std::fs::write(&bake, serde_json::to_string(&description).expect("JSON"))
        .expect("write description");
    (scene, bake)
}

#[test]
fn bake_row_band_skips_the_target_chart_coverage_check() {
    let folder = temp_folder("row-band-coverage");
    std::fs::create_dir_all(&folder).expect("the temp folder");
    let (scene, bake) = missing_chart_row_band_fixture(&folder);

    let mask = folder.join("mask.bin");
    let (status, _stdout, stderr) = output(
        tandoor()
            .arg("mask")
            .arg(&scene)
            .arg(&bake)
            .arg("--out")
            .arg(&mask),
    );
    assert_eq!(
        status.code(),
        Some(1),
        "the coverage check must fail: {stderr:?}"
    );
    assert!(
        stderr.contains("has light-map area but no covered texel")
            || stderr.contains("failed the input audit"),
        "the error is {stderr:?}"
    );

    let output_folder = folder.join("out");
    let (status, _stdout, stderr) = output(
        tandoor()
            .arg("bake")
            .arg(&scene)
            .arg(&bake)
            .args(["--samples", "1", "--software", "--rows", "16:32"])
            .arg("--out")
            .arg(&output_folder),
    );
    if !status.success() {
        if skipped_for_no_device(&stderr, "the row-band coverage bake") {
            let _ = std::fs::remove_dir_all(&folder);
            return;
        }
        panic!("the row-band coverage bake failed: {stderr}");
    }
    assert_eq!(status.code(), Some(0), "{stderr}");
    let manifest =
        std::fs::read_to_string(output_folder.join("analytic.manifest.json")).expect("manifest");
    let value: serde_json::Value = serde_json::from_str(&manifest).expect("manifest json");
    assert_eq!(value["rows"]["diagnostic"], true);
    assert_eq!(value["rows"]["tracedStart"], 0);
    assert_eq!(value["rows"]["tracedEnd"], 32);
    assert_eq!(value["footprint"]["pageCheck"], "diagnostic");
    let ((width, height), _rows) = read_exr(&output_folder.join("analytic.exr"));
    assert_eq!((width, height), (32, 32));

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn mask_writes_the_chart_mask_without_a_device() {
    let analytic = analytic();
    let folder = temp_folder("mask");
    std::fs::create_dir_all(&folder).expect("create the temporary folder");
    let mask = folder.join("analytic-mask.bin");
    let record = folder.join("analytic-record.bin");

    let (status, stdout, stderr) = output(
        tandoor()
            .arg("mask")
            .arg(analytic.join("analytic.gltf"))
            .arg(analytic.join("analytic.bake.json"))
            .arg("--page")
            .arg("0")
            .arg("--out")
            .arg(&mask)
            .arg("--raster-record")
            .arg(&record),
    );
    assert_eq!(status.code(), Some(0), "the mask failed: {stderr}");
    assert!(stdout.contains("page analytic: 32x32"), "{stdout}");
    assert!(stdout.contains("valid texels"), "{stdout}");
    assert!(stdout.contains("charts"), "{stdout}");
    assert!(stdout.contains("mask: "), "{stdout}");
    assert!(stdout.contains("raster record: "), "{stdout}");

    let bytes = std::fs::read(&mask).expect("read the mask");
    assert_eq!(bytes.len(), 32 * 32);
    assert!(bytes.iter().all(|value| *value <= 1), "only 0 or 1");
    assert!(bytes.contains(&1), "the analytic floor is chart");
    let record_bytes = std::fs::read(&record).expect("read the record");
    assert_eq!(record_bytes.len() % 12, 0);
    assert!(!record_bytes.is_empty());

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn mask_refuses_one_path_for_both_files() {
    let analytic = analytic();
    let folder = temp_folder("mask-collision");
    std::fs::create_dir_all(&folder).expect("create the temporary folder");
    let shared = folder.join("shared.bin");

    let (status, _stdout, stderr) = output(
        tandoor()
            .arg("mask")
            .arg(analytic.join("analytic.gltf"))
            .arg(analytic.join("analytic.bake.json"))
            .arg("--out")
            .arg(&shared)
            .arg("--raster-record")
            .arg(&shared),
    );
    assert_eq!(status.code(), Some(1), "the error is {stderr:?}");
    assert!(stderr.contains("name the same file"), "{stderr:?}");
    assert!(!shared.exists(), "no file is written");

    let _ = std::fs::remove_dir_all(&folder);
}
