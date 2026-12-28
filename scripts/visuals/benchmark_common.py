#!/usr/bin/env python3
"""Shared measurement helpers and schema checks for the public benchmarks.

The public benchmark records hold only public-fixture measurements. Two
documents share one run shape:

* ``tandoor.benchmark`` (``benchmark_measurements.json``) holds single-tool
  rows for the chart and the performance page;
* ``tandoor.compare`` (``tandoor-vs-cycles.measurements.json``) holds the
  tandoor tandem run and the Blender Cycles run beside it.

Each run records the exact command, the wall, trace and manifest time, rays
per second, the audit and footprint result, the stamped settings and the quiet
gate readings before, during and after the run. A run whose ambient load rises
above the gate while it executes is kept in the record, marked excluded, and
another run takes its place.

The module also holds the shared gated-run executor that both recorders use,
and strict validators that reject malformed or inconsistent records. Run it
with ``--self-test`` to prove the validators against synthetic records and
rejected cases.
"""

from __future__ import annotations

import hashlib
import json
import math
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

from bake_cycles import cycles_settings, effective_settings
from quiet_gate import (
    AmbientMonitor,
    DEFAULT_COOLDOWN_SECONDS,
    DEFAULT_POLL_SECONDS,
    DEFAULT_SETTLE_BUDGET_SECONDS,
    GateThresholds,
    describe_gate,
    sample_reading,
    summarize_ambient,
    wait_for_quiet,
)

ROOT = Path(__file__).resolve().parents[2]

BENCHMARK_FORMAT = "tandoor.benchmark"
BENCHMARK_SCHEMA_VERSION = 1
COMPARE_FORMAT = "tandoor.compare"
COMPARE_TANDOOR_FORMAT = "tandoor.compare.tandoor"
COMPARE_SCHEMA_VERSION = 1

HEX64 = re.compile(r"^[0-9a-f]{64}$")
HEX40 = re.compile(r"^[0-9a-f]{40}$")
TRACE_LINE = re.compile(
    r"trace:\s+(\d+)\s+rays in\s+([0-9.]+)\s+s,\s+wall\s+([0-9.]+)\s+s"
)

# The files that the benchmark tools write, relative to the repository root.
BENCHMARK_RECORD = "scripts/visuals/benchmark_measurements.json"
COMPARE_RECORD = "scripts/visuals/tandoor-vs-cycles.measurements.json"
RECORD_FILES = (BENCHMARK_RECORD, COMPARE_RECORD)

# The bake settings that a record states beside the page.
SETTING_KEYS = (
    "samples",
    "bounces",
    "diffuseBounces",
    "glossyBounces",
    "specularTransport",
    "premultiplyAlpha",
    "indirectClamp",
    "seed",
    "gain",
    "denoise",
)
SETTINGS_BLOCK_KEYS = ("page", *SETTING_KEYS, "sampleOverride")
# Tandoor and Cycles both multiply the clamp by this to get the channel-sum limit.
CLAMP_L1_PER_SCENE_VALUE = 3.0

MEASURE_FIELDS = (
    ("traceSeconds", 3),
    ("manifestSeconds", 3),
    ("wallSeconds", 3),
    ("raysPerSecond", 1),
)
TIME_KEYS = [name for name, _ in MEASURE_FIELDS]
EXCLUDED_REASONS = {"warm-up", "load-affected"}


class MeasureError(RuntimeError):
    """A measurement run failed or produced an inconsistent record."""


class SchemaError(ValueError):
    """A measurement document is malformed or inconsistent."""


class QuietGateLost(MeasureError):
    """The quiet window closed before a run could start."""

    attempted_runs: List[dict] = []

    def __init__(self, reading: Dict[str, object], decision: Dict[str, object]):
        self.reading = reading
        self.decision = decision
        self.attempted_runs = []
        super().__init__(
            "quiet gate not met: " + describe_gate(reading, decision)
        )


class QuietGateExhausted(MeasureError):
    """Every replacement timed run was load-affected."""

    def __init__(self, runs: List[dict], message: str):
        self.runs = runs
        self.attempted_runs = runs
        super().__init__(message)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def display_path(path: Path, root: Path = ROOT) -> str:
    """Return a path relative to the repository root when inside it."""
    resolved = path.resolve()
    try:
        return str(resolved.relative_to(root.resolve()))
    except ValueError:
        return str(resolved)


def command_output(command: Sequence[str]) -> str:
    try:
        result = subprocess.run(
            list(command), capture_output=True, text=True, check=False
        )
    except FileNotFoundError:
        return ""
    return result.stdout.strip()


def machine_info() -> Dict[str, object]:
    """Read the static machine facts recorded beside a measurement."""
    name = command_output(["sysctl", "-n", "machdep.cpu.brand_string"])
    product = command_output(["sw_vers", "-productVersion"])
    os_name = f"macOS {product}" if product else platform.platform()
    memory = command_output(["sysctl", "-n", "hw.memsize"])
    return {
        "name": name or platform.processor() or "unknown",
        "os": os_name,
        "kernel": platform.release(),
        "architecture": platform.machine(),
        "logicalCpus": os.cpu_count() or 1,
        "memoryBytes": int(memory) if memory.isdigit() else 0,
    }


def git_state(root: Path = ROOT) -> Dict[str, object]:
    """Read the commit and working-tree state.

    The two record files are left out. The tools write them and measure nothing
    from them, so a written row must not make the next run's tree look changed.
    """
    commit = command_output(["git", "-C", str(root), "rev-parse", "HEAD"])
    if not commit:
        raise MeasureError(f"cannot read the git commit at {root}")
    status = command_output(
        [
            "git",
            "-C",
            str(root),
            "status",
            "--porcelain",
            "--",
            ":/",
            *(f":(top,exclude){name}" for name in RECORD_FILES),
        ]
    )
    dirty = bool(status)
    return {
        "commit": {
            "full": commit,
            "short": commit[:7],
        },
        "tree": {
            "state": "dirty" if dirty else "clean",
            "dirty": dirty,
        },
    }


COMPILED_TREE_PATHS = (
    "crates",
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    ".cargo",
)


def resolve_commits(
    source_ref: Optional[str], worktree_head: str, root: Path = ROOT
) -> Tuple[str, str]:
    """Resolve the binary's source commit and the tooling commit.

    The source commit is the commit whose compiled tree produced the measured
    binary. Without an explicit ref it is the working tree's HEAD. When the
    committed scripts or docs changed after the code freeze, the working tree
    is the tooling commit; the source commit differs only outside the compiled
    paths. A source commit whose compiled tree differs from the working tree is
    refused, because it cannot describe the measured binary.
    """
    if source_ref is None:
        return worktree_head, worktree_head
    source = command_output(
        ["git", "-C", str(root), "rev-parse", "--verify", f"{source_ref}^{{commit}}"]
    )
    if not source:
        raise MeasureError(f"cannot resolve the source commit {source_ref!r}")
    if source != worktree_head:
        result = subprocess.run(
            [
                "git",
                "-C",
                str(root),
                "diff",
                "--quiet",
                source,
                worktree_head,
                "--",
                *COMPILED_TREE_PATHS,
            ],
            check=False,
        )
        if result.returncode != 0:
            raise MeasureError(
                f"the compiled tree of {source_ref} differs from the working "
                "tree; it cannot be the measured binary's commit"
            )
    return source, worktree_head


def build_info(binary: Path) -> Dict[str, object]:
    """Read the identity of a release binary, and refuse any other build.

    A record describes the release build only, so the refusal comes before a run.
    """
    resolved = binary.resolve()
    if not resolved.is_file():
        raise MeasureError(f"no tandoor binary at {binary}")
    if f"{os.sep}target{os.sep}release{os.sep}" not in str(resolved):
        raise MeasureError(
            f"{binary} is not a release build; name one under target/release"
        )
    version = command_output([str(resolved), "--version"])
    if not version:
        raise MeasureError(f"cannot read the version of {binary}")
    return {
        "profile": "release",
        "version": version,
        "binary": display_path(resolved),
        "binarySha256": sha256_file(resolved),
    }


def parse_trace(stdout: str) -> Dict[str, object]:
    """Parse the bake's trace summary line."""
    match = TRACE_LINE.search(stdout)
    if match is None:
        raise MeasureError("the bake printed no trace line")
    return {
        "rays": int(match.group(1)),
        "traceSeconds": float(match.group(2)),
        "reportedWallSeconds": float(match.group(3)),
    }


def expected_bake_settings(
    description_path: Path, sample_override: Optional[int]
) -> Dict[str, object]:
    """Read the settings a bake of this description must stamp."""
    description = json.loads(description_path.read_text(encoding="utf-8"))
    pages = description.get("pages")
    if not isinstance(pages, list) or not pages:
        raise MeasureError("the bake description has no pages")
    page = pages[0]
    for key in ("width", "height"):
        if not isinstance(page.get(key), int) or page[key] <= 0:
            raise MeasureError(f"the bake description page has no valid {key}")
    settings = effective_settings(description, {"samples": sample_override})
    resolved = {
        "page": [page["width"], page["height"]],
        **{key: settings[key] for key in SETTING_KEYS},
        "sampleOverride": sample_override,
    }
    if not isinstance(resolved["samples"], int) or resolved["samples"] <= 0:
        raise MeasureError("the sample count must be a positive integer")
    return resolved


def _close(left: float, right: float, tolerance: float = 1e-6) -> bool:
    return abs(float(left) - float(right)) <= tolerance * max(
        1.0, abs(float(left)), abs(float(right))
    )


def _audit_charts(audit: dict, shipped_size: int) -> int:
    sizes = audit.get("sizes")
    if not isinstance(sizes, list) or not sizes:
        raise MeasureError("the manifest audit has no sampled sizes")
    for entry in sizes:
        if isinstance(entry, dict) and entry.get("size") == shipped_size:
            return int(entry["charts"])
    first = sizes[0]
    if not isinstance(first, dict) or "charts" not in first:
        raise MeasureError("the manifest audit has no chart count")
    return int(first["charts"])


def bake_manifest(run_dir: Path) -> Path:
    """The one manifest that a bake of one page wrote, named after the page."""
    found = sorted(run_dir.glob("*.manifest.json"))
    if len(found) != 1:
        raise MeasureError(
            f"{run_dir.name} holds {len(found)} manifests, not one"
        )
    return found[0]


