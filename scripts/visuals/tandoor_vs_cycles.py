#!/usr/bin/env python3
"""Measure tandoor and Blender Cycles on the repository's demo scene.

Run it from the repository root:

    python3 scripts/visuals/tandoor_vs_cycles.py --build

The tool bakes the same scene, bake description and settings with both tools.
Tandoor runs under the quiet-machine gate: one warm-up run, then three timed
runs, each with gate readings before, during and after it. Cycles runs once,
because its bake takes minutes; its process wall time is the measurement. The
Cycles run is a separate CPU step: it runs after the gated tandoor batch and is
not part of the tandoor quiet gate. Its ambient load before and after is
recorded beside its pass seconds and process wall.

The staged form fits a quiet window to the tandoor batch and runs Blender
later, alone:

    python3 scripts/visuals/tandoor_vs_cycles.py --stage tandoor \\
        --output out/visuals/tandoor.tandoor.json
    python3 scripts/visuals/tandoor_vs_cycles.py --stage cycles \\
        --tandoor-measurements out/visuals/tandoor.tandoor.json \\
        --output scripts/visuals/tandoor-vs-cycles.measurements.json

A Cycles run measured elsewhere can be merged instead of repeated:

    python3 scripts/visuals/tandoor_vs_cycles.py \\
        --cycles-report out/visuals/cycles-full/cycles.json --cycles-wall 1480.2

The record's commit is the commit whose compiled tree produced the measured
binary: HEAD by default, or ``--source-commit`` when scripts or docs changed
after the code freeze. The working tree's HEAD is recorded separately as the
tooling commit.

The script records every command, the machine, the inputs, the settings, the
device and build, each run's gate readings and times, and the ratio in
``scripts/visuals/tandoor-vs-cycles.measurements.json``. A dirty working tree
is recorded clearly. The Cycles settings come from ``bake_cycles.py``, so both
programs get the same indirect clamp. A timed tandoor run whose ambient load rises above the
quiet gate is kept in the record, marked excluded, and replaced; if the quiet
window cannot produce every timed run, the script writes the attempted runs'
gate readings to ``tandoor-runs/gate-failure-*.json`` under the output folder,
writes no record, and exits 75.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

import benchmark_common as common
from benchmark_common import (
    COMPARE_FORMAT,
    COMPARE_SCHEMA_VERSION,
    COMPARE_TANDOOR_FORMAT,
    MeasureError,
    QuietGateExhausted,
    QuietGateLost,
    SchemaError,
    write_gate_failure,
    build_info,
    expected_bake_settings,
    git_state,
    machine_info,
    reading_record,
    resolve_commits,
    sample_reading,
    sha256_file,
    summarize_run_times,
    validate_compare,
    validate_tandoor_stage,
)
from quiet_gate import (
    DEFAULT_COOLDOWN_SECONDS,
    DEFAULT_POLL_SECONDS,
    DEFAULT_SETTLE_BUDGET_SECONDS,
    EXIT_QUIET_LOST,
    GateThresholds,
)

ROOT = common.ROOT
SCENE = ROOT / "fixtures" / "demo" / "demo-room.glb"
DESCRIPTION = ROOT / "fixtures" / "demo" / "demo-room.bake.json"
TANDOOR = ROOT / "target" / "release" / "tandoor"
CYCLES_SCRIPT = ROOT / "scripts" / "visuals" / "bake_cycles.py"
OUTPUT = ROOT / "out" / "visuals"
MEASUREMENTS = ROOT / common.COMPARE_RECORD
GENERATED_BY = "scripts/visuals/tandoor_vs_cycles.py"


def fail(message: str) -> None:
    print(f"tandoor_vs_cycles: {message}", file=sys.stderr)
    raise SystemExit(1)


def relative_to_out(path: Path, out_root: Path) -> str:
    """Return a path relative to the output root, or its file name."""
    try:
        return str(path.resolve().relative_to(out_root.resolve()))
    except ValueError:
        return path.name


def clean_cycles_report(report: dict, out_root: Path) -> dict:
    """Normalise a Cycles report for a public record."""
    cleaned = dict(report)

    def clean_input(value) -> str:
        path = Path(str(value))
        if path.is_absolute():
            return common.display_path(path)
        return path.as_posix()

    cleaned["scene"] = clean_input(report["scene"])
    cleaned["description"] = clean_input(report["description"])
    outputs = {}
    for key, value in (report.get("outputs") or {}).items():
        outputs[key] = relative_to_out(Path(str(value)), out_root)
    cleaned["outputs"] = outputs
    return cleaned


def clamp_record(scene_value: float, cycles_value: Optional[float]) -> dict:
    """The clamp of each program, as a scene value and as a channel-sum limit.

    The Cycles value is None until the Cycles stage has run.
    """
    if cycles_value is not None and not common._close(cycles_value, scene_value):
        raise MeasureError(
            f"Cycles used an indirect clamp of {cycles_value}, "
            f"not the description's {scene_value}"
        )
    return {
        "tandoorL1": round(scene_value * common.CLAMP_L1_PER_SCENE_VALUE, 6),
        "cyclesUi": cycles_value,
        "cyclesStoredL1": (
            None
            if cycles_value is None
            else round(cycles_value * common.CLAMP_L1_PER_SCENE_VALUE, 6)
        ),
        "note": (
            "Both programs limit a contribution's channel sum to three times the "
            "scene value, and zero turns the limit off. Cycles limits the "
            "contribution with the baked surface's colour in it and tandoor "
            "without it, so a value above zero removes different light."
        ),
    }


def build_compare_settings(
    *,
    base_settings: dict,
    cycles_report: Optional[dict],
    device: dict,
    trace_mode: str,
    description_clamp: float,
) -> dict:
    """Build the comparison settings block from the stamped and Cycles data."""
    settings = dict(base_settings)
    settings["sampleOverride"] = None
    settings["clamp"] = clamp_record(
        description_clamp,
        None if cycles_report is None else cycles_report["indirectClampCycles"],
    )
    settings["cycles"] = {
        **common.cycles_config(base_settings),
        "passes": [
            "indirect: every light, no direct",
            "direct: the direct-indirect group only",
        ],
    }
    settings["tandoor"] = {
        "adapter": f"{device['name']} ({device['backend']})",
        "mode": trace_mode,
        "passes": [
            "direct: the direct-indirect group only",
            "bounces: every light",
        ],
    }
    return settings


def build_tandoor_block(runs: List[dict], reveal_exr: str) -> dict:
    """Build the tandoor block from the run records."""
    medians, ranges = summarize_run_times(runs)
    timed_runs = sum(
        1 for run in runs if not run["warmup"] and not run["excluded"]
    )
    return {
        "runs": runs,
        "timedRuns": timed_runs,
        "medians": medians,
        "ranges": ranges,
        "medianWallSeconds": medians["wallSeconds"],
        "medianTraceSeconds": medians["traceSeconds"],
        "rangeWallSeconds": ranges["wallSeconds"],
        "rangeTraceSeconds": ranges["traceSeconds"],
        "revealExr": reveal_exr,
    }


def build_ratio(tandoor_block: dict, cycles: dict) -> dict:
    """Compute the Cycles-to-tandoor wall ratio and its statement."""
    value = float(cycles["processWallSeconds"]) / float(
        tandoor_block["medians"]["wallSeconds"]
    )
    return {
        "cyclesToTandoor": round(value, 2),
        "statement": (
            f"Cycles took {value:.2f} times the median tandoor wall time"
        ),
    }


def compare_notes(dirty: bool) -> List[str]:
    """Return the notes that explain the comparison record."""
    notes = [
        "Wall time is the whole bake command, from process start to the last file written.",
        "Tandoor's first run is a warm-up and is excluded; the published value is the median of every accepted timed run, with the range in tandoor.ranges.",
        "A timed run whose ambient load rose above the quiet gate is kept in the list, excluded as load-affected, and replaced.",
        "Cycles runs once because its bake takes minutes; no value is extrapolated.",
        "Tandoor runs under the quiet gate recorded in each run's gate; Cycles runs on the CPU in a separate step, outside the tandoor gate, and does not overlap a timed tandoor run.",
        "The machine is shared; the load gate readings are recorded per run, and a failed gate refuses the record.",
        "The working tree state is recorded in inputs.tree; the demo scene and bake description hashes are the measured inputs.",
        "Cycles has no area light in glTF, so the bake script rebuilds every light from the description.",
        "The clamp pair is recorded in settings.clamp; both programs limit the channel sum to three times the scene value.",
        "<out> in a command stands for the output folder chosen when the record was made.",
    ]
    if dirty:
        notes.insert(
            0,
            "The working tree was dirty at the measurement; the demo scene and bake description hashes are the measured inputs.",
        )
    return notes


def make_inputs(
    scene: Path,
    description: Path,
    scene_sha: str,
    description_sha: str,
    commit: str,
    state: dict,
) -> dict:
    """Return the input record with the binary's source commit."""
    dirty = bool(state["tree"]["dirty"])
    return {
        "scene": common.display_path(scene),
        "sceneSha256": scene_sha,
        "description": common.display_path(description),
        "descriptionSha256": description_sha,
        "commit": {"full": commit, "short": commit[:7]},
        "tree": state["tree"]["state"],
        "dirty": dirty,
        "dirtyNote": (
            "The working tree had uncommitted changes; the demo scene and "
            "bake description hashes are the measured inputs."
            if dirty
            else "The working tree was clean."
        ),
    }


