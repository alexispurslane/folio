---
id: fol-ssm0
status: closed
deps: [fol-4420]
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, data-loss, audit-01]
---
# Gate ClosePane, KeepOnlyPane, and AppImage restart against dropping unsaved edits

Audit 01 F02 (docs/audits/2026-12-14/01-scaling-and-app-state.md): ClosePane (C-x 0) and KeepOnlyPane (C-x 1) bypass UnsavedChangesConfirm and drop unsaved edits while leaving orphaned autosaves. restart_updated_appimage exits before flushing dirty documents whose 1 s autosave debounce timer has not fired.