def manifest_summary(
    manifest: dict,
    expected: Dict[str, object],
    scene_sha256: str,
    description_sha256: str,
) -> Dict[str, object]:
    """Validate a bake manifest against the expected input and settings."""
    if manifest.get("format") != "tandoor.manifest":
        raise MeasureError("the bake wrote a manifest with another format")
    inputs = manifest.get("inputs") or {}
    if inputs.get("scene") != scene_sha256:
        raise MeasureError(
            "the manifest names a different scene: "
            f"{inputs.get('scene')} rather than {scene_sha256}"
        )
    if inputs.get("bake") != description_sha256:
        raise MeasureError(
            "the manifest names a different bake description: "
            f"{inputs.get('bake')} rather than {description_sha256}"
        )

    adapter = manifest.get("adapter")
    if not isinstance(adapter, dict):
        raise MeasureError("the manifest has no adapter record")
    device = {}
    for key in ("name", "backend", "driver", "driverInfo", "deviceType"):
        value = adapter.get(key)
        if not isinstance(value, str):
            raise MeasureError(f"the manifest adapter has no string {key}")
        device[key] = value
    if not device["name"] or not device["backend"]:
        raise MeasureError("the manifest adapter has no device name or backend")

    trace = manifest.get("trace")
    if not isinstance(trace, dict):
        raise MeasureError("the manifest has no trace record")
    trace_mode = trace.get("mode")
    if trace_mode not in ("hardware", "software"):
        raise MeasureError(f"the manifest trace mode is {trace_mode!r}")

    stamped = manifest.get("settings") or {}
    page = manifest.get("page") or {}
    if page.get("width") != expected["page"][0] or page.get("height") != expected["page"][1]:
        raise MeasureError(
            "the manifest page size does not match the description: "
            f"{page.get('width')} x {page.get('height')}"
        )
    if trace.get("samples") != expected["samples"]:
        raise MeasureError(
            f"the trace ran {trace.get('samples')} samples, not {expected['samples']}"
        )
    if trace.get("diffuseBounces") != expected["diffuseBounces"]:
        raise MeasureError(
            "the trace ran "
            f"{trace.get('diffuseBounces')} diffuse bounces, "
            f"not {expected['diffuseBounces']}"
        )
    if stamped.get("mode") != trace_mode:
        raise MeasureError("the manifest settings mode does not match the trace mode")
    for key in (
        "samples",
        "diffuseBounces",
        "glossyBounces",
        "seed",
    ):
        if stamped.get(key) != expected[key]:
            raise MeasureError(
                f"the manifest stamped {key}={stamped.get(key)!r}, "
                f"not {expected[key]!r}"
            )
    if stamped.get("specularTransport") is not expected["specularTransport"]:
        raise MeasureError("the manifest stamped a different specularTransport")
    if stamped.get("premultiplyAlpha") is not expected["premultiplyAlpha"]:
        raise MeasureError("the manifest stamped a different premultiplyAlpha")
    if stamped.get("denoise") is not expected["denoise"]:
        raise MeasureError("the manifest stamped a different denoise")
    for key in ("indirectClamp", "gain"):
        value = stamped.get(key)
        if not isinstance(value, (int, float)) or not _close(
            value, expected[key]
        ):
            raise MeasureError(
                f"the manifest stamped {key}={value!r}, not {expected[key]!r}"
            )

    audit = manifest.get("audit")
    if not isinstance(audit, dict):
        raise MeasureError("the manifest has no audit record")
    shipped_size = int(audit.get("shippedSize", 0))
    audit_ok = (
        audit.get("chartOverlaps") == 0
        and audit.get("zeroAreaTriangles") == 0
        and audit.get("textureUvSetConflicts") == 0
        and audit.get("marginConflicts") == 0
    )
    for entry in audit.get("sizes") or []:
        if not isinstance(entry, dict):
            continue
        if (
            entry.get("chartOverlaps", 0) != 0
            or entry.get("marginConflicts", 0) != 0
        ):
            audit_ok = False
    if not audit_ok:
        raise MeasureError("the bake's audit reported a conflict")
    charts = _audit_charts(audit, shipped_size)

    footprint = manifest.get("footprint") or {}
    footprint_status = footprint.get("status")
    if footprint_status != "passed":
        raise MeasureError(
            f"the footprint check ended with status {footprint_status!r}"
        )

    texels = manifest.get("texels") or {}
    valid_texels = texels.get("validTexels")
    if not isinstance(valid_texels, int) or valid_texels <= 0:
        raise MeasureError("the manifest has no valid texel count")

    timings = manifest.get("timings")
    if not isinstance(timings, dict) or not timings:
        raise MeasureError("the manifest has no timings")
    cleaned_timings: Dict[str, float] = {}
    for key, value in timings.items():
        if not isinstance(value, (int, float)) or isinstance(value, bool):
            raise MeasureError(f"the manifest timing {key} is not a number")
        if value < 0:
            raise MeasureError(f"the manifest timing {key} is negative")
        cleaned_timings[str(key)] = float(value)

    # The manifest stamps the traced diffuse depth and the other settings; the
    # total bounce limit is the resolved description value, identified by the
    # bake description hash.
    stamped_settings = {
        "page": [page["width"], page["height"]],
        "samples": stamped["samples"],
        "bounces": expected["bounces"],
        "diffuseBounces": stamped["diffuseBounces"],
        "glossyBounces": stamped["glossyBounces"],
        "specularTransport": stamped["specularTransport"],
        "premultiplyAlpha": stamped["premultiplyAlpha"],
        "indirectClamp": float(stamped["indirectClamp"]),
        "seed": stamped["seed"],
        "gain": float(stamped["gain"]),
        "denoise": stamped["denoise"],
        "sampleOverride": expected.get("sampleOverride"),
    }

    radiance_file = None
    for output in manifest.get("outputs") or []:
        if isinstance(output, dict) and output.get("kind") == "radiance":
            radiance_file = output.get("file")
            break
    if not radiance_file:
        radiance_file = f"{page.get('name', 'page')}.exr"

    return {
        "device": device,
        "traceMode": trace_mode,
        "settings": stamped_settings,
        "timings": cleaned_timings,
        "manifestSeconds": sum(cleaned_timings.values()),
        "validTexels": valid_texels,
        "charts": charts,
        "radianceFile": radiance_file,
        "audit": {
            "chartOverlaps": audit.get("chartOverlaps"),
            "zeroAreaTriangles": audit.get("zeroAreaTriangles"),
            "textureUvSetConflicts": audit.get("textureUvSetConflicts"),
            "marginConflicts": audit.get("marginConflicts"),
        },
        "footprint": footprint_status,
    }


def reading_record(reading: Dict[str, object]) -> Dict[str, object]:
    """Copy a gate reading into its recorded shape."""
    record: Dict[str, object] = {
        "at": reading["at"],
        "load1": reading["load1"],
        "load5": reading["load5"],
        "load15": reading["load15"],
        "gpuUtil": reading.get("gpuUtil"),
        "heavy": list(reading.get("heavy") or []),
        "systemBusy": list(reading.get("systemBusy") or []),
    }
    if reading.get("scanError"):
        record["scanError"] = reading["scanError"]
    return record


def build_gate_record(
    before_reading: Dict[str, object],
    before_decision: Dict[str, object],
    during: Dict[str, object],
    after_reading: Dict[str, object],
) -> Dict[str, object]:
    """Combine the before, during and after readings into one gate record."""
    during_record: Dict[str, object] = {
        "sampleCount": during["sampleCount"],
        "load1Max": during["load1Max"],
        "gpuUtilMax": during.get("gpuUtilMax"),
        "heavy": list(during.get("heavy") or []),
        "systemBusy": list(during.get("systemBusy") or []),
    }
    if during.get("scanError"):
        during_record["scanError"] = during["scanError"]
    load_affected = bool(during.get("loadAffected"))
    passed = (
        bool(before_decision.get("passed"))
        and not load_affected
    )
    return {
        "before": reading_record(before_reading),
        "during": during_record,
        "after": reading_record(after_reading),
        "ambientLoadOk": bool(before_decision.get("loadOk")),
        "ambientGpuOk": bool(before_decision.get("gpuOk")),
        "heavyOk": bool(before_decision.get("heavyOk")),
        "loadAffected": load_affected,
        "passed": passed,
    }


def gate_failure_record(
    *,
    generated_by: str,
    row: str,
    runs: Sequence[Dict[str, object]],
    error: Exception,
    thresholds: GateThresholds,
) -> Dict[str, object]:
    """Build a small record of the gate readings that stopped an attempt."""
    attempted = []
    for run in runs:
        gate = run.get("gate") or {}
        during = gate.get("during") or {}
        before = gate.get("before") or {}
        after = gate.get("after") or {}
        attempted.append(
            {
                "index": run.get("index"),
                "warmup": run.get("warmup"),
                "excludedReason": run.get("excludedReason"),
                "load1Max": during.get("load1Max"),
                "heavy": list(during.get("heavy") or []),
                "systemBusy": list(during.get("systemBusy") or []),
                "beforeLoad1": before.get("load1"),
                "beforeGpuUtil": before.get("gpuUtil"),
                "afterLoad1": after.get("load1"),
                "loadAffected": gate.get("loadAffected"),
                "passed": gate.get("passed"),
            }
        )
    return {
        "format": "tandoor.gateFailure",
        "schemaVersion": 0,
        "generatedBy": generated_by,
        "generatedAt": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "row": row,
        "reason": str(error),
        "thresholds": thresholds.as_dict(),
        "attemptedRuns": attempted,
    }


def write_gate_failure(
    folder: Path,
    *,
    generated_by: str,
    row: str,
    runs: Sequence[Dict[str, object]],
    error: Exception,
    thresholds: GateThresholds,
) -> Path:
    """Write the gate failure under the row's output folder."""
    folder.mkdir(parents=True, exist_ok=True)
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    path = folder / f"gate-failure-{stamp}.json"
    counter = 1
    while path.exists():
        path = folder / f"gate-failure-{stamp}-{counter}.json"
        counter += 1
    record = gate_failure_record(
        generated_by=generated_by,
        row=row,
        runs=runs,
        error=error,
        thresholds=thresholds,
    )
    path.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    return path


class GatedBakeRunner:
    """Run one gated tandoor bake at a time and record its result."""

    def __init__(
        self,
        *,
        binary: Path,
        scene: Path,
        description: Path,
        run_root: Path,
        display_run_root: str,
        samples_override: Optional[int],
        expected_settings: Dict[str, object],
        thresholds: GateThresholds,
        cooldown_seconds: float = DEFAULT_COOLDOWN_SECONDS,
        initial_cooldown_seconds: float = DEFAULT_COOLDOWN_SECONDS,
        settle_budget_seconds: float = DEFAULT_SETTLE_BUDGET_SECONDS,
        poll_seconds: float = DEFAULT_POLL_SECONDS,
        timeout_seconds: float = 1800.0,
        log=None,
    ) -> None:
        self.binary = binary.resolve()
        self.scene = scene.resolve()
        self.description = description.resolve()
        self.run_root = run_root.resolve()
        self.display_run_root = display_run_root
        self.samples_override = samples_override
        self.expected_settings = expected_settings
        self.thresholds = thresholds
        self.cooldown_seconds = float(cooldown_seconds)
        self.initial_cooldown_seconds = float(initial_cooldown_seconds)
        self.settle_budget_seconds = float(settle_budget_seconds)
        self.poll_seconds = float(poll_seconds)
        self.timeout_seconds = float(timeout_seconds)
        self.log = log or (lambda message: print(message, flush=True))
        self.scene_sha256 = sha256_file(self.scene)
        self.description_sha256 = sha256_file(self.description)
        self.last_run_end: Optional[float] = None
        self.last_summary: Optional[Dict[str, object]] = None
        self.last_radiance_file: Optional[str] = None
        self.radiance_files: Dict[int, str] = {}
        self.device: Optional[Dict[str, object]] = None
        self.trace_mode: Optional[str] = None

    def _next_cooldown(self) -> float:
        if self.last_run_end is None:
            return self.initial_cooldown_seconds
        elapsed = time.time() - self.last_run_end
        return max(0.0, self.cooldown_seconds - elapsed)

    def _display_command(self, run_dir: Path) -> List[str]:
        command = [
            display_path(self.binary),
            "bake",
            display_path(self.scene),
            display_path(self.description),
            "--out",
            f"{self.display_run_root}/{run_dir.name}",
            "--force",
        ]
        if self.samples_override is not None:
            command.extend(["--samples", str(self.samples_override)])
        return command

    def next_run(self, index: int, warmup: bool) -> Dict[str, object]:
        """Wait for the quiet gate, run one bake and return its record."""
        cooldown = self._next_cooldown()
        reading, decision = wait_for_quiet(
            self.thresholds,
            cooldown_seconds=cooldown,
            settle_budget_seconds=self.settle_budget_seconds,
            poll_seconds=self.poll_seconds,
            log=self.log,
        )
        if not decision["passed"]:
            raise QuietGateLost(reading, decision)

        run_dir = self.run_root / f"run-{index}"
        if run_dir.exists():
            shutil.rmtree(run_dir)
        run_dir.mkdir(parents=True)
        bake_log = run_dir / "bake.log"
        command = [
            str(self.binary),
            "bake",
            str(self.scene),
            str(self.description),
            "--out",
            str(run_dir),
            "--force",
        ]
        if self.samples_override is not None:
            command.extend(["--samples", str(self.samples_override)])
        display_command = self._display_command(run_dir)

        self.log(
            f"run {index} ({'warm-up' if warmup else 'timed'}): "
            f"{' '.join(display_command)}"
        )
        timed_out = False
        with open(bake_log, "w", encoding="utf-8") as log_handle:
            started = time.monotonic()
            process = subprocess.Popen(
                command,
                cwd=str(ROOT),
                stdout=log_handle,
                stderr=subprocess.STDOUT,
            )
            monitor = AmbientMonitor(
                self.thresholds, exclude_pids=(process.pid,)
            ).start()
            while process.poll() is None:
                if time.monotonic() - started > self.timeout_seconds:
                    timed_out = True
                    self.log(
                        f"run {index}: timeout after {self.timeout_seconds:g} s; "
                        "stopping the bake"
                    )
                    process.terminate()
                    time.sleep(3)
                    if process.poll() is None:
                        process.kill()
                    break
                time.sleep(0.1)
            returncode = process.wait()
            finished = time.monotonic()
            during = monitor.stop()
        self.last_run_end = time.time()
        wall_seconds = finished - started
        after_reading = sample_reading()
        gate = build_gate_record(reading, decision, during, after_reading)

        if timed_out:
            raise MeasureError(f"run {index} timed out after {self.timeout_seconds:g} s")
        if returncode != 0:
            tail = "\n".join(
                bake_log.read_text(encoding="utf-8", errors="replace").splitlines()[-20:]
            )
            raise MeasureError(
                f"run {index} exited {returncode}:\n{tail}"
            )

        stdout = bake_log.read_text(encoding="utf-8", errors="replace")
        trace = parse_trace(stdout)
        manifest_path = bake_manifest(run_dir)
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        summary = manifest_summary(
            manifest,
            self.expected_settings,
            self.scene_sha256,
            self.description_sha256,
        )
        manifest_trace = summary["timings"].get("trace")
        if manifest_trace is None or abs(
            float(manifest_trace) - float(trace["traceSeconds"])
        ) > 0.002:
            raise MeasureError(
                f"run {index}: the trace line says {trace['traceSeconds']} s "
                f"and the manifest says {manifest_trace}"
            )
        if self.device is None:
            self.device = summary["device"]
        elif self.device != summary["device"]:
            raise MeasureError(
                f"run {index}: the adapter changed between runs"
            )
        if self.trace_mode is None:
            self.trace_mode = summary["traceMode"]
        elif self.trace_mode != summary["traceMode"]:
            raise MeasureError(
                f"run {index}: the trace mode changed between runs"
            )
        self.last_summary = summary
        self.last_radiance_file = summary["radianceFile"]
        self.radiance_files[index] = summary["radianceFile"]

        trace_seconds = round(float(trace["traceSeconds"]), 3)
        rays = int(trace["rays"])
        ray_rate = round(rays / trace_seconds, 1)
        record: Dict[str, object] = {
            "index": index,
            "warmup": warmup,
            "excluded": warmup,
            "excludedReason": "warm-up" if warmup else None,
            "command": display_command,
            "wallSeconds": round(wall_seconds, 3),
            "traceSeconds": trace_seconds,
            "manifestSeconds": round(float(summary["manifestSeconds"]), 3),
            "raysPerSecond": ray_rate,
            "rays": rays,
            "validTexels": int(summary["validTexels"]),
            "charts": int(summary["charts"]),
            "audit": True,
            "footprint": summary["footprint"],
            "manifestTimings": {
                key: round(float(value), 3)
                for key, value in summary["timings"].items()
            },
            "gate": gate,
        }
        if not warmup and not gate["passed"]:
            record["excluded"] = True
            record["excludedReason"] = "load-affected"
        self.log(
            f"run {index} done: wall {record['wallSeconds']} s, "
            f"trace {record['traceSeconds']} s, "
            f"{record['raysPerSecond']:.1f} rays/s, "
            f"gate {'passed' if gate['passed'] else 'failed'}"
            + ("" if not record["excluded"] or warmup else " (load-affected)")
        )
        raw = dict(record)
        raw["artifacts"] = {
            "bakeLog": "bake.log",
            "manifest": manifest_path.name,
            "radiance": summary["radianceFile"],
        }
        raw["device"] = summary["device"]
        raw["stampedSettings"] = summary["settings"]
        (run_dir / "run.json").write_text(
            json.dumps(raw, indent=2) + "\n", encoding="utf-8"
        )
        return record


