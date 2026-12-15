---
id: fol-gpmj
status: closed
deps: []
links: []
created: 2026-12-10T16:27:01Z
type: bug
priority: 2
assignee: Alexis Purslane
---
# Sync editor image overlay rects after height convergence on large jumps

When jumping directly to an unmeasured chapter on a large manuscript (for example via the Document Map scrub rail), background height convergence shifts the image placeholder downward while the Iced image overlay retains the pre-convergence Y coordinate until the next view rebuild (overlapping the preceding table row).


## Notes

**2026-12-14T21:53:11Z**

Audit 03 (R-02, P1): drain_index_hub_writebacks updates BlockSumTree heights without invalidating tab.visible_images when scroll_y barely changed, leaving Iced image overlays pinned at pre-convergence Y. Also HeightConvergenceWorker::measure_block_height falls through to prose-shaping Image/Video markdown (~30 px) and overwrites true image heights. See docs/audits/2026-12-14/03-rendering-and-geometry.md.
