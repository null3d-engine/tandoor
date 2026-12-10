#!/usr/bin/env python3
"""Draw the measured benchmark as an SVG bar chart.

The measurements live beside this script in ``benchmark_measurements.json``.
They are public values from the repository's README. The chart shows the lowest
and highest recorded value of each measured time, because the recorder ran on a
shared machine and a later run can fall outside the band.
"""

from __future__ import annotations

import html
import json
import math
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MEASUREMENTS = ROOT / "scripts" / "visuals" / "benchmark_measurements.json"
OUTPUT = ROOT / "docs" / "images" / "reference" / "performance.svg"

WIDTH = 960
HEIGHT = 440
FONT = "system-ui, -apple-system, Segoe UI, sans-serif"
TEXT_COLOUR = "#1f2933"
MUTED_COLOUR = "#52606d"
GRID_COLOUR = "#d9e2ec"
BAR_COLOURS = {
    "trace": "#0b6e63",
    "manifest": "#9a5b00",
    "wall": "#1d4ed8",
}
TIME_ORDER = ("trace", "manifest", "wall")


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


def load_measurements(path: Path) -> dict:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        fail(f"missing {path.relative_to(ROOT)}")
    except json.JSONDecodeError as error:
        fail(f"{path.relative_to(ROOT)} is not valid JSON: {error}")

    for key in ("page", "machine", "commit", "samples", "diffuseBounces", "counts"):
        if key not in data:
            fail(f"{key} is missing from {path.relative_to(ROOT)}")

    page = data["page"]
    for key in ("width", "height"):
        if not isinstance(page.get(key), int) or page[key] <= 0:
            fail(f"page.{key} must be a positive integer")

    for key in ("validTexels", "charts", "rays"):
        if not isinstance(data["counts"].get(key), int) or data["counts"][key] <= 0:
            fail(f"counts.{key} must be a positive integer")

    if not isinstance(data["samples"], int) or data["samples"] <= 0:
        fail("samples must be a positive integer")
    if not isinstance(data["diffuseBounces"], int):
        fail("diffuseBounces must be an integer")

    times = data.get("times")
    if not isinstance(times, dict):
        fail("times must be an object")
    for name in TIME_ORDER:
        band = times.get(name)
        if not isinstance(band, dict):
            fail(f"times.{name} is missing")
        if not isinstance(band.get("label"), str) or not band["label"]:
            fail(f"times.{name}.label is missing")
        low = band.get("min")
        high = band.get("max")
        if not isinstance(low, (int, float)) or not isinstance(high, (int, float)):
            fail(f"times.{name} needs numeric min and max")
        if low <= 0 or high <= 0:
            fail(f"times.{name} must be positive")
        if low > high:
            fail(f"times.{name}.min is above max")
    return data


def axis_ceiling(value: float) -> int:
    """Return a whole-second ceiling that contains the value."""
    return max(1, math.ceil(value - 1e-9))


def draw(data: dict) -> str:
    times = data["times"]
    ceiling = axis_ceiling(max(times[name]["max"] for name in TIME_ORDER))

    chart_left = 216.0
    chart_right = 888.0
    scale = (chart_right - chart_left) / ceiling
    row_y = {"trace": 128.0, "manifest": 188.0, "wall": 248.0}
    bar_height = 26.0
    axis_y = 300.0

    page = data["page"]
    bounce_word = "bounce" if data["diffuseBounces"] == 1 else "bounces"
    title = (
        f"The demo {page['width']} x {page['height']} page, "
        f"{data['samples']} samples and {data['diffuseBounces']} diffuse {bounce_word}"
    )
    subtitle = (
        f"{data['machine']}, {data.get('build', 'release')} build, "
        f"commit {data['commit']} {data.get('commitNote', '')}".rstrip()
    )

    parts: list[str] = []
    add = parts.append
    add(
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{HEIGHT}" '
        f'viewBox="0 0 {WIDTH} {HEIGHT}" role="img" aria-labelledby="chart-title chart-desc">'
    )
    add(f'<title id="chart-title">{html.escape(title)}</title>')
    add(
        '<desc id="chart-desc">The lowest and highest recorded seconds for the trace, '
        "the manifest time sum and the wall time of the recorded benchmark runs.</desc>"
    )
    add(
        f'<rect x="0.5" y="0.5" width="{WIDTH - 1}" height="{HEIGHT - 1}" rx="12" '
        'fill="#ffffff" stroke="#d9e2ec" stroke-width="1"/>'
    )
    add(text(48, 48, title, size=22, fill=TEXT_COLOUR, weight=600))
    add(text(48, 74, subtitle, size=13))
    add(
        text(
            48,
            94,
            "Recorded runs on a shared machine; a later run can fall outside the band.",
            size=13,
        )
    )

    for second in range(ceiling + 1):
        x = chart_left + second * scale
        add(rule(x, 112, x, axis_y))
        add(text(x, axis_y + 20, str(second), anchor="middle"))
    add(text((chart_left + chart_right) / 2, axis_y + 42, "seconds", anchor="middle"))

    for name in TIME_ORDER:
        band = times[name]
        low_s = band["min"]
        high_s = band["max"]
        y = row_y[name]
        x1 = chart_left + low_s * scale
        x2 = max(chart_left + high_s * scale, x1 + 2.0)
        colour = BAR_COLOURS[name]
        add(
            text(
                chart_left - 18,
                y + bar_height / 2 + 5,
                band["label"],
                size=14,
                fill=TEXT_COLOUR,
                anchor="end",
            )
        )
        add(
            f'<rect x="{x1:.1f}" y="{y:.1f}" width="{x2 - x1:.1f}" '
            f'height="{bar_height:.1f}" rx="6" fill="{colour}"/>'
        )
        add(rule(x1, y - 5, x1, y + bar_height + 5, colour=colour, width=2))
        add(rule(x2, y - 5, x2, y + bar_height + 5, colour=colour, width=2))
        add(
            text(
                x2 + 10,
                y + bar_height / 2 + 5,
                f"{low_s:.2f}–{high_s:.2f} s",
                fill=TEXT_COLOUR,
            )
        )

    counts = data["counts"]
    count_text = (
        f"Valid texels {counts['validTexels']:,}   ·   "
        f"Charts {counts['charts']:,}   ·   "
        f"Rays {counts['rays']:,}"
    )
    add(rule(48, 352, 912, 352))
    add(text(48, 380, count_text, size=13, fill=TEXT_COLOUR))
    add(
        text(
            48,
            408,
            "Wall time includes the readback and the 4096 EXR write. "
            "The counts are the stable evidence.",
        )
    )
    add("</svg>")
    return "\n".join(parts) + "\n"


def main() -> None:
    data = load_measurements(MEASUREMENTS)
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT.write_text(draw(data), encoding="utf-8")
    print(f"wrote {OUTPUT.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
