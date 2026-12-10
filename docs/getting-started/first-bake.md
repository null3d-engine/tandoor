---
id: getting-started/first-bake
title: Your first bake
summary: "The input pair and the commands. The bake command lands in Phase 1."
---

# Your first bake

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
tandoor bake fixtures/demo/demo-room.glb fixtures/demo/demo-room.bake.json -o out/
```

`bake` lands in Phase 1. It writes one linear EXR for the page and a manifest.
Direction maps and validity masks are not written yet; a description that asks
for direction is refused.

Encode the result with Null3D's command:

```sh
bunx @null3d/cli assets lightmap encode out/demo.exr out/demo.json \
  --gltf fixtures/demo/demo-room.glb
```

The encoder fills the space outside the charts with zero and normalises the
atlas; the loader pads the chart at load.
