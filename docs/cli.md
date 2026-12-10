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
progress lines name each trace band's row range as it finishes. Ctrl-C stops the
bake between bands. A description that sets `direction` is refused before the
scene loads, because direction output is not implemented yet.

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
back-facing and outside-chart counts stay 0 until those measurements land; the
footprint status is `notChecked` for the same reason. See the [manifest
reference](reference/manifest.md).

## `bake <scene> <bake>`

The full bake. It lands in Phase 1.

## Exit codes

0 for success. A non-zero code for a bad input, a failed device, a failed
validation or a failed bake. The message names the file and the fault.
