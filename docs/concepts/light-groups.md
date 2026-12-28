---
id: concepts/light-groups
title: Light groups and passes
summary: "How a page selects the light groups it bakes and which passes each selected light reaches."
---

# Light groups and passes

A bake description declares light groups, and each group has a mode: `indirect`
or `direct-indirect`. A light can name one group. The group's mode is the
light's mode; a light that also names a different mode is a validation error,
not an override. A light outside every group uses its own mode, which defaults
to `indirect`.

A page names the groups it bakes in `lightGroups`. An absent or empty list bakes
every light, grouped or not. When a page names groups, a light joins the page
only when it names one of them. An ungrouped light is outside every group, so a
named page leaves it out; the manifest records the omitted lights in
`excludedUngrouped` and the bake warns. A page that selects no light bakes from
its emissive surfaces alone; without any it stops the bake with a named error.
The resolved groups follow declaration order, not the order the page lists them.

The selected rig drives two passes. The direct pass uses only the
`direct-indirect` lights with positive power. The bounces use every selected
light, including the `indirect` ones. A scene can therefore split a page's work
into A/B passes by selecting different groups on different pages: one page bakes
a group's indirect light, and another bakes the direct and indirect light of a
bake-only group.

## Next

- [Bake description](../reference/bake-description.md)
- [Manifest](../reference/manifest.md)
- [Light maps](light-maps.md)
