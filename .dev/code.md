# Code conventions

- Rust 2024, stable toolchain.
- `rustfmt` and `clippy` at `-D warnings`.
- Comments describe what the code does, not what changed. No comment records a
  change, a previous implementation or a review finding.
- GPU tests skip with a clear message when no adapter exists.
