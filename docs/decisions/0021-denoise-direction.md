# D-0021: Denoise direction after the Phase 2 evaluation

- Date: 2026-12-23
- Status: accepted

## Decision

The owner decided on 23 December 2026: the 1024-sample raw page stays the
default and the parity path. No denoiser ships, and no accuracy, edge or tail
bars are waived.

The evaluated prototype, a deterministic CPU geometry-guided linear À-Trous
filter with a symmetric footprint and alpha-times-presence demodulation,
improved the median error at lower sample counts but missed the absolute
per-texel median accuracy bar at every tested sample count. It also failed the
contact-shadow, high-gradient edge, halo and tail bars. It is not shipped as
the default or as a lower-sample quality path.

If a lower-sample denoise tier is later required, a direct/indirect split guide
comes first. It needs shader work and a paired output check.

If a denoiser is later added, the raw page stays canonical and byte-identical
at `<stem>.exr`, and the denoised result is written separately at
`<stem>-denoised.exr`. The manifest records the denoise settings, and the bias
and parity gates stay denoise-off.

The owner may revisit this decision with new evidence.

## Reason

The prototype evaluation is recorded as private evidence. The filter missed
the absolute per-texel median accuracy bar at every tested sample count and
failed the contact-shadow, high-gradient edge, halo and tail bars at lower
sample counts.

A denoiser that blurs contact shadows, high-gradient edges or halos trades
noise for bias in the areas the quality bars protect. Keeping the 1024-sample
raw page keeps the parity path unbiased and the bars intact.

## Consequence

The public pages state that no denoiser runs and that the Phase 2 evaluation
kept the 1024-sample raw page (D-0021). `settings.denoise` stays accepted, the
manifest records `denoise: false`, and the warning stays.

A future lower-sample tier starts with the direct/indirect split guide rather
than a stronger filter over the current raw page. A future denoiser writes a
separate file beside the canonical raw EXR, records its settings in the
manifest, and keeps the bias and parity gates denoise-off.
