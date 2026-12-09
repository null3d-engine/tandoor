# D-0007: One BLAS per mesh, one TLAS

- Date: 2026-12-10
- Status: accepted

## Decision

The hardware path builds one bottom-level acceleration structure per mesh and a
top-level structure with one instance per mesh. It does not merge every mesh into
one BLAS.

## Reason

Per-instance masks make the three shadowless decals and six lamp apertures cast
no shadow without duplicating geometry. Per-instance transforms stay exact. A
merged BLAS would need a second structure or duplicated triangles for the same
result.
