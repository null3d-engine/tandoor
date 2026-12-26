# Phase 2 program

Living document, updated 25 December 2026. It defines the work after the Phase 1
parity gate: carry-over verification, denoise, speed and the public deliverables.
The Phase 1 program, acceptance bars and settled map content are in the
[implementation plan](implementation-plan.md). Decision D-0011 governs the
order.

## Entry condition

- The Phase 1 parity gate passed on 23 December 2026 under decision D-0011, on
  the owner's recorded acceptance rule: the eight-seed equal-sample probe and
  the matched-sample comparison.
- Under D-0011, denoise, speed work and the public deliverables may start. The
  parity bar and physics-first rules still apply to every change.
- Private evidence stays outside this repository. No private measurement, hash,
  path, log, scene name or material name enters this guide or any public page.

## Carry-over items

Phase 1 left these items open or not refreshed. Phase 2 tracks them all; they
do not change the passed gate result. Reference-limited bars and descriptive
per-group exceedances stay recorded as reference-precision properties, not work
items. The open remaining work in the [implementation plan](implementation-plan.md)
— the physical-target measurements (box physical level, one-glossy target,
beauty proof, pass-factor table), the engine check and the production queue —
stays in that plan and is cited where it gates a Phase 2 item below.

1. **Full determinism group at the merged main head. Done.** Only a 64-sample
   band check ran at the fixed validation head, and the full 1024-sample group
   ran on an earlier binary. The group was re-run at the merged main head:
   three fresh runs in separate processes gave identical map bytes. The run
   took place on a loaded shared machine rather than a quiet machine.
   Determinism does not depend on load, and the Phase 2 lead accepted the
   deviation for the determinism result. The quiet-machine timing gap stays
   open and is not needed for items 1 and 2. The run's wall times are not
   quiet-machine figures, and no timing claim uses them.
2. **Merged-head per-texel and auxiliary diagnostics. Done.** Per-texel and
   auxiliary diagnostics were measured at the fixed validation head, and a
   paired head-delta probe bounded the aggregate difference, but the heads are
   not texel-equivalent. The diagnostics were refreshed on fresh merged-head
   pages from one 1024-sample product pair plus the diffuse-control page: block
   gate, firefly counts, exact residuals, encoded gaps and caustic share. Every
   diagnostic bar and status is unchanged from the fixed head and the frozen
   allowance is untouched. The unchanged exceedances remain recorded: the
   informative equal-sample block gate is above its frozen allowance. At the
   equal-sample probe all three channel-mean bars are reference-limited at that
   reference's precision. Only the encoded-gate comparison against the
   eight-seed 8192-sample reference is judgeable on one channel, and that
   reference's own error is above the half-bar on two channels. The per-texel
   and block bars also remain reference-limited.
3. **Not-refreshed checks. Partly done.** The one-specular baseline pair, the
   crop ten-run row-band check, the residual profile and the site and fixture
   pages were not re-run at the fixed validation head. At the merged main head,
   the one-specular baseline pair was re-baked and its provenance and manifest
   checks pass. The baseline bias reading against the reference shifted from
   the older reading because the old baseline pair predated the accepted
   geometric-face fix. A diagnostic recomputation of the allowance from the
   refreshed pair sits above the frozen allowance on the flag count; the frozen
   allowance is unchanged and the product gate stays inside it. The block gate
   stays informative. The crop ten-run row-band check passed: repeated runs
   gave identical map bytes, the traced band matches the full page bitwise,
   and rows outside the traced band are zero. The residual profile and the site
   and fixture pages remain to refresh; the site and fixture pages go with the
   public deliverables. Cost: medium. It needs the residual profile and the
   page refresh.
4. **Physical-target body bar and look gate.** The 3 per cent body bar is
   defined against the physical target, not the Cycles reference, and is not
   assessed. The look gate was not refreshed at the fixed head. Assess the body
   bar against the physical target and run the look review on the physical
   maps. Cost: medium. It needs the open physical-target measurements in the
   implementation plan and a review.
