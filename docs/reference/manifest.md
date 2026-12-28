---
id: reference/manifest
title: Manifest
summary: "The JSON that records a bake's inputs, page identity, audit, calibration, tracer settings, counts and timings."
---

# Manifest

Every probe or bake with `--out` writes `<stem>.manifest.json` beside the
radiance EXR `<stem>.exr`, so each page in a folder keeps its own record. It is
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
| `settings` | The settings the tracer ran with: `mode`, `samples`, `diffuseBounces`, `glossyBounces`, `specularTransport`, `premultiplyAlpha`, `seed`, `indirectClamp`, `gain`, `denoise`, `footprintRingTexels`, `footprintLoadedSize`, `footprintEpsilon`, `footprintTargetEpsilon`, `textureFilter`, `textureMaxLevel` and `maxOutsideChartShare` (a diagnostic). |
| `trace` | The actual path and counts: `mode` (`hardware` or `software`), `diffuseBounces`, `samples` and `bvhNodes` (0 on the hardware path). |
| `page` | The page's `name`, `width`, `height`, `uvSet`, resolved `filter` (default `level0_encoded_bilinear`), `textureMaxLevel` and the light rig it traced, below. |
| `audit` | The input audit's counts, density-report size and per-model densities, below. |
| `calibration` | The radiance convention and intensity convention, below. |
| `direction` | The direction map's record, when one was written, below. |
| `outputs` | The files written, with each output's kind (`radiance` or `direction`) and `sha256`. An EXR with another SHA-256 is not from this bake. Each `file` in the manifest is a path from the manifest's folder: a bare name beside it, or one such as `../maps/demo-direction.exr`. |
| `diagnostics` | Present when `--mask` or `--raster-record` wrote a chart mask or raster record, below. |
| `rows` | Present only for a diagnostic row-band run: the requested and traced page row spans and `diagnostic: true`, below. A manifest with `rows` is not a gate product. |
| `timings` | `load`, `setup`, `structures` (hardware only), `bvh` (software only), `raster` and `trace`, in seconds. |
| `texels` | `pageTexels`, `validTexels`, `mirroredTriangles` and `degenerateTriangles`. `backFacing` is 0 until that measurement lands. |
| `footprint` | The secondary-hit test: the padding ring, the page and target epsilons, the checked, outside-chart and beyond-band counts and shares, the six distance bands, the chart-mask bytes and one record per target, below. |
| `warnings` | The text of each [warning](../cli.md#warnings) that the bake printed, and a note that the bake has no denoiser and does not measure the back-facing count. |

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
| `sampledSizes` | The page sides the audit rasterised, ascending. The set is the shipped size (default the page side), the page's `sampledSizes`, the caller's `--sampled-size` values and, when the description has a direction block and the direction output is enabled, the direction side. The bake page side is not added unless one of those names it. |
| `coarsestSize` | The smallest sampled page. |
| `chartOverlaps` | Over every sampled size, the triangle pairs that cover the same texel and are faults. The rasteriser checks every triangle on the page, so two different models and two copies of one mesh at one atlas placement are both found. A pair is exempt when the triangles are in one light-map island without positive-area overlap, when they share a 3D edge, or when their light-map areas touch at a single point. A same-mesh pair is also allowed when the smaller triangle is below one square texel at that size and their UV interiors do not overlap; those pairs are counted in `subTexelShares`, not here. A UV-only weld across non-adjacent 3D positions fails only when its smaller triangle is at or above one square texel. A positive-area UV overlap and a shared texel between different meshes are faults. |
| `subTexelShares` | Present when the audit allowed a same-mesh sub-texel share, otherwise absent. `count` sums the shared texel centres over the allowed pairs. `worstUvArea` is the largest smaller-triangle area among the allowed pairs, in square texels at the sampled size named by `worstUvAreaSize`; this is the resolution loss. `worstLargerArea` is the larger triangle's area for the pair that set `worstUvArea`, in square texels at the same size. `worstGap` is the least UV gap, in texels at the sampled size named by `worstGapSize`. A size record names its own size for these; the page record can name two different sizes, because the worst area and the least gap can come from different sampled sizes. |
| `zeroAreaTriangles` | Visible triangles with no light-map area. Collapsed slivers with no visible extent are not counted; a triangle collapsed in world space owns no texel. |
| `textureUvSetConflicts` | Always 0 in a written manifest: the scene loader refuses a material texture that reads the light-map set before a page is rasterised. |
| `marginConflicts` | Over every sampled size, the chart pairs closer than the margin for that size. A pair whose triangles belong to one mesh is not a margin pair; the margin holds different meshes apart. |
| `marginTexels` | The default chart margin, in texels, that a sampled size uses when the page does not declare one: 8. The loader pads the page it loads with its own ring; the audit's default is a deliberately conservative choice, and at a coarse size it covers a wider world-space gap. |
| `worstMarginTexels` | The least margin at the coarsest sampled size, or `null` when no pair came within the margin. |
| `sizes` | One entry for each sampled size: `size`, `marginTexels` (the margin that size was audited with), `charts`, `chartOverlaps`, `subTexelShares` (when any), `marginConflicts` and `worstMarginTexels`. |
| `models` | One entry for each mesh with chart texels: `mesh`, `name`, `density` (chart texels at the density-report size per square metre of world surface) and `worstMarginTexels` (the least distance from one of its charts to another chart, at the coarsest sampled size; `null` when no pair came within the margin). |

A page that fails any audit stops the bake before tracing (except a non-finite
radiance fault, which is checked after tracing). Overlap and margin errors name
the sampled size and the triangles and materials; zero-area errors name the
triangle and material; target-coverage errors name the target; UV-set errors
name the material and texture. A chart pair disjoint at a large sampled page
can share a texel at a coarser one, so the overlap and margin checks run at every
sampled size; the per-model density uses the density-report size. In diagnostic
row-band mode the audit counts are recorded but an audit failure and a target
chart with no covered texel do not stop the bake.

## The row-band record

`rows` is absent for a full-page bake. A diagnostic row-band run writes it with:

| Member | Value |
| --- | --- |
| `start` | The first requested page row, zero-based. |
| `end` | The row after the last requested page row. |
| `tracedStart` | The first page row actually traced, at the start of its full-width band. |
| `tracedEnd` | The row after the last page row actually traced. |
| `diagnostic` | Always `true`. The run is a diagnostic probe, never a gate product. |

The tracer runs the full-width 512-row hardware bands or 256-row software bands
that intersect the requested range, so `tracedStart` and `tracedEnd` can extend
past `start` and `end`. The EXR keeps the full page dimensions: texels in the
traced bands match a full-page trace, and rows outside the traced bands are
zero. A consumer that accepts gate products must reject any manifest with
`rows`; `Manifest::gate_product_error` returns the refusal message. The
calibration's `nearBlackTexels` and `nearBlackShare` cover the traced rows only,
and `nearBlackShare` divides by the traced texel count.

## The diagnostics

`diagnostics` is absent unless the run asked for a chart mask or a raster
record. `mask` and `rasterRecord` each hold the file's `file` name, its `bytes`
and its `sha256`. `rasterRecordDigest` is the SHA-256 of the raster record's
bytes; it is present whenever either diagnostic was asked for, even when the
record file itself was not written, so a reader can check the record's identity
without the file. The mask, not the digest, is the chart set.

The mask holds one byte for each page texel, 0 or 1, with row 0 at v = 0 and
the texels in row order. The raster record holds one 12-byte entry for each
shading texel, in page order: the page texel, its owner triangle and its stored
barycentrics, each a little-endian `u32`. Both are diagnostics for parity; they
are not part of the consumer's light-map file.

## The footprint

The footprint test follows secondary indirect rays to the page. A counted hit is
a secondary indirect hit on a target surface with nonzero alpha, at the point the
consumer would sample the page. Blockers, fully clear surfaces, the primary texel
and shadow-ray occluders do not count.

The rule is the loader's padding ring. The loader pads every chart by
`footprintRingTexels` texels at the loaded map's side, so the allowed distance is
the UV width `ringTexels / loadedSize`. The bake page converts that width to
`ringTexels / loadedSize * pageSide` page texels, so the same hit passes at 512,
2048 and 4096. A hit outside a chart within the band keeps its light from the
loader's padding; a hit beyond the band loses it.

The page check runs only when at least two targets contribute checked hits and
the page's checked hits reach the resolution floor `16 / footprintEpsilon`.
Otherwise `pageCheck` records why (`singleTarget` or `belowResolutionFloor`),
the page status is `notChecked`, and the target bands decide; the page's checked
and outside counts and shares stay as diagnostics. A checked page fails when its
beyond-band hits exceed `footprintEpsilon` of its checked hits. A target fails
when its own beyond-band hits exceed `footprintTargetEpsilon` of its own checked
hits; a target with fewer than 16 checked hits cannot fail. The page and target
epsilons differ because one small target can carry a page's whole accepted
residual. Their defaults are 2e-6 and 1e-3. A zero page epsilon is exact: it
allows no beyond hit, so its floor is zero and the page check runs subject to the
two-target rule. In diagnostic row-band mode `pageCheck` is `diagnostic`, every
page and target status is `notChecked`, and the counts stay as diagnostics; the
run never fails on them.

Geometric integrity is a separate failure. A target with light-map area but no
covered texel is refused, and the audit still refuses overlaps, bad margins and
zero-area triangles; the footprint band does not excuse a missing chart. Outside
diagnostic row-band mode, an audit failure stops the bake; in that mode the
geometric integrity failures are recorded as diagnostics and do not stop it.

`maxOutsideChartShare` and the five per cent target threshold are diagnostics.
They no longer decide a bake. The flat outside-chart share and the flat status
stay in the record so a reader can compare the old measurement with the rule.

| Member | Value |
| --- | --- |
| `status` | The banded rule's status: `passed`, or `notChecked` when no hit was checked, the page check did not run, or the run is a diagnostic row band. A failing checked page or target stops a full-page bake with a named error. |
| `pageCheck` | Why the page check ran or did not: `checked`, `singleTarget`, `belowResolutionFloor` or `diagnostic`. When the page is not checked, the target bands decide; `diagnostic` marks a row-band run whose footprint checks do not decide the run. |
| `basis` | `paddingRing`. |
| `ringTexels` | The loader's padding ring, in texels at the loaded map's side. |
| `loadedSize` | The loaded map's side, which sets the ring's UV width. |
| `epsilon` | The page epsilon: the share of the page's checked hits allowed beyond the ring. |
| `targetEpsilon` | The target epsilon: the share of one target's own checked hits allowed beyond the ring. |
| `allowedUvDistance` | `ringTexels / loadedSize`, the ring as a UV distance. |
| `bandTexels` | The ring in bake-page texels: the UV distance times the page side. |
| `checkedHits` | Secondary indirect hits on target surfaces with nonzero alpha. |
| `outsideChartHits` | Checked hits whose light-map coordinate falls outside a chart. |
| `outsideChartShare` | `outsideChartHits` divided by `checkedHits`. Diagnostic. |
| `beyondBandHits` | Outside-chart hits beyond the ring. |
| `beyondBandShare` | `beyondBandHits` divided by `checkedHits`. |
| `pageCoveredShare` | The share of page texels that a chart covers. |
| `maxOutsideChartShare` | The largest flat outside-chart share tolerated as a diagnostic (default 1%). |
| `flatStatus` | The flat rule's status. Diagnostic; the banded rule decides. |
| `targetMinCheckedHits` | The smallest checked-hit count at which a target's flat share can fail (16). Diagnostic. |
| `targetMaxOutsideChartShare` | The largest flat outside-chart share one target tolerates (5%). Diagnostic. |
| `chartMaskBytes` | The bytes of the coverage mask uploaded for the trace. |
| `distanceBuckets` | The page's outside-chart hits in six bands: `underOne`, `underTwo`, `underThree`, `underEight`, `underSixteen` and `sixteenOrMore` page texels. |
| `targets` | One record for each target in mesh order: `mesh`, `name`, `checkedHits`, `outsideChartHits`, `outsideChartShare`, `beyondBandHits`, `beyondBandShare`, `status`, `flatStatus` and `distanceBuckets`. |

A page's accepted residual can concentrate on one small target. The target
epsilon is therefore larger than the page epsilon: the page keeps its strict
value, and the one target that carries the residual records its own share. The
flat shares remain diagnostics, so a flat failure can sit beside a passing
banded status.

A page whose target list is a subset has a smaller checked set, so the same
residual is a larger share there. A single-target page has no cross-target
aggregate at all. The page check therefore needs two contributing targets and
the resolution floor; below either, the target check is the meaningful one and
the page shares remain diagnostics.

The demo's 2048 page checked 2,518,762 hits at b70d9f7; 11,602
(0.4606%) landed outside a chart, all in the 1-2 texel band, so 0 lay beyond the
8-texel band. Its page epsilon is 0, so the page check has exact resolution and
no floor; it runs
and passes, and every target reports 0 beyond. A 256 page with the default page
epsilon has 166,171 checked hits, below the 8,000,000 floor, so the page check
does not run; its two beyond-ring hits are below the floor's resolution, and the
target band decides. The default epsilon scopes this case: the demo's explicit 0
is exact, so a 256 page for that description runs the page check and fails on the
same two hits. That page is not part of the test set.

### Coordinates

A light-map coordinate within 1e-6 of a page edge, including up to 1e-6 outside
it, reads the edge texel, so a coordinate of exactly 1.0 is the last texel; a
coordinate further outside is outside. A coordinate on an interior texel edge
reads the texel to its right or below, as a nearest read does. A chart-boundary
hit can therefore read the uncovered texel after the chart, or round back to the
covered one; the band absorbs that boundary noise and the flat share records it.

The distance is from the containing texel's centre to the nearest chart texel of
any island. A hit within the ring can therefore keep its light from a
neighbouring chart's padding, not its own chart's. A hit in a covered texel
beside a chart counts as covered even when a bilinear tap reaches the gutter,
because the loader's padding holds the chart's edge value.

## The calibration

| Member | Value |
| --- | --- |
| `radiance` | `linear E/pi`, the radiance the EXR stores. |
| `nearBlackRadiance` | The consumer's near-black line in linear light at map scale 1: about `0.002276`, the midpoint between the decodes of sRGB bytes 7 and 8. |
| `nearBlackTexels` | Page texels whose largest channel is below the line. |
| `nearBlackShare` | That count divided by the page texel count, or by the traced row texel count in a diagnostic row-band run. |
| `intensityConvention` | `map scale times material intensity`: how the consumer turns the encoded map into surface light. |
| `unitScale` | The scene's `unitScale`, the metres in one scene unit. |

## The direction record

When a bake writes a direction map, `direction` holds:

| Member | Value |
| --- | --- |
| `file` | The direction EXR's path from the manifest's folder. |
| `size` | The map's side in texels. |
| `rangeCut` | True when each light's range cut its effect off. |
| `lights` | The resolved light names, in request order. |
| `coveredTexels` | The direction page texels that a chart covers. |
| `zeroVectors` | Covered texels whose light sum had no direction. |
| `zeroShare` | `zeroVectors` divided by `coveredTexels`. |
| `rays` | The shadow rays the pass cast. |
| `seconds` | The pass's measured time. |
| `deterministic` | True: the pass has no random samples. |
| `placement` | The page's placement matrix, row-major with the translation in the last column, or `null` when the page had none. It rotated the direction vectors from the GLB frame to the consumer's world; it never touched radiance. |

The `deterministic` flag records a pass with no random samples. The same inputs,
seed and adapter give the same output.

The `placement` value is the raw affine matrix from the description. The bake
applies its normalised rotation: translation never moves a direction, and a
uniform scale cancels. A consumer that applies the raw matrix to a direction
must normalise the result.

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
    "deterministic": true,
    "placement": [
      [0, 0, 1, 0],
      [0, 1, 0, 0],
      [-1, 0, 0, 0],
      [0, 0, 0, 1]
    ]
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
      { "size": 4096, "marginTexels": 8.0, "charts": 189, "chartOverlaps": 0, "marginConflicts": 0, "worstMarginTexels": null }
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
    "validTexels": 10574050,
    "backFacing": 0,
    "mirroredTriangles": 195086,
    "degenerateTriangles": 158
  },
  "footprint": {
    "status": "passed",
    "basis": "paddingRing",
    "ringTexels": 8,
    "loadedSize": 2048,
    "epsilon": 2e-06,
    "targetEpsilon": 1e-3,
    "allowedUvDistance": 0.00390625,
    "bandTexels": 16.0,
    "checkedHits": 642666474,
    "outsideChartHits": 1640422,
    "outsideChartShare": 0.0025525246241489795,
    "beyondBandHits": 0,
    "beyondBandShare": 0.0,
    "pageCoveredShare": 0.6302624940872192,
    "maxOutsideChartShare": 0.01,
    "flatStatus": "passed",
    "targetMinCheckedHits": 16,
    "targetMaxOutsideChartShare": 0.05,
    "chartMaskBytes": 2097152,
    "distanceBuckets": {
      "underOne": 0,
      "underTwo": 1640395,
      "underThree": 27,
      "underEight": 0,
      "underSixteen": 0,
      "sixteenOrMore": 0
    },
    "targets": [
      {
        "mesh": 5,
        "name": "ceiling",
        "checkedHits": 130986300,
        "outsideChartHits": 431130,
        "outsideChartShare": 0.0032914129187556255,
        "beyondBandHits": 0,
        "beyondBandShare": 0.0,
        "status": "passed",
        "flatStatus": "passed",
        "distanceBuckets": {
          "underOne": 0,
          "underTwo": 431130,
          "underThree": 0,
          "underEight": 0,
          "underSixteen": 0,
          "sixteenOrMore": 0
        }
      }
    ]
  }
}
```

The example shortens the 13-light `lights` list to three entries; a real
manifest lists every selected light. It also shortens the footprint's `targets`
list to one illustrative record; a real manifest lists every target.

The example audits the 4096 page, so its chart count is 189. The 2048 page audit
has 2,640,884 valid texels and 186 charts, with 0 overlaps and 0 margin
conflicts. The 256 page's 2.5-texel pack gap is below the default 8-texel
margin, so the audit uses the 2048 page, not 256.

When a named page leaves ungrouped lights out, the manifest's `warnings` gains
one line: "A page that names groups leaves every ungrouped light out. The
`lightRig` record names them in `excludedUngrouped`, and the manifest warning
repeats their names."

The values above come from the demo's 4096 page at 64 samples and one diffuse
bounce, with the page side as the only sampled size. They describe that run; a
bake's own manifest carries its own numbers.