def run_tandoor_batch(
    runner: GatedBakeRunner,
    *,
    warmup_runs: int,
    timed_runs: int,
    gate_retries: int,
    log=None,
) -> List[Dict[str, object]]:
    """Run the warm-ups and timed runs, replacing load-affected timed runs."""
    log_fn = log or (lambda message: None)
    runs: List[Dict[str, object]] = []
    index = 0
    for _ in range(warmup_runs):
        try:
            runs.append(runner.next_run(index, warmup=True))
        except QuietGateLost as error:
            error.attempted_runs = list(runs)
            raise
        index += 1
    accepted = 0
    retries = gate_retries
    while accepted < timed_runs:
        try:
            record = runner.next_run(index, warmup=False)
        except QuietGateLost as error:
            error.attempted_runs = list(runs)
            raise
        index += 1
        runs.append(record)
        if not record["excluded"]:
            accepted += 1
        else:
            log_fn(f"run {record['index']} was load-affected and is excluded")
            if retries <= 0:
                break
            retries -= 1
    if accepted < timed_runs:
        raise QuietGateExhausted(
            runs,
            f"only {accepted} of {timed_runs} timed runs passed the quiet gate; "
            "the machine was not quiet enough for a public measurement",
        )
    return runs


def summarize_run_times(runs: Sequence[Dict[str, object]]) -> Tuple[dict, dict]:
    """Compute the median and range of the accepted timed runs."""
    accepted = [
        run
        for run in runs
        if not run["warmup"] and not run["excluded"]
    ]
    if not accepted:
        raise MeasureError("there are no accepted timed runs")
    medians: Dict[str, float] = {}
    ranges: Dict[str, List[float]] = {}
    for field, digits in MEASURE_FIELDS:
        values = [float(run[field]) for run in accepted]
        medians[field] = round(statistics.median(values), digits)
        ranges[field] = [round(min(values), digits), round(max(values), digits)]
    return medians, ranges


def accepted_counts(runs: Sequence[Dict[str, object]]) -> Dict[str, int]:
    """Return the stable counts every run must share."""
    accepted = [
        run for run in runs if not run["warmup"] and not run["excluded"]
    ]
    if not accepted:
        raise MeasureError("there are no accepted timed runs")
    first = accepted[0]
    return {
        "validTexels": int(first["validTexels"]),
        "charts": int(first["charts"]),
        "rays": int(first["rays"]),
    }


def _schema_fail(message: str) -> None:
    raise SchemaError(message)


def _is_number(value) -> bool:
    return (
        isinstance(value, (int, float))
        and not isinstance(value, bool)
        and math.isfinite(float(value))
    )


def _is_int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _expect_object(value, where: str) -> dict:
    if not isinstance(value, dict):
        _schema_fail(f"{where} must be an object")
    return value


def _expect_keys(
    value,
    where: str,
    required: Sequence[str],
    optional: Sequence[str] = (),
) -> dict:
    obj = _expect_object(value, where)
    for key in required:
        if key not in obj:
            _schema_fail(f"{where} is missing {key}")
    allowed = set(required) | set(optional)
    for key in obj:
        if key not in allowed:
            _schema_fail(f"{where} has unknown key {key}")
    return obj


def _expect_nonempty_string(value, where: str) -> str:
    if not isinstance(value, str) or not value.strip():
        _schema_fail(f"{where} must be a non-empty string")
    return value


def _expect_sha(value, where: str, pattern: re.Pattern) -> str:
    if not isinstance(value, str) or not pattern.match(value):
        _schema_fail(f"{where} must be a lowercase hexadecimal hash")
    return value


def _expect_positive_int(value, where: str) -> int:
    if not _is_int(value) or value <= 0:
        _schema_fail(f"{where} must be a positive integer")
    return value


def _expect_nonnegative_number(value, where: str) -> float:
    if not _is_number(value) or value < 0:
        _schema_fail(f"{where} must be a non-negative number")
    return float(value)


def _validate_process_list(entries, where: str) -> None:
    if not isinstance(entries, list):
        _schema_fail(f"{where} must be a list")
    for index, entry in enumerate(entries):
        spot = f"{where}[{index}]"
        obj = _expect_keys(entry, spot, ("name", "cpu"))
        _expect_nonempty_string(obj["name"], f"{spot}.name")
        _expect_nonnegative_number(obj["cpu"], f"{spot}.cpu")


def _validate_reading(reading, where: str) -> dict:
    obj = _expect_keys(
        reading,
        where,
        ("at", "load1", "load5", "load15", "gpuUtil", "heavy", "systemBusy"),
        optional=("scanError",),
    )
    _expect_nonempty_string(obj["at"], f"{where}.at")
    for key in ("load1", "load5", "load15"):
        _expect_nonnegative_number(obj[key], f"{where}.{key}")
    gpu = obj["gpuUtil"]
    if gpu is not None and (not _is_int(gpu) or gpu < 0):
        _schema_fail(f"{where}.gpuUtil must be a non-negative integer or null")
    _validate_process_list(obj["heavy"], f"{where}.heavy")
    _validate_process_list(obj["systemBusy"], f"{where}.systemBusy")
    if "scanError" in obj and obj["scanError"] is not None:
        _expect_nonempty_string(obj["scanError"], f"{where}.scanError")
    return obj


def _validate_during(during, where: str) -> dict:
    obj = _expect_keys(
        during,
        where,
        (
            "sampleCount",
            "load1Max",
            "gpuUtilMax",
            "heavy",
            "systemBusy",
        ),
        optional=("scanError",),
    )
    if not _is_int(obj["sampleCount"]) or obj["sampleCount"] < 1:
        _schema_fail(f"{where}.sampleCount must be a positive integer")
    _expect_nonnegative_number(obj["load1Max"], f"{where}.load1Max")
    gpu = obj["gpuUtilMax"]
    if gpu is not None and (not _is_int(gpu) or gpu < 0):
        _schema_fail(f"{where}.gpuUtilMax must be a non-negative integer or null")
    _validate_process_list(obj["heavy"], f"{where}.heavy")
    _validate_process_list(obj["systemBusy"], f"{where}.systemBusy")
    if "scanError" in obj and obj["scanError"] is not None:
        _expect_nonempty_string(obj["scanError"], f"{where}.scanError")
    return obj


def _validate_gate(gate, thresholds: GateThresholds, where: str) -> dict:
    obj = _expect_keys(
        gate,
        where,
        (
            "before",
            "during",
            "after",
            "ambientLoadOk",
            "ambientGpuOk",
            "heavyOk",
            "loadAffected",
            "passed",
        ),
    )
    before = _validate_reading(obj["before"], f"{where}.before")
    during = _validate_during(obj["during"], f"{where}.during")
    _validate_reading(obj["after"], f"{where}.after")
    for key in (
        "ambientLoadOk",
        "ambientGpuOk",
        "heavyOk",
        "loadAffected",
        "passed",
    ):
        if not isinstance(obj[key], bool):
            _schema_fail(f"{where}.{key} must be a boolean")

    load_ok = float(before["load1"]) <= thresholds.max_load1
    gpu = before["gpuUtil"]
    gpu_ok = gpu is not None and int(gpu) <= thresholds.max_gpu_util
    heavy_ok = not before["heavy"] and not before.get("scanError")
    load_affected = (
        float(during["load1Max"]) > thresholds.max_load1
        or bool(during["heavy"])
        or bool(during.get("scanError"))
    )
    passed = load_ok and gpu_ok and heavy_ok and not load_affected
    expected = {
        "ambientLoadOk": load_ok,
        "ambientGpuOk": gpu_ok,
        "heavyOk": heavy_ok,
        "loadAffected": load_affected,
        "passed": passed,
    }
    for key, want in expected.items():
        if obj[key] is not want:
            _schema_fail(
                f"{where}.{key} is {obj[key]}, but the readings imply {want}"
            )
    return obj


def _validate_page(page, where: str) -> List[int]:
    if (
        not isinstance(page, list)
        or len(page) != 2
        or not all(_is_int(side) and side > 0 for side in page)
    ):
        _schema_fail(f"{where} must be two positive integers")
    return page


def _validate_settings(settings, where: str) -> dict:
    obj = _expect_keys(
        settings,
        where,
        SETTINGS_BLOCK_KEYS,
    )
    _validate_page(obj["page"], f"{where}.page")
    for key in (
        "samples",
        "bounces",
        "diffuseBounces",
        "glossyBounces",
        "seed",
    ):
        if not _is_int(obj[key]) or obj[key] < 0:
            _schema_fail(f"{where}.{key} must be a non-negative integer")
    if obj["samples"] <= 0:
        _schema_fail(f"{where}.samples must be positive")
    if obj["bounces"] <= 0:
        _schema_fail(f"{where}.bounces must be positive")
    if obj["diffuseBounces"] > obj["bounces"]:
        _schema_fail(f"{where}.diffuseBounces is above bounces")
    if obj["glossyBounces"] > obj["bounces"]:
        _schema_fail(f"{where}.glossyBounces is above bounces")
    for key in ("specularTransport", "premultiplyAlpha"):
        if not isinstance(obj[key], bool):
            _schema_fail(f"{where}.{key} must be a boolean")
    _expect_nonnegative_number(obj["indirectClamp"], f"{where}.indirectClamp")
    _expect_nonnegative_number(obj["gain"], f"{where}.gain")
    if not isinstance(obj["denoise"], bool):
        _schema_fail(f"{where}.denoise must be a boolean")
    override = obj["sampleOverride"]
    if override is not None:
        _expect_positive_int(override, f"{where}.sampleOverride")
        if override != obj["samples"]:
            _schema_fail(
                f"{where}.sampleOverride does not match the stamped samples"
            )
    return obj


def _validate_protocol(protocol, where: str) -> GateThresholds:
    obj = _expect_keys(
        protocol,
        where,
        (
            "warmupRuns",
            "cooldownSeconds",
            "initialCooldownSeconds",
            "gate",
            "notes",
        ),
    )
    if not _is_int(obj["warmupRuns"]) or obj["warmupRuns"] < 0:
        _schema_fail(f"{where}.warmupRuns must be a non-negative integer")
    notes = obj["notes"]
    if not isinstance(notes, list) or not all(
        isinstance(note, str) and note.strip() for note in notes
    ):
        _schema_fail(f"{where}.notes must be a list of non-empty strings")
    _expect_nonnegative_number(obj["cooldownSeconds"], f"{where}.cooldownSeconds")
    _expect_nonnegative_number(
        obj["initialCooldownSeconds"], f"{where}.initialCooldownSeconds"
    )
    gate = _expect_keys(
        obj["gate"],
        f"{where}.gate",
        ("maxLoad1", "maxAmbientGpuUtil", "rule"),
    )
    max_load = _expect_nonnegative_number(
        gate["maxLoad1"], f"{where}.gate.maxLoad1"
    )
    if max_load <= 0:
        _schema_fail(f"{where}.gate.maxLoad1 must be positive")
    max_gpu = gate["maxAmbientGpuUtil"]
    if not _is_int(max_gpu) or max_gpu < 0:
        _schema_fail(f"{where}.gate.maxAmbientGpuUtil must be a non-negative integer")
    _expect_nonempty_string(gate["rule"], f"{where}.gate.rule")
    return GateThresholds(max_load1=max_load, max_gpu_util=max_gpu)


def _validate_machine(machine, where: str) -> dict:
    obj = _expect_keys(
        machine,
        where,
        (
            "name",
            "os",
            "kernel",
            "architecture",
            "logicalCpus",
            "memoryBytes",
        ),
    )
    for key in ("name", "os", "kernel", "architecture"):
        _expect_nonempty_string(obj[key], f"{where}.{key}")
    _expect_positive_int(obj["logicalCpus"], f"{where}.logicalCpus")
    _expect_positive_int(obj["memoryBytes"], f"{where}.memoryBytes")
    return obj


