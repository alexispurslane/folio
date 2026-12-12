---
id: fol-h9tr
status: in_progress
deps: []
links: []
created: 2026-12-12T02:37:05Z
type: task
priority: 2
assignee: Alexis Purslane
parent: fol-3bt4
---
# Route background Firefox sync and citation index writes through WorkerEvent

Move all CitationSearchIndex mutations from background Firefox watcher, store_writer, and forget_url/forget_domain tasks onto WorkerEvent::CitationIndexUpdated / Message::CitationForgotten so FolioApp::update() is the sole writer and refreshes drawers immediately.

