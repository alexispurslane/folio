---
id: fol-e20y
status: open
deps: []
links: []
created: 2026-12-14T00:37:31Z
type: bug
priority: 2
assignee: Alexis Purslane
---
# Fix SpellWorker::resubmit_last lock-release race against ActiveSwitch

In crates/folio-spell/src/worker.rs:490-547, SpellWorker::resubmit_last releases self.last_event before calling submit_with_config, allowing a concurrent set_cited_authors resubmit to overtake a newer ActiveSwitch under heavy CPU contention.

