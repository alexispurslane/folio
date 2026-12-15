---
id: fol-f4zc
status: closed
deps: [fol-4420]
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, memory, audit-01]
---
# Prune closed documents from FolioApp::documents and unify close-tab/pane cleanup

Audit 01 F01, F13 (docs/audits/2026-12-14/01-scaling-and-app-state.md): self.documents is never pruned when tabs or panes close, leaking entire manuscripts in RAM, resurrecting closed files on AppImage restart, and locking closed docs every update(). Route finish_close_tab, ClosePane, KeepOnlyPane, and TabDropOn through one cleanup owner (pruning doc_usage_tags, cpu_doc_cache, screenplay worker, and capping media/favicon caches) and assert documents.len() == live_open_doc_ids().len() in check_internal_invariants.