def _validate_build(build, where: str) -> dict:
    obj = _expect_keys(
        build, where, ("profile", "version", "binary", "binarySha256")
    )
    if obj["profile"] != "release":
        _schema_fail(f"{where}.profile must be release")
    _expect_nonempty_string(obj["version"], f"{where}.version")
    _expect_nonempty_string(obj["binary"], f"{where}.binary")
    _expect_sha(obj["binarySha256"], f"{where}.binarySha256", HEX64)
    return obj


def _validate_commit(commit, where: str) -> dict:
    obj = _expect_keys(commit, where, ("full", "short"))
    _expect_sha(obj["full"], f"{where}.full", HEX40)
    _expect_nonempty_string(obj["short"], f"{where}.short")
    if not obj["full"].startswith(obj["short"]):
        _schema_fail(f"{where}.short is not the start of the full commit")
    return obj


def _validate_tooling(tooling, where: str) -> dict:
    obj = _expect_keys(tooling, where, ("commit",))
    _validate_commit(obj["commit"], f"{where}.commit")
    return obj


def _validate_tree(tree, where: str, require_clean: bool) -> dict:
    obj = _expect_keys(tree, where, ("state", "dirty"))
    if obj["state"] not in ("clean", "dirty"):
        _schema_fail(f"{where}.state must be clean or dirty")
    if not isinstance(obj["dirty"], bool):
        _schema_fail(f"{where}.dirty must be a boolean")
    if (obj["state"] == "dirty") is not obj["dirty"]:
        _schema_fail(f"{where}.state does not match dirty")
    if require_clean and obj["dirty"]:
        _schema_fail(
            "the measurement was taken on a dirty tree; commit the code and "
            "measure again"
        )
    return obj


def _validate_device(device, where: str) -> dict:
    obj = _expect_keys(
        device, where, ("name", "backend", "driver", "driverInfo", "deviceType")
    )
    for key in ("name", "backend", "driver", "driverInfo", "deviceType"):
        if not isinstance(obj[key], str):
            _schema_fail(f"{where}.{key} must be a string")
    if not obj["name"] or not obj["backend"]:
        _schema_fail(f"{where} needs a device name and backend")
    return obj


def _validate_trace_mode(value, where: str) -> str:
    if value not in ("hardware", "software"):
        _schema_fail(f"{where} must be hardware or software")
    return value


def _validate_measurement_header(
    measurement, protocol, where: str, require_clean: bool
) -> Tuple[GateThresholds, List[int]]:
    obj = _expect_keys(
        measurement,
        where,
        (
            "machine",
            "build",
            "commit",
            "tooling",
            "tree",
            "device",
            "traceMode",
        ),
    )
    _validate_machine(obj["machine"], f"{where}.machine")
    _validate_build(obj["build"], f"{where}.build")
    _validate_commit(obj["commit"], f"{where}.commit")
    _validate_tooling(obj["tooling"], f"{where}.tooling")
    _validate_tree(obj["tree"], f"{where}.tree", require_clean)
    _validate_device(obj["device"], f"{where}.device")
    _validate_trace_mode(obj["traceMode"], f"{where}.traceMode")
    thresholds = _validate_protocol(protocol, "protocol")
    return thresholds, obj


def _validate_run(
    run,
    expected_index: int,
    thresholds: GateThresholds,
    page: List[int],
    where: str,
) -> dict:
    obj = _expect_keys(
        run,
        where,
        (
            "index",
            "warmup",
            "excluded",
            "excludedReason",
            "command",
            "wallSeconds",
            "traceSeconds",
            "manifestSeconds",
            "raysPerSecond",
            "rays",
            "validTexels",
            "charts",
            "audit",
            "footprint",
            "manifestTimings",
            "gate",
        ),
    )
    if obj["index"] != expected_index or not _is_int(obj["index"]):
        _schema_fail(f"{where}.index must be {expected_index}")
    if not isinstance(obj["warmup"], bool):
        _schema_fail(f"{where}.warmup must be a boolean")
    if not isinstance(obj["excluded"], bool):
        _schema_fail(f"{where}.excluded must be a boolean")
    reason = obj["excludedReason"]
    if reason is not None and reason not in EXCLUDED_REASONS:
        _schema_fail(f"{where}.excludedReason must be null, warm-up or load-affected")
    command = obj["command"]
    if (
        not isinstance(command, list)
        or len(command) < 5
        or not all(isinstance(part, str) and part for part in command)
    ):
        _schema_fail(f"{where}.command must be a list of command-line parts")
    for key in ("wallSeconds", "traceSeconds", "manifestSeconds", "raysPerSecond"):
        value = obj[key]
        if not _is_number(value) or value <= 0:
            _schema_fail(f"{where}.{key} must be a positive number")
    wall = float(obj["wallSeconds"])
    trace = float(obj["traceSeconds"])
    manifest_seconds = float(obj["manifestSeconds"])
    if wall < trace - 0.002:
        _schema_fail(f"{where}.wallSeconds is below traceSeconds")
    if manifest_seconds < trace - 0.01:
        _schema_fail(f"{where}.manifestSeconds is below traceSeconds")
    for key in ("rays", "validTexels", "charts"):
        _expect_positive_int(obj[key], f"{where}.{key}")
    if obj["validTexels"] > page[0] * page[1]:
        _schema_fail(f"{where}.validTexels is larger than the page")
    expected_rate = round(int(obj["rays"]) / trace, 1)
    if abs(float(obj["raysPerSecond"]) - expected_rate) > 0.001:
        _schema_fail(
            f"{where}.raysPerSecond is {obj['raysPerSecond']}, "
            f"but rays / traceSeconds is {expected_rate}"
        )
    if obj["audit"] is not True:
        _schema_fail(f"{where}.audit must be true")
    if obj["footprint"] != "passed":
        _schema_fail(f"{where}.footprint must be passed")
    timings = _expect_object(obj["manifestTimings"], f"{where}.manifestTimings")
    if not timings:
        _schema_fail(f"{where}.manifestTimings must not be empty")
    timing_sum = 0.0
    for key, value in timings.items():
        if not isinstance(key, str) or not key:
            _schema_fail(f"{where}.manifestTimings has an empty key")
        _expect_nonnegative_number(value, f"{where}.manifestTimings.{key}")
        timing_sum += float(value)
    if abs(timing_sum - manifest_seconds) > 0.02:
        _schema_fail(
            f"{where}.manifestSeconds does not equal the manifestTimings sum"
        )

    gate = _validate_gate(obj["gate"], thresholds, f"{where}.gate")
    before_ok = (
        gate["ambientLoadOk"] and gate["ambientGpuOk"] and gate["heavyOk"]
    )
    if not before_ok:
        _schema_fail(f"{where}.gate.before did not pass the quiet gate")
    if obj["warmup"]:
        if not obj["excluded"] or reason != "warm-up":
            _schema_fail(f"{where} is a warm-up and must be excluded as warm-up")
    else:
        if obj["excluded"]:
            if reason != "load-affected":
                _schema_fail(
                    f"{where} is excluded but its reason is not load-affected"
                )
            if gate["loadAffected"] is not True or gate["passed"] is not False:
                _schema_fail(
                    f"{where} is excluded as load-affected but its gate passed"
                )
        else:
            if reason is not None:
                _schema_fail(f"{where}.excludedReason must be null")
            if gate["passed"] is not True:
                _schema_fail(f"{where} is accepted but its quiet gate failed")
    return obj


def _validate_runs(
    runs,
    protocol: dict,
    page: List[int],
    thresholds: GateThresholds,
    where: str,
) -> List[dict]:
    if not isinstance(runs, list) or not runs:
        _schema_fail(f"{where} must be a non-empty list")
    validated = [
        _validate_run(run, index, thresholds, page, f"{where}[{index}]")
        for index, run in enumerate(runs)
    ]
    warmups = [run for run in validated if run["warmup"]]
    if len(warmups) != protocol["warmupRuns"]:
        _schema_fail(
            f"{where} has {len(warmups)} warm-up runs, "
            f"not {protocol['warmupRuns']}"
        )
    accepted = [
        run for run in validated if not run["warmup"] and not run["excluded"]
    ]
    if not accepted:
        _schema_fail(f"{where} has no accepted timed runs")
    first = validated[0]
    for run in validated[1:]:
        for key in ("rays", "validTexels", "charts"):
            if run[key] != first[key]:
                _schema_fail(
                    f"{where}[{run['index']}].{key} differs from the first run"
                )
    return validated


def _validate_times_block(
    medians,
    ranges,
    runs: List[dict],
    where: str,
) -> None:
    med_obj = _expect_keys(medians, f"{where}.medians", TIME_KEYS)
    range_obj = _expect_keys(ranges, f"{where}.ranges", TIME_KEYS)
    expected_medians, expected_ranges = summarize_run_times(runs)
    for key in TIME_KEYS:
        value = med_obj[key]
        if not _is_number(value) or value <= 0:
            _schema_fail(f"{where}.medians.{key} must be a positive number")
        if abs(float(value) - expected_medians[key]) > 1e-6:
            _schema_fail(
                f"{where}.medians.{key} is {value}, "
                f"but the accepted runs give {expected_medians[key]}"
            )
        band = range_obj[key]
        if (
            not isinstance(band, list)
            or len(band) != 2
            or not all(_is_number(part) for part in band)
        ):
            _schema_fail(f"{where}.ranges.{key} must be two numbers")
        if abs(float(band[0]) - expected_ranges[key][0]) > 1e-6 or abs(
            float(band[1]) - expected_ranges[key][1]
        ) > 1e-6:
            _schema_fail(
                f"{where}.ranges.{key} does not match the accepted runs"
            )
        if not (band[0] <= value <= band[1]):
            _schema_fail(
                f"{where}.medians.{key} lies outside its range"
            )


def validate_measurements(data, *, require_clean: bool = True) -> dict:
    """Validate a ``benchmark_measurements.json`` document."""
    obj = _expect_keys(
        data,
        "measurements",
        (
            "format",
            "schemaVersion",
            "generatedBy",
            "generatedAt",
            "measurement",
            "protocol",
            "rows",
        ),
    )
    if obj["format"] != BENCHMARK_FORMAT:
        _schema_fail(f"format must be {BENCHMARK_FORMAT}")
    if obj["schemaVersion"] != BENCHMARK_SCHEMA_VERSION:
        _schema_fail(f"schemaVersion must be {BENCHMARK_SCHEMA_VERSION}")
    _expect_nonempty_string(obj["generatedBy"], "generatedBy")
    _expect_nonempty_string(obj["generatedAt"], "generatedAt")
    protocol = _expect_object(obj["protocol"], "protocol")
    thresholds, _ = _validate_measurement_header(
        obj["measurement"], protocol, "measurement", require_clean
    )
    rows = obj["rows"]
    if not isinstance(rows, list) or not rows:
        _schema_fail("rows must be a non-empty list")
    seen_ids = set()
    for index, row in enumerate(rows):
        where = f"rows[{index}]"
        row_obj = _expect_keys(
            row,
            where,
            (
                "id",
                "description",
                "descriptionSha256",
                "scene",
                "sceneSha256",
                "settings",
                "counts",
                "runs",
                "timedRuns",
                "medians",
                "ranges",
            ),
        )
        row_id = _expect_nonempty_string(row_obj["id"], f"{where}.id")
        if row_id in seen_ids:
            _schema_fail(f"{where}.id {row_id!r} is duplicated")
        seen_ids.add(row_id)
        _expect_nonempty_string(row_obj["description"], f"{where}.description")
        _expect_sha(
            row_obj["descriptionSha256"], f"{where}.descriptionSha256", HEX64
        )
        _expect_nonempty_string(row_obj["scene"], f"{where}.scene")
        _expect_sha(row_obj["sceneSha256"], f"{where}.sceneSha256", HEX64)
        settings = _validate_settings(row_obj["settings"], f"{where}.settings")
        counts = _expect_keys(
            row_obj["counts"], f"{where}.counts", ("validTexels", "charts", "rays")
        )
        for key in ("validTexels", "charts", "rays"):
            _expect_positive_int(counts[key], f"{where}.counts.{key}")
        _expect_positive_int(row_obj["timedRuns"], f"{where}.timedRuns")
        runs = _validate_runs(
            row_obj["runs"], protocol, settings["page"], thresholds, f"{where}.runs"
        )
        accepted = [
            run
            for run in runs
            if not run["warmup"] and not run["excluded"]
        ]
        if row_obj["timedRuns"] != len(accepted):
            _schema_fail(
                f"{where}.timedRuns is {row_obj['timedRuns']}, but the runs "
                f"give {len(accepted)} accepted timed runs"
            )
        stable = accepted_counts(runs)
        for key in ("validTexels", "charts", "rays"):
            if counts[key] != stable[key]:
                _schema_fail(
                    f"{where}.counts.{key} is {counts[key]}, "
                    f"but the runs give {stable[key]}"
                )
        _validate_times_block(
            row_obj["medians"], row_obj["ranges"], runs, where
        )
    return data