def tooling_record(worktree_commit: str) -> dict:
    """Return the tooling commit record."""
    return {
        "commit": {
            "full": worktree_commit,
            "short": worktree_commit[:7],
        }
    }


def assemble_compare_document(
    *,
    stage_format: str,
    generated_at: str,
    machine: dict,
    inputs: dict,
    build: dict,
    tooling: dict,
    device: dict,
    trace_mode: str,
    settings: dict,
    protocol: dict,
    tandoor: dict,
    commands: List[List[str]],
    notes: List[str],
    cycles: Optional[dict] = None,
    ratio: Optional[dict] = None,
) -> dict:
    """Assemble and validate a partial or complete comparison record."""
    document: Dict[str, object] = {
        "format": stage_format,
        "schemaVersion": COMPARE_SCHEMA_VERSION,
        "generatedBy": GENERATED_BY,
        "generatedAt": generated_at,
        "machine": machine,
        "inputs": inputs,
        "build": build,
        "tooling": tooling,
        "device": device,
        "traceMode": trace_mode,
        "settings": settings,
        "protocol": protocol,
        "tandoor": tandoor,
        "notes": notes,
        "commands": commands,
    }
    if cycles is not None and ratio is not None:
        document["cycles"] = cycles
        document["ratio"] = ratio
    if stage_format == COMPARE_TANDOOR_FORMAT:
        validate_tandoor_stage(document, require_clean=False)
    else:
        validate_compare(document, require_clean=False)
    return document


