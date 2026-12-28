# D-0024: Store a target's light without its alpha by default

- Date: 2026-12-28
- Status: accepted

## Decision

`settings.premultiplyAlpha` is a boolean and defaults to false. It decides what a
texel of a bake target stores when the target's own material has an alpha:

- False stores the light that arrives at the target. The target's alpha does not
  change it in any alpha mode, at any value, including zero, and on both sides of
  a mask's cutoff.
- True stores that light times the alpha.

The setting changes only this factor. Indirect rays and shadow rays keep the
alpha of every surface that they meet as coverage, as in
[D-0016](0016-alpha-transport.md). A full metal stores zero with either value.
The direction map does not depend on the setting. The manifest records the value.

This decision supersedes the sentence of D-0016 that multiplies the primary
diffuse light by alpha.

## Reason

The map holds incident light over pi. That quantity does not depend on the
surface that receives the light, so neither its colour nor its alpha belongs in
it. A consumer multiplies the light by the surface's colour and applies the
surface's alpha once, when it blends. A map that carries the alpha as well makes
such a surface too dark by a second factor of alpha.

Cycles stores the same quantity in a `DIFFUSE` bake with the colour pass off.
D-0016 stated that such a pass holds alpha times the opaque result. A measurement
showed that it does not. The scene is a room with one lamp and a block whose
material is the target, at 1024 samples and two seeds:

| Block | `premultiplyAlpha` | tandoor | Cycles 5.3.1 |
| --- | --- | ---: | ---: |
| Opaque | false | 0.4722 | 0.4723 |
| Blended, alpha 0.4 | false | 0.4810 | 0.4810 to 0.4813 |
| Blended, alpha 0.4 | true | 0.1924 | 0.1924 to 0.1925 |
| Blended, alpha 0 | false | 0.5002 | 0 |
| Masked, below the cutoff | false | 0.5002 | 0 |

The Cycles value for the row with true is its light times a bake of the alpha.

Cycles writes zero where the alpha is exactly zero, because the surface then has
no diffuse part to divide by. The baker keeps the light there. The value is the
limit of the light as the alpha falls to zero, and texture filtering at a mask's
edge then mixes light with light, not light with black.

## Consequence

A target with an alpha below one bakes brighter than it did, by one over its
alpha, and a texel that a mask cuts holds light. A renderer that needs the light
times the alpha sets `premultiplyAlpha` to true. A comparison with Cycles needs
no correction for alpha at the default, except where the alpha is exactly zero;
at true, the Cycles result is multiplied by the target's alpha first.