def validate_cycles(cycles, settings: dict, where: str = "cycles") -> dict:
    """Validate the Blender Cycles block of a comparison record."""
    obj = _expect_keys(
        cycles,
        where,
        (
            "tool",
            "blender",
            "cpuCount",
            "threadsMode",
            "threads",
            "scene",
            "sceneSha256",
            "description",
            "descriptionSha256",
            "page",
            "pageSize",
            "samples",
            "bounces",
            "diffuseBounces",
            "glossyBounces",
            "seed",
            "premultiplyAlpha",
            "indirectClamp",
            "indirectClampCycles",
            "cyclesSettings",
            "uvSets",
            "textureUvSets",
            "normalMapsDetached",
            "volumesDetached",
            "targets",
            "materials",
            "lights",
            "directLights",
            "passes",
            "outputs",
            "notes",
            "processWallSeconds",
            "wallSource",
            "load",
        ),
    )
    for key in ("tool", "blender", "scene", "description", "page", "wallSource"):
        _expect_nonempty_string(obj[key], f"{where}.{key}")
    _expect_sha(obj["sceneSha256"], f"{where}.sceneSha256", HEX64)
    _expect_sha(obj["descriptionSha256"], f"{where}.descriptionSha256", HEX64)
    _expect_positive_int(obj["cpuCount"], f"{where}.cpuCount")
    if not _is_int(obj["threads"]) or obj["threads"] < 0:
        _schema_fail(f"{where}.threads must be a non-negative integer")
    _expect_positive_int(obj["pageSize"], f"{where}.pageSize")
    for key in ("samples", "bounces", "diffuseBounces", "glossyBounces"):
        if not _is_int(obj[key]) or obj[key] < 0:
            _schema_fail(f"{where}.{key} must be a non-negative integer")
    if not _is_int(obj["seed"]):
        _schema_fail(f"{where}.seed must be an integer")
    _expect_nonnegative_number(obj["indirectClamp"], f"{where}.indirectClamp")
    _expect_nonnegative_number(
        obj["indirectClampCycles"], f"{where}.indirectClampCycles"
    )
    for key in (
        "uvSets",
        "textureUvSets",
        "normalMapsDetached",
        "volumesDetached",
        "directLights",
        "notes",
    ):
        values = obj[key]
        if not isinstance(values, list) or not all(
            isinstance(value, str) for value in values
        ):
            _schema_fail(f"{where}.{key} must be a list of strings")
    for key in ("targets", "materials", "lights"):
        if not _is_int(obj[key]) or obj[key] < 0:
            _schema_fail(f"{where}.{key} must be a non-negative integer")
    pass_keys = (
        "indirectSeconds",
        "directSeconds",
        "alphaSeconds",
        "bakeSeconds",
        "indirectMean",
        "directMean",
        "combinedMean",
    )
    passes = _expect_keys(obj["passes"], f"{where}.passes", pass_keys)
    for key in pass_keys:
        _expect_nonnegative_number(passes[key], f"{where}.passes.{key}")
    if abs(
        float(passes["bakeSeconds"])
        - (float(passes["indirectSeconds"]) + float(passes["directSeconds"]))
    ) > 0.01:
        _schema_fail(f"{where}.passes.bakeSeconds is not the pass sum")
    outputs = _expect_keys(obj["outputs"], f"{where}.outputs", ("linear", "exr"))
    for key in ("linear", "exr"):
        path = _expect_nonempty_string(outputs[key], f"{where}.outputs.{key}")
        if path.startswith("/"):
            _schema_fail(f"{where}.outputs.{key} must be a relative path")
    wall = obj["processWallSeconds"]
    if not _is_number(wall) or wall <= 0:
        _schema_fail(f"{where}.processWallSeconds must be a positive number")
    if float(wall) < passes["bakeSeconds"] + passes["alphaSeconds"] - 0.01:
        _schema_fail(f"{where}.processWallSeconds is below its passes")
    load = _expect_keys(obj["load"], f"{where}.load", ("before", "after", "note"))
    _expect_nonempty_string(load["note"], f"{where}.load.note")
    for key in ("before", "after"):
        if load[key] is not None:
            _validate_reading(load[key], f"{where}.load.{key}")
    if (load["before"] is None) != (load["after"] is None):
        _schema_fail(f"{where}.load needs both readings or neither")
    if obj["samples"] != settings["samples"]:
        _schema_fail(f"{where}.samples does not match the settings")
    if obj["bounces"] != settings["bounces"]:
        _schema_fail(f"{where}.bounces does not match the settings")
    if obj["diffuseBounces"] != settings["diffuseBounces"]:
        _schema_fail(f"{where}.diffuseBounces does not match the settings")
    if obj["glossyBounces"] != settings["glossyBounces"]:
        _schema_fail(f"{where}.glossyBounces does not match the settings")
    if obj["seed"] != settings["seed"]:
        _schema_fail(f"{where}.seed does not match the settings")
    if obj["premultiplyAlpha"] is not settings["premultiplyAlpha"]:
        _schema_fail(f"{where}.premultiplyAlpha does not match the settings")
    if not _close(obj["indirectClamp"], settings["indirectClamp"]):
        _schema_fail(f"{where}.indirectClamp does not match the settings")
    if not _close(obj["indirectClampCycles"], settings["indirectClamp"]):
        _schema_fail(f"{where}.indirectClampCycles does not match the settings")
    fault = cycles_settings_fault(obj["cyclesSettings"], settings)
    if fault is not None:
        _schema_fail(f"{where}.cyclesSettings: {fault}")
    if obj["pageSize"] != settings["page"][0]:
        _schema_fail(f"{where}.pageSize does not match the page")
    return obj


def cycles_config(settings: dict) -> dict:
    """The recorded Cycles settings of a comparison, from the bake settings."""
    planned = cycles_settings(settings)
    return {
        "device": planned["device"],
        "maxBounces": planned["max_bounces"],
        "diffuseBounces": planned["diffuse_bounces"],
        "glossyBounces": planned["glossy_bounces"],
        "transmissionBounces": planned["transmission_bounces"],
        "transparentMaxBounces": planned["transparent_max_bounces"],
        "adaptiveSampling": planned["use_adaptive_sampling"],
        "clampIndirect": planned["sample_clamp_indirect"],
        "blurGlossy": planned["blur_glossy"],
    }


def cycles_settings_fault(reported, settings: dict) -> Optional[str]:
    """Name the first Cycles setting that differs from what tandoor traces."""
    if not isinstance(reported, dict):
        return "the Cycles settings are missing"
    planned = cycles_settings(settings)
    if reported.keys() != planned.keys():
        return "the Cycles settings hold other names"
    for key, want in planned.items():
        value = reported[key]
        # Blender keeps a number as a float32.
        same = _close(value, want) if isinstance(want, float) else value == want
        if not same:
            return f"Cycles used {key} {value!r}, not {want!r}"
    return None


def _validate_compare_settings(settings, where: str) -> dict:
    obj = _expect_keys(
        settings,
        where,
        (*SETTINGS_BLOCK_KEYS, "clamp", "cycles", "tandoor"),
    )
    base = {key: obj[key] for key in SETTINGS_BLOCK_KEYS}
    _validate_settings(base, f"{where} (settings)")
    clamp = _expect_keys(
        obj["clamp"],
        f"{where}.clamp",
        ("tandoorL1", "cyclesUi", "cyclesStoredL1", "note"),
    )
    _expect_nonnegative_number(clamp["tandoorL1"], f"{where}.clamp.tandoorL1")
    for key in ("cyclesUi", "cyclesStoredL1"):
        if clamp[key] is not None:
            _expect_nonnegative_number(clamp[key], f"{where}.clamp.{key}")
    _expect_nonempty_string(clamp["note"], f"{where}.clamp.note")
    limit = obj["indirectClamp"] * CLAMP_L1_PER_SCENE_VALUE
    for key, want in (
        ("tandoorL1", limit),
        ("cyclesUi", obj["indirectClamp"]),
        ("cyclesStoredL1", limit),
    ):
        if clamp[key] is not None and not _close(clamp[key], want):
            _schema_fail(
                f"{where}.clamp.{key} is {clamp[key]}, but the clamp gives {want}"
            )
    cycles_cfg = _expect_keys(
        obj["cycles"],
        f"{where}.cycles",
        (
            "device",
            "maxBounces",
            "diffuseBounces",
            "glossyBounces",
            "transmissionBounces",
            "transparentMaxBounces",
            "adaptiveSampling",
            "clampIndirect",
            "blurGlossy",
            "passes",
        ),
    )
    for key, want in cycles_config(obj).items():
        if cycles_cfg[key] != want:
            _schema_fail(
                f"{where}.cycles.{key} is {cycles_cfg[key]!r}, "
                f"but the settings give {want!r}"
            )
    passes = cycles_cfg["passes"]
    if (
        not isinstance(passes, list)
        or len(passes) != 2
        or not all(isinstance(part, str) and part for part in passes)
    ):
        _schema_fail(f"{where}.cycles.passes must name the two passes")
    tandoor_cfg = _expect_keys(
        obj["tandoor"], f"{where}.tandoor", ("adapter", "mode", "passes")
    )
    _expect_nonempty_string(tandoor_cfg["adapter"], f"{where}.tandoor.adapter")
    _expect_nonempty_string(tandoor_cfg["mode"], f"{where}.tandoor.mode")
    passes = tandoor_cfg["passes"]
    if (
        not isinstance(passes, list)
        or len(passes) != 2
        or not all(isinstance(part, str) and part for part in passes)
    ):
        _schema_fail(f"{where}.tandoor.passes must name the two passes")
    return obj


def _validate_tandoor_block(
    tandoor: dict, protocol: dict, settings: dict, thresholds: GateThresholds, where: str
) -> dict:
    obj = _expect_keys(
        tandoor,
        where,
        (
            "runs",
            "timedRuns",
            "medians",
            "ranges",
            "medianWallSeconds",
            "medianTraceSeconds",
            "rangeWallSeconds",
            "rangeTraceSeconds",
            "revealExr",
        ),
    )
    _expect_positive_int(obj["timedRuns"], f"{where}.timedRuns")
    runs = _validate_runs(
        obj["runs"], protocol, settings["page"], thresholds, f"{where}.runs"
    )
    accepted = [
        run for run in runs if not run["warmup"] and not run["excluded"]
    ]
    if obj["timedRuns"] != len(accepted):
        _schema_fail(
            f"{where}.timedRuns is {obj['timedRuns']}, but the runs give "
            f"{len(accepted)} accepted timed runs"
        )
    _validate_times_block(obj["medians"], obj["ranges"], runs, where)
    if obj["medianWallSeconds"] != obj["medians"]["wallSeconds"]:
        _schema_fail(f"{where}.medianWallSeconds disagrees with medians")
    if obj["medianTraceSeconds"] != obj["medians"]["traceSeconds"]:
        _schema_fail(f"{where}.medianTraceSeconds disagrees with medians")
    if obj["rangeWallSeconds"] != obj["ranges"]["wallSeconds"]:
        _schema_fail(f"{where}.rangeWallSeconds disagrees with ranges")
    if obj["rangeTraceSeconds"] != obj["ranges"]["traceSeconds"]:
        _schema_fail(f"{where}.rangeTraceSeconds disagrees with ranges")
    reveal = _expect_nonempty_string(obj["revealExr"], f"{where}.revealExr")
    match = re.match(r"^tandoor-runs/run-(\d+)/[^/]+$", reveal)
    if match is None:
        _schema_fail(f"{where}.revealExr must name a tandoor run file")
    accepted_indexes = {
        run["index"] for run in runs if not run["warmup"] and not run["excluded"]
    }
    if int(match.group(1)) not in accepted_indexes:
        _schema_fail(f"{where}.revealExr does not name an accepted timed run")
    return obj


def _validate_compare_partial(data, require_clean: bool) -> dict:
    obj = _expect_keys(
        data,
        "comparison",
        (
            "format",
            "schemaVersion",
            "generatedBy",
            "generatedAt",
            "machine",
            "inputs",
            "build",
            "tooling",
            "device",
            "traceMode",
            "settings",
            "protocol",
            "tandoor",
            "notes",
            "commands",
        ),
        optional=("cycles", "ratio"),
    )
    if obj["schemaVersion"] != COMPARE_SCHEMA_VERSION:
        _schema_fail(f"schemaVersion must be {COMPARE_SCHEMA_VERSION}")
    _expect_nonempty_string(obj["generatedBy"], "generatedBy")
    _expect_nonempty_string(obj["generatedAt"], "generatedAt")
    _validate_machine(obj["machine"], "machine")
    inputs = _expect_keys(
        obj["inputs"],
        "inputs",
        (
            "scene",
            "sceneSha256",
            "description",
            "descriptionSha256",
            "commit",
            "tree",
            "dirty",
            "dirtyNote",
        ),
    )
    _expect_nonempty_string(inputs["scene"], "inputs.scene")
    _expect_sha(inputs["sceneSha256"], "inputs.sceneSha256", HEX64)
    _expect_nonempty_string(inputs["description"], "inputs.description")
    _expect_sha(
        inputs["descriptionSha256"], "inputs.descriptionSha256", HEX64
    )
    _validate_commit(inputs["commit"], "inputs.commit")
    if inputs["tree"] not in ("clean", "dirty"):
        _schema_fail("inputs.tree must be clean or dirty")
    if not isinstance(inputs["dirty"], bool):
        _schema_fail("inputs.dirty must be a boolean")
    if (inputs["tree"] == "dirty") is not inputs["dirty"]:
        _schema_fail("inputs.tree does not match dirty")
    _expect_nonempty_string(inputs["dirtyNote"], "inputs.dirtyNote")
    if require_clean and inputs["dirty"]:
        _schema_fail("the comparison was taken on a dirty tree")
    _validate_build(obj["build"], "build")
    _validate_tooling(obj["tooling"], "tooling")
    _validate_device(obj["device"], "device")
    _validate_trace_mode(obj["traceMode"], "traceMode")
    settings = _validate_compare_settings(obj["settings"], "settings")
    thresholds = _validate_protocol(obj["protocol"], "protocol")
    _validate_tandoor_block(
        obj["tandoor"], obj["protocol"], settings, thresholds, "tandoor"
    )
    notes = obj["notes"]
    if not isinstance(notes, list) or not all(
        isinstance(note, str) and note for note in notes
    ):
        _schema_fail("notes must be a list of strings")
    commands = obj["commands"]
    if not isinstance(commands, list) or not all(
        isinstance(command, list)
        and command
        and all(isinstance(part, str) and part for part in command)
        for command in commands
    ):
        _schema_fail("commands must be a list of command-line lists")
    return obj