def verify_cycles_against_inputs(
    cycles: dict,
    *,
    scene_sha: str,
    description_sha: str,
    expected: dict,
    page: List[int],
) -> None:
    """Check that a Cycles report used the same inputs and settings."""
    if cycles.get("sceneSha256") != scene_sha:
        raise MeasureError("the Cycles report names a different scene")
    if cycles.get("descriptionSha256") != description_sha:
        raise MeasureError(
            "the Cycles report names a different bake description"
        )
    if cycles.get("samples") != expected["samples"]:
        raise MeasureError(
            f"Cycles used {cycles.get('samples')} samples, "
            f"not {expected['samples']}"
        )
    if cycles.get("bounces") != expected["bounces"]:
        raise MeasureError(
            f"Cycles used {cycles.get('bounces')} bounces, "
            f"not {expected['bounces']}"
        )
    if cycles.get("diffuseBounces") != expected["diffuseBounces"]:
        raise MeasureError("Cycles used a different diffuse bounce count")
    if cycles.get("glossyBounces") != expected["glossyBounces"]:
        raise MeasureError("Cycles used a different glossy bounce count")
    if cycles.get("seed") != expected["seed"]:
        raise MeasureError("Cycles used a different seed")
    if not common._close(cycles.get("indirectClamp"), expected["indirectClamp"]):
        raise MeasureError("Cycles used a different indirect clamp")
    if cycles.get("premultiplyAlpha") is not expected["premultiplyAlpha"]:
        raise MeasureError("Cycles used a different premultiplyAlpha")
    fault = common.cycles_settings_fault(cycles.get("cyclesSettings"), expected)
    if fault is not None:
        raise MeasureError(fault)
    if cycles.get("pageSize") != page[0]:
        raise MeasureError(
            f"Cycles used page side {cycles.get('pageSize')}, not {page[0]}"
        )


def run_cycles(
    *,
    blender: str,
    scene: Path,
    description: Path,
    out_root: Path,
    timeout_seconds: float,
    log,
) -> Tuple[dict, List[List[str]]]:
    """Run Blender once on the CPU and return its cleaned report."""
    cycles_out = out_root / "cycles-full"
    if cycles_out.exists():
        shutil.rmtree(cycles_out)
    cycles_out.mkdir(parents=True)
    scene_display = common.display_path(scene)
    description_display = common.display_path(description)
    command = [
        blender,
        "--background",
        "--python",
        str(CYCLES_SCRIPT),
        "--",
        scene_display,
        description_display,
        "--out",
        str(cycles_out),
    ]
    display_command = [
        blender,
        "--background",
        "--python",
        common.display_path(CYCLES_SCRIPT),
        "--",
        scene_display,
        description_display,
        "--out",
        "<out>/cycles-full",
    ]
    log(f"cycles: {' '.join(display_command)}")
    before_reading = sample_reading()
    started = time.perf_counter()
    try:
        process = subprocess.run(
            command,
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            timeout=timeout_seconds,
            check=False,
        )
    except subprocess.TimeoutExpired as error:
        raise MeasureError(
            f"Cycles timed out after {timeout_seconds:g} s"
        ) from error
    wall = time.perf_counter() - started
    after_reading = sample_reading()
    (cycles_out / "blender.log").write_text(
        (process.stdout or "") + (process.stderr or ""), encoding="utf-8"
    )
    if process.returncode != 0:
        tail = "\n".join(
            ((process.stderr or "") + (process.stdout or "")).splitlines()[-20:]
        )
        raise MeasureError(
            f"Cycles exited {process.returncode}:\n{tail}"
        )
    report_path = cycles_out / "cycles.json"
    if not report_path.is_file():
        raise MeasureError("Cycles wrote no report")
    report = json.loads(report_path.read_text(encoding="utf-8"))
    report = clean_cycles_report(report, out_root)
    report["processWallSeconds"] = round(wall, 3)
    report["wallSource"] = "measured around the Blender process"
    report["load"] = {
        "before": reading_record(before_reading),
        "after": reading_record(after_reading),
        "note": (
            "Blender ran once on the CPU, alone, outside the tandoor quiet "
            "gate; the ambient load before and after is recorded. The Cycles "
            "wall includes the scene import and the result export."
        ),
    }
    log(
        f"cycles done: wall {report['processWallSeconds']} s, "
        f"passes {report['passes']['bakeSeconds']:.3f} s"
    )
    return report, [display_command]


