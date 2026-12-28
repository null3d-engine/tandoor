---
id: concepts/parity
title: Parity with Cycles
summary: "What parity means for tandoor, the reference quantity, what the Phase 1 gate tested and passed, and what is still open."
---

# Parity with Cycles

tandoor is built to replace Blender's Cycles light-map bake without a systematic
change of the light. Parity has a defined meaning, not byte or pixel equality
with Cycles: the same scene, lights, bake settings and light-map meaning, with
results that agree within the reference's measured error. The evidence so far is
one page average on one private scene and one public demo room; this page states
what it covers and what is open.

## The reference quantity

Parity is measured against the reference map's quantity: Blender Cycles 5.3's
`DIFFUSE` pass with the `INDIRECT` filter and caustics on
([D-0011](../decisions/0011-parity-first.md)). The default bake carries one
specular reflection at each hit and no specular continuation
(`glossyBounces: 0`), the caustics-on component that this reference carries.

A full-look bake follows glossy paths too (`specularTransport: true` with a
`glossyBounces` depth above zero). It holds more light than a Cycles page that
stops at one reflection, so compare it only with a Cycles bake of the same
glossy depth.

## Parity status

The Phase 1 parity gate passed on 23 December 2026 under
[D-0011](../decisions/0011-parity-first.md) on the owner's recorded acceptance
rule: the equal-sample probe and the matched-sample comparison. The page average
agrees with Blender Cycles 5.3 within the reference's measured error, on one
private scene. The pass is on that aggregate rule; it is not a clean pass of
every bar, and it is not byte equality with Cycles.

The light code changed on 28 December 2026: light passes lamps and thin panes,
rough glass transmits, and lamp hits are weighed by both lobes. The gate has not
been repeated on that code.

### What the gate tested

The accepted run did not use the default settings. The comparison rules give both
programs the settings of the first column:

| Setting | Accepted run | Default of a description |
| --- | --- | --- |
| Glossy depth (`glossyBounces`) | 8 | 0 |
| Indirect clamp (`indirectClamp`) | 0 | 0; it was 1.0 at the time of the run |
| Glossy filter | None | None; tandoor has no such setting |
| Caustics | On | On (`specularTransport` true) |
| Denoise | None | None |

The result is therefore evidence for the full-look depth. A bake at the default
depth of 0 uses the same light code with shorter glossy paths, and the gate did
not test it on its own.

### What stays open

- **A small diffuse residual.** Matte light keeps a small difference from
  Cycles that repeats from seed to seed. It is robust on one colour channel and
  weak on the others. Its cause is not known: it can be a bias in tandoor or a
  shortfall of the reference. Parity rules out a systematic difference, so the
  result holds only as far as this item allows.
- **Emissive materials in the validation scene.** Some materials of that scene
  emit light in tandoor's bake while the reference set has their emission
  switched off. This is a known fault of the validation set, and the comparison
  says nothing about emissive surfaces.
- **Reference-limited bars.** On some channels the reference's own measured
  error is above half the bar. The channel-mean, per-texel median and
  percentile, and block-mean population bars cannot be judged on those
  channels.
- **Individual blocks.** Some individual 64 by 64 blocks remain judgeably off
  the 0.5 per cent block-mean bar on the accepted half-bar rule. The block gate
  is informative only; the frozen allowance was not changed and no threshold
  was tuned.
- **Physical body bar.** The 3 per cent room-body bar is defined against the
  physical target, not the Cycles reference, and is not assessed by the Phase
  1 gate.
- **Per-group readings.** Per-group comparisons are descriptive. The parity bar
  is aggregate.
- **Encoded file and caustics.** The encoded mechanical gate and the caustic
  share are inside their bars.

The reference maps and the gate measurements are not part of this repository;
this page states the method and the status.

## The public demo room

On the demo room in this repository the page average is about 0.1 per cent
above Blender Cycles 5.3.1. Both programs baked a 512 x 512 page with the clamp
off, tandoor with 32 samples, two seeds and the software path. Three Cycles
seeds spread by about 0.4 per cent, so the difference is inside the noise. The
figure leaves out full metals, which store no light, and the texels at chart
edges. It is a check of the average of one room, not a repeat of the gate.

Repeat it with `scripts/visuals/bake_cycles.py`, which gives Blender the lights,
the materials and the settings of a bake description.

## Known differences from Cycles

- **A clamp above 0 cuts differently.** Cycles limits a contribution with the
  receiving surface's colour in it, tandoor without it. Compare the two only at
  a clamp of 0 ([D-0023](../decisions/0023-indirect-clamp-default.md)).
- **A fully clear texel.** Cycles writes zero where the alpha is zero; tandoor
  writes the light ([D-0024](../decisions/0024-target-alpha.md)).
- **Rough glass and coated panes.** Tandoor gives light samples through rough
  glass, and shadow rays through a coated pane, less light than Cycles does.

The [fidelity limits](fidelity-limits.md) give the cause and the size of each.

## Determinism

The same inputs, seed and GPU give the same radiance EXR and direction EXR bit
for bit. Samples are never split across threads, sampling is deterministic and
hit ties follow the deterministic rule described in [Light-map baking
features](features.md#deterministic-hit-resolution). Different GPUs or drivers
are outside the guarantee.

## Denoise

No denoiser ships. The owner's decision after the Phase 2 evaluation keeps the
1024-sample raw page as the default and parity path
([D-0021](../decisions/0021-denoise-direction.md)). Parity comparisons are
measured without a denoiser by design (D-0011). `settings.denoise` is accepted
for forward compatibility, the manifest records `denoise: false`, and a warning
states that no denoiser runs.

## Limits and next steps

The [fidelity limits](fidelity-limits.md) page states what the light-map format
cannot carry, the cost bounds and the scene features not implemented yet. The
[feature reference](features.md) is the complete catalogue of what the bake
does.

- [D-0011: Parity first, speed after it](../decisions/0011-parity-first.md)
- [D-0021: Denoise direction after the Phase 2 evaluation](../decisions/0021-denoise-direction.md)
- [Performance](../reference/performance.md)
- [Fidelity limits](fidelity-limits.md)
- [Light-map baking features](features.md)
