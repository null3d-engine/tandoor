---
id: testing
title: Testing and coverage
summary: "The coverage floors, the property tests for the light model, and the weekly mutation run."
---

# Testing and coverage

Three checks run beside the ordinary test suite: line coverage with a floor for
each crate, property tests for the core invariants, and a weekly mutation run
over the core. None of them replaces a test that asserts behaviour. A test that
only executes a line does not count.

## What runs

| Check | Command | When |
| --- | --- | --- |
| Unit and integration tests | `cargo test --workspace` | Every push and pull request, on Ubuntu |
| Format and lints | `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` | Every push and pull request |
| GPU tests with an adapter required | `TANDOOR_GPU_REQUIRED=1 cargo test --workspace` | Every push and pull request, on macOS |
| GPU tests with ray queries required | `TANDOOR_GPU_REQUIRED=1 TANDOOR_RAY_QUERY_REQUIRED=1 cargo test --workspace` | Every push and pull request, on Ubuntu with lavapipe |
| Coverage floors | `cargo llvm-cov ...` then `scripts/check_coverage.py` | Every push and pull request |
| Mutation score | `cargo mutants --package tandoor-core` | Monday at 03:17 UTC, or manually |

## The time limit of a CI job

No CI job may run for more than 20 minutes. Every job sets `timeout-minutes` to
20 or less, and the Docs job runs `scripts/check_ci.py`, which fails when a job
has no limit or a higher one.

The GPU, ray-query, coverage and mutation runs need more time than that, so CI
splits each of them into parts that run side by side:

| Run | Parts | How the parts share the work |
| --- | --- | --- |
| GPU tests, coverage | 4 each | `cargo nextest run --partition slice:N/4`. N runs from 1 to 4, and each part takes every fourth test. |
| Ray-query tests | 8 | The same, with `slice:N/8`. Every eighth test goes to one part. |
| Mutation | 104 | `cargo mutants --shard N/104 --sharding round-robin`, where N runs from 0 to 103. Each part takes every 104th mutant. |

The parts of one run cover every test or mutant once. When a part comes near the
limit, add a number to the `part` list of its job; the mutation workflow also
states the number of parts in its last step. Do not raise the limit, and do not
drop a test to stay below it.

A runner can be half as fast as the next one, so a single long test can bring a
part near the limit. `.config/nextest.toml` names the slowest tests, and they
start first. Add a test there when it needs 90 seconds or more in the ray-query
job, and cut it in two when it needs more than about five minutes.
`scripts/check_ci.py` fails when an exact name there, `test(=name)`, has no test
in its test program.

## Coverage

CI measures line coverage with `cargo-llvm-cov` on stable Rust, on macOS with
Metal. The job sets `TANDOOR_GPU_REQUIRED=1` so a missing adapter fails instead
of skipping the GPU path. The job runs on macOS because Mesa's lavapipe device on
Ubuntu segfaulted (signal 11) under instrumentation at the first device test. The
Metal software path instruments cleanly, so the numbers come from a real adapter
running the software trace path.

Four parts measure the tests and keep their raw profiles. The coverage job then
builds the same programs, joins the profiles and checks the floors. It needs all
four parts, because a missing one would show tested lines as untested.

These are the floors:

| Crate | Floor | Why |
| --- | --- | --- |
| `tandoor-core` | 95% | The scene loader, description checks, light model, rasteriser, hierarchy and EXR writer run without a device. Near-total coverage is reachable. |
| `tandoor` | 90% | The facade mixes plain logic with GPU orchestration. The software path runs on CI. A few driver-failure and ray-query-only lines cannot run there. |
| `tandoor-cli` | 90% | The command line is dispatch and formatting. The integration tests run every command that needs no ray queries. The smoke report is a pure function with unit tests. |
| `tandoor-gpu` | Report only | Device setup needs a driver, and the WGSL kernel is not instrumented. The hardware-only code runs only when the runner's Metal device supports ray tracing. |
| Gated workspace | 90% | The three gated crates together. The GPU crate is not in this total, for the reason above. |

The GPU crate is reported in the table but does not fail the job. Its floor
would measure the driver, not the code.

Measured on 2026-12-10 on macOS with Metal, over the whole workspace:

