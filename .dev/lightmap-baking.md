# Light maps: Bob and the field

Positioning note for replacing Blender as the light-map baker. It records the
comparison with Bob and the case for tandoor against the other options. The
public claim lives in the [README](../README.md) and in the docs; this note
holds the reasoning behind it. Facts about Bob were checked on 2026-12-28 at
Bob 1.3.3, `main` commit `7534cf7`. The statements about tandoor describe the
commit that holds this page.

## What replacing Blender means

A light-map baker is judged by the radiance it writes, not by how a frame
looks. Three conditions decide whether a team can drop Blender's bake:

1. **The light is right.** The radiance matches a converged reference at the
   reference's own settings: same closures, same light sampling, same bounce
   depth, no denoiser in the comparison.
2. **The file is reproducible.** The same inputs, seed and GPU give the same
   EXR, bit for bit, so a map can be cached, diffed and trusted in CI.
3. **The baker fits the pipeline.** A glTF scene and a versioned JSON
   description go in; linear EXRs and a manifest with provenance come out,
   headless, for any engine.

Speed decides whether a team switches. Accuracy decides whether it can. A
faster baker that changes the light is a different picture, not a replacement.

## Bob, in short

[Bob](https://github.com/Bndrwe/bob) is a modeling, lighting and rendering
engine for AI agents. It is MIT-licensed and written in Rattle. The Linux program
is one static binary of 1,249,792 bytes with no dependencies. Rendering on a
graphics card and FBX files each have their own program, `bob-gpu` and `bob-fbx`.
Windows and macOS have native programs, which Bob calls experimental and which
its release workflow builds and tests; WSL and Docker are the fallbacks. It works
from the shell and as an MCP server.

Main features:

| Area | What Bob does |
| --- | --- |
| Modeling | Primitives, revolve, extrude, lofts, sketches, gears, threads, tubes and terrain; booleans, smooth blends, bevel, shell, solidify, subdivision, mirror, array and radial copies; rigs, fur and weather |
| Geometry checks | Watertight, non-manifold, genus, volume, almost-touching warnings |
| Rendering | CPU path tracer on all cores by default, with a GPU program for NVIDIA and AMD cards (AMD experimental) and Metal and OptiX builds; Principled-style BSDF (diffuse, GGX, metal, clearcoat, sheen, subsurface scattering, glass, emission), procedural shaders, sky and HDRI, point, spot, area and sun lights |
| Look | Depth of field, bloom, lens effects, AgX and ACES tone mapping, edge-aware denoiser |
| Output | GLB, STL, OBJ, 3MF, STEP, USDZ, USDA, PLY, OFF, AMF, DAE, X3D, WRL, SVG and FBX; PNG frames, GIF and Y4M animation |
| Agent surface | `bob spec` one-screen language summary, MCP server, shell CLI, live preview |

How its renderer trades accuracy for a clean frame:

- **Light selection.** It samples every light up to four. Above that it picks up
  to six lights at the first hit and one at later hits, weighted by an estimate
  of each light's contribution. It has no light tree.
- **Sampling.** A scrambled Sobol sequence covers the first 24 dimensions and
  random numbers the rest. The commit that added it reports 22 to 30 per cent
  lower error at equal samples for about 20 per cent more time.
- **Energy.** Metals carry the Turquin multi-scatter term, and rough glass
  scatters repeatedly. Metals keep their energy in a white furnace. Glossy
  non-metals and sheen create energy: a white surface of roughness 0.1 gains 2 to
  4 per cent over a sphere and up to 36 per cent at grazing angles, and sheen
  gains 18 per cent.
- **Bias by default.** It clamps indirect light at 10, by one factor from the
  largest channel, so the colour stays. It blurs roughness after diffuse bounces,
  stores light between paths and runs an edge-aware denoiser below 4096 samples.
  The default of six bounces makes a pale closed room darker than the full
  solution.
- **What a user can switch off.** `denoise=false`, `clamp=0` and a high `bounces`
  value leave almost no bias in a matte scene. The roughness blur, a cap on path
  weights and the straight light through glass have no switch.

What it proves and checks:

- **Proofs.** The geometry kernel's contracts are proved in Rattle. A
  `bob_proved` target covers memory and arithmetic safety of the whole program.
  The maintainer records passing proof builds; no verdict is recorded for 1.3.3,
  and the shipped file is a separate build with proofs off.
- **Repeatability.** Bob claims byte-equal models and CPU pictures between its
  Linux file and its other CPU builds, at any thread count, and its release
  workflow compares them. GPU pictures are outside the claim.
- **Input.** Its mesh readers are tested with seeded damaged files, and each must
  end with a clean result or a proper error.

Its speed headline is up to 654 times faster than Blender and 249 times on
average. That is a modeling benchmark: start, build a part and save a GLB, at
2.46 ms against 613 ms in geometric mean. Blender 4.0.2's start-up dominates the
second figure. It does not measure rendering.

What to learn from Bob:

- **Checks an agent can read.** Watertight, genus and near-touching reports
  catch broken input before a render starts.
- **A one-screen language.** `bob spec` tells an agent what it can call without
  a manual.
- **A benchmark page that names its limits.** It states the scene, the machine,
  the settings and what the number does and does not cover.
- **Reach.** Checked programs for three systems, an MCP server and a plain CLI
  meet agents where they work. tandoor is built from source.
- **A repeatability claim that its release checks.** The comparison runs across
  builds, not only across two runs of one binary.

Where Bob is not a light-map baker:

- **It writes images and meshes, not a light map.** `unwrap()` cuts a part into
  charts and packs them into the unit square with a margin. Each part gets that
  same square, so the charts of several parts overlap on one page. It has no
  light-map page raster, manifest, direction map or linear EXR output.
- **Its look controls change the expected value.** The denoiser, clamp and
  roughness blur are aimed at a clean frame, and its comparisons with Cycles
  measure noise, not bias.
- **The speed figure is a different job.** Modeling a part and saving a GLB is not
  tracing billions of rays at a page's sample count.
- **Its bake uses Blender.** The add-on `tools/blender/bob_import.py` runs
  without a window, restores lamp sizes, sun angles, the sky and HDRI, and with
  `--bake` it bakes colour, roughness and normals through Blender. It does not
  bake light. The add-on also makes Bob scenes a possible source for this baker.

## The field by what a baker must prove

| Option | What it gives | What it does not give a light-map pipeline |
| --- | --- | --- |
| Blender Cycles bake | The reference: Cycles closures, light tree and sampling | Runs inside Blender; no light-map contract, manifest or provenance; bake settings live in Blender; no engine-independent hand-off |
| Engine lightmappers (Unity, Unreal, Godot, Bakery) | A bake inside one engine | Tied to that engine's formats and pipeline; built for that engine's runtime budget; not measured here against a converged Cycles reference |
| Agent and preview renderers (Bob and similar) | Fast images and modeling for agents | Image and mesh outputs; denoisers, clamps and roughness blur for a clean frame; no light-map contract |
| Research samplers | The algorithms: light trees, multiple importance sampling, multi-scatter | A sampler is not a pipeline; it carries no manifest, engine hand-off or validation program by itself |

The rows for tools other than Bob describe those tools' public positioning as
of 2026-12-20; they are not a benchmark run by tandoor.

## Why tandoor is built for the replacement

The hard rules in [AGENTS.md](../AGENTS.md) shape the product:

- **Parity is the product.** D-0011 sets the parity reference as the Cycles
  `DIFFUSE` pass with `INDIRECT` and caustics on, at the reference's bounce
  depth, at high sample count and without a denoiser, and puts it ahead of
  speed. The core follows Cycles 5.3: principled closure terms, light tree
  sampling with multiple importance sampling, energy-preserving multi-scatter
  GGX, VNDF sampling, transparent stacks, shadow-ray origin offset and the
  primary continuation counted at the reference's bounce depth. Calibration,
  compensation and workarounds are forbidden (rule 11), so the model has to be
  right rather than tuned. Physics is the standard and the Cycles reference is
  the check: where a Cycles artifact conflicts with physics, the bake follows
  physics and records the difference. The [fidelity
  page](../docs/concepts/fidelity-limits.md) lists the scene features the bake
  carries today.
- **Parity has a definition and a measurement.** Exactness is defined (rule 9): no
  systematic bias, the same encoded file through a pinned encoder, and the
  reference frames. In the parity gate of 23 December 2026, the aggregate result
  on one private scene agreed with Cycles 5.3 within the reference's measured
  error. That is not a pass of every bar; the [implementation
  plan](implementation-plan.md) lists the open ones. The light code has changed
  since, and the gate has not been repeated. That evidence is private, so a
  reader cannot check it. On the public demo room the page mean is
  about 0.1 per cent above Cycles 5.3.1 with the clamp off; three Cycles seeds
  spread by 0.4 per cent. The public tests hold the parts: CPU oracles pin the
  closures, the light tree and the path sampler to Cycles 5.3 values, and a
  closed room follows a separate CPU calculation of its bounces.
- **Reproducibility is designed in.** The bake is deterministic (rule 10), and
  hit ties are resolved by a rule that does not depend on how the GPU built the
  acceleration structure. The guarantee holds for the same inputs, seed, GPU and
  build. A different shader variant or driver can round differently, so it does
  not cover builds, as Bob's claim for CPU pictures does.
- **The output belongs to no engine.** Rule 8 keeps the baker engine- and
  game-agnostic: glTF in; linear EXR radiance, a direction map and a manifest
  out. The consumer's encoder builds its engine's light-map file (rule 8).
- **The pipeline surface is the product.** A headless CLI, a versioned JSON
  description, a manifest with hashes and provenance, and named errors with exit
  codes are built for scripted and agent-driven work.
- **Speed comes from architecture.** Hardware ray queries, one run per lighting
  state that builds the direct light, the diffuse bounces and the direction map
  with no bake per light. The public demo records the measured speed against
  Blender on the same scene and bake settings, with Blender on CPU and tandoor
  on the GPU and the machine load stated, in the [performance
  reference](../docs/reference/performance.md).
- **The process is accountable.** Every change gets an adversarial review
  (rule 2), and a known fault has to be fixed in the change that finds it
  (rule 3). The suite carries coverage floors, property tests, mutation checking
  and GPU tests, and CI requires the hardware ray-query tests to run.

## Sources

- Bob: repository README, `BUILD.bazel`, `dist/`, `kernel/README.md`,
  `docs/render_compare/README.md`, `tools/blender/README.md`,
  `tools/gpu/README.md`, `tools/native/README.md`, `bench/`, `src/render.rt`,
  `src/unwrap.rt`, `.github/workflows/release.yml` and `LICENSE` at `main` commit
  `7534cf7`; checked 2026-12-28. The energy figures and the effect of the
  switches come from renders with the shipped Linux program.
- tandoor: `AGENTS.md`, D-0011, the performance reference, the fidelity page,
  the crates and tests in this repository.