def merge_external_cycles(
    report_path: Path,
    wall_seconds: Optional[float],
    out_root: Path,
) -> dict:
    """Load an external Cycles report for a merged record."""
    if not report_path.is_file():
        raise MeasureError(f"no Cycles report at {report_path}")
    report = json.loads(report_path.read_text(encoding="utf-8"))
    report = clean_cycles_report(report, out_root)
    if wall_seconds is not None:
        report["processWallSeconds"] = round(float(wall_seconds), 3)
        report["wallSource"] = "measured process wall of the queued Blender job"
    elif not isinstance(report.get("processWallSeconds"), (int, float)):
        raise MeasureError(
            "--cycles-report needs the process wall; pass --cycles-wall"
        )
    existing_load = report.get("load")
    if isinstance(existing_load, dict) and "before" in existing_load:
        report["load"] = existing_load
    else:
        report["load"] = {
            "before": None,
            "after": None,
            "note": (
                "Merged from an external Cycles report; the ambient load "
                "around that run was not recorded."
            ),
        }
    return report


def finalize_compare(
    *,
    partial: dict,
    cycles: dict,
    scenario_commands: List[List[str]],
    generated_at: str,
) -> dict:
    """Merge the Cycles stage into a partial tandoor record."""
    expected = {
        key: partial["settings"][key] for key in common.SETTINGS_BLOCK_KEYS
    }
    verify_cycles_against_inputs(
        cycles,
        scene_sha=partial["inputs"]["sceneSha256"],
        description_sha=partial["inputs"]["descriptionSha256"],
        expected=expected,
        page=partial["settings"]["page"],
    )
    settings = build_compare_settings(
        base_settings=expected,
        cycles_report=cycles,
        device=partial["device"],
        trace_mode=partial["traceMode"],
        description_clamp=float(expected["indirectClamp"]),
    )
    ratio = build_ratio(partial["tandoor"], cycles)
    commands = list(partial["commands"]) + list(scenario_commands)
    return assemble_compare_document(
        stage_format=COMPARE_FORMAT,
        generated_at=generated_at,
        machine=partial["machine"],
        inputs=partial["inputs"],
        build=partial["build"],
        tooling=partial["tooling"],
        device=partial["device"],
        trace_mode=partial["traceMode"],
        settings=settings,
        protocol=partial["protocol"],
        tandoor=partial["tandoor"],
        commands=commands,
        notes=partial["notes"],
        cycles=cycles,
        ratio=ratio,
    )


