---
id: cli
title: Command line
summary: "The tandoor commands: devices, smoke, validate, probe, mask and bake, plus the parity comparison."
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
that the material samples, and repeats for each; the audit always samples the
shipped (density-report) side, every page `sampledSizes` entry and, when the
description has a direction block and the direction output is enabled (the
probe default), the direction side. It does not add the bake page side unless
one of those sides names it. With no `--sampled-size`, only those sides are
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
the exact file.
`--mask <file>` writes the page's chart mask: one byte for each page texel, 0 or
1, with row 0 at v = 0 and the texels in row order. `--raster-record <file>`
writes one 12-byte entry for each shading texel, in page order: the page texel,
its owner triangle and its stored barycentrics, each a little-endian `u32`.
Both are opt-in; without the flags no file is written. When the run also writes
a manifest, it records each file's name, byte count and SHA-256, plus the raster
record's digest. The digest proves that two records are the same; the chart
mask, not the digest, is the chart set. Without `--force`, an existing mask or record file is refused.
`--footprint-distance <file>` runs the footprint distance diagnostic and writes
a text histogram to the file. For every secondary hit that lands outside a
chart, it records how far the containing texel's centre is from the nearest
chart texel's centre, in six buckets: below 1, 2, 3, 8 and 16 texels, then 16 or
more. The distances are in the bake page's texels; at a half-size page they
halve. The table covers each target and the page, with the checked and outside
counts, the bucket counts and their shares. Use it without `--out`: the
diagnostic writes only its own file, and the bake output and manifest do not
change. A run that fails the footprint check stops with the footprint error
before the histogram is written.
The progress lines name each trace band's row range as it finishes. Ctrl-C stops
the bake between bands.

The probe stops before tracing when the selected page fails an input audit:

- two charts cover the same texel at any sampled size, including two different
  models or two copies of one mesh placed at one atlas position. A pair is
  exempt when the triangles are in one light-map island without positive-area
  overlap, when they share a 3D edge, or when their light-map areas touch at a
  single point. A same-mesh pair also passes when the smaller triangle is below
  one square texel at that size and their UV interiors do not overlap; the
  manifest counts those shares. A UV-only weld across non-adjacent 3D positions
  fails only when its smaller triangle is at or above one square texel. A
  positive-area UV overlap and a shared texel between different meshes are
  faults;
- a visible triangle has no light-map area;
- a material's colour, metallic-roughness, normal, occlusion, emissive or
  extension texture slot reads the page's light-map coordinate set. A
  `KHR_texture_transform` `texCoord` override is honoured. A non-core slot is
  named by its extension and slot;
- two charts are closer than the margin for that sampled size. The page declares
  margins in `chartMarginTexels`; a size the page omits uses the default of 8
  texels. The margin is a deliberately conservative choice, not the loader's
  ring; a pair disjoint at a large page can collide at a coarser one. Pairs whose
  triangles belong to one mesh are not margin pairs.

It also stops on a radiance texel that is not finite. Overlap and margin errors
name the sampled size and the triangles and materials; zero-area errors name the
triangle and material; target-coverage errors name the target; UV-set errors
name the material and texture. The non-finite error names the page, the texel
count and the first texels (up to 16); validation rejects the input ranges that
would otherwise reach it.

The manifest records the page identity, the per-size audit counts, the chart
counts, the density-report, bake and sampled sizes, the coarsest margin, each
model's texel density and worst coarsest-size margin, the calibration (the
linear E/pi radiance convention, the consumer's near-black line and the
intensity convention), the actual mode, diffuse bounces and samples, and the
measured timings. The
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
  audit always samples the density-report side, the page's own `sampledSizes`
  and the description's direction side when its direction output is enabled.
- `--software` uses the software hierarchy instead of hardware ray queries.
- `--max-outside-chart-share <fraction>` overrides the description's
  `settings.maxOutsideChartShare`; the fraction must be from 0 to 1.
