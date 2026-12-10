# D-0006: Write E / pi, unnormalised

- Date: 2026-12-10
- Status: accepted

## Decision

The radiance EXR holds the light that leaves a white diffuse surface, which is
the irradiance divided by pi. It is not multiplied by the receiving surface's
colour and it is not normalised.

## Reason

A consumer's encoder may normalise the atlas, record a scale, and keep every
covered texel above its near-black line; the material then applies the
reciprocal scale. The baker must not copy a consumer's hand-set strength or its
normalisation member. It writes unnormalised E/pi, so any consumer can apply its
own scale without undoing one.
