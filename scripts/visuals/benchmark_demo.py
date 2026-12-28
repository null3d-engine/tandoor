#!/usr/bin/env python3
"""Measure one public-fixture demo bake row under the quiet-machine gate.

Run it from the repository root on an idle Apple-silicon Mac:

    python3 scripts/visuals/benchmark_demo.py \\
        --description fixtures/demo/demo-room-4096.bake.json \\
        --samples 64

The script runs one warm-up bake and three timed bakes of the demo fixture. It
waits for the quiet gate before each bake, samples the ambient load while the
bake runs, and records the gate readings before, during and after every run. A
timed run whose ambient load rises above the gate is kept in the record, marked
excluded as load-affected, and another run replaces it.

The row records the exact command, the settings the manifest stamped, the
description and fixture hashes, the audit and footprint result, the trace,
manifest and wall seconds, and rays per second. The rows are written to
``scripts/visuals/benchmark_measurements.json`` in the ``tandoor.benchmark``
schema; with ``--update`` a row is added to an existing file that has the same
machine, build, commit, device and protocol.

The record's commit is the commit whose compiled tree produced the measured
binary: HEAD by default, or ``--source-commit`` when scripts or docs changed
after the code freeze. The working tree's HEAD is recorded separately as the
tooling commit.

A row that fails on the quiet gate writes the attempted runs' gate readings to
a small ``gate-failure-*.json`` file in the row's output folder.

Exit codes: 0 when the row is recorded; 75 when the quiet gate failed to give
the required timed runs (including every replacement being load-affected);
1 on a measurement or schema error.
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path
from typing import List, Optional, Sequence

import benchmark_common as common
from benchmark_common import (
    BENCHMARK_FORMAT,
    BENCHMARK_SCHEMA_VERSION,
    MeasureError,
    QuietGateExhausted,
    QuietGateLost,
    SchemaError,
    write_gate_failure,
    accepted_counts,
    expected_bake_settings,
    machine_info,
    git_state,
    build_info,
    resolve_commits,
    summarize_run_times,
    validate_measurements,
)
from quiet_gate import (
    DEFAULT_COOLDOWN_SECONDS,
    DEFAULT_POLL_SECONDS,
    DEFAULT_SETTLE_BUDGET_SECONDS,
    EXIT_QUIET_LOST,
    GateThresholds,
)

ROOT = common.ROOT
DEFAULT_SCENE = ROOT / "fixtures" / "demo" / "demo-room.glb"
DEFAULT_DESCRIPTION = ROOT / "fixtures" / "demo" / "demo-room.bake.json"
DEFAULT_TANDOOR = ROOT / "target" / "release" / "tandoor"
DEFAULT_OUT = ROOT / "out" / "visuals" / "benchmark-demo"
DEFAULT_OUTPUT = ROOT / common.BENCHMARK_RECORD
GENERATED_BY = "scripts/visuals/benchmark_demo.py"


def fail(message: str) -> None:
    print(f"benchmark_demo: {message}", file=sys.stderr)
    raise SystemExit(1)


def derive_row_id(description_data: dict, samples: int) -> str:
    """Name a row from the page's name, its side and the sample count."""
    pages = description_data.get("pages") or []
    if not pages:
        raise MeasureError("the bake description has no pages")
    page = pages[0]
    name = str(page.get("name") or "page")
    width = int(page.get("width") or 0)
    height = int(page.get("height") or 0)
    side = str(width) if width == height else f"{width}x{height}"
    return f"{name}-{side}-s{samples}"


def assemble_row(
    *,
    row_id: str,
    scene: str,
    scene_sha256: str,
    description: str,
    description_sha256: str,
    settings: dict,
    runs: List[dict],
) -> dict:
    """Build one row from the run records."""
    counts = accepted_counts(runs)
    medians, ranges = summarize_run_times(runs)
    timed_runs = sum(
        1 for run in runs if not run["warmup"] and not run["excluded"]
    )
    return {
        "id": row_id,
        "description": description,
        "descriptionSha256": description_sha256,
        "scene": scene,
        "sceneSha256": scene_sha256,
        "settings": settings,
        "counts": counts,
        "runs": runs,
        "timedRuns": timed_runs,
        "medians": medians,
        "ranges": ranges,
    }


