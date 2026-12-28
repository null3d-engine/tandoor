<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/tandoor-transparent-light-text.svg" />
    <img src="assets/logo/tandoor-transparent-dark-text.svg" alt="tandoor" width="570" height="178" />
  </picture>
</p>

# tandoor

**Blender Cycles is the reference. tandoor is the replacement.**

tandoor is a light-map baker that takes over the bake from Blender. It follows
Blender Cycles' light-mapping model: the same Principled closures, light-tree
sampling with MIS, multi-scatter GGX and bounce depth. Its result is
measured against Cycles without a denoiser; the [parity
status](docs/concepts/parity.md) page records the gate result and its limits. It
bakes the same scene in a fraction of the time, headless and engine-agnostic, and
the [performance page](docs/reference/performance.md) records the runs against
Blender. The output is linear OpenEXR radiance plus a JSON manifest for your
engine's encoder. It uses GPU ray queries where the adapter supports them.

<div align="center">

[![CI](https://github.com/null3d-engine/tandoor/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/null3d-engine/tandoor/actions/workflows/ci.yml)
[![Docs](https://img.shields.io/badge/docs-read-blue.svg)](docs/overview.md)
[![Live demo](https://img.shields.io/badge/demo-live-e8a15c.svg)](https://null3d-engine.github.io/tandoor/)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)

</div>

<p align="center">
  <a href="https://null3d-engine.github.io/tandoor/">Website</a> · <a href="https://null3d-engine.github.io/tandoor/">Live demo</a> · <a href="https://null3d-engine.github.io/tandoor/overview.html">Docs</a> · <a href="#quickstart">Quickstart</a>
</p>

<!-- TBD(assets): this clip shows the 12 December 2026 run on the earlier demo
     scene. When the current scene is timed, publish the new clip, replace the
     commit in the three URLs, and copy the new alt and caption from
     docs/images/shots.json. -->
<p align="center">
  <a href="https://null3d-engine.github.io/tandoor/">
    <picture>
      <source media="(prefers-reduced-motion: reduce)" srcset="https://raw.githubusercontent.com/null3d-engine/tandoor/a250c0139034d8dcab9567dd9496ac58ed4ff7e7/readme-demo-still.webp" />
      <source type="image/avif" srcset="https://raw.githubusercontent.com/null3d-engine/tandoor/a250c0139034d8dcab9567dd9496ac58ed4ff7e7/readme-demo-720.avif" />
      <img src="https://raw.githubusercontent.com/null3d-engine/tandoor/a250c0139034d8dcab9567dd9496ac58ed4ff7e7/readme-demo-960.webp" alt="A clip of the demo room filling with light during a bake, with two progress bars. The bars compare measured wall time: tandoor took 31.1 seconds and Blender took 17 minutes 27 seconds on the earlier demo scene (fixture 4083f1ff), before the daylight change, at 2048 x 2048, 256 samples and 10 bounces on a shared machine, so Blender took 33.7 times as long. The clip is compressed in time, shows only part of the Blender bake, and both bars share one clock." width="880" />
    </picture>
  </a>
  <br />
  <sub>The demo bake at 2048 x 2048, 256 samples and 10 bounces (8 diffuse) on a shared Apple M3 Max, Tandoor on its GPU and Blender on its CPU, measured on 12 December 2026 on the earlier demo scene (fixture 4083f1ff): <strong>Tandoor is 33.7 times faster than Blender.</strong></sub>
</p>

## Why

- **Measured against Blender Cycles.** The parity gate passed on 23 December
  2026: on one private scene the aggregate result was within the measured error
  of the Cycles 5.3 reference, with no denoiser, calibration or compensation.
  That was not a pass of every accuracy bar. The run recorded two limits: a
  small difference in diffuse light that remained, and glowing materials that
  the bake lit and the reference had switched off. The code that carries light
  past lamps and through glass, and the default clamp, changed on 28 December,
  and the gate has not been repeated since. The scene and its measurements are not
  public. [Parity with Cycles](docs/concepts/parity.md) lists every open item.
- **The public demo room is about 0.1 per cent brighter than Cycles.** That is
  the page mean against Cycles 5.3.1 with the indirect clamp off, at 512 x 512 and 32
  samples, for two seeds on the software path. Three Cycles seeds spread by 0.4
  per cent. The mean leaves out metals and chart edges.
- **Checks you can repeat.** The public tests hold the closures, lookup tables,
  light tree and random sequence against Cycles 5.3 values, and a closed room
  against a separate CPU calculation of its bounces.
  `scripts/visuals/bake_cycles.py` bakes the demo room in Cycles and writes its
  linear pixels. The [fidelity
  page](docs/concepts/fidelity-limits.md) lists the scene features the bake
  carries today.
- **33.7 times faster than Blender.** On the earlier demo scene (fixture
  4083f1ff), before the daylight change, the same bake took 17 min 27 s in
  Blender on the CPU and 31.1 s in tandoor on the GPU of a shared Apple M3 Max,
  on 12 December 2026. The [performance
  page](docs/reference/performance.md#the-run-of-12-december-2026) records the settings,
  runs and load readings. The current scene is not timed yet: TBD (benchmark):
  quote the new wall times and ratio once the benchmark JSON lands.
- **One run per lighting state, not one bake per light.** The direct light, the
  diffuse bounces and the direction map are built in one run for each lighting
  state; there is no bake per light.
- **No Blender at bake time.** The input is a glTF scene and a versioned JSON
  bake description. The output is an EXR and a manifest, for any engine.
- **Deterministic, bit for bit.** The same inputs, seed and GPU give the same
  EXR, so a map can be cached, hashed and compared in CI.

## Install

tandoor 0.1.0 comes as release archives for three platforms, four crates on
crates.io, and the source in this repository. The release is recorded in
[D-0022](docs/decisions/0022-public-release.md).

Download the archive for your platform from the
[v0.1.0 release](https://github.com/null3d-engine/tandoor/releases/tag/v0.1.0):

| Platform | Archive | Requirements |
| --- | --- | --- |
| macOS (Apple silicon) | [tandoor-0.1.0-aarch64-apple-darwin.tar.gz](https://github.com/null3d-engine/tandoor/releases/download/v0.1.0/tandoor-0.1.0-aarch64-apple-darwin.tar.gz) | macOS 15 or newer. Hardware ray queries need an Apple M3-class GPU or newer; the software path runs on any Metal GPU. |
| Linux (x86_64) | [tandoor-0.1.0-x86_64-unknown-linux-gnu.tar.gz](https://github.com/null3d-engine/tandoor/releases/download/v0.1.0/tandoor-0.1.0-x86_64-unknown-linux-gnu.tar.gz) | A Vulkan GPU. Built on Ubuntu 24.04; needs glibc 2.39 or newer. |
| Windows (x86_64) | [tandoor-0.1.0-x86_64-pc-windows-msvc.zip](https://github.com/null3d-engine/tandoor/releases/download/v0.1.0/tandoor-0.1.0-x86_64-pc-windows-msvc.zip) | A DirectX 12 GPU. Hardware ray queries need DirectX 12 ray tracing support. |

Each archive holds a folder named after the archive with the `tandoor` binary,
`LICENSE-APACHE`, `LICENSE-MIT`, `THIRD-PARTY-NOTICES.md`, `README.md` and
`CHANGELOG.md`. Verify the download with the release's
[SHA256SUMS](https://github.com/null3d-engine/tandoor/releases/download/v0.1.0/SHA256SUMS)
file (`sha256sum -c SHA256SUMS` on Linux, `shasum -a 256 -c SHA256SUMS` on
macOS, or `Get-FileHash -Algorithm SHA256` on Windows).

Install the command from crates.io with stable Rust 1.90 or newer:

```sh
cargo install tandoor-cli --version 0.1.0 --locked
```

The package is `tandoor-cli`; the installed command is `tandoor`. The library
crates `tandoor`, `tandoor-core` and `tandoor-gpu` are also published on
crates.io; the parity-comparison tool is not. Build from source with stable
Rust 1.90 or newer:

```sh
git clone https://github.com/null3d-engine/tandoor
cd tandoor
cargo build --release --locked
```

The binary is `target/release/tandoor`.

Requirements:

- Any GPU with Vulkan, DirectX 12 or Metal for the software path, which needs no
  ray-query feature.
- Hardware ray queries: Metal on macOS 15 or newer with an Apple M3-class GPU or
  newer; Vulkan on Linux and Windows; DirectX 12 on Windows.
- No GPU is needed for the schema and rasteriser tests.

See [Install](docs/getting-started/install.md) for the archive checks, library
crate detail and the device and smoke checks.

## Quickstart

Install the command as the [Install](#install) section describes, then run it
from the repository root. If you built from source, use
`./target/release/tandoor` in place of `tandoor`:

```sh
tandoor validate fixtures/demo/demo-room.bake.json
tandoor bake fixtures/demo/demo-room.glb \
  fixtures/demo/demo-room.bake.json --out out/demo
```

The bake writes `demo.exr` and `demo.manifest.json`. [Your first
bake](docs/getting-started/first-bake.md) shows the encode step for one
consumer.

## Light-map baking features

The complete feature reference is [Light-map baking
features](docs/concepts/features.md). It states every input, light kind,
material layer, texture path, transport rule, audit check, output and command,
with limits and links to the detailed pages.

### Inputs and scene binding

| Feature | What it does |
| --- | --- |
| [glTF and GLB scenes](docs/getting-started/first-bake.md) | Flattens node hierarchies, normals, materials and per-primitive meshes in world space. |
| [Bake description](docs/reference/bake-description.md) | Schema version 0 JSON for pages, targets, blockers, no-shadow nodes, bake-only lights, groups, direction, material overrides, settings and source hashes. Validation checks every reference and range before a device opens. |
| [Pages](docs/concepts/features.md#pages) | One or more square atlas pages up to 4096 x 4096, each with its own name, UV set, sampled sizes, targets, blockers, light groups, per-size chart margins and placement. |
| [Material overrides](docs/reference/bake-description.md#materials) | Principled inputs that glTF cannot carry, keyed by glTF material name: subsurface, diffuse roughness, coat IOR and tint, thin film and constant normal overrides. |
| [Scene units](docs/reference/bake-description.md) | `unitScale` converts scene units to metres and scales positions, light positions, radii, ranges and areas. |
| [Provenance](docs/reference/manifest.md) | The manifest records SHA-256 hashes of the scene and description plus the description's recorded `sources`. |

### Lighting and transport

| Feature | What it does |
| --- | --- |
| [Light kinds](docs/concepts/features.md#light-kinds) | `point`, `spot`, `sun` and `area` lights with Blender-matching `watts` energy, colour, radius, spot cone and blend, range and shadow flag. Sphere and rectangle emitters are sampled in solid angle. |
| [Light groups and passes](docs/concepts/light-groups.md) | A page selects groups; `direct-indirect` lights reach the primary direct pass, while every selected light reaches the bounces. Ungrouped lights are reported when a named page excludes them. |
| [Light tree and MIS](docs/concepts/features.md#light-tree-and-multiple-importance-sampling) | A Cycles-equivalent light tree with the 12-bucket split heuristic and eight-emitter leaves, plus power-heuristic MIS for finite emitters. |
| [Direct and indirect passes](docs/concepts/features.md#direct-pass) | Cycles-equivalent diffuse bounces, glossy continuation depth, one specular reflection at each indirect hit by default, and the `specularTransport` caustics-off switch. |
| [Clamping, gain and seed](docs/reference/bake-description.md) | Samples, total and per-lobe bounce depths, an indirect clamp that is off by default, light gain and deterministic seed. |
| [Shadow rule](docs/concepts/features.md#shadow-rays-and-transparent-stacks) | Cycles shadow origins, transparent stack marching up to 16 crossings, exact-zero distance handling and shadowless lights and meshes. |
| [Deterministic hit ties](docs/concepts/features.md#deterministic-hit-resolution) | Exact duplicate collapse, ambiguous-triangle detection and a deterministic hierarchy for tied, edge and coplanar hits on both GPU paths. |
| [GPU paths](docs/getting-started/install.md) | Hardware ray queries, with a software hierarchy option for any Vulkan, DirectX 12 or Metal GPU. |

### Materials, alpha and textures

| Feature | What it does |
| --- | --- |
| [Principled closure stack](docs/concepts/materials.md#closure-stack) | The Cycles 5.3 Principled layers in order: transparent, sheen, coat, emission, metal, transmission, dielectric specular, subsurface and diffuse, with Cycles energy tables and multi-scatter compensation. |
| [glTF extensions](docs/concepts/features.md#gltf-extensions) | `KHR_materials_specular`, `ior`, `clearcoat`, `sheen`, `transmission`, `dispersion`, `anisotropy`, `iridescence` and `emissive_strength`, with the importer's factors and texture slots. |
| [Closures in detail](docs/concepts/materials.md) | GGX with height-correlated Smith, F82-Tint metals, thin-wall and closed glass with refraction and RGB dispersion, thin-film Fresnel, Oren-Nayar diffuse, and random-walk, Burley and skin subsurface. |
| [Alpha and coverage](docs/concepts/materials.md#alpha) | `OPAQUE`, `MASK` with cutoff and `BLEND` with unbiased coverage transport; partial metals store incident light, and a full-metal target with no metallic-roughness image stores zero and gets a warning. |
| [Texture maps](docs/concepts/features.md#texture-maps-read) | Base colour, metallic-roughness, emissive and the extension colour and data maps; `KHR_texture_transform`; repeat, mirror and clamp wrap modes. |
| [Filter modes](docs/concepts/materials.md#filter-modes) | Reference-matching `level0_encoded_bilinear` by default, plus `trilinear`, 16-tap `anisotropic` with a 16:1 clamp and `nearest`; footprint-aware mip selection from UV derivatives. |
| [Texture store](docs/concepts/fidelity-limits.md#eight-bit-texture-store) | All images are stored as eight-bit RGBA; sRGB base colour blends encoded bytes and decodes once. |
| [What is not applied](docs/concepts/fidelity-limits.md#not-yet-implemented) | glTF normal maps, `KHR_materials_volume` absorption, sun angular size, direction-pass emitter radius and light-tree emission sampling are not implemented; the fidelity page states each gap. No denoiser ships (D-0021). |

### Atlas, audit and diagnostics

| Feature | What it does |
| --- | --- |
| [Rasterisation](docs/concepts/features.md#rasterisation) | Centre and centroid chart rules, edge shading fallback, mirrored and degenerate counts, and 8-connected chart counts. |
| [Input audit](docs/concepts/features.md#audit) | Chart overlap and margin checks at every sampled size, plus zero-area, target coverage and UV-set checks before tracing and a non-finite radiance check after tracing. |
| [Footprint rule](docs/concepts/features.md#footprint-rule) | Secondary hits are judged against the loader's padding ring, with page and per-target epsilons, a 16-hit target floor and six distance bands. |
| [Diagnostic files](docs/cli.md) | Opt-in chart mask and per-texel raster record, footprint distance histogram, and diagnostic row-band tracing with a manifest that gate consumers reject. |
| [Parity comparison](docs/cli.md#tandoor-parity-compare) | Chart-texel comparison of two linear EXRs with candidate-mask restriction, exclusions, floor handling, block ratios, heatmap and JSON report. |

### Outputs and hand-off

| Feature | What it does |
| --- | --- |
| [Light maps](docs/concepts/light-maps.md) | One 32-bit float linear OpenEXR of `E / pi` radiance per page, row 0 at `v = 0`, unnormalised and without albedo. |
| [Direction maps](docs/concepts/direction-maps.md) | An optional direction EXR with one world-space unit vector per covered texel, luminance weights, range cut, shared visibility and page placement. |
| [Manifest](docs/reference/manifest.md) | The baker's record of adapter, inputs, settings, page and light rig, audit, calibration, counts, timings, footprint and warnings. |
| [Atomic output](docs/concepts/features.md#file-naming-overwrite-and-atomic-writes) | Files are written under temporary names and renamed radiance first, direction next and manifest last; `--force` replaces a complete set. |
| [Engine-agnostic hand-off](docs/concepts/light-maps.md) | No per-group EXR and no engine-encoded file; the consumer's encoder builds its own light-map format from the EXR, direction map and glTF. |
| [Determinism](docs/reference/manifest.md) | The same inputs, seed and GPU give the same EXR bit for bit, with fixed sample order and deterministic hit resolution. |
| [Command line](docs/cli.md) | `devices`, `smoke`, `validate`, `probe`, `mask`, `bake` and `tandoor-parity compare`, with exit codes and cancellation. |
| [Fidelity limits](docs/concepts/fidelity-limits.md) | What the light-map format cannot carry, the cost bounds and the work still to come. |

## Measured performance

| Scene | Page | Samples | Settings | Wall time |
| --- | --- | --- | --- | --- |
| Demo room | 2048 x 2048 | 64 | 10 bounces (8 diffuse, 8 glossy), full look | TBD (benchmark) |
| Demo room | 2048 x 2048 | 256 | committed description, 10 bounces (8 diffuse, 8 glossy), full look | TBD (benchmark) |
| Demo room | 4096 x 4096 | 64 | 10 bounces (8 diffuse, 8 glossy), full look | TBD (benchmark) |

Measured on an Apple M3 Max with the 0.1.0 release build on the public demo
fixture (`fixtures/demo/`, SHA-256
`d056f0604e874d7275e2f4d46c8ae3bc171ff99161a9c5818f03d20ac55be5ad`), using
the hardware ray-query path. The [performance
page](docs/reference/performance.md) records the device, backend, driver,
commit, binary hash, baked settings, warm-up exclusion, median and range, rays
per second and observed load, with the Blender Cycles comparison. TBD
(benchmark): fill the wall times and the comparison times from the measurement
JSON.

## Gallery

![A warm-lit interior with a wooden table on a green rug, a wall shelf, crates, a glass pane, a brass candlestick, a ceramic vase, a steel toolbox, and iron and copper pots, with a blue window.](docs/images/index/hero.webp)

*A Blender reference render of the demo scene, lit by its own lamps and the sun
through its window. The scene is generated by a script in this repository.*

Metals are lit by the engine's live reflection probe, not the baked map.

The live demo offers day and night lighting from two bakes of the same scene.
The night description replaces the day sun and sky with a sunset sun and a warm
sky, and keeps the twelve practical lamps, dimming the room lamps to 30 per
cent of their day watts.

## Docs

- [Install](docs/getting-started/install.md)
- [Your first bake](docs/getting-started/first-bake.md)
- [Parity with Cycles](docs/concepts/parity.md)
- [Performance](docs/reference/performance.md)
- [Decision records](docs/decisions/)

## Licence

MIT OR Apache-2.0. The licence files are at the repository root. The [third-party
notices](THIRD-PARTY-NOTICES.md) name the files that derive from Blender Cycles
and other sources.
