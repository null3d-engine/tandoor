# D-0015: Tandoor writes linear E/pi

- Date: 2026-12-10
- Status: accepted for Tandoor; open need for Null3D

## Decision

Tandoor writes linear irradiance divided by pi (E/pi), as D-0006 fixes. It does
not apply the sRGB display transform to its radiance EXR. The Null3D fixture
that the Phase 0 comparison used is sRGB-encoded by Blender's image save; it is
not a linear reference.

## Evidence

- The committed fixture
  `tests/pages/assets/light/lightmap-bake/radiance.exr` in the Null3D worktree
  reads, through the EXR tool, as 32 x 32 with its brightest texel at
  (28, 3) = 1.423837.
- The raw linear buffer that Blender held has its brightest texel at
  (28, 3) = 2.249043. The analytic value for a 200 W point light at 1.5 m is
  `200 / (4 pi^2 1.5^2) = 2.251582`.
- `sRGB(2.249043) = 1.42383`, which matches the committed fixture to the printed
  precision. The 65,536-sample save has the same encoding.
- `tools/lightmap-bake/bake.py` writes the EXR with `image.save()`, so Blender
  applies the display transform. The docstring calls the file linear; the
  written bytes are sRGB-encoded.

## Verification (2026-12-10)

The game session verified the chain that feeds the engine's light maps. These
statements are mechanism-level; the detailed verification record, with the
game's values, is held outside this repository.

- The game's bake buffer is linear; it carries no implicit transfer.
- The game's compose applies the sRGB transfer exactly once, after normalising
  in linear light, then writes uint8. No view transform, `image.save` or
  `save_render` appears in the scripts; the compose's encode is the only
  transfer.
- Row order is v = 0 at the first file row. The engine documentation, the
  compose's vertical flip and the fixture agree.

The Null3D fixture is confirmed sRGB-encoded. At commit `e08f76ff5`, its
top-down texel (28, 3) reads 1.4238373; `sRGB(2.249043) = 1.4238298`, and the
inverse transfer gives 2.24907. `tools/lightmap-bake/bake.py` sets the view
transform to Linear Rec. 709 at line 74 and saves the image at lines 99-102,
under Blender 5.3.0.

Coordinate caveat: these row indices are top-down. Blender's bottom-up index
(28, 3) names a different texel. A reader of this evidence must state which row
frame it uses.

## Consequence

A pipeline that treats the committed fixture as linear sees display-encoded
values. Read as linear, the comparison is 1.075865 mean, 21.71% per-texel
median and 57.33% p99; decoded with the sRGB transfer it agrees with the raw
linear reference. Tandoor's linear output is the correct contract for a linear
baker, but the Null3D encoder double-encodes unless Null3D fixes the bake script
or the fixture.

## Open needs

Null3D must choose one side: save the bake linear (write the raw buffer, or save
with the Standard view transform) and re-encode the game maps, or decode sRGB in
the encoder. The reference must be re-frozen after the choice.

The game's own bake pipeline must be checked in the Phase 1 private parity run:
whether its radiance file is raw linear or display-encoded decides whether
Tandoor is a drop-in without a pipeline change. The public repository carries no
game scene or game pipeline measurement.

The game verification leaves three open needs.

1. A writer path in the game divides by its scale while the engine multiplies,
   so a file produced by that path would be wrong by scale squared. Tandoor and
   Null3D must not copy that convention. The engine encoder's scale is applied
   once, as the engine does.
2. The game's venue calibration applies an additional factor between the
   intensity it declares and the value the material receives. The Phase 1
   private parity run must reproduce the material share, not the declared field.
3. Not yet verified: a probe bake of the game buffer, the migration of the game
   writer to the engine encoder, and an end-to-end known-texel calibration
   (analytic E/pi against the decoded writer and encoder outputs). The game
   session will run the calibration after its current bake; it belongs in the
   Phase 1 gate list.
