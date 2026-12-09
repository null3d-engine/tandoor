# D-0009: Docs use VitePress

- Date: 2026-12-10
- Status: accepted

## Decision

The user documentation is Markdown with front matter under `docs/`, built with
VitePress, and published to GitHub Pages.

## Reason

It keeps the page model that Null3D uses without a custom generator. It gives
dark and light themes, local search, custom components for a before-and-after
slider, and a static site. Astro Starlight is the fallback if image optimisation
matters more than maintenance cost.
