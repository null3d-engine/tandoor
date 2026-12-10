---
id: reference/manifest
title: Manifest
summary: "The JSON that records a bake's inputs, page identity, audit, calibration, tracer settings, counts and timings."
---

# Manifest

Every probe with `--out` writes `manifest.json` beside the radiance EXR. It is
the baker's own record; the encoder reads the EXR and the glTF, not this file.
Schema version 0 is a draft.

## Members

| Member | Value |
| --- | --- |
| `format` | `tandoor.manifest`. |
| `schemaVersion` | `0`. |
| `baker` | The baker's name and version. |
| `adapter` | The GPU's name, backend, driver, driver info and device type. |
| `inputs` | The scene and bake-description SHA-256 hashes, plus the description's `sources` entries. |
| `settings` | The settings the tracer ran with: `mode`, `samples`, `diffuseBounces`, `seed`, `indirectClamp`, `gain`, `denoise` and `maxOutsideChartShare` (the effective footprint limit). |
| `trace` | The actual path and counts: `mode` (`hardware` or `software`), `diffuseBounces`, `samples` and `bvhNodes` (0 on the hardware path). |
| `page` | The page's `name`, `width`, `height`, `uvSet` and the light rig it traced, below. |
| `audit` | The input audit's counts, shipped size and per-model densities, below. |
| `calibration` | The radiance convention and intensity convention, below. |
| `direction` | The direction map's record, when one was written, below. |
| `outputs` | The files written, with each output's kind (`radiance` or `direction`). |
| `timings` | `load`, `setup`, `structures` (hardware only), `bvh` (software only), `raster` and `trace`, in seconds. |
| `texels` | `pageTexels`, `validTexels`, `mirroredTriangles` and `degenerateTriangles`. `backFacing` is 0 until that measurement lands. |
| `footprint` | The secondary-hit test: the page's checked and outside-chart hit counts and shares, the effective limit, the chart-mask bytes and one record per target, below. |
| `warnings` | Anything the bake wants the reader to know. |

The light rig records what the page actually baked after its `lightGroups`
filter. `groups` lists each resolved group and its mode, in declaration order; a
page that names no groups records every declared group. `lights` lists each
selected light with its name, group and resolved mode, in description order;
`lightCount` is that list's length. `directIndirect` and `indirect` count the
selected lights by mode. The direct pass samples the direct-indirect lights with
positive power; every selected light takes the bounces. `excludedUngrouped`
names the lights a named page left out because they belong to no group.

## The audit

| Member | Value |
| --- | --- |
| `shippedSize` | The page side at which each model's density is reported. It defaults to the bake page's side and comes from `--shipped-size`. |
| `bakeSize` | The bake page's larger side. |
| `sampledSizes` | The page sides the audit rasterised, ascending. The default is the shipped size only: Tandoor writes radiance, so it does not require a map it does not write. A page whose consumers sample a half-size direction level lists that side in its own `sampledSizes`, and the caller's `--sampled-size` values are added. The shipped size is always included. |
| `coarsestSize` | The smallest sampled page. |
| `chartOverlaps` | Over every sampled size, the triangle pairs that cover the same texel. The rasteriser checks every triangle on the page, so two different models and two copies of one mesh at one atlas placement are both found. A pair is exempt when it shares a 3D edge or its light-map areas touch at a single point without positive-area overlap; a UV-only weld across non-adjacent 3D positions is refused. A shared texel between different charts is a fault even when their UV areas do not overlap. |
| `zeroAreaTriangles` | Visible triangles with no light-map area. Collapsed slivers with no visible extent are not counted; a triangle collapsed in world space owns no texel. |
| `textureUvSetConflicts` | Always 0 in a written manifest: the scene loader refuses a material texture that reads the light-map set before a page is rasterised. |
| `marginConflicts` | Over every sampled size, the chart pairs closer than Tandoor's margin. |
| `marginTexels` | Tandoor's chart margin at every sampled size: 8 texels. The loader pads the page it loads with its own ring; the audit's per-size 8 is a deliberately conservative choice, and at a coarse size it covers a wider world-space gap. |
| `worstMarginTexels` | The least margin at the coarsest sampled size, or `null` when no pair came within the margin. |
| `sizes` | One entry for each sampled size: `size`, `charts`, `chartOverlaps`, `marginConflicts` and `worstMarginTexels`. |
| `models` | One entry for each mesh with chart texels: `mesh`, `name`, `density` (chart texels at the shipped size per square metre of world surface) and `worstMarginTexels` (the least distance from one of its charts to another chart, at the coarsest sampled size; `null` when no pair came within the margin). |