def check_protocol_compatible(existing_protocol: dict, protocol: dict) -> None:
    """Refuse two protocols that differ beyond their notes."""
    left = dict(existing_protocol)
    right = dict(protocol)
    left.pop("notes", None)
    right.pop("notes", None)
    if left != right:
        raise MeasureError(
            "the existing measurements used a different protocol; "
            "write a new file"
        )


def merged_protocol(existing_protocol: dict, protocol: dict) -> dict:
    """Combine the protocol notes of two rows that share one protocol."""
    check_protocol_compatible(existing_protocol, protocol)
    notes = list(existing_protocol.get("notes", []))
    for note in protocol.get("notes", []):
        if note not in notes:
            notes.append(note)
    result = dict(protocol)
    result["notes"] = notes
    return result


def merge_benchmark_document(
    existing: Optional[dict],
    *,
    measurement: dict,
    protocol: dict,
    row: dict,
    generated_at: str,
    generated_by: str = GENERATED_BY,
) -> dict:
    """Create a new benchmark document or add one row to a matching one."""
    if existing is None:
        document = {
            "format": BENCHMARK_FORMAT,
            "schemaVersion": BENCHMARK_SCHEMA_VERSION,
            "generatedBy": generated_by,
            "generatedAt": generated_at,
            "measurement": measurement,
            "protocol": protocol,
            "rows": [row],
        }
    else:
        validate_measurements(existing, require_clean=False)
        if existing["measurement"] != measurement:
            raise MeasureError(
                "the existing measurements were recorded with a different "
                "machine, build, commit, tree or device; write a new file"
            )
        protocol = merged_protocol(existing["protocol"], protocol)
        rows = list(existing["rows"])
        for index, current in enumerate(rows):
            if current["id"] == row["id"]:
                rows[index] = row
                break
        else:
            rows.append(row)
        document = {
            "format": BENCHMARK_FORMAT,
            "schemaVersion": BENCHMARK_SCHEMA_VERSION,
            "generatedBy": generated_by,
            "generatedAt": generated_at,
            "measurement": measurement,
            "protocol": protocol,
            "rows": rows,
        }
    document["rows"].sort(
        key=lambda current: (
            current["settings"]["page"][0],
            current["settings"]["page"][1],
            current["settings"]["samples"],
            current["id"],
        )
    )
    validate_measurements(document, require_clean=False)
    return document


