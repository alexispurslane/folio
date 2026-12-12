---
id: fol-tggz
status: closed
deps: []
links: []
created: 2026-12-12T02:12:48Z
type: task
priority: 2
assignee: Alexis Purslane
parent: fol-dvdi
---
# Route all DocumentWidget input mutations through FolioApp::update Messages

Make message-routed keystrokes permanent, move pointer/drag/wheel/IME/modifier/viewport mutations out of DocumentWidget::update into FolioApp::update via DocumentSignal, remove FOLIO_MESSAGE_TYPING and FOLIO_KEYSTROKE_TRACE, and verify with unit/PBT tests plus Sway QA.

