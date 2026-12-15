---
id: fol-3qak
status: closed
deps: []
links: []
created: 2026-12-12T01:50:10Z
type: bug
priority: 3
assignee: Alexis Purslane
---
# Fix Layer 2 PBT synthetic click coordinates in deeply stacked vertical splits

At PROPTEST_CASES=48, 3 consecutive Bottom/Top tab drags shrink a pane below ~130 px in an 800 px window, placing synthetic VisibleLinkRect or block menu click coordinates in layer2.rs outside the pane bounds.


## Notes

**2026-12-14T21:53:12Z**

Audit 07 (P0/P1): Two defects interact in deeply stacked vertical splits: (A) production workspace_view.rs:205-209 nests floating pane popovers inside a .clip(true) leaf pane while UnclampedPin::operate reports unclipped bounds and UnclampedPin::update clips hit-testing; (B) six helpers in layer2.rs and search_stateful_pbt.rs hardcode fixed pixel offsets without clamping to leaf canvas height. See docs/audits/2026-12-14/07-pbt-and-verification-gaps.md.
