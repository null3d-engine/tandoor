---
id: getting-started/install
title: Install
summary: "Install the tandoor command from a release archive or cargo, and check the GPU."
---

# Install

tandoor 0.1.0 comes as release archives for three platforms, four crates on
crates.io, and the source in this repository.

## Release archives

Download the archive for your platform from the
[v0.1.0 release](https://github.com/null3d-engine/tandoor/releases/tag/v0.1.0):

| Platform | Archive | Requirements |
| --- | --- | --- |
| macOS (Apple silicon) | [tandoor-0.1.0-aarch64-apple-darwin.tar.gz](https://github.com/null3d-engine/tandoor/releases/download/v0.1.0/tandoor-0.1.0-aarch64-apple-darwin.tar.gz) | macOS 15 or newer. Hardware ray queries need an Apple M3-class GPU or newer; the software path runs on any Metal GPU. |
| Linux (x86_64) | [tandoor-0.1.0-x86_64-unknown-linux-gnu.tar.gz](https://github.com/null3d-engine/tandoor/releases/download/v0.1.0/tandoor-0.1.0-x86_64-unknown-linux-gnu.tar.gz) | A Vulkan GPU. The archive is built on Ubuntu 24.04 and needs glibc 2.39 or newer. |
| Windows (x86_64) | [tandoor-0.1.0-x86_64-pc-windows-msvc.zip](https://github.com/null3d-engine/tandoor/releases/download/v0.1.0/tandoor-0.1.0-x86_64-pc-windows-msvc.zip) | A DirectX 12 GPU. Hardware ray queries need DirectX 12 ray tracing support. |

Each archive holds a folder named after the archive. The folder contains the
`tandoor` binary, `LICENSE-APACHE`, `LICENSE-MIT`, `THIRD-PARTY-NOTICES.md`,
`README.md` and `CHANGELOG.md`.

Unpack an archive and list the devices:

```sh
tar -xzf tandoor-0.1.0-aarch64-apple-darwin.tar.gz
./tandoor-0.1.0-aarch64-apple-darwin/tandoor devices
```

On Windows, extract the zip and run `tandoor.exe` from the extracted folder.

### Verify the download

Each release has a
[SHA256SUMS](https://github.com/null3d-engine/tandoor/releases/download/v0.1.0/SHA256SUMS)
file with one SHA-256 hash for each archive. Put it beside the downloaded
archives and check them:

```sh
sha256sum -c SHA256SUMS
```

On macOS use `shasum -a 256 -c SHA256SUMS`. On Windows, compare
`Get-FileHash -Algorithm SHA256 <archive>` with the archive's line in
`SHA256SUMS`.

## Install with cargo

Install the command from crates.io with stable Rust 1.90 or newer:

```sh
cargo install tandoor-cli --version 0.1.0 --locked
```

The package is `tandoor-cli`; the installed command is `tandoor`. Omit
`--version` to install the latest release.

## Library crates

The workspace publishes four crates to crates.io:

| Crate | Role |
| --- | --- |
| [tandoor](https://crates.io/crates/tandoor) | The public library. It exposes validation, device queries, the smoke test, diagnostics and `bake` over plain Rust types; its API names no wgpu type. |
| [tandoor-core](https://crates.io/crates/tandoor-core) | The scene loader, bake description, texel rasteriser, light table, EXR writer and manifest. It has no GPU dependency. |
| [tandoor-gpu](https://crates.io/crates/tandoor-gpu) | The wgpu device, acceleration structures and tracers. It is an implementation crate behind `tandoor`. |
| [tandoor-cli](https://crates.io/crates/tandoor-cli) | The `tandoor` command. It parses arguments, calls `tandoor` and prints the result. |

The workspace parity-comparison tool, `tandoor-parity`, is not published.

A library caller adds `tandoor` to `Cargo.toml`:

```toml
[dependencies]
tandoor = "0.1.0"
```

It then calls `tandoor::bake` with a `BakeOptions` value, a cancellation token
and a progress callback, and reads the `BakeReport` it returns. The API
documentation is at [docs.rs/tandoor](https://docs.rs/tandoor).

## Build from source

Build the workspace with stable Rust 1.90 or newer:

```sh
git clone https://github.com/null3d-engine/tandoor
cd tandoor
cargo build --release --locked
```

The binary is `target/release/tandoor`.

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

The next step is [Your first bake](first-bake.md). The [feature
reference](../concepts/features.md) lists everything the bake supports.
