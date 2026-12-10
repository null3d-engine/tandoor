---
id: reference/performance
title: Performance
summary: "The measured time of the demo page at 64 samples and one diffuse bounce, with the parts that each measure covers."
---

# Performance

The measured run traces the demo room's 4096 x 4096 page at 64 samples and one
diffuse bounce, on an Apple M3 Max with a release build, at commit `357009a`
plus the working tree. The counts are the stable evidence. The times come from
recorded runs on a shared machine, so they change with the load. Treat them as
about 2 s of trace time and 4-7 s of wall time, not a bound.

## The measured run

![Horizontal bar chart of the demo bake's measured time bands: trace time 1.96 to 2.80 seconds, manifest time sum 2.54 to 3.70 seconds, and wall time 3.73 to 6.62 seconds. Below the bars are the run counts: 10,645,760 valid texels, 186 charts and 968,795,248 rays.](../images/reference/performance.svg)

*The demo 4096 page at 64 samples and one diffuse bounce on an Apple M3 Max. Each
bar spans the lowest and highest recorded value; a later run can fall outside.*

| Measure | Value |
| --- | --- |
| Page | 4096 x 4096 |
| Samples | 64 |
| Diffuse bounces | 1 |
| Valid texels | 10,645,760 |
| Charts | 186 |
| Rays | 968,795,248 |
| Trace time | 1.96-2.80 s |
| Manifest time sum | 2.54-3.70 s |
| Wall time | 3.73-6.62 s |

The wall time adds the readback and the 4096 EXR write. The manifest's own time
sum covers the counted stages, not the whole wall time.

The committed bake description uses 256 samples and eight diffuse bounces. This
page reports the public 64-sample run.

## Reproduce the chart

The chart is generated from the measurements beside the script:

```sh
python3 scripts/visuals/benchmark_chart.py
```

The script reads `scripts/visuals/benchmark_measurements.json`, rejects a
malformed or inconsistent band, and writes
`docs/images/reference/performance.svg`. The manifest records the same timings
for a bake; see [Manifest](manifest.md).