def self_test() -> None:
    """Prove the comparison builders, path cleaning and validators."""
    import tempfile

    from bake_cycles import cycles_settings

    sample = common.sample_benchmark_measurements()
    runs = sample["rows"][0]["runs"]
    base_settings = dict(sample["rows"][0]["settings"], indirectClamp=1.0)
    device = sample["measurement"]["device"]
    reading = runs[0]["gate"]["before"]
    cycles_report = {
        "tool": "Blender Cycles",
        "blender": "5.3.0",
        "cpuCount": 14,
        "threadsMode": "AUTO",
        "threads": 0,
        "scene": str(ROOT / "fixtures" / "demo" / "demo-room.glb"),
        "sceneSha256": sample["rows"][0]["sceneSha256"],
        "description": str(ROOT / "fixtures" / "demo" / "demo-room.bake.json"),
        "descriptionSha256": sample["rows"][0]["descriptionSha256"],
        "page": "demo",
        "pageSize": 2048,
        "samples": 64,
        "bounces": 10,
        "diffuseBounces": 8,
        "glossyBounces": 8,
        "seed": 1,
        "indirectClamp": 1.0,
        "indirectClampCycles": 1.0,
        "premultiplyAlpha": False,
        "cyclesSettings": cycles_settings(base_settings),
        "uvSets": ["UVMap.001"],
        "textureUvSets": ["UVMap"],
        "normalMapsDetached": ["oak"],
        "volumesDetached": [],
        "notes": ["Normal maps are detached."],
        "targets": 36,
        "materials": 11,
        "lights": 14,
        "directLights": ["daylight", "spill"],
        "passes": {
            "indirectSeconds": 20.0,
            "directSeconds": 10.0,
            "alphaSeconds": 0.0,
            "bakeSeconds": 30.0,
            "indirectMean": 0.4,
            "directMean": 0.02,
            "combinedMean": 0.42,
        },
        "outputs": {
            "linear": str(ROOT / "out" / "visuals" / "cycles-full" / "bake-linear.bin"),
            "exr": str(ROOT / "out" / "visuals" / "cycles-full" / "bake.exr"),
        },
        "processWallSeconds": 31.5,
        "wallSource": "measured around the Blender process",
        "load": {
            "before": reading,
            "after": reading,
            "note": "Blender ran on the CPU alone.",
        },
    }
    cleaned = clean_cycles_report(cycles_report, ROOT / "out" / "visuals")
    assert cleaned["scene"] == "fixtures/demo/demo-room.glb", cleaned["scene"]
    assert cleaned["outputs"]["exr"] == "cycles-full/bake.exr", cleaned["outputs"]

    with tempfile.TemporaryDirectory() as temporary:
        external = Path(temporary) / "cycles.json"
        report_copy = dict(cycles_report)
        report_copy["outputs"] = {"linear": "/tmp/secret/bake-linear.bin", "exr": "/tmp/secret/bake.exr"}
        report_copy.pop("load", None)
        report_copy.pop("processWallSeconds", None)
        external.write_text(json.dumps(report_copy), encoding="utf-8")
        merged = merge_external_cycles(external, 40.0, ROOT / "out" / "visuals")
        assert merged["processWallSeconds"] == 40.0
        assert merged["outputs"]["exr"] == "bake.exr", merged["outputs"]
        assert merged["load"]["before"] is None
        assert "not recorded" in merged["load"]["note"]

    settings_partial = build_compare_settings(
        base_settings=base_settings,
        cycles_report=None,
        device=device,
        trace_mode="hardware",
        description_clamp=1.0,
    )
    assert settings_partial["clamp"]["cyclesUi"] is None
    settings_final = build_compare_settings(
        base_settings=base_settings,
        cycles_report=cleaned,
        device=device,
        trace_mode="hardware",
        description_clamp=1.0,
    )
    record = settings_final["clamp"]
    assert record["cyclesUi"] == 1.0
    assert record["tandoorL1"] == record["cyclesStoredL1"] == 3.0
    assert settings_final["cycles"]["clampIndirect"] == 1.0
    assert settings_final["cycles"]["transmissionBounces"] == 8
    off = clamp_record(0.0, 0.0)
    assert off["tandoorL1"] == off["cyclesStoredL1"] == 0.0
    # Blender stores the value as a float32.
    assert clamp_record(0.1, 0.10000000149011612)["cyclesStoredL1"] == 0.3
    try:
        clamp_record(1.0, 1.0 / 3.0)
    except MeasureError as error:
        assert "indirect clamp" in str(error), error
    else:
        raise AssertionError("a Cycles run at another clamp was accepted")

    tandoor_block = build_tandoor_block(runs, "tandoor-runs/run-1/demo.exr")
    ratio = build_ratio(tandoor_block, cleaned)
    assert ratio["cyclesToTandoor"] == round(
        31.5 / tandoor_block["medianWallSeconds"], 2
    )

    state = git_state()
    inputs = make_inputs(
        ROOT / "fixtures" / "demo" / "demo-room.glb",
        ROOT / "fixtures" / "demo" / "demo-room.bake.json",
        sample["rows"][0]["sceneSha256"],
        sample["rows"][0]["descriptionSha256"],
        sample["measurement"]["commit"]["full"],
        state,
    )
    protocol = sample["protocol"]
    machine = sample["measurement"]["machine"]
    build = sample["measurement"]["build"]
    tooling = sample["measurement"]["tooling"]
    partial = assemble_compare_document(
        stage_format=COMPARE_TANDOOR_FORMAT,
        generated_at="2026-12-27T01:00:00Z",
        machine=machine,
        inputs=inputs,
        build=build,
        tooling=tooling,
        device=device,
        trace_mode="hardware",
        settings=settings_partial,
        protocol=protocol,
        tandoor=tandoor_block,
        commands=[run["command"] for run in runs],
        notes=compare_notes(False),
    )
    final = assemble_compare_document(
        stage_format=COMPARE_FORMAT,
        generated_at="2026-12-27T02:00:00Z",
        machine=machine,
        inputs=inputs,
        build=build,
        tooling=tooling,
        device=device,
        trace_mode="hardware",
        settings=settings_final,
        protocol=protocol,
        tandoor=tandoor_block,
        commands=[run["command"] for run in runs]
        + [["blender", "--background", "--python", "scripts/visuals/bake_cycles.py"]],
        notes=compare_notes(False),
        cycles=cleaned,
        ratio=ratio,
    )
    validate_compare(final)
    validate_tandoor_stage(partial)

    partial_loaded = json.loads(json.dumps(partial))
    merged_doc = finalize_compare(
        partial=partial_loaded,
        cycles=cleaned,
        scenario_commands=[["blender", "--background"]],
        generated_at="2026-12-27T02:00:00Z",
    )
    validate_compare(merged_doc)

    broken_cycles = json.loads(json.dumps(cleaned))
    broken_cycles["samples"] = 256
    try:
        verify_cycles_against_inputs(
            broken_cycles,
            scene_sha=inputs["sceneSha256"],
            description_sha=inputs["descriptionSha256"],
            expected=base_settings,
            page=base_settings["page"],
        )
    except MeasureError as error:
        assert "samples" in str(error), error
    else:
        raise AssertionError("mismatched Cycles samples were accepted")

    for key, value, text in (
        ("cyclesSettings", {**cleaned["cyclesSettings"], "blur_glossy": 1.0}, "blur_glossy"),
        ("cyclesSettings", None, "settings are missing"),
        ("premultiplyAlpha", True, "premultiplyAlpha"),
    ):
        try:
            verify_cycles_against_inputs(
                {**cleaned, key: value},
                scene_sha=inputs["sceneSha256"],
                description_sha=inputs["descriptionSha256"],
                expected=base_settings,
                page=base_settings["page"],
            )
        except MeasureError as error:
            assert text in str(error), error
        else:
            raise AssertionError(f"a Cycles run with another {key} was accepted")

    broken_cycles = json.loads(json.dumps(cleaned))
    broken_cycles["sceneSha256"] = "0" * 64
    try:
        finalize_compare(
            partial=partial_loaded,
            cycles=broken_cycles,
            scenario_commands=[],
            generated_at="2026-12-27T02:00:00Z",
        )
    except MeasureError as error:
        assert "different scene" in str(error), error
    else:
        raise AssertionError("a mismatched Cycles scene was accepted")

    broken_partial = json.loads(json.dumps(partial))
    broken_partial["tandoor"]["runs"][1]["gate"]["passed"] = False
    try:
        validate_tandoor_stage(broken_partial)
    except SchemaError:
        pass
    else:
        raise AssertionError("a failed accepted gate was accepted")

    assert "dirty" in compare_notes(True)[0].lower()
    self_test_binary()
    print("tandoor_vs_cycles self-test passed")


