#!/usr/bin/env python3
"""Draw the measured benchmark rows as an SVG bar chart.

The measurements live beside this script in ``benchmark_measurements.json`` in
the ``tandoor.benchmark`` schema. Each row shows the median and the lowest to
highest range of the accepted timed runs for the trace time, the manifest time
sum and the wall time, with the row's counts and median rays per second.

The reader is strict: it rejects a missing or malformed field, a median or
range that does not match the recorded runs, a failed quiet gate, a dirty
working tree and any other inconsistent record before it draws. Run it from
the repository root:

    python3 scripts/visuals/benchmark_chart.py
    python3 scripts/visuals/benchmark_chart.py --self-test
"""

from __future__ import annotations

import argparse
import hashlib
import html
import json
import math
import sys
from pathlib import Path
from typing import List, Optional, Sequence

import benchmark_common as common
from benchmark_common import SchemaError, validate_measurements

ROOT = common.ROOT
MEASUREMENTS = ROOT / "scripts" / "visuals" / "benchmark_measurements.json"
OUTPUT = ROOT / "docs" / "images" / "reference" / "performance.svg"

WIDTH = 960
FONT = "system-ui, -apple-system, Segoe UI, sans-serif"
TEXT_COLOUR = "#1f2933"
MUTED_COLOUR = "#52606d"
GRID_COLOUR = "#d9e2ec"
TRACK_COLOUR = "#eef2f7"
WHISKER_COLOUR = "#1f2933"

MEASURES = (
    ("traceSeconds", "Trace time", "#0b6e63"),
    ("manifestSeconds", "Manifest time sum", "#9a5b00"),
    ("wallSeconds", "Wall time", "#1d4ed8"),
)

CHART_LEFT = 176.0
CHART_RIGHT = 768.0
ROW_TOP = 120.0
ROW_HEIGHT = 152.0
BAR_HEIGHT = 22.0
BAR_STEP = 32.0


def fail(message: str) -> None:
    print(f"benchmark_chart: {message}", file=sys.stderr)
    raise SystemExit(1)


def text(
    x: float,
    y: float,
    content: str,
    *,
    size: int = 12,
    fill: str = MUTED_COLOUR,
    weight: int | None = None,
    anchor: str | None = None,
) -> str:
    attributes = [
        f'x="{x:.1f}"',
        f'y="{y:.1f}"',
        f'font-family="{FONT}"',
        f'font-size="{size}"',
        f'fill="{fill}"',
    ]
    if weight is not None:
        attributes.append(f'font-weight="{weight}"')
    if anchor is not None:
        attributes.append(f'text-anchor="{anchor}"')
    return f"<text {' '.join(attributes)}>{html.escape(content)}</text>"


def rule(
    x1: float,
    y1: float,
    x2: float,
    y2: float,
    *,
    colour: str = GRID_COLOUR,
    width: int = 1,
) -> str:
    return (
        f'<line x1="{x1:.1f}" y1="{y1:.1f}" x2="{x2:.1f}" y2="{y2:.1f}" '
        f'stroke="{colour}" stroke-width="{width}"/>'
    )


def format_rays_per_second(value: float) -> str:
    """Format a ray rate with a readable unit."""
    if value >= 1e9:
        return f"{value / 1e9:.2f} G rays/s"
    if value >= 1e6:
        return f"{value / 1e6:.1f} M rays/s"
    if value >= 1e3:
        return f"{value / 1e3:.1f} K rays/s"
    return f"{value:.1f} rays/s"


def axis_step(max_value: float) -> float:
    """Choose a readable tick step for a linear seconds axis."""
    if max_value <= 0:
        return 1.0
    raw = max_value / 6.0
    if raw <= 1.0:
        magnitude = 10 ** math.floor(math.log10(max(raw, 1e-9)))
        for factor in (1.0, 2.0, 5.0, 10.0):
            step = factor * magnitude
            if step >= raw:
                return step
        return 10.0 * magnitude
    magnitude = 10 ** math.floor(math.log10(raw))
    for factor in (1, 2, 5, 10):
        step = factor * magnitude
        if step >= raw:
            return float(int(step)) if step >= 1 else float(step)
    return 10.0 * magnitude


