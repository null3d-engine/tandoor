#!/usr/bin/env python3
"""Assemble the tandoor and Cycles bake-time comparison animation.

Run it from the repository root after the measurement and the reveal frame:

    python3 scripts/visuals/compose_video.py \
        --lit out/visuals/frames/lit.png \
        --measurements scripts/visuals/tandoor-vs-cycles.measurements.json

It writes 30 frames a second for 16 seconds, with a dark-to-lit reveal driven by
tandoor's measured progress and two progress bars that share one clock. The bars
show each tool's share of its own measured wall time. When the measured ratio
is near parity the clip shows both bakes to completion; at a large ratio it
shows the whole tandoor bake and a stated part of the Cycles bake, so the
reveal always finishes.

The README uses a centred picture with three sources from the readme-media
branch: a still PNG for reduced motion, an animated AVIF at 720 pixels wide, and
an animated WebP at 960 pixels wide. This script writes those three files to
``out/visuals/readme-media`` and records their sizes, hashes and raw URLs in
``scripts/visuals/readme-media.json``. A WebP copy of the still goes to
``docs/images/index`` for the shots manifest. The WebM and MP4 are local
previews only; the documentation site does not use them.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
from functools import lru_cache
from pathlib import Path

from PIL import Image, ImageDraw, ImageEnhance, ImageFont

ROOT = Path(__file__).resolve().parents[2]
FONT_REGULAR = Path("/System/Library/Fonts/Supplemental/Arial.ttf")
FONT_BOLD = Path("/System/Library/Fonts/Supplemental/Arial Bold.ttf")

WIDTH = 1200
HEIGHT = 676
FPS = 30
SECONDS = 16.0
FADE_SECONDS = 0.6
# At or below this Cycles-to-tandoor wall-time ratio the clip shows both
# bakes to completion. Above it, the clip shows all of tandoor and the stated
# share of Cycles that keeps the reveal complete within the clip.
BOTH_COMPLETE_MAX_RATIO = 5.0
FRACTION_CYCLES_SHARE = 0.2
FRACTION_TANDOOR_FACTOR = 10.7

PANEL = (748, 32, 1172, 644)
PAD = 26
TEXT = (236, 240, 244, 255)
MUTED = (151, 162, 174, 255)
TEAL = (45, 212, 191, 255)
AMBER = (245, 158, 11, 255)
TRACK = (255, 255, 255, 34)
DIVIDER = (255, 255, 255, 28)
PANEL_FILL = (8, 12, 16, 242)


def fail(message: str) -> None:
    print(f"compose_video: {message}", file=sys.stderr)
    raise SystemExit(1)


@lru_cache(maxsize=8)
def load_font(path: Path, size: int):
    if not path.is_file():
        fail(f"missing font {path}")
    return ImageFont.truetype(str(path), size)


def format_seconds(value: float) -> str:
    if value < 60.0:
        return f"{value:.1f} s"
    minutes = int(value // 60)
    seconds = int(round(value - minutes * 60))
    if seconds == 60:
        minutes += 1
        seconds = 0
    if minutes < 60:
        if seconds == 0:
            return f"{minutes} min"
        return f"{minutes} min {seconds} s"
    hours = minutes // 60
    minutes -= hours * 60
    if minutes == 0:
        return f"{hours} h"
    return f"{hours} h {minutes} min"


def format_short(value: float) -> str:
    if value < 60.0:
        return f"{value:.1f} s"
    return format_seconds(value)


def smoothstep(value: float) -> float:
    value = min(max(value, 0.0), 1.0)
    return value * value * (3.0 - 2.0 * value)


def clip_window(tandoor: float, cycles: float) -> tuple[float, str]:
    """Return the clip's simulated end time and the rule that chose it."""
    if tandoor <= 0.0 or cycles <= 0.0:
        fail("the measured wall times must be positive")
    if cycles <= tandoor * BOTH_COMPLETE_MAX_RATIO:
        return max(tandoor, cycles), "both"
    return (
        min(cycles * FRACTION_CYCLES_SHARE, tandoor * FRACTION_TANDOOR_FACTOR),
        "fraction",
    )


def format_share(share: float) -> str:
    percent = share * 100.0
    if percent < 0.1:
        return "<0.1%"
    return f"{percent:.1f}%"


