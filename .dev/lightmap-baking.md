# Light maps: Bob and the field

Positioning note for replacing Blender as the light-map baker. It records the
comparison with Bob and the case for tandoor against the other options. The
public claim lives in the [README](../README.md) and in the docs; this note
holds the reasoning behind it. Facts about Bob were checked on 2026-12-20 at
Bob's `main` commit `e2f321e` and its 19 December update, with the repository
at `main` commit `38c5000`.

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
engine for AI agents. It is MIT-licensed, written in Rattle, and ships as one
1.02 MB static binary with no dependencies. It is a 64-bit Linux program; Bob's
docs say macOS runs it through Docker and Windows through WSL, and that those
installers have not yet been tried on a real Mac or Windows PC. It works from
the shell and as an MCP server.

Main features:

| Area | What Bob does |
| --- | --- |
| Modeling | Boxes, cylinders, spheres, tori, revolve, extrude, tubes and terrain; booleans, bevel, shell, solidify, subdivision, mirror, array and radial copies |
| Geometry checks | Watertight, non-manifold, genus, volume, almost-touching warnings; kernel contracts proved in Rattle |
| Rendering | CPU path tracer on all cores, BVH, Principled-style BSDF (diffuse, GGX, metal, clearcoat, sheen, subsurface scattering, rough glass, emission), procedural shaders, sky and HDRI, point, spot, area and sun lights; the 19 December update adds a Sobol sampler |
| Look | Depth of field, bloom, lens effects, AgX and ACES tone mapping, edge-aware denoiser |
| Output | GLB, STL, OBJ, PNG frames, GIF and Y4M animation; a Blender add-on imports Bob scenes with editable node materials |
| Agent surface | `bob spec` one-screen language summary, MCP server, shell CLI |

Bob's own comparison material states its choices. At the revision first
checked, its renderer sampled every light at every vertex with plain random
numbers and no light tree; the 19 December update adds a scrambled Sobol
sampler for the first dimensions and keeps random numbers deeper on the path.
`src/render.rt` notes that single-scatter GGX loses energy, so it includes the
Turquin multi-scatter term. It applies Cycles-style Filter Glossy roughness blur
after diffuse bounces, clamps indirect light (default 10), and runs an
edge-aware denoiser below 4096 samples per pixel. The project's render
comparison says Bob is still somewhat noisier than Cycles at equal samples, and
that the comparison measures noise only, not bias. Its speed headline, up to
497 times faster than Blender and 220 times on average, comes from a modeling
benchmark: start, build a part and save a GLB, at 2.89 ms versus Blender
4.0.2's 637 ms in geometric mean, where Blender's start-up dominates. A
separate render timing in the same comparison gave Bob 2.4 s and Cycles 8.1 s
at 640 x 480 and 16 samples per pixel, without denoising, Blender on CPU with
four threads and six bounces, on a loaded shared four-core machine; the 64
sample run was stopped before it finished.

The 19 December 2026 update adds translucency through subsurface scattering,
a Sobol sampler and a Blender add-on that imports Bob scenes as editable node
materials. The post reports up to 30% less render noise from the sampler, raw
renders up to 36% less noisy than Cycles at equal render time, a 1.02 MB
binary and up to 497 times faster than Blender. The Sobol commit reports 22 to
30% lower error at equal samples with about 20% more time in a light scene.
The same repository on 20 December, after its 0.1.7 benchmark rerun, lists a
1.11 MB binary and 407 times faster on its 31-part modeling benchmark, so the
headline numbers follow the build and rerun of the day. The noise comparison
measures noise at equal render time, not bias or parity at equal samples
against a converged reference. The add-on brings Bob scenes into Blender to
finish by hand, which keeps Blender in the pipeline.

What to learn from Bob:

- **Checks an agent can read.** Watertight, genus and near-touching reports
  catch broken input before a render starts.
- **A one-screen language.** `bob spec` tells an agent what it can call without
  a manual.
- **A benchmark page that names its limits.** It states the scene, the machine,
  the settings and what the number does and does not cover.
- **Reach.** A single binary, an MCP server and a plain CLI meet agents where
  they work.

Where Bob is not a light-map baker:

- **It writes images and meshes, not a light-map atlas.** It has no page
  rasteriser, chart packing, manifest, direction map or linear EXR hand-off to
  an engine. Its outputs are PNG, GIF and Y4M frames and GLB, STL and OBJ.
- **Its look controls change the expected value.** The denoiser, clamps and
  roughness blur are aimed at a clean frame; its comparison tracks noise, not
  bias.
- **Determinism is not a stated guarantee.** Nothing in the repository claims a
  repeatable bit pattern across builds or devices.
- **The speed figures are a different job.** Modeling a part and saving a GLB
  is not tracing millions of rays at a page's sample count, and the 16-sample
  preview timing is not a light-map bake. A noise win at equal render time is
  not an accuracy or parity result.
- **The Blender add-on keeps Blender.** Importing a Bob scene into Blender for
  hand editing and final frames is a bridge to Blender, not a replacement for
  its bake; tandoor writes the light map the engine loads without Blender.

## The field by what a baker must prove

| Option | What it gives | What it does not give a light-map pipeline |
| --- | --- | --- |
| Blender Cycles bake | The reference: Cycles closures, light tree and sampling | Runs inside Blender; no light-map contract, manifest or provenance; bake settings live in Blender; no engine-independent hand-off |
| Engine lightmappers (Unity, Unreal, Godot, Bakery) | A bake inside one engine | Tied to that engine's formats and pipeline; built for that engine's runtime budget; not measured here against a converged Cycles reference |
| Agent and preview renderers (Bob and similar) | Fast images and modeling for agents | Image and mesh outputs; ray denoisers, clamps and roughness blur for a clean frame; no light-map contract |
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
- **Parity is measured, not asserted.** Exactness has a definition (rule 9): no
  systematic bias, the same encoded file through a pinned encoder, and the
  reference frames. CPU oracles pin the closures and estimators. Bounded
  statistics and equal-sample reference probes compare the tracer with Cycles,
  and the analysis separates heavy firefly tails from systematic bias.
- **Reproducibility is designed in.** The bake is deterministic (rule 10), and
  hit ties are resolved by a rule that does not depend on how the GPU built the
  acceleration structure. The output can be hashed and compared across runs.
- **The output belongs to no engine.** Rule 8 keeps the baker engine- and
  game-agnostic: glTF in; linear EXR radiance, a direction map and a manifest
  out. The consumer's encoder builds its engine's light-map file (rule 8).
- **The pipeline surface is the product.** A headless CLI, a versioned JSON
  description, a manifest with hashes and provenance, and machine-readable
  failures are built for scripted and agent-driven work.
- **Speed comes from architecture.** Hardware ray queries, one run per lighting
  state that builds the direct light, the diffuse bounces and the direction map
  with no bake per light. The public demo records the measured speed against
  Blender on the same scene and bake settings, with Blender on CPU and tandoor
  on the GPU and the machine load stated, in the [performance
  reference](../docs/reference/performance.md).
- **The process is accountable.** Every change gets an adversarial review
  (rule 2), fixes are never deferred (rule 3), and the suite carries coverage
  floors, property tests, mutation checking and GPU tests. The parity, unit
  and GPU tests state what the code does today.

## Sources

- Bob: repository README, `kernel/README.md`, `docs/render_compare/README.md`,
  `src/render.rt` and `LICENSE` at `main` commit `e2f321e`; checked 2026-12-20.
- tandoor: `AGENTS.md`, D-0011, the performance reference, the fidelity page,
  the crates and tests in this repository.
