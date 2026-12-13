# Home room

The homepage's live demo: the package demo's props in a room whose north wall opens to a large glazed window. The day description lights it with a midday sun and a clear sky through the glazing; the night description replaces them with a low sunset sun, a warm sky and dimmed practicals. It carries a second UV set for the light map and two bake descriptions beside it. No game asset is part of it.

- Geometry: 36 targets and 8 blockers, 198988 triangles.
- Window: 3.6 m wide and 2.10 m tall, with mullions.
- Page: 2048 texels a side.

Regenerate it with:

```sh
blender --background --python scripts/scenes/home_room.py -- fixtures/home
```