def validate_tandoor_stage(data, *, require_clean: bool = False) -> dict:
    """Validate the partial comparison written after the tandoor stage."""
    obj = _validate_compare_partial(data, require_clean)
    if obj["format"] != COMPARE_TANDOOR_FORMAT:
        _schema_fail(f"format must be {COMPARE_TANDOOR_FORMAT}")
    for key in ("cycles", "ratio"):
        if key in data:
            _schema_fail(f"a tandoor stage record must not hold {key}")
    return data


def validate_compare(data, *, require_clean: bool = False) -> dict:
    """Validate a complete ``tandoor-vs-cycles.measurements.json`` document."""
    obj = _validate_compare_partial(data, require_clean)
    if obj["format"] != COMPARE_FORMAT:
        _schema_fail(f"format must be {COMPARE_FORMAT}")
    for key in ("cycles", "ratio"):
        if key not in obj:
            raise SchemaError(f"comparison is missing {key}")
    cycles = validate_cycles(obj["cycles"], obj["settings"])
    if cycles["sceneSha256"] != obj["inputs"]["sceneSha256"]:
        _schema_fail("cycles.sceneSha256 does not match the inputs")
    if cycles["descriptionSha256"] != obj["inputs"]["descriptionSha256"]:
        _schema_fail("cycles.descriptionSha256 does not match the inputs")
    ratio = _expect_keys(
        obj["ratio"], "ratio", ("cyclesToTandoor", "statement")
    )
    value = ratio["cyclesToTandoor"]
    if not _is_number(value) or value <= 0:
        _schema_fail("ratio.cyclesToTandoor must be a positive number")
    expected = round(
        float(cycles["processWallSeconds"])
        / float(obj["tandoor"]["medians"]["wallSeconds"]),
        2,
    )
    if abs(float(value) - expected) > 0.011:
        _schema_fail(
            f"ratio.cyclesToTandoor is {value}, but the walls give {expected}"
        )
    _expect_nonempty_string(ratio["statement"], "ratio.statement")
    return data


def sample_benchmark_measurements() -> dict:
    """Return a small valid benchmark document for self-tests."""
    thresholds = GateThresholds()
    protocol = {
        "warmupRuns": 1,
        "cooldownSeconds": 60.0,
        "initialCooldownSeconds": 60.0,
        "gate": thresholds.as_dict(),
        "notes": [],
    }

    def reading(load1: float, gpu: int) -> dict:
        return {
            "at": "2026-12-27T00:00:00Z",
            "load1": load1,
            "load5": 1.8,
            "load15": 2.4,
            "gpuUtil": gpu,
            "heavy": [],
            "systemBusy": [{"name": "WindowServer", "cpu": 40.0}],
        }

    def gate(load1: float = 1.8, gpu: int = 3, load_affected: bool = False) -> dict:
        before = reading(load1, gpu)
        after = reading(2.1, 99)
        during = {
            "sampleCount": 12,
            "load1Max": 5.6 if load_affected else 2.2,
            "gpuUtilMax": 100,
            "heavy": [],
            "systemBusy": [{"name": "WindowServer", "cpu": 45.0}],
        }
        load_ok = load1 <= thresholds.max_load1
        gpu_ok = gpu <= thresholds.max_gpu_util
        heavy_ok = True
        passed = load_ok and gpu_ok and heavy_ok and not load_affected
        return {
            "before": before,
            "during": during,
            "after": after,
            "ambientLoadOk": load_ok,
            "ambientGpuOk": gpu_ok,
            "heavyOk": heavy_ok,
            "loadAffected": load_affected,
            "passed": passed,
        }

    def run(
        index: int,
        warmup: bool,
        trace: float,
        manifest: float,
        wall: float,
        rays: int,
        valid: int,
        charts: int,
        excluded: bool = False,
        load_affected: bool = False,
    ) -> dict:
        rate = round(rays / trace, 1)
        gate_record = gate(load_affected=load_affected)
        if warmup:
            excluded = True
        elif not gate_record["passed"]:
            excluded = True
        return {
            "index": index,
            "warmup": warmup,
            "excluded": excluded,
            "excludedReason": (
                "warm-up"
                if warmup
                else ("load-affected" if excluded else None)
            ),
            "command": [
                "target/release/tandoor",
                "bake",
                "fixtures/demo/demo-room.glb",
                "fixtures/demo/demo-room.bake.json",
                "--out",
                f"<out>/run-{index}",
                "--force",
                "--samples",
                "64",
            ],
            "wallSeconds": wall,
            "traceSeconds": trace,
            "manifestSeconds": manifest,
            "raysPerSecond": rate,
            "rays": rays,
            "validTexels": valid,
            "charts": charts,
            "audit": True,
            "footprint": "passed",
            "manifestTimings": {
                "load": 0.014,
                "setup": 0.3,
                "raster": 0.09,
                "structures": 0.022,
                "trace": round(trace, 3),
            },
            "gate": gate_record,
        }

    def row(
        row_id: str,
        side: int,
        description: str,
        description_sha: str,
        trace_values: Sequence[float],
        rays: int,
        valid: int,
        charts: int,
    ) -> dict:
        runs = [
            run(0, True, 10.0, 10.426, 10.8, rays, valid, charts),
        ]
        for offset, trace in enumerate(trace_values):
            runs.append(
                run(
                    1 + offset,
                    False,
                    trace,
                    round(trace + 0.426, 3),
                    round(trace + 0.8, 3),
                    rays,
                    valid,
                    charts,
                )
            )
        medians, ranges = summarize_run_times(runs)
        return {
            "id": row_id,
            "description": description,
            "descriptionSha256": description_sha,
            "scene": "fixtures/demo/demo-room.glb",
            "sceneSha256": "d056f0604e874d7275e2f4d46c8ae3bc171ff99161a9c5818f03d20ac55be5ad",
            "settings": {
                "page": [side, side],
                "samples": 64,
                "bounces": 10,
                "diffuseBounces": 8,
                "glossyBounces": 8,
                "specularTransport": True,
                "premultiplyAlpha": False,
                "indirectClamp": 0.0,
                "seed": 1,
                "gain": 1.0,
                "denoise": False,
                "sampleOverride": 64,
            },
            "counts": {
                "validTexels": valid,
                "charts": charts,
                "rays": rays,
            },
            "runs": runs,
            "timedRuns": len(trace_values),
            "medians": medians,
            "ranges": ranges,
        }

    return {
        "format": BENCHMARK_FORMAT,
        "schemaVersion": BENCHMARK_SCHEMA_VERSION,
        "generatedBy": "scripts/visuals/benchmark_demo.py",
        "generatedAt": "2026-12-27T01:00:00Z",
        "measurement": {
            "machine": {
                "name": "Apple M3 Max",
                "os": "macOS 26.2",
                "kernel": "25.2.0",
                "architecture": "arm64",
                "logicalCpus": 14,
                "memoryBytes": 38654705664,
            },
            "build": {
                "profile": "release",
                "version": "tandoor 0.1.0",
                "binary": "target/release/tandoor",
                "binarySha256": "7aa7e4929f03d745841742215a7cd173b42a11aa0e5dc031f6eb770d0624b9d7",
            },
            "commit": {
                "full": "78e492d71849d7a74b87b817af5f677457684f45",
                "short": "78e492d",
            },
            "tooling": {
                "commit": {
                    "full": "6a2f16dd7abd613f1743eb34d21a877550ee5156",
                    "short": "6a2f16d",
                }
            },
            "tree": {"state": "clean", "dirty": False},
            "device": {
                "name": "Apple M3 Max",
                "backend": "Metal",
                "driver": "",
                "driverInfo": "",
                "deviceType": "IntegratedGpu",
            },
            "traceMode": "hardware",
        },
        "protocol": protocol,
        "rows": [
            row(
                "demo-2048-s64",
                2048,
                "fixtures/demo/demo-room.bake.json",
                "559ffbda4b1d01fe9ac2224eee208cb2cd63c94b1dbbf0236b8952887cc6b13f",
                (12.0, 12.3, 12.6),
                178270331,
                2640900,
                186,
            ),
            row(
                "demo-4096-s64",
                4096,
                "fixtures/demo/demo-room-4096.bake.json",
                "fb1baca3231888bc700d1c924c6b50335eb6f2ec429edc0cb6568fbd3f327f35",
                (48.0, 48.4, 48.9),
                713081324,
                10574050,
                189,
            ),
        ],
    }


