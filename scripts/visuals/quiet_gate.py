#!/usr/bin/env python3
"""Read the machine's ambient load and decide whether a timing run may start.

A timing run needs an idle machine. A build, a browser, a test or another GPU
bake moves the measured time and hides the bake's own cost. The gate reads
three signals: the one-minute load average, the GPU utilisation reported by the
accelerator driver, and the running processes. It passes when the load is at or
below the load limit, the GPU utilisation is at or below the GPU limit, and no
user process is heavy. System daemons are recorded separately and do not fail
the gate, because the operating system runs them on any idle machine.

A reading is a JSON object with the load averages, the GPU utilisation, the
heavy user processes and the busy system daemons. The module is also a command:

    python3 scripts/visuals/quiet_gate.py
    python3 scripts/visuals/quiet_gate.py --wait 180 --cooldown 60
    python3 scripts/visuals/quiet_gate.py --self-test

By default the command prints one reading and its decision, and exits 0 when
the gate passes and 1 when it does not. With ``--wait`` it waits through a
cooldown and polls until the gate passes or the settle budget runs out; it then
exits 0 with the reading, or 75 when the quiet window did not arrive.

The GPU reading needs macOS's ``ioreg``. When the reading is unavailable the
gate does not pass, because a timing run must know that the GPU is idle.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import threading
import time
from dataclasses import dataclass
from typing import Dict, Iterable, List, Optional, Sequence, Tuple

DEFAULT_MAX_LOAD1 = 5.0
DEFAULT_MAX_GPU_UTIL = 10
DEFAULT_POLL_SECONDS = 15.0
DEFAULT_COOLDOWN_SECONDS = 60.0
DEFAULT_SETTLE_BUDGET_SECONDS = 180.0

EXIT_GATE_FAILED = 1
EXIT_QUIET_LOST = 75

GPU_PATTERN = re.compile(r'"Device Utilization %"\s*=\s*(\d+)')

# Processes that the operating system runs on any idle machine. A busy entry
# is recorded as a system daemon and does not fail the gate.
SYSTEM_DAEMON_NAMES = frozenset(
    {
        "fseventsd",
        "launchd",
        "fontd",
        "XprotectService",
        "XProtectUpdateService",
        "XProtectBridgeService",
        "duetexpertd",
        "syspolicyd",
        "mds",
        "mds_stores",
        "corespotlightd",
        "spotlightknowledged",
        "Spotlight",
        "mdworker",
        "mdworker_shared",
        "distnoted",
        "bluetoothd",
        "MTLCompilerService",
        "SkyLight",
    }
)

SYSTEM_DAEMON_PARENTS = frozenset(
    {
        "mds",
        "mds_stores",
        "corespotlightd",
        "spotlightknowledged",
        "Spotlight",
        "mdworker",
        "mdworker_shared",
        "fseventsd",
        "XprotectService",
        "XprotectUpdateService",
        "XprotectBridgeService",
        "syspolicyd",
        "duetexpertd",
    }
)

# File-system scans and archive tools. A system-user copy owned by a system
# daemon is part of macOS maintenance; any other heavy copy is user load.
SYSTEM_SCAN_COMMANDS = frozenset(
    {"find", "du", "grep", "egrep", "fgrep", "rg", "ugrep", "rsync", "tar"}
)

# Binaries whose work is a timing run or a test of the baker, whatever their
# CPU share. A matching process always fails the gate. Cargo ends the name of
# each test binary with a hash of 16 digits.
HEAVY_PROCESS_PATTERN = re.compile(
    r"^(?:tandoor.*|Blender|blender|cargo|clippy|clippy-driver|rustc|"
    r"shader-build|\w+-[0-9a-f]{16})$"
)

SCRIPT_NAMES = frozenset({"node", "bun"})
SHELL_NAMES = frozenset(
    {"bash", "zsh", "sh", "caffeinate", "ioreg", "ps", "awk", "sleep", "sysctl"}
)

SYSTEM_BUSY_CPU_PERCENT = 20.0
HEAVY_CPU_PERCENT = 20.0
SCRIPT_HEAVY_CPU_PERCENT = 10.0


@dataclass(frozen=True)
class GateThresholds:
    """The limits a quiet timing run needs."""

    max_load1: float = DEFAULT_MAX_LOAD1
    max_gpu_util: int = DEFAULT_MAX_GPU_UTIL

    def as_dict(self) -> Dict[str, object]:
        return {
            "maxLoad1": self.max_load1,
            "maxAmbientGpuUtil": self.max_gpu_util,
            "rule": (
                "one-minute load average at or below "
                f"{self.max_load1:g}; ambient GPU utilisation at or below "
                f"{self.max_gpu_util} per cent; no heavy user process; "
                "system daemons recorded separately"
            ),
        }


def iso_utc(timestamp: Optional[float] = None) -> str:
    """Format an epoch time as UTC ISO 8601, to the second."""
    value = time.time() if timestamp is None else timestamp
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(value))


def command_output(command: Sequence[str], timeout: float = 10.0) -> str:
    """Run a command and return its standard output, or an empty string."""
    try:
        result = subprocess.run(
            list(command),
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            timeout=timeout,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return ""
    return result.stdout.decode("utf-8", "replace")


def parse_gpu_utilization(text: str) -> Optional[int]:
    """Return the first accelerator utilisation percentage in an ioreg dump."""
    match = GPU_PATTERN.search(text)
    if match is None:
        return None
    return int(match.group(1))


def read_gpu_utilization() -> Optional[int]:
    """Read the accelerator utilisation percentage, or None when unavailable."""
    text = command_output(
        ["ioreg", "-r", "-d", "1", "-c", "IOAccelerator", "-w", "0"]
    )
    return parse_gpu_utilization(text)


def read_load_average() -> Tuple[float, float, float]:
    """Read the one, five and fifteen minute load averages."""
    try:
        one, five, fifteen = os.getloadavg()
        return float(one), float(five), float(fifteen)
    except OSError:
        pass
    text = command_output(["sysctl", "-n", "vm.loadavg"]).strip().strip("{} ").split()
    try:
        return float(text[0]), float(text[1]), float(text[2])
    except (ValueError, IndexError):
        raise RuntimeError("cannot read the load average")


def _ancestors_in(processes: Dict[int, dict], pid: int) -> Iterable[str]:
    parent = processes[pid]["ppid"]
    depth = 0
    while parent > 1 and depth < 64:
        record = processes.get(parent)
        if record is None:
            return
        yield record["name"]
        parent = record["ppid"]
        depth += 1


def _excluded_subtree(processes: Dict[int, dict], exclude_pids: Iterable[int]) -> set:
    roots = set(exclude_pids)
    excluded = set(roots)
    if not roots:
        return excluded
    for pid in processes:
        parent = processes[pid]["ppid"]
        depth = 0
        while parent > 1 and depth < 64:
            if parent in roots:
                excluded.add(pid)
                break
            record = processes.get(parent)
            if record is None:
                break
            parent = record["ppid"]
            depth += 1
    return excluded


def parse_process_scan(
    text: str, exclude_pids: Sequence[int] = ()
) -> Dict[str, List[dict]]:
    """Classify a ``ps`` listing into heavy user processes and busy daemons.

    The ps listing uses the columns ``uid=,pid=,ppid=,%cpu=,args=``. A process
    in a subtree rooted at one of ``exclude_pids`` is the measured job itself
    and is skipped, so a bake does not fail its own gate.
    """
    processes: Dict[int, dict] = {}
    order: List[int] = []
    for line in text.splitlines():
        fields = line.split(None, 4)
        if len(fields) < 5:
            continue
        try:
            uid = int(fields[0])
            pid = int(fields[1])
            ppid = int(fields[2])
            cpu = float(fields[3])
        except ValueError:
            continue
        args = fields[4].strip()
        if not args:
            continue
        raw = args.split()[0]
        parenthesised = raw.startswith("(") and raw.endswith(")")
        name = raw.rsplit("/", 1)[-1].strip("()")
        if not name:
            continue
        processes[pid] = {
            "uid": uid,
            "pid": pid,
            "ppid": ppid,
            "cpu": cpu,
            "name": name,
            "parenthesised": parenthesised,
        }
        order.append(pid)

    excluded = _excluded_subtree(processes, exclude_pids)
    heavy: List[dict] = []
    system_busy: List[dict] = []

    for pid in order:
        record = processes[pid]
        name = record["name"]
        cpu = record["cpu"]

        if name.startswith("WindowServer") or name in SYSTEM_DAEMON_NAMES:
            if cpu >= SYSTEM_BUSY_CPU_PERCENT:
                system_busy.append({"name": name, "cpu": round(cpu, 1)})
            continue

        if name in SYSTEM_SCAN_COMMANDS:
            ancestor_names = list(_ancestors_in(processes, pid))
            owned_by_daemon = record["ppid"] == 1 or any(
                ancestor in SYSTEM_DAEMON_PARENTS
                or ancestor.startswith("WindowServer")
                for ancestor in ancestor_names
            )
            if record["uid"] < 500 and (owned_by_daemon or record["parenthesised"]):
                if cpu >= SYSTEM_BUSY_CPU_PERCENT:
                    system_busy.append({"name": name, "cpu": round(cpu, 1)})
                continue

        if pid in excluded:
            continue

        flagged = False
        if HEAVY_PROCESS_PATTERN.match(name):
            flagged = True
        elif name in SCRIPT_NAMES and cpu >= SCRIPT_HEAVY_CPU_PERCENT:
            flagged = True
        elif cpu >= HEAVY_CPU_PERCENT and name not in SHELL_NAMES:
            flagged = True
        if flagged:
            heavy.append({"name": name, "cpu": round(cpu, 1)})

    def by_load(entries: List[dict]) -> List[dict]:
        return sorted(entries, key=lambda entry: (-entry["cpu"], entry["name"]))

    return {"heavy": by_load(heavy), "systemBusy": by_load(system_busy)}


def read_process_scan(
    exclude_pids: Sequence[int] = (),
) -> Dict[str, object]:
    """Read the running processes and classify them."""
    text = command_output(["ps", "-axo", "uid=,pid=,ppid=,%cpu=,args="])
    if not text:
        return {
            "heavy": [],
            "systemBusy": [],
            "error": "the process scan returned no rows",
        }
    result = parse_process_scan(text, exclude_pids=exclude_pids)
    result["error"] = None
    return result


def sample_reading(exclude_pids: Sequence[int] = ()) -> Dict[str, object]:
    """Take one reading of the machine's ambient load."""
    load1, load5, load15 = read_load_average()
    gpu = read_gpu_utilization()
    scan = read_process_scan(exclude_pids)
    reading: Dict[str, object] = {
        "at": iso_utc(),
        "load1": round(load1, 2),
        "load5": round(load5, 2),
        "load15": round(load15, 2),
        "gpuUtil": gpu,
        "heavy": scan["heavy"],
        "systemBusy": scan["systemBusy"],
    }
    if scan.get("error"):
        reading["scanError"] = scan["error"]
    return reading


