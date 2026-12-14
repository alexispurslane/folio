---
id: fol-jlf7
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [concurrency, folio-ui, perf, audit-02]
---
# Stop split-pane TreeWriteback::heights infinite ping-pong redraw loop across different pane widths

Audit 02 CONC-04 (docs/audits/2026-12-14/02-worker-concurrency.md): Every split pane emits TreeWriteback::heights for its own clamped column width during DocumentWidget::draw. Two narrow panes with different widths viewing one document overwrite each other heights every frame in an infinite redraw loop, breaking zero idle CPU.

