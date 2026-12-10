"""Report cargo-mutants' outcome and enforce the mutation score floor.

Run the mutants first, from the workspace root:

    cargo mutants --package tandoor-core --no-times

Then check the result:

    python3 scripts/check_mutation.py mutants.out/outcomes.json 90 \
        --step-status "$MUTANTS_STATUS"

The score counts caught mutants over viable mutants. An unviable mutant does
not build and says nothing about the tests, so it leaves the denominator. A
timeout stays in the denominator but is not a catch, so a hanging mutant lowers
the score. Surviving mutants are printed with their file, line and the change
the mutation makes.

A report with no mutants, or with no viable mutants, is a failure. An empty
report must not pass as 100 per cent. A cargo-mutants step that failed for a
reason other than surviving mutants (exit 2) or a timeout (exit 3) is also a
failure.
"""

import json
import sys

DEFAULT_FLOOR = 90.0

# cargo-mutants exit codes that still carry a usable report: all caught,
# surviving mutants, or a test timeout. Any other code is an infrastructure
# failure (bad arguments, a failing baseline, a broken diff, an internal error).
ALLOWED_STEP_STATUS = {0, 2, 3}


def check(report, floor, step_status=None, verbose=True):
    """Return 0 when the score passes, 1 when it fails or the report is unusable."""
    if step_status is not None and step_status not in ALLOWED_STEP_STATUS:
        print(
            f"cargo-mutants failed with exit code {step_status}; "
            "that is not surviving mutants or a timeout",
            file=sys.stderr,
        )
        return 1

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


def main(path, floor, step_status=None):
    try:
        with open(path, encoding="utf-8") as handle:
            report = json.load(handle)
    except (OSError, json.JSONDecodeError) as error:
        print(f"could not read the mutation outcomes from {path}: {error}", file=sys.stderr)
        return 2
    return check(report, floor, step_status)


def self_test():
    def report(total, caught, missed=0, timeout=0, unviable=0):
        return {
            "total_mutants": total,
            "caught": caught,
            "missed": missed,
            "timeout": timeout,
            "unviable": unviable,
            "outcomes": [],
        }

    cases = [
        (report(10, 10), None, 0),
        (report(10, 9, missed=1), None, 0),
        (report(10, 8, missed=2), None, 1),
        (report(10, 8, missed=1, timeout=1), None, 1),
        (report(10, 9, unviable=1, missed=1), None, 0),
        (report(0, 0), None, 1),
        (report(5, 0, unviable=5), None, 1),
        (report(10, 10), 4, 1),
        (report(10, 9, missed=1), 2, 0),
        (report(10, 9, missed=1), 3, 0),
    ]
    for report_value, status, expected in cases:
        code = check(report_value, DEFAULT_FLOOR, status, verbose=False)
        if code != expected:
            print(
                f"self-test failed: expected {expected}, got {code} for {report_value}",
                file=sys.stderr,
            )
            return 1

    if main("/nonexistent/mutants.json", DEFAULT_FLOOR) != 2:
        print("self-test failed: a missing report must return 2", file=sys.stderr)
        return 1

    print("self-test passed")
    return 0


if __name__ == "__main__":
    if "--self-test" in sys.argv[1:]:
        sys.exit(self_test())

    source = "mutants.out/outcomes.json"
    floor = DEFAULT_FLOOR
    step_status = None
    arguments = sys.argv[1:]
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument == "--step-status" and index + 1 < len(arguments):
            try:
                step_status = int(arguments[index + 1])
            except ValueError:
                print("--step-status must be an integer", file=sys.stderr)
                sys.exit(2)
            index += 2
            continue
        if index == 0:
            source = argument
        elif index == 1:
            floor = float(argument)
        else:
            print(f"unexpected argument {argument}", file=sys.stderr)
            sys.exit(2)
        index += 1

    sys.exit(main(source, floor, step_status))