def format_processes(entries: Iterable[dict]) -> str:
    """Format process entries for a log line."""
    rendered = [f"{entry['name']}({entry['cpu']:.0f}%)" for entry in entries]
    return " ".join(rendered) if rendered else "none"


def evaluate_gate(
    reading: Dict[str, object],
    thresholds: Optional[GateThresholds] = None,
) -> Dict[str, object]:
    """Decide whether a reading passes the gate, with the reasons it fails."""
    limits = thresholds or GateThresholds()
    load1 = reading.get("load1")
    load_ok = (
        isinstance(load1, (int, float))
        and not isinstance(load1, bool)
        and float(load1) <= limits.max_load1
    )
    gpu = reading.get("gpuUtil")
    gpu_ok = (
        isinstance(gpu, int)
        and not isinstance(gpu, bool)
        and gpu <= limits.max_gpu_util
    )
    heavy = reading.get("heavy") or []
    scan_error = reading.get("scanError")
    heavy_ok = not heavy and not scan_error

    reasons: List[str] = []
    if not load_ok:
        reasons.append(f"load1 {load1} above {limits.max_load1:g}")
    if not gpu_ok:
        if gpu is None:
            reasons.append("ambient GPU utilisation unavailable")
        else:
            reasons.append(
                f"ambient GPU utilisation {gpu} per cent above "
                f"{limits.max_gpu_util} per cent"
            )
    if heavy:
        reasons.append("heavy processes: " + format_processes(heavy))
    if scan_error:
        reasons.append(f"process scan failed: {scan_error}")

    return {
        "passed": load_ok and gpu_ok and heavy_ok,
        "loadOk": load_ok,
        "gpuOk": gpu_ok,
        "heavyOk": heavy_ok,
        "reasons": reasons,
    }


