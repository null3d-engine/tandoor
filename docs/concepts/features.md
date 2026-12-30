---
id: concepts/features
title: Light-map baking features
summary: "The complete feature reference for tandoor light-map baking: inputs, lights, materials, transport, atlas audit, outputs and tooling."
---

# Light-map baking features

tandoor bakes the light that falls on a glTF scene's surfaces and writes linear
OpenEXR maps plus a JSON manifest. It is the replacement for Blender's Cycles
light-map bake: the closures, light sampling, bounce depth and energy model
follow Cycles 5.3, while the output stays engine-agnostic. This page is the
complete catalogue of what the baker offers. Each section states what a feature
does, its settings and its limits, gives a short cost note where cost matters,
and links to the detailed page. For the parity gate result and its limits, see
[Parity with Cycles](parity.md).

## What you get at a glance

| Area | What tandoor bakes | Detail |
| --- | --- | --- |
| Inputs | A glTF or GLB scene and a versioned JSON bake description; optional source hashes | [Bake description](../reference/bake-description.md) |
| Pages | One or more square atlas pages up to 4096 x 4096, each with its own targets, blockers, UV set, filter, light groups, margins and placement | [Pages](#pages), [Bake description](../reference/bake-description.md) |
| Lights | Point, spot, sun and area lights; bake-only groups; shadowless lights; neutral, emitter-radius and area sampling | [Lighting](#lighting), [Light groups](light-groups.md) |
| Materials | The full Cycles 5.3 Principled closure stack, glTF extensions, description overrides, alpha transport and eight-bit textures | [Materials and alpha](materials.md) |
| Textures | Base colour, metallic-roughness, emissive and extension maps; transforms, wrap modes, four filter modes and footprint-aware mip selection | [Materials and alpha](materials.md#textures) |
| Transport | Cycles-equivalent light tree, multiple importance sampling, direct and indirect passes, specular continuation, indirect clamp and deterministic sampling | [Transport and sampling](#transport-and-sampling) |
| Atlas audit | Rasterisation, overlap and margin checks, UV-set misuse, target coverage, non-finite radiance and the padding-ring footprint rule | [Audit](#audit) |
| Outputs | 32-bit float linear radiance EXR, optional direction EXR, manifest JSON; no per-group EXR and no encoded engine file | [Light maps](light-maps.md), [Manifest](../reference/manifest.md) |
| Direction map | One unit vector per covered texel toward the aggregate light, with luminance weights, range cut, visibility and optional placement | [Direction maps](direction-maps.md) |
| Diagnostics | Chart mask, per-texel raster record, footprint distance histogram, row-band tracing and parity comparison | [Command line](../cli.md) |
| Determinism | Same inputs, seed and GPU give the same EXR bit for bit | [Manifest](../reference/manifest.md) |
| Speed | One run per lighting state, not one bake per light; 33.7 times faster than Blender on the earlier public demo scene on 12 December 2026; the current scene is not timed yet | [Performance](../reference/performance.md) |

## Smallest example

The input is a glTF scene and a bake description. This description bakes one
256 x 256 page for the target node `floor` with one point light:

```json
{
  "schemaVersion": 0,
  "scene": { "file": "room.glb" },
  "pages": [
    {
      "name": "room",
      "width": 256,
      "height": 256,
      "uvSet": 0,
      "targets": ["floor"]
    }
  ],
  "lights": [
    {
      "name": "key",
      "kind": "point",
      "mode": "direct-indirect",
      "position": [0.0, 2.0, 0.0],
      "watts": 100.0
    }
  ]
}
```

The node `floor` must carry light-map coordinates in `TEXCOORD_0` because
`uvSet` is 0. Run:

```sh
tandoor validate room.bake.json
tandoor bake room.glb room.bake.json --out out/room
```

The bake writes `out/room/room.exr` and `out/room/room.manifest.json`. The
`direct-indirect` light reaches the primary surface and the bounces; omit
`mode` or set it to `indirect` to keep only its indirect contribution.

## Inputs and scene binding

### The input pair

A bake reads two files:

- a glTF or GLB scene whose target nodes carry light-map texture coordinates
  in the coordinate set the page names (`uvSet`, default 1, so `TEXCOORD_1` by
  default);
- a JSON bake description carrying what glTF cannot: which nodes take light,
  which only block it, the lights, the light groups, the direction request, the
  material overrides, the settings and optional source hashes.

The scene argument on the command line must resolve to the file named by the
description's `scene.file`, relative to the description. A different scene file
is a named error.

### Bake description and validation

The description is schema version 0. `tandoor validate <bake>` checks it against
the scene it names and prints the page, light and group counts; it opens no GPU.
`--description-only` does not read the scene. See [Command
line](../cli.md#validate-bake).

Validation rejects:

- a `schemaVersion` other than `0`;
- an empty scene file or a non-positive or non-finite `scene.unitScale`;
- no pages;
- duplicate or blank page names, light names or group names;
- a page that is not square, is larger than 4096 x 4096, has a zero side, has
  no targets, has blank names, has a `uvSet` outside 0 and 1, or names an
  unknown group;
- a sampled size or chart-margin key outside 1 to 4096, or a non-positive or
  non-finite margin;
- an invalid placement matrix (see [Page placement](#page-placement));
- a light with invalid power, radius, colour, position, target, direction,
  spot cone, blend, range or area, a required field that its kind needs, a
  missing spot field or a missing area;
- a `widthDirection` without a length, along the light's `direction`, or on a
  light that is not an area light;
- a light that names an undeclared group, or names a mode different from its
  group's mode;
- a direction set with an undeclared or repeated light, an unknown weighting,
  or a size outside 1 to 4096;
- a material override with an unknown field or out-of-range value;
- a sample count of zero, `diffuseBounces` or `glossyBounces` above `bounces`,
  an invalid clamp, gain or footprint setting;
- a sample and diffuse-bounce combination whose footprint counter would
  overflow one 32-bit word (`samples * (diffuseBounces + 1) * 17` above
  `u32::MAX`).

The scene, the pages, the material overrides and the settings refuse unknown
members, including misspelled or snake_case names. An unknown member elsewhere is
a warning, on standard error, in the JSON output and in the manifest. Both name
the nearest known member. A misspelled setting is never a silent default.

### Source hashes

The optional top-level `sources` map holds arbitrary name-to-hash strings. The
bake copies these into the manifest's `inputs` beside its own SHA-256 hashes of
the scene file and the bake description. It records the hashes; it does not
check the `sources` entries against files on disk.

### Pages

A description holds one or more pages. Each page is one atlas output.

| Field | Required | Default | Meaning |
| --- | --- | --- | --- |
| `name` | yes | | Page name; non-blank. Also names the radiance file in a folder output. |
| `width`, `height` | yes | | Page side in texels; must be equal, square, and from 1 to 4096. |
| `uvSet` | no | `1` | Texture coordinate set holding the light-map coordinates; 0 or 1. |
| `sampledSizes` | no | `[]` | Extra page sides that a consumer also samples, such as a half-size direction level. Each is from 1 to 4096. |
| `targets` | yes | | glTF node names that take light; at least one. Every listed name must exist in the scene and carry the page's light-map UV set. |
| `blockers` | no | `[]` | Node names that block or bounce light without taking a light map. They need no light-map coordinates. |
| `noShadowCast` | no | `[]` | Node names whose meshes are invisible to shadow rays but still visible to bounce and gather rays. |
| `lightGroups` | no | `[]` | Light groups this page bakes. Omit or leave empty to bake every light, grouped or not. |
| `chartMarginTexels` | no | `{}` | Map from sampled page size to the margin required at that size, in that size's texels. An omitted size uses 8. Keys are 1 to 4096; values are finite and above zero; a repeated size is a parse error. |
| `filter` | no | `level0_encoded_bilinear` | Page texture filter: `level0_encoded_bilinear`, `trilinear`, `anisotropic` or `nearest`. A glTF nearest sampler overrides a slot to nearest. |
| `placement` | no | identity | Row-major 4x4 matrix mapping the page's GLB frame to the consumer's world. Applies to the direction map only. |

A node listed as both a target and a blocker takes light and blocks light.
Targets on one node separated into glTF primitives become separate meshes whose
names are the node name and `node-1`, `node-2` and so on.

The light rig comes only from the description's `lights` list. glTF punctual
lights are not read. This includes lights that exist only in the bake: a group
or light marked `direct-indirect` contributes direct light on the primary
surface, and `indirect` lights contribute through bounces only.

### Page placement

A page may carry an optional `placement`: one row-major 4x4 matrix that maps
the page's GLB frame to the consumer's world. It uses the column-vector
convention with the translation in the last column and bottom row
`[0, 0, 0, 1]`. It applies after every per-prop transform in the GLB.

The upper-left 3x3 must be a rotation times one uniform scale. A shear, a
non-uniform scale, a zero scale, an overflowing scale and a reflection are
named errors, and all sixteen values must be finite. Validation rejects the
matrix before a device is opened.

The matrix rotates the direction map only. Radiance is UV-based and
independent of the frame, so the radiance EXR is byte-identical with or
without a placement. The bake applies the normalised rotation. When it writes
a direction map, the manifest's `direction.placement` records the raw matrix;
a page without a direction map has no placement field in the manifest. A
consumer that applies the raw matrix itself must normalise the resulting
direction, because the matrix may carry one uniform scale. Translation never
moves a direction, and a uniform scale cancels in the renormalisation.

### Scene binding and units

The loader flattens the node hierarchy into world-space triangles, keeps each
primitive's material, transforms vertex normals by the inverse transpose and
computes vertex normals when the glTF supplies none. Missing normals use the
area-weighted vertex averages.

`scene.unitScale` is the number of metres in one scene unit. It scales the
scene's positions and the light positions, targets, radii, ranges and area
sizes. Light power is physical and is not scaled; spot angles stay in degrees.

A target mesh must carry the page's light-map coordinate set. Any mesh with a
sampled material texture must carry `TEXCOORD_0`. The scene loader refuses a
material texture that reads the page's light-map set, and refuses a sampled
texture that reads any set other than 0. A `KHR_texture_transform` `texCoord`
override is honoured in both checks. Non-core texture slots are named by their
extension and slot in the error.

### Material overrides

The top-level `materials` object overrides Principled inputs for glTF materials,
keyed by glTF material name. Omitted fields keep the glTF values. An unknown
material name is an error, and each range is checked at validation.

| Group | Fields |
| --- | --- |
| Base and specular | `baseColor`, `baseColorAlpha`, `metallic`, `roughness`, `ior`, `specularFactor`, `specularTint` |
| Emission | `emissive`, `emissionStrength` |
| Surface | `diffuseRoughness`, `anisotropic`, `anisotropicRotation`, `thinFilmThickness`, `thinFilmIor`, `normal`, `coatNormal` |
| Transmission | `transmissionWeight`, `transmissionDispersionScale`, `transmissionDispersionAbbeNumber`, `thinWall` |
| Subsurface | `subsurfaceWeight`, `subsurfaceRadius`, `subsurfaceScale`, `subsurfaceAnisotropy`, `subsurfaceIor`, `subsurfaceMethod` |
| Coat and sheen | `coatWeight`, `coatRoughness`, `coatIor`, `coatTint`, `sheenWeight`, `sheenRoughness`, `sheenTint` |

`subsurfaceMethod` is one of `randomWalk`, `burley`, `randomWalkLegacy` or
`randomWalkSkin`. `anisotropicRotation` is in turns. `normal` and `coatNormal`
are constant shading normals in the scene frame; they are not texture maps. The
full validation ranges are in the [bake description
reference](../reference/bake-description.md#materials) and the [JSON
schema](https://github.com/null3d-engine/tandoor/blob/main/schemas/bake-description.schema.json).

Cost: validation reads only the JSON description and opens no GPU. A bake
decodes every referenced image to eight-bit RGBA, flattens the scene into
triangles and, for hardware ray queries, builds one bottom-level acceleration
structure per mesh and one top-level structure. Both GPU paths also build the
deterministic software hierarchy for tie and edge fallback.

## Lighting

### Light kinds

The description's `lights` array carries every light. A light can be marked
`direct-indirect` (the bake keeps its direct and indirect light) or `indirect`
(the engine draws the light live and the bake keeps only its indirect light).

| Kind | Required emission fields | Optional fields | How it emits |
| --- | --- | --- | --- |
| `point` | `position`, `watts` | `radius`, `color`, `castShadows`, `group`, `mode`, `range` | A fixed point when `radius` is zero; a sphere of the given radius when positive. |
| `spot` | `position`, `target`, `spotSizeDeg`, `spotBlend`, `watts` | `radius`, `color`, `castShadows`, `group`, `mode`, `range` | A point or sphere emitter inside a cone aimed from `position` at `target`. |
| `sun` | `direction`, `watts` | `color`, `castShadows`, `group`, `mode`, `radius`, `range` | A delta directional light traveling along `direction`. It has no angular size. |
| `area` | `position`, `area`, `watts` | `direction`, `widthDirection`, `color`, `castShadows`, `group`, `mode`, `range` | A one-sided rectangle with width and height `area`, emitting along `direction` (the emitting normal), with its width along `widthDirection`. |

Common fields:

| Field | Default | Meaning |
| --- | --- | --- |
| `name` | required | Unique non-blank light name. |
| `group` | none | Light group that owns the light. Must be declared if present. |
| `mode` | group's mode, else `indirect` | Light's pass mode. A light in a group must not name a different mode. |
| `color` | `[1, 1, 1]` | Linear RGB colour; each channel finite and non-negative. |
| `watts` | required | Radiant power as Blender stores it in `light.energy`; non-negative. For a sun this is the sun strength, matching Blender's Sun energy. |
| `radius` | `0` | Emitting sphere radius in metres for point and spot lights. Zero is a point-size emitter. |
| `spotSizeDeg` | required for spot | Full outer cone angle in degrees, above 0 and at most 180. |
| `spotBlend` | required for spot | Blend from 0 (hard edge) to 1 (soft edge). The inner half-angle is the outer half-angle times one minus the blend. |
| `range` | none | Range cut-off in metres, above zero. Radiance tracing ignores it, as Cycles does; the direction pass applies it when `rangeCut` is true. |
| `castShadows` | `true` | False removes shadow rays for this light; the light contributes in full. |
| `area` | required for area | Width and height in scene units, each at least 1e-12 m after `scene.unitScale`. |
| `position` | required for point, spot, area | World position in scene units. |
| `target` | required for spot | World aim point in scene units. |
| `direction` | required for sun | Sun travel direction in the scene frame. For an area light it is the emitting normal and defaults to down (`[0, -1, 0]`). |
| `widthDirection` | no roll | Direction of an area light's width side in the scene frame. Only its part in the lamp's plane counts. Without it the width is horizontal, and along x for a lamp that points straight up or down, as for a Blender lamp without roll. For a lamp from Blender it is the lamp's own x axis. |

A zero-power light contributes nothing and is skipped by the light trees. The
`settings.gain` multiplier scales every light's power for radiance; the
direction pass uses the declared power without gain.

### Shadows and shadowless surfaces

A light with `castShadows: true` casts one shadow ray for each emitter sample.
The shadow ray starts with the Cycles shadow-ray offset, skips its source
triangle, and marches through partial-alpha surfaces as described under [Shadow
rays and transparent stacks](#shadow-rays-and-transparent-stacks). A light with
`castShadows: false` casts no ray and contributes in full.

A mesh named in a page's `noShadowCast` list is excluded from all shadow rays
through an instance mask on the top-level acceleration structure. It still
blocks and bounces gather rays and still takes its own light map. Blockers not
in that list cast shadows.

### Light groups and passes

Each group in `groups` has a `name` and a `mode`: `indirect` or
`direct-indirect`. A page's `lightGroups` list filters the rig:

- omit `lightGroups` or give an empty list to bake every light, grouped or not;
- when the page names groups, only lights whose group is named join the page;
  every named group must be declared and must not be listed twice;
- ungrouped lights are outside every group, so a named page leaves them out;
  the bake warns and the manifest records them in `excludedUngrouped`;
- a page that selects no light bakes from its emissive surfaces alone, and
  stops the bake with a named error when no emission reaches it;
- resolved groups follow declaration order, not the order the page lists them.

The selected rig drives two passes. The direct pass at the primary surface
samples only the `direct-indirect` lights with positive power. The bounces use
every selected light, including the `indirect` ones. A scene can therefore
split a page's work into A/B passes by selecting different groups on different
pages. See [Light groups and passes](light-groups.md).

### Caustics and specular transport

The default bake matches the reference quantity: Blender's `DIFFUSE` pass with
the `INDIRECT` filter and caustics on. The default carries one specular
reflection of each light at every indirect hit and no specular continuation
(`glossyBounces: 0`). `specularTransport: false` removes the specular layers
and their continuation, tracing diffuse transport only as a caustics-off
diagnostic. `specularTransport: true` with an explicit `glossyBounces` above
zero is the full-look bake. A full-look map measures more than a
diffuse-indirect reference, so the two are not compared as parity. D-0011
records the reference quantity and [Parity with Cycles](parity.md) states the
gate result and its limits.

Cost: each emitter sample casts a shadow ray, and a shadow ray through a
transparent stack takes one segment per crossing, up to the 16-crossing cap.
Light-tree selection adds per-sample work, and a path checks finite emitters
for forward hits on each segment. Raising `samples`, `bounces`,
`diffuseBounces` or `glossyBounces` increases trace work; the indirect clamp
limits a contribution's magnitude, not the work spent tracing it.

## Materials and closures

### Principled closure stack

Every hit evaluates the Cycles 5.3.0 Principled BSDF stack. The closure, layer
order, weights and lookup tables match Cycles' `kernel/svm/closure.h` and
`kernel/closure/bsdf_*.h`; the CPU model and GPU shader read the same Cycles
tables from one shared buffer (D-0020). See [Materials and
alpha](materials.md#closure-stack) for the layer detail.

| Order | Layer | Behaviour |
| --- | --- | --- |
| 1 | Transparent | Alpha below one adds a transparent closure with weight `1 - alpha` and scales the surface weight by alpha. |
| 2 | Sheen | Sheen tint and weight form a Linearly Transformed Cosines lobe; its albedo attenuates lower layers; a non-zero coat weight also tilts the sheen normal toward the coat normal. |
| 3 | Coat | Dielectric GGX lobe on the coat normal; its Beer-Lambert tint at the view angle attenuates lower layers; `coatIor` sets the film IOR. |
| 4 | Emission | Emission colour times emission strength, attenuated by alpha, sheen and coat. It is added when a bounce path hits the surface, not at the primary surface. |
| 5 | Metal | F82-Tint conductor GGX lobe with weight equal to metalness; base colour clamped to one is F0 and `specularTint` is the F82 target. A thin film replaces that curve with the Airy summation over the metal. |
| 6 | Transmission | Thin-wall front/back Fresnel slab with absorption and internal reflection, or closed GGX glass with reflection and refraction, back-face IOR inversion, thin-film Fresnel and RGB dispersion. |
| 7 | Dielectric specular | GGX dielectric lobe using the exact unpolarised Fresnel remapped through Generalized Schlick between F0 and F90, with the tinted F0 clamped to one; a thin-film stack replaces the F0 curve with the Airy summation. |
| 8 | Subsurface | Thin-wall diffuse/translucent split, or closed BSSRDF: random-walk, Burley, legacy random-walk or skin radius adjustments; random-walk paths refract in, scatter and exit at the mesh boundary. |
| 9 | Diffuse | Remaining weight times base colour: Lambertian when diffuse roughness is near zero, else improved Oren-Nayar with multiple-scatter energy compensation. |

Roughness sets the GGX microfacet width `alpha = roughness^2`. Anisotropy
divides and multiplies the two axes and rotates the tangent by the stored
turns. Dielectric and metal lobes use height-correlated Smith
masking-shadowing. Energy compensation scales each microfacet lobe by the
Cycles directional reflectance table and its multiple-scatter average. The
glTF `specularFactor` maps to Blender's Specular IOR Level as
`0.5 * specularFactor`; zero removes the dielectric lobe, and a different level
scales F0 and derives the effective IOR while the grazing limit stays one.

At an indirect hit, next-event lighting evaluates every active lobe with its
own normal, then the path selects one layer by its Cycles sample weight. A
diffuse or translucent continuation samples a cosine hemisphere, sheen samples
its LTC distribution, microfacet lobes sample the visible GGX normal for
reflection or refraction, and thin transmission mirrors the incident direction
before sampling. When `specularTransport` is off, sheen, coat, metal,
transmission and dielectric layers add no lobes, and sheen, coat and
dielectric apply no layer attenuation. Metalness and transmission weight still
remove their shares from the remaining weight, and subsurface still runs; a
bounce surface then keeps diffuse albedo times one minus metalness, one minus
transmission weight and one minus subsurface weight.

### glTF extensions

The scene loader reads these glTF material extensions into the Principled
inputs. Factors and texture slots follow the Blender 5.3 glTF importer mapping.

| Extension | Inputs read |
| --- | --- |
| `KHR_materials_specular` | `specularFactor`, `specularColorFactor`, `specularTexture` (alpha), `specularColorTexture` (sRGB). |
| `KHR_materials_ior` | `ior`, default 1.5. |
| `KHR_materials_clearcoat` | `clearcoatFactor`, `clearcoatRoughnessFactor`, `clearcoatTexture` (red), `clearcoatRoughnessTexture` (green). |
| `KHR_materials_sheen` | `sheenColorFactor`, `sheenRoughnessFactor`; weight is one when the extension is present; `sheenColorTexture` (sRGB), `sheenRoughnessTexture` (alpha). |
| `KHR_materials_transmission` | `transmissionFactor`, `transmissionTexture` (red). |
| `KHR_materials_dispersion` | `dispersion` clamped to 0 to 1; Abbe number defaults to 20. Closed glass only. |
| `KHR_materials_anisotropy` | `anisotropyStrength`, `anisotropyRotation` (radians converted to turns). |
| `KHR_materials_iridescence` | Scalar factor, thickness and IOR feed the thin-film stack when the factor is above `1e-5`. The thickness/iridescence texture slots are not read. |
| `KHR_materials_emissive_strength` | `emissiveStrength`, multiplying the emissive factor and image. |
| Core metallic-roughness | `baseColorFactor` and `baseColorTexture`, `metallicFactor`, `roughnessFactor`, `metallicRoughnessTexture`, `emissiveFactor`, `emissiveTexture`, `alphaMode` and `alphaCutoff`. |

`KHR_texture_transform` is honoured on every sampled texture slot, including
extension slots: offset, rotation, scale and a `texCoord` override. The glTF
normal, occlusion and clearcoat normal texture slots are not read for shading.
`KHR_materials_volume` is not read.

### Texture maps read

Every sampled map is decoded to straight eight-bit RGBA before sampling. Colour
maps decode from sRGB to linear light after filtering; data maps stay linear.

| Slot | Encoding and channels | Use |
| --- | --- | --- |
| `baseColorTexture` | sRGB RGB; alpha linear | Base colour multiplicatively scaled by `baseColorFactor`; alpha is coverage. |
| `metallicRoughnessTexture` | Linear | Green is roughness; blue is metalness; each multiplies its factor. |
| `emissiveTexture` | sRGB RGB | Multiplies `emissiveFactor`; emission strength scales the result. |
| `KHR_materials_specular.specularTexture` | Linear | Alpha multiplies `specularFactor`. |
| `KHR_materials_specular.specularColorTexture` | sRGB RGB | Multiplies `specularColorFactor`. |
| `KHR_materials_transmission.transmissionTexture` | Linear | Red multiplies `transmissionFactor`. |
| `KHR_materials_clearcoat.clearcoatTexture` | Linear | Red multiplies the clearcoat weight. |
| `KHR_materials_clearcoat.clearcoatRoughnessTexture` | Linear | Green multiplies clearcoat roughness. |
| `KHR_materials_sheen.sheenColorTexture` | sRGB RGB | Multiplies the sheen colour factor. |
| `KHR_materials_sheen.sheenRoughnessTexture` | Linear | Alpha multiplies sheen roughness. |

Sampled images read texture coordinate set 0. A texture that reads the page's
light-map set is refused, because the light map and the material cannot share
one set of coordinates. Extension colour maps follow the base-colour rule: sRGB
taps, one decode after blending, and a linear alpha channel. Extension data
maps are linear and multiply their scalar factors.

### Alpha and coverage

A material's alpha is its base-colour factor alpha times its image alpha, then
reduced by its glTF alpha mode:

- `OPAQUE` ignores alpha; the surface is fully present.
- `MASK` compares alpha with `alphaCutoff` (default 0.5); the surface is present
  where alpha reaches the cutoff and absent below it.
- `BLEND` keeps alpha as a coverage weight.

The transport uses that weight:

- the target's own alpha does not change the light that its texel stores, at any
  value and on both sides of a mask's cutoff; `premultiplyAlpha` true multiplies
  that light by the alpha instead;
- an indirect ray takes the surface with probability alpha and passes through
  with probability one minus alpha, with no inverse weight, so the estimator is
  unbiased;
- a shadow ray marches through transparent hits, multiplying transmission by
  one minus alpha at each hit and stopping at the first opaque hit.

A texel whose primary surface is a full metal stores zero because the diffuse
closure does not exist there. A partial metal stores the same incident light as
a dielectric; the consumer applies diffuse colour and metalness at run time.
glTF's `metallicFactor` defaults to one, so a material that omits it is a full
metal; the bake warns for each target whose material is a full metal with no
metallic-roughness image.

### Transforms and wrap modes

The glTF sampler wrap modes apply on both axes: repeat, mirrored repeat and
clamp to edge. The wrap acts on every filter tap, so a tap across a repeat or
mirror seam reads the opposite edge. A `KHR_texture_transform` offsets, rotates
or scales the coordinates, or overrides the coordinate set.

### Filter modes and mip selection

Each page's `filter` names its default texture filter mode. The default,
`level0_encoded_bilinear`, is the reference-matching mode: level-zero bilinear
in the stored encoding, one decode after blending, and no mip chain allocated.
A glTF sampler whose magnification or minification filter asks for nearest
overrides its slot to nearest; a linear sampler leaves the page default alone.
The manifest records the page filter and the largest allocated mip level.

| Mode | What it does | Cost |
| --- | --- | --- |
| `level0_encoded_bilinear` | Level-zero bilinear in stored bytes. Base colour blends encoded taps and decodes once. | No mip chain. |
| `trilinear` | Encoded-space mip chain sampled trilingually; the longer UV-derivative axis selects the level. | Allocates an encoded mip chain per image. |
| `anisotropic` | Trilinear at the shorter-axis level with up to sixteen taps along the major UV axis and a hard 16:1 anisotropy ratio clamp. | Allocates a mip chain and takes up to sixteen taps per sample. |
| `nearest` | Level-zero point sampling. | No mip chain. |

Mip chains are built from the stored bytes, not decoded linear light. Each
level is the two-by-two box average of the previous level; odd dimensions
repeat the edge texel, and the sum rounds half up to eight bits. Base-colour
mips therefore average sRGB bytes and decode the blended result once. The chain
runs from the full image to one texel. An image above the texture ladder's top
of 16384 texels a side is a named error; buckets round their side up to a power
of two when they hold a mip chain.

Mip levels are selected from UV derivatives. At the primary surface the
derivative comes from one page texel's footprint mapped through the triangle's
light-map and material UV sets, including UV transforms. Every secondary ray
carries a compact footprint and direction spread: the footprint transfers
through the ray length, the hit triangle's tangent frame turns it into UV
derivatives, and a rough bounce widens the direction spread from the closure
roughness. Shadow rays carry zero derivatives and read level zero.

### Eight-bit texture store

Every material image is decoded to eight-bit RGBA before sampling. A 16-bit
sample converts by `value / 257` with rounding; a floating-point sample is
clamped to the unit interval and scaled by 255 with rounding. A 16-bit or
floating-point source therefore loses precision at the store, and a smooth
gradient can band. There is no higher-precision texture path today. This is a
cost trade-off recorded in [fidelity limits](fidelity-limits.md#eight-bit-texture-store).

Cost: a material that uses any general Principled layer takes the general
closure path; each hit builds its active lobes and evaluates every lobe for
next-event light. `trilinear` and `anisotropic` allocate an encoded mip chain
per image in addition to level zero, and `anisotropic` takes up to sixteen taps
per sample. Random-walk subsurface steps and RGB dispersion add per-path work.
The eight-bit store keeps each level-zero texture texel at four bytes.

## Transport and sampling

### Settings

All settings are optional and live under `settings`. The settings object
refuses unknown fields.

| Setting | Default | Range or rule | Effect |
| --- | --- | --- | --- |
| `samples` | `1024` | integer, above 0 | Sample paths per texel. |
| `bounces` | `10` | integer, 0 or more | Maximum total path depth. With `diffuseBounces` zero the trace is direct only. |
| `diffuseBounces` | `8` | 0 to `bounces` | Maximum diffuse surfaces a path shades. The primary receiver's cosine continuation counts as the first diffuse bounce. |
| `glossyBounces` | `0` | 0 to `bounces` | Maximum specular continuations a path may take. The direct light at each indirect hit still carries one specular reflection. |
| `specularTransport` | `true` | boolean | True carries the specular reflection and layers; false traces diffuse transport only. |
| `premultiplyAlpha` | `false` | boolean | False stores the light that arrives at the target, whatever its own alpha. True stores that light times the alpha. |
| `indirectClamp` | `0` | finite, 0 or more | Zero leaves the light unclamped. A value above zero limits each indirect contribution to three times that value and makes the map darker. |
| `seed` | `0` | integer, 0 or more | Sampling seed. |
| `gain` | `1.0` | finite, 0 or more | Multiplies every light's power for radiance. |
| `denoise` | `false` | boolean | Accepted but no denoiser runs; see [Denoise](#denoise). |
| `maxOutsideChartShare` | `0.01` | 0 to 1 | Diagnostic flat outside-chart threshold; no longer decides a bake. |
| `footprintRingTexels` | `8` | integer, 0 to 4096 | Loader's padding ring in texels at the loaded map side. |
| `footprintLoadedSize` | `2048` | integer, 1 to 4096 | Loaded map side at which the ring is measured. |
| `footprintEpsilon` | `2e-6` | 0 to 1 | Share of the page's checked hits allowed beyond the ring. |
| `footprintTargetEpsilon` | `1e-3` | 0 to 1 | Share of one target's checked hits allowed beyond the ring once it passes the hit floor. |

The indirect clamp scales a contribution's RGB as a whole so the sum of its
channel magnitudes stays at or below the limit, keeping its hue. The limit is
three times the setting, the conversion that Blender applies to its own scene
value. From the second leg of a path on, next-event light, forward emitter hits
and emission are clamped as separate contributions. The primary direct pass is
not clamped, and neither is emission that the texel sees directly on the first
leg.

The contribution that tandoor limits is incident light over pi, without the
receiving surface's colour, so the light stored on a surface does not depend on
that surface's colour. Cycles includes the colour in the value it limits. The
same value above zero therefore cuts more light here than in Blender, most on
dark surfaces. D-0023 records the measurements and the default.

### Direct pass

The direct pass computes the light at the primary surface. It samples a light
tree of the selected `direct-indirect` lights with positive power using the
page's texel samples, casts a shadow ray at each emitter sample and averages
the accepted samples. The stored direct value is the incident light divided by
pi, multiplied by zero when the primary surface is a full metal and by the
surface alpha when `premultiplyAlpha` is true. A light marked `indirect` does not contribute to this pass; it
reaches the map through the bounces.

### Indirect pass

The indirect pass starts one cosine-weighted path per sample from the primary
surface, excluding the primary surface's own BSDF so the map still holds
incident light. At each secondary hit it:

1. evaluates next-event light from the tree of all selected lights, with
   multiple importance sampling against the surface's direction density for
   finite emitters;
2. adds the surface's emission, if any;
3. chooses the next lobe by its Cycles sample weight and traces the
   continuation.

A diffuse or translucent lobe continues with cosine sampling, sheen with its
LTC distribution, microfacet lobes with visible-normal GGX sampling for
reflection or refraction, and thin transmission with a mirrored direction.
`diffuseBounces` and `glossyBounces` cap the two kinds of continuation within
the total `bounces` loop. After the last surface bounce, one extra pass along
the continuation ray looks only for light that the ray meets, and adds no
surface bounce. A path that hits no surface ends.

### Light tree and multiple importance sampling

Light selection uses a Cycles-equivalent light tree: the 12-bucket
surface-area-orientation split heuristic, a leaf limit of eight emitters, and
runtime importance and traversal matching Cycles' `kernel/light/tree.h`. The
selection density a sample divides by matches the density that produced it.
There is one tree over the selected lights for bounces and a second over the
positive-power `direct-indirect` lights for the primary direct pass.

Finite emitters, meaning sphere lights with positive radius and area lights,
take part in multiple importance sampling. A next-event sample is weighted by
the power heuristic against the BSDF density, and a gather ray that hits a
finite emitter forward adds its emitted radiance weighted by the power
heuristic against the emitter's solid-angle density. An emitter does not block
the ray, as it does not block a shadow ray: the path goes on to what lies
behind, and every finite emitter on the ray adds its light. Delta emitters (point and
spot lights with zero radius, and suns) are not intersected forward and carry
weight one.

### Shadow rays and transparent stacks

A shadow ray starts with the Cycles smooth-surface and ray-offset origin,
skips its own source triangle when the light is in front of the geometric
face, and re-aims toward the emitter after crossing a transparent surface for
point and spot lights. A sun keeps its direction.

The shadow march composes transmission through transparent surfaces:

- at each transparent hit it multiplies transmission by the share of light the
  surface passes straight on, and continues. That is one minus alpha, plus the
  transparent weight of the closure on a smooth `thinWall` surface;
- it stops at the first opaque hit;
- it crosses at most 16 transparent surfaces; the 17th transparent hit blocks
  the light;
- if accumulated transmission falls to `1e-4` or below, it treats the path as
  blocked.

A shadow ray in the hardware path starts at zero distance and ignores a hit at
exactly zero distance, matching the ray-query result for a coincident sheet at
the origin. Any positive distance blocks, however small. The deterministic
software traversal applies the same rule.

### Deterministic hit resolution

The same inputs, seed and GPU produce the same EXR bit for bit. Sampling is
deterministic, a texel's samples are never split across threads, and hit ties
are resolved independently of how the acceleration structure was built:

- **Duplicate**. A triangle that repeats an earlier triangle's three vertices
  exactly is collapsed from the hardware structure; the first in scene order
  is kept, and the software hierarchy ignores the later copies through the
  `DUPLICATE` flag.
- **Ambiguous**. The build marks triangles that can tie at one distance: a
  corner shared by different meshes, overlapping coplanar areas, crossing or
  touching surfaces, T-junctions and a corner on another surface. A ray that
  commits such a triangle, lands near an edge or fails the watertight
  recomputation takes the deterministic hierarchy.
- **Coplanar overlap**. Coincident coplanar overlapping sheets carry the
  `COPLANAR` flag so a shadow ray leaving one of them uses the deterministic
  hierarchy rather than relying on the structure build's exact-zero rule.

The hardware path compares every candidate in a tie window around the
committed hit using a watertight triangle test, then keeps the nearest
distance and, on an exact tie, the lowest flat triangle index. The software
traversal walks the deterministic hierarchy and applies the same rule: the
nearest recomputed distance, then the lowest flat triangle index. Both paths are
deterministic across structure builds and select the same triangle, and so the
same material, on an exact tie.

### GPU paths

The hardware path uses wgpu experimental ray queries over one bottom-level
acceleration structure per mesh and one top-level structure. It checks the
adapter feature before opening a device; an adapter without ray queries gives
a named error rather than a silent fallback. The `--software` option selects
the software hierarchy for every ray and needs no ray-query feature; any GPU
with Vulkan, DirectX 12 or Metal runs it. The hardware path still builds the
software hierarchy so tied, edge and fallback rays share one deterministic
rule. Exact duplicate triangles are collapsed before the structures are built.

On the hardware path a ray query that hits an ambiguous triangle, fails the
watertight test or lands near an edge falls back to the software hierarchy for
that ray. The two paths share one shader source for shading, light sampling,
textures and masks.

### Denoise

`settings.denoise` is accepted so a description can carry the field, but no
denoiser runs. The bake ignores the value, the manifest always records
`"denoise": false`, and the manifest carries the warning "Phase 0: no denoiser;
the back-facing count is not measured". The Phase 2 evaluation chose to keep
the 1024-sample raw page as the default and parity path rather than ship a
denoiser ([D-0021](../decisions/0021-denoise-direction.md)). Parity comparisons
are measured without a denoiser by design (D-0011).

Cost: trace work grows with valid texels, samples, path depth, shadow rays and
emitter samples. When a sample count exceeds one batch, samples are dispatched
in batches with a fixed addition order; a larger sample count adds batches
rather than one larger dispatch.

## Pages, atlas and audit

### Rasterisation

Each page rasterises its target triangles into a chart mask and a shading
list:

- a texel is chart when its centre lies inside a target triangle's light-map
  UV triangle; a centre on a shared edge is claimed by the first triangle and
  the pair is recorded for audit;
- every target triangle's centroid is also chart, so a surface smaller than
  one texel keeps its centroid texel;
- a chart edge texel whose centre falls outside may still be shaded through a
  sub-sample fallback; that fallback does not make the texel chart, so the
  chart mask, valid-texel count and density use the centre/centroid rule;
- a target triangle collapsed in world space owns no chart identity for the
  overlap and margin audit, but its UV triangle still covers chart texels so
  the atlas holds no holes inside a chart;
- a triangle whose light-map winding is reversed increments
  `mirroredTriangles`; a triangle with no UV or world area increments
  `degenerateTriangles`.

A chart is an 8-connected set of chart texels that one node mesh owns. Two node
meshes that touch on the page are therefore two charts with no gutter between
them, and the margin audit reports the pair. The manifest records `pageTexels`, `validTexels`, `mirroredTriangles` and
`degenerateTriangles`; `backFacing` stays 0 until that measurement lands.

### Supported sizes

A page side is from 1 to 4096 texels and must be square, because the footprint
ring converts one UV distance with one page side. The audit samples:

- the shipped size, which defaults to the bake page side and is set by
  `--shipped-size`;
- every page `sampledSizes` entry;
- every caller `--sampled-size` entry;
- the direction side whenever the description has a `direction` block and the
  direction output is enabled. The default output enables it for `bake` and
  `probe`, and `mask` includes it too, even when no direction EXR is written.

Sizes are deduplicated and audited in ascending order. The audit does not add
the bake page side on its own; the bake page side is audited only when the
shipped size equals it or another listed side names it. A coarser or finer
listed size is audited as well.

Cost: each audited size rasterises the page's targets and runs the overlap and
margin checks, so every extra sampled side adds a raster and audit pass. The
page radiance buffer and its readback each hold 16 bytes per page texel, and
the footprint distance map holds 4 bytes per page texel.

### Audit

The input audit runs before tracing. Overlap, margin and sub-texel checks run at
every sampled size; zero-area and target-coverage checks use the bake raster;
UV-set checks run during scene loading. A failure stops the bake, probe or mask
before tracing; a non-finite radiance check runs after tracing on the baked
page and stops a full-page bake. In a diagnostic row-band run the audit counts
are recorded but do not stop the run.

Error detail differs by fault: overlap and margin errors name the sampled size
and the triangles and materials; zero-area errors name the triangle and
material; target-coverage errors name the target; UV-set errors name the
material and texture; a non-finite radiance error names the page, the count and
up to 16 texels.

| Check | Rule | Fault |
| --- | --- | --- |
| Chart overlap | Two triangles claiming one texel at a sampled size. A pair is exempt when the triangles are in one light-map island without positive-area UV overlap, share a 3D edge, or touch at a single UV point. A same-node-mesh pair is also allowed when the smaller triangle is below one square texel at that size and UV interiors do not overlap; those shares are counted in `subTexelShares`. A UV-only weld across non-adjacent 3D positions is allowed only below one square texel. | Positive-area UV overlap, a shared texel between different node meshes, or any pair with no rule in its favour. |
| Chart margin | Two charts of different node meshes closer than the margin for that sampled size. Same-node pairs are not margin pairs. A size omitted from `chartMarginTexels` uses 8 texels. | Pair distance below the margin. |
| Zero area | A visible target triangle with UV area at or below the epsilon and world area above the tolerance. | `zeroAreaTriangles` entry. |
| Target coverage | A target with light-map area but no covered chart texel. | Missing target chart. |
| UV set misuse | A material texture slot that reads the page's light-map set; a sampled slot that reads a set other than 0; a mesh with a sampled texture but no `TEXCOORD_0`; a target with no light-map UV set. | Named scene loader error before rasterisation. A written manifest records `textureUvSetConflicts: 0`. |
| Non-finite radiance | A radiance texel with a non-finite channel after tracing. | Error with the page, count and first listed texels (up to 16). |
| Empty page | A page with no valid texel. | Named empty-page error. |

Overlap and margin checks run at every sampled size, because charts disjoint at
a large side can share a texel or collide at a coarser one. The manifest's
`audit` record holds per-size counts, chart counts, sub-texel shares, margin
conflicts, worst margins and per-model texel density and margin.

### Footprint rule

The footprint rule checks whether secondary indirect hits land where the
consumer can read the light map. A counted hit is a secondary indirect hit on
a target surface with non-zero alpha, at the point the consumer would sample
the page. Blockers, fully clear surfaces, the primary texel and shadow-ray
occluders do not count.

The loader pads every chart by `footprintRingTexels` texels at the
`footprintLoadedSize` map side. The allowed distance is the UV width
`ringTexels / loadedSize`, converted to `ringTexels / loadedSize * pageSide`
bake-page texels, so the same hit passes at 512, 2048 and 4096. With the
defaults, a ring of 8 texels at 2048 is 2 texels at 512, 8 at 2048 and 16 at
4096.

The kernel measures the exact Euclidean distance from the containing page
texel's centre to the nearest chart texel's centre of any island, and records
the hit in one of six bands: under 1, under 2, under 3, under 8, under 16, and
16 or more page texels.

- A page check compares the page's beyond-ring hits with `footprintEpsilon` of
  its checked hits, failing when the share is strictly greater. It runs only
  when at least two targets contribute checked hits and the page's checked
  hits reach the resolution floor `16 / footprintEpsilon`. A zero epsilon is
  exact: it allows no beyond hit and needs no floor. Otherwise `pageCheck`
  records `singleTarget` or `belowResolutionFloor` and the target checks decide.
- A target check compares its own beyond-ring hits with
  `footprintTargetEpsilon` of its own checked hits. A target with fewer than
  16 checked hits cannot fail.
- A page or target that fails stops a full-page bake with a named error. A
  page-level residual can concentrate on one small target, which is why the
  target epsilon is larger than the page epsilon.

`maxOutsideChartShare` and the five per-cent, 16-hit target threshold remain in
the description and manifest as diagnostics. They no longer decide a bake; the
flat outside-chart shares and statuses let a reader compare the old
measurement with the banded rule.

A target whose chart is missing is still a geometric failure even when its hit
count is below the footprint floor. Outside diagnostic row-band mode an audit
failure stops the bake.

### Diagnostic outputs

- **Chart mask** (`--mask <file>`). One byte for every page texel, 0 or 1, row 0
  at `v = 0`, row order. It is the chart set, not the shading list.
- **Raster record** (`--raster-record <file>`). One 12-byte entry for each
  shading texel in page order: the page texel, its owner triangle and its
  stored packed barycentrics, each a little-endian `u32`. It includes edge
  texels shaded through the sub-sample fallback.
- **Manifest diagnostics.** When either file is asked for, `diagnostics` records
  each file's name, byte count and SHA-256. `rasterRecordDigest` is the
  SHA-256 of the raster record's bytes whenever either diagnostic is asked for,
  even when the record file itself is not written.
- **Footprint distance histogram** (`probe --footprint-distance <file>`). A
  text table with the six distance buckets for the page and for each target,
  counts, shares of outside and checked hits, target bucket shares, and the
  diagnostic memory of the distance map and buckets. Use it without `--out`:
  it leaves the bake output and manifest unchanged. The bake always measures
  these distances for the ring check. A run that fails the footprint rule stops
  with the footprint error before the histogram is written.
- **Chart mask-only run** (`tandoor mask`). Rasterises one page and writes the
  chart mask and optional raster record without tracing or opening a GPU. It
  runs the same input audit as the bake and fails on the same faults.

The chart mask and raster record are written before tracing starts, so they
exist even if the trace is later cancelled or fails. The diagnostic chart mask
file holds one byte per page texel; the raster record holds 12 bytes per
shading texel. Diagnostic paths and planned outputs must be distinct. Two
paths that name the same file through a parent symlink, `..` or a case
difference on macOS or Windows are refused, and a symlink chain longer than
eight links is refused. Without `--force`, an existing planned output, chart
mask or raster record is refused and named.

### Row-band diagnostic tracing

`tandoor bake --rows START:END` traces a diagnostic row band of one page:

- `START` and `END` are zero-based page row indices with `END` excluded; the
  range must be non-empty and fit inside the page;
- the tracer runs only the full-width bands that intersect the range, 512 rows
  on the hardware path and 256 rows on the software path, so the traced rows
  expand to whole bands;
- the EXR keeps full page dimensions; rows inside the traced bands match a
  full-page trace, and rows outside are zero;
- the input audit, target-chart coverage and footprint checks are diagnostic
  and do not stop the run;
- the calibration counts cover the traced rows only, and `nearBlackShare`
  divides by the traced row texel count;
- the manifest writes `rows` with `start`, `end`, `tracedStart`, `tracedEnd`
  and `diagnostic: true`, plus a warning. A manifest with `rows` is a
  diagnostic probe, never a gate product; gate and parity consumers must reject
  it (`Manifest::gate_product_error` returns the refusal message).

### Progress and cancellation

Each trace band prints its row range, texel count, seconds and completed
percentage. Ctrl-C sets a shared cancellation token. The tracer checks the
token between bands and stops. The facade checks it before writing, so a
cancel before the write writes no file, leaves earlier files in place and exits
non-zero with `the run was cancelled`. A cancel that arrives while the outputs are being written
cannot be undone; the command prints a generic late-cancel message that points
to the output folder for a complete radiance and manifest pair and exits
non-zero. It names no individual files.

## Outputs and hand-off

### Radiance EXR

One 32-bit float linear OpenEXR per page holds the radiance. It is written as
RGB scanlines with ZIP16 compression, increasing line order, and the page's
full width and height. The first file row is `v = 0`, the row a glTF mesh
samples at `v = 0`. Texels outside the charts and outside a diagnostic
row-band are zero.

The values are linear irradiance divided by pi (`E / pi`), unnormalised, with
no surface albedo and no sRGB display transform. The consumer formula is:

```text
L_out = diffuse colour * (1 / pi) * map * scale * lightMapIntensity
```

A consumer encoder may normalise the atlas and record its scale; the material
keeps its intensity. D-0006 and D-0015 record the contract.

Cost: an uncompressed radiance EXR holds 12 bytes per page texel for its three
32-bit float channels before ZIP16 compression. A direction EXR holds the
direction page in the same format, about one quarter of the radiance texels at
the default half side. The output files are written under temporary names and
renamed into place.

### Direction EXR

When the description has a `direction` block and the bake writes outputs, a
second EXR holds one unit vector per covered direction-page texel, pointing
from the surface toward the aggregate light in the scene's world frame (glTF
y-up), or a zero vector where the light cancels or is absent. The first row is
`v = 0`. The bake stores the raw normalised sum; the consumer mirrors a
below-surface vector and leans a near-parallel vector toward the normal.

| Aspect | Behaviour |
| --- | --- |
| Size | Default half the shipped page side (`shipped_size / 2`, at least 1); `direction.size` overrides from 1 to 4096. |
| Light set | `direction.lights` names the lights in order; an empty or omitted list uses the page's selected rig in page order after its group filter. A named list is independent of the page's light groups. |
| Weighting | Only `luminance` is defined: linear Rec. 709 luminance of the light colour. |
| Weights | Light intensity, luminance, Lambert cosine, distance falloff, range cut, spot cone and area emitter. Area lights use a fixed 2 by 2 emitter sample grid. |
| Range cut | On by default (`rangeCut: true`); a light with `range` fades to zero at the cut. `rangeCut: false` reads every light as unbounded. |
| Visibility | Uses the radiance pass's shadow rule: shadowless lights contribute in full, transparent surfaces pass their share, opaque surfaces block. |
| Zero vector | Stored when the weighted sum has length at most one billionth. |
| Placement | `pages[].placement` rotates the direction after per-prop transforms; radiance is unchanged. |
| Determinism | The pass has no random samples; the manifest records `deterministic: true`. |
| Files | With `--direction` and no value the file is `<radiance stem>-direction.exr`; with a value it is the exact path. `--direction` without a description direction block is refused. |

The manifest's `direction` record holds the file, size, range cut, resolved
lights, covered texels, zero vectors and share, rays, seconds, determinism and
the declared placement matrix. A consumer that applies the raw matrix to a
direction must normalise the result, because the matrix may carry one uniform
scale. See [Direction maps](direction-maps.md) and D-0017.

### Manifest JSON

Every bake with `--out` writes `<stem>.manifest.json` beside the radiance EXR. It is
the baker's own record with schema version 0; the encoder reads the EXR and
the glTF, not this file. The full field reference is in the [manifest
reference](../reference/manifest.md).

| Member | Contents |
| --- | --- |
| `format`, `schemaVersion`, `baker` | `tandoor.manifest`, version 0, and the baker's name and version. |
| `adapter` | GPU name, backend, driver, driver info and device type. |
| `inputs` | SHA-256 of the scene and bake description, plus the description's `sources` entries. |
| `settings` | Mode, samples, diffuse and glossy bounces, `specularTransport`, `premultiplyAlpha`, seed, indirect clamp, gain, footprint fields, page filter, largest allocated mip level, `maxOutsideChartShare` and `denoise: false`. |
| `trace` | Actual path (`hardware` or `software`), diffuse bounces, samples and software hierarchy node count (0 for hardware). |
| `page` | Name, width, height, UV set, resolved filter, maximum mip level and the resolved light rig (`groups`, `lights`, counts, `excludedUngrouped`). |
| `audit` | Shipped, bake, sampled and coarsest sizes, overlaps, sub-texel shares, zero-area count, UV conflicts, margins, per-size records and per-model density and margin. |
| `calibration` | Radiance convention, near-black line, near-black texel count and share, intensity convention and scene unit scale. |
| `direction` | The direction record, when a map was written. |
| `outputs` | Written files and kinds (`radiance`, `direction`); `lightGroup` is always null. |
| `diagnostics` | Chart mask and raster record records and the record digest, when asked for. |
| `rows` | The diagnostic row-band record; absent for a full-page bake. |
| `timings` | `load`, `setup`, `structures` (hardware only), `bvh` (software only), `raster`, `trace` and `direction`, in seconds. |
| `texels` | Page texels, valid texels, `backFacing` (0 today), mirrored and degenerate triangles. |
| `footprint` | The padding-ring rule, page and target counts and shares, distance buckets, diagnostic flat statuses and per-target records. |
| `warnings` | Each [warning](../cli.md#warnings) that the bake printed, and the no-denoiser note. |

The calibration record states `radiance: "linear E/pi"`,
`nearBlackRadiance` (about 0.002276, the midpoint between the sRGB decodes of
bytes 7 and 8), `nearBlackTexels`, `nearBlackShare`,
`intensityConvention: "map scale times material intensity"` and `unitScale`.

### What is not written

- No per-light-group EXR. Light groups select a page's rig and which lights
  reach the direct pass; a page produces one radiance EXR and an optional
  direction EXR.
- No consumer encoded light-map file. A consumer's encoder builds its own
  format from the linear EXR, the direction map and the glTF; another consumer
  may read the EXR and manifest directly.
- No validity mask by default. The chart mask and raster record are opt-in
  diagnostics, not part of the consumer's light-map file.
- No setting for the limit of 16 transparent crossings. A bake warns when the
  limit ends rays that still carry light; see [fidelity
  limits](fidelity-limits.md).

### File naming, overwrite and atomic writes

With `--out <folder>`, the radiance file is named after the sanitised page
name: ASCII letters, digits, `-` and `_` stay; every other character becomes
`-`; a stem that is empty after trimming hyphens becomes `radiance`. Two page
names can therefore share one stem, such as `a/b` and `a-b`; the second bake is
refused, with or without `--force`, even when the two run at the same time. The manifest, `<stem>.manifest.json`, sits in
the same folder.

With `--out <path>.exr` (any letter case), that exact path is the radiance
file and the manifest goes beside it. `probe --out` is always a folder, so a
path ending in `.exr` names a folder there. `--direction` and `--direction
PATH` select the direction file in a folder output; `<radiance stem>-direction.exr`
is the default name.

Without `--force`, the command refuses to overwrite any planned radiance,
direction or manifest file that exists and names every file it would replace.
The chart-mask and raster-record files have the same overwrite rule. A file that
another page's manifest names is refused in every folder.

The output set is written to temporary names in the destination folders and
renamed into place under a lock on each folder, radiance first, direction next
and manifest last. A failure
before the renames removes the temporaries and leaves earlier files unchanged.
A failure between renames removes the remaining temporaries and reports the
files that survived, so a mixed set is never reported as success. A platform
whose rename cannot replace an existing file fails and leaves the old file in
place. With `--force`, a completed bake replaces the pair.

### Exit codes

`0` is success. `1` is a bad input, failed device, failed validation, or a
failed or refused bake, probe or mask; the message names the file and fault.
`2` is a command-line usage error from the argument parser. Ctrl-C during a
probe or bake exits non-zero: a cancel before the write reports `the bake was
cancelled`, and a cancel during the write reports the late-cancel message
that points to the output folder.

### Determinism and hand-off

The same inputs, seed and GPU give the same radiance EXR and direction EXR bit
for bit. Samples accumulate in global sample order through batched dispatches,
no texel is split across threads, and tied hits follow the deterministic rule
above. Different GPUs or drivers are outside the guarantee. The input hashes,
settings, adapter, counts and timings in the manifest make an output
reproducible and comparable in CI.

The output belongs to no engine. The input is a glTF scene and a JSON
description; the output is linear radiance, an optional direction map and a
manifest for any consumer's encoder. One run per lighting state builds the
direct light, the diffuse bounces and the direction map together; there is no
bake per light.

## Tooling

### Command line

| Command | What it does |
| --- | --- |
| `tandoor devices` | Lists every wgpu adapter, whether it supports ray queries, and buffer, storage, BLAS and TLAS limits. |
| `tandoor smoke` | Builds a triangle's acceleration structures, traces one ray in a compute shader and reads the hit back; a miss is an error. |
| `tandoor validate <bake>` | Checks a bake description and the scene it names, and prints page, light and group counts. No GPU is needed. |
| `tandoor probe <scene> <bake>` | Traces one page and measures it; with `--out` writes the radiance EXR and manifest. `--page` is a zero-based index. |
| `tandoor mask <scene> <bake>` | Rasterises one page and writes the chart mask and optional raster record without tracing or a GPU. `--page` accepts a name or index. |
| `tandoor bake <scene> <bake>` | Runs one page end to end and writes the radiance EXR, direction EXR when requested and manifest. `--page` accepts a name or index. |
| `tandoor-parity compare` | Compares two linear radiance EXRs over chart texels and reports gate statistics. |

The command line reference in [Command line](../cli.md) lists every accepted
option and message. Key options shared by `probe` and `bake` are
`--samples`, `--shipped-size`, repeatable `--sampled-size`, `--software`,
`--max-outside-chart-share`, `--direction [PATH]`, `--mask`, `--raster-record`,
`--out` and `--force`; `probe` adds `--footprint-distance`. `bake` adds
`--rows START:END`. `mask` takes `--page`, `--shipped-size`, repeatable
`--sampled-size`, `--out`, `--raster-record` and `--force`. Every command takes
`--json`.

With no `--out`, `probe` and `bake` write no radiance, direction or manifest
files; `--mask` and `--raster-record` still write their diagnostic files when
named, and `bake` still prints the footprint status and audit status. A
direction choice without a description direction block, a description with no
lights, a zero sample count and an out-of-range page index each name their
value.

### Parity comparison

`tandoor-parity compare --reference <exr> --candidate <exr>` compares two
linear radiance EXRs. The chart set comes from one of:

- `--mask <exr>`, whose first channel decides and a non-zero sample is a chart
  texel;
- `--gltf <scene> --bake <description>` with `--page` (default 0), which
  rasterises the page's charts without a bake margin;
- `--whole-page`, a raw difference over every texel and not a gate result.

`--candidate-mask <file>` reads the candidate's own chart mask in the format
`tandoor mask --out` writes and restricts the reference chart mask to the
texels the candidate owns. `--exclude <exr>` removes post-processed or
zero-filled texels from every statistic and caps the removed share. `--floor`
applies a runtime radiance floor to both sides and reports the below-floor
shares before flooring. The tool reports page and chart counts, excluded
shares, comparable texels and near-black leak, per-channel mean ratios,
luminance relative error (median, mean and p99 absolute), the worst texel and
block ratios (default 64-texel blocks), with options for the minimum
comparable share (default 0.5), the maximum exclusion share (default 0.10),
a block size, a PPM heatmap and a JSON report.

### Library and crate layout

tandoor is a library with a thin command line (D-0014):

- `tandoor-core` holds the scene loader, bake description, rasteriser, audit,
  light model, light tree, closure model, placement, EXR writer, manifest and
  hashing. It has no wgpu, CLI or window types.
- `tandoor-gpu` owns the wgpu device, acceleration structures and the hardware
  and software tracers.
- `tandoor` is the public library: `bake`, `mask`, `devices`, `smoke` and
  `validate` over plain Rust types, with options, progress callbacks, a
  cancellation token and a typed report. The public API never names a wgpu
  type.
- `tandoor-cli` is a presenter. It parses arguments, calls the facade, prints
  progress and prints the report.
- `tandoor-parity` is the independent comparison tool.

## Measured performance

The public-fixture measurements are in the [performance
reference](../reference/performance.md). They give the demo room's 2048 x 2048
page at 64 and 256 samples and its 4096 x 4096 page at 64 samples, with the
device, backend, driver, build, commit, binary hash, fixture and description
hashes, settings, warm-up exclusion, median and range, rays per second and
observed load.

TBD (benchmark): quote the measured wall times and the Blender comparison from
the measurement JSON files once they land. The only comparison so far is the run
of 12 December 2026 on the earlier demo scene: 31.058 s for tandoor on the GPU
and 1,047.0 s for Blender on the CPU of the same Apple M3 Max, 33.7 to 1. The
[performance reference](../reference/performance.md#the-run-of-12-december-2026)
holds its settings.

## Current limits

| Scene feature | What the bake does today |
| --- | --- |
| A light-map texel with view-dependent specular | The format carries diffuse radiance and one direction; specular is a separate payload or live shading choice. This is a property of the light-map contract. |
| A glTF normal map or bump map | The normal image is not loaded and does not change the result. A constant `normal` (or `coatNormal`) override in the description replaces the shading normal; it is not a texture map. |
| A sun with a non-zero angular size | There is no sun-angle field; the sun is a delta directional light. |
| Point or spot emitter radius in the direction map | The radiance path samples the sphere emitter; the direction pass ignores point and spot radius and sums one direction per light. Area lights use their fixed rectangle samples. |
| Emissive surfaces as directly sampled lights | Emission is collected when a bounce path hits an emissive surface, attenuated by alpha, sheen and coat. Emissive surfaces are not in the light tree and are not directly sampled, and the primary surface's own emission is not added. |
| `settings.denoise` | No denoiser runs. The value is accepted and the manifest records `denoise: false` with a warning. The Phase 2 evaluation kept the 1024-sample raw path (D-0021). |
| `KHR_materials_volume` and interior absorption | The volume extension and thickness are not read. Transmission uses the Principled thin-wall or closed-glass closure. |
| Sixteen transparent crossings and a transmission floor | A shadow ray crosses at most 16 transparent surfaces and treats the 17th as blocked, or stops when transmission reaches `1e-4`. An indirect path allows 16 pass-through crossings; the 17th pass-through drops the path, while the surface branch at that hit is still shaded when chosen. |
| Eight-bit texture precision | Every texture is stored as eight-bit RGBA; a 16-bit or float source loses precision. |
| Hardware ray queries | The hardware path needs an adapter with the ray-query feature. `--software` runs without it; a hardware request on an unsupported adapter is a named error. |

The [fidelity limits](fidelity-limits.md) page states each cost bound with its
cause, failure mode and detection method. Normal maps, direct sampling of
emissive surfaces, sun angular size, direction-pass emitter radius and volume
absorption are unfinished work, not contract limitations. Denoise does not
ship: the Phase 2 evaluation kept the 1024-sample raw path (D-0021).

## Next

- [Parity with Cycles](parity.md)
- [Light maps](light-maps.md)
- [Materials and alpha](materials.md)
- [Light groups and passes](light-groups.md)
- [Direction maps](direction-maps.md)
- [Fidelity limits](fidelity-limits.md)
- [Bake description](../reference/bake-description.md)
- [Manifest](../reference/manifest.md)
- [Command line](../cli.md)
- [Performance](../reference/performance.md)
