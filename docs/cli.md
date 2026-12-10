---
id: cli
title: Command line
summary: "The tandoor commands: devices, smoke, validate, probe and bake."
---

# Command line

```sh
tandoor <command>
```

## `devices`

Lists every wgpu adapter, whether it supports ray queries, and the limits that
matter: buffer size, storage binding size, BLAS primitives and TLAS instances.

## `smoke`

Builds a triangle's acceleration structures, traces one ray in a compute shader,
and reads the hit back. It is the smallest proof that this machine's hardware
path works.

## `validate <bake>`

Reads a bake description and checks its references and ranges. It prints the
page, light and group counts.

## `probe <scene> <bake>`

Traces one page and measures it. The scene argument must be the file that the
description's `scene.file` names, resolved beside the description; a mismatch is
an error. `--page` selects the page index (default 0);
only that page's targets are rasterised, with the page's own `uvSet`.
`--shipped-size` sets the page side at which each model's texel density is
reported; it defaults to the bake page's side. `--sampled-size` names a page side
that the material samples, and repeats for each; the page's own `sampledSizes`
and the shipped size are always audited. With neither, only the shipped size is
audited, because Tandoor writes radiance and does not require a map it does not
write. `--samples` overrides the
description's sample count, `--software` uses the software hierarchy on any
adapter, and `--out <folder>` writes the radiance EXR and the manifest. The
probe's `--out` is always a folder, so a path that ends in `.exr` names a
directory here, unlike `bake`. Without `--force`, it refuses to overwrite an
existing page-named EXR or `manifest.json` in that folder.
`--max-outside-chart-share <fraction>` overrides the description's
`settings.maxOutsideChartShare`; the fraction must be from 0 to 1.
`--direction [PATH]` also writes the direction EXR when the description has a
direction block. With no value the file is `<stem>-direction.exr`; a value names
the exact file. The progress lines name each trace band's row range as it
finishes. Ctrl-C stops the bake between bands.

The probe stops before tracing when the selected page fails an input audit:

- two charts cover the same texel at any sampled size, including two different
  models or two copies of one mesh placed at one atlas position. A pair is
  exempt when it shares a 3D edge or its light-map areas touch at a single point
  without positive-area overlap; a UV-only weld across non-adjacent 3D positions
  is refused. A shared texel between different charts is a fault even when their
  UV areas do not overlap;
- a visible triangle has no light-map area;
- a material's colour, metallic-roughness, normal, occlusion, emissive or
  extension texture slot reads the page's light-map coordinate set. A
  `KHR_texture_transform` `texCoord` override is honoured. A non-core slot is
  named by its extension and slot;
- two charts are closer than Tandoor's 8-texel margin at any sampled size. The
  margin is a deliberately conservative choice at every size, not the loader's
  ring; a pair disjoint at a large page can collide at a coarser one.

It also stops on a radiance texel that is not finite. Each audit error names the
triangle and material indices and the sampled size that caused it. The
non-finite error names the page, the texel count and the first texel; validation
rejects the input ranges that would otherwise reach it.

The manifest records the page identity, the per-size audit counts, the chart
counts, the shipped, bake and sampled sizes, the coarsest margin, each model's
texel density and worst coarsest-size margin, the calibration (the linear E/pi
radiance convention, the engine's near-black line and the intensity convention),
the actual mode, diffuse bounces and samples, and the measured timings. The
back-facing count stays 0 until that measurement lands; the footprint and
outside-chart counts come from the traced secondary hits. See the [manifest
reference](reference/manifest.md).

## `bake <scene> <bake>`

Runs one page end to end: it loads the scene, rasterises the page, audits it,
traces it and writes the radiance EXR and the manifest.

```sh
tandoor bake fixtures/demo/demo-room.glb fixtures/demo/demo-room.bake.json \
  --page demo --samples 256 --out out/room
```

The scene argument must be the file that the description's `scene.file` names,
resolved beside the description; a mismatch is an error. The command takes the
probe's tracing options. It adds a page name and a file target:

- `--page <name-or-index>` selects the page. An all-digit value is the
  zero-based index; every other value is the page's name. The default is index
  0. Because an all-digit value is always an index, a page whose name is all
  digits cannot be selected by name.
- `--samples <n>` overrides the description's sample count.
- `--shipped-size <n>` sets the page side for each model's texel density. It
  defaults to the bake page's side.
- `--sampled-size <n>` adds a page side to the audit; repeat it for each. The
  page's own `sampledSizes` and the shipped size are always audited.
- `--software` uses the software hierarchy instead of hardware ray queries.
- `--max-outside-chart-share <fraction>` overrides the description's
  `settings.maxOutsideChartShare`; the fraction must be from 0 to 1.
- `--direction [PATH]` also writes the direction EXR when the description has a
  direction block. With no value the file is `<stem>-direction.exr`; a value
  names the exact file.
- `--out <path>` writes the files. A folder receives the radiance EXR and
  `manifest.json`; the EXR is named after the sanitised page name. A page name
  keeps its ASCII letters, digits, `-` and `_`; each other character becomes
  `-`; an empty stem becomes `radiance`. Two page names can share one stem, such
  as `a/b` and `a-b`. A path that ends in `.exr`, in any letter case, names the
  radiance file, and the manifest goes beside it as `manifest.json`.
- `--force` replaces existing files. Without it, the command refuses to
  overwrite the page-named EXR, `manifest.json`, or the requested `.exr`, and
  names every file it would have replaced.

Each trace band prints its completed percentage and the seconds since the bake
started. The summary prints the mode, samples, diffuse bounces, the page's valid
texels and charts, the ray count, the trace and wall seconds, the audit status,
the footprint status and the paths written. The footprint status comes from the
bake report, so a run without `--out` reports it too.

A direction choice without a description's direction set, a description without
lights, a zero sample count and an out-of-range index name their own value; the
audit, footprint and non-finite errors name the page. Ctrl-C cancels the token between bands. The facade checks
the token before it writes, so a cancel before the write writes nothing and
exits with `the bake was cancelled`; files from an earlier bake stay in place. A
cancel that arrives while the files are written cannot be undone: the command
reports it and exits non-zero, and the error names any file that survived.

The two files are written to temporary names in the destination folder and
renamed into place, radiance first and manifest last. If a write or rename
fails, the temporary files are removed and the command exits non-zero; the
message names any file that survived. On a platform whose rename cannot replace
an existing file, the rename fails and the old file stays; the command reports
it, so a partial pair is never reported as success. With `--force`, a completed
bake replaces both the radiance file and the manifest.

## Exit codes

0 for success. 1 for a bad input, a failed device, a failed validation or a
failed or refused bake or probe. The message names the file and the fault. 2 for
a command-line usage error from the argument parser. Ctrl-C during a probe or a
bake exits non-zero with `the bake was cancelled`.
