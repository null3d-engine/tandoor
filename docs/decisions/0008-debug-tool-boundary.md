# D-0008: Encoded-map tools stay in Null3D

- Date: 2026-12-10
- Status: accepted

## Decision

The tools that read an encoded light map as the engine reads it stay in Null3D:
`assets lightmap-report`, `assets lightmap-diff` and the inspector. Tandoor's
diagnostics read its own EXR, validity mask and manifest.

## Reason

The report and diff tools depend on the Null3D reader, its padding, its sRGB
decode, its direction sampling and the glTF node placement. Copying them would
duplicate the format. Tandoor's diagnostics answer why a bake is wrong, with data
that never reaches the encoded file.
