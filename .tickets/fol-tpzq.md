---
id: fol-tpzq
status: closed
deps: []
links: []
created: 2026-12-12T03:16:06Z
type: bug
priority: 3
assignee: Alexis Purslane
---
# Hide floating selection toolbar when selected text scrolls offscreen

When a text selection remains active while scrolling down in the document, the floating formatting toolbar stays pinned near the top of the viewport after the selected block scrolls offscreen instead of hiding until the selection returns to view.


## Notes

**2026-12-14T21:53:12Z**

Audit 03 (R-09, P2): record_selection_rect does not clip to viewport bounds, offscreen frames write a dummy y=20.0 caret rect into shared_caret_rect, active_selection_for_toolbar falls back to that dummy rect without visibility checks, and apply_scroll_delta omits last_selection_rect. See docs/audits/2026-12-14/03-rendering-and-geometry.md.
