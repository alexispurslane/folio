---
id: fol-8mlu
status: closed
deps: [fol-fxqx]
links: []
created: 2026-12-12T01:18:34Z
type: task
priority: 2
assignee: Alexis Purslane
parent: fol-dvdi
---
# Benchmark DocumentWidget message-routed keystroke latency (headless + Sway A/B)

Add temporary FOLIO_MESSAGE_TYPING=1 A/B switch, run release headless benchmarks (10, 500, 200k-word docs) measuring update + view + Tree::diff + layout latency, and capture headless Sway GPU frame A/B timings on aleph. See docs/plans/2026-12-11-pure-iced-state-and-worker-events.md (Ticket 4).

