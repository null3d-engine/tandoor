# Changelog

All notable changes to tandoor are recorded in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
the project follows [Semantic Versioning](https://semver.org/). While the
version is below 1.0, a minor version may carry breaking API changes.

## [0.1.0] - 2026-12-26

The first public release. The workspace version is 0.1.0, and the four crates
`tandoor-core`, `tandoor-gpu`, `tandoor` and `tandoor-cli` are published
together.

### Added

- **Physical light transport.** Traces direct and indirect light on glTF
  scenes with the Cycles 5.3 Principled closure stack: base colour, metallic
  and roughness, specular, transmission with thin-wall and closed-glass
  closures, subsurface, coat, sheen, thin film and emission. It includes
  multi-scatter GGX, a light tree with multiple importance sampling, sphere and
  rectangle area-light sampling, specular continuation, indirect clamping, the
  sixteen-crossing transparent limit and deterministic per-texel sampling.
- **Scene and description inputs.** Loads glTF 2.0 and GLB scenes, bake
  descriptions in schema version 0, pages up to 4096 x 4096, light groups,
  material overrides, scene units, optional source hashes and the associated
  validation.
- **Lights.** Point, spot, sun and area lights with Blender-matching watt
  energy, colour, radius, spot cone and blend, range, shadow flag, bake-only
  lights and shadowless surfaces.
- **Textures and alpha.** Base colour, metallic-roughness, emissive and
  extension maps; transforms and wrap modes; four filter modes with
  footprint-aware mip selection; eight-bit texture storage; alpha coverage and
  transparent light transport.
- **Outputs.** A 32-bit float linear radiance EXR in E/pi, an optional
  direction EXR, and a JSON manifest that records inputs, page, audit,
  calibration, settings, counts, footprint results and timings.
- **Audit and diagnostics.** Chart overlap, margin, UV-set, coverage,
  non-finite radiance and footprint-ring checks; a chart mask; a per-texel
  raster record; a footprint distance histogram; row-band diagnostic tracing;
  progress and cancellation.
- **Tooling.** The `tandoor` command with `devices`, `smoke`, `validate`,
  `probe`, `bake` and `mask`, plus the workspace parity-comparison tool
  `tandoor-parity` (not published to crates.io).
- **Library crates.** `tandoor-core` for scene, description, raster, EXR and
  manifest code without a GPU dependency; `tandoor-gpu` for the wgpu device,
  acceleration structures and tracers; `tandoor` for the public bake API that
  exposes no wgpu types; and `tandoor-cli` for the command.
- **Release distribution.** GitHub release archives for macOS (Apple silicon),
  Linux (x86_64) and Windows (x86_64), each with the binary, licences, README,
  changelog and SHA-256 checksums; crates.io packages in dependency order.

### Performance

The release includes tracing, sampling and scene-loading work. This changelog
makes no unmeasured speed claims. Performance is measured on the public demo
fixture, and the device, settings, load readings and results are recorded on
the [performance page](docs/reference/performance.md).

### Notes

- No denoiser ships. The raw page stays the default and the parity path
  ([D-0021](docs/decisions/0021-denoise-direction.md)). `settings.denoise` is
  accepted, the manifest records `denoise: false`, and a warning states that no
  denoiser runs.
- The published output is linear EXRs and a manifest. Engine-specific encoding
  and runtime behaviour stay with the consumer.

[0.1.0]: https://github.com/null3d-engine/tandoor/releases/tag/v0.1.0
