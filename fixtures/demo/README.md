# Demo room

A synthetic interior that the tests, benchmarks and pictures use. It carries a second UV set for the light map and a bake description beside it. No game asset is part of it.

- Geometry: 26 targets and one blocker, 132254 triangles.
- Lights: 9 point and spot lights, with one bake-only spill spot.
- Pages: 2048 and 4096 texels a side.

Regenerate it with:

```sh
blender --background --python scripts/scenes/demo_room.py -- fixtures/demo
```
