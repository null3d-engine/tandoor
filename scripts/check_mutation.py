"""Report cargo-mutants' outcome and enforce the mutation score floor.

Run the mutants first, from the workspace root:

    cargo mutants --package tandoor-core --no-times

Then check the result:

    python3 scripts/check_mutation.py mutants.out/outcomes.json

CI splits the run into parts. Each part checks only that its run worked, and
the last job joins the outcomes of every part into one score:

    python3 scripts/check_mutation.py --step-status "$STATUS"
    python3 scripts/check_mutation.py --parts 104 mutants/*/outcomes.json

The score counts caught mutants over viable mutants. An unviable mutant does
not build and says nothing about the tests, so it leaves the denominator. A
timeout stays in the denominator but is not a catch, so a hanging mutant lowers
the score. Surviving mutants are printed with their file, line and the change
the mutation makes.

A report with no mutants, or with no viable mutants, is a failure. An empty
report must not pass as 100 per cent. A cargo-mutants step that failed for a
reason other than surviving mutants (exit 2) or a timeout (exit 3) is also a
failure. So is a joined score with a part missing, or a part that did not reach
its end.
"""

import argparse
import json
import sys
import tempfile
from pathlib import Path

DEFAULT_FLOOR = 90.0

# cargo-mutants exit codes that still carry a usable report: all caught,
# surviving mutants, or a test timeout. Any other code is an infrastructure
# failure (bad arguments, a failing baseline, a broken diff, an internal error).
ALLOWED_STEP_STATUS = {0, 2, 3}

COUNTS = ("total_mutants", "caught", "missed", "timeout", "unviable")


def step_worked(status):
    """Return 0 when cargo-mutants ended with a usable report, 1 when it did not."""
    if status in ALLOWED_STEP_STATUS:
        return 0
    print(
        f"cargo-mutants failed with exit code {status}; "
        "that is not surviving mutants or a timeout",
        file=sys.stderr,
    )
    return 1


def join(reports):
    """Add the outcomes of the parts of one run."""
    joined = {name: sum(report[name] for report in reports) for name in COUNTS}
    joined["outcomes"] = [
        outcome for report in reports for outcome in report.get("outcomes", [])
    ]
    return joined


def check(report, floor, verbose=True):
    """Return 0 when the score passes, 1 when it fails or the report is unusable."""
    total = report["total_mutants"]
    caught = report["caught"]
    missed = report["missed"]
    timeout = report["timeout"]
    unviable = report["unviable"]
    viable = total - unviable

    if total == 0:
        print("the mutation report has no mutants", file=sys.stderr)
        return 1
    if viable == 0:
        print("the mutation report has no viable mutants", file=sys.stderr)
        return 1

    score = 100.0 * caught / viable
    if verbose:
        print(
            f"{total} mutants: {caught} caught, {missed} missed, "
            f"{timeout} timed out, {unviable} unviable"
        )
        print(f"mutation score: {score:.1f}% over {viable} viable mutants (floor {floor:.1f}%)")

        survivors = []
        for outcome in report.get("outcomes", []):
            summary = outcome["summary"]
            if summary not in ("MissedMutant", "Timeout"):
                continue
            mutant = outcome["scenario"]["Mutant"]
            survivors.append((mutant["name"], summary))

        if survivors:
            print("\nsurviving mutants:")
            print(f"{'file:line':<40} change")
            for name, summary in survivors:
                location, _, change = name.partition(": ")
                print(f"{location:<40} {change}")
                if summary == "Timeout":
                    print(f"{'':<40} (timed out)")
        else:
            print("no surviving mutants")

    return 0 if score >= floor else 1


def main(paths, floor, parts=None):
    if parts is not None and len(paths) != parts:
        print(f"expected the outcomes of {parts} parts, found {len(paths)}", file=sys.stderr)
        return 1
    reports = []
    for path in paths:
        try:
            with open(path, encoding="utf-8") as handle:
                report = json.load(handle)
        except (OSError, json.JSONDecodeError) as error:
            print(f"could not read the mutation outcomes from {path}: {error}", file=sys.stderr)
            return 2
        if report.get("end_time") is None:
            print(f"{path}: the run did not reach its end", file=sys.stderr)
            return 1
        reports.append(report)
    return check(join(reports), floor)


def self_test():
    def report(total, caught, missed=0, timeout=0, unviable=0, end_time="2026-01-01"):
        return {
            "total_mutants": total,
            "caught": caught,
            "missed": missed,
            "timeout": timeout,
            "unviable": unviable,
            "end_time": end_time,
            "outcomes": [],
        }

    cases = [
        ([report(10, 10)], 0),
        ([report(10, 9, missed=1)], 0),
        ([report(10, 8, missed=2)], 1),
        ([report(10, 8, missed=1, timeout=1)], 1),
        ([report(10, 9, unviable=1, missed=1)], 0),
        ([report(0, 0)], 1),
        ([report(5, 0, unviable=5)], 1),
        # The parts share one score: a weak part can stand beside a strong one.
        ([report(10, 8, missed=2), report(10, 10)], 0),
        ([report(10, 8, missed=2), report(10, 9, missed=1)], 1),
    ]
    for reports, expected in cases:
        code = check(join(reports), DEFAULT_FLOOR, verbose=False)
        if code != expected:
            print(
                f"self-test failed: expected {expected}, got {code} for {reports}",
                file=sys.stderr,
            )
            return 1

    for status, expected in [(0, 0), (2, 0), (3, 0), (1, 1), (4, 1), (101, 1)]:
        if step_worked(status) != expected:
            print(f"self-test failed: exit code {status} must give {expected}", file=sys.stderr)
            return 1

    with tempfile.TemporaryDirectory() as folder:

        def saved(name, content):
            path = Path(folder) / name
            path.write_text(json.dumps(content), encoding="utf-8")
            return str(path)

        whole = saved("whole.json", report(10, 10))
        stopped = saved("stopped.json", report(10, 10, end_time=None))
        files = [
            ([whole, whole], 2, 0),
            ([whole], 2, 1),
            ([whole, stopped], 2, 1),
            ([str(Path(folder) / "missing.json")], None, 2),
        ]
        for paths, parts, expected in files:
            code = main(paths, DEFAULT_FLOOR, parts)
            if code != expected:
                print(
                    f"self-test failed: expected {expected}, got {code} for {paths}",
                    file=sys.stderr,
                )
                return 1

    print("self-test passed")
    return 0


def arguments():
    parser = argparse.ArgumentParser(description="Check the outcome of a mutation run.")
    parser.add_argument("reports", nargs="*", default=["mutants.out/outcomes.json"])
    parser.add_argument("--floor", type=float, default=DEFAULT_FLOOR)
    parser.add_argument("--parts", type=int, help="the number of reports that must exist")
    parser.add_argument(
        "--step-status", type=int, help="only judge this exit code of cargo-mutants"
    )
    parser.add_argument("--self-test", action="store_true")
    return parser.parse_args()


if __name__ == "__main__":
    options = arguments()
    if options.self_test:
        sys.exit(self_test())
    if options.step_status is not None:
        sys.exit(step_worked(options.step_status))
    sys.exit(main(options.reports, options.floor, options.parts))
