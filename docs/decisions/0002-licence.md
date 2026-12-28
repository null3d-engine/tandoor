# D-0002: MIT OR Apache-2.0

- Date: 2026-12-10
- Status: accepted

## Decision

The repository is dual-licensed under MIT OR Apache-2.0.

## Reason

This matches the null3d-engine organisation. No Cycles code is ported without
the owner's approval. Cycles is Apache-2.0; a port would need its notices and a
review.

## Consequence

The closure model, light tree, path sampler and shader port Cycles formulas and
tables. [THIRD-PARTY-NOTICES.md](https://github.com/null3d-engine/tandoor/blob/main/THIRD-PARTY-NOTICES.md)
names each derived file, its source and the notice that the source carries. A
change that ports more third-party code adds its row there.
