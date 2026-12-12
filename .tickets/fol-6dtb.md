---
id: fol-6dtb
status: in_progress
deps: []
links: []
created: 2026-12-12T02:37:05Z
type: task
priority: 2
assignee: Alexis Purslane
parent: fol-3bt4
---
# Make DocumentWidget::draw read-only via DocumentSnapshot and TreeWriteback::heights

Build document frames from an immutable DocumentSnapshot without calling doc_handle.edit(EditOrigin::DerivedLayout) in draw(), sending newly measured heights through DocumentIndexHub::writeback_sender().

