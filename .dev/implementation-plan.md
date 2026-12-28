# Implementation plan

Living document, updated 28 December 2026. It records the Phase 1 program: the
estimator parity gate, which has passed and is the condition for denoise, speed
work and the public deliverables under decision D-0011. Those follow-on
workstreams are in the [Phase 2 program](phase2-plan.md).

## Goal

The baker must replace a production Blender Cycles light-map bake with no change to
the scene, lights, bake settings, map meaning or shader, and it must carry the
same physical light transport. Byte equality is not the target; no systematic
bias is. The acceptance bars are below.

## Current state (23 December 2026): Phase 1 parity gate PASSED

The Phase 1 parity gate has passed under decision D-0011 as of 23 December
2026, so denoise, speed work and the public deliverables may proceed. The
clean-scene validation was re-baked and analysed at the fixed validation head
after the geometric-face diffuse fix. On the owner's recorded
acceptance rule (the eight-seed equal-sample probe and the matched-sample
comparison), the aggregate model-equality check passes: the equal-sample probe
aggregate and the primary aggregate against the eight-seed 8192-sample
reference are both inside the references' measured error. The previously
judgeable red channel-mean failure is gone. The pass is on that recorded
aggregate rule and is not a clean pass of every bar: some bars are
reference-limited, some individual blocks remain judgeably off the block-mean
bar, per-group comparisons are descriptive, the physical 3 per cent target is
not assessed, and the informative equal-sample block gate flag count is above
the frozen allowance. The merged main head differs from the fixed validation
head only at the level of Metal codegen rounding and path-boundary flips;
aggregate metrics move far below the bars, but the two heads are not
texel-equivalent. Shader specialization is required by the GitHub runner's
Metal compiler, and bitwise identity across it is not achievable. The evidence
is private and stays outside this repository.

Checks that pass:

- **Encoded mechanical gate.** At the fixed validation head, the encoder
  layout, the source hashes and the floor-safe rule pass. The
  product-versus-reference differences are informative: the reference is a
  validation check, not a target, and the reference's own error is above the
  half-bar on some channels.
- **Caustic share.** Inside its bar at the fixed validation head.
- **Test suite.** The full Rust test suite passes at the fixed validation
  head, including the new geometric-face estimator tests. It carries the
  earlier two engine fixes from the validation test failures, two stale
  test-fixture updates, and two engine fixes from the review of those fixes
  (emissive luminance at the bounce limit including delta-light emissive
  scenes, and a software tie rule that matches the hardware rule).
- **Determinism.** At the fixed validation head, the 64-sample seed 0 band
  checks give the same band EXR on both runs, match the 64-sample full page
  bitwise and zero the rows outside the band. The full 1024-sample
  determinism group was measured on an earlier binary and was not re-run at
  the fixed head.
- **Baseline pair and frozen allowance.** At the earlier validation head, the
  baseline provenance and manifest settings pass; the frozen geometry-basis
  allowance is unchanged. The baseline pair was not re-baked at the fixed
  head.
- **Row-band equality.** At the earlier validation head, the repeated crop
  runs gave the same EXR; the band matches the full page bitwise and the rows
  outside it are zero. The crop check was not re-run at the fixed head.

Closed item:

- **Red diffuse mid-luminance body residual.** Closed. The root cause was a
  missing geometric-face rejection for diffuse bounces in the general closure,
  and on the primary continuation: cosine samples around a tilted shading
  normal were traced behind the geometric face. The fix rejects them, matching
  the Cycles diffuse sampler. The floor-ring halo is gone and no positive red
  excess remains. The investigation also found a selection bias in the earlier
  body-bin reading: part of the excess came from binning on the same noisy
  reference mean used to score it. Residual readings should use held-out bins
  or symmetric caps, and the whole-page aggregate.

Verification items after the gate pass:

The items below were follow-ups after the gate pass; the
[Phase 2 program](phase2-plan.md) tracks their later status. They do not change
the gate result.

