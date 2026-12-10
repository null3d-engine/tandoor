# Texture array fixtures

Two synthetic glTFs that stress the baker's material texture upload. Each
declares 128 materials, so the uploader must place 128 base-colour images; the
second file also gives every material a metallic-roughness image. One image per
role is 4096 texels a side and the other 127 are one texel.

Without per-side buckets, an uploader that sizes every layer by the largest
image in the role makes two 8 GiB arrays from these small files, and the trace
can complete with zero radiance. With buckets, the 4096 image takes one layer
of its own and the one-texel images share a one-texel array.

- `array.glb`: base colour only.
- `array16.glb`: base colour and metallic-roughness.
- The page is 8 x 8, one quad, one point light, one sample, no bounces.

No game asset is part of it. Regenerate with:

```sh
python3 scripts/scenes/texture_array.py fixtures/texture-array
```
