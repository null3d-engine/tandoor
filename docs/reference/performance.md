---
id: reference/performance
title: Performance
summary: "The benchmark protocol for tandoor and Blender Cycles on the public demo scene, and the dated records of earlier runs."
---

# Performance

The benchmark on this page uses the public demo fixture (`fixtures/demo/`) and
the 0.1.0 release build. It has not run yet; the [earlier
records](#earlier-records) are dated runs on an older scene and build.

The counts are the stable evidence; the times change with the machine state. Each run records the device, backend, driver, build,
commit, binary SHA-256, fixture and description hashes, settings, the warm-up
exclusion, the median and range, rays per second and the observed load. TBD
(benchmark): the run values below are filled from
`scripts/visuals/benchmark_measurements.json` and
`scripts/visuals/tandoor-vs-cycles.measurements.json`.

## Public inputs

| Input | SHA-256 | Settings |
| --- | --- | --- |
| `fixtures/demo/demo-room.glb` | `d056f0604e874d7275e2f4d46c8ae3bc171ff99161a9c5818f03d20ac55be5ad` | — |
| `fixtures/demo/demo-room.bake.json` | `559ffbda4b1d01fe9ac2224eee208cb2cd63c94b1dbbf0236b8952887cc6b13f` | 2048 x 2048 page; 256 samples; 10 bounces; 8 diffuse; 8 glossy; `specularTransport: true`; `premultiplyAlpha: false`; indirect clamp 0; seed 1; gain 1.0; `denoise: false` |
| `fixtures/demo/demo-room-4096.bake.json` | `fb1baca3231888bc700d1c924c6b50335eb6f2ec429edc0cb6568fbd3f327f35` | the same settings on a 4096 x 4096 page |

The measurements have three public rows: the 2048 x 2048 page at 64 samples
(the committed description with `--samples 64`), the 2048 x 2048 page at 256
samples (the committed description unchanged), and the 4096 x 4096 page at 64
samples (the 4096 description with `--samples 64`). The manifest records the
effective sample count and every other setting. All rows use the full look
(`specularTransport: true` with `glossyBounces: 8`), and Blender gets the same
glossy depth. This page is about time; [Parity with
Cycles](../concepts/parity.md) compares the light.

## The measured run

No row is timed on the current scene yet, so every ray count and time is open. The
[earlier records](#earlier-records) hold the dated runs.

| Run | Page | Samples | Valid texels | Charts | Rays | Trace time, median (range) | Manifest time sum, median (range) | Wall time, median (range) | Rays per second |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 64-sample 2048 page | 2048 x 2048 | 64 | 2,640,900 | 186 | TBD | TBD | TBD | TBD | TBD |
| 256-sample 2048 page | 2048 x 2048 | 256 | 2,640,900 | 186 | TBD | TBD | TBD | TBD | TBD |
| 64-sample 4096 page | 4096 x 4096 | 64 | 10,574,165 | 187 | TBD | TBD | TBD | TBD | TBD |

The wall time is the whole bake command, including readback and the EXR write.
The manifest time sum covers the counted stages, not the whole wall time. Rays
per second is the ray count divided by the median trace time.

The chart count is the audit count at the page side, and `tandoor validate`
prints it without a GPU. The 2048 page has 2,640,900 valid texels in 186 charts,
the 4096 page 10,574,165 in 187, both with no overlaps or margin conflicts. The
256 page's 2.5-texel pack gap is below the default 8-texel margin, so the audit
uses the 2048 page, not 256.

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
bounces, no indirect clamp and seed 1, on Apple M3 Max with macOS TBD. Tandoor
uses the hardware ray-query path on the GPU; Blender 5.3.0 uses the CPU. Both
tools read the same description.

Tandoor runs once as a warm-up and three timed runs under the quiet-machine
gate; the measured wall time is the whole bake command. Blender runs once,
because its bake takes minutes; its process wall time includes import and
export and its two bake passes match the description's light groups. The
Blender script rebuilds every light from the description, because glTF cannot
carry an area light. It passes the indirect clamp on unchanged, because both
programs limit a contribution's channel sum to three times the scene value; the
demo sets zero, which turns the limit off. The script's header lists every
setting that it matches and the differences that remain. Blender saturates the
CPU, so it runs alone and outside the tandoor gate window; the gate applies to
the tandoor timed runs.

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
load before and after each run and whether the gate passed.

Every run is refused unless its manifest names the same scene and description
hashes, page and settings as the benchmark asked for, its chart audit reports no
conflict and its footprint check passed. The device and the trace mode must stay
the same between runs. Every run of a row must trace the same number of rays and
the same valid texels. A Blender run is refused when its report names another
scene, description or setting.

### The run of 12 December 2026

This record is history. The scene, the light code and the settings have changed
since, so it does not state the current speed.

The earlier demo fixture (SHA-256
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

## Earlier records

The run below and the [Blender run of 12 December
2026](#the-run-of-12-december-2026) used the earlier demo scene, before the
daylight change. They are kept as dated records and do not describe the current
scene or light code.

### The 4096 page at 64 samples and one bounce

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

The runs used a release build at commit `323e171`, with binary SHA-256
`3ff88f8686795fcda5d1d055f8e2f289452c9d0439cb1ba9084e75a485e335f7`, and the
earlier demo fixture (SHA-256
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

## Reproduce the measurements

Each row of the measured run comes from one command, and `--update` adds a row to
the same file. The scripts read the machine through macOS tools, so run them on
an idle Mac:

```sh
cargo build --release --locked
python3 scripts/visuals/benchmark_demo.py --samples 64
python3 scripts/visuals/benchmark_demo.py --update
python3 scripts/visuals/benchmark_demo.py --update --samples 64 \
	--description fixtures/demo/demo-room-4096.bake.json
```

A row joins the file only when the machine, the build, the commit and the
working tree are the same as for the rows in it. The two record files that these
commands write do not count as a change of the tree; every other file does.

The Blender comparison has its own command:

```sh
python3 scripts/visuals/tandoor_vs_cycles.py --build
```

The chart is generated from the measurements beside the script:

```sh
python3 scripts/visuals/benchmark_chart.py
```

The script reads `scripts/visuals/benchmark_measurements.json`, rejects
malformed or inconsistent values, and writes
`docs/images/reference/performance.svg`. It refuses the committed file until the
new run replaces it, because that file holds the [earlier
record](#the-4096-page-at-64-samples-and-one-bounce) in an older format. The
manifest records the same counts and timings for each bake; see
[Manifest](manifest.md).
