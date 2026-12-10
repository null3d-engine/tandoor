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

The schema is [`schemas/bake-description.schema.json`](https://github.com/null3d-engine/tandoor/blob/main/schemas/bake-description.schema.json).
Schema version 0 is a draft.

## Members

| Member | Value |
| --- | --- |
| `schemaVersion` | `0`. The baker reads exactly this version. |
| `scene.file` | The glTF file, relative to the description. |
| `scene.unitScale` | Metres in one scene unit. glTF counts metres, so the default is 1. |
| `pages` | One atlas page per output. Each has a name, a size, the target and blocker node names, the no-shadow-cast names, the light-map UV set, the extra page sides that a consumer samples (`sampledSizes`), and the light groups the page bakes (`lightGroups`). The audit always includes the shipped size. |
| `lights` | Every light, with its kind, group, watts, colour, position or direction, radius, spot cone and blend, range and shadow flag. |
| `groups` | The light groups. A group is `indirect` or `direct-indirect`. |
| `pages[].lightGroups` | The light groups this page bakes. Omit it, or give an empty list, to bake every light, grouped or not. When the page names groups, a light joins the page only when it names one of them. Every named group must be declared. An ungrouped light is outside every group, so a named page leaves it out; the manifest records the omitted lights and the bake warns. A page that selects no light is an error. |
| `direction` | The lights that build the direction map (`lights`), the weighting (`luminance`), the map's side (`size`, from 1 to 4096, default half the shipped page side) and `rangeCut` (default true, as the engine's live lights have it). An empty `lights` list uses the page's selected rig; a named list is deliberate and independent of the page's light groups. The bake writes the map when asked; see [direction maps](../concepts/direction-maps.md). |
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
      "noShadowCast": ["rug"],
      "lightGroups": ["room"]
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
  "direction": { "lights": ["key"], "weighting": "luminance", "rangeCut": true },
  "settings": { "samples": 256, "bounces": 10, "diffuseBounces": 8 }
}
```

The page above lists `1024` in `sampledSizes` because its consumer also samples a
half-size level. Without that entry, the audit samples only the shipped size.
The page also names the `room` group, so it bakes that group only. Without
`lightGroups`, or with an empty list, it would bake every light, grouped or not.
A page that names groups still bakes each selected light's indirect light; a
`direct-indirect` group also contributes the direct pass. The resolved groups
are recorded in declaration order, not the order the page lists them. See [light
groups and passes](../concepts/light-groups.md).

The `direction` block names the `key` light. Without `lights`, the direction map
would use the page's selected rig; a named list is independent of the page's
light groups. Without `size`, the map's side is half the shipped page side, so
this 2048 page gives 1024. `rangeCut` defaults to true. The `--direction` option
writes the map; see [direction maps](../concepts/direction-maps.md).

## Limits

- A page side is from 1 to 4096 texels, and so is every `sampledSizes` entry.
- The light-map UV set is 0 or 1.
- A spot needs `target`, `spotSizeDeg` and `spotBlend`; its size is above 0 and
  at most 180 degrees, and its blend lies from 0 to 1.
- An area light needs an `area`, with both sides above 0.
- A light's colour components are at least 0, and its position, target and
  direction are finite. `range`, when present, is above 0.
- A direction light name must exist in `lights`, and a direction must not name
  one light twice. `direction.size`, when present, is from 1 to 4096;
  `direction.weighting` is `luminance` today.
- Every `lightGroups` name must be declared in `groups`, and a page must not
  name one group twice.
- A light that names a group must not also name a different `mode`. The group's
  mode decides. A light outside every group uses its own mode, defaulting to
  `indirect`.
- A page that selects no light stops the bake with a named error.
- Names must not be empty or whitespace: page names, targets, blockers,
  no-shadow-cast names, page group names, group names, light names, light group
  references and direction light names.
- `settings.samples` is above 0, and `diffuseBounces` is at most `bounces`.