| Crate | Lines | Covered | Coverage |
| --- | --- | --- | --- |
| `tandoor-core` | 3525 | 3391 | 96.2% |
| `tandoor` | 1129 | 1085 | 96.1% |
| `tandoor-cli` | 159 | 147 | 92.5% |
| `tandoor-gpu` | 1029 | 994 | 96.6% |
| Gated workspace | 4813 | 4623 | 96.1% |

The coverage job runs on the same macOS/Metal platform as the measurement above.
A hardware ray-query test may still skip when the runner's Metal device lacks
ray tracing; the software path must run. The floors, not the figures, are the
gate.

### Line coverage, not branch coverage

Stable `rustc` reports line, region and function coverage. Branch coverage
needs a nightly compiler and an extra flag, and the line gate already covers the
behaviour that the tests assert. The extra toolchain would double the CI time
for a figure that is harder to read. Use the line floors.

### Known gaps

- The WGSL kernel is not instrumented. `crates/tandoor/tests/shader_variants.rs`
  parses and validates both shader variants with naga, so a composition error
  fails without a device.
- The driver-failure branches (`NoAdapter`, `NoRayQuery`, `NoStructures`) need
  a device that cannot satisfy the request. Unit tests cover the facade's error
  mapping; the branches themselves stay uncovered.
- The coverage job runs the hardware ray-query path only when the macOS runner's
  adapter supports ray queries. The ray-query job on Ubuntu tests that path
  without measuring its coverage.
- `#[cfg(test)]` modules live in the measured files and count as covered. The
  figures are therefore a little above the whole-run numbers.

The check script treats an empty report, a gated crate with no lines, and a
report with no gated lines as failures. It has a self-test:

```sh
python3 scripts/check_coverage.py --self-test
```

### GPU tests

A GPU test that finds no device prints a skip and passes, so a broken GPU path
could hide in a green run. Two variables turn such a skip into a failure that
prints its reason:

| Variable | What must exist |
| --- | --- |
| `TANDOOR_GPU_REQUIRED=1` | An adapter and a device. A hardware ray-query test may still skip. |
| `TANDOOR_RAY_QUERY_REQUIRED=1` | An adapter with ray queries. It requires the adapter as well. |

The macOS job sets the first one, because a hosted Metal device may lack ray
tracing. The Ubuntu ray-query job sets both. It installs `mesa-vulkan-drivers`,
whose lavapipe device runs Vulkan ray queries on the CPU, so the hardware path is
tested without a graphics card. It tests one driver; it does not measure speed.

The skip functions in `tandoor_gpu` own these rules, and
`tandoor_gpu::open_ray_query_device` opens the device for the hardware half of a
test or skips that half. Each skip writes a line that starts with `skipping` and
names the test. The line goes past the test harness's capture, and CI prints the
output of passing tests too, so it is in the CI log of a passing run.

On Ubuntu 24.04, run the same tests with:

```sh
sudo apt-get install --no-install-recommends libvulkan1 mesa-vulkan-drivers
TANDOOR_GPU_REQUIRED=1 TANDOOR_RAY_QUERY_REQUIRED=1 cargo test --workspace --no-fail-fast
```

A ray-query test must not depend on a ray that grazes the silhouette of a mesh.
A watertight ray query hits a surface at an edge between two triangles that
continue across it. Where both triangles lie on one side of the edge, a ray within
float rounding of it may hit both or neither, on any driver.

### Run coverage locally

```sh
rustup component add llvm-tools-preview
cargo install cargo-llvm-cov --locked
cargo llvm-cov --workspace --json --summary-only \
  --output-path target/coverage.json \
  --ignore-filename-regex '(^|/)(tests|target|\.cargo)/'
python3 scripts/check_coverage.py target/coverage.json
```

For the annotated report:

```sh
cargo llvm-cov --workspace --html
open target/llvm-cov/html/index.html
```

The check script exits non-zero when a gated crate or the pooled total is below
its floor. It prints the table either way.

## Mutation testing

The mutation run changes one operator, constant or return value at a time and
asks whether the tests notice. A mutant that survives marks a test gap.

`.cargo/mutants.toml` scopes the run to `crates/core/src` and its folders. The glTF loader and
the file hasher are excluded: their mutants are slow, need a fixture on every
build, and mostly exercise `gltf-rs` and the filesystem rather than tandoor's
own logic. The fixture tests still cover them. The closure tables are excluded
because they hold copied numbers and no logic. A mutant there only flips the sign
of one value, and one test pins every value of all twelve tables by its digest.

