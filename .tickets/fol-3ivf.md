---
id: fol-3ivf
status: in_progress
deps: []
links: []
created: 2026-12-12T01:18:34Z
type: task
priority: 2
assignee: Alexis Purslane
parent: fol-dvdi
---
# Unify mutually exclusive overlays and drags into ActiveOverlay and ActiveDrag enums

Collapse all 12 dismissable overlays/modals/popups into one ActiveOverlay enum and both active drags into one ActiveDrag enum, eliminating all duplicated 10+ field guard chains while preserving fixed Iced widget Tree slots. See docs/plans/2026-12-11-pure-iced-state-and-worker-events.md (Ticket 1).