def self_test() -> None:
    """Prove the trace parser, manifest check and both schema validators."""
    trace = parse_trace("adapter: Apple M3 Max (Metal)\ntrace: 1234 rays in 1.500 s, wall 1.900 s\n")
    assert trace == {
        "rays": 1234,
        "traceSeconds": 1.5,
        "reportedWallSeconds": 1.9,
    }, trace
    try:
        parse_trace("no line")
    except MeasureError:
        pass
    else:
        raise AssertionError("a missing trace line was accepted")

    document = sample_benchmark_measurements()
    validate_measurements(document)
    assert validate_measurements(document, require_clean=False) is document

    def reject(mutate, text: str, require_clean: bool = True) -> None:
        broken = json.loads(json.dumps(document))
        mutate(broken)
        try:
            validate_measurements(broken, require_clean=require_clean)
        except SchemaError as error:
            assert text in str(error), f"expected {text!r}, got {error}"
        else:
            raise AssertionError(f"a broken document was accepted ({text})")

    reject(lambda d: d.pop("format"), "missing format")
    reject(lambda d: d.update(schemaVersion=2), "schemaVersion must be 1")
    reject(lambda d: d.update(rows=[]), "rows must be a non-empty list")
    reject(lambda d: d.update(extra=1), "unknown key extra")
    reject(
        lambda d: d["measurement"]["tree"].update(state="dirty", dirty=True),
        "dirty tree",
    )
    reject(
        lambda d: d["measurement"]["build"].update(profile="debug"),
        "profile must be release",
    )
    reject(
        lambda d: d["measurement"]["device"].update(backend=""),
        "needs a device name and backend",
    )
    reject(
        lambda d: d["measurement"]["commit"].update(short="0000000"),
        "not the start of the full commit",
    )
    reject(
        lambda d: d["rows"][0].update(timedRuns=2),
        "timedRuns is 2, but the runs give 3",
    )
    reject(
        lambda d: d["protocol"].update(notes="not a list"),
        "notes must be a list",
    )
    reject(
        lambda d: d["rows"][1].update(id=d["rows"][0]["id"]),
        "is duplicated",
    )
    reject(
        lambda d: d["rows"][0]["counts"].update(rays=1),
        "but the runs give",
    )
    def oversized(d):
        d["rows"][0]["counts"]["validTexels"] = 2048 * 2048 + 1
        for run in d["rows"][0]["runs"]:
            run["validTexels"] = 2048 * 2048 + 1

    reject(oversized, "larger than the page")
    reject(
        lambda d: d["rows"][0]["runs"][1].update(raysPerSecond=1.0),
        "rays / traceSeconds",
    )
    reject(
        lambda d: d["rows"][0]["runs"][1].update(traceSeconds=99.0),
        "wallSeconds is below traceSeconds",
    )
    reject(
        lambda d: d["rows"][0]["runs"][1]["gate"].update(loadAffected=True),
        "the readings imply",
    )
    reject(
        lambda d: d["rows"][0]["runs"][1]["gate"]["before"].update(load1=7.0),
        "the readings imply",
    )
    reject(
        lambda d: d["rows"][0]["runs"][1].update(footprint="failed"),
        "footprint must be passed",
    )
    reject(
        lambda d: d["rows"][0]["runs"][1].update(audit=False),
        "audit must be true",
    )
    reject(
        lambda d: d["rows"][0].update(
            medians=dict(d["rows"][0]["medians"], wallSeconds=1.0)
        ),
        "but the accepted runs give",
    )
    reject(
        lambda d: d["rows"][0].update(runs=[]),
        "must be a non-empty list",
    )
    reject(
        lambda d: d["rows"][0]["settings"].update(diffuseBounces=11),
        "diffuseBounces is above bounces",
    )
    reject(
        lambda d: d["rows"][0]["settings"].update(sampleOverride=256),
        "does not match the stamped samples",
    )
    reject(
        lambda d: d["rows"][0]["runs"][1].update(
            manifestTimings={"load": 0.01}, manifestSeconds=50.0
        ),
        "manifestSeconds does not equal",
    )

    # A load-affected timed run, kept and excluded, with its replacement.
    retried = json.loads(json.dumps(document))
    row = retried["rows"][0]
    affected = json.loads(json.dumps(row["runs"][1]))
    affected["index"] = 4
    affected["gate"] = json.loads(json.dumps(affected["gate"]))
    affected["gate"]["ambientLoadOk"] = True
    affected["gate"]["ambientGpuOk"] = True
    affected["gate"]["heavyOk"] = True
    affected["gate"]["loadAffected"] = True
    affected["gate"]["passed"] = False
    affected["gate"]["during"]["load1Max"] = 6.5
    affected["excluded"] = True
    affected["excludedReason"] = "load-affected"
    row["runs"].append(affected)
    validate_measurements(retried)

    # A row with two timed runs: the median is their mean.
    two = json.loads(json.dumps(document))
    row = two["rows"][1]
    row["runs"] = row["runs"][:3]
    row["timedRuns"] = 2
    row["medians"], row["ranges"] = summarize_run_times(row["runs"])
    two["protocol"]["notes"] = [
        "Two timed runs by lead approval; the median of two runs is their mean."
    ]
    validate_measurements(two)
    expected_mean = round(
        (row["runs"][1]["wallSeconds"] + row["runs"][2]["wallSeconds"]) / 2.0,
        3,
    )
    assert row["medians"]["wallSeconds"] == expected_mean, row["medians"]

    # Every manifest check: settings, hashes, audit, footprint, timings.
    expected = {
        "page": [2048, 2048],
        "samples": 64,
        "bounces": 10,
        "diffuseBounces": 8,
        "glossyBounces": 8,
        "specularTransport": True,
        "premultiplyAlpha": False,
        "indirectClamp": 0.0,
        "seed": 1,
        "gain": 1.0,
        "denoise": False,
        "sampleOverride": 64,
    }
    scene_sha = "d056f0604e874d7275e2f4d46c8ae3bc171ff99161a9c5818f03d20ac55be5ad"
    description_sha = "559ffbda4b1d01fe9ac2224eee208cb2cd63c94b1dbbf0236b8952887cc6b13f"
    manifest = {
        "format": "tandoor.manifest",
        "schemaVersion": 0,
        "baker": {"name": "tandoor", "version": "0.1.0"},
        "adapter": {
            "name": "Apple M3 Max",
            "backend": "Metal",
            "driver": "",
            "driverInfo": "",
            "deviceType": "IntegratedGpu",
        },
        "inputs": {"scene": scene_sha, "bake": description_sha},
        "settings": {
            "samples": 64,
            "diffuseBounces": 8,
            "glossyBounces": 8,
            "specularTransport": True,
            "premultiplyAlpha": False,
            "indirectClamp": 0.0,
            "seed": 1,
            "gain": 1.0,
            "denoise": False,
            "mode": "hardware",
        },
        "trace": {
            "mode": "hardware",
            "diffuseBounces": 8,
            "samples": 64,
            "bvhNodes": 0,
        },
        "page": {"name": "demo", "width": 2048, "height": 2048},
        "audit": {
            "shippedSize": 2048,
            "chartOverlaps": 0,
            "zeroAreaTriangles": 0,
            "textureUvSetConflicts": 0,
            "marginConflicts": 0,
            "sizes": [
                {
                    "size": 2048,
                    "charts": 186,
                    "chartOverlaps": 0,
                    "marginConflicts": 0,
                }
            ],
        },
        "texels": {"validTexels": 2640900},
        "footprint": {"status": "passed"},
        "timings": {
            "load": 0.014,
            "setup": 0.3,
            "raster": 0.09,
            "structures": 0.022,
            "trace": 12.0,
        },
        "outputs": [{"file": "demo.exr", "kind": "radiance"}],
    }
    summary = manifest_summary(manifest, expected, scene_sha, description_sha)
    assert summary["device"]["backend"] == "Metal"
    assert summary["settings"]["bounces"] == 10
    assert summary["charts"] == 186
    assert summary["validTexels"] == 2640900
    assert summary["radianceFile"] == "demo.exr"
    assert abs(summary["manifestSeconds"] - 12.426) < 1e-9

    def reject_manifest(mutate, text: str) -> None:
        broken = json.loads(json.dumps(manifest))
        mutate(broken)
        try:
            manifest_summary(broken, expected, scene_sha, description_sha)
        except MeasureError as error:
            assert text in str(error), f"expected {text!r}, got {error}"
        else:
            raise AssertionError(f"a broken manifest was accepted ({text})")

    reject_manifest(lambda m: m["inputs"].update(scene="0" * 64), "different scene")
    reject_manifest(lambda m: m["inputs"].update(bake="0" * 64), "different bake")
    reject_manifest(lambda m: m["settings"].update(samples=256), "samples")
    reject_manifest(lambda m: m["trace"].update(samples=256), "samples")
    reject_manifest(
        lambda m: m["trace"].update(diffuseBounces=2), "diffuse bounces"
    )
    reject_manifest(
        lambda m: m["settings"].update(diffuseBounces=2), "diffuseBounces"
    )
    reject_manifest(
        lambda m: m["settings"].update(premultiplyAlpha=True), "premultiplyAlpha"
    )
    reject_manifest(
        lambda m: m["settings"].update(indirectClamp=1.0), "indirectClamp"
    )
    reject_manifest(lambda m: m["audit"].update(chartOverlaps=1), "audit")
    reject_manifest(lambda m: m["footprint"].update(status="failed"), "footprint")
    reject_manifest(lambda m: m["adapter"].pop("driverInfo"), "driverInfo")

    reject(
        lambda d: d["measurement"]["tooling"]["commit"].update(short="0000000"),
        "not the start of the full commit",
    )
    head = git_state()["commit"]["full"]
    assert resolve_commits(None, head) == (head, head)
    assert resolve_commits(head, head) == (head, head)
    root_commit = command_output(["git", "-C", str(ROOT), "rev-list", "--max-parents=0", "HEAD"])
    if root_commit and root_commit != head:
        root_tree_equal = (
            subprocess.run(
                [
                    "git",
                    "-C",
                    str(ROOT),
                    "diff",
                    "--quiet",
                    root_commit,
                    head,
                    "--",
                    *COMPILED_TREE_PATHS,
                ],
                check=False,
            ).returncode
            == 0
        )
        if not root_tree_equal:
            try:
                resolve_commits(root_commit, head)
            except MeasureError as error:
                assert "compiled tree" in str(error), error
            else:
                raise AssertionError("a different compiled tree was accepted")

    # The compare schema: a synthetic complete document.
    payload = sample_benchmark_measurements()
    runs = payload["rows"][0]["runs"]
    protocol = payload["protocol"]
    medians, ranges = summarize_run_times(runs)
    settings = dict(payload["rows"][0]["settings"])
    settings.update(
        {
            "clamp": {
                "tandoorL1": 0.0,
                "cyclesUi": 0.0,
                "cyclesStoredL1": 0.0,
                "note": "Both limits are three times the scene value.",
            },
            "cycles": {
                **cycles_config(settings),
                "passes": ["indirect", "direct"],
            },
            "tandoor": {
                "adapter": "Apple M3 Max (Metal)",
                "mode": "hardware",
                "passes": ["direct", "bounces"],
            },
        }
    )
    reading = payload["rows"][0]["runs"][0]["gate"]["before"]
    accepted_index = runs[1]["index"]
    compare = {
        "format": COMPARE_FORMAT,
        "schemaVersion": COMPARE_SCHEMA_VERSION,
        "generatedBy": "scripts/visuals/tandoor_vs_cycles.py",
        "generatedAt": "2026-12-27T01:00:00Z",
        "machine": payload["measurement"]["machine"],
        "inputs": {
            "scene": "fixtures/demo/demo-room.glb",
            "sceneSha256": scene_sha,
            "description": "fixtures/demo/demo-room.bake.json",
            "descriptionSha256": description_sha,
            "commit": payload["measurement"]["commit"],
            "tree": "clean",
            "dirty": False,
            "dirtyNote": "The working tree was clean.",
        },
        "build": payload["measurement"]["build"],
        "tooling": payload["measurement"]["tooling"],
        "device": payload["measurement"]["device"],
        "traceMode": "hardware",
        "settings": settings,
        "protocol": protocol,
        "tandoor": {
            "runs": runs,
            "timedRuns": 3,
            "medians": medians,
            "ranges": ranges,
            "medianWallSeconds": medians["wallSeconds"],
            "medianTraceSeconds": medians["traceSeconds"],
            "rangeWallSeconds": ranges["wallSeconds"],
            "rangeTraceSeconds": ranges["traceSeconds"],
            "revealExr": f"tandoor-runs/run-{accepted_index}/demo.exr",
        },
        "cycles": {
            "tool": "Blender Cycles",
            "blender": "5.3.0",
            "cpuCount": 14,
            "threadsMode": "AUTO",
            "threads": 0,
            "scene": "fixtures/demo/demo-room.glb",
            "sceneSha256": scene_sha,
            "description": "fixtures/demo/demo-room.bake.json",
            "descriptionSha256": description_sha,
            "page": "demo",
            "pageSize": 2048,
            "samples": 64,
            "bounces": 10,
            "diffuseBounces": 8,
            "glossyBounces": 8,
            "seed": 1,
            "indirectClamp": 0.0,
            "indirectClampCycles": 0.0,
            "premultiplyAlpha": False,
            "cyclesSettings": cycles_settings(settings),
            "uvSets": ["UVMap.001"],
            "textureUvSets": ["UVMap"],
            "normalMapsDetached": ["oak"],
            "volumesDetached": [],
            "targets": 36,
            "materials": 11,
            "lights": 14,
            "directLights": ["spill", "daylight"],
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
                "linear": "cycles-full/bake-linear.bin",
                "exr": "cycles-full/bake.exr",
            },
            "notes": ["Normal maps are detached."],
            "processWallSeconds": 31.5,
            "wallSource": "measured around the Blender process",
            "load": {
                "before": reading,
                "after": reading,
                "note": "Blender ran on the CPU alone.",
            },
        },
        "ratio": {
            "cyclesToTandoor": round(31.5 / medians["wallSeconds"], 2),
            "statement": "Cycles took the recorded multiple",
        },
        "notes": ["Wall time is the whole bake command."],
        "commands": [["target/release/tandoor", "bake"]],
    }
    validate_compare(compare)
    partial = dict(compare)
    partial.pop("cycles")
    partial.pop("ratio")
    partial["format"] = COMPARE_TANDOOR_FORMAT
    validate_tandoor_stage(partial)

    def reject_compare(mutate, text: str) -> None:
        broken = json.loads(json.dumps(compare))
        mutate(broken)
        try:
            validate_compare(broken)
        except SchemaError as error:
            assert text in str(error), f"expected {text!r}, got {error}"
        else:
            raise AssertionError(f"a broken comparison was accepted ({text})")

    reject_compare(lambda d: d.update(format=BENCHMARK_FORMAT), "format must be")
    reject_compare(
        lambda d: d["cycles"].update(sceneSha256="0" * 64),
        "cycles.sceneSha256 does not match",
    )
    reject_compare(
        lambda d: d["cycles"]["passes"].update(bakeSeconds=99.0),
        "bakeSeconds is not the pass sum",
    )
    reject_compare(
        lambda d: d["ratio"].update(cyclesToTandoor=99.0),
        "the walls give",
    )
    reject_compare(
        lambda d: d["tandoor"].update(revealExr="tandoor-runs/run-0/demo.exr"),
        "accepted timed run",
    )
    reject_compare(
        lambda d: d["cycles"]["outputs"].update(exr="/tmp/bake.exr"),
        "relative path",
    )
    reject_compare(
        lambda d: d["cycles"]["cyclesSettings"].update(blur_glossy=1.0),
        "blur_glossy",
    )
    reject_compare(
        lambda d: d["settings"]["cycles"].update(transmissionBounces=0),
        "transmissionBounces",
    )
    reject_compare(
        lambda d: d["cycles"].update(premultiplyAlpha=True), "premultiplyAlpha"
    )

    def clamped(scale: float) -> dict:
        document = json.loads(json.dumps(compare))
        document["settings"]["indirectClamp"] = 1.0
        document["settings"]["cycles"]["clampIndirect"] = 1.0
        document["settings"]["clamp"].update(
            tandoorL1=scale, cyclesUi=1.0, cyclesStoredL1=3.0
        )
        document["cycles"].update(indirectClamp=1.0, indirectClampCycles=1.0)
        document["cycles"]["cyclesSettings"]["sample_clamp_indirect"] = 1.0
        return document

    validate_compare(clamped(3.0))
    try:
        validate_compare(clamped(1.0))
    except SchemaError as error:
        assert "tandoorL1" in str(error), error
    else:
        raise AssertionError("a clamp record without the factor was accepted")

    reject_compare(
        lambda d: d["tandoor"].update(medianWallSeconds=1.0),
        "disagrees with medians",
    )

    with tempfile.TemporaryDirectory() as temporary:
        folder = Path(temporary)
        for count, name in enumerate(("demo.manifest.json", "hall.manifest.json")):
            try:
                bake_manifest(folder)
            except MeasureError as error:
                assert "0 manifests" in str(error), error
            else:
                assert count == 1, "a folder without a manifest was accepted"
                assert bake_manifest(folder).name == "demo.manifest.json"
            (folder / name).write_text("{}", encoding="utf-8")
        try:
            bake_manifest(folder)
        except MeasureError as error:
            assert "2 manifests" in str(error), error
        else:
            raise AssertionError("two manifests were accepted")

    thresholds = GateThresholds()
    with tempfile.TemporaryDirectory() as temporary:
        written = write_gate_failure(
            Path(temporary) / "row",
            generated_by="scripts/visuals/benchmark_common.py",
            row="demo",
            runs=retried["rows"][0]["runs"],
            error=QuietGateExhausted([], "gate exhausted"),
            thresholds=thresholds,
        )
        assert written.is_file() and "gate-failure-" in written.name
        loaded = json.loads(written.read_text(encoding="utf-8"))
        assert loaded["format"] == "tandoor.gateFailure"
        assert loaded["attemptedRuns"][-1]["load1Max"] == 6.5

    failure = gate_failure_record(
        generated_by="scripts/visuals/benchmark_common.py",
        row="demo",
        runs=retried["rows"][0]["runs"],
        error=QuietGateExhausted([], "only 0 of 3 timed runs passed the quiet gate"),
        thresholds=thresholds,
    )
    assert failure["row"] == "demo"
    assert len(failure["attemptedRuns"]) == len(retried["rows"][0]["runs"])
    affected_entry = failure["attemptedRuns"][-1]
    assert affected_entry["excludedReason"] == "load-affected"
    assert affected_entry["load1Max"] == 6.5
    assert affected_entry["heavy"] == []
    assert isinstance(affected_entry["systemBusy"], list)

    class StubRunner:
        def __init__(self, fail_mode: str):
            self.calls = 0
            self.fail_mode = fail_mode

        def next_run(self, index, warmup):
            self.calls += 1
            if self.calls == 1:
                base = json.loads(json.dumps(document["rows"][0]["runs"][0]))
                base["index"] = index
                return base
            if self.fail_mode == "lost":
                raise QuietGateLost(
                    document["rows"][0]["runs"][0]["gate"]["before"],
                    {"passed": False, "loadOk": False, "gpuOk": True, "heavyOk": True, "reasons": ["busy"]},
                )
            record = json.loads(json.dumps(document["rows"][0]["runs"][1]))
            record["index"] = index
            record["excluded"] = True
            record["excludedReason"] = "load-affected"
            record["gate"]["loadAffected"] = True
            record["gate"]["passed"] = False
            record["gate"]["during"]["load1Max"] = 6.5
            return record

    try:
        run_tandoor_batch(StubRunner("affected"), warmup_runs=1, timed_runs=1, gate_retries=0)
    except QuietGateExhausted as error:
        assert len(error.runs) == 2
        assert error.runs[1]["excludedReason"] == "load-affected"
    else:
        raise AssertionError("exhausted timed runs did not raise")
    try:
        run_tandoor_batch(StubRunner("lost"), warmup_runs=1, timed_runs=1, gate_retries=0)
    except QuietGateLost as error:
        assert len(error.attempted_runs) == 1
        assert error.attempted_runs[0]["warmup"] is True
    else:
        raise AssertionError("a lost gate did not attach the attempted runs")

    # The shared gated-run record builder.
    before = payload["rows"][0]["runs"][0]["gate"]["before"]
    decision = {"passed": True, "loadOk": True, "gpuOk": True, "heavyOk": True}
    during = {
        "sampleCount": 5,
        "load1Max": 2.0,
        "gpuUtilMax": 99,
        "heavy": [],
        "systemBusy": [],
        "loadAffected": False,
    }
    record = build_gate_record(before, decision, during, before)
    assert record["passed"] is True and record["loadAffected"] is False
    affected_during = dict(during, load1Max=5.5, loadAffected=True)
    record = build_gate_record(before, decision, affected_during, before)
    assert record["passed"] is False and record["loadAffected"] is True
    self_test_git_state()
    self_test_runner()
    print("benchmark_common self-test passed")


