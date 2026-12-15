---
id: fol-x0vp
status: closed
deps: [fol-4420]
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, state, audit-01]
---
# Enforce single-owner pane focus sync, blocking-modal shortcut gating, and ActiveOverlay exit cleanup

Audit 01 F06, F09, F12 (docs/audits/2026-12-14/01-scaling-and-app-state.md): Route all 9 pane/tab focus switch sites through focus_pane_and_sync calling on_active_document_changed(); gate non-Escape global shortcuts behind !blocking_modal_open and restrict Ctrl+H to CUA; classify UpdatePopover as window modal, clear focused_editor_pane on blocking overlay open, focus editor on open_path_in_pane, and centralize Escape/Ctrl+G overlay cleanup.

