# D-0019: Judge a bake's footprint by the loader's padding ring

- Date: 2026-12-11
- Status: accepted

## Decision

The placement check accepts a bake by the loader's padding ring. A bake passes
when every secondary hit that lands outside a packed chart lies within the ring,
except for a share of the checked hits no larger than an epsilon. Geometric
integrity is still required: the target-chart check refuses a target with
light-map area but no covered texel, and the audit still refuses overlaps, bad
margins and zero-area triangles.

The ring is a UV distance. The loader pads every chart by a number of texels at
the loaded map's resolution, so the allowed distance is the ring divided by that
resolution. A hit within the ring reads a padded edge value; a hit beyond it
reads nothing from the page. The caveat on the band metric below states whose
padding that value may come from. The page side turns the same UV distance into a
different number of bake-page texels, so the rule reads the same at 512, 2048 and
4096. The former flat shares grow as the page shrinks, which is why a check on
them changed with the page size.

The page and each target are checked, with separate epsilons. The page epsilon
is a share of the page's checked hits. The target epsilon is a share of that
target's own checked hits, and a target with fewer than 16 checked hits cannot
fail. The two values differ because a handful of gutter hits is a tiny share of a
production page but a larger share of the one small target that carries it. A
single page epsilon small enough to reject a missing chart would fail a known
gutter residual; a single target epsilon large enough to accept the residual
would let a small lost chart pass. The page keeps its strict value and the target
records its own.

The distance is the exact Euclidean distance from the containing page texel's
centre to the nearest chart texel centre of any island in the bake page's mask.
The kernel records the hit in one of six bands: under 1, under 2, under 3, under
8, under 16, and 16 or more page texels. It also counts the hits beyond the
ring.

A page must be square. The ring is one UV distance, and the page side converts
it to page texels with a single factor; a non-square page has a different UV per
texel on each axis, so validation refuses it.

## Subset pages

The page check divides the page's beyond-ring hits by the page's checked hits.
On a page whose target list is a subset, the checked set is smaller, so the same
residual is a larger share. A one-target page has no cross-target aggregate at
all, and its page share is that target's share.

The page check therefore runs only when at least two targets contribute checked
hits and the page's checked hits reach the resolution floor `16 / epsilon`, the
count at which the epsilon allows the target floor. A zero epsilon is exact: it
allows no beyond hit, so its floor is zero and the check runs subject to the
two-target rule. Otherwise the page status is `notChecked`, `pageCheck` records
`singleTarget` or `belowResolutionFloor`, and the target bands decide. The page's counts and shares stay in the manifest as
diagnostics. A solved page check keeps the same failure as before.

The checked-hits floor alone is not enough. A single-target crop can carry
billions of checked hits, far above any floor, and its undiluted page share can
still exceed the page epsilon while the target share stays under the target
epsilon. The contributing-target condition is what removes the dilution
assumption for such a page. The floor handles the small subset whose share cannot
resolve the target floor.

## Settings

Four fields in `settings` carry the rule:

| Field | Default | Meaning |
| --- | --- | --- |
| `footprintRingTexels` | 8 | The loader's padding ring, in texels at the loaded size. |
| `footprintLoadedSize` | 2048 | The loaded map side, which gives the ring its UV width. |
| `footprintEpsilon` | 0.000002 | The share of the page's checked hits allowed beyond the ring. |
| `footprintTargetEpsilon` | 0.001 | The share of one target's own checked hits allowed beyond the ring. |

The defaults keep an older description valid: a description without the fields
gets the usual loader ring and the two epsilons. The page default accepts a small
gutter residual. The target default is larger because a page's accepted residual
can concentrate on one small target, and it stays far below the share a lost
chart produces.

`maxOutsideChartShare` and the per-target threshold of five per cent stay in the
description and the manifest as diagnostics. They no longer decide a bake. Both
the values and the flat statuses stay in the manifest so a reader can compare the
old measurement with the rule.

## Manifest

The manifest's `footprint` record holds the rule and its result:

- the basis, `paddingRing`;
- the ring, the loaded size, the page epsilon, the target epsilon, the UV
  distance and the band in page texels;
- the checked hits, the outside-chart hits and their flat share with a
  `flatStatus`;
- the beyond-ring hits and their share;
- the six distance bands for the page and for each target;
- the diagnostic thresholds `maxOutsideChartShare`, `targetMinCheckedHits` and
  `targetMaxOutsideChartShare`, and each target's `flatStatus`.

## Evidence

The demo fixture is the public reference. Baked at its shipping 2048 page with
one sample (reduced from four, so the counts are a one-sample measurement), it
checked 2,518,762 hits at b70d9f7. Of these, 11,602 (0.4606 per cent) landed
outside a chart. All were from 1 to under 2 page texels from a chart. No hit lay beyond the
8-texel ring, so the demo passes the page and the target checks with the same
rule; every target reports zero beyond-ring hits. The demo description states the
ring fields, the page epsilon 0 (its measured residual is zero) and the target
epsilon 1e-3. A zero epsilon is exact, so no floor applies: the page check runs
and passes with zero beyond-ring hits. The smaller 512-page tests read the same UV band and pass without a
change to their page.

A 256-page bake with the default page epsilon (2e-6) has 166,171 checked hits,
below the 8,000,000 floor, so the page check does not run. Its two beyond-ring
hits are below the floor's resolution, and the target band decides. Raising the
page epsilon does not change the target's band, so it is not the remedy for those
hits. The default epsilon scopes this case: the demo's explicit 0 is exact, so a
256 page for that description runs the page check and fails on the same two hits.
That page is neither tested nor shipped.

## Contact gaps

The demo fixture's 1 mm gaps at contacting parts are a documented fixture
convention, not a true resting contact. Any reference or comparison render baked
against the touching geometry must be regenerated.

## Consequences

The pass or fail no longer depends on the page side. A coarse page reports larger
flat shares, and the manifest records them, but a hit within the ring passes at
every size. A target whose chart is missing, or packed in the wrong place, puts
its hits far beyond the ring and fails at every size.

The two epsilons keep the page strict and the target honest. A page can pass
while one small target fails: the lost light is concentrated on one surface, and
a page-wide share alone would hide it. A page-wide residual that a project
accepts is recorded against the target epsilon, not hidden.

The GPU always builds the distance map. The distance histogram stays an optional
report field for a caller that writes it, and the manifest always records the
bands.

### Caveat on the band metric

The band distance is measured from the containing page texel's centre to the
nearest chart texel of any island, not from the exact hit point to its own
chart. A hit within the ring can therefore pass on a neighbouring chart's
padding even though that padding does not carry the hit surface's own light.
The zero-beyond demo result still stands under the recorded rule; this caveat
explains what the ring guarantees.
