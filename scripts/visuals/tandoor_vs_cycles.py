#!/usr/bin/env python3
"""Measure tandoor and Blender Cycles on the repository's demo scene.

Run it from the repository root:

    python3 scripts/visuals/tandoor_vs_cycles.py --build

It bakes the same scene, bake description and settings with both tools. Tandoor
runs once as a warm-up and then three times; the median wall time is the
measurement. Cycles runs once, because its bake takes minutes; its measured
process wall time is the measurement. The script records every command, the
machine, the inputs, the settings, each run's time and the final ratio in
``scripts/visuals/tandoor-vs-cycles.measurements.json``.

The Cycles bake can be measured in a separate job and merged:

    python3 scripts/visuals/tandoor_vs_cycles.py \
        --cycles-report out/visuals/cycles-full/cycles.json \
        --cycles-wall 1480.2

The wall value is the measured process time of that job, not an estimate.

``--self-test`` checks the recorded clamp without running either tool.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import io
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

from bake_cycles import effective_settings

ROOT = Path(__file__).resolve().parents[2]
SCENE = ROOT / "fixtures" / "demo" / "demo-room.glb"
DESCRIPTION = ROOT / "fixtures" / "demo" / "demo-room.bake.json"
TANDOOR = ROOT / "target" / "release" / "tandoor"
CYCLES_SCRIPT = ROOT / "scripts" / "visuals" / "bake_cycles.py"
OUTPUT = ROOT / "out" / "visuals"
MEASUREMENTS = ROOT / "scripts" / "visuals" / "tandoor-vs-cycles.measurements.json"

# Tandoor and Cycles both multiply the clamp by this to get the channel-sum limit.
CLAMP_L1_PER_SCENE_VALUE = 3.0

TRACE_LINE = re.compile(
    r"trace:\s+(\d+)\s+rays in\s+([0-9.]+)\s+s,\s+wall\s+([0-9.]+)\s+s"
)


def fail(message: str) -> None:
    print(f"tandoor_vs_cycles: {message}", file=sys.stderr)
    raise SystemExit(1)


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def display_path(path: Path) -> str:
    try:
        return str(path.resolve().relative_to(ROOT))
    except ValueError:
        return str(path.resolve())


def command_output(command: list[str]) -> str:
    try:
        result = subprocess.run(
            command, capture_output=True, text=True, check=False
        )
    except FileNotFoundError:
        return ""
    return result.stdout.strip()


def machine() -> dict:
    return {
        "name": command_output(["sysctl", "-n", "machdep.cpu.brand_string"]),
        "os": f"macOS {command_output(['sw_vers', '-productVersion'])}",
        "kernel": platform.release(),
        "architecture": platform.machine(),
        "logicalCpus": os.cpu_count(),
        "memoryBytes": int(command_output(["sysctl", "-n", "hw.memsize"]) or 0),
        "loadAverage": [round(value, 2) for value in os.getloadavg()],
    }


def run_tandoor(
    binary: Path, runs: int, out: Path, commands: list[list[str]]
) -> dict:
    if not binary.is_file():
        fail(f"no tandoor binary at {binary}; build it with --build")
    run_root = out / "tandoor-runs"
    if run_root.exists():
        shutil.rmtree(run_root)
    run_root.mkdir(parents=True)

    results = []
    for index in range(runs + 1):
        run_dir = run_root / f"run-{index}"
        command = [
            str(binary),
            "bake",
            str(SCENE),
            str(DESCRIPTION),
            "--out",
            str(run_dir),
            "--force",
        ]
        commands.append(
            [
                display_path(binary),
                "bake",
                display_path(SCENE),
                display_path(DESCRIPTION),
                "--out",
                display_path(run_dir),
                "--force",
            ]
        )
        start = time.perf_counter()
        process = subprocess.run(command, capture_output=True, text=True)
        wall = time.perf_counter() - start
        if process.returncode != 0:
            print(process.stdout, file=sys.stderr)
            print(process.stderr, file=sys.stderr)
            fail(f"tandoor run {index} failed with {process.returncode}")
        match = TRACE_LINE.search(process.stdout)
        if not match:
            fail(f"tandoor run {index} printed no trace line")
        manifest_path = run_dir / "demo.manifest.json"
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        if manifest["inputs"]["scene"] != sha256(SCENE):
            fail(f"tandoor run {index} names a different scene")
        if manifest["inputs"]["bake"] != sha256(DESCRIPTION):
            fail(f"tandoor run {index} names a different bake description")
        result = {
            "index": index,
            "warmup": index == 0,
            "wallSeconds": round(wall, 3),
            "traceSeconds": float(match.group(2)),
            "rays": int(match.group(1)),
            "validTexels": manifest["texels"]["validTexels"],
            "page": [manifest["page"]["width"], manifest["page"]["height"]],
            "adapter": (
                f'{manifest["adapter"]["name"]} '
                f'({manifest["adapter"]["backend"]})'
            ),
            "mode": manifest["settings"]["mode"],
            "samples": manifest["settings"]["samples"],
            "diffuseBounces": manifest["settings"]["diffuseBounces"],
            "glossyBounces": manifest["settings"]["glossyBounces"],
            "premultiplyAlpha": manifest["settings"]["premultiplyAlpha"],
            "indirectClamp": manifest["settings"]["indirectClamp"],
            "seed": manifest["settings"]["seed"],
            "audit": manifest["audit"]["chartOverlaps"] == 0
            and manifest["audit"]["marginConflicts"] == 0,
            "footprint": manifest["footprint"]["status"],
            "exr": display_path(run_dir / "demo.exr"),
            "manifest": display_path(manifest_path),
        }
        results.append(result)

    timed = [result for result in results if not result["warmup"]]
    walls = [result["wallSeconds"] for result in timed]
    traces = [result["traceSeconds"] for result in timed]
    median_wall = statistics.median(walls)
    median_trace = statistics.median(traces)
    return {
        "binary": display_path(binary),
        "version": command_output([str(binary), "--version"]),
        "binarySha256": sha256(binary),
        "runs": results,
        "timedRuns": len(timed),
        "medianWallSeconds": round(median_wall, 3),
        "rangeWallSeconds": [round(min(walls), 3), round(max(walls), 3)],
        "medianTraceSeconds": round(median_trace, 3),
        "rangeTraceSeconds": [round(min(traces), 3), round(max(traces), 3)],
        "adapter": timed[0]["adapter"],
        "mode": timed[0]["mode"],
        "revealExr": results[1]["exr"] if len(results) > 1 else results[0]["exr"],
    }


def run_cycles(blender: str, out: Path, commands: list[list[str]]) -> dict:
    cycles_out = out / "cycles-full"
    if cycles_out.exists():
        shutil.rmtree(cycles_out)
    command = [
        blender,
        "--background",
        "--python",
        str(CYCLES_SCRIPT),
        "--",
        str(SCENE),
        str(DESCRIPTION),
        "--out",
        str(cycles_out),
    ]
    commands.append(
        [
            blender,
            "--background",
            "--python",
            display_path(CYCLES_SCRIPT),
            "--",
            display_path(SCENE),
            display_path(DESCRIPTION),
            "--out",
            display_path(cycles_out),
        ]
    )
    start = time.perf_counter()
    process = subprocess.run(command, capture_output=True, text=True)
    wall = time.perf_counter() - start
    if process.returncode != 0:
        print(process.stderr[-4000:], file=sys.stderr)
        fail(f"Cycles failed with {process.returncode}")
    report_path = cycles_out / "cycles.json"
    if not report_path.is_file():
        fail("Cycles wrote no report")
    report = json.loads(report_path.read_text(encoding="utf-8"))
    report["processWallSeconds"] = round(wall, 3)
    report["wallSource"] = "measured around the Blender process"
    return clean_cycles_report(report)


def clean_cycles_report(report: dict) -> dict:
    report["scene"] = display_path(Path(report["scene"]))
    report["description"] = display_path(Path(report["description"]))
    for key, value in report.get("outputs", {}).items():
        report["outputs"][key] = display_path(Path(value))
    return report


def merge_cycles(report_path: Path, wall: float) -> dict:
    report = json.loads(report_path.read_text(encoding="utf-8"))
    report["processWallSeconds"] = round(wall, 3)
    report["wallSource"] = "measured process wall of the queued Blender job"
    return clean_cycles_report(report)


def clamp_record(scene_value: float, cycles_value: float) -> dict:
    """The clamp that each program ran with, as a value and as an L1 limit."""

    if abs(cycles_value - scene_value) > 1e-6 * max(1.0, scene_value):
        fail(
            f"Cycles used an indirect clamp of {cycles_value}, "
            f"not the description's {scene_value}"
        )
    return {
        "description": scene_value,
        "tandoorL1": round(scene_value * CLAMP_L1_PER_SCENE_VALUE, 6),
        "cyclesUi": cycles_value,
        "cyclesStoredL1": round(cycles_value * CLAMP_L1_PER_SCENE_VALUE, 6),
        "note": (
            "Both programs limit a contribution's channel sum to three times the "
            "scene value, and zero turns the limit off. Cycles limits the "
            "contribution with the baked surface's colour in it and tandoor "
            "without it, so a value above zero removes different light."
        ),
    }


def self_test() -> None:
    record = clamp_record(1.0, 1.0)
    assert record["description"] == record["cyclesUi"] == 1.0
    assert record["tandoorL1"] == record["cyclesStoredL1"] == 3.0
    off = clamp_record(0.0, 0.0)
    assert off["tandoorL1"] == off["cyclesStoredL1"] == 0.0
    # Blender stores the value as a float32.
    assert clamp_record(0.1, 0.10000000149011612)["cyclesStoredL1"] == 0.3
    try:
        with contextlib.redirect_stderr(io.StringIO()):
            clamp_record(1.0, 1.0 / 3.0)
    except SystemExit:
        pass
    else:
        raise AssertionError("a Cycles run at another clamp must be refused")
    print("self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", action="store_true", help="build the release CLI")
    parser.add_argument("--runs", type=int, default=3, help="timed tandoor runs")
    parser.add_argument("--tandoor", type=Path, default=TANDOOR)
    parser.add_argument("--blender", default="blender")
    parser.add_argument("--out", type=Path, default=OUTPUT)
    parser.add_argument("--cycles-report", type=Path)
    parser.add_argument("--cycles-wall", type=float)
    parser.add_argument(
        "--output",
        type=Path,
        default=MEASUREMENTS,
        help="the measurements JSON",
    )
    parser.add_argument(
        "--self-test", action="store_true", help="check the recorded clamp and stop"
    )
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return
    if args.runs < 1:
        fail("--runs must be at least 1")

    commands: list[list[str]] = []
    if args.build:
        build = ["cargo", "build", "--release", "-p", "tandoor-cli"]
        commands.append(build)
        subprocess.run(build, cwd=ROOT, check=True)

    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)

    state_before = machine()
    tandoor = run_tandoor(args.tandoor, args.runs, out, commands)
    if args.cycles_report is not None:
        if args.cycles_wall is None:
            fail("--cycles-report needs --cycles-wall")
        cycles = merge_cycles(args.cycles_report.resolve(), args.cycles_wall)
        commands.append(
            [
                args.blender,
                "--background",
                "--python",
                display_path(CYCLES_SCRIPT),
                "--",
                display_path(SCENE),
                display_path(DESCRIPTION),
                "--out",
                display_path(args.cycles_report.resolve().parent),
            ]
        )
    else:
        cycles = run_cycles(args.blender, out, commands)
    state_after = machine()

    if cycles.get("sceneSha256") != sha256(SCENE):
        fail("the Cycles report names a different scene")
    if cycles.get("descriptionSha256") != sha256(DESCRIPTION):
        fail("the Cycles report names a different bake description")

    description = json.loads(DESCRIPTION.read_text(encoding="utf-8"))
    settings = effective_settings(description, {})
    for name, expected in (
        ("samples", settings["samples"]),
        ("bounces", settings["bounces"]),
        ("diffuseBounces", settings["diffuseBounces"]),
        ("glossyBounces", settings["glossyBounces"]),
        ("seed", settings["seed"]),
    ):
        if cycles.get(name) != expected:
            fail(
                f"Cycles used {name} {cycles.get(name)}, not the description's {expected}"
            )

    ratio = cycles["processWallSeconds"] / tandoor["medianWallSeconds"]
    dirty = bool(
        command_output(["git", "-C", str(ROOT), "status", "--porcelain"])
    )
    gate_passed = (
        state_before["loadAverage"][0] <= 5.0
        and state_after["loadAverage"][0] <= 5.0
    )
    cycles_settings = cycles["cyclesSettings"]
    measurements = {
        "format": "tandoor.compare",
        "schemaVersion": 0,
        "generatedBy": "scripts/visuals/tandoor_vs_cycles.py",
        "generatedAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "machine": state_before,
        "machineAfter": state_after,
        "gate": {
            "rule": (
                "one-minute load average at or below 5.0 before and after "
                "the tandem batch"
            ),
            "loadBefore": state_before["loadAverage"],
            "loadAfter": state_after["loadAverage"],
            "passed": gate_passed,
            "note": (
                "The times are a gated measurement."
                if gate_passed
                else (
                    "The gate failed; the times were taken under load and are "
                    "not a bound."
                )
            ),
        },
        "inputs": {
            "scene": str(SCENE.relative_to(ROOT)),
            "sceneSha256": sha256(SCENE),
            "description": str(DESCRIPTION.relative_to(ROOT)),
            "descriptionSha256": sha256(DESCRIPTION),
            "commit": command_output(["git", "-C", str(ROOT), "rev-parse", "HEAD"]),
            "tree": "dirty" if dirty else "clean",
            "dirty": dirty,
            "dirtyNote": (
                "The demo scene and bake description are unmodified at this "
                "commit; other files in the working tree were uncommitted."
                if dirty
                else "The working tree was clean."
            ),
        },
        "settings": {
            "page": [description["pages"][0]["width"], description["pages"][0]["height"]],
            "samples": settings["samples"],
            "bounces": settings["bounces"],
            "diffuseBounces": settings["diffuseBounces"],
            "glossyBounces": settings["glossyBounces"],
            "premultiplyAlpha": settings["premultiplyAlpha"],
            "indirectClamp": settings["indirectClamp"],
            "seed": settings["seed"],
            "clamp": clamp_record(
                settings["indirectClamp"], cycles_settings["sample_clamp_indirect"]
            ),
            "cycles": {
                "device": cycles_settings["device"],
                "maxBounces": cycles_settings["max_bounces"],
                "diffuseBounces": cycles_settings["diffuse_bounces"],
                "glossyBounces": cycles_settings["glossy_bounces"],
                "transmissionBounces": cycles_settings["transmission_bounces"],
                "adaptiveSampling": cycles_settings["use_adaptive_sampling"],
                "clampIndirect": cycles_settings["sample_clamp_indirect"],
                "blurGlossy": cycles_settings["blur_glossy"],
                "passes": [
                    "indirect: every light, no direct",
                    "direct: the direct-indirect group only",
                ],
            },
            "tandoor": {
                "adapter": tandoor["adapter"],
                "mode": tandoor["mode"],
                "passes": [
                    "direct: the direct-indirect group only",
                    "bounces: every light",
                ],
            },
        },
        "tandoor": tandoor,
        "cycles": cycles,
        "ratio": {
            "cyclesToTandoor": round(ratio, 1),
            "statement": (
                f"Cycles took {ratio:.1f} times the median tandoor wall time"
            ),
        },
        "notes": [
            "Wall time is the whole bake command, from process start to the last file written.",
            "Tandoor's first run is a warm-up and is excluded; the published value is the median of every timed run, with the range in tandoor.rangeWallSeconds.",
            "Cycles runs once because its bake takes minutes; no value is extrapolated.",
            "The machine is shared; the load gate readings are recorded in gate, and a failed gate makes the times a reading under load, not a bound.",
            "The working tree state at the run is recorded in inputs.tree; the demo scene and bake description hashes are the measured inputs.",
            "Cycles has no area light in glTF, so the bake script rebuilds every light from the description.",
            "The clamp pair is recorded in settings.clamp; both programs limit the channel sum to three times the scene value.",
            *cycles["notes"],
        ],
        "commands": commands,
    }
    args.output.write_text(
        json.dumps(measurements, indent="\t") + "\n", encoding="utf-8"
    )
    log = out / "tandoor-vs-cycles.commands.log"
    log.write_text(
        "\n".join(" ".join(part if " " not in part else f'"{part}"' for part in command) for command in commands)
        + "\n",
        encoding="utf-8",
    )
    print(f"wrote {args.output}")
    print(
        f"tandoor {tandoor['medianWallSeconds']:.3f} s, "
        f"Cycles {cycles['processWallSeconds']:.3f} s, "
        f"ratio {ratio:.1f}"
    )


if __name__ == "__main__":
    main()
