---
id: getting-started/first-bake
title: Your first bake
summary: "The input pair and the commands."
---

# Your first bake

Install the command as [Install](install.md) describes. From a source build,
run `./target/release/tandoor` in place of `tandoor` in the commands below.

A bake reads two inputs:

- a glTF scene whose target nodes carry light-map coordinates in the texture
  coordinate set that the page names (`uvSet`, which defaults to 1, so
  `TEXCOORD_1`);
- a JSON bake description that says which nodes take light, which only block it,
  which lights are bake-only, the light groups, the direction set and the
  settings.

The repository's demo scene is a complete pair. [Build the
command](install.md), then check the pair from the repository's root:

```sh
tandoor validate fixtures/demo/demo-room.bake.json
```

It reads the scene, checks each page as the bake will, and prints the page, light
and group counts. It needs no GPU. A `warning:` line names something that the
light map lacks. The demo gives six: three for normal maps, which the bake does
not read, and three for full metals, whose texels store zero.

## The commands

```sh
tandoor bake fixtures/demo/demo-room.glb fixtures/demo/demo-room.bake.json --out out/
```

The bake uses hardware ray queries. Add `--software` on a GPU without them, and
`--samples 16` for a quick, noisy first map.

It writes two files, both named after the page `demo`:

- `out/demo.exr`, the linear light map;
- `out/demo.manifest.json`, the [manifest](../reference/manifest.md): what was
  baked, with which settings, and what the checks found.

A description that asks for a direction map adds `out/demo-direction.exr`.
Validity masks are not written. The EXR and the manifest are the interface; a
consumer reads them directly or through its encoder.

One consumer's encoder, Null3D's, turns them into its light-map file:

```sh
bunx @null3d/cli@0.2.11 assets lightmap encode out/demo.exr out/demo.json \
  --gltf fixtures/demo/demo-room.glb
```

`out/demo.exr` is the encoder's input. `out/demo.json` is the file that the
encoder writes for its own loader, with `out/demo-radiance.bin` beside it; it is
not the bake's manifest.

That encoder fills the space outside the charts with zero and normalises the
atlas; its loader pads the chart at load. Another consumer may read the EXR and
manifest without an encode step.