A page that fails any audit stops the bake with an error that names the triangle,
material indices and sampled size. A chart pair disjoint at a large sampled page
can share a texel at a coarser one, so the overlap and margin checks run at every
sampled size; the per-model density uses the shipped size.

## The footprint

The footprint test follows secondary indirect rays to the page. A counted hit is
a secondary indirect hit on a target surface with nonzero alpha, at the point the
engine would sample the page. Blockers, fully clear surfaces, the primary texel
and shadow-ray occluders do not count.

| Member | Value |
| --- | --- |
| `status` | `passed`, or `notChecked` when no secondary hit was checked. A failing page stops the bake with a named error, so a written manifest holds a passed page. |
| `checkedHits` | Secondary indirect hits on target surfaces with nonzero alpha. |
| `outsideChartHits` | Those hits whose light-map coordinate falls outside a chart. |
| `outsideChartShare` | `outsideChartHits` divided by `checkedHits`. |
| `pageCoveredShare` | The share of page texels that a chart covers. |
| `maxOutsideChartShare` | The effective page limit, from the description (default 1%) or the caller's override. `settings.maxOutsideChartShare` records the same limit. |
| `chartMaskBytes` | The bytes of the coverage mask uploaded for the trace. |
| `targets` | One record for each target in mesh order: `mesh`, `name`, `checkedHits`, `outsideChartHits`, `outsideChartShare` and `status`. A target's status is `passed`, `failed`, or `notChecked` when it has no hits. |

The page's outside share must stay within the limit. A target fails when it has
at least 16 checked hits and more than 5% of them land outside a chart. A target
with fewer than 16 checked hits cannot fail; the page-wide share covers it.

### Coordinates

A light-map coordinate within 1e-6 of a page edge, including up to 1e-6 outside
it, reads the edge texel, so a coordinate of exactly 1.0 is the last texel; a
coordinate further outside is outside. A coordinate on an interior texel edge
reads the texel to its right or below, as a nearest read does. A chart-boundary
hit can therefore read the uncovered texel after the chart, or round back to the
covered one; the share limits absorb that boundary noise. A hit in a covered
texel beside a chart counts as covered even when a bilinear tap reaches the
gutter, because the loader's padding holds the chart's edge value.

## The calibration

| Member | Value |
| --- | --- |
| `radiance` | `linear E/pi`, the radiance the EXR stores. |
| `nearBlackRadiance` | The engine's near-black line in linear light at map scale 1: about `0.002276`, the midpoint between the decodes of sRGB bytes 7 and 8. |
| `nearBlackTexels` | Page texels whose largest channel is below the line. |
| `nearBlackShare` | That count divided by `pageTexels`. |
| `intensityConvention` | `map scale times material intensity`: how the engine turns the encoded map into surface light. |
| `unitScale` | The scene's `unitScale`, the metres in one scene unit. |

## The direction record

When a bake writes a direction map, `direction` holds:

| Member | Value |
| --- | --- |
| `file` | The direction EXR's name. |
| `size` | The map's side in texels. |
| `rangeCut` | True when each light's range cut its effect off. |
| `lights` | The resolved light names, in request order. |
| `coveredTexels` | The direction page texels that a chart covers. |
| `zeroVectors` | Covered texels whose light sum had no direction. |
| `zeroShare` | `zeroVectors` divided by `coveredTexels`. |
| `rays` | The shadow rays the pass cast. |
| `seconds` | The pass's measured time. |
| `deterministic` | True: the pass has no random samples. |