def probe_gate(
    thresholds: Optional[GateThresholds] = None,
) -> Tuple[Dict[str, object], Dict[str, object]]:
    """Take one reading and evaluate it."""
    limits = thresholds or GateThresholds()
    reading = sample_reading()
    return reading, evaluate_gate(reading, limits)


def describe_gate(
    reading: Dict[str, object], decision: Dict[str, object]
) -> str:
    """Describe a gate check for a log line."""
    gpu = reading.get("gpuUtil")
    return (
        f"load1={reading.get('load1')} "
        f"load=[{reading.get('load5')} {reading.get('load15')}] "
        f"gpu={gpu if gpu is not None else 'unavailable'} "
        f"heavy=[{format_processes(reading.get('heavy') or [])}] "
        f"system_busy=[{format_processes(reading.get('systemBusy') or [])}] "
        f"passed={'yes' if decision.get('passed') else 'no'} "
        f"reasons=[{', '.join(decision.get('reasons') or []) or 'none'}]"
    )


def wait_for_quiet(
    thresholds: Optional[GateThresholds] = None,
    *,
    cooldown_seconds: float = 0.0,
    settle_budget_seconds: float = DEFAULT_SETTLE_BUDGET_SECONDS,
    poll_seconds: float = DEFAULT_POLL_SECONDS,
    log=None,
    probe=None,
    sleep_fn=time.sleep,
    monotonic_fn=time.monotonic,
) -> Tuple[Dict[str, object], Dict[str, object]]:
    """Wait through a cooldown, then poll until the gate passes or time runs out.

    Returns the last reading and its decision. The caller decides from
    ``decision["passed"]``; a false decision after the budget means the quiet
    window did not arrive.
    """
    limits = thresholds or GateThresholds()
    probe_fn = probe or (lambda: probe_gate(limits))

    if cooldown_seconds > 0:
        if log is not None:
            log(f"quiet gate: cooldown {cooldown_seconds:g} s")
        sleep_fn(float(cooldown_seconds))

    start = monotonic_fn()
    deadline = start + settle_budget_seconds
    attempt = 0
    while True:
        attempt += 1
        reading, decision = probe_fn()
        elapsed = monotonic_fn() - start
        if log is not None:
            log(f"quiet gate: attempt {attempt} elapsed {elapsed:.0f} s {describe_gate(reading, decision)}")
        if decision["passed"]:
            return reading, decision
        if elapsed >= settle_budget_seconds:
            return reading, decision
        remaining = deadline - monotonic_fn()
        sleep_seconds = min(float(poll_seconds), max(0.0, remaining))
        if sleep_seconds > 0:
            sleep_fn(sleep_seconds)


