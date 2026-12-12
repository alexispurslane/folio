---
id: fol-m1xf
status: closed
deps: [fol-3ivf]
links: []
created: 2026-12-12T01:18:34Z
type: task
priority: 2
assignee: Alexis Purslane
parent: fol-dvdi
---
# Group FolioApp into cohesive sub-structs with single-authority AppSettings

Shrink FolioApp from 78 flat fields to cohesive sub-structs (single settings: AppSettings, hover, media, citations_ui, doc_map, spelling, input, test_hooks) removing the 18 duplicated settings copies. See docs/plans/2026-12-11-pure-iced-state-and-worker-events.md (Ticket 2).

