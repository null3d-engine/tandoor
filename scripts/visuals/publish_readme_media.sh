#!/bin/sh
# Publish the README comparison animation to the readme-media branch.
#
# The README points its picture sources at raw.githubusercontent.com on this
# branch, so the animated files stay out of main. The script creates the branch
# from a temporary repository when it does not exist, and adds a commit to it
# when it does. Only the media files are on the branch.
#
#   scripts/visuals/publish_readme_media.sh
#
# Run it after compose_video.py has written out/visuals/readme-media.

set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
media=$root/out/visuals/readme-media
files="readme-demo-still.png readme-demo-still.webp readme-demo-720.avif readme-demo-960.webp"

for name in $files; do
	if [ ! -f "$media/$name" ]; then
		echo "publish_readme_media: missing $media/$name" >&2
		exit 1
	fi
done

remote=$(git -C "$root" remote get-url origin)
temporary=$(mktemp -d)
trap 'rm -rf "$temporary"' EXIT

git -C "$temporary" init -q
git -C "$temporary" remote add origin "$remote"
if git -C "$temporary" fetch -q origin readme-media 2>/dev/null; then
	git -C "$temporary" checkout -q -B readme-media FETCH_HEAD
fi
for name in $files; do
	cp "$media/$name" "$temporary/$name"
done
git -C "$temporary" add $files
git -C "$temporary" -c user.name="Ramesh Nair" \
	-c user.email=ram@hiddentao.com commit -q \
	-m "docs: refresh the README comparison animation"
git -C "$temporary" push -q origin HEAD:readme-media

commit=$(git -C "$temporary" rev-parse HEAD)
python3 - "$root" "$commit" <<'PY'
import hashlib
import json
import os
import sys
from pathlib import Path

root = Path(sys.argv[1])
commit = sys.argv[2]
branch = "readme-media"
base = f"https://raw.githubusercontent.com/null3d-engine/tandoor/{commit}/"
media = root / "out" / "visuals" / "readme-media"
files = []
for name in (
    "readme-demo-still.png",
    "readme-demo-still.webp",
    "readme-demo-720.avif",
    "readme-demo-960.webp",
):
    path = media / name
    files.append(
        {
            "name": name,
            "bytes": path.stat().st_size,
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
            "url": base + name,
        }
    )
record = {"branch": branch, "commit": commit, "files": files}
(root / "out" / "visuals" / "readme-media" / "publish.json").write_text(
    json.dumps(record, indent="\t") + "\n", encoding="utf-8"
)
if os.environ.get("README_MEDIA_NO_MANIFEST") == "1":
    print("pushed readme-media " + commit + " (manifest update skipped)")
    raise SystemExit(0)
manifest_path = root / "scripts" / "visuals" / "readme-media.json"
manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
measurement_path = root / "scripts" / "visuals" / "tandoor-vs-cycles.measurements.json"
measurement = json.loads(measurement_path.read_text(encoding="utf-8"))
manifest["branch"] = branch
manifest["commit"] = commit
manifest["baseUrl"] = base
manifest["settings"] = measurement["settings"]
manifest["inputs"] = measurement["inputs"]
manifest["gate"] = measurement["protocol"]["gate"]
manifest["tandoorMedianWallSeconds"] = measurement["tandoor"]["medianWallSeconds"]
manifest["tandoorRangeWallSeconds"] = measurement["tandoor"]["rangeWallSeconds"]
manifest["cyclesProcessWallSeconds"] = measurement["cycles"]["processWallSeconds"]
manifest["cyclesToTandoor"] = measurement["ratio"]["cyclesToTandoor"]
manifest["reducedMotion"] = "readme-demo-still.webp"
manifest["files"] = [
    {
        "path": str((media / name).relative_to(root)),
        "bytes": (media / name).stat().st_size,
        "sha256": hashlib.sha256((media / name).read_bytes()).hexdigest(),
        "url": base + name,
    }
    for name in (
        "readme-demo-still.png",
        "readme-demo-still.webp",
        "readme-demo-720.avif",
        "readme-demo-960.webp",
    )
]
manifest_path.write_text(
    json.dumps(manifest, indent="\t") + "\n", encoding="utf-8"
)
print("pushed readme-media " + commit)
PY
