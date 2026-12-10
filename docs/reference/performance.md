---
id: reference/performance
title: Performance
summary: "The measured time of the demo page at 64 samples and one diffuse bounce, with the parts that each measure covers."
---

# Performance

The measured run traces the demo room's 4096 x 4096 page at 64 samples and one
diffuse bounce, on an Apple M3 Max with a release build, at commit `f44ee10`
plus the working tree. The counts are the stable evidence. The times come from
recorded runs on a shared machine, so they change with the load. Treat them as
about 1.8 s of trace time and 3.2-3.4 s of wall time, not a bound.

## The measured run

![Horizontal bar chart of the demo bake's measured time bands: trace time 1.76 to 1.90 seconds, manifest time sum 2.35 to 2.59 seconds, and wall time 3.21 to 3.40 seconds. Below the bars are the run counts: 10,574,050 valid texels, 189 charts and 982,943,068 rays.](../images/reference/performance.svg)

*The demo 4096 page at 64 samples and one diffuse bounce on an Apple M3 Max. Each
bar spans the lowest and highest recorded value; a later run can fall outside.*

| Measure | Value |
| --- | --- |
| Page | 4096 x 4096 |
| Samples | 64 |
| Diffuse bounces | 1 |
| Valid texels | 10,574,050 |
| Covered share | 63.03% (10,574,050 of 16,777,216 page texels) |
| Charts | 189 |
| Rays | 982,943,068 |
| Trace time | 1.76-1.90 s |
| Manifest time sum | 2.35-2.59 s |
| Wall time | 3.21-3.40 s |

The wall time adds the readback and the 4096 EXR write. The manifest's own time
sum covers the counted stages, not the whole wall time.

The runs used the current demo fixture (SHA-256
`4083f1ff1641f09646cce6d924244e36ee62a6ee2a35da0b60dfbe283f83c7b5`)
on the hardware ray-query path at 4096 x 4096, 64 samples and one diffuse
bounce. They shared the machine with other jobs; the load average was about
10.6 at the first run.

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