- `--direction [PATH]` also writes the direction EXR when the description has a
  direction block. With no value the file is `<stem>-direction.exr`; a value
  names the exact file.
- `--mask <file>` writes the page's chart mask, and `--raster-record <file>`
  writes the per-texel raster record, as `probe` does. The manifest records their
  names, byte counts, SHA-256 values and the record digest.
- `--rows START:END` runs a diagnostic row-band probe. `START` and `END` are
  zero-based page row indices with `END` excluded; the range must be non-empty
  and fit inside the page. The tracer runs only the fixed full-width bands that
  intersect the range, 512 rows on the hardware path and 256 rows on the
  software path, so the traced rows expand to whole bands. The EXR keeps the
  full page dimensions: rows inside the traced bands hold the same values as a
  full-page trace, and rows outside the traced bands are zero. The run records
  `rows` in the manifest with `diagnostic: true` and the requested and traced
  row spans. In this mode the input audit, target-chart coverage and footprint
  checks are diagnostic and do not stop the run, and the calibration counts
  cover the traced rows only. A row-band manifest is a diagnostic probe, never
  a gate product; gate and parity consumers must reject any manifest that has
  `rows`.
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
audit, footprint and non-finite errors name the page. The audit and footprint
errors stop a full-page bake; in row-band diagnostic mode they are diagnostics
and the bake exits 0. Ctrl-C cancels the token between bands. The facade checks
the token before it writes, so a cancel before the write writes no radiance,
direction or manifest files and exits with `the bake was cancelled`; files from
an earlier bake stay in place. A chart mask or raster record requested in the
same run was written before tracing and remains. A cancel that arrives while
the files are written cannot be undone: the command exits non-zero with a
generic message that points to the output folder for a complete radiance and
manifest pair and names no individual files.

The two files are written to temporary names in the destination folder and
renamed into place, radiance first and manifest last. If a write or rename
fails, the temporary files are removed and the command exits non-zero; the
message names any file that survived. On a platform whose rename cannot replace
an existing file, the rename fails and the old file stays; the command reports
it, so a partial pair is never reported as success. With `--force`, a completed
bake replaces both the radiance file and the manifest.

## `mask <scene> <bake>`

Rasterises one page and writes its chart mask without tracing, so a diagnostic
can obtain the candidate's own chart set without a bake. It takes `--page`,
`--shipped-size` and `--sampled-size` as `probe` does, plus:

- `--out <file>` writes the chart mask: one byte for each page texel, 0 or 1,
  row 0 at v = 0, in row order.
- `--raster-record <file>` also writes the per-texel raster record.
- `--force` replaces existing files.

It runs the same input audit as the bake and fails on the same faults. The
audit includes the description's direction side, as the `bake` command does; a
library caller can choose `DirectionOutput::Off` to leave that side out. It
prints the page's texel count, valid (chart) texels, charts, mirrored triangles
and degenerate triangles, which are the counts the bake reports for the same
page. It does not trace, so it needs no GPU.

## `tandoor-parity compare`

Compares two linear radiance EXRs over chart texels. The chart set comes from
`--mask` (an EXR mask), `--gltf` with `--bake` (rasterise the page), or
`--whole-page`.

`--candidate-mask <file>` reads the candidate's own chart mask, as
`tandoor mask --out` writes it: one byte for each texel, 0 or 1, row 0 at
v = 0. The comparison reads the reference's chart mask restricted to the texels
that the candidate marks, so a texel the candidate does not own cannot decide
the gate. Without the flag the behaviour is unchanged, and the report's mask
line names the restriction when one applies.

## Exit codes

0 for success. 1 for a bad input, a failed device, a failed validation or a
failed or refused bake or probe. The message names the file and the fault. 2 for
a command-line usage error from the argument parser. Ctrl-C during a probe or a
bake exits non-zero: a cancel before the write reports `the bake was cancelled`,
and a cancel during the write reports the late-cancel message that points to
the output folder.