def self_test_binary() -> None:
    """`--build` makes the binary, and only a release binary reaches the runs."""
    import tempfile
    from unittest import mock

    class RunsStarted(Exception):
        pass

    real_run = subprocess.run

    def measure(binary: Path, *options: str) -> int:
        def write_binary() -> None:
            binary.parent.mkdir(parents=True, exist_ok=True)
            binary.write_text("#!/bin/sh\necho tandoor 0.1.0\n", encoding="utf-8")
            binary.chmod(0o755)

        def fake_run(command, **kwargs):
            if command[0] != "cargo":
                return real_run(command, **kwargs)
            write_binary()
            return subprocess.CompletedProcess(command, 0)

        if "--build" not in options:
            write_binary()
        with mock.patch.object(
            common, "GatedBakeRunner", side_effect=RunsStarted
        ), mock.patch.object(subprocess, "run", fake_run), mock.patch.object(
            sys, "stderr"
        ):
            return main(["--tandoor", str(binary), *options])

    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        for folder, options in (
            ("first/target/release", ["--build"]),
            ("second/target/release", []),
        ):
            try:
                measure(root / folder / "tandoor", *options)
            except RunsStarted:
                pass
            except SystemExit:
                raise AssertionError(f"{folder} {options} was refused") from None
            else:
                raise AssertionError(f"{folder} {options} did not reach the runs")
        for folder in ("elsewhere/release", "target/debug"):
            try:
                status = measure(root / folder / "tandoor")
            except RunsStarted:
                raise AssertionError(f"runs started with a {folder} binary") from None
            assert status == 1, status


