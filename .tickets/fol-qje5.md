---
id: fol-qje5
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [concurrency, folio-ui, search, audit-02]
---
# Combine SharedSearchCache four ArcSwaps into one atomic snapshot to prevent torn-read panics

Audit 02 CONC-03 (docs/audits/2026-12-14/02-worker-concurrency.md): SharedSearchCache stores matches, block_runs, error, and meta in four separate ArcSwap fields, letting lock-free readers observe torn (matches, block_runs) pairs that panic on slice indexing (first > end) or corrupt highlights.

