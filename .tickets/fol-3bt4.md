---
id: fol-3bt4
status: in_progress
deps: []
links: []
created: 2026-12-12T02:37:05Z
type: epic
priority: 2
assignee: Alexis Purslane
---
# Pure Iced draw snapshots, mutex-free LiveTabModel, and citation WorkerEvents

Eliminate the last three direct state mutations outside FolioApp::update(): DerivedLayout edits in DocumentWidget::draw, Arc<Mutex<LiveTabModel>> mutations in layout/draw, and background Firefox/store_writer CitationSearchIndex swaps.