- **Merged-head per-texel and auxiliary diagnostics. Done under the Phase 2
  program.** At the fixed validation head, per-texel and auxiliary diagnostics
  (block gate, firefly counts, exact residuals, encoded gaps and caustic share)
  were measured and had not yet been refreshed at the merged main head. A
  paired probe bounded the aggregate difference: aggregate shifts were far
  below the bars, though the two heads are not texel-equivalent. The probe
  covered one seed at 64 samples on the hardware path. The
  [Phase 2 program](phase2-plan.md) carry-over item 2 refreshed the diagnostics
  at the merged main head: every diagnostic bar and status is unchanged from
  the fixed head and the frozen allowance is untouched.
- **Not re-run at the fixed head. Partly done under the Phase 2 program.** The
  full 1024-sample determinism group, baseline pair, crop stage, look gate and
  site/fixture pages were not re-run at the fixed head. Before the Phase 2
  re-run, the 1024-sample determinism group was measured on an earlier binary;
  the fixed-head determinism evidence was the 64-sample seed 0 band check. The
  [Phase 2 program](phase2-plan.md) re-ran the full 1024-sample determinism
  group at the merged main head as carry-over item 1: three fresh runs in
  separate processes gave identical map bytes. The
  [Phase 2 program](phase2-plan.md) carry-over item 3 re-ran the one-specular
  baseline pair and the crop ten-run row-band check at the merged main head:
  the baseline provenance and manifest checks pass, and the crop runs gave
  identical map bytes, with the traced band matching the full page bitwise and
  the rows outside the traced band zero. The residual profile, look gate and
  site and fixture pages remain tracked as Phase 2 carry-over items.
- **Physical body target.** The 3 per cent room-body bar is defined against
  the physical target and is not assessed. The reference comparison is a
  validation check, not that bar.
- **Reference-limited bars.** The reference's own error is above the 0.25 per
  cent half-bar on some channels, so the channel-mean, per-texel median and
  percentile and block-mean population bars cannot be judged on those
  channels. Per-group reference-interval exceedances are descriptive; the
  parity bar is aggregate.
- **Block-mean bar.** The 64 by 64 block-mean population bar is
  reference-limited and cannot be judged; some individual blocks remain
  judgeably off the bar.
- **Block gate.** Informative only. The primary-reference block gate is
  inside the frozen allowance; the equal-sample block gate flag count is
  still above it. The allowance was not changed and no threshold was tuned.
- **Firefly count.** The product pages still have more firefly-rule
  replacements than the reference and companion pages.
- **Code nits. Done under the Phase 2 program.** The stale shader comment and
  the unused shader uniform that the engine review found are removed, with a
  paired bitwise output check and fresh validation evidence, because a WGSL edit
  can alter Metal codegen and rounding.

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
  scatter with multiple-scattering energy compensation from the Cycles GGX
  directional-albedo tables (D-0020); metal F0 is the base colour; the specular
  factor and IOR come from `KHR_materials_specular` and `KHR_materials_ior`. The
  compensated energy at the box angles is pending verification against an exact
  multiple-scattering integral (item 2).
- The map stores `E / pi`. The engine applies the base colour, the metalness
  presence and the per-view specular complement live. A fully metal surface's
  diffuse-indirect is physically zero; the map stores zero there and `E / pi`
  at a partial metal. The public GPU metal test covers both cases (item 10).
- Texture sampling wraps each filter tap. The GGX half-vector draw is clamped and
  the direction pdf is floored. The light selection is weighted by the diffuse
  plus GGX-D expectancy and divided by its own density.

## Evidence that settles each piece

