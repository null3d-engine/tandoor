# tandoor

**A fast, engine-agnostic light-map baker for glTF scenes.**

tandoor traces the light that falls on a scene's surfaces and writes linear
OpenEXR maps plus a JSON manifest. A consumer's encoder turns them into a light
map. It uses GPU ray queries where the adapter supports them, with a software
path where it does not.

[![CI](https://github.com/null3d-engine/tandoor/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/null3d-engine/tandoor/actions/workflows/ci.yml)
[![Docs](https://img.shields.io/badge/docs-read-blue.svg)](docs/overview.md)
[![Live demo](https://img.shields.io/badge/demo-live-e8a15c.svg)](https://null3d-engine.github.io/tandoor/)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)

<p align="center">
  <a href="https://null3d-engine.github.io/tandoor/">
    <picture>
      <source media="(prefers-reduced-motion: reduce)" srcset="https://raw.githubusercontent.com/null3d-engine/tandoor/847b722caaeac1e1ae34b9684fecdbcf4fcff26d/readme-demo-still.webp" />
      <source type="image/avif" srcset="https://raw.githubusercontent.com/null3d-engine/tandoor/847b722caaeac1e1ae34b9684fecdbcf4fcff26d/readme-demo-720.avif" />
      <img src="https://raw.githubusercontent.com/null3d-engine/tandoor/847b722caaeac1e1ae34b9684fecdbcf4fcff26d/readme-demo-960.webp" alt="A clip of the demo room filling with light during a bake, with two progress bars. The bars compare measured wall time: tandoor took 31.1 seconds and Blender Cycles took 17 minutes 27 seconds for the same demo scene at 2048 x 2048, 256 samples and 10 bounces on a shared machine, so Cycles took 33.7 times as long." width="880" />
    </picture>
  </a>
  <br />
  <sub>The demo scene at 2048 x 2048, 256 samples and 10 bounces (8 diffuse) on a shared Apple M3 Max: the median wall time was 31.1 s in tandoor over three timed runs (30.8-32.0 s) and 17 min 27 s in Blender Cycles, so Cycles took 33.7 times as long. The machine was under load, so the times are not a bound; the <a href="docs/reference/performance.md#compare-with-blender-cycles">performance page</a> records the readings. The clip is compressed in time and shows part of the Cycles bake; both bars share one clock.</sub>
</p>

<details>
<summary>Transcript</summary>

The animation shows the demo room. It starts dark and lights up as the tandoor
progress bar fills. The tandoor bar finishes at 31.1 seconds. The Cycles bar
continues to the end of the animation and reaches 20 per cent of its bake. The
measured wall time is 31.1 seconds for tandoor on the GPU and 17 minutes 27
seconds for Blender Cycles on the CPU. The measured ratio is 33.7 to 1. Both
tools baked the committed 2048 page at 256 samples and 8 diffuse bounces on an
Apple M3 Max. The machine was shared, so the times are labelled as taken under
load and are not a bound; the performance page records the load averages.
Progress is drawn at a constant rate from the measured wall time.

</details>

## Why

- **One upload, not one bake per light.** The direct light, the diffuse bounces
  and the direction map are built in one run; there is no bake per light.
- **No Blender.** The input is a glTF scene and a versioned JSON bake
  description. The output is an EXR and a manifest, for any engine.
- **Deterministic.** The same inputs, seed and GPU give the same output.

## Quickstart

Build the command from source:

```sh
git clone https://github.com/null3d-engine/tandoor
cd tandoor
cargo build --release
```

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
| Light maps | 32-bit linear EXR radiance and a JSON manifest |
| Direction maps | One aggregate direction per texel, in the same pass |
| Light groups | Select the lights a page bakes; direct and indirect passes |
| Materials and alpha | glTF metallic-roughness, alpha modes and texture transforms |
| Determinism | The same inputs, seed and GPU give the same output |
| GPU paths | Hardware ray queries, with a software fallback |
| Engine-agnostic | EXR and manifest; no Blender at bake time |

## Measured performance

| Scene | Page | Samples | Bounces | Time |
| --- | --- | --- | --- | --- |
| The synthetic demo scene | 4096 x 4096 | 64 | 1 | 2.11-2.46 s trace, 3.32-3.70 s wall |

Measured on an Apple M3 Max. The demo run used a release build and hardware ray
tracing; it checked 10,574,050 valid texels and 189 charts and traced
982,898,124 rays. The [performance page](docs/reference/performance.md) records
the fixture, build and measurement conditions.

## Gallery

![A warm-lit interior with a wooden table on a green rug, a wall shelf, crates, a glass pane, a brass candlestick, a ceramic vase, a steel toolbox, and iron and copper pots, with a blue window.](docs/images/index/hero.webp)

*A Cycles reference render of the demo scene, lit by its own lamps and the sun
through its window. The scene is generated by a script in this repository.*

In the live demo, metal surfaces take their reflection from the engine's live
reflection probe, not from the baked light map.

The [docs](docs/overview.md) carry the scene and the performance chart.

## Install

tandoor builds with stable Rust. The npm packages and release archives are not
published yet.

```sh
git clone https://github.com/null3d-engine/tandoor
cd tandoor
cargo build --release
```

Requirements:

- a GPU with Vulkan, DirectX 12 or Metal for the software path;
- macOS 15 or newer on an Apple M3-class GPU or newer for hardware ray queries;
- Vulkan or DirectX 12 with ray queries on Linux and Windows for the hardware
  path.

See [Install](docs/getting-started/install.md) for the device and smoke checks.

## Docs

- [Live demo](https://null3d-engine.github.io/tandoor/)
- [Documentation](docs/overview.md)
- [Install](docs/getting-started/install.md)
- [Your first bake](docs/getting-started/first-bake.md)
- [Performance](docs/reference/performance.md)
- [Decision records](docs/decisions/)

## Licence

MIT OR Apache-2.0. The licence files are at the repository root.
