---
id: cli
title: Command line
summary: "The tandoor commands: devices, smoke, validate, probe, mask and bake, plus the parity comparison."
---

# Command line

```sh
tandoor <command> [--json]
```

Each command prints text for people. The result and the progress go to standard
output; warnings and errors go to standard error. A warning starts with
`warning: `. An error starts with `error: `, and a second line that starts with
`fix: ` says what to change when that is known.

## `--json`

Every command takes `--json`. The run then prints one JSON object to standard
output when it ends, and nothing to standard error. The exit code does not
change. `--json=true` is the same option and `--json=false` turns it off.
`--help` and `--version` print their plain text with `--json` too. A second
Ctrl-C ends the program at once and prints no object.

| Member | Value |
| --- | --- |
| `ok` | `true` when the command succeeded. |
| `command` | The command's name, or `null` when the arguments did not parse. |
| `warnings` | Each warning's `code`, `message`, `page`, `nodes` and `materials`. |
| `result` | What the command measured and wrote. Present when `ok` is `true`. |
| `error` | The `code`, `message`, `page`, `nodes`, `materials` and `fix`. Present when `ok` is `false`. |

`page` and `fix` are `null`, and `nodes` and `materials` are empty, when they do
not apply. Read `code`, not `message`: the code is stable and the text is not.

```sh
tandoor validate room.bake.json --json
```

```json
{
  "ok": false,
  "command": "validate",
  "warnings": [],
  "error": {
    "code": "unknown_name",
    "message": "the scene cannot be baked: target flor of page room is not a mesh node in the glTF",
    "page": "room",
    "nodes": [
      "flor"
    ],
    "materials": [],
    "fix": "use floor in place of flor"
  }
}
```

A successful bake's `result` holds the mode, samples, adapter, scene, page,
texel counts, footprint, trace and timings, and `output` with the paths of the
`radiance`, `manifest` and `direction` files.

The error codes are:

| Code | Cause |
| --- | --- |
| `usage` | The arguments did not parse. |
| `description_unreadable`, `description_syntax`, `description_invalid` | The bake description could not be read, is not the expected JSON, or breaks a rule. |
| `file_unreadable`, `scene_unreadable`, `scene_mismatch` | A file could not be read, the described scene could not be read, or the scene argument is another file. |
| `unknown_name` | A target, blocker, no-shadow-cast entry or material is not in the scene. |
| `unknown_page` | The description has no such page. |
| `missing_light_uv`, `missing_material_uv`, `material_uv_set` | A node has no light-map or material coordinates, or a material reads the wrong set. |
| `scene_invalid`, `raster_failed` | The scene has another fault that stops a bake, such as an index past its vertices or a node inside itself. |
| `no_lights`, `empty_page`, `missing_chart`, `audit_failed` | The page has no light and no emissive surface that reaches it, no texel, a target without texels, or a chart fault. |
| `footprint_failed`, `non_finite_radiance` | The traced page failed its own check. |
| `invalid_option`, `no_direction` | An option is out of range, or asks for a direction map that the description does not define. |
| `output_exists`, `output_of_another_page`, `invalid_output`, `output_locked`, `output_partial`, `write_failed` | An output exists, belongs to another page, has an unusable path, is in a folder that another run holds, was partly written, or could not be written. |
| `no_adapter`, `no_ray_query`, `gpu_failed`, `smoke_missed` | The machine has no usable GPU path, or the GPU failed. |
| `cancelled`, `signal_handler` | Ctrl-C stopped the run, or its handler could not be installed. |

## Warnings

A bake reads the parts of glTF that its light needs. When the scene holds
something that would change the light and that the bake does not read, the bake
says so on standard error, names the material and its nodes, and records the
message in the manifest. `validate` gives the same warnings without a GPU. An
input that cannot matter gives no warning: an unused material, a normal map with
a zero scale, or a value that the description replaces.

| Code | The bake does not read |
| --- | --- |
| `ignored_normal_texture`, `ignored_coat_normal_texture` | Normal maps and clear-coat normal maps. |
| `ignored_anisotropy_texture`, `ignored_iridescence_texture` | The textures of `KHR_materials_anisotropy` and `KHR_materials_iridescence`. |
| `ignored_iridescence_factor`, `ignored_dispersion` | An iridescence factor between 0 and 1, and a dispersion above 1; both are read as 1. |
| `ignored_volume`, `ignored_diffuse_transmission` | `KHR_materials_volume` and `KHR_materials_diffuse_transmission`. |
| `ignored_specular_glossiness`, `ignored_unlit` | `KHR_materials_pbrSpecularGlossiness` and `KHR_materials_unlit`. |
| `ignored_vertex_colour` | Vertex colours that are not white. |
| `ignored_skin`, `ignored_morph_weights`, `ignored_instances`, `ignored_visibility` | Skins, morph weights, `EXT_mesh_gpu_instancing` and `KHR_node_visibility`. |
| `ignored_scene_light` | A glTF light that the description does not list. |
| `ignored_denoise` | `settings.denoise`; there is no denoiser. |
| `unknown_field` | A field that has no meaning, at the top of the bake description or in a light, a group or the direction block. The message names the nearest known field, because it may be misspelt. |

