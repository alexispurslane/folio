---
id: fol-piax
status: closed
deps: [fol-6dtb, fol-h9tr]
links: []
created: 2026-12-12T02:37:05Z
type: task
priority: 2
assignee: Alexis Purslane
parent: fol-3bt4
---
# Eliminate Arc<Mutex<LiveTabModel>> via DocumentViewSnapshot and FrameGeometryReady

Own tab_models as plain HashMap<TabId, LiveTabModel> on FolioApp, pass immutable DocumentViewSnapshot to DocumentWidget, and push layout/draw geometry and typewriter scroll updates through WorkerEvent::FrameGeometryReady.

