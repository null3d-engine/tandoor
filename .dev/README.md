# Maintainer guides

These guides hold the detail that would make [`AGENTS.md`](../AGENTS.md) long:
commands, conventions, reference tables and technical notes. `AGENTS.md` holds
the rules and links here.

## What belongs where

- `AGENTS.md`: the repository's purpose, the hard rules and the guide links.
  The review and deferral rules live there; `.dev/` does not repeat them.
- `.dev/`: maintainer detail in git — how to build and test, conventions and
  reference notes that serve the work rather than a user.
- `docs/`: the published user documentation and the decision records, which the
  docs site builds and links.
- `local/`: private work that git ignores, including game data and gate
  artifacts. Nothing here is committed and nothing is copied into the guides.

## Guides

- [Implementation plan](implementation-plan.md)
- [Phase 2 programme](phase2-plan.md)
- [Code conventions](code.md)
- [Commands](commands.md)
- [Documentation conventions](documentation.md)
- [Light-map baking: Bob and the field](lightmap-baking.md)

## Adding a guide

When a rule or a process needs more than a sentence, write the detail in a
`.dev/` guide, add it to the list above, and link it from `AGENTS.md` if the
rules point to it. Keep each guide on one subject. Do not add game data, game
paths, logs or measurements to any guide; those stay in `local/`.
