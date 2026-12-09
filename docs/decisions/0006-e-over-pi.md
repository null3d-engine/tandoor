# D-0006: Write E / pi, unnormalised

- Date: 2026-12-10
- Status: accepted

## Decision

The radiance EXR holds the light that leaves a white diffuse surface, which is
the irradiance divided by pi. It is not multiplied by the receiving surface's
colour and it is not normalised.

## Reason

Null3D's encoder normalises the atlas, sets the file's `scale`, and keeps every
covered texel above the near-black line. The material uses `lightMapIntensity`
of pi. The baker must not copy the game's hand-set strength or its
`normalisationScale` member.
