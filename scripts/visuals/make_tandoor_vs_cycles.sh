#!/bin/sh
# Build the tandoor and Cycles bake-time video from the repository's demo scene.
#
#   scripts/visuals/make_tandoor_vs_cycles.sh
#
# The measurement bakes the demo page with both tools, the render turns the
# tandoor EXR into the camera view, and the compose step writes the frames, the
# WebM, the MP4 and the poster. The Cycles bake takes minutes; queue the whole
# command with the machine's job queue when the machine is shared.
#
# A Cycles run that is already measured can be merged instead of repeated:
#
#   scripts/visuals/make_tandoor_vs_cycles.sh \
#       --cycles-report out/visuals/cycles-full/cycles.json \
#       --cycles-wall 1480.2

set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$root"

python3 scripts/visuals/tandoor_vs_cycles.py --build "$@"

blender --background --python scripts/visuals/render_reveal.py -- \
	fixtures/demo/demo-room.glb \
	fixtures/demo/demo-room.bake.json \
	out/visuals/tandoor-runs/run-1/demo.exr \
	out/visuals/frames/lit.png \
	--width 1200 --height 676 --exposure 0.5

python3 scripts/visuals/compose_video.py --lit out/visuals/frames/lit.png
