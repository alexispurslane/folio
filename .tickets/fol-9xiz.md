---
id: fol-9xiz
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-core, audit-04]
---
# Fix folio-core vertical-tab word count drift, bibliography undo rebase + canonicalize, and commit_transient_edit tracking

Audit 04 F-05, F-06, F-07, F-08 (docs/audits/2026-12-14/04-core-data-and-persistence.md): Align ASCII count_words_str with rope/transition handling of 0x0B; rebase undo_log in reconcile_bibliography and canonicalize blocks in build_bibliography_writeback; record mutations and preserve undo integrity in commit_transient_edit.