def self_test() -> None:
    """Prove row naming, setting resolution and document merging."""
    assert derive_row_id(
        {"pages": [{"name": "demo", "width": 2048, "height": 2048}]}, 64
    ) == "demo-2048-s64"
    assert derive_row_id(
        {"pages": [{"name": "room", "width": 1024, "height": 512}]}, 16
    ) == "room-1024x512-s16"

    import tempfile

    with tempfile.TemporaryDirectory() as temporary:
        description = Path(temporary) / "desc.bake.json"
        description.write_text(
            json.dumps(
                {
                    "pages": [{"name": "demo", "width": 2048, "height": 2048}],
                    "settings": {
                        "samples": 256,
                        "bounces": 10,
                        "diffuseBounces": 8,
                        "glossyBounces": 8,
                        "indirectClamp": 0.0,
                        "seed": 1,
                    },
                }
            ),
            encoding="utf-8",
        )
        stamped = expected_bake_settings(description, 64)
        assert stamped["samples"] == 64 and stamped["sampleOverride"] == 64
        stamped = expected_bake_settings(description, None)
        assert stamped["samples"] == 256 and stamped["sampleOverride"] is None
        assert stamped["specularTransport"] is True and stamped["denoise"] is False

        defaults_only = Path(temporary) / "defaults.bake.json"
        defaults_only.write_text(
            json.dumps(
                {
                    "pages": [{"name": "demo", "width": 256, "height": 256}],
                    "settings": {},
                }
            ),
            encoding="utf-8",
        )
        defaults = expected_bake_settings(defaults_only, None)
        assert defaults["samples"] == 1024
        assert defaults["bounces"] == 10
        assert defaults["diffuseBounces"] == 8
        assert defaults["glossyBounces"] == 0
        assert defaults["seed"] == 0
        assert defaults["indirectClamp"] == 0
        assert defaults["premultiplyAlpha"] is False

    sample = common.sample_benchmark_measurements()
    measurement = sample["measurement"]
    protocol = sample["protocol"]
    row_a = json.loads(json.dumps(sample["rows"][0]))
    row_c = json.loads(json.dumps(sample["rows"][1]))

    fresh = merge_benchmark_document(
        None,
        measurement=measurement,
        protocol=protocol,
        row=row_a,
        generated_at="2026-12-27T01:00:00Z",
    )
    assert [row["id"] for row in fresh["rows"]] == ["demo-2048-s64"]
    merged = merge_benchmark_document(
        fresh,
        measurement=measurement,
        protocol=protocol,
        row=row_c,
        generated_at="2026-12-27T02:00:00Z",
    )
    assert [row["id"] for row in merged["rows"]] == [
        "demo-2048-s64",
        "demo-4096-s64",
    ]
    noted_protocol = json.loads(json.dumps(protocol))
    noted_protocol["notes"] = ["Two timed runs by lead approval."]
    noted = merge_benchmark_document(
        fresh,
        measurement=measurement,
        protocol=noted_protocol,
        row=row_c,
        generated_at="2026-12-27T02:30:00Z",
    )
    assert noted["protocol"]["notes"] == ["Two timed runs by lead approval."]
    check_protocol_compatible(noted["protocol"], protocol)
    replaced = merge_benchmark_document(
        noted,
        measurement=measurement,
        protocol=protocol,
        row=row_c,
        generated_at="2026-12-27T03:00:00Z",
    )
    assert replaced["protocol"]["notes"] == ["Two timed runs by lead approval."]
    assert len(replaced["rows"]) == 2
    assert replaced["rows"][1]["id"] == "demo-4096-s64"
    validate_measurements(replaced)

    changed = json.loads(json.dumps(measurement))
    changed["commit"]["full"] = "0" * 40
    changed["commit"]["short"] = "0000000"
    try:
        merge_benchmark_document(
            merged,
            measurement=changed,
            protocol=protocol,
            row=row_c,
            generated_at="2026-12-27T03:00:00Z",
        )
    except MeasureError as error:
        assert "different machine" in str(error), error
    else:
        raise AssertionError("a mismatched header was merged")

    changed_protocol = json.loads(json.dumps(protocol))
    changed_protocol["cooldownSeconds"] = 5.0
    try:
        merge_benchmark_document(
            merged,
            measurement=measurement,
            protocol=changed_protocol,
            row=row_c,
            generated_at="2026-12-27T03:00:00Z",
        )
    except MeasureError as error:
        assert "different protocol" in str(error), error
    else:
        raise AssertionError("a mismatched protocol was merged")

    empty_runs = [run for run in row_a["runs"] if run["warmup"]]
    try:
        accepted_counts(empty_runs)
    except MeasureError:
        pass
    else:
        raise AssertionError("accepted counts without timed runs passed")

    self_test_binary()
    print("benchmark_demo self-test passed")


def self_test_binary() -> None:
    """Only a release binary reaches the runs."""
    import tempfile
    from unittest import mock

    class RunsStarted(Exception):
        pass

    def measure(binary: Path) -> int:
        binary.parent.mkdir(parents=True)
        binary.write_text("#!/bin/sh\necho tandoor 0.1.0\n", encoding="utf-8")
        binary.chmod(0o755)
        with mock.patch.object(
            common, "GatedBakeRunner", side_effect=RunsStarted
        ), mock.patch.object(sys, "stderr"):
            return main(["--tandoor", str(binary)])

    with tempfile.TemporaryDirectory() as temporary:
        for folder in ("elsewhere/release", "target/debug"):
            try:
                status = measure(Path(temporary) / folder / "tandoor")
            except RunsStarted:
                raise AssertionError(f"runs started with a {folder} binary") from None
            assert status == 1, status
        try:
            measure(Path(temporary) / "target" / "release" / "tandoor")
        except RunsStarted:
            pass
        else:
            raise AssertionError("a release binary was refused")