`outputs` gains an entry with `kind` `direction` beside the radiance entry. The
shape is:

```json
{
  "direction": {
    "file": "demo-direction.exr",
    "size": 2048,
    "rangeCut": true,
    "lights": ["key", "fill"],
    "coveredTexels": 2660000,
    "zeroVectors": 0,
    "zeroShare": 0.0,
    "rays": 123456789,
    "seconds": 0.5,
    "deterministic": true
  },
  "outputs": [
    { "file": "demo.exr", "kind": "radiance", "lightGroup": null },
    { "file": "demo-direction.exr", "kind": "direction", "lightGroup": null }
  ]
}
```

The direction counts in this shape example are illustrative.

## Example

```json
{
  "format": "tandoor.manifest",
  "schemaVersion": 0,
  "trace": { "mode": "hardware", "diffuseBounces": 1, "samples": 64, "bvhNodes": 0 },
  "page": {
    "name": "demo",
    "width": 4096,
    "height": 4096,
    "uvSet": 1,
    "lightRig": {
      "groups": [
        { "name": "room", "mode": "indirect" },
        { "name": "spill", "mode": "direct-indirect" }
      ],
      "lights": [
        { "name": "key", "group": "room", "mode": "indirect" },
        { "name": "fill", "group": "room", "mode": "indirect" },
        { "name": "spill", "group": "spill", "mode": "direct-indirect" }
      ],
      "lightCount": 13,
      "directIndirect": 1,
      "indirect": 12,
      "excludedUngrouped": []
    }
  },
  "audit": {
    "shippedSize": 4096,
    "bakeSize": 4096,
    "sampledSizes": [4096],
    "coarsestSize": 4096,
    "chartOverlaps": 0,
    "zeroAreaTriangles": 0,
    "textureUvSetConflicts": 0,
    "marginConflicts": 0,
    "marginTexels": 8.0,
    "worstMarginTexels": null,
    "sizes": [
      { "size": 4096, "charts": 186, "chartOverlaps": 0, "marginConflicts": 0, "worstMarginTexels": null }
    ],
    "models": [
      { "mesh": 0, "name": "bench_back", "density": 261033.89, "worstMarginTexels": null },
      { "mesh": 1, "name": "bench_leg_1", "density": 559848.45, "worstMarginTexels": null }
    ]
  },
  "calibration": {
    "radiance": "linear E/pi",
    "nearBlackRadiance": 0.002276452376616281,
    "nearBlackTexels": 6588180,
    "nearBlackShare": 0.392686128616333,
    "intensityConvention": "map scale times material intensity",
    "unitScale": 1.0
  },
  "texels": {
    "pageTexels": 16777216,
    "validTexels": 10645760,
    "backFacing": 0,
    "mirroredTriangles": 195086,
    "degenerateTriangles": 158
  },
  "footprint": {
    "status": "passed",
    "checkedHits": 624968966,
    "outsideChartHits": 91650,
    "outsideChartShare": 0.0001466472816827836,
    "pageCoveredShare": 0.6345367431640625,
    "maxOutsideChartShare": 0.01,
    "chartMaskBytes": 2097152,
    "targets": [
      { "mesh": 6, "name": "ceiling", "checkedHits": 3540283, "outsideChartHits": 18826, "outsideChartShare": 0.00531765, "status": "passed" }
    ]
  }
}
```

The example shortens the 13-light `lights` list to three entries; a real
manifest lists every selected light. It also shortens the footprint's `targets`
list to one illustrative record; a real manifest lists every target.

When a named page leaves ungrouped lights out, the manifest's `warnings` gains
one line: "A page that names groups leaves every ungrouped light out. The
`lightRig` record names them in `excludedUngrouped`, and the manifest warning
repeats their names."

The values above come from the demo's 4096 page at 64 samples and one diffuse
bounce, with the shipped size as the only sampled size. They describe that run;
a bake's own manifest carries its own numbers.
