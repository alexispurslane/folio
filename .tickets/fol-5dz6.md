---
id: fol-5dz6
status: closed
deps: [fol-tppa]
links: []
created: 2026-12-12T03:45:38Z
type: task
priority: 1
assignee: Alexis Purslane
parent: fol-ryqn
---
# S4: ScriptIndexWorker live Cast/Locations index and WorkerEvent::ScriptIndexUpdated

Implement ScriptIndexWorker (DocIndexSubscriber on BlockEvalPool + BlockEvalCache) with O(1) prose skip, incremental composed_delta_since splice, CharacterStats, LocationStats, predict_next_character, WorkerEvent::ScriptIndexUpdated wiring, and differential recomputation tests.

