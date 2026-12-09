# tandoor

**A fast, engine-agnostic light-map baker for glTF scenes.**

tandoor traces the light that falls on a scene's surfaces and writes linear
OpenEXR maps plus a JSON manifest. Null3D's encoder turns those files into a
light map. The baker runs on Apple silicon's ray-tracing hardware first, and on
Linux and Windows after it.

[![CI](https://github.com/null3d-engine/tandoor/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/null3d-engine/tandoor/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)

tandoor is in **Phase 0**. The hardware path is proven on an M3 Max: wgpu builds
the acceleration structures and a compute ray query hits. The repository's own
demo scene is generated and validated. The tracer, the measurements and the
drop-in parity gate are next.

## Why

- **Minutes, not hours.** The game's current rebake spends most of its time in
  Blender's per-object setup and per-light direction bakes. One scene, one
  upload, one pass.
- **Light and direction together.** The direction map is built in the same pass,
  instead of one full bake per light.
- **No Blender.** The input is a glTF scene and a versioned JSON bake
  description. The output is an EXR and a manifest, for any engine.
- **Deterministic.** The same inputs, seed and GPU give the same output.
- **A drop-in target.** The parity gate compares the converged light against
  Cycles, then the encoded map through Null3D's encoder, then the judged frames.

## The demo scene

The tests and pictures use a synthetic interior that lives in this repository:
`fixtures/demo/`. It has 26 light-map targets and one blocker, 132,254 triangles,
nine point and spot lights, and a second UV set for the light map. Regenerate it
with Blender 5.3:

```sh
blender --background --python scripts/scenes/demo_room.py -- fixtures/demo
```

No game asset is part of it.

## Status and quickstart

Phase 0 is the spike. It builds the scene, the acceleration structures and one
bounce, then measures the speed. The command line is:

```sh
cargo run -p tandoor-cli -- devices   # adapters, ray-query support, limits
cargo run -p tandoor-cli -- smoke     # one triangle, one hardware ray
cargo run -p tandoor-cli -- validate fixtures/demo/demo-room.bake.json
```

The bake command lands in Phase 1. The docs live in [`docs/`](docs/index.md).

## Repository

| Path | Contents |
| --- | --- |
| `crates/core` | Scene input, bake description, rasteriser, EXR and manifest |
| `crates/gpu` | wgpu device, acceleration structures, hardware and software tracers |
| `crates/cli` | The `tandoor` command |
| `fixtures/demo` | The synthetic demo scene and its bake descriptions |
| `schemas` | The published bake-description schema |
| `scripts` | The scene generator and the visual pipeline |
| `docs` | The user documentation and the decision records |

## Licence

MIT OR Apache-2.0. The licence files are at the repository root.
