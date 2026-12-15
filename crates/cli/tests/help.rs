//! The command line names every command.

#[test]
fn help_lists_the_commands() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_tandoor"))
        .arg("--help")
        .output()
        .expect("run tandoor --help");
    assert!(output.status.success(), "tandoor --help failed");

    let text = String::from_utf8_lossy(&output.stdout);
    for command in ["devices", "smoke", "validate", "probe", "mask", "bake"] {
        assert!(
            text.contains(command),
            "the help does not name {command}:\n{text}"
        );
    }
}

#[test]
fn probe_help_names_every_option() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_tandoor"))
        .args(["probe", "--help"])
        .output()
        .expect("run tandoor probe --help");
    assert!(output.status.success(), "tandoor probe --help failed");

    let text = String::from_utf8_lossy(&output.stdout);
    for option in [
        "--page",
        "--shipped-size",
        "--sampled-size",
        "--samples",
        "--software",
        "--out",
        "--force",
        "--max-outside-chart-share",
        "--direction",
        "--mask",
        "--raster-record",
    ] {
        assert!(
            text.contains(option),
            "the probe help does not name {option}:\n{text}"
        );
    }
}

#[test]
fn bake_help_names_every_option() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_tandoor"))
        .args(["bake", "--help"])
        .output()
        .expect("run tandoor bake --help");
    assert!(output.status.success(), "tandoor bake --help failed");

    let text = String::from_utf8_lossy(&output.stdout);
    for option in [
        "--page",
        "--shipped-size",
        "--sampled-size",
        "--samples",
        "--software",
        "--out",
        "--force",
        "--max-outside-chart-share",
        "--direction",
        "--mask",
        "--raster-record",
        "--rows",
    ] {
        assert!(
            text.contains(option),
            "the bake help does not name {option}:\n{text}"
        );
    }
    assert!(text.contains("name, or its zero-based index"), "{text}");
    assert!(text.contains("START:END"), "{text}");
}

#[test]
fn mask_help_names_every_option() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_tandoor"))
        .args(["mask", "--help"])
        .output()
        .expect("run tandoor mask --help");
    assert!(output.status.success(), "tandoor mask --help failed");

    let text = String::from_utf8_lossy(&output.stdout);
    for option in [
        "--page",
        "--shipped-size",
        "--sampled-size",
        "--out",
        "--raster-record",
        "--force",
    ] {
        assert!(
            text.contains(option),
            "the mask help does not name {option}:\n{text}"
        );
    }
    assert!(text.contains("row 0 at v = 0"), "{text}");
}