def window_text(tandoor: float, cycles: float, sim_end: float) -> str:
    """State what part of each bake the clip shows."""
    tandoor_share = min(sim_end / tandoor, 1.0)
    cycles_share = min(sim_end / cycles, 1.0)
    if tandoor_share >= 1.0 and cycles_share >= 1.0:
        return "Both bakes complete within the clip."
    if tandoor_share >= 1.0:
        return (
            "tandoor completes; Blender reaches "
            f"{format_share(cycles_share)}."
        )
    if cycles_share >= 1.0:
        return (
            "Blender completes; tandoor reaches "
            f"{format_share(tandoor_share)}."
        )
    return (
        f"tandoor reaches {format_share(tandoor_share)}; "
        f"Blender {format_share(cycles_share)}."
    )


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def right_text(draw, x, y, content, font, fill):
    box = draw.textbbox((0, 0), content, font=font)
    draw.text((x - (box[2] - box[0]), y), content, font=font, fill=fill)


def static_overlay(measurements: dict, sim_end: float):
    overlay = Image.new("RGBA", (WIDTH, HEIGHT), (0, 0, 0, 0))
    draw = ImageDraw.Draw(overlay)
    body = load_font(FONT_REGULAR, 15)
    small = load_font(FONT_REGULAR, 14)
    tiny = load_font(FONT_REGULAR, 12)
    label = load_font(FONT_BOLD, 19)
    title = load_font(FONT_BOLD, 36)
    subtitle = load_font(FONT_REGULAR, 21)
    ratio_font = load_font(FONT_BOLD, 40)

    draw.rounded_rectangle(PANEL, radius=18, fill=PANEL_FILL)
    left = PANEL[0] + PAD
    right = PANEL[2] - PAD

    settings = measurements["settings"]
    page = settings["page"]
    machine = measurements["machine"]["name"]
    draw.text((left, 52), "DEMO BAKE", font=tiny, fill=MUTED)
    draw.text((left, 70), "Bake time", font=title, fill=TEXT)
    draw.text((left, 114), "tandoor and Blender", font=subtitle, fill=TEXT)
    draw.text(
        (left, 148),
        f"{page[0]} x {page[1]} page",
        font=body,
        fill=MUTED,
    )
    draw.text(
        (left, 168),
        f"{settings['samples']} samples, {settings['diffuseBounces']} diffuse bounces",
        font=body,
        fill=MUTED,
    )
    draw.text((left, 188), machine, font=body, fill=MUTED)
    draw.line([(left, 216), (right, 216)], fill=DIVIDER, width=1)

    tandoor = measurements["tandoor"]["medianWallSeconds"]
    cycles = measurements["cycles"]["processWallSeconds"]
    draw.text((left, 232), "tandoor (GPU)", font=label, fill=TEXT)
    right_text(draw, right, 233, format_seconds(tandoor), label, TEAL)
    draw.rounded_rectangle(
        [left, 262, right, 278], radius=8, fill=TRACK
    )
    draw.text((left, 326), "Blender (CPU)", font=label, fill=TEXT)
    right_text(draw, right, 327, format_seconds(cycles), label, AMBER)
    draw.rounded_rectangle(
        [left, 356, right, 372], radius=8, fill=TRACK
    )
    draw.line([(left, 406), (right, 406)], fill=DIVIDER, width=1)

    ratio = measurements["ratio"]["cyclesToTandoor"]
    draw.text((left, 420), "Speed ratio", font=small, fill=MUTED)
    draw.text((left, 438), f"{ratio:.1f} to 1", font=ratio_font, fill=TEXT)
    draw.text((left, 490), "measured wall time", font=tiny, fill=MUTED)
    draw.text((left, 514), "Both bars share one clock.", font=small, fill=MUTED)
    draw.text(
        (left, 534),
        window_text(tandoor, cycles, sim_end),
        font=small,
        fill=MUTED,
    )
    draw.text(
        (left, 554),
        "tandoor uses the GPU; Blender uses the CPU.",
        font=small,
        fill=MUTED,
    )
    draw.text(
        (left, 574),
        "Progress is drawn at a constant rate",
        font=tiny,
        fill=MUTED,
    )
    draw.text(
        (left, 590),
        "from the measured wall time.",
        font=tiny,
        fill=MUTED,
    )
    return overlay