def run(args) -> int:
    scene = args.scene.resolve()
    description = args.description.resolve()
    binary = args.tandoor.resolve()
    output = args.output.resolve()

    if args.runs < 1:
        fail("--runs must be at least 1")
    if args.warmup < 0:
        fail("--warmup must be at least 0")
    if args.gate_retries < 0:
        fail("--gate-retries must be at least 0")
    for label, path in (
        ("scene", scene),
        ("description", description),
    ):
        if not path.is_file():
            fail(f"no {label} at {path}")

    description_data = json.loads(description.read_text(encoding="utf-8"))
    expected = expected_bake_settings(description, args.samples)
    row_id = args.row_id or derive_row_id(description_data, expected["samples"])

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

    current_state = git_state()
    try:
        source_commit, worktree_commit = resolve_commits(
            args.source_commit, current_state["commit"]["full"]
        )
    except MeasureError as error:
        fail(str(error))
    current_measurement = {
        "machine": machine_info(),
        "build": build_info(binary),
        "commit": {
            "full": source_commit,
            "short": source_commit[:7],
        },
        "tooling": {
            "commit": {
                "full": worktree_commit,
                "short": worktree_commit[:7],
            }
        },
        "tree": current_state["tree"],
    }

    existing = None
    if args.update and output.is_file():
        try:
            existing = json.loads(output.read_text(encoding="utf-8"))
            validate_measurements(existing, require_clean=False)
        except json.JSONDecodeError as error:
            fail(f"{output} is not valid JSON: {error}")
        except SchemaError as error:
            fail(f"{output} cannot be updated: {error}")
        try:
            check_protocol_compatible(existing["protocol"], protocol)
        except MeasureError as error:
            fail(str(error))
        for key, value in current_measurement.items():
            if existing["measurement"][key] != value:
                fail(
                    "the existing measurements were recorded with a different "
                    f"{key}; write a new file"
                )

    runner = common.GatedBakeRunner(
        binary=binary,
        scene=scene,
        description=description,
        run_root=args.out.resolve() / row_id,
        display_run_root=f"<out>/{row_id}",
        samples_override=args.samples,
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
            args.out.resolve() / row_id,
            generated_by=GENERATED_BY,
            row=row_id,
            runs=getattr(error, "attempted_runs", []),
            error=error,
            thresholds=thresholds,
        )
        print(
            f"benchmark_demo: gate failure record "
            f"{common.display_path(failure_path)}",
            file=sys.stderr,
        )
        raise
    summary = runner.last_summary
    if summary is None:
        raise MeasureError("no run finished")
    settings = dict(summary["settings"])
    row = assemble_row(
        row_id=row_id,
        scene=common.display_path(scene),
        scene_sha256=runner.scene_sha256,
        description=common.display_path(description),
        description_sha256=runner.description_sha256,
        settings=settings,
        runs=runs,
    )
    state = git_state()
    if state["commit"]["full"] != worktree_commit:
        raise MeasureError("the git HEAD changed while the benchmark ran")
    if state["tree"]["dirty"]:
        print(
            "benchmark_demo: warning: the working tree is dirty; the record "
            "is marked dirty and cannot be charted",
            file=sys.stderr,
        )
    measurement = dict(current_measurement)
    measurement["tree"] = state["tree"]
    measurement["device"] = runner.device
    measurement["traceMode"] = runner.trace_mode
    document = merge_benchmark_document(
        existing,
        measurement=measurement,
        protocol=protocol,
        row=row,
        generated_at=time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    )
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
    print(
        f"wrote {common.display_path(output)}: {row_id}, "
        f"median wall {row['medians']['wallSeconds']:.3f} s "
        f"({row['ranges']['wallSeconds'][0]:.3f}-"
        f"{row['ranges']['wallSeconds'][1]:.3f} s), "
        f"trace {row['medians']['traceSeconds']:.3f} s, "
        f"{row['medians']['raysPerSecond']:.1f} rays/s"
    )
    return 0


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scene", type=Path, default=DEFAULT_SCENE)
    parser.add_argument("--description", type=Path, default=DEFAULT_DESCRIPTION)
    parser.add_argument(
        "--samples",
        type=int,
        default=None,
        help="override the description's sample count",
    )
    parser.add_argument("--tandoor", type=Path, default=DEFAULT_TANDOOR)
    parser.add_argument("--row-id", default=None)
    parser.add_argument("--runs", type=int, default=3, help="timed runs")
    parser.add_argument("--warmup", type=int, default=1, help="warm-up runs")
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    parser.add_argument(
        "--update",
        action="store_true",
        help="add or replace this row in an existing matching measurements file",
    )
    parser.add_argument(
        "--cooldown",
        type=float,
        default=DEFAULT_COOLDOWN_SECONDS,
        help="seconds between runs",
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
        help="seconds allowed for one bake before it is stopped",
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
        print(f"benchmark_demo: {error}", file=sys.stderr)
        return EXIT_QUIET_LOST
    except (MeasureError, SchemaError) as error:
        print(f"benchmark_demo: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
