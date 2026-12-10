---
id: reference/performance
title: Performance
summary: "The measured time of the demo page at 64 samples and one diffuse bounce, with the parts that each measure covers."
---

# Performance

The measured run traces the demo room's 4096 x 4096 page at 64 samples and one
diffuse bounce, on an Apple M3 Max with a release build, at commit `323e171`
with binary SHA-256
`3ff88f8686795fcda5d1d055f8e2f289452c9d0439cb1ba9084e75a485e335f7`. The counts
are the stable evidence. The times come from recorded probes in a gated quiet
window, so they change with the machine state. Treat them as about 2.2 s of
trace time and 3.3-3.7 s of wall time, not a bound.

## The measured run

![Horizontal bar chart of the demo bake's measured time bands: trace time 2.11 to 2.46 seconds, manifest time sum 2.67 to 3.04 seconds, and wall time 3.32 to 3.70 seconds. Below the bars are the run counts: 10,574,050 valid texels, 189 charts and 982,898,124 rays.](../images/reference/performance.svg)

*The demo 4096 page at 64 samples and one diffuse bounce on an Apple M3 Max. Each
bar spans the lowest and highest of the timed probes after a warm-up; a later
run can fall outside.*

| Measure | Value |
| --- | --- |
| Page | 4096 x 4096 |
| Samples | 64 |
| Diffuse bounces | 1 |
| Valid texels | 10,574,050 |
| Covered share | 63.03% (10,574,050 of 16,777,216 page texels) |
| Charts | 189 |
| Rays | 982,898,124 |
| Trace time | 2.11-2.46 s |
| Manifest time sum | 2.67-3.04 s |
| Wall time | 3.32-3.70 s |

The wall time adds the readback and the 4096 EXR write. The manifest's own time
sum covers the counted stages, not the whole wall time.

The runs used the current demo fixture (SHA-256
`4083f1ff1641f09646cce6d924244e36ee62a6ee2a35da0b60dfbe283f83c7b5`)
on the hardware ray-query path at 4096 x 4096, 64 samples and one diffuse
bounce. Before every probe the gate required no Blender, no tandoor, cargo or
test process, a one-minute load at or below 5.0 and GPU utilisation at or below
10 per cent; the observed gate readings were GPU 0 per cent and load 4.13-4.83.
The first probe after the idle period is a warm-up (trace 2.12 s, wall 3.34 s)
and is excluded; the band is the three timed probes.

The ray count is 982,898,124, 44,944 below the earlier base, a count change from
the rasteriser's stricter UV inside test on edge texels; the valid-texel and
chart counts are unchanged.

The chart count is the 4096 page's audit count. The shipped audit uses the 2048
page: 2,640,884 valid texels, 186 charts, 0 overlaps and 0 margin conflicts. The
256 page's 2.5-texel pack gap is below the default 8-texel margin, so the
shipped runs audit the 2048 page, not 256.

The demo's committed bake description uses 256 samples and eight diffuse
bounces. This page reports the public 64-sample run.

## Reproduce the chart

The chart is generated from the measurements beside the script:

```sh
python3 scripts/visuals/benchmark_chart.py
```

The script reads `scripts/visuals/benchmark_measurements.json`, rejects a
malformed or inconsistent band, and writes
`docs/images/reference/performance.svg`. The manifest records the same timings
for a bake; see [Manifest](manifest.md).