| Piece | Evidence |
| --- | --- |
| Texture seam | With the per-tap wrap, a UV seam reads the correct roughness where the old sampler folded to zero; the texture suite passes. |
| Metal texels | A fully metal surface's diffuse-indirect is zero in the reference; the map stores zero there and `E / pi` at a partial metal. The public GPU metal test covers both cases (item 10). |
| Pass content | A synthetic dielectric probe's diffuse-indirect share is identical at one and eight glossy bounces, and a synthetic metal mirror pair shows the same: the pass contains the one-glossy incident specular. |
| Depth profile | The baker's continuation and the reference both saturate by glossy depth 2; their growth from depth 1 to 8 is consistent, within the measurement spread. |
| One-glossy level | On a synthetic probe, the baker's same-renderer value is within 1.2 per cent of the analytic single scatter; a synthetic grazing probe matches Cycles within about 6 per cent. |
| Partition | The old split's box match was a diffuse inflation, not a physical weight; retired. |
| Glossy filter | The glossy filter was on in the references used earlier this cycle; the unfiltered references change the result and are now the domain. The source values are kept with the private references. |
| Reference deficit | The reference's diffuse-indirect pass under-reports the specular-origin path, measured on a synthetic dielectric probe and recorded as a diagnostic. Its scope per scene is still to measure; the numbers are kept with the private references. |
| Diffuse face | The general closure continuation and the primary continuation reject cosine directions below the geometric face, matching the Cycles diffuse sampler. The floor-ring halo and the positive red excess are gone at the fixed validation head. |

## Remaining work, in order

Status at 23 December 2026. Items marked done are settled by the validation
and the test suite; items marked open remain verification work.

1. **Default depth. Done.** The continuation depth is a bake-description
   setting stamped in the manifest. The validation ran an explicit glossy depth
   of 8. The setting defaults to 0, the one-specular mode.
2. **Box physical level. Open.** Compute the box's physical specular content
   independently — the reference beauty image's diffuse part or an independent
   Monte Carlo — and compare it with the baker's continuation. Add the
   exact multiple-scattering bound at the box angles and keep the single and
   multiple-scatter components consistent.
3. **One-glossy target. Open.** Converge the physical value to a standard
   error of at most one per cent of its converged value, using the uniform or a
   receiver-stratified sampler, with an independent cross-check agreeing within
   the error. The current numbers are kept with the private references.
4. **Beauty proof. Open.** Reconcile the four render passes against the beauty
   image with a camera render, since the combined bake pass is unavailable.
   This classifies the reference deficit before any factor is recorded.
5. **Pass-factor table. Open.** Measure the reference's diffuse-pass factor per
   test scene — probe, box, and later the room and prop scenes — with the
   reference's own error. The measurement is independent of the beauty proof.
   Record the factors as diagnostics; do not apply them to the model.
6. **Errors. Done.** Independent-seed errors for the references and the bake's
   own standard error are reported in the validation.
7. **Acceptance run. Phase 1 parity gate passed.** The primary validation run
   is two product seeds at 1024 samples against the eight-seed 8192-sample
   Cycles reference, re-baked and analysed at the fixed validation head. Under
   the owner's acceptance rule, the matched-sample comparison against the
   eight-seed equal-sample probe was run at the fixed head (the eight-seed
   Cycles probe pages were unchanged), and the aggregate model-equality check
   passes on both references; the previously judgeable red channel-mean
   failure is gone. The Phase 1 parity gate is therefore passed under decision
   D-0011. The open items listed under Current state remain follow-ups: some
   channel-mean, per-texel and block-mean bars are reference-limited, some
   individual blocks remain judgeably off the block-mean bar, the 3 per cent
   physical-target bar is not assessed, and the analytic box acceptance waits
   on item 2.
8. **Room and prop tables. Partly done.** The clean-scene tables are measured
   at the fixed validation head against the unfiltered physical-settings
   references, with the reference's measured errors stated beside the gaps.
   Some channels are reference-limited, and the 3 per cent body bar against
   the physical target is not measured here. The pass factor (item 5) and the
   prop-scene tables remain open.
9. **Engine check. Open.** Re-derive the engine's weight on the new map content,
   render against the physical reference, and confirm the map range and
   encoding hold the physical peaks.
10. **Tests and docs. Done.** Public tests cover the physics-first content: the
    closed-box series, the one-specular default, the continuation depth, the
    diffuse-only switch, the lobe check, the geometric-face rejection on the
    general and primary bounces, and the full and partial metal texels. The
    maintainer guides state the physics-first rule and the reference
    diagnostics.
