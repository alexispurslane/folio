---
id: fol-3qak
status: open
deps: []
links: []
created: 2026-12-12T01:50:10Z
type: bug
priority: 3
assignee: Alexis Purslane
---
# Fix Layer 2 PBT synthetic click coordinates in deeply stacked vertical splits

At PROPTEST_CASES=48, 3 consecutive Bottom/Top tab drags shrink a pane below ~130 px in an 800 px window, placing synthetic VisibleLinkRect or block menu click coordinates in layer2.rs outside the pane bounds.

