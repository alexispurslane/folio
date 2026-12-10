---
id: fol-gpmj
status: open
deps: []
links: []
created: 2026-12-10T16:27:01Z
type: bug
priority: 2
assignee: Alexis Purslane
---
# Sync editor image overlay rects after height convergence on large jumps

When jumping directly to an unmeasured chapter on a large manuscript (for example via the Document Map scrub rail), background height convergence shifts the image placeholder downward while the Iced image overlay retains the pre-convergence Y coordinate until the next view rebuild (overlapping the preceding table row).