def format_seconds(value: float, *, whole: bool = False) -> str:
    if whole and abs(value - round(value)) < 1e-9:
        return f"{int(round(value))}"
    if value >= 10:
        return f"{value:.1f}"
    return f"{value:.2f}"


def describe_row(row: dict) -> str:
    page = row["settings"]["page"]
    settings = row["settings"]
    counts = row["counts"]
    medians = row["medians"]
    ranges = row["ranges"]
    heading = (
        f"Demo {page[0]} x {page[1]} page at {settings['samples']} samples"
    )
    parts: List[str] = []
    for key, label, _ in MEASURES:
        median = medians[key]
        band = ranges[key]
        if band[0] == band[1]:
            parts.append(f"{label.lower()} median {median:.1f} seconds")
        else:
            parts.append(
                f"{label.lower()} median {median:.1f} seconds "
                f"(range {band[0]:.1f} to {band[1]:.1f})"
            )
    parts.append(f"{counts['rays']:,} rays")
    parts.append(f"{counts['validTexels']:,} valid texels")
    parts.append(f"{counts['charts']} charts")
    parts.append(
        f"{format_rays_per_second(medians['raysPerSecond'])} median"
    )
    return f"{heading}: " + "; ".join(parts) + "."


def draw(data: dict) -> str:
    rows = data["rows"]
    measurement = data["measurement"]
    device = measurement["device"]
    build = measurement["build"]
    commit = measurement["commit"]["short"]
    gate = data["protocol"]["gate"]
    max_value = max(
        row["ranges"][key][1]
        for row in rows
        for key, _, _ in MEASURES
    )
    step = axis_step(max_value)
    ceiling = math.ceil(max_value / step - 1e-9) * step
    scale = (CHART_RIGHT - CHART_LEFT) / ceiling
    last_row_top = ROW_TOP + (len(rows) - 1) * ROW_HEIGHT
    axis_y = last_row_top + 138.0
    height = int(round(axis_y + 150.0))

    title = "The measured demo bake time"
    subtitle = (
        f"{measurement['machine']['name']} · {device['backend']} backend · "
        f"{build['profile']} build · commit {commit} · "
        f"binary {build['binarySha256'][:12]}"
    )
    gate_line = (
        f"Quiet gate: load1 at or below {gate['maxLoad1']:g}, ambient GPU at "
        f"or below {gate['maxAmbientGpuUtil']}%, no heavy user process. "
        "Bars show the median; whiskers span the lowest to highest."
    )
    desc = " ".join(describe_row(row) for row in rows)

    parts: List[str] = []
    add = parts.append
    add(
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" '
        f'height="{height}" viewBox="0 0 {WIDTH} {height}" role="img" '
        'aria-labelledby="chart-title chart-desc">'
    )
    add(f'<title id="chart-title">{html.escape(title)}</title>')
    add(f'<desc id="chart-desc">{html.escape(desc)}</desc>')
    add(
        f'<rect x="0.5" y="0.5" width="{WIDTH - 1}" height="{height - 1}" '
        'rx="12" fill="#ffffff" stroke="#d9e2ec" stroke-width="1"/>'
    )
    add(text(48, 48, title, size=22, fill=TEXT_COLOUR, weight=600))
    add(text(48, 72, subtitle, size=13))
    add(text(48, 94, gate_line, size=13))

    tick = 0.0
    while tick <= ceiling + 1e-9:
        x = CHART_LEFT + tick * scale
        add(rule(x, ROW_TOP - 6, x, axis_y))
        add(
            text(
                x,
                axis_y + 20,
                format_seconds(tick, whole=step >= 1),
                anchor="middle",
            )
        )
        tick += step
    add(
        text(
            (CHART_LEFT + CHART_RIGHT) / 2,
            axis_y + 42,
            "seconds",
            anchor="middle",
        )
    )

    for row_index, row in enumerate(rows):
        top = ROW_TOP + row_index * ROW_HEIGHT
        settings = row["settings"]
        page = settings["page"]
        counts = row["counts"]
        header = (
            f"Demo {page[0]} x {page[1]} page, {settings['samples']} samples"
        )
        add(text(48, top + 15, header, size=15, fill=TEXT_COLOUR, weight=600))
        add(
            text(
                WIDTH - 48,
                top + 15,
                f"{format_rays_per_second(row['medians']['raysPerSecond'])} median",
                size=13,
                fill=TEXT_COLOUR,
                anchor="end",
            )
        )
        counts_line = (
            f"{counts['validTexels']:,} valid texels · "
            f"{counts['charts']:,} charts · {counts['rays']:,} rays"
        )
        add(text(48, top + 34, counts_line, size=12))
        for measure_index, (key, label, colour) in enumerate(MEASURES):
            y = top + 46 + measure_index * BAR_STEP
            median = row["medians"][key]
            low, high = row["ranges"][key]
            x_low = CHART_LEFT + low * scale
            x_high = CHART_LEFT + high * scale
            x_median = CHART_LEFT + median * scale
            add(
                text(
                    CHART_LEFT - 14,
                    y + BAR_HEIGHT / 2 + 5,
                    label,
                    size=12,
                    fill=TEXT_COLOUR,
                    anchor="end",
                )
            )
            add(
                f'<rect x="{CHART_LEFT:.1f}" y="{y:.1f}" '
                f'width="{max(x_high - CHART_LEFT, 2.0):.1f}" '
                f'height="{BAR_HEIGHT:.1f}" rx="5" fill="{TRACK_COLOUR}"/>'
            )
            add(
                f'<rect x="{CHART_LEFT:.1f}" y="{y:.1f}" '
                f'width="{max(x_median - CHART_LEFT, 2.0):.1f}" '
                f'height="{BAR_HEIGHT:.1f}" rx="5" fill="{colour}"/>'
            )
            add(
                rule(
                    x_low,
                    y + BAR_HEIGHT / 2,
                    x_high,
                    y + BAR_HEIGHT / 2,
                    colour=WHISKER_COLOUR,
                    width=2,
                )
            )
            add(
                rule(
                    x_low,
                    y - 3,
                    x_low,
                    y + BAR_HEIGHT + 3,
                    colour=WHISKER_COLOUR,
                    width=2,
                )
            )
            add(
                rule(
                    x_high,
                    y - 3,
                    x_high,
                    y + BAR_HEIGHT + 3,
                    colour=WHISKER_COLOUR,
                    width=2,
                )
            )
            if low == high:
                value_label = f"{median:.1f} s"
            else:
                value_label = f"{median:.1f} s ({low:.1f}–{high:.1f} s)"
            add(
                text(
                    x_high + 10,
                    y + BAR_HEIGHT / 2 + 5,
                    value_label,
                    fill=TEXT_COLOUR,
                )
            )

    add(rule(48, axis_y + 50, WIDTH - 48, axis_y + 50))
    footer_lines = [
        "Wall time is the whole bake command; the manifest time sum adds the "
        "manifest counted stages.",
        "All rows use fixtures/demo/demo-room.glb "
        f"(SHA-256 {rows[0]['sceneSha256'][:12]}) and a committed public "
        "description; each description hash is in the measurements file.",
        "One warm-up run is excluded from every row; a load-affected run is "
        "excluded and replaced.",
        f"Binary built from commit {commit}; tooling commit "
        f"{measurement['tooling']['commit']['short']}; recorded "
        f"{data['generatedAt']}.",
    ]
    for index, line in enumerate(footer_lines):
        add(
            text(
                48,
                axis_y + 72 + index * 22,
                line,
                size=12,
                fill=MUTED_COLOUR,
            )
        )
    add("</svg>")
    return "\n".join(parts) + "\n"