def summarize_ambient(
    *,
    load1_samples: Sequence[float],
    gpu_samples: Sequence[Optional[int]],
    heavy: Sequence[dict],
    system_busy: Sequence[dict],
    thresholds: Optional[GateThresholds] = None,
    scan_error: Optional[str] = None,
) -> Dict[str, object]:
    """Summarise the ambient readings taken while a measured process ran."""
    limits = thresholds or GateThresholds()
    loads = [float(value) for value in load1_samples]
    load1_max = round(max(loads), 2) if loads else 0.0
    gpus = [int(value) for value in gpu_samples if value is not None]
    gpu_max = max(gpus) if gpus else None
    load_affected = (
        load1_max > limits.max_load1 or bool(heavy) or bool(scan_error)
    )
    summary: Dict[str, object] = {
        "sampleCount": len(loads),
        "load1Max": load1_max,
        "gpuUtilMax": gpu_max,
        "heavy": sorted(heavy, key=lambda entry: (-entry["cpu"], entry["name"])),
        "systemBusy": sorted(
            system_busy, key=lambda entry: (-entry["cpu"], entry["name"])
        ),
        "ambientLoadOk": load1_max <= limits.max_load1,
        "heavyOk": not heavy and not scan_error,
        "loadAffected": load_affected,
    }
    if scan_error:
        summary["scanError"] = scan_error
    return summary


