r"""Check a cargo-llvm-cov JSON summary against the testing guide's floors.

Run the measurement first:

    cargo llvm-cov --workspace --json --summary-only \
        --output-path target/coverage.json \
        --ignore-filename-regex '(^|/)(tests|target|\.cargo)/'

Then check it:

    python3 scripts/check_coverage.py target/coverage.json

Each crate has a line floor. The overall figure covers the gated crates only;
the GPU crate is reported but not gated, because its device setup and ray-query
paths need a driver that CI cannot promise and the WGSL is not instrumented.

A report with no files, or with no lines for a gated crate, is a failure. An
empty report must not pass as 100 per cent.
"""

import json
import sys

# Crate path prefix, display name and the line floor. None reports only.
CRATES = [
    ("/crates/core/", "tandoor-core", 95.0),
    ("/crates/tandoor/", "tandoor", 90.0),
    ("/crates/cli/", "tandoor-cli", 90.0),
    ("/crates/gpu/", "tandoor-gpu", None),
]

# The gated crates together must also pass this overall line floor.
WORKSPACE_FLOOR = 90.0


def percent(covered, total):
    return 100.0 * covered / total


def check(report, verbose=True):
    """Return 0 when every floor passes, 1 when one fails."""
    lines = {}
    for data in report.get("data", []):
        for file in data.get("files", []):
            summary = file["summary"]["lines"]
            lines[file["filename"]] = {
                "covered": summary["covered"],
                "count": summary["count"],
            }

    if not lines:
        print("the coverage report has no files", file=sys.stderr)
        return 1

    rows = []
    gated_covered = 0
    gated_total = 0
    failed = False
    for prefix, name, floor in CRATES:
        covered = total = 0
        for filename, counts in lines.items():
            if prefix in filename:
                covered += counts["covered"]
                total += counts["count"]
        rows.append((name, covered, total, floor))
        if floor is not None:
            gated_covered += covered
            gated_total += total
            if total == 0:
                print(
                    f"{name}: the report has no lines for this gated crate",
                    file=sys.stderr,
                )
                failed = True
            elif percent(covered, total) < floor:
                failed = True

    if gated_total == 0:
        print("the gated crates have no lines in the report", file=sys.stderr)
        failed = True
    elif percent(gated_covered, gated_total) < WORKSPACE_FLOOR:
        failed = True

    if verbose:
        print(f"{'crate':<18}{'lines':>8}{'covered':>10}{'coverage':>10}{'floor':>8}  result")
        for name, covered, total, floor in rows:
            if floor is None:
                share = percent(covered, total) if total else 0.0
                result = "report only"
                shown = "-"
            else:
                share = percent(covered, total) if total else 0.0
                result = "pass" if total and share >= floor else "FAIL"
                shown = f"{floor:.1f}%"
            print(f"{name:<18}{total:>8}{covered:>10}{share:>9.1f}%{shown:>8}  {result}")

        share = percent(gated_covered, gated_total) if gated_total else 0.0
        result = "pass" if gated_total and share >= WORKSPACE_FLOOR else "FAIL"
        print(
            f"{'gated workspace':<18}{gated_total:>8}{gated_covered:>10}"
            f"{share:>9.1f}%{WORKSPACE_FLOOR:>7.1f}%  {result}"
        )

    return 1 if failed else 0


def main(path):
    try:
        with open(path, encoding="utf-8") as handle:
            report = json.load(handle)
    except (OSError, json.JSONDecodeError) as error:
        print(f"could not read the coverage summary from {path}: {error}", file=sys.stderr)
        return 2
    return check(report)


def self_test():
    def report(entries):
        return {
            "data": [
                {
                    "files": [
                        {
                            "filename": f"/x/{prefix}src/a.rs",
                            "summary": {
                                "lines": {"count": count, "covered": covered}
                            },
                        }
                        for prefix, count, covered in entries
                    ]
                }
            ]
        }

    passing = report(
        [
            ("crates/core/", 100, 100),
            ("crates/tandoor/", 100, 100),
            ("crates/cli/", 100, 100),
            ("crates/gpu/", 10, 1),
        ]
    )
    below = report(
        [
            ("crates/core/", 100, 90),
            ("crates/tandoor/", 100, 100),
            ("crates/cli/", 100, 100),
        ]
    )
    zero = report(
        [
            ("crates/core/", 0, 0),
            ("crates/tandoor/", 100, 100),
            ("crates/cli/", 100, 100),
        ]
    )
    gpu_only = report([("crates/gpu/", 10, 10)])

    cases = [(passing, 0), (below, 1), (zero, 1), (gpu_only, 1), ({}, 1)]
    for report_value, expected in cases:
        code = check(report_value, verbose=False)
        if code != expected:
            print(
                f"self-test failed: expected {expected}, got {code} for {report_value}",
                file=sys.stderr,
            )
            return 1
    print("self-test passed")
    return 0


if __name__ == "__main__":
    if "--self-test" in sys.argv[1:]:
        sys.exit(self_test())
    source = sys.argv[1] if len(sys.argv) > 1 else "target/coverage.json"
    sys.exit(main(source))
