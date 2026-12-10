---
id: reference/bake-description
title: Bake description
summary: "The versioned JSON that carries what glTF cannot: pages, targets, blockers, bake-only lights, groups, the direction set and the settings."
---

# Bake description

glTF carries geometry, materials, lights and the light-map coordinates. It cannot
carry which nodes are targets, which only block light, which lights exist only in
the bake, how the lights group, which lights build the direction, or the Cycles
settings. The bake description carries them.

The schema is [`schemas/bake-description.schema.json`](../../schemas/bake-description.schema.json).
Schema version 0 is a draft.

## Members

| Member | Value |
| --- | --- |
| `schemaVersion` | `0`. The baker reads exactly this version. |
| `scene.file` | The glTF file, relative to the description. |
| `scene.unitScale` | Metres in one scene unit. glTF counts metres, so the default is 1. |
| `pages` | One atlas page per output. Each has a name, a size, the target and blocker node names, the no-shadow-cast names, the light-map UV set and the extra page sides that a consumer samples (`sampledSizes`). The audit always includes the shipped size. |
| `lights` | Every light, with its kind, group, watts, colour, position or direction, radius, spot cone and blend, range and shadow flag. |
| `groups` | The light groups. A group is `indirect` or `direct-indirect`. |
| `direction` | The light names that build the direction map, the weighting and the map's size. The field is parsed and validated, but a bake that sets it is refused until direction output lands in Phase 1. |
| `settings` | Samples, bounces, diffuse bounces, indirect clamp, seed, gain and denoise. |
| `sources` | Hashes of the inputs, for a pipeline to check. |

## Example

```json
{
  "schemaVersion": 0,
  "scene": { "file": "demo-room.glb", "unitScale": 1 },
  "pages": [
    {
      "name": "demo",
      "width": 2048,
      "height": 2048,
      "uvSet": 1,
      "sampledSizes": [1024],
      "targets": ["floor", "table_top"],
      "blockers": ["column"],
      "noShadowCast": ["rug"]
    }
  ],
  "lights": [
    {
      "name": "key",
      "kind": "point",
      "group": "room",
      "position": [1.2, 2.4, -0.6],
      "color": [1, 0.82, 0.62],
      "watts": 800,
      "radius": 0.06
    }
  ],
  "groups": [{ "name": "room", "mode": "indirect" }],
  "settings": { "samples": 256, "bounces": 10, "diffuseBounces": 8 }
}
```

The page above lists `1024` in `sampledSizes` because its consumer also samples a
half-size level. Without that entry, the audit samples only the shipped size.
The example has no `direction` block: a description may carry one, but the baker
refuses the bake until direction output exists.

## Limits

- A page side is from 1 to 4096 texels, and so is every `sampledSizes` entry.
- The light-map UV set is 0 or 1.
- A spot needs `target`, `spotSizeDeg` and `spotBlend`; its size is above 0 and
  at most 180 degrees, and its blend lies from 0 to 1.
- An area light needs an `area`, with both sides above 0.
- A light's colour components are at least 0, and its position, target and
  direction are finite. `range`, when present, is above 0.
- A direction light name must exist in `lights`.
- `settings.samples` is above 0, and `diffuseBounces` is at most `bounces`.
