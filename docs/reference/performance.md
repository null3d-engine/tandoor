---
id: reference/performance
title: Performance
summary: "The public-fixture bake measurements for tandoor and Blender Cycles: settings, device, build, warm-up, median and range, rays per second and observed load."
---

# Performance

The measurements on this page use the public demo fixture (`fixtures/demo/`) and
the 0.1.0 release build. The counts are the stable evidence; the times change
with the machine state. Each run records the device, backend, driver, build,
commit, binary SHA-256, fixture and description hashes, settings, the warm-up
exclusion, the median and range, rays per second and the observed load. TBD
(benchmark): the run values below are filled from
`scripts/visuals/benchmark_measurements.json` and
`scripts/visuals/tandoor-vs-cycles.measurements.json`.

## Public inputs

| Input | SHA-256 | Settings |
| --- | --- | --- |
| `fixtures/demo/demo-room.glb` | `d056f0604e874d7275e2f4d46c8ae3bc171ff99161a9c5818f03d20ac55be5ad` | — |
| `fixtures/demo/demo-room.bake.json` | `4139c147aac0969b99c53c21593d40def576c4865a74c0f13a3a1ecc8ab8faa8` | 2048 x 2048 page; 256 samples; 10 bounces; 8 diffuse; 8 glossy; `specularTransport: true`; indirect clamp 1.0; seed 1; gain 1.0; `denoise: false` |
| `fixtures/demo/demo-room-4096.bake.json` | `b466ae3ced2da91a50d6116f05d616a0df2461c0f84e9ccad44c5f584f91eef7` | the same settings on a 4096 x 4096 page |

The measurements have three public rows: the 2048 x 2048 page at 64 samples
(the committed description with `--samples 64`), the 2048 x 2048 page at 256
samples (the committed description unchanged), and the 4096 x 4096 page at 64
samples (the 4096 description with `--samples 64`). The manifest records the
effective sample count and every other setting. All rows use the full look
(`specularTransport: true` with `glossyBounces: 8`); a full-look map measures
more than a diffuse-indirect reference and is not a parity comparison
([D-0011](../decisions/0011-parity-first.md)).

## The measured run

![Alt text for the regenerated performance chart, to be copied from docs/images/shots.json.](../images/reference/performance.svg)

*Caption for the regenerated performance chart, to be copied from
docs/images/shots.json.*

<!-- TBD(assets): after benchmark_chart.py regenerates the SVG, replace the alt
     and caption above with the strings in docs/images/shots.json. -->

| Run | Page | Samples | Valid texels | Charts | Rays | Trace time, median (range) | Manifest time sum, median (range) | Wall time, median (range) | Rays per second |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 64-sample 2048 page | 2048 x 2048 | 64 | TBD | TBD | TBD | TBD | TBD | TBD | TBD |
| 256-sample 2048 page | 2048 x 2048 | 256 | TBD | TBD | TBD | TBD | TBD | TBD | TBD |
| 64-sample 4096 page | 4096 x 4096 | 64 | TBD | TBD | TBD | TBD | TBD | TBD | TBD |

The wall time is the whole bake command, including readback and the EXR write.
The manifest time sum covers the counted stages, not the whole wall time. Rays
per second is the ray count divided by the median trace time.

The chart count is the audit count at the page side. The 2048 page's audit
covers its valid texels and charts with no overlaps or margin conflicts; the
256 page's 2.5-texel pack gap is below the default 8-texel margin, so the audit
uses the 2048 page, not 256. TBD (benchmark): confirm the 2048 audit counts
from the new run.

## Device, build and load

| Item | Value |
| --- | --- |
| Device | Apple M3 Max (Metal) |
| Backend | Metal |
| Driver | TBD (from the manifest; Metal reports empty driver strings) |
| Device type | TBD |
| Operating system | TBD |
| Build | release |
| Version | 0.1.0 |
| Commit | TBD |
| Binary SHA-256 | TBD |
| Measurement date | TBD |
| Warm-up | first run after the idle period, excluded |
| Timed runs | three per row |
| Quiet-machine gate | no Blender, tandoor, cargo or test process; 1-minute load at or below 5.0; GPU utilisation at or below 10 per cent |
| Observed readings | TBD per run (load and GPU before and after) |

The quiet-machine gate is checked before each timed run and the observed
readings are recorded for every run. The first run after the idle period is a
warm-up and is excluded. Each row reports the median and range of three timed
runs. A run whose ambient load rises above the gate during the run is labelled
load-affected and not used as a gated value. TBD (benchmark): state any run
that was load-affected or repeated.

## Compare with Blender

The same public demo fixture and `fixtures/demo/demo-room.bake.json` are baked
at 2048 x 2048 with 256 samples, 10 bounces, 8 diffuse bounces, 8 glossy
bounces, indirect clamp 1.0 and seed 1, on Apple M3 Max with macOS TBD.
Tandoor uses the hardware ray-query path; Blender 5.3.0 uses the CPU. Both
tools read the same description.

Tandoor runs once as a warm-up and three timed runs under the quiet-machine
gate; the measured wall time is the whole bake command. Blender runs once,
because its bake takes minutes; its process wall time includes import and
export and its two bake passes match the description's light groups. The
Blender script rebuilds every light from the description, because glTF cannot
carry an area light, and converts the indirect clamp to Blender's store value
(one third of the description's L1 limit, because Blender stores three times
the UI value). Blender saturates the CPU, so it runs alone and outside the
tandoor gate window; the gate applies to the tandoor timed runs.

| Item | Value |
| --- | --- |
| Tandoor warm-up (excluded) | TBD |
| Tandoor timed runs | TBD |
| Tandoor median wall time (range) | TBD |
| Blender process wall time | TBD |
| Blender bake pass sum (indirect + direct) | TBD |
| Blender to tandoor ratio | TBD |

The ratio is the Blender process wall time divided by the median tandoor wall
time. TBD (benchmark): fill the table from
`scripts/visuals/tandoor-vs-cycles.measurements.json`, including the observed
load before and after each run and whether the gate passed. Every timed run
checks the ray count, valid texels, chart audit and footprint status; TBD
(benchmark): state those checks.

## Reproduce the chart

The chart is generated from the measurements beside the script:

```sh
python3 scripts/visuals/benchmark_chart.py
```

The script reads `scripts/visuals/benchmark_measurements.json`, rejects
malformed or inconsistent values, and writes
`docs/images/reference/performance.svg`. TBD (benchmark): name the measurement
runner scripts and their options once they land. The manifest records the same
counts and timings for each bake; see [Manifest](manifest.md).