class AmbientMonitor:
    """Sample the ambient load on a background thread while a run executes.

    The measured process's own subtree is excluded from the process scan, so
    its CPU share is not mistaken for ambient load. GPU utilisation during the
    run is recorded for information only; a running bake drives it high.
    """

    def __init__(
        self,
        thresholds: Optional[GateThresholds] = None,
        *,
        interval: float = 5.0,
        process_interval: float = 15.0,
        exclude_pids: Sequence[int] = (),
    ) -> None:
        self.thresholds = thresholds or GateThresholds()
        self.interval = float(interval)
        self.process_interval = float(process_interval)
        self.exclude_pids = tuple(int(pid) for pid in exclude_pids)
        self._stop = threading.Event()
        self._thread: Optional[threading.Thread] = None
        self._summary: Optional[Dict[str, object]] = None

    def start(self) -> "AmbientMonitor":
        self._stop.clear()
        self._thread = threading.Thread(target=self._loop, daemon=True)
        self._thread.start()
        return self

    def stop(self) -> Dict[str, object]:
        self._stop.set()
        if self._thread is not None:
            self._thread.join()
            self._thread = None
        if self._summary is None:
            return summarize_ambient(
                load1_samples=[],
                gpu_samples=[],
                heavy=[],
                system_busy=[],
                thresholds=self.thresholds,
            )
        return self._summary

    def _loop(self) -> None:
        loads: List[float] = []
        gpus: List[Optional[int]] = []
        heavy: Dict[str, float] = {}
        system_busy: Dict[str, float] = {}
        scan_error: Optional[str] = None
        next_scan = time.monotonic()
        while True:
            try:
                load1, _, _ = read_load_average()
                loads.append(load1)
            except RuntimeError as error:
                scan_error = str(error)
            gpus.append(read_gpu_utilization())
            now = time.monotonic()
            if now >= next_scan:
                scan = read_process_scan(self.exclude_pids)
                if scan.get("error"):
                    scan_error = str(scan["error"])
                for entry in scan["heavy"]:
                    name = entry["name"]
                    heavy[name] = max(heavy.get(name, 0.0), float(entry["cpu"]))
                for entry in scan["systemBusy"]:
                    name = entry["name"]
                    system_busy[name] = max(
                        system_busy.get(name, 0.0), float(entry["cpu"])
                    )
                next_scan = now + self.process_interval
            if self._stop.wait(self.interval):
                break
        self._summary = summarize_ambient(
            load1_samples=loads,
            gpu_samples=gpus,
            heavy=[
                {"name": name, "cpu": round(cpu, 1)}
                for name, cpu in heavy.items()
            ],
            system_busy=[
                {"name": name, "cpu": round(cpu, 1)}
                for name, cpu in system_busy.items()
            ],
            thresholds=self.thresholds,
            scan_error=scan_error,
        )


