---
id: fol-va6h
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [concurrency, audit-02]
---
# Fix BlockEvalCache overflow/rollback, HeightConvergenceWorker races, SearchWorker cancel TOCTOU, and bibliography rebase ordering

Audit 02 CONC-05..CONC-10 (docs/audits/2026-12-14/02-worker-concurrency.md): Prevent BlockEvalCache overflow wipe on incremental spell patch and epoch rollback from cancelled jobs; fix HeightConvergenceWorker overtake/lost-AllBlocks/stale-typography overwrite; fix SearchWorker coalesce dropping Scan behind ReplaceAll and ReplaceAll cancel TOCTOU; version-check DerivedBibliography rebases.

