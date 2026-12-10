# D-0015: Tandoor writes linear E/pi

- Date: 2026-12-10
- Status: accepted; open need for consumer encoders

## Decision

Tandoor writes linear irradiance divided by pi (E/pi), as D-0006 fixes. It does
not apply the sRGB display transform to its radiance EXR.

A reference image saved through Blender's image save is display-encoded, not
linear, unless the save is explicitly linear. A comparison must decode the
reference or use a raw-buffer reference.

## Evidence

For a point light of power `P` at distance `d`, the irradiance is
`P / (4 pi d^2)` and the E/pi value is `P / (4 pi^2 d^2)`. A reference saved
through the sRGB transfer reads that value transformed; the inverse transfer
recovers the linear value.

The analytic check confirms the mechanism: a raw linear buffer matches the E/pi
formula, the same buffer saved through Blender's image save matches the sRGB
transfer of that value, and decoding the saved value returns the raw buffer. The
difference is the display transform, not a bake error.

Row order is v = 0 at the first file row. The consumer documentation and a
vertical flip in a compose step must agree with that convention.

## Consequence

A pipeline that treats a display-encoded reference as linear sees
display-encoded values; a linear comparison must decode it first. Tandoor's
linear output is the correct contract for a linear baker, but a consumer encoder
that expects display-encoded input will double-encode unless the input is saved
linear or decoded in the encoder.

## Open needs

A consumer must choose one side: save the reference linear (write the raw
buffer, or save with a linear view transform) and re-encode its maps, or decode
the display-encoded input in the encoder. The reference is re-frozen after the
choice.

A private comparison, if one is run, must check whether the consumer's radiance
file is raw linear or display-encoded; that decides whether Tandoor is a drop-in
without a pipeline change. The public repository carries no private scene or
private pipeline measurement.
