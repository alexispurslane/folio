---
id: fol-e20y
status: closed
deps: []
links: []
created: 2026-12-14T00:37:31Z
type: bug
priority: 2
assignee: Alexis Purslane
---
# Fix SpellWorker::resubmit_last lock-release race against ActiveSwitch

In crates/folio-spell/src/worker.rs:490-547, SpellWorker::resubmit_last releases self.last_event before calling submit_with_config, allowing a concurrent set_cited_authors resubmit to overtake a newer ActiveSwitch under heavy CPU contention.


## Notes

**2026-12-14T21:53:11Z**

Audit 02 (CONC-01, P0): Extends this race beyond resubmit_last: SpellWorker::submit_with_config reads dict_epoch, enabled, and last_event without holding the mutex. Racing with set_cited_authors or ActiveSwitch lets an older dict_epoch job overwrite BlockEvalCache while DocumentWidget::draw queries the newer dict_epoch, hiding all underlines permanently, or re-enabling spellcheck after pause. See docs/audits/2026-12-14/02-worker-concurrency.md.
