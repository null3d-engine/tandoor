"""Check that every CI job has a time limit of at most 20 minutes, and that the
slow tests that nextest starts first exist.

    python3 scripts/check_ci.py

A job without `timeout-minutes` runs for up to six hours before GitHub stops
it, so a missing limit is a fault. A job that only calls another workflow has no
limit of its own; the jobs of the called workflow carry theirs.
"""

import re
import sys
from pathlib import Path

LIMIT_MINUTES = 20
ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github" / "workflows"
NEXTEST = ROOT / ".config" / "nextest.toml"


def jobs(text):
    """Return each job's name with the lines of its own keys, and what cannot be read.

    The reader knows only the plain form of a job: its name alone on a line, two
    spaces in, and its keys four spaces in. Every other form is a fault, so that no
    job can hide from the check.
    """
    found = {}
    errors = []
    inside = False
    current = None
    for number, line in enumerate(text.replace("\r\n", "\n").split("\n"), 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if not line.startswith(" "):
            inside = re.match(r"jobs:\s*(#.*)?$", line) is not None
            if not inside and re.match(r"""["'?]|jobs\b""", line):
                errors.append(f"line {number}: write a plain top-level name: {line.strip()}")
            current = None
            continue
        if not inside:
            continue
        name = re.match(r"  ([A-Za-z_][\w-]*):\s*(#.*)?$", line)
        if name and name[1] not in found:
            current = found.setdefault(name[1], [])
        elif current is not None and re.match(r"    [A-Za-z_][\w-]*:(\s|$)", line):
            current.append(line.strip())
        elif current is None or not line.startswith("     "):
            errors.append(f"line {number}: write a plain job name or key: {line.strip()}")
    return found, errors


def problems(text):
    """Return one line for each job that breaks the rule."""
    found, errors = jobs(text)
    if not found:
        return [*errors, "no jobs were found"]
    for name, keys in found.items():
        values = [key.split(":", 1) for key in keys]
        calls = [value.split("#")[0].strip() for key, value in values if key == "uses"]
        limits = [value.split("#")[0].strip() for key, value in values if key == "timeout-minutes"]
        if calls:
            if not re.fullmatch(r"\./\.github/workflows/[\w-]+\.ya?ml", calls[0]):
                errors.append(f"job {name} calls {calls[0]}, whose limits are not checked here")
            continue
        if len(limits) != 1:
            errors.append(f"job {name} has {len(limits)} timeout-minutes; it needs one")
            continue
        if not re.fullmatch(r"[0-9]+", limits[0]) or not 0 < int(limits[0]) <= LIMIT_MINUTES:
            errors.append(
                f"job {name} has timeout-minutes {limits[0]}; "
                f"the limit is a number from 1 to {LIMIT_MINUTES}"
            )
    return errors


def missing_tests(config, programs):
    """Return a line for each exact test name in the nextest settings that has no test.

    `programs` maps a test program's nextest name to its source. A name belongs to
    the `binary_id(...)` before it. Only the plain form `test(=name)` is known, and
    every other form with an equals sign is a fault.
    """
    errors = []
    program = None
    for match in re.finditer(r"binary_id\(([^)]*)\)|test\(([^)]*=[^)]*)\)", config):
        if match[1] is not None:
            program = match[1]
            continue
        name = re.fullmatch(r"=(\w+)", match[2])
        if not name:
            errors.append(f"write test(=name): {match[0]}")
        elif not re.search(
            rf"^#\[test\]\nfn {name[1]}\(", programs.get(program, ""), re.MULTILINE
        ):
            errors.append(f"{program} has no test {name[1]}")
    return errors


def test_programs():
    """Return the source of each integration test program by its nextest name."""
    found = {}
    for manifest in (ROOT / "crates").glob("*/Cargo.toml"):
        package = re.search(r'^name = "([^"]+)"', manifest.read_text(encoding="utf-8"), re.MULTILINE)
        for file in (manifest.parent / "tests").glob("*.rs"):
            found[f"{package[1]}::{file.stem}"] = file.read_text(encoding="utf-8")
    return found


def main():
    files = sorted([*WORKFLOWS.glob("*.yml"), *WORKFLOWS.glob("*.yaml")])
    if not files:
        print(f"no workflows in {WORKFLOWS}", file=sys.stderr)
        return 1
    failed = False
    for file in files:
        for problem in problems(file.read_text(encoding="utf-8")):
            print(f"{file.name}: {problem}", file=sys.stderr)
            failed = True
    for problem in missing_tests(NEXTEST.read_text(encoding="utf-8"), test_programs()):
        print(f"{NEXTEST.name}: {problem}", file=sys.stderr)
        failed = True
    if not failed:
        print(f"every job in {len(files)} workflows ends within {LIMIT_MINUTES} minutes")
    return 1 if failed else 0


def self_test():
    head = "name: x\non:\n  push:\njobs:\n"
    good = "  a:\n    runs-on: y\n    timeout-minutes: 20\n    steps:\n      - run: z\n"
    long = "    timeout-minutes: 300\n"
    cases = [
        (head + good, 0),
        (head + good + "  # note\n  b:\n    uses: ./.github/workflows/other.yml\n", 0),
        (head + good + "  b:\n    runs-on: y\n    steps:\n      - run: z\n", 1),
        (head + good.replace("20", "21"), 1),
        (head + good.replace("20", "0"), 1),
        (head + good.replace("20", "${{ inputs.limit }}"), 1),
        # A limit on one step does not limit the job.
        (head + "  a:\n    steps:\n      - run: z\n        timeout-minutes: 5\n", 1),
        ("name: x\n", 1),
        (head + good.replace("  a:", "  a: # note"), 0),
        (head + good.replace("20", "²"), 1),
        (head + good.replace("    steps:", "    timeout-minutes: 300\n    steps:"), 1),
        (head + good + "  b:\n    uses: other/repo/.github/workflows/x.yml@v1\n", 1),
        (head + good + "  b:\n    uses: ./.github/workflows/../x.yml\n", 1),
        (head + "  a:\n    name: x\u2028    timeout-minutes: 20\n", 1),
        ((head + good).replace("\n", "\r\n"), 0),
        # Forms of a job that the reader does not know must not pass.
        (head + good + '  "b":\n' + long, 2),
        (head + good + "  b: &x\n" + long, 2),
        (head + good + "  b :\n" + long, 2),
        (head + good + "  ? b\n  :\n" + long, 3),
        (head + good + "  b: {runs-on: y, timeout-minutes: 300}\n", 1),
        (head + good + "  a:\n" + long, 2),
        (head + good + '"jobs":\n  b:\n' + long, 1),
    ]
    for text, expected in cases:
        actual = len(problems(text))
        if actual != expected:
            print(f"self-test failed: expected {expected}, got {actual} for\n{text}", file=sys.stderr)
            return 1
    programs = {"a::x": "#[test]\nfn here() {}\n// fn note()\n", "a::y": "#[test]\nfn there() {}\n"}
    names = [
        ("binary_id(a::x) and (test(=here) or test(_part_))", 0),
        ("binary_id(a::x) and test(=here) or binary_id(a::y) and test(=there)", 0),
        ("binary_id(a::x) and test(=her)", 1),
        ("binary_id(a::x) and test(=note)", 1),
        ("binary_id(a::x) and test(=there)", 1),
        ("binary_id(a::z) and test(=here)", 1),
        ("test(=here)", 1),
        ("binary_id(a::x) and (test(= here) or test(=m::here))", 2),
    ]
    for config, expected in names:
        actual = len(missing_tests(config, programs))
        if actual != expected:
            print(f"self-test failed: expected {expected}, got {actual} for {config}", file=sys.stderr)
            return 1
    print("self-test passed")
    return 0


if __name__ == "__main__":
    sys.exit(self_test() if "--self-test" in sys.argv[1:] else main())
