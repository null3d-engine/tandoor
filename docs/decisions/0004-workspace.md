# D-0004: Workspace layout

- Date: 2026-12-10
- Status: accepted

## Decision

The Rust workspace has four crates:

- `tandoor-core`: scene input, bake description, texel rasteriser, light table,
  EXR writer and manifest.
- `tandoor-gpu`: the wgpu device, acceleration structures, hardware and software
  tracers, and the mapping from the core light table to the records the shader
  reads.
- `tandoor`: the public library facade and its one bake operation.
- `tandoor-cli`: the `tandoor` binary.

Decision D-0014 fixes the boundary between these crates.

## Reason

The core crate stays free of wgpu, so the schema, rasteriser and file writers
test without a GPU. The GPU crate owns the device and the kernels. The split
survives Phase 1 without a rewrite.