11. **Commit, adversarial review, push.** The validation report, the
    geometric-face fix and the engine fixes passed their adversarial reviews.
    This plan update waits on its own review before push.

## The production queue

1. The physical-settings prop reference.
2. A glossy-depth check on representative room and prop crops (8 against 16 and
   32) with the tail report; the chosen depth follows the saturation evidence.
3. The room sample ladder (1024, 2048, 4096, and 8192 only if needed) with the
   measured error at or below 0.25 per cent. The 8192-sample references are
   measured; the 8192 reference error is above the 0.25 per cent half-bar on
   two channels.
4. The prop reference at the proven rung.
5. The re-bakes at the converged depth, after a fresh page freeze.
6. The look review; the current maps remain for rollback; the map switches to
   the accepted physical bake when the look review passes.

## Acceptance bars

The Cycles reference is a validation check, not a target; the block gate is
informative only. The owner's acceptance rule sets the model-equality check as
the eight-seed equal-sample probe and the matched-sample comparison. At the
fixed validation head the aggregate model-equality check passes on both
references, so the Phase 1 parity gate is passed under decision D-0011. The
pass is on that recorded aggregate rule and is not a clean pass of every bar.
The bars below remain the targets.

- Estimator, physical domain, chart texels, raw: median relative error at most
  2 per cent, 99th percentile at most 5 per cent, channel means within 0.5 per
  cent of one; each bar against the reference's own measured error at half the
  bar. The 64 by 64 block gate is informative only. At the fixed head, the
  per-texel median and percentile bars and the block-mean population bar are
  reference-limited and cannot be judged; some individual blocks remain
  judgeably off the block-mean bar. Against the 8192 reference, the judgeable
  channel mean passes and the other channels are reference-limited; against
  the equal-sample probe, all three channel means are reference-limited.
- Analytical boxes: specular-zero within 0.5 per cent; specular-0.5 and the
  directional level within 1.5 per cent; the directional ratio within 0.5 per
  cent; the box total within 1.5 per cent and 0.5 per cent per face of the
  physical level.
- Room: the body within 3 per cent of the physical target, depth-matched. Not
  assessed: the physical target is not part of the reference validation, and
  the reference comparison is a validation check, not this bar.
- Cycles parity: the same scene, lights, bake settings and light-map meaning,
  with the result within the reference's measured error. Where a recorded Cycles
  artifact contributes to a gap, its measured size is stated with the gap. At
  the fixed head the aggregate result is inside the reference's measured error
  on both references; per-group status is descriptive, because the parity bar
  is aggregate.
- Encoded file: the same encoder options, zero masks and metadata; the diff
  tool's defaults. The mechanical gate passes at the fixed head.
- Determinism: the same inputs, seed and GPU give the same EXR. The 64-sample
  seed 0 band check passes at the fixed head; the 1024-sample group was not
  re-run there.

## Open risks

The validation exceptions are listed under Current state. The model and
programme risks still open are:

- The box's physical specular level is not yet computed independently; the
  implied pass factor is inferred, not measured (item 2).
- The exact multiple-scattering integral and the box bound are pending; the
  model carries the Cycles energy compensation but its check against that
  integral is open (item 2).
- The camera-render beauty proof is pending; the combined bake pass is
  unavailable (item 4).
- The pass factor's scope for the room and prop scenes is unmeasured (item 5).
- The full-look bake sets its glossy continuation depth explicitly; choosing a
  production default waits on the depth check and the look review.
- The one-glossy physical target at a standard error of one per cent or less
  remains open verification (item 3).
- The physical maps change the look at reflections; the judged-frame review is
  the acceptance gate, and the old maps remain for rollback. The look gate was
  not refreshed at the fixed head.

## Where the detail lives

- Private gate notes and measurements stay outside this repository, in a folder
  git ignores. No third-party asset, path, log or measurement enters this
  repository.
- Decision records: `docs/decisions/`.
- Commands, conventions and the other guides: this folder.