def run(args) -> int:
    if args.runs < 1:
        fail("--runs must be at least 1")
    if args.warmup < 0:
        fail("--warmup must be at least 0")
    if args.gate_retries < 0:
        fail("--gate-retries must be at least 0")
    if args.stage == "cycles" and args.tandoor_measurements is None:
        fail("--stage cycles needs --tandoor-measurements")
    if args.stage == "cycles" and args.cycles_report is not None:
        fail("--cycles-report is only for --stage all")
    if args.cycles_wall is not None and args.cycles_report is None:
        fail("--cycles-wall needs --cycles-report")

    scene = args.scene.resolve()
    description = args.description.resolve()
    out_root = args.out.resolve()
    output = args.output.resolve()
    for label, path in (("scene", scene), ("description", description)):
        if not path.is_file():
            fail(f"no {label} at {path}")
    scene_sha = sha256_file(scene)
    description_sha = sha256_file(description)
    expected = expected_bake_settings(description, None)

    if args.stage == "cycles":
        try:
            partial = json.loads(
                args.tandoor_measurements.read_text(encoding="utf-8")
            )
            validate_tandoor_stage(partial, require_clean=False)
        except FileNotFoundError:
            fail(f"no tandoor stage record at {args.tandoor_measurements}")
        except json.JSONDecodeError as error:
            fail(f"the tandoor stage record is not valid JSON: {error}")
        except SchemaError as error:
            fail(f"the tandoor stage record is invalid: {error}")
        if partial["inputs"]["sceneSha256"] != scene_sha:
            fail("the tandoor stage used a different scene")
        if partial["inputs"]["descriptionSha256"] != description_sha:
            fail("the tandoor stage used a different bake description")
        for key in (
            "samples",
            "bounces",
            "diffuseBounces",
            "glossyBounces",
            "specularTransport",
            "indirectClamp",
            "seed",
            "gain",
            "denoise",
        ):
            if partial["settings"][key] != expected[key]:
                fail(f"the tandoor stage settings.{key} disagree with the description")
        cycles, commands = run_cycles(
            blender=args.blender,
            scene=scene,
            description=description,
            out_root=out_root,
            timeout_seconds=args.cycles_timeout,
            log=lambda message: print(message, flush=True),
        )
        try:
            document = finalize_compare(
                partial=partial,
                cycles=cycles,
                scenario_commands=commands,
                generated_at=time.strftime(
                    "%Y-%m-%dT%H:%M:%SZ", time.gmtime()
                ),
            )
        except (MeasureError, SchemaError) as error:
            fail(str(error))
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(
            json.dumps(document, indent="\t") + "\n", encoding="utf-8"
        )
        print(
            f"wrote {common.display_path(output)}: tandoor "
            f"{document['tandoor']['medianWallSeconds']:.3f} s, Cycles "
            f"{document['cycles']['processWallSeconds']:.3f} s, ratio "
            f"{document['ratio']['cyclesToTandoor']:.2f}"
        )
        return 0

    commands: List[List[str]] = []
    if args.build:
        build_command = ["cargo", "build", "--release", "-p", "tandoor-cli"]
        subprocess.run(build_command, cwd=str(ROOT), check=True)
        commands.append(build_command)
    binary = args.tandoor.resolve()
    if not binary.is_file():
        fail(f"no tandoor binary at {binary}; build it with --build")
    build = build_info(binary)

    thresholds = GateThresholds(
        max_load1=args.max_load, max_gpu_util=args.max_gpu
    )
    protocol = {
        "warmupRuns": args.warmup,
        "cooldownSeconds": args.cooldown,
        "initialCooldownSeconds": args.initial_cooldown,
        "gate": thresholds.as_dict(),
        "notes": list(args.protocol_note),
    }

    state_before = git_state()
    try:
        source_commit, worktree_commit = resolve_commits(
            args.source_commit, state_before["commit"]["full"]
        )
    except MeasureError as error:
        fail(str(error))
    tooling = tooling_record(worktree_commit)

    runner = common.GatedBakeRunner(
        binary=binary,
        scene=scene,
        description=description,
        run_root=out_root / "tandoor-runs",
        display_run_root="<out>/tandoor-runs",
        samples_override=None,
        expected_settings=expected,
        thresholds=thresholds,
        cooldown_seconds=args.cooldown,
        initial_cooldown_seconds=args.initial_cooldown,
        settle_budget_seconds=args.settle_budget,
        poll_seconds=args.poll,
        timeout_seconds=args.timeout,
        log=lambda message: print(message, flush=True),
    )
    try:
        runs = common.run_tandoor_batch(
            runner,
            warmup_runs=args.warmup,
            timed_runs=args.runs,
            gate_retries=args.gate_retries,
            log=lambda message: print(message, flush=True),
        )
    except (QuietGateLost, QuietGateExhausted) as error:
        failure_path = write_gate_failure(
            out_root / "tandoor-runs",
            generated_by=GENERATED_BY,
            row="tandoor",
            runs=getattr(error, "attempted_runs", []),
            error=error,
            thresholds=thresholds,
        )
        print(
            f"tandoor_vs_cycles: gate failure record "
            f"{common.display_path(failure_path)}",
            file=sys.stderr,
        )
        raise
    summary = runner.last_summary
    if summary is None or runner.device is None or runner.trace_mode is None:
        raise MeasureError("no tandoor run finished")
    base_settings = dict(summary["settings"])
    first_accepted = min(
        run["index"]
        for run in runs
        if not run["warmup"] and not run["excluded"]
    )
    reveal_exr = (
        f"tandoor-runs/run-{first_accepted}/"
        f"{runner.radiance_files[first_accepted]}"
    )
    tandoor_block = build_tandoor_block(runs, reveal_exr)
    state = git_state()
    if state["commit"]["full"] != worktree_commit:
        raise MeasureError("the git HEAD changed while the benchmark ran")
    inputs = make_inputs(
        scene, description, scene_sha, description_sha, source_commit, state
    )
    if state["tree"]["dirty"]:
        print(
            "tandoor_vs_cycles: warning: the working tree is dirty; the record "
            "is marked dirty clearly",
            file=sys.stderr,
        )
    settings_partial = build_compare_settings(
        base_settings=base_settings,
        cycles_report=None,
        device=runner.device,
        trace_mode=runner.trace_mode,
        description_clamp=float(expected["indirectClamp"]),
    )
    notes = compare_notes(bool(state["tree"]["dirty"]))
    commands.extend(run["command"] for run in runs)
    generated_at = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())

    if args.stage == "tandoor":
        document = assemble_compare_document(
            stage_format=COMPARE_TANDOOR_FORMAT,
            generated_at=generated_at,
            machine=machine_info(),
            inputs=inputs,
            build=build,
            tooling=tooling,
            device=runner.device,
            trace_mode=runner.trace_mode,
            settings=settings_partial,
            protocol=protocol,
            tandoor=tandoor_block,
            commands=commands,
            notes=notes,
        )
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(
            json.dumps(document, indent="\t") + "\n", encoding="utf-8"
        )
        print(
            f"wrote {common.display_path(output)}: tandoor median wall "
            f"{tandoor_block['medianWallSeconds']:.3f} s "
            f"({tandoor_block['rangeWallSeconds'][0]:.3f}-"
            f"{tandoor_block['rangeWallSeconds'][1]:.3f} s), "
            f"reveal EXR {reveal_exr}"
        )
        return 0

    if args.cycles_report is not None:
        try:
            cycles = merge_external_cycles(
                args.cycles_report.resolve(), args.cycles_wall, out_root
            )
        except (MeasureError, json.JSONDecodeError) as error:
            fail(f"cannot merge the Cycles report: {error}")
        commands.append(
            [
                args.blender,
                "--background",
                "--python",
                common.display_path(CYCLES_SCRIPT),
                "--",
                common.display_path(scene),
                common.display_path(description),
                "--out",
                "<out>/cycles-full",
            ]
        )
    else:
        cycles, cycles_commands = run_cycles(
            blender=args.blender,
            scene=scene,
            description=description,
            out_root=out_root,
            timeout_seconds=args.cycles_timeout,
            log=lambda message: print(message, flush=True),
        )
        commands.extend(cycles_commands)

    try:
        verify_cycles_against_inputs(
            cycles,
            scene_sha=scene_sha,
            description_sha=description_sha,
            expected=expected,
            page=base_settings["page"],
        )
    except MeasureError as error:
        fail(str(error))
    settings_final = build_compare_settings(
        base_settings=base_settings,
        cycles_report=cycles,
        device=runner.device,
        trace_mode=runner.trace_mode,
        description_clamp=float(expected["indirectClamp"]),
    )
    ratio = build_ratio(tandoor_block, cycles)
    document = assemble_compare_document(
        stage_format=COMPARE_FORMAT,
        generated_at=generated_at,
        machine=machine_info(),
        inputs=inputs,
        build=build,
        tooling=tooling,
        device=runner.device,
        trace_mode=runner.trace_mode,
        settings=settings_final,
        protocol=protocol,
        tandoor=tandoor_block,
        commands=commands,
        notes=notes,
        cycles=cycles,
        ratio=ratio,
    )
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(
        json.dumps(document, indent="\t") + "\n", encoding="utf-8"
    )
    log_path = out_root / "tandoor-vs-cycles.commands.log"
    out_root.mkdir(parents=True, exist_ok=True)
    log_path.write_text(
        "\n".join(
            " ".join(
                part if " " not in part else f'"{part}"' for part in command
            )
            for command in commands
        )
        + "\n",
        encoding="utf-8",
    )
    print(
        f"wrote {common.display_path(output)}: tandoor "
        f"{tandoor_block['medianWallSeconds']:.3f} s, Cycles "
        f"{cycles['processWallSeconds']:.3f} s, ratio "
        f"{ratio['cyclesToTandoor']:.2f}"
    )
    return 0


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--stage",
        choices=("all", "tandoor", "cycles"),
        default="all",
        help="run both tools, only the tandoor stage, or only Cycles",
    )
    parser.add_argument(
        "--build", action="store_true", help="build the release CLI"
    )
    parser.add_argument("--runs", type=int, default=3, help="timed tandoor runs")
    parser.add_argument("--warmup", type=int, default=1, help="warm-up runs")
    parser.add_argument("--tandoor", type=Path, default=TANDOOR)
    parser.add_argument("--blender", default="blender")
    parser.add_argument("--scene", type=Path, default=SCENE)
    parser.add_argument("--description", type=Path, default=DESCRIPTION)
    parser.add_argument("--out", type=Path, default=OUTPUT)
    parser.add_argument("--output", type=Path, default=MEASUREMENTS)
    parser.add_argument(
        "--tandoor-measurements",
        type=Path,
        default=None,
        help="the partial tandoor record to finish in --stage cycles",
    )
    parser.add_argument(
        "--cycles-report",
        type=Path,
        default=None,
        help="an existing Cycles report to merge instead of running Blender",
    )
    parser.add_argument(
        "--cycles-wall",
        type=float,
        default=None,
        help="the measured process wall for --cycles-report",
    )
    parser.add_argument(
        "--cooldown",
        type=float,
        default=DEFAULT_COOLDOWN_SECONDS,
        help="seconds between tandoor runs",
    )
    parser.add_argument(
        "--initial-cooldown",
        type=float,
        default=DEFAULT_COOLDOWN_SECONDS,
        help="seconds before the first gate check",
    )
    parser.add_argument(
        "--settle-budget",
        type=float,
        default=DEFAULT_SETTLE_BUDGET_SECONDS,
        help="seconds to poll for the gate before giving up",
    )
    parser.add_argument("--poll", type=float, default=DEFAULT_POLL_SECONDS)
    parser.add_argument(
        "--timeout",
        type=float,
        default=1800.0,
        help="seconds allowed for one tandoor bake",
    )
    parser.add_argument(
        "--cycles-timeout",
        type=float,
        default=3600.0,
        help="seconds allowed for the Cycles bake",
    )
    parser.add_argument(
        "--gate-retries",
        type=int,
        default=2,
        help="replacement runs allowed when a timed run is load-affected",
    )
    parser.add_argument(
        "--source-commit",
        default=None,
        help=(
            "the commit whose compiled tree produced the measured binary; "
            "defaults to HEAD and is refused when the compiled tree differs"
        ),
    )
    parser.add_argument(
        "--protocol-note",
        action="append",
        default=[],
        help="a note about this row stored in the protocol block",
    )
    parser.add_argument("--max-load", type=float, default=5.0)
    parser.add_argument("--max-gpu", type=int, default=10)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)

    if args.self_test:
        import quiet_gate

        quiet_gate.self_test()
        common.self_test()
        self_test()
        return 0
    try:
        return run(args)
    except (QuietGateLost, QuietGateExhausted) as error:
        print(f"tandoor_vs_cycles: {error}", file=sys.stderr)
        return EXIT_QUIET_LOST
    except (MeasureError, SchemaError) as error:
        print(f"tandoor_vs_cycles: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