5. **Firefly noise level against the reference. Done.** The product pages have
   more firefly-rule replacements than the reference and companion pages. The
   noise level was measured at equal samples with zero-mean estimators that
   are insensitive to a mean shift. The noise measurement is a reading of
   noise, not of bias. On the main estimators the product noise is not higher
   than the equal-sample reference. A block-mean seed summary compares unequal
   seed counts and is not a noise-level reading, and the aggregate page-sum
   result rests on one product pair inside the spread across the equal-sample
   reference seed pairs, so the ratio is tail-driven. The higher firefly-rule
   replacement count is a page-layout effect at chart edges: the rule sees
   out-of-chart zeros as neighbours on the product page, while the Cycles
   pages carry a bake margin. Controlled page-layout checks support the cause
   in direction and order of magnitude. It is not higher sampling noise. Mean
   bias was not changed or re-assessed. Cost: medium. It used existing pages
   and analysis tools.
6. **Judgeably off blocks and block-gate flags. Cause investigated; residual
   open.** At the equal-sample probe, individual 64 by 64 blocks remain
   judgeably off the 0.5 per cent block-mean bar on the accepted half-bar
   rule. The informative equal-sample block-gate flag count is also above the
   frozen allowance; the 8192 primary block gate is inside it. The block gate
   stays informative and the allowance stays untouched. The cause
   investigation is done and reviewed. The non-model parts are accounted for.
   The equal-sample probe sitting slightly below the eight-seed 8192-sample
   reference at block level explains part of the gap, with further
   contributions from selection effects and reference-precision tails. The
   blocks are smooth, low-gradient and not tied to specular, boundary, caustic
   or fixture features. A small, seed-consistent diffuse residual remains
   open, robust on one channel and weak or split-dependent on the others. No
   blind code fix was made. The next step is a controlled same-domain diffuse
   probe to separate engine bias from reference deficit, then a fix only with
   a paired output check and a fresh bias gate. Do not dismiss judgeably off
   blocks as sampling noise, and do not tune a threshold or the allowance.
   Cost: the controlled probe is cheaper than the full evidence refresh that
   any fix needs; any model or sampling fix re-opens the bias gate.
7. **Fixture emissive gap (owner-ruled).** The validation fixtures carry
   emissive materials that emit at indirect hits while the reference set
   silences their emission. The owner recorded this as a known gap for now and
   keeps an override plan for a future re-freeze. The override zeroes the
   emissive colour and strength on those fixture materials and then re-freezes
   the descriptions, references and manifests. Close the gap by applying the
   override and re-freezing the validation set, or record an owner decision
   that keeps it out of Phase 2. Cost: high when closed. It invalidates the
   frozen descriptions, manifests and determinism proof.
8. **Two deferred code nits.** The engine review deferred a stale shader comment
   and an unused shader uniform, because a WGSL edit could change Metal codegen
   rounding. Fix both. Either combine them with the next accepted shader change
   or make one change with a paired output check and fresh validation evidence.
   Cost: low, plus the cost of the evidence refresh.

## Denoise workstream

**Goal.** Use fewer samples for release bakes while the unbiased-input bias gate
stays measured without a denoiser, as D-0011 requires. The owner closed the
workstream on 23 December 2026: no denoiser ships. A lower-sample tier is
future work only and needs the direct/indirect split guide first.

**Decision (owner, 23 December 2026).** The 1024-sample raw page stays the
default and parity path. No denoiser ships, and no accuracy, edge or tail bars
are waived. The evaluated deterministic CPU geometry-guided linear À-Trous
prototype, with a symmetric footprint and alpha-times-presence demodulation,
improved the median error at lower sample counts but missed the absolute
per-texel median accuracy bar at every tested sample count. It also failed
the contact-shadow, high-gradient edge, halo and tail bars. It is not shipped
as the default or as a lower-sample quality path, and its evaluation is
private evidence. If a lower-sample denoise tier is later required, a
direct/indirect split guide comes first; that needs shader work and a paired
output check. See D-0021.

**Candidates to evaluate.** The evaluation is closed and no filter is shipped.
Any future evaluation compares these candidates against the decision criteria:

