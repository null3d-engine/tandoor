# D-0004: Workspace layout

- Date: 2026-12-10
- Status: accepted

## Decision

The Rust workspace has three crates:

- `tandoor-core`: scene input, bake description, texel rasteriser, light table,
  EXR writer and manifest.
- `tandoor-gpu`: the wgpu device, acceleration structures, hardware and software
  tracers.
- `tandoor-cli`: the `tandoor` binary.

## Reason

The core crate stays free of wgpu, so the schema, rasteriser and file writers
test without a GPU. The GPU crate owns the device and the kernels. The split
survives Phase 1 without a rewrite.
