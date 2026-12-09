# D-0011: Parity first, speed after it

- Date: 2026-12-10
- Status: accepted

## Decision

The room's estimator parity at the production bounces, 1024 samples and no
denoiser is Phase 1's first gate. Denoise and speed work start only after it
passes. Production parity at 256 samples plus the denoiser is the later sign-off.

## Reason

Speed is the reason to replace Blender; parity is the condition. A faster baker
that changes the light is not a drop-in replacement. The bias gate is measured
without the denoiser, because denoising changes values and would hide a bias.
