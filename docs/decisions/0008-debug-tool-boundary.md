# D-0008: Encoded-map tools stay with the consumer

- Date: 2026-12-10
- Status: accepted

## Decision

Tools that read an encoded light map the way a consumer reads it stay in that
consumer's repository; one example is Null3D's `assets lightmap-report`,
`assets lightmap-diff` and inspector. Tandoor's diagnostics read its own EXR and
manifest.

## Reason

Such a tool depends on the consumer's reader, its padding, its sRGB decode, its
direction sampling and its glTF node placement. Copying it would duplicate the
format. Tandoor's diagnostics answer why a bake is wrong, with data that never
reaches the encoded file.