The run uses the `mutants` build profile of the workspace, which optimises the
tests lightly. It cuts the time of one test run by about five. The workflow also
turns incremental builds on, because the CI toolchain step turns them off and one
tree builds again for each mutant. It also limits the address space of each
process to 6 GiB: a mutant can allocate without end, and without the limit it
stops the whole runner. Set the same limit before a local run on Linux with
`ulimit -v 6291456`. A compiler that meets the limit makes its mutant unviable,
so look for the cause when the number of unviable mutants rises.

The run tests the core package only. A facade bake takes seconds and adds
nothing to the verdict on a core mutant.

The floor is 90%:

```
score = caught / (total mutants - unviable mutants)
```

An unviable mutant does not build, so it says nothing about the tests and leaves
the denominator. A timed-out mutant stays in the denominator and is not a catch.
The last job of the workflow joins the outcomes of all parts into one score. It
fails when the score is below 90, when a part is missing or when a part did not
reach its end, and it prints each survivor with its file, line and the change it
makes. Do not lower the floor without a recorded
reason in this guide.

The checker also fails on an empty report, a report with no viable mutants, and
a cargo-mutants run that failed for an infrastructure reason (a bad argument, a
failing baseline, a broken diff). Only surviving mutants (exit 2) and timeouts
(exit 3) let the score decide. It has a self-test:

```sh
python3 scripts/check_mutation.py --self-test
```

Run it locally:

```sh
cargo install cargo-mutants --locked
cargo mutants --package tandoor-core --no-times --jobs 4
python3 scripts/check_mutation.py mutants.out/outcomes.json
```

A quick check of one file:

```sh
cargo mutants --package tandoor-core --re 'src/exr\.rs'
```

The `--file` option of cargo-mutants adds to the files of the configuration, so it
runs every file.

A survivor usually means one of three things: a missing assertion, an
equivalent mutation that changes nothing observable, or code that no test can
reach. Kill the first with a test. Mark the second and third in the configuration
or in this guide, with the reason.

### Mutants that cannot change a result

`.cargo/mutants.toml` leaves out the mutants that no test can catch, because the
changed code gives the same result. Each pattern names the change and its
function, and has the reason above it. Three rules hold for a new pattern:

- the reason is a proof, not a guess, and it holds for every valid input;
- `cargo mutants --list` with and without the pattern shows that it leaves out
  only the mutants that the reason covers;
- a change that can move a ray hit or a radiance value is never left out.

A mutant stays in the score as a survivor when its pattern would also match one
that matters, or when it can change the last bit of a value.

### Known survivors

The last job of the workflow prints the score and every survivor. These kinds
stay in the score, because a pattern for them would also leave out mutants that
matter:

| Where | Change | Why no test catches it |
| --- | --- | --- |
| `intersect_triangle` | The sign tests of the direction and of the determinant, and the zero test | The first sign only turns the winding, which the second undoes. A zero returned before. |
| `light_tree_importance`, `differential_dudv`, `closest_barycentric`, `uv_point_segment_distance` | `<` to `<=` and similar | Both branches give the same value at the limit, or the limit cannot occur. |
| `should_split` | The last `<` to `<=` | The least cost is only set below the cost of the whole run. |
| `flat_scene`, `later_charts_near`, `widen_dd_scaled`, `nearest` | A limit | The equal case cannot occur, or an earlier line takes it. |
| `light_contribution` | `\|\|` to `&&` in the first check | A later check drops the same lamp, so the light is zero either way. |
| `clip_half_plane` | `*` to `/` with the sign | The sign is 1 or -1. |
| `area_width_axis` | The sign of the fallback normal | A normal and its opposite have the same plane. |
| `cluster_select_emitter` | The sign of a marker | The first lamp with a weight is always taken. |
| The mip level functions | The sign of the bias beside `-1e30` | The bias is lost in the rounding. |
| `fresnel_iridescence_channel_dielectric`, `thin_glass_fresnel` | The sign of a cosine, and `*` to `/` with a phase factor | The Fresnel terms use the square or the size of the cosine. The factor is 1 or -1. |
| `fresnel_iridescence_channel_dielectric`, `fresnel_iridescence_channel_conductor` | `<` to `<=` at a film of 1 nm | The blend has a weight of one there, so only rounding can differ. |
| `random_walk_coefficients`, `sheen_setup`, `sample_uniform_disk` | `<` to `<=` and similar | The branch gives the same value at the limit, or a later test drops the lobe. |
| `MicrofacetBsdf::eval`, `MicrofacetBsdf::sample` | The limits of the index and of a cosine, the sign of a half vector, and `*` to `/` in a sign test | The value is zero at a cosine of zero, no float32 index meets the other limit, or the terms use the size and the sign alone. |
| `oren_nayar_intensity`, `ggx_sample_vndf`, `dipole_alpha_prime` | A limit, or the sign of the smallest float | Only an exact coincidence of rounding meets it. |
| `safe_normalize_fallback`, `make_orthonormals_tangent`, `ensure_valid_specular_reflection`, `valid_reflection_normal` | A limit, or an early return | A computed length does not meet the limit, and the code below returns the same normal. |
| `ggx_glass_energy` | `1.0 / ior` to `1.0 * ior` | The table coordinate is the same for an index and its inverse. |
| `PrincipledClosure::evaluate_at_wavelength` | `>` to `>=` at the film limit | The index of the film is read only above the limit. |
| `sample_anisotropic_chain`, `primary_footprint_weights` | The order of a sum, a last factor, one more unused random number | Only the last bit can change. |
| `libcxx_nth_element`, `part_ties`, `chart_labels`, `uv_islands`, `intersect_excluding` | A step of a loop | The loop never ends, so the mutant times out. |