- An edge-aware filter, such as À-Trous, wavelet or cross-bilateral filtering,
  guided by the page's texel geometry: chart or island identity, world
  position and local footprint, geometric and shading normals, the material
  and the map's own primary modulation, alpha times full-metal presence. The
  map stores incident E/pi with no primary surface albedo, so albedo
  demodulation does not apply: divide by alpha times presence before filtering
  and reapply it after. Material and roughness guides are not primary
  modulations of E/pi.
- Any other spatial filter that meets the constraints below.

**Decision criteria.** A future evaluation compares candidates on noise
reduction at equal sample count, the bias or drift the filter introduces
(denoised output against the undenoised input and the reference; the bias gate
itself is always measured on the undenoised output), edge, seam and
contact-shadow preservation, cost per page, determinism and cross-GPU
repeatability, and simplicity and fit with the engine-agnostic boundary. A
future evaluation rejects a filter that only moves the result closer to Cycles
sums. Cycles is a reference, not a target.

**Design constraints.**

- The denoiser is an explicit post-process after the unbiased radiance EXR. It
  is never silently mixed into the radiance estimator. The raw page stays
  canonical and byte-identical at `<stem>.exr`; a denoised result is written
  separately at `<stem>-denoised.exr`, and the bias and parity gates stay
  denoise-off.
- The manifest records whether denoise was applied and its settings. Today
  `settings.denoise` is accepted but no denoiser runs, and the manifest records
  `denoise: false` with a warning. If a denoiser is later approved, change both.
- The denoiser is deterministic across runs, and across GPU hardware where
  possible, under the same inputs, seed and GPU.
- The baker stays engine- and game-agnostic. No engine-specific behaviour enters
  the filter or its defaults. Look and quality gates apply.
- A denoiser hides bias. The bias gate is always measured without it.

**Evaluation method.** If the owner reopens the workstream, use a sample ladder
on the public demo fixture and the validation scene; the validation evidence
stays private. Measure reference error and bias without denoise at each rung.
Measure noise reduction, view the denoised pages in the look review, repeat the
denoise stage and confirm the same bytes, and confirm that the denoised
aggregate does not drift beyond the bias gate.

**Risks.** If the owner reopens the workstream, over-smoothing loses fine light
detail and contact shadows. A filter can blur across chart seams, UV islands
or material boundaries, and guides can be wrong at mirrored or stretched
charts. Denoise results can differ across GPUs, and a denoise win can hide an
estimator regression. The geometry, alpha and presence guides already exist in
the raster and scene data in memory after tracing, so a geometry-guided filter
needs no new GPU buffers. A direct/indirect split or per-texel variance guide
needs shader work and a paired output check.

**Exit criteria.** The workstream is closed by the owner's decision (D-0021):
the 1024-sample raw page stays the default and parity path, and no denoiser
ships. A future selected approach needs a measured sample-count reduction, a
passing undenoised bias gate, determinism evidence, a closed look review,
manifest and documentation updates, tests and a closed adversarial review. Any
future denoiser also needs a decision record for the denoised product contract
(raw canonical, separate denoised output, gate refusal, denoise-off bias check
at the selected rung), and the raw page at the selected rung validated
denoise-off against the reference before the denoised product is signed off.

## Speed workstream

**Goal.** Reduce wall time per page and per sample so release bakes are
practical. The README already claims a large speed advantage over Blender. The
claim needs a repeatable benchmark on the public demo fixture, not just the
earlier demo scene.

**Measurement protocol.**

- Use the public demo fixture (`fixtures/demo/`, generated by
  `scripts/scenes/demo_room.py`). Fix the page side, sample count, bounce
  settings and other description values.
- Report rays per second and wall time. Record the device, backend, driver,
  build, commit and settings.
- Isolate machine load: run under the repository's quiet-machine gate, exclude a
  warm-up run, take repeated timed runs, and report the median, the range and
  the observed load.
- Put only public-fixture measurements in the repository.

**Directions to profile first.** Measure before changing anything:

- ray-query launch and batch overhead, and the number of sample dispatches;
- occupancy and register pressure in the trace shader;
- path-loop data layout and memory traffic;
- shader specialization and pipeline compile cost;
- wavefront against megakernel organisation;
- early path termination and throughput, with no change to the expected value;
- work scheduling across bands and pages.

