# D-0011: Parity first, speed after it

- Date: 2026-12-10
- Status: accepted

## Decision

Parity at the reference renderer's bounce depth, at a high sample count and
without a denoiser, is Phase 1's first gate. Denoise and speed work start only
after it passes. A later sign-off may use fewer samples with the denoiser, once
the bias gate has passed.

## Reason

Speed is the reason to replace Blender; parity is the condition. A faster baker
that changes the light is not a drop-in replacement. The bias gate is measured
without the denoiser, because denoising changes values and would hide a bias.
