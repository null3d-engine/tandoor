---
id: getting-started/install
title: Install
summary: "Build the tandoor command from source."
---

# Install

Build tandoor from source with stable Rust:

```sh
git clone https://github.com/null3d-engine/tandoor
cd tandoor
cargo build --release
```

The binary is `target/release/tandoor`. The npm packages and release archives are
not published yet.

## Check the GPU

```sh
tandoor devices
```

The line for the adapter says whether it supports ray queries, and prints the
buffer and acceleration-structure limits. On an adapter with ray queries it
reports `ray query: true`.

## Check the hardware path

```sh
tandoor smoke
```

It builds a triangle's bottom-level and top-level acceleration structures, traces
one ray in a compute shader, and reads the hit back. A hit prints the adapter, the
backend and the barycentrics. A miss is an error.

## Requirements

- Any GPU with Vulkan, DirectX 12 or Metal for the software path, which needs no
  ray-query feature.
- Hardware ray queries: Metal on macOS 15 or newer with an Apple M3-class GPU or
  newer; Vulkan on Linux and Windows; DirectX 12 on Windows.
- No GPU is needed for the schema and rasteriser tests.
