---
id: fol-fe3i
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [concurrency, folio-spell, folio-typo, audit-02]
---
# Fix multi-producer submitted_seq channel inversion and completed_seq regression in SpellWorker and HeightConvergenceWorker

Audit 02 CONC-02 (docs/audits/2026-12-14/02-worker-concurrency.md): fetch_add(1) followed by tx.send() allows channel order inversion across producers; non-monotonic coalescing drops newer jobs and plain completed_seq.store(seq) regresses completed_seq so has_pending_work() stays true forever.

