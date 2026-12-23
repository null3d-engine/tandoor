# Phase 2 programme

Living document, updated 23 December 2026. It defines the work after the Phase 1
parity gate: carry-over verification, denoise, speed and the public deliverables.
The Phase 1 programme, acceptance bars and settled map content are in the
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

Phase 1 left these items open or not refreshed. Phase 2 closes them early. They
do not change the passed gate result.

1. **Full determinism group at the merged main head.** Close this first. Only a
   64-sample band check ran at the fixed validation head. The full 1024-sample
   group ran on an earlier binary. Re-run the group at the merged head and
   record the result. Cost: high. It takes three full pages, run one after
   another on a quiet machine.
2. **Merged-head per-texel and auxiliary diagnostics.** Per-texel and auxiliary
   diagnostics are measured at the fixed validation head. A paired head-delta
   probe bounds the aggregate difference, but the heads are not
   texel-equivalent. Refresh the diagnostics with one fresh 1024-sample pair at
   the merged head: block gate, firefly counts, exact residuals, encoded gaps
   and caustic share. Cost: high. It takes two full pages and the analysis.
3. **Physical-target body bar and look gate.** The 3 per cent body bar is
   defined against the physical target, not the Cycles reference, and is not
   assessed. The look gate was not refreshed at the fixed head. Assess the body
   bar against the physical target and run the look review on the physical
   maps. Cost: medium. It needs the open physical-target measurements and a
   review.
4. **Firefly noise level against the reference.** The product pages have more
   firefly-rule replacements than the reference and companion pages. This is a
   noise reading, not a bias reading. Measure the noise level at equal samples
   and record the result. Cost: medium. It uses existing pages and analysis
   tools.
5. **Equal-sample block-gate flag count.** The informative equal-sample block
   gate flag count is above the frozen allowance. The owner ruling keeps the
   block gate informative and the allowance untouched. Find the cause of the
   remaining flags, or show that they come from sampling noise. Do not tune a
   threshold or the allowance. Cost: low to medium. It is analysis on measured
   pairs.
6. **Two deferred code nits.** The engine review deferred a stale shader comment
   and an unused shader uniform, because a WGSL edit could change Metal codegen
   rounding. Fix both. Either combine them with the next accepted shader change
   or make one change with a paired output check and fresh validation evidence.
   Cost: low, plus the cost of the evidence refresh.

## Denoise workstream

**Goal.** Use fewer samples for release bakes while the unbiased-input bias gate
stays measured without a denoiser, as D-0011 requires. A later sign-off may use
fewer samples with the denoiser once the bias gate has passed.

**Candidates to evaluate.** No filter is settled yet. Evaluate these candidates
against the decision criteria:

- An edge-aware filter, such as À-Trous, wavelet or cross-bilateral filtering,
  guided by the page's texel geometry: world position, geometric normal,
  material and albedo. Use albedo demodulation: divide by albedo before
  filtering and multiply after.
- Any other spatial filter that meets the constraints below.

**Decision criteria.** Compare candidates on bias measured on the undenoised
output against the reference, noise reduction at equal sample count, edge, seam
and contact-shadow preservation, cost per page, determinism and cross-GPU
repeatability, and simplicity and fit with the engine-agnostic boundary. Reject
a filter that only moves the result closer to Cycles sums. Cycles is a
reference, not a target.

**Design constraints.**

- The denoiser is an explicit post-process after the unbiased radiance EXR. It
  is never silently mixed into the radiance estimator, and the unbiased output
  stays available for the bias gate and parity checks.
- The manifest records whether denoise was applied and its settings. Today
  `settings.denoise` is accepted but no denoiser runs, and the manifest records
  `denoise: false` with a warning. Change both when a denoiser lands.
- The denoiser is deterministic across runs, and across GPU hardware where
  possible, under the same inputs, seed and GPU.
- The baker stays engine- and game-agnostic. No engine-specific behaviour enters
  the filter or its defaults. Look and quality gates apply.
- A denoiser hides bias. The bias gate is always measured without it.

**Evaluation method.** Use a sample ladder on the public demo fixture and the
validation scene; the validation evidence stays private. Measure reference error
and bias without denoise at each rung. Measure noise reduction, view the denoised
pages in the look review, repeat the denoise stage and confirm the same bytes,
and confirm that the denoised aggregate does not drift beyond the bias gate.

**Risks.** Over-smoothing loses fine light detail and contact shadows. A filter
can blur across chart seams, UV islands or material boundaries, and guides can
be wrong at mirrored or stretched charts. Denoise results can differ across
GPUs, and a denoise win can hide an estimator regression. The guide buffers need
per-texel geometry and material data that the radiance path does not write
today.

**Exit criteria.** A selected approach, or a recorded decision not to ship one,
with a measured sample-count reduction, a passing undenoised bias gate,
determinism evidence, a closed look review, manifest and documentation updates,
tests and a closed adversarial review.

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
where possible, and within the acceptance bars where codegen rounding differs.
Run the full test suite. Show no accuracy regression. Any change to the
estimator or sampling re-opens the bias gate and the validation evidence
requirements.

**Exit criteria.** A repeatable public-fixture benchmark table in the
[performance reference](../docs/reference/performance.md), with device, settings
and load stated; each accepted optimisation passes the paired output check, the
full test suite and the accuracy check; a closed adversarial review.

## Public deliverables workstream

**Goal.** Make the parity result, the speed and the product ready for public
users. Keep every claim public-safe and reproducible.

- **Release and versioning.** Publish the packages and release archives, and
  keep the version and changelog records current.
- **Published docs refresh.** Update the feature reference, parity status,
  fidelity limits and performance reference. Replace the no-denoiser limit when
  a denoiser ships. Align the README claims with the measured benchmark.
- **Demo scene and look review.** Bake the current public demo fixture, review
  the day and night looks, and regenerate site assets and pictures from scripts.
- **Launch-facing material.** Keep the README, overview page and gallery
  consistent with the measured results.

Every published figure comes from the public demo fixture or another public
source. No private measurement, hash, path, log or scene name enters a published
page.

**Exit criteria.** The release is published; the docs, README and performance
table state measured results; the demo look review is closed; the privacy check
and docs check pass.

## Order and gates

Suggested order:

1. Carry-over determinism group and merged-head diagnostics refresh. They close
   the Phase 1 evidence gap and give the baseline that Phase 2 changes are
   measured against.
2. Denoise prototypes and speed profiling in parallel. Both start against that
   baseline.
3. Public deliverables, after the denoise and speed results are settled, so the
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
- **No fitted scales or tuned thresholds.** Do not fit a model to Cycles sums or
  move an allowance to pass a check (rule 11).
- **The full test suite passes** at the change head, and private evidence stays
  out of the repository.

A workstream is complete when its exit criteria above are met and its adversarial
review is closed.
