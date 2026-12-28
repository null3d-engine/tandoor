---
id: reference/performance
title: Performance
summary: "The measured time of the demo page at 64 samples and one diffuse bounce, with the parts that each measure covers."
---

# Performance

The measured run traces the earlier synthetic demo scene's 4096 x 4096 page at 64
samples and one diffuse bounce, on an Apple M3 Max with a release build, at
commit `323e171` with binary SHA-256
`3ff88f8686795fcda5d1d055f8e2f289452c9d0439cb1ba9084e75a485e335f7`. The counts
are the stable evidence. The times come from recorded probes in a quiet window,
so they change with the machine state. Treat them as about 2.2 s of trace time
and 3.3-3.7 s of wall time, not a bound.

Both measurements on this page were taken on the earlier demo scene, before the
daylight change (fixture SHA-256
`4083f1ff1641f09646cce6d924244e36ee62a6ee2a35da0b60dfbe283f83c7b5`). The
current demo fixture is SHA-256
`d056f0604e874d7275e2f4d46c8ae3bc171ff99161a9c5818f03d20ac55be5ad`; these
figures have not been re-measured on it.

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

The runs used the earlier demo fixture (SHA-256
`4083f1ff1641f09646cce6d924244e36ee62a6ee2a35da0b60dfbe283f83c7b5`)
on the hardware ray-query path at 4096 x 4096, 64 samples and one diffuse
bounce. The measurement required no Blender, tandoor, cargo or test process, a
one-minute load at or below 5.0 and GPU utilisation at or below 10 per cent; the
observed readings were GPU 0 per cent and load 4.13-4.83. The first probe after
the idle period is a warm-up (trace 2.12 s, wall 3.34 s) and is excluded; the
band is the three timed probes.

The chart count is the 4096 page's audit count. The 2048 page audit has
2,640,884 valid texels and 186 charts, with 0 overlaps and 0 margin conflicts.
The 256 page's 2.5-texel pack gap is below the default 8-texel margin, so the
audit uses the 2048 page, not 256.

The demo's committed bake description uses 256 samples and eight diffuse
bounces. This page reports the public 64-sample run.

## Compare with Blender

The same earlier demo fixture (SHA-256
`4083f1ff1641f09646cce6d924244e36ee62a6ee2a35da0b60dfbe283f83c7b5`)
and its committed description (SHA-256
`1a7c8a7d0afe207d251c200df1a364b4850d9afccc1ade8f1b332b8e9e26259f`)
were baked at 2048 x 2048 with 256 samples, 10 bounces, 8 diffuse bounces,
8 glossy bounces, indirect clamp 1.0 and seed 1, on an Apple M3 Max running
macOS 26.2. The tandoor binary was SHA-256
`7aa7e4929f03d745841742215a7cd173b42a11aa0e5dc031f6eb770d0624b9d7`,
built from the tree at commit `5b9791609321d89f709ce82fc6cd4eb36638bc92`,
which was dirty; the demo scene and bake description were unmodified. Tandoor
used the hardware ray-query path; Blender 5.3.0 used the CPU.

Tandoor ran once as a warm-up and three timed runs. The measured wall time is
the whole bake command. The machine was shared:

| Run | Wall time |
| --- | --- |
| Warm-up (excluded) | 31.896 s |
| Timed 1 | 31.058 s |
| Timed 2 | 30.789 s |
| Timed 3 | 31.964 s |
| Median of the timed runs | 31.058 s (range 30.789-31.964 s) |

The load average was 4.69, 8.46 and 10.67 before the batch and 15.69, 11.53 and
11.60 after it. The start reading met the repository's quiet-machine gate of 5;
the end reading did not. The times are therefore labelled as taken under load,
not as gated times, and they are not a bound; a later run on a quieter or busier
machine can fall outside.

Blender ran once, because its bake takes minutes. Its process wall time
was 1,047.0 s, which includes Blender's import and export. The two bake passes
sum to 1,038.853 s: 521.657 s indirect and 517.196 s direct. The passes match the
description's light groups. The Blender script rebuilds every light from the
description, because glTF cannot carry an area light. At the measured
commit the description's clamp value was itself the limit on a contribution's
channel sum. Blender's limit is three times its scene value, so the script gave
Blender one third of the description's value and both programs stopped at 1.0.
A description now carries the Blender scene value: the baker applies the same
three-times conversion, and the script passes the value on unchanged.

The two programs did not trace exactly the same light in this run. Blender had:

- no transmission bounces, so a path ended where it would refract; tandoor at
  the measured commit did not trace refraction either, and shaded glass as an
  opaque surface;
- at most eight transparent bounces, where tandoor passed 16 surfaces;
- its default glossy filter (`blur_glossy` 1), which tandoor did not have;
- its default soft falloff on point and spot lamps, where tandoor used spheres;
- the glTF's normal maps, which tandoor did not read;
- colour and data textures sampled with the light-map UV set, not their own.

The effect of these differences on the time was not measured. The script now
sets each one to follow today's baker; its header lists the differences that
remain.

Blender took 33.7 times the median tandoor wall time (1,047.0 / 31.058).

Every timed run checked 7,019,399,323 rays and 2,640,884 valid texels; the chart
audit and footprint check passed.

## Reproduce the chart

The chart is generated from the measurements beside the script:

```sh
python3 scripts/visuals/benchmark_chart.py
```

The script reads `scripts/visuals/benchmark_measurements.json`, rejects a
malformed or inconsistent band, and writes
`docs/images/reference/performance.svg`. The manifest records the same timings
for a bake; see [Manifest](manifest.md).