def self_test_git_state() -> None:
    """A tool's own record leaves the tree clean, and any other change does not."""
    import tempfile

    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)

        def git(*args: str) -> None:
            subprocess.run(
                [
                    "git",
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.com",
                    "-c",
                    "commit.gpgsign=false",
                    *args,
                ],
                cwd=root,
                check=True,
                capture_output=True,
            )

        source = "crates/gpu/src/trace.wgsl"
        for name in (*RECORD_FILES, source, "scripts/visuals/tool.py"):
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("one\n", encoding="utf-8")
        git("init", "-q")
        git("add", "-A")
        git("commit", "-q", "-m", "start")
        clean = git_state(root)
        assert clean["tree"] == {"state": "clean", "dirty": False}, clean

        for name in RECORD_FILES:
            (root / name).write_text("two\n", encoding="utf-8")
        assert git_state(root) == clean, "a written record changed the tree"
        git("add", "-A")
        assert git_state(root) == clean, "a staged record changed the tree"

        for name in (
            source,
            "scripts/visuals/tool.py",
            "scripts/visuals/new.measurements.json",
        ):
            path = root / name
            before = path.read_text(encoding="utf-8") if path.is_file() else None
            path.write_text("changed\n", encoding="utf-8")
            assert git_state(root)["tree"]["dirty"], f"{name} was not noticed"
            if before is None:
                path.unlink()
            else:
                path.write_text(before, encoding="utf-8")
        git("mv", source, "crates/gpu/src/moved.wgsl")
        assert git_state(root)["tree"]["dirty"], "a moved source was not noticed"


def self_test_runner() -> None:
    """Exercise the gated runner against a fake bake binary."""
    import stat
    import tempfile

    fake_source = """#!/usr/bin/env python3
import hashlib
import json
import sys
import time
from pathlib import Path

args = sys.argv[1:]
if args[0] != "bake":
    print("tandoor 0.1.0")
    sys.exit(0)
scene = args[1]
description = args[2]
out = Path(args[args.index("--out") + 1])
override = None
if "--samples" in args:
    override = int(args[args.index("--samples") + 1])
desc = json.loads(Path(description).read_text())
page = desc["pages"][0]
settings = desc.get("settings") or {}

def sha(path):
    digest = hashlib.sha256()
    digest.update(Path(path).read_bytes())
    return digest.hexdigest()

samples = override if override is not None else settings.get("samples", 1024)
out.mkdir(parents=True, exist_ok=True)
manifest = {
    "format": "tandoor.manifest",
    "schemaVersion": 0,
    "baker": {"name": "tandoor", "version": "0.1.0"},
    "adapter": {
        "name": "Fake GPU",
        "backend": "Metal",
        "driver": "",
        "driverInfo": "",
        "deviceType": "IntegratedGpu",
    },
    "inputs": {"scene": sha(scene), "bake": sha(description)},
    "settings": {
        "samples": samples,
        "bounces": settings.get("bounces", 10),
        "diffuseBounces": settings.get("diffuseBounces", 8),
        "glossyBounces": settings.get("glossyBounces", 0),
        "specularTransport": settings.get("specularTransport", True),
        "premultiplyAlpha": settings.get("premultiplyAlpha", False),
        "indirectClamp": settings.get("indirectClamp", 0.0),
        "seed": settings.get("seed", 0),
        "gain": settings.get("gain", 1.0),
        "denoise": settings.get("denoise", False),
        "mode": "hardware",
    },
    "trace": {
        "mode": "hardware",
        "diffuseBounces": settings.get("diffuseBounces", 8),
        "samples": samples,
        "bvhNodes": 0,
    },
    "page": {"name": page["name"], "width": page["width"], "height": page["height"]},
    "audit": {
        "shippedSize": page["width"],
        "chartOverlaps": 0,
        "zeroAreaTriangles": 0,
        "textureUvSetConflicts": 0,
        "marginConflicts": 0,
        "sizes": [
            {
                "size": page["width"],
                "charts": 7,
                "chartOverlaps": 0,
                "marginConflicts": 0,
            }
        ],
    },
    "texels": {"validTexels": 1000},
    "footprint": {"status": "passed"},
    "timings": {
        "load": 0.01,
        "setup": 0.02,
        "raster": 0.03,
        "structures": 0.01,
        "trace": 0.5,
    },
    "outputs": [{"file": page["name"] + ".exr", "kind": "radiance"}],
}
time.sleep(0.55)
(out / (page["name"] + ".manifest.json")).write_text(json.dumps(manifest))
(out / (page["name"] + ".exr")).write_text("fake")
print("trace: 1000000 rays in 0.500 s, wall 0.600 s")
"""
    quiet = {
        "at": "2026-12-27T00:00:00Z",
        "load1": 1.2,
        "load5": 1.5,
        "load15": 2.0,
        "gpuUtil": 2,
        "heavy": [],
        "systemBusy": [],
    }
    decision = {
        "passed": True,
        "loadOk": True,
        "gpuOk": True,
        "heavyOk": True,
        "reasons": [],
    }
    cooldowns: List[float] = []

    def fake_wait(thresholds, **kwargs):
        cooldowns.append(float(kwargs.get("cooldown_seconds", 0.0)))
        return quiet, decision

    def fake_sample(exclude_pids=()):
        return dict(quiet)

    affected_plan = iter([False, False, True, False, False])

    class FakeMonitor:
        def __init__(self, thresholds=None, *, exclude_pids=(), **kwargs):
            self.affected = next(affected_plan, False)

        def start(self):
            return self

        def stop(self):
            return summarize_ambient(
                load1_samples=[2.0] if not self.affected else [6.4],
                gpu_samples=[99],
                heavy=[],
                system_busy=[],
                thresholds=GateThresholds(),
            )

    original_wait = globals()["wait_for_quiet"]
    original_sample = globals()["sample_reading"]
    original_monitor = globals()["AmbientMonitor"]
    try:
        globals()["wait_for_quiet"] = fake_wait
        globals()["sample_reading"] = fake_sample
        globals()["AmbientMonitor"] = FakeMonitor
        with tempfile.TemporaryDirectory() as temporary:
            base = Path(temporary)
            fake = base / "tandoor"
            fake.write_text(fake_source, encoding="utf-8")
            fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
            scene = base / "scene.glb"
            scene.write_text("scene", encoding="utf-8")
            description = base / "desc.bake.json"
            description.write_text(
                json.dumps(
                    {
                        "pages": [
                            {"name": "demo", "width": 256, "height": 256}
                        ],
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
            expected = expected_bake_settings(description, 64)
            runner = GatedBakeRunner(
                binary=fake,
                scene=scene,
                description=description,
                run_root=base / "runs",
                display_run_root="<out>/demo-256-s64",
                samples_override=64,
                expected_settings=expected,
                thresholds=GateThresholds(),
                cooldown_seconds=0.1,
                initial_cooldown_seconds=0.05,
                settle_budget_seconds=1.0,
                poll_seconds=0.05,
                timeout_seconds=30.0,
                log=lambda message: None,
            )
            runs = run_tandoor_batch(
                runner, warmup_runs=1, timed_runs=3, gate_retries=2
            )
            assert len(runs) == 5, len(runs)
            assert [run["excludedReason"] for run in runs] == [
                "warm-up",
                None,
                "load-affected",
                None,
                None,
            ], [run["excludedReason"] for run in runs]
            assert cooldowns[0] == 0.05
            assert all(value <= 0.1 + 1e-6 for value in cooldowns[1:])
            assert runs[1]["rays"] == 1000000
            assert runs[1]["charts"] == 7
            assert runs[1]["validTexels"] == 1000
            assert runs[1]["manifestSeconds"] == 0.57
            assert runs[1]["raysPerSecond"] == 2000000.0
            assert runs[1]["command"][0] == display_path(fake)
            assert runs[1]["command"][-2:] == ["--samples", "64"]
            row = {
                "id": "demo-256-s64",
                "description": display_path(description),
                "descriptionSha256": runner.description_sha256,
                "scene": display_path(scene),
                "sceneSha256": runner.scene_sha256,
                "settings": runner.last_summary["settings"],
                "counts": accepted_counts(runs),
                "runs": runs,
                "timedRuns": 3,
                "medians": summarize_run_times(runs)[0],
                "ranges": summarize_run_times(runs)[1],
            }
            doc = sample_benchmark_measurements()
            doc["measurement"]["device"] = runner.device
            doc["protocol"]["initialCooldownSeconds"] = 0.05
            doc["protocol"]["cooldownSeconds"] = 0.1
            doc["rows"] = [row]
            validate_measurements(doc)
            assert row["medians"]["wallSeconds"] > 0
            assert row["medians"]["raysPerSecond"] == 2000000.0
    finally:
        globals()["wait_for_quiet"] = original_wait
        globals()["sample_reading"] = original_sample
        globals()["AmbientMonitor"] = original_monitor


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = list(sys.argv[1:] if argv is None else argv)
    if args == ["--self-test"]:
        import quiet_gate

        quiet_gate.self_test()
        self_test()
        return 0
    print(__doc__)
    return 0


if __name__ == "__main__":
    sys.exit(main())
