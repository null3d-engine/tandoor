# D-0023: Bake without an indirect clamp by default

- Date: 2026-12-28
- Status: accepted

## Decision

`settings.indirectClamp` defaults to zero, which leaves indirect light
unclamped. A clamp is an explicit choice in the bake description. The public
demo fixtures set zero.

A value above zero works as follows:

- The limit on a contribution's channel sum is three times the value, the
  conversion that Blender applies to its own scene value.
- The limited quantity is the contribution to incident light over pi, without
  the receiving surface's colour.
- Emission that the texel sees directly, on the first leg of a path, is not
  clamped. From the second leg on, emission and next-event light are clamped as
  separate contributions.

A value above zero therefore cuts light differently from Blender at the same
value. No page claims that the two results are equal.

## Reason

A clamp removes light. It trades energy for less noise, so it is a systematic
bias, and a default must not carry one (D-0011).

The measurements use the public demo room at 512 x 512, 32 samples and the
description's bounce depths, on the page's inner non-metal texels. The reference
is Cycles 5.3.1 with the same description.

| Clamp 1.0 | tandoor | Cycles |
| --- | ---: | ---: |
| Change of the page mean from the program's own clamp 0 | -60.0% | -46.0% |
| tandoor against Cycles, page mean | -26.9% | |
| tandoor against Cycles, oak | -43.8% | |

The gap comes from the receiving surface's colour. Cycles starts the path at the
baked surface, limits a value that includes that surface's colour, and divides
the colour out afterwards. Two tiles under the same light in a closed room show
it, with Cycles' Russian roulette off:

| Loss at clamp 1.0 | Tile of albedo 0.2 | Tile of albedo 0.8 |
| --- | ---: | ---: |
| tandoor | -15.88% | -15.88% |
| Cycles | -2.51% | -13.11% |
| tandoor at 1.0 divided by the albedo | -2.51% | -13.11% |

The map stores incident light, which does not depend on the colour of the
surface that receives it. Copying the colour into the limit would store
different light on two surfaces that receive the same light. That is a sampling
artefact, and the baker does not copy one.

Emission that a texel sees directly is a visible light source, not a noisy
bounce. Under a clamp of 1.0 that also covered the first leg, an emissive panel
of strength 5 lit a floor no more than a panel of strength 1.

## Consequence

A description that names no clamp bakes brighter than it did under a default of
1.0, and rare bright paths show as noise until the sample count resolves them. A
description that states a value keeps it. A parity comparison sets the clamp to
zero in both programs.
