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
description's bounce depths, on the page's inner non-metal texels. tandoor ran on
the software path with two seeds. The reference is Cycles 5.3.1 with the same
description, three seeds at clamp 0 and two at 1.0.

| | tandoor | Cycles |
| --- | ---: | ---: |
| Page mean at clamp 1.0, against the program's own clamp 0 | -59.7% | -46.1% |
| Oak at clamp 1.0, against the program's own clamp 0 | -50.8% | -14.0% |
| tandoor against Cycles at clamp 1.0, page mean | -25.1% | |
| tandoor against Cycles at clamp 1.0, oak | -42.6% | |
| tandoor against Cycles at clamp 0, page mean | +0.1% | |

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
bounce. If a clamp of 1.0 covered the first leg too, a white emissive panel of
strength 5 would light a floor no more than a panel of strength 1.

## Consequence

A description that names no clamp bakes brighter than it did under a default of
1.0, and rare bright paths show as noise until the sample count resolves them. A
description that states a value keeps it. A parity comparison sets the clamp to
zero in both programs.