def render_frame(
    lit: Image.Image,
    dark: Image.Image,
    static: Image.Image,
    measurements: dict,
    sim: float,
    sim_end: float,
    tandoor_flash: float,
    cycles_flash: float,
):
    reveal = smoothstep(sim / measurements["tandoor"]["medianWallSeconds"])
    frame = Image.blend(dark, lit, reveal).convert("RGBA")
    frame.alpha_composite(static)
    draw = ImageDraw.Draw(frame)

    left = PANEL[0] + PAD
    right = PANEL[2] - PAD
    width = right - left
    tandoor = measurements["tandoor"]["medianWallSeconds"]
    cycles = measurements["cycles"]["processWallSeconds"]
    small = load_font(FONT_REGULAR, 14)
    tiny = load_font(FONT_REGULAR, 12)

    tandoor_share = min(sim / tandoor, 1.0)
    cycles_share = min(sim / cycles, 1.0)

    fill = int(round(width * tandoor_share))
    if fill > 0:
        draw.rounded_rectangle(
            [left, 262, left + max(fill, 2), 278], radius=8, fill=TEAL
        )
    if tandoor_flash > 0:
        glow = int(70 * tandoor_flash)
        draw.rounded_rectangle(
            [left, 260, right, 280], radius=10, outline=(255, 255, 255, glow), width=1
        )
    fill = int(round(width * cycles_share))
    if fill > 0:
        draw.rounded_rectangle(
            [left, 356, left + max(fill, 2), 372], radius=8, fill=AMBER
        )
    if cycles_flash > 0:
        glow = int(70 * cycles_flash)
        draw.rounded_rectangle(
            [left, 354, right, 374], radius=10, outline=(255, 255, 255, glow), width=1
        )

    if tandoor_share >= 1.0:
        status = "finished"
    else:
        status = f"{tandoor_share * 100.0:.0f}% after {format_short(sim)}"
    draw.text((left, 292), status, font=small, fill=MUTED)
    percentage = cycles_share * 100.0
    if sim <= 0.0:
        cycles_status = "starting"
    else:
        cycles_status = (
            f"{percentage:.1f}% after {format_short(sim)} of "
            f"{format_seconds(cycles)}"
        )
    draw.text((left, 386), cycles_status, font=small, fill=MUTED)
    draw.text(
        (left, 608),
        f"shown at {sim_end / SECONDS:.1f} times real time",
        font=tiny,
        fill=MUTED,
    )
    return frame


def encode(frames: Path, output: Path, commands: list[list[str]], kind: str):
    if kind == "webm":
        command = [
            "ffmpeg",
            "-y",
            "-framerate",
            str(FPS),
            "-i",
            str(frames / "frame-%04d.png"),
            "-c:v",
            "libvpx-vp9",
            "-b:v",
            "0",
            "-crf",
            "38",
            "-row-mt",
            "1",
            "-threads",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-colorspace",
            "bt709",
            "-an",
            "-fflags",
            "+bitexact",
            "-map_metadata",
            "-1",
            str(output),
        ]
    else:
        command = [
            "ffmpeg",
            "-y",
            "-framerate",
            str(FPS),
            "-i",
            str(frames / "frame-%04d.png"),
            "-c:v",
            "libx264",
            "-preset",
            "veryslow",
            "-crf",
            "26",
            "-threads",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-colorspace",
            "bt709",
            "-movflags",
            "+faststart",
            "-an",
            "-fflags",
            "+bitexact",
            "-map_metadata",
            "-1",
            str(output),
        ]
    commands.append(command)
    subprocess.run(command, check=True)


def resized_frames(frames: Path, size: tuple[int, int]) -> list[Image.Image]:
    return [
        Image.open(path).convert("RGB").resize(size, Image.LANCZOS)
        for path in sorted(frames.glob("frame-*.png"))
    ]


def encode_webp_animation(
    frames: Path, output: Path, size: tuple[int, int], commands: list[list[str]]
):
    with tempfile.TemporaryDirectory(prefix="tandoor-webp-") as temporary:
        resized = []
        for index, path in enumerate(sorted(frames.glob("frame-*.png"))):
            target = Path(temporary) / f"f{index:04d}.png"
            Image.open(path).convert("RGB").resize(size, Image.LANCZOS).save(target)
            resized.append(str(target))
        command = [
            "img2webp",
            "-loop",
            "0",
            "-lossy",
            "-q",
            "82",
            "-m",
            "6",
            "-d",
            "33",
            *resized,
            "-o",
            str(output),
        ]
        commands.append(command)
        subprocess.run(command, check=True)


