# D-0001: Pin wgpu 30.0.2

- Date: 2026-12-10
- Status: accepted

## Decision

The workspace pins `wgpu = "=30.0.2"`.

## Reason

Metal ray queries work from wgpu 29. Version 30.0.2 has the BLAS, TLAS and
`build_acceleration_structures` API that the baker uses, and it predates 31.0.0
(4 December 2026), which adds ray-tracing pipelines and breaks the custom-backend
traits. The baker does not use custom backends, but 31 is new and adds API churn
the spike does not need. Revisit only with a measured need.
