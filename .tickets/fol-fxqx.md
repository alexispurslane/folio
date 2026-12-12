---
id: fol-fxqx
status: closed
deps: [fol-m1xf]
links: []
created: 2026-12-12T01:18:34Z
type: task
priority: 2
assignee: Alexis Purslane
parent: fol-dvdi
---
# Replace ConvergenceTick polling with typed WorkerEvent Subscription stream

Replace 30 ms and 75 ms time::every ConvergenceTick polling with typed WorkerEvent push delivery over tokio::sync::mpsc + Iced Subscription::run_with across SpellWorker, SearchWorker, CitationWorker, DocumentIndexHub writebacks, background favicons, and layout epochs. See docs/plans/2026-12-11-pure-iced-state-and-worker-events.md (Ticket 3).

