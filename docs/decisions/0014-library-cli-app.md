# D-0014: The library core, the CLI and a future app

- Date: 2026-12-10
- Status: accepted

## Decision

Tandoor is a library core with a thin command line. A desktop app may come
later as a separate shell over the same library. The library is published after
the CLI reaches parity with the Cycles bake. No app work starts now.

## Boundaries

- `tandoor-core` owns the document and scene model, the bake description, the
  rasteriser, the EXR writer and the manifest. It holds no wgpu, CLI, UI or
  window types.
- `tandoor-gpu` owns the wgpu device, the acceleration structures and the
  tracers. It is an implementation crate, not the product boundary.
- `tandoor` is the public library. It exposes one bake operation over plain
  Rust types: the options, a progress callback, a cancellation token and a
  typed report. The public API never names a wgpu type. The facade owns the
  orchestration: load, build, rasterise, trace and write.
- `tandoor-cli` is a presenter. It parses arguments, calls the facade, prints
  progress and prints the report. Scene loading, rasterising and tracing do not
  live in the CLI.
- A future app is another shell over `tandoor`. It adds windows and controls;
  it does not fork the bake path.

## Reason

One operation gives the CLI and any app the same behaviour and the same tests.
The core stays testable without a GPU, and the GPU crate stays swappable behind
the facade. A presenter that holds bake logic would drift from the library and
make a second shell duplicate it.

## Consequences

New user-facing operations land in the facade first. The CLI may only carry
argument parsing and printing. When the library is published, its API must stay
free of wgpu and of presenter concerns.
