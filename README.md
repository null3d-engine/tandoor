<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/tandoor-transparent-light-text.svg" />
    <img src="assets/logo/tandoor-transparent-dark-text.svg" alt="tandoor" width="570" height="178" />
  </picture>
</p>

# tandoor

**Blender Cycles is the reference. tandoor is the replacement.**

tandoor is the light-map baker that replaces Blender. It has one-to-one parity
with Blender Cycles' light-mapping model: the same Principled closures,
light-tree sampling with MIS, multi-scatter GGX and bounce depth, measured
against converged Cycles references at the reference's settings, without a
denoiser in the comparison. It bakes the same scene in a fraction of the time,
headless and engine-agnostic. The output is linear OpenEXR radiance plus a
JSON manifest for your engine's encoder. It uses GPU ray queries where the
adapter supports them.

<div align="center">

[![CI](https://github.com/null3d-engine/tandoor/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/null3d-engine/tandoor/actions/workflows/ci.yml)
[![Docs](https://img.shields.io/badge/docs-read-blue.svg)](docs/overview.md)
[![Live demo](https://img.shields.io/badge/demo-live-e8a15c.svg)](https://null3d-engine.github.io/tandoor/)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)

</div>

<p align="center">
  <a href="https://null3d-engine.github.io/tandoor/">Website</a> · <a href="https://null3d-engine.github.io/tandoor/">Live demo</a> · <a href="https://null3d-engine.github.io/tandoor/overview.html">Docs</a> · <a href="#quickstart">Quickstart</a>
</p>

<p align="center">
  <a href="https://null3d-engine.github.io/tandoor/">
    <picture>
      <source media="(prefers-reduced-motion: reduce)" srcset="https://raw.githubusercontent.com/null3d-engine/tandoor/a250c0139034d8dcab9567dd9496ac58ed4ff7e7/readme-demo-still.webp" />
      <source type="image/avif" srcset="https://raw.githubusercontent.com/null3d-engine/tandoor/a250c0139034d8dcab9567dd9496ac58ed4ff7e7/readme-demo-720.avif" />
      <img src="https://raw.githubusercontent.com/null3d-engine/tandoor/a250c0139034d8dcab9567dd9496ac58ed4ff7e7/readme-demo-960.webp" alt="A clip of the demo room filling with light during a bake, with two progress bars. The bars compare measured wall time: tandoor took 31.1 seconds and Blender took 17 minutes 27 seconds on the earlier demo scene (fixture 4083f1ff), before the daylight change, at 2048 x 2048, 256 samples and 10 bounces on a shared machine, so Blender took 33.7 times as long. The clip is compressed in time, shows only part of the Blender bake, and both bars share one clock." width="880" />
    </picture>
  </a>
  <br />
  <sub>The demo bake at 2048 x 2048, 256 samples and 10 bounces (8 diffuse) on a shared Apple M3 Max, measured on the earlier demo scene (fixture 4083f1ff): <strong>Tandoor is 33.7 times faster than Blender.</strong></sub>
</p>

## Why

- **One-to-one parity with Blender Cycles.** The same closures, light sampling,
  multi-scatter energy and bounce depth as the Cycles 5.3 reference. No
  denoiser in the comparison, no calibration and no compensation. Cycles is
  the reference; tandoor is measured against it. The [fidelity
  page](docs/concepts/fidelity-limits.md) lists the scene features the bake
  carries today.
- **The only alternative with that parity.** Engine lightmappers, preview
  renderers and agent tools target an in-engine frame, a preview or one
  platform. tandoor is the only alternative to Blender's own lightmapper with
  Cycles one-to-one parity, and it writes the map for any engine.
- **33.7 times faster than Blender.** On the earlier demo scene (fixture
  4083f1ff), before the daylight change, the same bake took 17 min 27 s in
  Blender and 31.1 s in tandoor on a shared Apple M3 Max. The [performance
  page](docs/reference/performance.md#compare-with-blender) records the settings,
  runs and load readings.
- **One run per lighting state, not one bake per light.** The direct light, the
  diffuse bounces and the direction map are built in one run for each lighting
  state; there is no bake per light.
- **No Blender at bake time.** The input is a glTF scene and a versioned JSON
  bake description. The output is an EXR and a manifest, for any engine.
- **Deterministic, bit for bit.** The same inputs, seed and GPU give the same
  EXR, so a map can be cached, hashed and compared in CI.

## Install

tandoor builds with stable Rust. The npm packages and release archives are not
published yet.

```sh
git clone https://github.com/null3d-engine/tandoor
cd tandoor
cargo build --release
```

Requirements:

- Any GPU with Vulkan, DirectX 12 or Metal for the software path, which needs no
  ray-query feature.
- Hardware ray queries: Metal on macOS 15 or newer with an Apple M3-class GPU or
  newer; Vulkan on Linux and Windows; DirectX 12 on Windows.
- No GPU is needed for the schema and rasteriser tests.

See [Install](docs/getting-started/install.md) for the device and smoke checks.

## Quickstart

Build the command once, as the [Install](#install) section describes.

Validate and bake the demo scene:

```sh
./target/release/tandoor validate fixtures/demo/demo-room.bake.json
./target/release/tandoor bake fixtures/demo/demo-room.glb \
  fixtures/demo/demo-room.bake.json --out out/demo
```

The bake writes a linear EXR and `manifest.json`. [Your first
bake](docs/getting-started/first-bake.md) shows the encode step for one
consumer.

## Features

| Feature | What it does |
| --- | --- |
| [Light maps](docs/concepts/light-maps.md) | 32-bit linear EXR radiance and a [JSON manifest](docs/reference/manifest.md) |
| [Direction maps](docs/concepts/direction-maps.md) | One aggregate direction per texel, in the same pass |
| [Light groups](docs/concepts/light-groups.md) | Select the lights a page bakes; [direct and indirect passes](docs/concepts/light-groups.md) |
| [Materials and alpha](docs/concepts/materials.md) | glTF metallic-roughness, alpha modes and texture transforms |
| [Determinism](docs/reference/manifest.md) | The same inputs, seed and GPU give the same EXR, bit for bit |
| [GPU paths](docs/getting-started/install.md) | Hardware ray queries, with a software fallback |
| [Engine-agnostic](docs/concepts/light-maps.md) | The consumer chooses its light-map format |
| [glTF scenes](docs/getting-started/first-bake.md) | A glTF scene and a JSON bake description are the input |
| [Bake description](docs/reference/bake-description.md) | The JSON that glTF cannot carry |
| [Clamping and bounces](docs/reference/bake-description.md) | Sample, bounce and indirect-clamp settings |
| [Fidelity limits](docs/concepts/fidelity-limits.md) | What the format cannot carry, the cost bounds and planned work |
| [Command line](docs/cli.md) | Devices, validate, bake and probe from the terminal |

## Measured performance

| Scene | Page | Samples | Bounces | Time |
| --- | --- | --- | --- | --- |
| The earlier synthetic demo scene | 4096 x 4096 | 64 | 1 | 2.11-2.46 s trace, 3.32-3.70 s wall |

Measured on an Apple M3 Max. The run used the earlier demo fixture (4083f1ff),
before the daylight change; the current demo fixture is d056f060. The demo run
used a release build and hardware ray tracing; it checked 10,574,050 valid
texels and 189 charts and traced 982,898,124 rays. The [performance
page](docs/reference/performance.md) records the fixture, build and measurement
conditions.

## Gallery

![A warm-lit interior with a wooden table on a green rug, a wall shelf, crates, a glass pane, a brass candlestick, a ceramic vase, a steel toolbox, and iron and copper pots, with a blue window.](docs/images/index/hero.webp)

*A Blender reference render of the demo scene, lit by its own lamps and the sun
through its window. The scene is generated by a script in this repository.*

Metals are lit by the engine's live reflection probe, not the baked map.

The live demo offers day and night lighting from two bakes of the same scene.
The night bake removes the sun and keeps all twelve lamps.

## Docs

- [Install](docs/getting-started/install.md)
- [Your first bake](docs/getting-started/first-bake.md)
- [Performance](docs/reference/performance.md)
- [Decision records](docs/decisions/)

## Licence

MIT OR Apache-2.0. The licence files are at the repository root.
