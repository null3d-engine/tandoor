# Code conventions

- Rust 2024, stable toolchain.
- `rustfmt` and `clippy` at `-D warnings`.
- Comments describe what the code does, not what changed. No comment records a
  change, a previous implementation or a review finding.
- GPU tests skip through the `tandoor_gpu` skip functions, which name the test and
  fail when `TANDOOR_GPU_REQUIRED=1` or `TANDOOR_RAY_QUERY_REQUIRED=1` asks for the
  missing device. See [testing](../docs/guides/testing.md#gpu-tests).
