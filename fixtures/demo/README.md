# Demo room

A synthetic interior that the tests, benchmarks and pictures use. It carries a second UV set for the light map, materials for the baker and the engine to read, and a bake description beside it. No game asset is part of it.

- Geometry: 36 targets and 4 blockers, 197788 triangles.
- Materials: matte plaster and cloth, textured oak with a normal map, ceramic, marble, brass, steel with a metallic-roughness map, iron, copper, glass, a clearcoated box, an emissive panel and an alpha-blended label.
- Lights: point, spot, sun, area and a range-limited point, with warm, cool and accent colours, plus a shadowless bake-only spill.
- Pages: 2048 and 4096 texels a side.

Regenerate it with:

```sh
blender --background --python scripts/scenes/demo_room.py -- fixtures/demo
```