**Correctness rule.** Each optimisation keeps the output deterministic and
unchanged. Prove it with a paired output check against the current build: bitwise
where possible, and otherwise within the measured paired bounds for that change,
with fresh validation evidence. Several acceptance bars are reference-limited or
unassessed, so they are not a substitute for the paired bound. All CI jobs must
pass, including the Metal runner. Run the full test suite and show no accuracy
regression. Any change to the estimator or sampling re-opens the bias gate and
the validation evidence requirements.

**Risks.** The GitHub runner's paravirtual Metal compiler has a compile budget.
The validated trace shader does not compile there without scene-feature
specialization, and every source reduction tested that made the runner compile
changed Metal floating-point codegen by about one ULP on a subset of pixels; on
the validation scene at 64 samples most kept texels differed. A shader,
specialization or wavefront change can therefore break the Metal CI jobs or
change the output beyond a bitwise check. Such a change must pass the Metal CI
jobs and a paired output check, bitwise where possible and otherwise within
measured paired bounds with fresh validation evidence and adversarial review.

**Exit criteria.** A repeatable public-fixture benchmark table in the
[performance reference](../docs/reference/performance.md), with device, settings
and load stated; each accepted optimisation passes the paired output check, the
full test suite and the accuracy check; all CI jobs pass, including the Metal
runner; a closed adversarial review.

## Public deliverables workstream

**Goal.** Make the parity result, the speed and the product ready for public
users. Keep every claim public-safe and reproducible.

- **Release and versioning.** Publish the packages and release archives, and
  keep the version and changelog records current.
- **Published docs refresh.** Update the feature reference, parity status,
  fidelity limits and performance reference. Replace the no-denoiser limit when
  a denoiser ships. Align the README claims with the measured benchmark.
- **Demo scene and look review.** Bake the current public demo fixtures
  (`fixtures/demo/` and `fixtures/home/`), review the site's day and night looks
  on the home room, and regenerate site assets and pictures from scripts.
- **Launch-facing material.** Keep the README, overview page and gallery
  consistent with the measured results.

Every published figure comes from the public demo fixtures or another public
source. No private measurement, hash, path, log or scene name enters a published
page.

**Exit criteria.** The release is published; the docs, README and performance
table state measured results; the demo look review is closed; the privacy check
and docs check pass.

## Order and gates

Suggested order:

1. Carry-over items 1 and 2: done. The determinism group and the merged-head
   diagnostics refresh closed the Phase 1 evidence gap and gave the baseline
   that Phase 2 changes are measured against.
2. The remaining carry-over items 4, 6, 7 and 8 and the residual profile in
   item 3 run before or alongside the public deliverables. The site and fixture
   page refresh in item 3 goes with the public deliverables. The code nits
   combine with the next accepted shader change. The fixture emissive gap is
   scheduled only if the owner chooses to close it.
3. Speed profiling starts against that baseline. Denoise work is closed by
   D-0021; a lower-sample tier starts only if the owner later reopens it with
   the direct/indirect split guide.
4. Public deliverables, including the site and fixture page refresh in item 3,
   after the other carry-over checks and the speed results are settled, so the
   published pages state final features and figures.

Rules for every change:

- **The bias gate moves with the estimator.** Any estimator or sampling change
  re-opens the bias gate and its validation evidence requirements. Measure it
  without the denoiser.
- **Adversarial review closes every change.** Nothing is accepted or pushed
  before the review verdict (rule 2).
- **Determinism and boundaries hold.** Keep the bitwise EXR rule for the same
  inputs, seed and GPU (rule 10) and the engine-agnostic output boundary
  (rule 8).
- **Close fundamental gaps without calibration.** Close the gap with a model or
  sampling fix. Do not calibrate, compensate, fit a scale to Cycles sums or
  tune an allowance to pass a check (rule 11).
- **The full test suite passes** at the change head, and private evidence stays
  out of the repository.

A workstream is complete when its exit criteria above are met and its adversarial
review is closed.
