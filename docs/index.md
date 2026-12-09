---
id: index
title: tandoor
summary: "A fast, engine-agnostic light-map baker for glTF scenes. It writes linear EXRs and a manifest; Null3D's encoder turns them into a light map."
---

# tandoor

tandoor traces the light that falls on a scene's surfaces and writes linear
OpenEXR maps plus a JSON manifest. It runs on Apple silicon's ray-tracing
hardware first, and on Linux and Windows after it.

The baker is in **Phase 0**. The GPU path is proven on an M3 Max: wgpu builds the
acceleration structures and a compute ray query hits. The tracer, the
measurements and the drop-in parity gate are next.

## Where to start

- [Install](getting-started/install.md) builds the command from source.
- [Your first bake](getting-started/first-bake.md) shows the input and the
  commands as they land.
- [Light maps](concepts/light-maps.md) explains what the baker writes and how
  Null3D reads it.
- [Bake description](reference/bake-description.md) is the JSON that glTF cannot
  carry.
- [Command line](cli.md) lists the commands.

## The demo scene

The tests and pictures use `fixtures/demo/`, a synthetic interior that lives in
this repository. It has 26 light-map targets and one blocker, 132,254 triangles,
nine point and spot lights, and a second UV set for the light map. Regenerate it
with Blender 5.3:

```sh
blender --background --python scripts/scenes/demo_room.py -- fixtures/demo
```

No game asset is part of it.
