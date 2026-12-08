---
id: fol-zqe1
status: closed
deps: []
links: []
created: 2026-12-08T17:37:52Z
type: feature
priority: 1
assignee: Alexis Purslane
parent: fol-kkg3
---
# Lossless Emacs append-only undo log and full KillRing push/pop/rotate/fuzzy search

Replace destructive redo_stack clearing with Emacs append-only undo log so breaking undo chains with C-g or new edits never loses prior states, and add KillRing pop, bidirectional rotate, promote, and fuzzy search.