def load_measurements(path: Path) -> dict:
    """Read and validate a measurements file."""
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        fail(f"missing {common.display_path(path)}")
    except json.JSONDecodeError as error:
        fail(f"{common.display_path(path)} is not valid JSON: {error}")
    try:
        validate_measurements(data, require_clean=True)
    except SchemaError as error:
        fail(str(error))
    return data


def self_test() -> None:
    """Prove the parser rejects bad data and the chart carries the values."""
    sample = common.sample_benchmark_measurements()
    validate_measurements(sample)
    svg = draw(sample)
    assert svg.startswith("<svg "), svg[:40]
    assert svg.endswith("</svg>\n")
    assert "The measured demo bake time" in svg
    assert "Demo 2048 x 2048 page, 64 samples" in svg
    assert "Demo 4096 x 4096 page, 64 samples" in svg
    assert "Trace time" in svg and "Manifest time sum" in svg and "Wall time" in svg
    assert "12.3 s (12.0–12.6 s)" in svg, svg
    assert "48.4 s (48.0–48.9 s)" in svg, svg
    assert "178,270,331 rays" in svg
    assert "14.9 M rays/s median" in svg or "14.5 M rays/s median" in svg
    assert "Apple M3 Max · Metal backend · release build · commit 78e492d" in svg
    assert "tooling commit 6a2f16d" in svg
    assert "Quiet gate: load1 at or below 5" in svg
    assert draw(sample) == svg

    def reject(mutate, text: str) -> None:
        broken = json.loads(json.dumps(sample))
        mutate(broken)
        try:
            validate_measurements(broken, require_clean=True)
        except SchemaError as error:
            assert text in str(error), f"expected {text!r}, got {error}"
        else:
            raise AssertionError(f"a broken chart input was accepted ({text})")

    def duplicate_row(d):
        d["rows"][1]["id"] = d["rows"][0]["id"]

    reject(duplicate_row, "is duplicated")
    reject(
        lambda d: d["measurement"]["tree"].update(state="dirty", dirty=True),
        "dirty tree",
    )
    reject(lambda d: d["rows"].clear(), "rows must be a non-empty list")
    reject(
        lambda d: d["rows"][0]["medians"].update(wallSeconds=99.0),
        "but the accepted runs give",
    )
    reject(
        lambda d: d["rows"][0]["runs"][1]["gate"].update(loadAffected=True),
        "the readings imply",
    )
    reject(
        lambda d: d["rows"][0]["runs"][1]["gate"]["before"].update(gpuUtil=50),
        "the readings imply",
    )
    reject(
        lambda d: d.update(generatedBy=""),
        "generatedBy must be a non-empty string",
    )
    reject(
        lambda d: d["measurement"].pop("tooling"),
        "missing tooling",
    )

    import tempfile

    with tempfile.TemporaryDirectory() as temporary:
        good = Path(temporary) / "good.json"
        good.write_text(json.dumps(sample), encoding="utf-8")
        assert load_measurements(good)["rows"][0]["id"] == "demo-2048-s64"
        bad_json = Path(temporary) / "bad.json"
        bad_json.write_text("{not json", encoding="utf-8")
        for path in (bad_json, Path(temporary) / "missing.json"):
            try:
                load_measurements(path)
            except SystemExit as error:
                assert error.code == 1
            else:
                raise AssertionError(f"the parser accepted {path.name}")
        dirty = Path(temporary) / "dirty.json"
        broken = json.loads(json.dumps(sample))
        broken["measurement"]["tree"] = {"state": "dirty", "dirty": True}
        dirty.write_text(json.dumps(broken), encoding="utf-8")
        try:
            load_measurements(dirty)
        except SystemExit as error:
            assert error.code == 1
        else:
            raise AssertionError("the parser accepted a dirty-tree record")

    assert format_rays_per_second(14_800_000) == "14.8 M rays/s"
    assert format_rays_per_second(2_400_000_000) == "2.40 G rays/s"
    assert axis_step(12.6) == 5.0
    assert axis_step(800.0) == 200.0
    assert axis_step(45.0) == 10.0
    print("benchmark_chart self-test passed")


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--measurements", type=Path, default=MEASUREMENTS)
    parser.add_argument("--output", type=Path, default=OUTPUT)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)

    if args.self_test:
        import quiet_gate

        quiet_gate.self_test()
        common.self_test()
        self_test()
        return 0

    data = load_measurements(args.measurements)
    svg = draw(data)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(svg, encoding="utf-8")
    digest = hashlib.sha256(svg.encode("utf-8")).hexdigest()
    print(f"wrote {common.display_path(args.output)} sha256={digest}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