def self_test() -> None:
    """Prove the GPU parser, process classifier and gate decision."""
    assert parse_gpu_utilization('"Device Utilization %"=47\n') == 47
    assert parse_gpu_utilization('"Device Utilization %" = 3') == 3
    assert parse_gpu_utilization('"Device Utilization %"=100\n"Device Utilization %"=4') == 100
    assert parse_gpu_utilization("no accelerator") is None

    ps_text = "\n".join(
        [
            "501 10 1 12.5 /opt/node/bin/node worker.js",
            "501 11 1 3.0 /opt/node/bin/node idle.js",
            "501 12 1 25.0 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "501 13 1 55.0 /bin/bash -c build",
            "501 14 1 0.0 /opt/tandoor/target/release/tandoor bake room.glb",
            "501 15 14 99.0 /opt/tandoor/target/release/tandoor worker",
            "0 20 1 45.0 /System/Library/PrivateFrameworks/SkyLight/WindowServer",
            "0 21 1 30.0 /System/Library/Frameworks/CoreServices.framework/mds_stores",
            "0 22 21 35.0 /usr/bin/find /Users",
            "501 23 1 22.0 /usr/bin/find /home/tester/project",
            "501 24 1 0.0 /Applications/Blender.app/Contents/MacOS/Blender --background",
            "0 25 1 9.0 /usr/sbin/bluetoothd",
            "501 26 1 0.0 target/debug/deps/hit_parity-0123456789abcdef --exact",
            "501 27 1 0.0 /usr/bin/hit_parity-viewer",
        ]
    )
    scan = parse_process_scan(ps_text)
    heavy_names = [entry["name"] for entry in scan["heavy"]]
    assert "tandoor" in heavy_names, heavy_names
    assert "Blender" in heavy_names, heavy_names
    assert "node" in heavy_names, heavy_names
    assert "Google" in heavy_names or "Google Chrome" in heavy_names, heavy_names
    assert "find" in heavy_names, heavy_names
    assert "bash" not in heavy_names, heavy_names
    assert "hit_parity-0123456789abcdef" in heavy_names, heavy_names
    assert "hit_parity-viewer" not in heavy_names, heavy_names
    node_entries = [e for e in scan["heavy"] if e["name"] == "node"]
    assert len(node_entries) == 1 and node_entries[0]["cpu"] == 12.5, node_entries
    system_names = [entry["name"] for entry in scan["systemBusy"]]
    assert "WindowServer" in system_names, system_names
    assert "mds_stores" in system_names, system_names
    assert "find" in system_names, system_names
    assert "bluetoothd" not in system_names, system_names

    child_scan = parse_process_scan(ps_text, exclude_pids=[14])
    assert "tandoor" not in [entry["name"] for entry in child_scan["heavy"]]

    thresholds = GateThresholds()
    quiet = {
        "at": "2026-12-27T00:00:00Z",
        "load1": 1.5,
        "load5": 2.0,
        "load15": 2.5,
        "gpuUtil": 3,
        "heavy": [],
        "systemBusy": [{"name": "WindowServer", "cpu": 45.0}],
    }
    passed = evaluate_gate(quiet, thresholds)
    assert passed["passed"] is True, passed
    assert passed["loadOk"] and passed["gpuOk"] and passed["heavyOk"]

    busy_load = dict(quiet, load1=5.01)
    assert evaluate_gate(busy_load, thresholds)["loadOk"] is False
    at_limit = dict(quiet, load1=5.0, gpuUtil=10)
    assert evaluate_gate(at_limit, thresholds)["passed"] is True
    busy_gpu = dict(quiet, gpuUtil=11)
    assert evaluate_gate(busy_gpu, thresholds)["gpuOk"] is False
    no_gpu = dict(quiet, gpuUtil=None)
    assert evaluate_gate(no_gpu, thresholds)["passed"] is False
    busy_process = dict(quiet, heavy=[{"name": "claude", "cpu": 25.0}])
    assert evaluate_gate(busy_process, thresholds)["heavyOk"] is False
    scan_failed = dict(quiet, scanError="ps failed")
    assert evaluate_gate(scan_failed, thresholds)["passed"] is False

    summary = summarize_ambient(
        load1_samples=[1.2, 2.4, 5.5],
        gpu_samples=[0, 99, None],
        heavy=[],
        system_busy=[{"name": "WindowServer", "cpu": 40.0}],
        thresholds=thresholds,
    )
    assert summary["load1Max"] == 5.5
    assert summary["gpuUtilMax"] == 99
    assert summary["loadAffected"] is True
    assert summary["ambientLoadOk"] is False
    calm = summarize_ambient(
        load1_samples=[1.2, 2.4],
        gpu_samples=[0, 99],
        heavy=[],
        system_busy=[],
        thresholds=thresholds,
    )
    assert calm["loadAffected"] is False and calm["ambientLoadOk"] is True
    heavy_run = summarize_ambient(
        load1_samples=[1.2],
        gpu_samples=[50],
        heavy=[{"name": "cargo", "cpu": 100.0}],
        system_busy=[],
        thresholds=thresholds,
    )
    assert heavy_run["loadAffected"] is True and heavy_run["heavyOk"] is False

    clock = {"now": 100.0}
    sleeps: List[float] = []

    def fake_sleep(seconds: float) -> None:
        sleeps.append(seconds)
        clock["now"] += seconds

    attempts = {"count": 0}
    busy_reading = dict(quiet, load1=9.0)

    def probe():
        attempts["count"] += 1
        if attempts["count"] < 3:
            return busy_reading, evaluate_gate(busy_reading, thresholds)
        return quiet, evaluate_gate(quiet, thresholds)

    reading, decision = wait_for_quiet(
        thresholds,
        cooldown_seconds=60,
        settle_budget_seconds=180,
        poll_seconds=15,
        probe=probe,
        sleep_fn=fake_sleep,
        monotonic_fn=lambda: clock["now"],
    )
    assert decision["passed"] is True and reading is quiet
    assert sleeps == [60.0, 15.0, 15.0], sleeps
    assert attempts["count"] == 3

    clock = {"now": 0.0}
    sleeps = []
    attempt_counter = {"count": 0}

    def always_busy():
        attempt_counter["count"] += 1
        return busy_reading, evaluate_gate(busy_reading, thresholds)

    reading, decision = wait_for_quiet(
        thresholds,
        settle_budget_seconds=30,
        poll_seconds=15,
        probe=always_busy,
        sleep_fn=fake_sleep,
        monotonic_fn=lambda: clock["now"],
    )
    assert decision["passed"] is False
    assert attempt_counter["count"] == 3, attempt_counter
    assert sleeps == [15.0, 15.0], sleeps

    print("quiet_gate self-test passed")


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--max-load", type=float, default=DEFAULT_MAX_LOAD1)
    parser.add_argument("--max-gpu", type=int, default=DEFAULT_MAX_GPU_UTIL)
    parser.add_argument(
        "--cooldown",
        type=float,
        default=0.0,
        help="seconds to wait before the first reading",
    )
    parser.add_argument(
        "--wait",
        type=float,
        default=None,
        metavar="SECONDS",
        help="poll up to this settle budget for the gate to pass",
    )
    parser.add_argument(
        "--poll",
        type=float,
        default=DEFAULT_POLL_SECONDS,
        help="seconds between readings while waiting",
    )
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)

    if args.self_test:
        self_test()
        return 0

    thresholds = GateThresholds(
        max_load1=args.max_load, max_gpu_util=args.max_gpu
    )
    if args.wait is not None:
        reading, decision = wait_for_quiet(
            thresholds,
            cooldown_seconds=args.cooldown,
            settle_budget_seconds=args.wait,
            poll_seconds=args.poll,
        )
    else:
        if args.cooldown > 0:
            time.sleep(args.cooldown)
        reading, decision = probe_gate(thresholds)

    print(
        json.dumps(
            {
                "thresholds": thresholds.as_dict(),
                "reading": reading,
                "decision": decision,
            },
            sort_keys=False,
        )
    )
    if decision["passed"]:
        return 0
    if args.wait is not None:
        return EXIT_QUIET_LOST
    return EXIT_GATE_FAILED


if __name__ == "__main__":
    sys.exit(main())
