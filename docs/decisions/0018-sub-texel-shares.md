# D-0018: Allow one mesh's sub-texel texel shares

- Date: 2026-12-10
- Status: accepted

## Decision

Two triangles that claim one texel together are a fault unless a rule accepts
them. The established rules remain: one light-map island without positive-area
UV overlap, a shared 3D edge, or a single shared light-map point. A positive-area
UV-area overlap is always a fault.

The audit also accepts a same-mesh pair when the smaller triangle is below one
square texel at the sampled size and the UV interiors do not overlap. The share
is rounding at sub-texel resolution, not two surfaces competing for one value.
The larger triangle may be well above one square texel: the rule asks only how
much resolution the finer side loses. It is recorded in the manifest as
`subTexelShares`, which holds the shared texel centres, the resolution loss (the
largest smaller-triangle area among the allowed pairs) with its size, the larger
triangle's area for the pair that set it, and the least UV gap with its size.

A cross-mesh pair never receives this allowance. A shared texel between two
different meshes is still a fault. A UV-only weld across different 3D positions
fails only when its smaller triangle is at or above one square texel; a
sub-texel weld is the same resolution loss at an edge. The allowance applies per
sampled size, and a triangle's area in square texels grows with the page side
squared, so a pair whose smaller triangle is sub-texel at a coarse size can
reach one square texel at a finer size and fail there.

## Evidence

A page whose light map packs many triangles can fail the previous rule when a
mesh's sub-texel sliver shares a texel centre with a larger triangle of the same
mesh in another island. Such a pair has zero UV-area overlap and no weld, and
the page's UV audit reports no continuous overlap. One triangle of the pair is a
sub-texel sliver; the other can be larger. The share is resolution rounding: a
finer triangle lands in a texel that a coarser same-mesh triangle also claims,
not a chart collision.

The public demo and analytic fixtures carry no such page, so the rule is covered
by unit tests rather than by a public asset.

## Reason

The previous two-sided rule refused a coarse triangle sharing a texel with a
same-mesh sub-texel sliver. Only the sliver's size decides whether the share is
resolution rounding; the coarse side does not become a collision because it is
large. The mesh boundary keeps the allowance narrow: two different meshes can
meet at one texel through a real seam or collision, so a cross-mesh share is
still refused. A positive-area overlap is a real collision at any size and is
never allowed.

## Consequence

A page with sub-texel slivers can pass the audit, and the manifest shows how
many texel centres were shared, the worst resolution loss and the larger
triangle's area beside it. A reviewer can tell an allowed share from a silent
exemption. A cross-mesh share, a positive-area overlap, or a weld whose smaller
triangle is at least one square texel still stops the bake with a named error.
