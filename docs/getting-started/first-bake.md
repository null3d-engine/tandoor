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

The repository's demo scene is a complete pair:

```sh
tandoor validate fixtures/demo/demo-room.bake.json
```

It prints the page, light and group counts.

## The commands

```sh
tandoor bake fixtures/demo/demo-room.glb fixtures/demo/demo-room.bake.json --out out/
```

The bake writes one linear EXR for the page, a direction EXR when the page asks
for one, and a manifest. Validity masks are not written. The EXR and the
manifest are the interface; a consumer reads them directly or through its
encoder.

One consumer's encoder, Null3D's, turns them into its light-map file:

```sh
bunx @null3d/cli@0.2.11 assets lightmap encode out/demo.exr out/demo.json \
  --gltf fixtures/demo/demo-room.glb
```

That encoder fills the space outside the charts with zero and normalises the
atlas; its loader pads the chart at load. Another consumer may read the EXR and
manifest without an encode step.
