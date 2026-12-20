# Implementation plan

Living document, updated 20 December 2026. It records the current Phase 1
program: the estimator parity gate that must pass before denoise, speed work and
the public deliverables.

## Goal

The baker must replace a production Blender Cycles light-map bake with no change to
the scene, lights, bake settings, map meaning or shader, and it must carry the
same physical light transport. Byte equality is not the target; no systematic
bias is. The acceptance bars are below.

## Rules the program obeys

- **Physics is the acceptance standard.** Every term's target is the analytic or
  importance-sampled physical value, with its geometry, uncertainty and
  independent cross-checks stated. A Blender reference is a diagnostic: its
  glossy filter, its diffuse-pass specular deficit and its glossy depth limit are
  recorded, never imitated, fitted or used to scale the model.
- **Cycles is a reference, not the target.** At the physical settings a Cycles
  render is a Monte Carlo estimate of the same physical light transport. It
  gives the compatibility check and an independent estimator to compare with.
  Where a Cycles result and physics disagree, the bake follows physics and the
  difference is recorded. A ray-intersection quirk, a self-intersection guard, a
  pass split or a sampling heuristic is not copied, even when that would move a
  sum closer to the reference.
- **Parity has a defined meaning.** Parity is the same scene, lights, bake
  settings and light-map meaning, with results that agree within the
  reference's measured error. It is not pixel equality, bit equality or a match
  to a Cycles defect.
- **No fitted scales, tables or partitions.** A factor that makes a test fit is
  not a model. A change whose only support is a closer reference sum is
  rejected.
- **One domain per comparison.** The physical settings: no glossy filter, both
  sample clamps zero, caustics on, a converged glossy depth, no denoise, a fixed
  seed. Every artifact stamps its effective settings.
- **The reference's own error is measured.** On every metric its standard error
  must be at most half the acceptance bar, from independent runs or a sample
  split. A non-monotone ladder is not convergence.
- **A reference gap is judged against the reference's error.** Every comparison
  states the reference's measured error beside the gap. A gap inside that error
  is sampling noise. A larger systematic gap sends the search to the physical
  cause; it never becomes a reason to tune a rule, threshold or kernel.
- **Raw to raw.** The filtered companion is a look diagnostic only.
- **A change is not accepted until an adversarial review closes it.** Nothing is
  pushed before the review verdict.

## The map content (settled)

- The diffuse-indirect map carries the visible diffuse surface's response to
  incident radiance: the diffuse transport, the specular-origin one-bounce
  reflection of the direct light at the first hit, and the specular continuation
  through the path.
- The visible surface's own glossy response stays in the engine's live gloss and
  is not in the map.
- Materials are metallic-roughness with the physical dielectric lobe: single
  scatter plus a Kulla-Conty multiple-scattering term; metal F0 is the base
  colour; the specular factor and IOR come from `KHR_materials_specular` and
  `KHR_materials_ior`. The exact multiple-scattering integral and its box bound
  are pending verification (item 2).
- The map stores `E / pi`. The engine applies the base colour, the metalness
  presence and the per-view specular complement live. A fully metal surface's
  diffuse-indirect is physically zero; the map stores zero there and `E / pi`
  at a partial metal. The public GPU metal test is pending (item 10).
- Texture sampling wraps each filter tap. The GGX half-vector draw is clamped and
  the direction pdf is floored. The light selection is weighted by the diffuse
  plus GGX-D expectancy and divided by its own density.

## Evidence that settles each piece

| Piece | Evidence |
| --- | --- |
| Texture seam | With the per-tap wrap, a UV seam reads the correct roughness where the old sampler folded to zero; the texture suite passes. |
| Metal texels | A fully metal surface's diffuse-indirect is zero in the reference; the map stores zero there and `E / pi` at a partial metal. The public GPU metal test is pending (item 10). |
| Pass content | A synthetic dielectric probe's diffuse-indirect share is identical at one and eight glossy bounces, and a synthetic metal mirror pair shows the same: the pass contains the one-glossy incident specular. |
| Depth profile | The baker's continuation and the reference both saturate by glossy depth 2; their growth from depth 1 to 8 is consistent, within the measurement spread. |
| One-glossy level | On a synthetic probe, the baker's same-renderer value is within 1.2 per cent of the analytic single scatter; a synthetic grazing probe matches Cycles within about 6 per cent. |
| Partition | The old split's box match was a diffuse inflation, not a physical weight; retired. |
| Glossy filter | The glossy filter was on in the references used earlier this cycle; the unfiltered references change the result and are now the domain. The source values are kept with the private references. |
| Reference deficit | The reference's diffuse-indirect pass under-reports the specular-origin path, measured on a synthetic dielectric probe and recorded as a diagnostic. Its scope per scene is still to measure; the numbers are kept with the private references. |