def encode_avif_animation(frames: Path, output: Path, size: tuple[int, int]):
    images = resized_frames(frames, size)
    images[0].save(
        output,
        "AVIF",
        save_all=True,
        append_images=images[1:],
        duration=33,
        loop=0,
        quality=68,
    )


def file_record(path: Path, url: str) -> dict:
    return {
        "path": str(path.relative_to(ROOT)),
        "bytes": path.stat().st_size,
        "sha256": sha256(path),
        "url": url,
    }


def measured_path(path: Path) -> str:
    try:
        return str(path.resolve().relative_to(ROOT))
    except ValueError:
        return str(path.resolve())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lit", type=Path, required=True)
    parser.add_argument("--measurements", type=Path, default=ROOT / "scripts/visuals/tandoor-vs-cycles.measurements.json")
    parser.add_argument("--out", type=Path, default=ROOT / "out/visuals/video")
    parser.add_argument(
        "--docs-still",
        type=Path,
        default=ROOT / "docs" / "images" / "index" / "readme-demo-still.webp",
        help="the registered still copy for the shots manifest",
    )
    parser.add_argument(
        "--readme-manifest",
        type=Path,
        default=ROOT / "scripts" / "visuals" / "readme-media.json",
        help="the readme-media record to write",
    )
    parser.add_argument("--seconds", type=float, default=SECONDS)
    parser.add_argument("--fps", type=int, default=FPS)
    args = parser.parse_args()

    measurements = json.loads(args.measurements.read_text(encoding="utf-8"))
    tandoor = measurements["tandoor"]["medianWallSeconds"]
    cycles = measurements["cycles"]["processWallSeconds"]
    sim_end, window = clip_window(tandoor, cycles)

    out = args.out.resolve()
    frames = out / "frames"
    if frames.exists():
        shutil.rmtree(frames)
    frames.mkdir(parents=True)
    out.mkdir(parents=True, exist_ok=True)

    lit = Image.open(args.lit).convert("RGB")
    if lit.size != (WIDTH, HEIGHT):
        lit = lit.resize((WIDTH, HEIGHT), Image.LANCZOS)
    dark = ImageEnhance.Brightness(lit).enhance(0.06)

    static = static_overlay(measurements, sim_end)
    total_frames = int(round(args.seconds * args.fps))
    fade_frames = max(1, int(round(FADE_SECONDS * args.fps)))
    tandoor_completion = args.seconds * min(tandoor, sim_end) / sim_end
    cycles_completion = args.seconds * min(cycles, sim_end) / sim_end

    for index in range(total_frames):
        video_time = args.seconds * index / (total_frames - 1)
        sim = sim_end * video_time / args.seconds
        elapsed = video_time - tandoor_completion
        tandoor_flash = 0.0
        if 0.0 <= elapsed < 0.4:
            tandoor_flash = 1.0 - elapsed / 0.4
        elapsed = video_time - cycles_completion
        cycles_flash = 0.0
        if 0.0 <= elapsed < 0.4:
            cycles_flash = 1.0 - elapsed / 0.4
        frame = render_frame(
            lit,
            dark,
            static,
            measurements,
            sim,
            sim_end,
            tandoor_flash,
            cycles_flash,
        )
        if index >= total_frames - fade_frames:
            factor = (total_frames - 1 - index) / fade_frames
            frame = ImageEnhance.Brightness(frame.convert("RGB")).enhance(factor)
        frame.convert("RGB").save(frames / f"frame-{index:04d}.png")

    poster_frame = render_frame(
        lit, dark, static, measurements, sim_end, sim_end, 0.0, 0.0
    ).convert("RGB")
    poster_png = out / "poster.png"
    poster_frame.save(poster_png)

    webm = out / "tandoor-vs-cycles.webm"
    mp4 = out / "tandoor-vs-cycles.mp4"
    commands: list[list[str]] = []
    encode(frames, webm, commands, "webm")
    encode(frames, mp4, commands, "mp4")

    readme_dir = ROOT / "out" / "visuals" / "readme-media"
    readme_dir.mkdir(parents=True, exist_ok=True)
    still = poster_frame.resize((960, 541), Image.LANCZOS)
    still_png = readme_dir / "readme-demo-still.png"
    still.save(still_png, optimize=True)
    still_webp = readme_dir / "readme-demo-still.webp"
    still.save(still_webp, "WEBP", quality=82, method=6)
    webp_960 = readme_dir / "readme-demo-960.webp"
    avif_720 = readme_dir / "readme-demo-720.avif"
    encode_webp_animation(frames, webp_960, (960, 541), commands)
    encode_avif_animation(frames, avif_720, (720, 406))

    docs_still = args.docs_still.resolve()
    docs_still.parent.mkdir(parents=True, exist_ok=True)
    still.save(docs_still, "WEBP", quality=82, method=6)

    base_url = (
        "https://raw.githubusercontent.com/null3d-engine/tandoor/readme-media/"
    )
    readme_media = {
        "format": "tandoor.readme-media",
        "schemaVersion": 0,
        "generatedBy": "scripts/visuals/compose_video.py",
        "repository": "null3d-engine/tandoor",
        "branch": "readme-media",
        "baseUrl": base_url,
        "publishCommand": "scripts/visuals/publish_readme_media.sh",
        "reducedMotion": "readme-demo-still.webp",
        "files": [
            file_record(still_png, base_url + still_png.name),
            file_record(still_webp, base_url + still_webp.name),
            file_record(avif_720, base_url + avif_720.name),
            file_record(webp_960, base_url + webp_960.name),
        ],
        "measurements": measured_path(args.measurements),
        "encoders": {
            "still": "Pillow, 960 x 541, PNG optimize",
            "avif": (
                "Pillow AVIF, 720 x 406, save_all, duration 33 ms, "
                "loop 0, quality 68"
            ),
            "webp": (
                "img2webp -loop 0 -lossy -q 82 -m 6 -d 33 "
                "<480 PNG frames at 960 x 541> -o readme-demo-960.webp"
            ),
        },
        "settings": measurements["settings"],
        "tandoorMedianWallSeconds": measurements["tandoor"]["medianWallSeconds"],
        "cyclesProcessWallSeconds": measurements["cycles"]["processWallSeconds"],
        "cyclesToTandoor": measurements["ratio"]["cyclesToTandoor"],
        "clip": {
            "seconds": args.seconds,
            "fps": args.fps,
            "frames": total_frames,
            "simulatedEndSeconds": round(sim_end, 3),
            "window": window,
            "shownTandoorShare": round(min(sim_end / tandoor, 1.0), 4),
            "shownCyclesShare": round(min(sim_end / cycles, 1.0), 4),
            "shownAtTimesRealTime": round(sim_end / args.seconds, 3),
        },
    }
    readme_manifest = args.readme_manifest.resolve()
    readme_manifest.parent.mkdir(parents=True, exist_ok=True)
    readme_manifest.write_text(
        json.dumps(readme_media, indent="\t") + "\n", encoding="utf-8"
    )

    report = {
        "format": "tandoor.video",
        "schemaVersion": 0,
        "generatedBy": "scripts/visuals/compose_video.py",
        "measurements": measured_path(args.measurements),
        "simulatedEndSeconds": round(sim_end, 3),
        "window": window,
        "shownTandoorShare": round(min(sim_end / tandoor, 1.0), 4),
        "shownCyclesShare": round(min(sim_end / cycles, 1.0), 4),
        "shownAtTimesRealTime": round(sim_end / args.seconds, 3),
        "frames": total_frames,
        "fps": args.fps,
        "seconds": args.seconds,
        "outputs": {
            "webm": file_record(webm, ""),
            "mp4": file_record(mp4, ""),
            "posterPng": file_record(poster_png, ""),
            "readmeStillPng": file_record(still_png, base_url + still_png.name),
            "readmeStillWebp": file_record(still_webp, base_url + still_webp.name),
            "readmeAvif720": file_record(avif_720, base_url + avif_720.name),
            "readmeWebp960": file_record(webp_960, base_url + webp_960.name),
            "docsStillWebp": file_record(docs_still, ""),
            "readmeManifest": file_record(readme_manifest, ""),
        },
        "commands": commands,
    }
    (out / "build.json").write_text(
        json.dumps(report, indent="\t") + "\n", encoding="utf-8"
    )
    print(json.dumps(report["outputs"], indent="\t"))
    print(json.dumps({"simulatedEndSeconds": report["simulatedEndSeconds"]}))


if __name__ == "__main__":
    main()