A survivor of another kind is a test gap.

### Timeouts and a loaded machine

The timed-out and unviable builds are reported separately. A timed-out mutant
stays in the denominator and is not a catch, so a hanging traversal lowers the
score. The configuration allows a tenfold test timeout. The core suite has a
million-sample light test, and a shared or loaded machine can stretch it; a
tighter bound reports slow runs as timeouts. Run the gate on a quiet machine. On
a shared Mac under a load average near 40, eight of the first 115 mutants timed
out with no misses: the test suite was starved, not the mutant caught. The
workflow runs on a dedicated runner.

## Property tests

`crates/core/tests/invariants.rs` uses `proptest` to check the invariants that
the analytic tests state only at a few points. The case counts are bounded so
the whole file runs in a fraction of a second.

| Invariant | Test |
| --- | --- |
| Spot attenuation stays in [0, 1], is 1 inside the cone, 0 outside it, and never falls as the angle closes | `spot_attenuation_stays_in_the_unit_interval`, `spot_attenuation_is_monotone_in_the_cone` |
| The range window stays in [0, 1], never rises with distance, is 1 at zero, and is 0 at and beyond the cut | `the_range_window_is_unit_and_non_increasing` |
| The indirect clamp leaves a small value alone, keeps the magnitude at or below the limit, and scales all channels by one factor | `the_clamp_scales_the_whole_colour` |
| A BVH traversal finds the same nearest triangle and distance as a brute-force test over the same rays | `the_hierarchy_finds_the_brute_force_nearest_hit` |
| The EXR writer and reader round-trip finite f32 values bit for bit, including tiny and huge ones | `the_exr_round_trips_finite_values` |
| A texel holds barycentrics inside its triangle, a covered texel holds the centre, a sub-sample or the triangle centroid, and a centre inside the chart is always covered | `a_texel_holds_barycentrics_inside_its_triangle` |
| Selection densities sum to one, and a light with no weight is never chosen | `selection_densities_sum_to_one_and_skip_dark_lights` |

Deterministic checks sit beside the properties. They pin the empty hierarchy,
the split axis for x, y and z, the shared-edge and vertex hits, the
zero-direction and slab-boundary rays, the face winding, and the width side of an
area light for each way that it can point.

Two real faults came from these tests. The raster property first found that a
texel whose centre was inside a chart could be missed when all four sub-samples
fell outside; the rasteriser now tests the centre first. It then found that the
sub-texel centroid fallback claimed a texel for a chart larger than one texel;
the fallback now has the sub-texel guard. The vertex and far-boundary tests
found that the box cull produced NaN when a zero direction component met an
origin on a slab edge; the hierarchy now keeps a parallel slab only when the
origin is inside, with a small tolerance.

When a property fails, the test prints the smallest input that fails and writes
it to `crates/core/tests/invariants.proptest-regressions`. Keep that file. It
replays the case after a fix.

## Before a commit

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Coverage and mutation are slower. Run them when you change the core model, the
rasteriser, the hierarchy, the EXR writer or the description checks.