## Remaining work, in order

1. **Default depth.** Replace the diagnostic depth constant with a settable
   continuation depth in the bake description, stamp it in the manifest, and use
   the default depth (glossy 8) for release runs.
2. **Box physical level.** Compute the box's physical specular content
   independently — the reference beauty image's diffuse part or an independent
   Monte Carlo — and compare it with the baker's continuation. Add the Kulla-Conty bound
   at the box angles and keep the single and multiple-scatter components
   consistent.
3. **One-glossy target.** Converge the physical value to a standard error of at
   most one per cent of its converged value, using the uniform or a
   receiver-stratified sampler, with an independent cross-check agreeing within
   the error. The current numbers are kept with the private references.
4. **Beauty proof.** Reconcile the four render passes against the beauty image
   with a camera render, since the combined bake pass is unavailable. This
   classifies the reference deficit before any factor is recorded.
5. **Pass-factor table.** Measure the reference's diffuse-pass factor per test
   scene — probe, box, and later the room and prop scenes — with the reference's
   own error. The measurement is independent of the beauty proof. Record the
   factors as diagnostics; do not apply them to the model.
6. **Errors.** Report independent-seed errors for the references and the bake's
   own standard error.
7. **Acceptance run.** The box at the full physical depth and at the default
   depth, both stamped and labelled; the closed boxes; the dielectric and metal
   probes; the mirror pair; the continuation depth sweep; the lobe-probability
   invariance; the metal and diffuse-only regressions. The box total within 1.5
   per cent and 0.5 per cent per face of the physical level, with the target's
   error at most half the bar.
8. **Room and prop tables.** On the unfiltered physical references, at the
   converged and depth-matched setting, with the measured-error rule and the
   pass factor recorded.
9. **Engine check.** Re-derive the engine's weight on the new map content, render
   against the physical reference, and confirm the map range and encoding hold
   the physical peaks.
10. **Tests and docs.** Public tests for the physics-first content: the analytic
    or Monte Carlo target, the lobe-probability invariance, the diffuse-only
    regression, the no-partition rule, the NEE and the continuation. Docs state
    the physics-first rule and the reference diagnostics.
11. **Commit, adversarial review, push.** The commit describes behaviour, records
    any pending verification as pending, and is pushed only after the review
    closes.

## The production queue

1. The physical-settings prop reference.
2. A glossy-depth check on representative room and prop crops (8 against 16 and
   32) with the tail report; the chosen depth follows the saturation evidence.
3. The room sample ladder (1024, 2048, 4096, and 8192 only if needed) with the
   measured error at or below 0.25 per cent.
4. The prop reference at the proven rung.
5. The re-bakes at the converged depth, after a fresh page freeze.
6. The look review; the current maps remain for rollback; the map switches to
   the accepted physical bake when the look review passes.

## Acceptance bars

- Estimator, physical domain, chart texels, raw: median relative error at most
  2 per cent, 99th percentile at most 5 per cent, channel means within 0.5 per
  cent of one, no 64 by 64 block mean off by more than 0.5 per cent; each bar
  against the reference's own measured error at half the bar.
- Analytical boxes: specular-zero within 0.5 per cent; specular-0.5 and the
  directional level within 1.5 per cent; the directional ratio within 0.5 per
  cent; the box total within 1.5 per cent and 0.5 per cent per face of the
  physical level.
- Room: the body within 3 per cent of the physical target, depth-matched.
- Cycles parity: the same scene, lights, bake settings and light-map meaning,
  with the result within the reference's measured error. Where a recorded Cycles
  artifact contributes to a gap, its measured size is stated with the gap.
- Encoded file: the same encoder options, zero masks and metadata; the diff
  tool's defaults.
- Determinism: the same inputs, seed and GPU give the same EXR.

## Open risks

- The box's physical specular level is not yet computed independently; the
  implied pass factor is inferred, not measured.
- The exact Kulla-Conty integral and the box bound are pending; the model
  includes the term but its numerical verification is open.
- The camera-render beauty proof is pending; the combined bake pass is
  unavailable.
- The pass factor's scope for the room and prop scenes is unmeasured.
- The default glossy depth for the room and prop scenes waits on the depth check.
- The one-glossy standard error has not yet reached the one per cent bar; the
  receiver-stratified sampler is required.
- The physical maps change the look at reflections; the judged-frame
  review is the acceptance gate, and the old maps remain for rollback.

## Where the detail lives

- Private gate notes and measurements stay outside this repository, in a folder
  git ignores. No third-party asset, path, log or measurement enters this
  repository.
- Decision records: `docs/decisions/`.
- Commands, conventions and the other guides: this folder.
