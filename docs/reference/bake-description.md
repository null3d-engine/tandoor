---
id: reference/bake-description
title: Bake description
summary: "The versioned JSON that carries what glTF cannot: pages, targets, blockers, bake-only lights, groups, the direction set and the settings."
---

# Bake description

glTF carries geometry, materials, lights and the light-map coordinates. It cannot
carry which nodes are targets, which only block light, which lights exist only in
the bake, how the lights group, which lights build the direction, or the Blender
settings. The bake description carries them.

The schema is [`schemas/bake-description.schema.json`](https://github.com/null3d-engine/tandoor/blob/main/schemas/bake-description.schema.json).
Schema version 0 is a draft.

## Members

| Member | Value |
| --- | --- |
| `schemaVersion` | `0`. The baker reads exactly this version. |
| `scene.file` | The glTF file, relative to the description. |
| `scene.unitScale` | Metres in one scene unit. glTF counts metres, so the default is 1. |
| `pages` | One atlas page per output. Each has a name, a square size, the target and blocker node names, the no-shadow-cast names, the light-map UV set, the extra page sides that a consumer samples (`sampledSizes`), and the light groups the page bakes (`lightGroups`). The audit samples the shipped size (default the page side), each `sampledSizes` entry, each caller sampled size and, when a direction request is enabled, the direction side. It does not add the bake page side unless one of those names it. |
| `lights` | Every light, with its kind, group, watts, colour, position or direction, radius, spot cone and blend, range and shadow flag. An area light may also state which way its width runs, with `widthDirection`. |
| `groups` | The light groups. A group is `indirect` or `direct-indirect`. |
| `pages[].filter` | The page's texture filtering mode: `level0_encoded_bilinear` (default, reference-matching level-zero encoded bilinear), `trilinear`, `anisotropic` or `nearest`. The resolved mode per material slot is recorded in the manifest. A glTF sampler whose magnification or minification filter is nearest overrides its slot to nearest; linear samplers keep the page default. |
| `pages[].lightGroups` | The light groups this page bakes. Omit it, or give an empty list, to bake every light, grouped or not. When the page names groups, a light joins the page only when it names one of them. Every named group must be declared. An ungrouped light is outside every group, so a named page leaves it out; the manifest records the omitted lights and the bake warns. A page that selects no light needs an emissive surface in its scene. |
| `pages[].chartMarginTexels` | The chart margin required at each sampled page size, keyed by size and given in that size's texels. A size the map omits uses the default of 8 texels. Keys are page sizes from 1 to 4096; values are finite and above 0. A repeated size is a named error, and the page refuses an unknown field. |
| `pages[].placement` | Optional row-major 4x4 matrix that maps the page's GLB frame to the consumer's world. The translation is the last column and the bottom row is `[0, 0, 0, 1]`. It rotates the direction map only; radiance is independent of the frame. Omitted means the identity. |
| `direction` | The lights that build the direction map (`lights`), the weighting (`luminance`), the map's side (`size`, from 1 to 4096, default half the shipped page side) and `rangeCut` (default true). An omitted or empty `lights` list uses the page's selected rig; a named list is deliberate and independent of the page's light groups. The bake writes the map when asked; see [direction maps](../concepts/direction-maps.md). |
| `settings` | Samples, bounces, diffuse bounces, glossy continuation bounces, the specular transport switch, the target alpha switch, the indirect clamp, seed, gain, denoise and the footprint rule. `glossyBounces` is the depth a path may follow the specular lobe, defaults to 0 and is at most `bounces`; the direct light at each hit carries one specular reflection whatever that depth, so the value caps only the continuation. The default 0 is the one-specular mode, the caustics-on component a diffuse-indirect reference carries; a full-look bake sets an explicit depth. `specularTransport` defaults to true and carries that reflection; false traces diffuse transport only as a diagnostic, and true with an explicit `glossyBounces` above zero is the full-look mode. `premultiplyAlpha` defaults to false, which stores the light that arrives at a target whatever its own alpha is; true stores that light times the alpha, and a texel that a mask cuts then holds zero; see [Materials and alpha](../concepts/materials.md#the-alpha-of-a-bake-target). `indirectClamp` limits each contribution of bounced light: its RGB is scaled as a whole so that the sum of the channel magnitudes is at most three times the value. The default 0 turns the clamp off. The limit applies to the incident light over pi, without the receiving surface's colour, so a nonzero value cuts differently from the same value in Blender. Direct light and the emission that a texel sees without a bounce are not clamped; see [Fidelity limits](../concepts/fidelity-limits.md#the-indirect-clamp). `footprintRingTexels` is the loader's padding ring, in texels at the `footprintLoadedSize` map side, and defaults to 8 at 2048. `footprintEpsilon` is the share of the page's checked secondary hits allowed beyond that ring, and defaults to 0.000002. The page check runs only when at least two targets contribute and the page's checked hits reach `16 / footprintEpsilon`; otherwise the target bands decide. A zero epsilon is exact: it allows no beyond hit and needs no floor. `footprintTargetEpsilon` is the share of one target's own checked hits, above the 16-hit floor, and defaults to 0.001. `maxOutsideChartShare` is a diagnostic threshold; the banded rule decides the bake. `denoise` is accepted for forward compatibility; no denoiser runs today, and the manifest records `false`. |
| `materials` | Optional Principled input overrides keyed by glTF material name. Each entry may set base colour and alpha, metallic, roughness, IOR, specular factor and tint, emissive colour and strength, diffuse roughness, anisotropy and rotation, transmission weight, dispersion scale and Abbe number, thin wall, subsurface weight, radius, scale, anisotropy, IOR and method, coat weight, roughness, IOR, tint and normal, sheen weight, roughness and tint, thin-film thickness and IOR, and the shading normal. Omitted fields keep the glTF values. A thin wall with a roughness of zero or close to it passes light straight on, tinted by its own Fresnel transmittance, to shadow rays, bounced rays and the direction map alike; with `specularTransport` false it has no transmission and blocks them. An unknown material name is an error. |
| `sources` | Hashes of the inputs, for a pipeline to check. |

## Materials

glTF extensions carry the standard PBR, clearcoat, sheen, transmission,
dispersion, anisotropy, iridescence and emissive-strength inputs. The optional
top-level `materials` object carries inputs that glTF has no extension for,
keyed by the glTF material's name:

```json
"materials": {
  "satin": {
    "diffuseRoughness": 0.6,
    "subsurfaceWeight": 0.4,
    "coatIor": 1.5,
    "coatTint": [0.9, 0.95, 1.0],
    "thinFilmThickness": 350,
    "normal": [0, 0, 1]
  }
}
```

The normal overrides use the scene frame. Each numeric value must be finite and
inside its Principled range. An entry whose name matches no glTF material is a
named error.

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
  "settings": { "samples": 256, "bounces": 10, "diffuseBounces": 8, "glossyBounces": 8 }
}
```

The page above lists `1024` in `sampledSizes` because its consumer also samples a
half-size level. Without that entry, the audit samples only the page side.
The page also names the `room` group, so it bakes that group only. Without
`lightGroups`, or with an empty list, it would bake every light, grouped or not.
A page that names groups still bakes each selected light's indirect light; a
`direct-indirect` group also contributes the direct pass. The resolved groups
are recorded in declaration order, not the order the page lists them. See [light
groups and passes](../concepts/light-groups.md).

The `direction` block names the `key` light. Without `lights`, the direction map
would use the page's selected rig; a named list is independent of the page's
light groups. Without `size`, the map's side is half the page side, so this 2048
page gives 1024. `rangeCut` defaults to true. The `--direction` option writes the
map; see [direction maps](../concepts/direction-maps.md).

A page may carry `filter` to choose its texture filtering. The default
`level0_encoded_bilinear` matches the Cycles reference bake's non-tiled image
path and allocates no mip levels. `trilinear` and `anisotropic` build encoded
sRGB-space mip chains from the stored bytes and select levels from UV ray
differentials; `anisotropic` limits the ratio to sixteen to one and samples up
to sixteen taps along the major UV axis. `nearest` samples level zero by
nearest texel. A glTF sampler that asks for nearest overrides its slot; a linear
sampler keeps the page default. The resolved page mode and the largest allocated
mip level appear in the manifest. See [materials](../concepts/materials.md).

A page may carry `chartMarginTexels`, a map from sampled size to the margin
required at that size, in that size's texels. A size the map omits uses the
default of 8. The values are not scaled from the bake page: a declared 7 at 4096
means seven texels at 4096. Keys are page sizes from 1 to 4096, values are finite
and above zero, and a repeated size is a named error. The page refuses an
unknown field, including a misspelled or snake_case name.

The audit checks chart packing at every sampled size. Two triangles that claim
one texel are a fault unless they are one light-map island without positive-area
UV overlap, share a 3D edge, or touch at a single point. A same-mesh pair is also
allowed when the smaller triangle is below one square texel at that size and
their UV interiors do not overlap; the manifest records those shares. A UV-only
weld fails only when its smaller triangle is at or above one square texel. A
positive-area UV overlap and a shared texel between different meshes always
fail.

The optional `pages[].placement` maps the page's GLB frame to the consumer's
world. It is one row-major 4x4 matrix with the translation in the last column and
the bottom row `[0, 0, 0, 1]`, using the column-vector convention as glTF does.
Per-prop transforms in the GLB apply first, then this matrix. It rotates the
direction map only: radiance is UV-based and independent of the frame, so its
bytes do not change. The upper-left 3x3 must be
a rotation times one uniform scale; a shear, a non-uniform scale and a reflection
are refused because they would tilt or flip a unit vector. A positive quarter
turn about +Y is:

```json
{
  "placement": [
    [0, 0, 1, 0],
    [0, 1, 0, 0],
    [-1, 0, 0, 0],
    [0, 0, 0, 1]
  ]
}
```

Omit it, or give the identity, when the GLB frame is already the consumer's
world. A page placement is validated before the device is opened.

## Limits

- A page side is from 1 to 4096 texels, and so is every `sampledSizes` entry.
- A `chartMarginTexels` key is from 1 to 4096, and its value is finite and above
  0. A repeated size is a named error.
- The light-map UV set is 0 or 1.
- A spot needs `target`, `spotSizeDeg` and `spotBlend`; its size is above 0 and
  at most 180 degrees, and its blend lies from 0 to 1.
- An area light needs an `area`, with both sides at least 1e-12 m after `scene.unitScale`. Its `widthDirection`,
  when present, is finite, has a length and does not run along `direction`. No
  other kind of light takes one.
- A light's colour components are at least 0, and its position, target and
  direction are finite. `range`, when present, is above 0.
- A direction light name must exist in `lights`, and a direction must not name
  one light twice. `direction.size`, when present, is from 1 to 4096;
  `direction.weighting` is `luminance` today.
- A placement's sixteen values must be finite, its bottom row `[0, 0, 0, 1]`,
  and its upper-left 3x3 a rotation times one uniform scale. A zero scale, a
  non-uniform scale, a shear and a reflection are named errors.
- Every `lightGroups` name must be declared in `groups`, and a page must not
  name one group twice.
- A light that names a group must not also name a different `mode`. The group's
  mode decides. A light outside every group uses its own mode, defaulting to
  `indirect`.
- A page needs a light or an emissive surface. A page that selects no light bakes
  when a surface of its scene emits light and `diffuseBounces` is above 0;
  otherwise it stops the bake with a named error.
- Each page needs its own name: a repeated page name is a named error.
- Names must not be empty or whitespace: page names, targets, blockers,
  no-shadow-cast names, page group names, group names, light names, light group
  references and direction light names.
- `settings.samples` is above 0, `diffuseBounces` is at most `bounces`, and `glossyBounces` is at most `bounces`.
- A page must be square; the footprint ring converts one UV distance with one page side.
- `footprintRingTexels` is at most 4096, `footprintLoadedSize` is from 1 to 4096, and `footprintEpsilon` and `footprintTargetEpsilon` are finite and from 0 to 1.
- `scene`, each page, each material override and `settings` refuse an unknown
  field, including a misspelled or snake_case name. The error names the field and
  the nearest known one.
- The top level, a light, a group and `direction` may hold fields that this page
  does not list. The bake does not read them. Each one gives an `unknown_field`
  [warning](../cli.md#warnings) that names the nearest known field. A top-level
  `$schema` gives none.
