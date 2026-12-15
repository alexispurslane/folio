---
id: fol-9cai
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 2
assignee: Alexis Purslane
parent: fol-g6t7
tags: [concurrency, audit-02]
---
# Fix worker Drop shutdown joins, BlockEvalPool panic safety & 4kHz poll, SharedDocument lock-release order, and minimap 1,024-block boundary

Audit 02 CONC-11..CONC-15 (docs/audits/2026-12-14/02-worker-concurrency.md): Add Drop cancellation/joins and EvalCancelToken in HeightConvergenceWorker; isolate panics and replace 250 us polling in BlockEvalPool; fix SharedDocument::edit publish inversion; fix SpellWorker 1,024-block minimap boundary and minor atomicity/hygiene items.