Six more warnings describe what the bake does: `full_metal_target` names a
target whose texels store zero, `ungrouped_lights` names the lights that a page
with `lightGroups` leaves out, `row_band` marks a `--rows` run, `stale_output`
names the files of the page's earlier bake that this one neither replaces nor
deletes, `folder_not_locked` names an output folder whose disk has no file locks,
and `crossing_limit` counts the rays that lost light at the [limit of 16 transparent
crossings](concepts/fidelity-limits.md#sixteen-transparent-crossings-on-a-shadow-ray).

## `devices`

Lists every wgpu adapter, whether it supports ray queries, and the limits that
matter: buffer size, storage binding size, BLAS primitives and TLAS instances.

## `smoke`

Builds a triangle's acceleration structures, traces one ray in a compute shader,
and reads the hit back. It is the smallest proof that this machine's hardware
path works.

## `validate <bake>`

Checks a bake description and the scene that it names, without a GPU. It prints
the page, light and group counts, and one line for each page.

It makes every check that `bake` makes before it opens the device, for every
page:

- the description's fields, references and ranges. An unknown field of the
  scene, a page, a material override or the settings is an error that names it
  and the nearest known one; elsewhere it is a [warning](#warnings);
- the scene file, resolved beside the description;
- each target, blocker, no-shadow-cast entry and material name. One error lists
  every name that the scene does not hold, and suggests the nearest one;
- each target's light-map coordinates and the lights that the page selects;
- the input audit that [`probe`](#probe-scene-bake) lists, at the page's own
  size, its `sampledSizes` and the description's direction size.

The first page with a fault stops the run. `--description-only` checks the
description and does not open the scene, for a description whose scene is not
there yet.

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
existing page-named EXR or manifest in that folder.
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
counts, the bucket counts and their shares. It does not combine with `--out`: the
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

It also stops on a radiance texel that is not finite. An audit error has one line
for each pair of nodes at each sampled size, with their materials, the number of
triangle pairs and the first pair; a zero-area line names one node.
Target-coverage errors name the target; UV-set errors name the material, the
texture and the nodes. The non-finite error names the page, the texel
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
  paths from its own folder, byte counts, SHA-256 values and the record digest.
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
- `--out <path>` writes the files. A folder receives the radiance EXR as
  `<stem>.exr` and the manifest as `<stem>.manifest.json`, so several pages can
  share one folder. The stem is the page name with its ASCII letters, digits,
  `-` and `_`; each other character becomes `-`, and an empty stem becomes
  `radiance`. A path that ends in `.exr`, in any letter case, names the radiance
  file, and the manifest goes beside it with the same stem.
- `--force` replaces the page's existing files. Without it, the command refuses
  to overwrite the EXR or the manifest, and names every file it would have
  replaced. A file that another page's manifest names is refused even with
  `--force`, in any folder: two page names can share one stem, such as `a/b` and
  `a-b`.

Each trace band prints its completed percentage and the seconds since the bake
started. The summary prints the mode, samples, diffuse bounces, the page's name,
its place among the description's pages, its valid texels and charts, the ray count, the trace and wall seconds, the audit status,
the footprint status and the paths written. The footprint status comes from the
bake report, so a run without `--out` reports it too.

A direction choice without a description's direction set, a description without
lights, a zero sample count and an out-of-range index name their own value; the
audit, footprint and non-finite errors name the page. The audit and footprint
errors stop a full-page bake; in row-band diagnostic mode they are diagnostics
and the bake exits 0. Ctrl-C cancels the token between bands. The facade checks
the token before it writes, so a cancel before the write writes no file and
exits with `the run was cancelled`; files from an earlier bake stay in place. A
second Ctrl-C ends the program at once. A cancel that arrives while
the files are written cannot be undone: the command exits non-zero with a
generic message that points to the output folder for a complete radiance and
manifest pair and names no individual files.

The files, with any direction map, chart mask and raster record, are written to
temporary names in their folders and renamed into place, radiance first and
manifest last. The run locks each of these folders for the renames and checks
the owner of each file again, so of two runs that write one name the later one
is refused. The run also tests before it traces that it can write to each folder.
A disk without file locks gives a warning and takes the files after the same
check; two runs that write there at the same time can overwrite each other. A run
waits a minute for another run's lock, and Ctrl-C ends the wait. If the run at its
end does not get the lock, the finished files stay under their temporary names and
the error names them. The lock is a hidden file, `.tandoor.lock`, that stays in the
folder. It ends with its run, even after a crash. It also lists the manifests in
other folders that name files here, so do not delete it while you keep those
files.

A folder that does not exist is created. An output path that is a symbolic link
keeps its link, and the link's target takes the file. A device, a pipe or an open
file, such as `/dev/stdout`, takes the bytes in place, also when a shell points it
at a file: it needs no `--force` and gets no lock.

If a write or rename fails, the temporary files are removed and the command exits non-zero; the
message names any file that survived. On a platform whose rename cannot replace
an existing file, the rename fails and the old file stays; the command reports
it, so a partial set is never reported as success. With `--force`, a completed
bake replaces the page's files. A run that fails its footprint check writes no
chart mask; [`mask`](#mask-scene-bake) gives it.

## `mask <scene> <bake>`

Rasterises one page and writes its chart mask without tracing, so a diagnostic
can obtain the candidate's own chart set without a bake. It takes `--page`,
`--shipped-size` and `--sampled-size` as `probe` does, plus:

- `--out <file>` writes the chart mask: one byte for each page texel, 0 or 1,
  row 0 at v = 0, in row order.
- `--raster-record <file>` also writes the per-texel raster record.
- `--force` replaces existing files.

It checks the page's names and runs the same input audit as the bake, and fails
on the same faults. The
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
a command-line usage error from the argument parser. `--json` does not change
the exit code. Ctrl-C exits with 1: a cancel before the write reports `the run was
cancelled`, and a cancel while a probe or a bake writes reports the late-cancel
message that points to the output folder. A second Ctrl-C exits with 130. A
reader that closes the output's pipe does not stop a run or change its exit code;
an output that cannot be written for another reason, such as a full disk, exits
with 1.
