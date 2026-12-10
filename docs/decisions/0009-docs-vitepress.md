# D-0009: Docs use VitePress

- Date: 2026-12-10
- Status: accepted

## Decision

The user documentation is Markdown with front matter under `docs/`, built with
VitePress, and published to GitHub Pages.

## Reason

It gives dark and light themes, local search, custom components for a
before-and-after slider, and a static site without a custom generator. Astro
Starlight is the fallback if image optimisation matters more than maintenance
cost.
