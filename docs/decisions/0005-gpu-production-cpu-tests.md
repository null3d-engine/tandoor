# D-0005: Production bakes use the GPU

- Date: 2026-12-10
- Status: accepted

## Decision

Production bakes run on the GPU only. The software traversal is a GPU compute
path for GPUs without ray-tracing hardware and for CI. CPU paths exist for tests.

## Reason

This is the owner's decision. A CPU bake of a venue page takes hours to days.
The software traversal keeps the baker usable on cards without ray queries and
gives CI a path.
