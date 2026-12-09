---
id: cli
title: Command line
summary: "The tandoor commands: devices, smoke, validate, probe and bake."
---

# Command line

```sh
tandoor <command>
```

## `devices`

Lists every wgpu adapter, whether it supports ray queries, and the limits that
matter: buffer size, storage binding size, BLAS primitives and TLAS instances.

## `smoke`

Builds a triangle's acceleration structures, traces one ray in a compute shader,
and reads the hit back. It is the smallest proof that this machine's hardware
path works.

## `validate <bake>`

Reads a bake description and checks its references and ranges. It prints the
page, light and group counts.

## `probe <scene> <bake>`

The Phase 0 measurement command. It lands with the rasteriser and the tracer.

## `bake <scene> <bake>`

The full bake. It lands in Phase 1.

## Exit codes

0 for success. A non-zero code for a bad input, a failed device, a failed
validation or a failed bake. The message names the file and the fault.
