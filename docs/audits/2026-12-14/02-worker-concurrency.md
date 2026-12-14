# Worker concurrency and scaling audit

Scope: `crates/folio-spell/src/`, `crates/folio-ui/src/search_worker.rs`, `crates/folio-core/src/doc_hub.rs`, `crates/folio-core/src/block_eval.rs`, `crates/folio-core/src/search.rs`, and `crates/folio-typo/src/convergence.rs` (plus direct call sites in `folio-core`, `folio-cite`, and `folio-ui` needed to verify cross-thread schedules).

## Executive summary

This read-only audit found 15 distinct concurrency and lifecycle defects across Folio's background workers, `BlockEvalPool`, `BlockEvalCache`, `DocumentIndexHub`, and `TreeWriteback` pipeline.

| Severity | Count | Summary |
|---|---|---|
| P0 | 4 | Permanent spellcheck underline loss or zombie spellcheck, silent dropped updates with stuck `has_pending_work()`, out-of-bounds slice panic from torn `SharedSearchCache` reads, and an infinite split-pane height writeback loop that breaks zero idle CPU. |
| P1 | 6 | Cache-overflow wipe of canvas underlines, cancelled jobs rolling `BlockEvalCache` backward to stale epochs, three `HeightConvergenceWorker` races (overtake, lost `AllBlocks`, stale-typography overwrite), `SearchWorker` dropping `Scan` behind `ReplaceAll`, `ReplaceAll` cancel TOCTOU dropping search updates, and stale `DerivedBibliography` rebases regressing live bibliographies. |
| P2 | 4 | Missing `Drop` cancellation and joins plus unbounded queues and drain starvation, coordinator thread death on pool panic plus 250 us polling and cross-batch stealing, `SharedDocument::edit` lock-release publish inversion, and minimap/recenter incremental boundary bugs. |
| P3 | 1 | Torn `active_viewport` reads, `RwLock` held across hub callbacks, write-only `SearchSubscriptionConfig::last_event`, uncancellable script-lint sweeps, PID-only personal dictionary temp files, and 2 ms sleep polling in `SearchWorker::wait_idle`. |

The open ticket `fol-e20y` (`SpellWorker::resubmit_last` vs `ActiveSwitch`) is confirmed and expands into two broader root causes:

1. Multiple writers (`folio-citations` callbacks and the UI thread) mutate worker config, read `last_event`/`last_doc`, increment `submitted_seq`, and send on unbounded channels without one shared serialization boundary.
2. Derived outputs (`SharedSearchCache`, `BlockEvalCache`, `TreeWriteback::heights`, and `DerivedBibliography`) either publish across multiple ungrouped `ArcSwap`s or lack epoch guards at commit time.

## Findings table

| ID | Severity | File:Line | Concurrency hazard | Concrete fix |
|---|---|---|---|---|
| `CONC-01` | P0 | `crates/folio-spell/src/worker.rs:452-547`, `crates/folio-ui/src/app/mod.rs:885-893`, `crates/folio-ui/src/doc_widget/mod.rs:874` | Unlocked reads of `dict_epoch`, `enabled`, and `last_event` race with `set_cited_authors` and `ActiveSwitch` (`fol-e20y`). A stale job with an older `dict_epoch` supersedes a newer job and permanently hides all canvas underlines, or re-enables spellcheck after pause. | Put `last_event`, config fields, `dict_epoch`, `submitted_seq`, and job enqueue under one `Mutex<SpellSubmitState>`, update wait-free `ArcSwap`/`AtomicU64` mirrors inside that lock, and pass `for_doc_id` to `set_cited_authors`. |
| `CONC-02` | P0 | `crates/folio-spell/src/worker.rs:414-419, 622-638, 730-758, 783, 874, 1061`, `crates/folio-typo/src/convergence.rs:180-185, 347-355, 465-480` | Multi-producer `fetch_add(submitted_seq)` followed by `tx.send()` can invert channel order. Non-monotonic coalescing discards the newer job, and plain `completed_seq.store(seq)` regresses `completed_seq`, sticking `has_pending_work()` at `true` forever. | Replace unbounded command channels with a `Mutex + Condvar` coalescing mailbox (or send under a mutex), compare `newer_seq > seq` when coalescing, check `is_superseded` before `prepare_epoch` and disabled clear, and use `completed_seq.fetch_max`. |
| `CONC-03` | P0 | `crates/folio-ui/src/search_worker.rs:151-154, 268-301, 821-822, 1157-1165, 1369-1372, 1411-1413`, `crates/folio-ui/src/app/search_ops.rs:335-338` | `SharedSearchCache` stores `matches`, `block_runs`, `error`, and `meta` in four separate `ArcSwap`s. Lock-free readers observe torn `(matches, block_runs)` pairs, causing slice-index panics (`first > end`) or corrupted highlights. | Store `(matches, block_runs, error, meta)` inside one `Arc<SearchSnapshot>` in a single `ArcSwap<SearchSnapshot>` so every read is atomic. |
| `CONC-04` | P0 | `crates/folio-ui/src/doc_widget/mod.rs:979-990`, `crates/folio-ui/src/app/update.rs:320-352`, `crates/folio-ui/src/app/mod.rs:867` | Every split pane's `DocumentWidget::draw` emits `TreeWriteback::heights` for its own clamped width. Two unequal narrow panes viewing one document ping-pong heights every frame in an infinite idle-CPU loop. | Emit `TreeWriteback::heights` only from the focused pane (or a canonical pane width), and update `HeightConvergenceWorker` typography when the active pane width changes. |
| `CONC-05` | P1 | `crates/folio-core/src/block_eval.rs:404-406, 471-500`, `crates/folio-spell/src/worker.rs:739-750`, `crates/folio-ui/src/search_worker.rs:593-608` | When `BlockEvalCache` exceeds `max_entries` (65,536 keystrokes) on the same epoch, `prepare_epoch` silently swaps in an empty table. `SpellWorker::try_incremental_patch` then populates only 1 dirty block, wiping all other canvas underlines permanently. | Return `bool` (`was_reset`) from `prepare_epoch`. When `true`, skip `try_incremental_patch` in `SpellWorker` (forcing a full sweep) and force `same_repl_ready = false` in `SearchWorker`. |
| `CONC-06` | P1 | `crates/folio-core/src/block_eval.rs:238-242, 471-500`, `crates/folio-ui/src/search_worker.rs:1321`, `crates/folio-spell/src/worker.rs:739-741` | TOCTOU between `cancel.is_cancelled()` and `ensure_epoch_table` lets a cancelled job swap `BlockEvalCache` backward from a populated newer epoch to an empty older epoch. | Pass `&EvalCancelToken` into `ensure_epoch_table` and re-check `cancel.is_cancelled()` while holding `swap_lock` before replacing `self.table`. |
| `CONC-07` | P1 | `crates/folio-typo/src/convergence.rs:188-254, 305-327, 347-380, 440-480`, `crates/folio-core/src/doc_hub.rs:68-97`, `crates/folio-core/src/sum_tree/mod.rs:1258-1261` | Three `HeightConvergenceWorker` races: lock-release overtake against `ActiveSwitch`, lost `AllBlocks` scope on mid-flight preemption, and stale-typography partial flushes overwriting newer UI-draw heights. | Serialize `last_doc` + submit, carry a pending `AllBlocks` flag across preempted jobs for the same doc, drop partial batches when preempted by a typography/label change, and tag `TreeWriteback::heights` with a monotonic layout epoch. |
| `CONC-08` | P1 | `crates/folio-ui/src/search_worker.rs:939-956, 1083-1088, 1152-1175`, `crates/folio-ui/src/app/search_ops.rs:646-688` | `SearchWorkerLoop::coalesce_queued` discards `Scan` or `WarmReplacements` whenever `ReplaceAll` follows it in `cmd_rx`. If `ReplaceAll` cancels or fails version check, `meta.scanning` stays `true` forever with `has_pending_work() == false`. | Coalesce only identical command kinds (or separate latest-scan and latest-replace-all mailbox slots), matching `SpellWorkerLoop`'s variant deferral. |
| `CONC-09` | P1 | `crates/folio-ui/src/search_worker.rs:854-858, 1090, 1118-1147`, `crates/folio-ui/src/app/search_ops.rs:457-469` | TOCTOU between `if !cancel.is_cancelled()` and `ready_replace_all.store(...)` publishes a cancelled batch after `cancel_replace_all()`. `handle_search_worker_update` returns early on that stale batch and drops the coalesced `SearchUpdated` refresh. | Guard `ready_replace_all` and progress updates under a mutex that re-checks `!cancel.is_cancelled()`, and continue pulling `SharedSearchCache` in `handle_search_worker_update` when a stale batch is ignored. |
| `CONC-10` | P1 | `crates/folio-core/src/document/mod.rs:986-1037`, `crates/folio-core/src/markdown/mod.rs:603-739`, `crates/folio-cite/src/worker.rs:352-393, 678-683` | `apply_tree_writeback` rebases `TreePatch::ReconcileBibliography` unconditionally without checking `base_version` or a monotonic bibliography sequence. A queued old writeback overwrites a newer `flush_sync` or user edit and forces extra CSL reformat cycles. | Attach a per-document monotonic `bib_epoch` (or check `wb.base_version` against the latest reconciled version/citations) and reject stale `DerivedBibliography` writebacks before calling `reconcile_bibliography`. |
| `CONC-11` | P2 | `crates/folio-spell/src/worker.rs:300-322`, `crates/folio-ui/src/search_worker.rs:374-390`, `crates/folio-typo/src/convergence.rs:80-88, 148, 376-380`, `crates/folio-core/src/doc_hub.rs:157-171`, `crates/folio-ui/src/app/update.rs:320-377` | Workers omit `Drop` (detaching threads without cancelling in-flight work), `HeightConvergenceWorker` lacks `EvalCancelToken` (disconnected `job_rx.is_empty()` stays `true`), channels are unbounded, and one shared writeback FIFO lets stale height bursts starve bibliography commits. | Implement `Drop` with cancel + close + join on every worker, give `HeightConvergenceWorker` an `EvalCancelToken`, replace unbounded worker queues with coalescing mailboxes, and prioritize `DerivedBibliography` and active-doc writebacks in `DocumentIndexHub`. |
| `CONC-12` | P2 | `crates/folio-core/src/block_eval.rs:134-156, 201-217, 263-277, 289-311`, `crates/folio-spell/src/worker.rs:595-615`, `crates/folio-ui/src/search_worker.rs:928-937` | Pool panic propagation (`resume_unwind`) kills background coordinator threads permanently (`has_pending_work()` stuck `true`). Uncaught drop panics shrink `BlockEvalPool`. `wait_while_helping` polls every 250 us and steals slow slices from unrelated batches. | Catch panics per job inside each coordinator loop (advancing `completed_seq`), catch panics around `task()` in `BlockEvalPool::new`, and avoid cross-batch stealing and 250 us timeout polling when no nested pool call exists. |
| `CONC-13` | P2 | `crates/folio-core/src/doc_hub.rs:250-304, 365-417`, `crates/folio-core/src/search.rs:436-477` | `SharedDocument::edit` drops the buffer mutex before `hub.publish_with_changes`. Concurrent writers on one `SharedDocument` (or racing `activate_document`) invert broadcast order, corrupting non-commutative `SearchIgnoreStore` offsets and regressing `latest_active_snapshot`. | Serialize publication order per document (and against `activate_document`) via a monotonic publish lock or sequenced broadcast queue, and guard `latest_active_snapshot` against version regression. |
| `CONC-14` | P2 | `crates/folio-spell/src/worker.rs:972-985, 1338-1367`, `crates/folio-typo/src/convergence.rs:203-231` | Incremental spell patches crossing `MAX_LEGACY_MINIMAP_BLOCKS` (1,024) produce a truncated or stale `DocumentMinimap`. `HeightConvergenceWorker::recenter_viewport` reuses a stale unmeasured `last_doc` snapshot, re-measuring already-measured blocks and missing O(1) root swaps. | Rebuild or clear `minimap` when `old_total` and `total` cross `MAX_LEGACY_MINIMAP_BLOCKS`, and refresh `HeightConvergenceWorker`'s snapshot from the live document or `latest_active_snapshot` on `recenter_viewport` and `resubmit_held`. |
| `CONC-15` | P3 | `crates/folio-core/src/doc_hub.rs:224-235, 306-313`, `crates/folio-ui/src/search_worker.rs:348, 870-875, 891-895`, `crates/folio-spell/src/script_lints.rs:158-250`, `crates/folio-spell/src/personal.rs:64-74` | Two `Relaxed` atomics tear `active_viewport()` (feeding huge windows to uncancellable `warm_viewport`), `broadcast` holds `RwLock` across callbacks, `SearchSubscriptionConfig::last_event` is write-only, `scan_document_script_lints` never polls cancel, `PersonalDictionary` temp path uses PID only, and `wait_idle` sleeps 2 ms in a loop. | Pack `active_viewport` into one `AtomicU64`, use `ArcSwap` for `subscribers`, remove `last_event` from `SearchSubscriptionConfig`, poll `EvalCancelToken` in `scan_document_script_lints`, add an atomic counter to temp filenames, and replace `wait_idle` sleep with a `Condvar`. |

## Detailed findings and thread interleavings

### CONC-01 (P0): `SpellWorker` unlocked config, `dict_epoch`, `enabled`, and `last_event` races (extends `fol-e20y`)

Citations:
- `crates/folio-spell/src/worker.rs:452-547` (`set_enabled`, `set_personal`, `set_session_ignore`, `set_cited_authors`, `resubmit_last`, `submit_with_config`, `on_document_event`)
- `crates/folio-spell/src/worker.rs:153-165` (`SharedSpellCache::block_spans`)
- `crates/folio-ui/src/app/mod.rs:885-893` (`CitationWorkerHooks::on_cited_authors`)
- `crates/folio-ui/src/doc_widget/mod.rs:874` (`DocumentWidget::draw` reading `spell_worker.dict_epoch()`)

`SpellWorker` receives calls concurrently from two OS threads: the UI thread (`on_document_event`, `set_enabled`, `set_personal`, `set_session_ignore`) and `folio-citations` (`CitationWorkerHooks::on_cited_authors` -> `set_cited_authors`). `submit_with_config` loads `dict_epoch`, `personal`, `session_ignore`, `cited_authors`, and `enabled` outside any lock, then calls `submit_for_doc`:

```rust
// crates/folio-spell/src/worker.rs:490-515
fn resubmit_last(&self) {
    let held = self.last_event.lock().ok().and_then(|g| g.clone());
    if let Some((doc_id, snapshot, viewport_blocks)) = held {
        self.submit_with_config(doc_id, snapshot, viewport_blocks);
    }
}

fn submit_with_config(
    &self,
    doc_id: u64,
    snapshot: DocumentSnapshot,
    viewport_blocks: Range<usize>,
) {
    self.submit_for_doc(
        doc_id,
        SpellJob {
            snapshot,
            viewport_blocks,
            dict_epoch: self.dict_epoch.load(Ordering::Acquire),
            personal: self.personal.load_full(),
            session_ignore: self.session_ignore.load_full(),
            cited_authors: self.cited_authors.load_full(),
            enabled: self.enabled.load(Ordering::Acquire),
        },
    );
}
```

where
- `self.last_event` = `Mutex<Option<(u64, DocumentSnapshot, Range<usize>)>>` holding the last active document event seen by `SpellWorker`.
- `self.dict_epoch` = `AtomicU64` bumped when `personal`, `session_ignore`, or `cited_authors` changes, and read on every render frame by `DocumentWidget::draw`.
- `self.enabled` = `AtomicBool` controlling whether spellcheck runs.
- `self.submit_for_doc` = helper that increments `submitted_seq` and sends `SpellWorkerCommand::Check` on `cmd_tx`.

#### Interleaving 1A: permanent disappearance of all spellcheck underlines (`dict_epoch` rollback)

```text
Time | Thread B (UI: on_document_event)          | Thread A (folio-citations: set_cited_authors) | Thread C (folio-spellcheck)
-----+-------------------------------------------+-----------------------------------------------+----------------------------
t1   | submit_with_config(doc=1, snap_v2)        |                                               |
     | loads dict_epoch = 1 (worker.rs:508)      |                                               |
     | [preempted before submit_for_doc]         |                                               |
t2   |                                           | cited_authors.store(new_authors) (line 484)   |
     |                                           | dict_epoch.fetch_add(1) -> 2 (line 485)       |
     |                                           | resubmit_last() -> seq = 10, dict_epoch = 2   |
     |                                           | sends Check { seq: 10, dict_epoch: 2 }        |
t3   | [resumes]                                 |                                               |
     | submit_for_doc -> seq = 11, dict_epoch=1  |                                               |
     | sends Check { seq: 11, dict_epoch: 1 }    |                                               |
t4   |                                           |                                               | coalesces seq 10 -> runs seq 11
     |                                           |                                               | spans.prepare_epoch(1, total)
     |                                           |                                               | store_script_overlay(1, ...)
     |                                           |                                               | completed_seq = 11
t5   | DocumentWidget::draw (doc_widget:874):    |                                               |
     | passes dict_epoch = worker.dict_epoch()=2 |                                               |
     | spell_cache.block_spans(gen, 2):          |                                               |
     | table.epoch == Some(1) != Some(2) -> None |                                               |
     | ALL canvas red/amber underlines vanish!   |                                               |
```

#### Interleaving 1B: `resubmit_last` overtakes `ActiveSwitch` (`fol-e20y`) and `on_cited_authors` TOCTOU

```text
Time | Thread A (folio-citations)                | Thread B (UI: switch tab 1 -> 2)              | Thread C (folio-spellcheck)
-----+-------------------------------------------+-----------------------------------------------+----------------------------
t1   | app/mod.rs:888: hub.active_doc_id() == 1  |                                               |
     | set_cited_authors(authors_1)              |                                               |
     | resubmit_last() clones (doc=1, snap_1)    |                                               |
     | releases self.last_event (worker.rs:491)  |                                               |
     | [preempted]                               |                                               |
t2   |                                           | hub.activate_document(2, snap_2, vp_2)        |
     |                                           | last_event = Some((2, snap_2, vp_2))          |
     |                                           | submit_for_doc -> seq = 10 (doc=2)            |
t3   | [resumes]                                 |                                               |
     | submit_with_config(doc=1, snap_1)         |                                               |
     | submit_for_doc -> seq = 11 (doc=1)        |                                               |
t4   |                                           |                                               | discards seq 10 (doc=2)
     |                                           |                                               | publishes doc=1 issues forever
```

#### Interleaving 1C: zombie spellcheck after `set_enabled(false)`

```text
Time | Thread A (folio-citations: set_cited_authors) | Thread B (UI: set_enabled(false))         | Thread C (folio-spellcheck)
-----+-----------------------------------------------+-------------------------------------------+----------------------------
t1   | resubmit_last() loads enabled = true (512)    |                                           |
     | [preempted before submit_for_doc]             |                                           |
t2   |                                               | enabled.swap(false) -> prev = true        |
     |                                               | resubmit_last() -> seq = 10, enabled=false|
t3   | [resumes]                                     |                                           |
     | submit_for_doc -> seq = 11, enabled = true    |                                           |
t4   |                                               |                                           | discards seq 10 (disabled)
     |                                               |                                           | sweeps doc with enabled=true
     |                                               |                                           | repopulates doc_issues while paused
```

#### Minimal fix design

Group mutable submission state inside one `submit_lock: Mutex<SpellSubmitState>` that owns `last_event`, `enabled`, `dict_epoch`, `personal`, `session_ignore`, `cited_authors`, and the coalescing mailbox slot (or channel send):

1. Keep the wait-free read mirrors (`dict_epoch: AtomicU64`, `personal`, `session_ignore`, `cited_authors: ArcSwap<...>`) for `DocumentWidget::draw` and `predict_active_ghost`, updating them only while holding `submit_lock`.
2. Add `set_cited_authors_for_doc(&self, doc_id: u64, authors: Arc<HashSet<String>>)` that checks `state.last_event.as_ref().is_some_and(|e| e.0 == doc_id)` inside `submit_lock` before updating `cited_authors`, bumping `dict_epoch`, and submitting. This removes both the `app/mod.rs:888` TOCTOU and all three interleavings above.

---

### CONC-02 (P0): Non-atomic `submitted_seq` + `send()` channel inversion, non-monotonic coalescing, and `completed_seq.store()` regression

Citations:
- `crates/folio-spell/src/worker.rs:414-419, 622-638, 730-758, 783, 874, 1061`
- `crates/folio-typo/src/convergence.rs:180-185, 347-355, 465-480`
- `crates/folio-ui/src/search_worker.rs:546-551, 640-655, 742-757, 840-849, 939-956`

In `SpellWorker` and `HeightConvergenceWorker`, multiple threads increment `submitted_seq` with `fetch_add(1)` and then send `(seq, job)` on an unlocked `crossbeam_channel::Sender`:

```rust
// crates/folio-spell/src/worker.rs:414-419
fn submit_for_doc(&self, doc_id: u64, job: SpellJob) {
    let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
    let _ = self
        .cmd_tx
        .send(SpellWorkerCommand::Check { seq, doc_id, job });
}

// crates/folio-spell/src/worker.rs:622-627
while let Ok(newer) = self.cmd_rx.try_recv() {
    match (&current, newer) {
        (SpellWorkerCommand::Check { seq, .. }, next @ SpellWorkerCommand::Check { .. }) => {
            self.completed_seq.fetch_max(*seq, Ordering::AcqRel);
            current = next;
        }
```

where
- `submitted_seq` = process-local monotonic count of submitted spellcheck jobs.
- `completed_seq` = monotonic watermark checked by `has_pending_work()` (`completed_seq < submitted_seq`).
- `current` = the command popped first from `cmd_rx`.
- `newer` = the next command popped by `try_recv()`, assumed without check to have a higher `seq` than `current`.

The exact same pattern exists in `HeightConvergenceWorker::submit_job` (`convergence.rs:180-185`), `coalesce_queued_jobs` (`convergence.rs:471-477`), and `ConvergenceRunner::run` (`convergence.rs:351`, `self.completed_seq.store(seq, Ordering::Release)`).

#### Interleaving 2A: silent drop of newest job and `BlockEvalCache` wipe in `SpellWorker`

```text
Time | Thread A (folio-citations)        | Thread B (UI thread)              | Thread C (folio-spellcheck)
-----+-----------------------------------+-----------------------------------+-----------------------------------------
t1   | submitted_seq.fetch_add(1) -> 1   |                                   | [busy on prior job]
     | [preempted before cmd_tx.send]    |                                   |
t2   |                                   | submitted_seq.fetch_add(1) -> 2   |
     |                                   | cmd_tx.send(Check { seq: 2 })     |
t3   | [resumes]                         |                                   |
     | cmd_tx.send(Check { seq: 1 })     |                                   |
     | Queue is now: [Check(2), Check(1)]|                                   |
t4   |                                   |                                   | recv() -> Check(2)
     |                                   |                                   | coalesce_command():
     |                                   |                                   |   try_recv() -> Check(1)
     |                                   |                                   |   completed_seq.fetch_max(2) -> 2
     |                                   |                                   |   current = Check(1)  <-- DROPS seq 2!
t5   |                                   |                                   | process_job(seq=1):
     |                                   |                                   |   spans.prepare_epoch(job_1.epoch)
     |                                   |                                   |   warm_viewport -> is_superseded(1)=true
     |                                   |                                   |   returns early (line 754)
     |                                   |                                   | RESULT: seq 2 is PERMANENTLY LOST;
     |                                   |                                   | completed_seq == 2 == submitted_seq!
```

#### Interleaving 2B: `completed_seq` regression sticks `has_pending_work()` at `true` forever

```text
Time | Thread A (folio-citations)        | Thread B (UI thread)              | Thread C (folio-height-convergence)
-----+-----------------------------------+-----------------------------------+-----------------------------------------
t1   | submitted_seq.fetch_add(1) -> 5   |                                   | [idle in job_rx.recv()]
     | [preempted before job_tx.send]    |                                   |
t2   |                                   | submitted_seq.fetch_add(1) -> 6   |
     |                                   | job_tx.send((6, job_B))           |
t3   |                                   |                                   | recv() -> (6, job_B)
     |                                   |                                   | finishes job_B
     |                                   |                                   | completed_seq.store(6, Release)
t4   | [resumes]                         |                                   |
     | job_tx.send((5, job_A))           |                                   |
t5   |                                   |                                   | recv() -> (5, job_A)
     |                                   |                                   | finishes stale job_A
     |                                   |                                   | completed_seq.store(5, Release) <-- REGRESS!
t6   | has_pending_work():               |                                   |
     | completed_seq(5) < submitted(6)   |                                   |
     | STUCK true FOREVER!               |                                   |
```

In `SpellWorker`, the identical regression happens in `process_job` when `seq = 1` has `!job.enabled` (`worker.rs:731-736`), because that branch neither checks `is_superseded(seq)` nor uses `fetch_max`.

#### Minimal fix design

1. Serialize `submitted_seq` increment and job enqueue inside the same mutex (best: replace the unbounded channel with a `Mutex<MailboxState> + Condvar` holding only the latest pending job slot).
2. In any coalescing loop, compare sequence numbers (`if newer_seq > seq`) so an older sequence can never replace a newer one.
3. Replace every `completed_seq.store(seq, Ordering::Release)` (`worker.rs:735, 783, 874, 1061` and `convergence.rs:351`) with `completed_seq.fetch_max(seq, Ordering::AcqRel)`.
4. In `SpellWorkerLoop::process_job`, check `if self.is_superseded(seq) { return; }` at line 730 before both the `!job.enabled` clear branch and `self.cache.spans.prepare_epoch(...)`.

---

### CONC-03 (P0): Torn multi-`ArcSwap` reads on `SharedSearchCache` cause slice-index panic

Citations:
- `crates/folio-ui/src/search_worker.rs:151-154, 268-301, 577-579, 821-822, 1157-1165, 1369-1372, 1411-1413`
- `crates/folio-ui/src/app/search_ops.rs:335-338`

`SharedSearchCache` stores four coupled fields in four independent `ArcSwap` slots (`search_worker.rs:151-154`). `publish_results` and `clear_outputs_for_seq` acquire `publish_lock`, but readers load the four `ArcSwap`s sequentially without holding `publish_lock`:

```rust
// crates/folio-ui/src/search_worker.rs:292-300
let _guard = self.publish_lock.lock().expect("search publish lock");
if self.latest_search_seq.load(Ordering::Acquire) != seq {
    return None;
}
self.matches.store(Arc::new(matches));
self.block_runs.store(Arc::new(runs));
self.error.store(Arc::new(None));
self.meta.store(Arc::new(meta));

// crates/folio-ui/src/app/search_ops.rs:335-338
let meta = self.services.search_cache.meta();
let err = self.services.search_cache.error();
let matches = self.services.search_cache.matches();
let runs = self.services.search_cache.block_runs();
```

where
- `self.matches` = `ArcSwap<Vec<SearchMatchSpan>>` storing flat match spans.
- `self.block_runs` = `ArcSwap<Vec<BlockMatchRun>>` storing `(block_idx, first_match, count)` indices into `self.matches`.
- `self.error` = `ArcSwap<Option<String>>` storing regex compile errors.
- `self.meta` = `ArcSwap<SearchSnapshotMeta>` storing `(doc_id, buffer_id, doc_version, query_epoch, replacement_epoch, scanning, replacements_ready)`.

#### Interleaving 3: torn `(matches, block_runs)` leads to `first > end` slice panic

```text
Time | Thread A (UI: pull_search_cache_snapshot)     | Thread B (folio-search: publish_results)
-----+-----------------------------------------------+-----------------------------------------------
t1   | meta = cache.meta()  -> Phase 1 (2 matches)   |
     | err  = cache.error() -> None                  |
     | matches = cache.matches() -> len = 2          |
     | [preempted before line 338]                   |
t2   |                                               | publish_results(Phase 2: 500 matches):
     |                                               |   self.matches.store(500 matches)  (line 296)
     |                                               |   self.block_runs.store(runs with  (line 297)
     |                                               |     first_match = 450, count = 5)
     |                                               |   self.meta.store(scanning = false)(line 299)
t3   | [resumes]                                     |
     | runs = cache.block_runs() -> first_match=450! |
     | UI stores matches(len=2) + runs(first=450)    |
t4   | Consumer slices &matches[first..end] where    |
     | first = 450, end = min(455, 2) = 2:           |
     | PANIC: slice index starts at 450 ends at 2!   |
```

The identical torn-read hazard occurs in `SearchWorker::assemble_inline_replace_all` (`search_worker.rs:821-822`), `SearchWorkerLoop::resolve_spans_for_replace_all` (`search_worker.rs:1157-1165`), and `SearchWorker::apply_incremental_patch` (`search_worker.rs:483, 577-578`).

#### Minimal fix design

Combine the four fields into one immutable `SearchSnapshot` struct stored inside one `ArcSwap<SearchSnapshot>`:

```rust
pub struct SearchSnapshot {
    pub matches: Arc<Vec<SearchMatchSpan>>,
    pub block_runs: Arc<Vec<BlockMatchRun>>,
    pub error: Option<String>,
    pub meta: SearchSnapshotMeta,
}
```

where
- `SearchSnapshot` = one consistent published snapshot of search matches, run index, error state, and metadata.

All readers call one `cache.snapshot() -> Arc<SearchSnapshot>`. `apply_incremental_patch` reads its base snapshot and compares `Arc::ptr_eq` (or `meta`) under `publish_lock` before committing.

---

### CONC-04 (P0): Split-pane `TreeWriteback::heights` infinite ping-pong loop breaks zero idle CPU

Citations:
- `crates/folio-ui/src/doc_widget/mod.rs:979-990`
- `crates/folio-ui/src/render_list/mod.rs:334` (`clamped_frame_typography`)
- `crates/folio-core/src/doc_hub.rs:145-152` (`WritebackSender::send`)
- `crates/folio-ui/src/app/update.rs:320-352` (`drain_index_hub_writebacks`)
- `crates/folio-ui/src/app/mod.rs:867` (hardcoded `1280.0` initial width in `HeightConvergenceWorker`)

In `DocumentWidget::sync_frame_geometry_and_heights`, every rendered pane compares its own clamped-width measured heights against `snap.block(idx).height()` and pushes a `TreeWriteback::heights` whenever any block differs by at least `0.01 px`:

```rust
// crates/folio-ui/src/doc_widget/mod.rs:979-990
if !prepared.measured_heights.is_empty() {
    let height_changed = prepared.measured_heights.iter().any(|entry| {
        entry.block_idx < snap.block_count()
            && (snap.block(entry.block_idx).height() - entry.height_px).abs() >= 0.01
    });
    let wb = TreeWriteback::heights(doc_id, snap, None, prepared.measured_heights);
    if height_changed {
        let _ = self.services.index_hub.writeback_sender().send(wb);
    } else {
        let _ = self.view.doc.apply_writeback(wb);
    }
}
```

where
- `prepared.measured_heights` = measured heights computed for this pane's `clamped_frame_typography(&params.typo, bounds.width)`.
- `snap` = snapshot of the shared `DocumentBuffer` displayed in both split panes.
- `writeback_sender().send(wb)` = enqueues `wb` and unconditionally fires `WorkerEvent::WritebackReady`.

#### Interleaving 4: infinite frame-to-frame height oscillation across unequal split panes

```text
Frame | Left Pane (width = 450px, measure = 354px) | Right Pane (width = 900px, measure = 700px) | DocumentBuffer block 0 height
------+--------------------------------------------+---------------------------------------------+------------------------------
  1   | draw(): measures block 0 = 240px           |                                             | 120px
      | |120 - 240| >= 0.01 -> sends wb(240px)     |                                             |
      |                                            | draw(): measures block 0 = 120px            | 120px
      |                                            | |120 - 120| < 0.01 -> no writeback          |
  -   | update(WritebackReady): commits 240px -> triggers Frame 2                                | 240px
  2   | draw(): 240px == 240px -> no writeback     |                                             | 240px
      |                                            | draw(): measures block 0 = 120px            | 240px
      |                                            | |240 - 120| >= 0.01 -> sends wb(120px)      |
  -   | update(WritebackReady): commits 120px -> triggers Frame 3                                | 120px
  3   | draw(): |120 - 240| >= 0.01 -> wb(240px)   | ... REPEATS FOREVER AT 60 FPS (IDLE CPU > 0)|
```

A smaller version of the same conflict happens on every edit in a narrow single pane because `HeightConvergenceWorker` initializes with width `1280.0` (`app/mod.rs:867`) and `handle_viewport_changed_signal` never updates `HeightConvergenceWorker`'s typography width.

#### Minimal fix design

1. Gate `TreeWriteback::heights` emission in `DocumentWidget::sync_frame_geometry_and_heights` so only one designated authority pane per `doc_id` (the focused pane when showing `doc_id`, or the first pane showing `doc_id` if unfocused) writes heights back into `DocumentBuffer`.
2. Call `notify_typography_changed()` when the active pane's clamped `measure_px` actually changes on resize or split.

---

### CONC-05 (P1): `BlockEvalCache` overflow reset wipes all non-edited spellcheck underlines permanently

Citations:
- `crates/folio-core/src/block_eval.rs:404-406, 471-500`
- `crates/folio-spell/src/worker.rs:41, 739-750, 810-819`
- `crates/folio-ui/src/search_worker.rs:593-608`

`BlockEvalCache::ensure_epoch_table` (`block_eval.rs:479-499`) reclaims old generations by swapping in a fresh empty `EpochTable` whenever `cur.map.len() > cur.max_entries` (`65,536` for a typical document). `prepare_epoch` discards the fact that a swap occurred:

```rust
// crates/folio-spell/src/worker.rs:739-750
self.cache
    .spans
    .prepare_epoch(job.dict_epoch, job.snapshot.block_count());
...
if self.try_incremental_patch(seq, doc_id, &job, &ctx) {
    return;
}
```

where
- `self.cache.spans` = `Arc<BlockEvalCache<u64, Option<Arc<[SpellSpan]>>>>` queried by the renderer via `block_spans(block.generation, dict_epoch)`.
- `try_incremental_patch` = fast path that checks `last.dict_epoch == job.dict_epoch` and evaluates only `dirty_range` (`<= 256` blocks).

#### Schedule 5: 65,537th keystroke empties `spans` table while incremental path succeeds

```text
Step | Thread (folio-spellcheck)                                    | spans table state
-----+--------------------------------------------------------------+---------------------------------------
  1  | Initial sweep populates 500 blocks at dict_epoch = 1         | epoch=1, 500 live entries
  2  | User types 65,037 keystrokes in block 12 (~11k words).       | epoch=1, 65,537 entries (> 65,536 cap)
     | Each edit allocates a new block.generation and inserts it.   | (500 live + 65,037 dead generations)
  3  | process_job calls spans.prepare_epoch(1, 500) (line 740).    | ensure_epoch_table sees len > max ->
     |                                                              | swaps in BRAND-NEW EMPTY epoch=1 table
  4  | try_incremental_patch sees last.dict_epoch == 1 -> succeeds! | Inserts ONLY block 12 (1 entry).
     | Returns true at line 749; skips warm_viewport & sweep.       | Blocks 0..11, 13..499 are MISSING!
  5  | Renderer calls spell_cache.block_spans(gen, 1) on every      | Returns None for 499 of 500 blocks!
     | visible block -> all other red underlines vanish forever.    | Subsequent edits stay on fast path!
```

The same overflow wipe occurs in `SearchWorker::apply_incremental_patch` (`search_worker.rs:593-608`), where `repl_cache.prepare_epoch` can reset the table and still mark `replacements_ready = true` after warming only `dirty_runs`.

#### Minimal fix design

Change `BlockEvalCache::prepare_epoch(&self, epoch: E, expected_blocks: usize) -> bool` to return `true` whenever a new `EpochTable` was swapped in. In `SpellWorkerLoop::process_job`, if `spans_reset` is `true`, set `self.last_published = None` before calling `try_incremental_patch` so `warm_viewport` and `sweep_document` repopulate the new table. In `SearchWorker::apply_incremental_patch`, if `repl_cache.prepare_epoch` returns `true`, treat `same_repl_ready` as `false` and dispatch `WarmReplacements`.

---

### CONC-06 (P1): Cancelled jobs roll `BlockEvalCache` backward to stale epochs

Citations:
- `crates/folio-core/src/block_eval.rs:238-242, 471-500`
- `crates/folio-ui/src/search_worker.rs:496-498, 970-976, 1321`
- `crates/folio-spell/src/worker.rs:739-741`

In `BlockEvalPool::eval_sparse`, cancellation is checked before `ensure_epoch_table`, not inside `swap_lock`:

```rust
// crates/folio-core/src/block_eval.rs:238-242
if job.cancel.is_cancelled() {
    return None;
}

let table = cache.ensure_epoch_table(job.epoch, total);
```

where
- `job.cancel` = `EvalCancelToken` watching `latest_search_seq` or `submitted_seq`.
- `cache.ensure_epoch_table` = locks `swap_lock` and unconditionally replaces `self.table` whenever `cur.epoch != Some(&job.epoch)`.

#### Interleaving 6: cancelled `Scan(epoch=1)` wipes `span_cache` populated for `epoch=2`

```text
Time | Thread A (folio-search: Scan seq=1, epoch=1) | Thread B (UI: submit_search seq=2, epoch=2)
-----+----------------------------------------------+-----------------------------------------------
t1   | eval_sparse(): job.cancel.is_cancelled()     |
     | -> false (latest_search_seq == 1)            |
     | [preempted between lines 238 and 242]        |
t2   |                                              | latest_search_seq.fetch_add(1) -> 2
     |                                              | span_cache.prepare_epoch(2, total) -> epoch=2
     |                                              | completes inline scan (<= 512 blocks) into
     |                                              | epoch=2 table; publishes matches for epoch=2
t3   | [resumes at line 242]                        |
     | cache.ensure_epoch_table(epoch=1, total)     |
     | -> SWAPS span_cache BACK TO EMPTY epoch=1!   |
t4   | eval_slice_sparse checks cancel -> None      | Next incremental edit at epoch=2 misses every
     |                                              | cached block and forces full table rebuild!
```

`warm_replacements_parallel` (`search_worker.rs:1321`) has an even wider window because it calls `job.repl_cache.prepare_epoch(job.epoch, job.runs.len())` with zero cancellation check before it.

#### Minimal fix design

Add `ensure_epoch_table_if_active(&self, epoch: E, expected_blocks: usize, cancel: &EvalCancelToken) -> Option<Arc<EpochTable<E, V>>>` that checks `if cancel.is_cancelled() { return None; }` both on the fast path and again *after* acquiring `self.swap_lock` before storing `fresh`. Use it in `eval_sparse`, `warm_replacements_parallel`, and `SpellWorkerLoop::process_job`.

---

### CONC-07 (P1): Three `HeightConvergenceWorker` races (overtake, lost `AllBlocks`, stale-typography overwrite)

Citations:
- `crates/folio-typo/src/convergence.rs:188-254, 305-327, 347-380, 440-480`
- `crates/folio-core/src/doc_hub.rs:68-97`
- `crates/folio-core/src/sum_tree/mod.rs:1258-1261`
- `crates/folio-ui/src/doc_widget/mod.rs:979-990`

#### Interleaving 7A: `resubmit_held` lock-release race against `ActiveSwitch`

`resubmit_held` (`convergence.rs:237-253`, called from `folio-citations` via `notify_labels_changed`) and `recenter_viewport` (`convergence.rs:211-230`) release `sub.last_doc` before calling `submit_job`:

```text
Time | Thread A (folio-citations: notify_labels_changed(1)) | Thread B (UI: ActiveSwitch doc 1 -> 2)
-----+------------------------------------------------------+------------------------------------------
t1   | locks sub.last_doc, clones (doc=1, snap_1, c=0)      |
     | releases sub.last_doc (line 237)                     |
     | [preempted]                                          |
t2   |                                                      | on_document_event(doc=2, snap_2):
     |                                                      |   sub.last_doc = Some((2, snap_2, c=0))
     |                                                      |   submit_job(seq=2, doc=2, snap_2)
t3   | [resumes]                                            |
     | submit_job(seq=3, doc=1, snap_1)                     |
     | -> supersedes doc=2; doc=2 never converges!          |
```

#### Interleaving 7B: mid-flight preemption drops `AllBlocks` scope permanently

```text
Time | Thread A (UI thread)                         | Thread B (folio-height-convergence)
-----+----------------------------------------------+--------------------------------------------------
t1   | set_typography(24px) -> submits Job 1        |
     | (scope = AllBlocks, 2,000 blocks)            |
t2   |                                              | Starts Job 1 (AllBlocks). Measures blocks 0..128
     |                                              | at 24px. Blocks 128..2000 stay Measured(16px).
t3   | User types 1 char in block 5 ->              |
     | on_document_event submits Job 2              |
     | (scope = OnlyUnmeasured)                     |
t4   |                                              | Line 377: !self.job_rx.is_empty() == true!
     |                                              | Flushes batch 0..128, returns Some(false) (379).
     |                                              | Line 348: recv() pops Job 2 (OnlyUnmeasured).
     |                                              | Job 1's AllBlocks flag was NEVER preserved!
t5   |                                              | Job 2 measures ONLY block 5 and exits.
     |                                              | Blocks 128..2000 remain stuck at 16px height!
```

#### Interleaving 7C: stale-typography partial flush overwrites newer UI-draw heights

```text
Time | Thread A (UI thread)                         | Thread B (folio-height-convergence: Job 1, 16px)
-----+----------------------------------------------+--------------------------------------------------
t1   |                                              | Measures blocks 0..40 at 16px into `batch`.
t2   | User changes font size 16px -> 24px.         |
     | set_typography(24px) enqueues Job 2 (24px).  |
     | DocumentWidget::draw measures visible blocks |
     | 0..20 at 24px and sends wb_24px on           |
     | writeback_tx (doc_widget/mod.rs:986).        |
t3   |                                              | Line 377: sees !self.job_rx.is_empty()!
     |                                              | Line 378: calls flush_height_batch() with the
     |                                              | STALE 16px batch -> sends wb_16px AFTER wb_24px!
t4   | drain_index_hub_writebacks():                |
     |   1. commits wb_24px (blocks 0..20 = 24px)   |
     |   2. commits wb_16px: block.generation       |
     |      matches (typography didn't bump gen)!   |
     |      OVERWRITES blocks 0..20 BACK TO 16px!   |
```

#### Minimal fix design

1. Serialize `last_doc`, `config`, `layout_epoch: u64`, and mailbox submission inside one `Mutex<ConvergenceSubmitState>`.
2. Increment `layout_epoch` on every `set_typography` and `notify_labels_changed`, attach `layout_epoch` to `ConvergenceJob` and `TreeWriteback::heights`, and reject any height writeback whose `layout_epoch < doc_active_layout_epoch` at drain time.
3. In `ConvergenceRunner`, when `process_writeback_job` is preempted (`Some(false)`), drop any partial `batch` instead of flushing it if the newer job has a higher `layout_epoch`, and preserve `pending_all_blocks_doc: Option<u64>` until an `AllBlocks` pass completes for that document.

---

### CONC-08 (P1): `SearchWorkerLoop::coalesce_queued` drops `Scan` behind `ReplaceAll`, leaving `scanning: true` stuck

Citations:
- `crates/folio-ui/src/search_worker.rs:939-956, 1083-1088, 1152-1175`
- `crates/folio-ui/src/app/search_ops.rs:646-688`

`SearchWorkerLoop::coalesce_queued` unconditionally replaces `current` with `newer` across distinct command variants:

```rust
// crates/folio-ui/src/search_worker.rs:939-956
fn coalesce_queued(&self, mut current: WorkerCommand) -> WorkerCommand {
    while let Ok(newer) = self.cmd_rx.try_recv() {
        match &current {
            WorkerCommand::Scan(old) => {
                self.completed_scan_seq.fetch_max(old.seq, Ordering::AcqRel);
            }
            WorkerCommand::WarmReplacements(old) => {
                self.completed_scan_seq.fetch_max(old.seq, Ordering::AcqRel);
            }
            WorkerCommand::ReplaceAll(old) => {
                self.completed_replace_id
                    .fetch_max(old.job_id, Ordering::AcqRel);
            }
        }
        current = newer;
    }
    current
}
```

where
- `current` = first command popped from `cmd_rx` (`Scan`, `WarmReplacements`, or `ReplaceAll`).
- `newer` = next command queued in `cmd_rx`.

#### Interleaving 8: `ReplaceAll` discards pending `Scan`, leaving `meta.scanning == true` forever

```text
Time | Thread A (UI thread, >512-block doc)         | Thread B (folio-search)
-----+----------------------------------------------+---------------------------------------------
t1   | User enters query "foo":                     | [busy finishing prior job]
     | Phase 1 publishes viewport matches with      |
     | meta.scanning = true, submitted_scan_seq=1 |
     | Sends WorkerCommand::Scan(seq=1).          |
t2   | User clicks Replace All while scanning=true  |
     | (allowed by search_ops.rs:648).            |
     | Sends WorkerCommand::ReplaceAll(job_id=1). |
t3   |                                              | recv() -> Scan(seq=1)
     |                                              | coalesce_queued():
     |                                              |   try_recv() -> ReplaceAll(job_id=1)
     |                                              |   completed_scan_seq.fetch_max(1) -> 1
     |                                              |   current = ReplaceAll(1) <-- DROPS Scan(1)!
t4   | User clicks Cancel Replace All (or edits     | run_replace_all(1) sees cancel -> exits.
     | doc before commit).                          | completed_replace_id = 1.
t5   | UI shows "Scanning..." & partial matches     | has_pending_work() == false (1 >= 1, 1 >= 1).
     | FOREVER because Scan(1) was dropped!         |
```

#### Minimal fix design

Store `pending_scan: Option<ScanOrWarm>` and `pending_replace_all: Option<ReplaceAllWorkerJob>` as separate slots in a `Mutex + Condvar` mailbox (or defer mismatched command variants in `coalesce_queued` as `SpellWorkerLoop::coalesce_command` does).

---

### CONC-09 (P1): `ReplaceAll` cancel TOCTOU publishes cancelled batch and drops `SearchUpdated`

Citations:
- `crates/folio-ui/src/search_worker.rs:854-858, 1090, 1118-1147`
- `crates/folio-ui/src/app/search_ops.rs:457-469`

`run_replace_all` checks `!cancel.is_cancelled()` at line 1132, then stores into `ready_replace_all` at line 1133 without holding a lock shared with `cancel_replace_all()`:

```rust
// crates/folio-ui/src/search_worker.rs:854-858
pub fn cancel_replace_all(&self) {
    self.cache.replace_cancel_seq.fetch_add(1, Ordering::AcqRel);
    self.cache.ready_replace_all.store(Arc::new(None));
    self.cache.set_replace_all_progress(0, 0);
}

// crates/folio-ui/src/search_worker.rs:1132-1144
if !cancel.is_cancelled() {
    self.cache
        .ready_replace_all
        .store(Arc::new(Some(ReadyReplaceAllBatch { ... })));
    published_rev = Some(self.cache.revision.fetch_add(1, Ordering::Release) + 1);
}
```

where
- `replace_cancel_seq` = `AtomicU64` bumped on cancellation or new search submission.
- `ready_replace_all` = `ArcSwap<Option<ReadyReplaceAllBatch>>` drained by `FolioApp::handle_search_worker_update`.

#### Interleaving 9: cancelled `ReplaceAll` overwrites cleared slot and causes `handle_search_worker_update` to skip active search update

```text
Time | Thread A (folio-search: ReplaceAll job=1)    | Thread B (UI thread)
-----+----------------------------------------------+----------------------------------------------
t1   | Line 1132: !cancel.is_cancelled() -> true    |
     | [preempted before line 1133]                 |
t2   |                                              | User edits query -> submit_search:
     |                                              |   cancel_replace_all():
     |                                              |     replace_cancel_seq -> 2
     |                                              |     ready_replace_all.store(None)
     |                                              |     set_replace_all_progress(0, 0)
     |                                              |   launches Scan(seq=2) -> emits SearchUpdated
t3   | [resumes at line 1133]                       |
     | ready_replace_all.store(Some(batch job=1))   |
     | emits SearchUpdated (coalesced with Scan 2!) |
t4   |                                              | update(WorkerEvent::SearchUpdated):
     |                                              |   handle_search_worker_update (search_ops:458)
     |                                              |   take_ready_replace_all() -> Some(job=1)
     |                                              |   returns commit_ready_replace_all_batch(1)
     |                                              |   (discards job=1, SKIPS lines 462-467!)
     |                                              |   UI misses Scan(seq=2) update!
```

Similarly, `set_replace_all_progress(done, total)` at lines 1090 and 1119 can overwrite the `(0, 0)` reset after `cancel_replace_all()`.

#### Minimal fix design

1. Guard `cancel_replace_all`, `ready_replace_all.store`, and `set_replace_all_progress` with `self.cache.publish_lock` (or a dedicated `replace_lock`), re-checking `!cancel.is_cancelled()` inside the lock.
2. In `FolioApp::handle_search_worker_update` (`app/search_ops.rs:458-468`), fall through to `pull_search_cache_snapshot(true)` when a dequeued `ReadyReplaceAllBatch` is stale and ignored.

---

### CONC-10 (P1): Unversioned `DerivedBibliography` rebase regresses live bibliography and triggers churn

Citations:
- `crates/folio-core/src/document/mod.rs:986-1037`
- `crates/folio-core/src/markdown/mod.rs:603-739`
- `crates/folio-cite/src/worker.rs:352-393, 678-683`

When `wb.base_root` no longer matches `self.tree`, `DocumentBuffer::apply_tree_writeback` rebases `TreePatch::ReconcileBibliography` unconditionally:

```rust
// crates/folio-core/src/document/mod.rs:1025-1035
TreePatch::ReconcileBibliography {
    heading_title,
    entries,
} => {
    let changed = reconcile_bibliography(self, &heading_title, &entries);
    WritebackOutcome {
        changed,
        swapped_root: false,
        origin: EditOrigin::DerivedBibliography,
    }
}
```

where
- `wb` = `TreeWriteback` carrying `base_version`, `base_root`, and `TreePatch::ReconcileBibliography`.
- `reconcile_bibliography` = replaces the document's managed bibliography section with `entries` and bumps `self.version`.

#### Interleaving 10: queued old bibliography writeback clobbers newer `flush_sync` commit

```text
Time | Thread A (folio-citations)                   | Thread B (UI thread)
-----+----------------------------------------------+-----------------------------------------------
t1   | Formats doc v1 (cites [@a]).                 |
     | Enqueues wb_1 (base_version=1, entries=[A])  |
     | onto index_hub.writeback_tx.                 |
t2   |                                              | User inserts [@b] (v2) and hits Ctrl+S.
     |                                              | save_active_document -> flush_sync(v2):
     |                                              |   commits bibliography [A, B] -> doc v3.
     |                                              |   writes v3 to disk.
t3   |                                              | Next update turn: drain_index_hub_writebacks()
     |                                              | pops wb_1 (base_version=1, entries=[A])!
     |                                              | matches_root_pin == false -> rebase path:
     |                                              |   reconcile_bibliography(doc, ..., &[A])!
     |                                              | OVERWRITES [A, B] BACK TO STALE [A] (doc v4)!
     |                                              | Broadcasts DerivedBibliography(v4).
t4   | Receives v4 (cites [@a, @b], bib=[A]) ->     |
     | bib_matches == false -> reruns Hayagriva CSL |
     | and enqueues wb_2 ([A, B]) -> doc v5.      | Autosave/export between t3 and t4 gets stale
     |                                              | bibliography [A]!
```

Fixed-point termination check: aside from this stale-rebase regression cycle, a single current `DerivedBibliography` writeback *does* reach a zero-work fixed point in `CitationWorker`, because `BlockData::BibliographyEntry::supports_inline_markdown()` returns `false` (`crates/folio-core/src/document/block.rs:634-645`) and `format_document_citations` emits headings inside `MANAGED_BIB_HEADINGS` (`Works Cited`, `Bibliography`, `Notes`).

#### Minimal fix design

Track a per-document monotonic `last_bib_base_version` (or `bib_revision` atomic on `CitationWorker` shared with `DocumentIndexHub`) updated by both `flush_sync` and `CitationWorker`. Reject any `DerivedBibliography` writeback whose `wb.base_version < last_bib_base_version` (or whose `wb.base_version < doc.version()` when a newer `User` edit already modified citations, letting `CitationWorker`'s newer pass commit instead).

---

### CONC-11 (P2): Missing `Drop` shutdown, missing `EvalCancelToken` in `HeightConvergenceWorker`, unbounded queues, and drain starvation

Citations:
- `crates/folio-spell/src/worker.rs:300-322`
- `crates/folio-ui/src/search_worker.rs:374-390`
- `crates/folio-typo/src/convergence.rs:80-88, 148-149, 376-380, 421-423`
- `crates/folio-core/src/doc_hub.rs:157-171`
- `crates/folio-ui/src/app/update.rs:320-377`

1. **Detached zombie threads on drop**: `SpellWorker`, `SearchWorker`, and `HeightConvergenceWorker` each store `_handle: Option<JoinHandle<()>>` and implement no `Drop`. Dropping the worker disconnects `cmd_tx`/`job_tx`, detaches the OS thread without joining, and never bumps `submitted_seq`, `fix_all_cancel_seq`, `latest_search_seq`, or `replace_cancel_seq`. An in-flight 650k-block `eval_all_sparse` sweep or `FixAll` continues consuming all `M` threads of `BlockEvalPool::global()` after app shutdown or between PBT iterations.
2. **Broken disconnect cancellation in `HeightConvergenceWorker`**: `process_writeback_job` (`convergence.rs:377`) and `process_legacy_job` (`convergence.rs:421`) check `if !self.job_rx.is_empty()` instead of an `EvalCancelToken`. When `job_tx` drops, an empty disconnected crossbeam receiver still reports `is_empty() == true`, so the detached thread continues shaping up to 8,192 blocks after `HeightConvergenceWorker` is dropped.
3. **Unbounded channels pinning old trees**: `SpellWorker::cmd_tx`, `SearchWorker::cmd_tx`, `HeightConvergenceWorker::job_tx`, and `DocumentIndexHub::writeback_tx` are all `crossbeam_channel::unbounded()`. While a worker is busy inside a slow `FixAll`, `ReplaceAll`, or layout pass, rapid edits accumulate unbounded historical `DocumentSnapshot`s (and `TreeRootPin` + `candidate_tree` pairs in `writeback_tx`), pinning B+ tree spines in memory.
4. **Drain budget starvation**: `drain_index_hub_writebacks` (`app/update.rs:321`) drains `WRITEBACK_DRAIN_BUDGET = 16` items per update turn from one shared FIFO channel. A 64-batch height sweep for an inactive or previously viewed document delays `DerivedBibliography` and active-document height commits for four update turns and wastes mutex acquisitions on inactive docs.

#### Minimal fix design

1. Implement `Drop` on `SpellWorker`, `SearchWorker`, and `HeightConvergenceWorker`: bump all cancel sequences, signal shutdown (drop sender or set mailbox `closed = true` and notify condvar), drop `result_rx` before join in `HeightConvergenceWorker` (preventing bounded-channel deadlock in legacy mode), and join `_handle.take()`.
2. Add an `EvalCancelToken` to `HeightConvergenceWorker` checked on every block alongside shutdown.
3. Replace the unbounded worker command channels with bounded-memory coalescing mailboxes (`Mutex + Condvar`).
4. Split `DocumentIndexHub`'s writeback queue into a bibliography slot/queue (drained first) and a bounded or per-doc coalesced height queue, skipping writebacks for closed docs without spending budget.

---

### CONC-12 (P2): `BlockEvalPool` panic propagation kills coordinators, drop panics shrink pool, and `wait_while_helping` polls at 4 kHz with cross-batch stealing

Citations:
- `crates/folio-core/src/block_eval.rs:134-156, 201-217, 263-277, 289-311`
- `crates/folio-spell/src/worker.rs:344-347, 595-615`
- `crates/folio-ui/src/search_worker.rs:402-405, 928-937`
- `crates/folio-typo/src/convergence.rs:153-166, 347-356`

1. **Coordinator death on pool panic**: `map_parallel` catches panics in `fn_ref(item)` (`block_eval.rs:205`) and re-throws them on the calling thread via `resume_unwind(payload)` (`block_eval.rs:308`). None of `SpellWorkerLoop::run`, `SearchWorkerLoop::run`, or `ConvergenceRunner::run` wraps job execution in `catch_unwind`. Any single-block panic terminates the coordinator thread permanently, drops `cmd_rx` (while senders ignore `Err` via `let _ = tx.send(...)`), and leaves `completed_seq < submitted_seq` forever (`has_pending_work()` stuck `true`).
2. **Silent pool shrinkage on drop panic**: In `BlockEvalPool::new` (`block_eval.rs:143-145`), `while let Ok(task) = worker_rx.recv() { task(); }` has no outer `catch_unwind`. If dropping `fn_ref` (`Arc<F>`) panics on a worker thread after `complete_slot`, that `folio-eval-{idx}` thread dies permanently while `self.worker_count` remains unchanged.
3. **250 us busy-wait and cross-batch priority inversion**: `wait_while_helping` (`block_eval.rs:263-277`) sleeps on `done_cvar.wait_timeout(guard, Duration::from_micros(250))` while waiting for the last running slice (4,000 wakeups/sec per blocked caller). Worse, when a high-priority UI-thread caller (`DocumentBuffer::from_blocks` or `CitationWorker::flush_sync` on Save) waits for its final slice, `self.rx.try_recv()` can steal a slow background `SearchWorker` or `SpellWorker` task from an unrelated batch queued in the global channel, blocking the UI thread well past its own batch completion.

#### Minimal fix design

1. Wrap per-job dispatch in `SpellWorkerLoop`, `SearchWorkerLoop`, and `ConvergenceRunner` with `catch_unwind`, logging the failure and advancing `completed_seq.fetch_max(seq)` so the worker stays alive and `has_pending_work()` never wedges.
2. Wrap `task()` inside `BlockEvalPool::new` in `catch_unwind` so pool threads cannot die unexpectedly.
3. Separate per-batch work (or track whether the caller is itself a pool worker thread via a thread-local flag): external callers help only their own batch (or wait directly on `done_cvar.wait(guard)` with zero timeout polling), while nested pool-worker callers steal from the shared queue to prevent deadlock.

---

### CONC-13 (P2): `SharedDocument::edit` lock-release publish inversion and `activate_document` race

Citations:
- `crates/folio-core/src/doc_hub.rs:250-304, 365-417`
- `crates/folio-core/src/search.rs:436-477, 540-553`

`SharedDocument` is `Clone + Send + Sync` and documents automatic event publication after every edit. However, `SharedDocument::edit` releases `self.inner` before calling `self.hub.publish_with_changes` (`doc_hub.rs:374-378`), and `publish_with_changes` checks `active_doc_id` before updating `latest_active_snapshot` and broadcasting (`doc_hub.rs:287-303`).

#### Interleaving 13A: concurrent `SharedDocument::edit` calls invert `content_changes` and regress snapshots

```text
Time | Thread A (edit v1 -> v2, changes_1)       | Thread B (edit v2 -> v3, changes_2)
-----+-------------------------------------------+----------------------------------------------
t1   | locks inner, mutates v1 -> v2, takes      |
     | changes_1, snapshots v2, unlocks inner    |
     | [preempted before publish_with_changes]   |
t2   |                                           | locks inner, mutates v2 -> v3, takes
     |                                           | changes_2, snapshots v3, unlocks inner
     |                                           | hub.publish_with_changes(v3, changes_2):
     |                                           |   latest_active_snapshot = (doc, v3)
     |                                           |   SearchIgnoreStore applies changes_2 FIRST
     |                                           |   all workers receive v3
t3   | [resumes]                                 |
     | hub.publish_with_changes(v2, changes_1):  |
     |   latest_active_snapshot REGRESSES to v2! |
     |   SearchIgnoreStore applies changes_1     |
     |   AFTER changes_2 (corrupts byte spans!)  |
     |   all workers overwrite v3 with stale v2! |
```

#### Interleaving 13B: `publish_with_changes` races `activate_document`

```text
Time | Thread A (edit doc 1)                     | Thread B (activate_document doc 2)
-----+-------------------------------------------+----------------------------------------------
t1   | line 287: active_doc_id == 1 -> is_active |
     | = true. [preempted before line 289]       |
t2   |                                           | active_doc_id.store(2)
     |                                           | latest_active_snapshot = (2, snap_2)
     |                                           | broadcasts ActiveSwitch(doc=2, is_active=true)
t3   | [resumes at line 289]                     |
     | latest_active_snapshot = (1, snap_1)!     |
     | broadcasts User(doc=1, is_active=true)    |
     | -> Spell/Search/Height switch back to 1!  |
```

In current `FolioApp`, UI edits and tab switches both execute on the UI thread, which masks this race today. Any future off-UI caller of `SharedDocument::edit` (or multi-threaded test) triggers it immediately.

#### Minimal fix design

Acquire a lightweight `publish_lock: Mutex<()>` on `DocumentIndexHub` around `activate_document` and `publish_with_changes` (or acquire `publish_lock` before releasing `SharedDocument::inner`, noting lock order `inner -> publish_lock` since no subscriber callback may lock `SharedDocument::inner`), and reject out-of-order `version <= last_published_version[doc_id]` updates to `latest_active_snapshot`.

---

### CONC-14 (P2): Minimap incremental boundary corruption across `1,024` blocks and stale `HeightConvergenceWorker::last_doc` snapshot

Citations:
- `crates/folio-spell/src/worker.rs:35, 972-985, 1338-1367`
- `crates/folio-typo/src/convergence.rs:203-231`

1. **`splice_small_doc_minimap` across `MAX_LEGACY_MINIMAP_BLOCKS` (`1,024`)**:
   - When a document has `1,025` blocks, `sweep_document` (`worker.rs:1031-1035`) publishes `DocumentMinimap::default()` (`blocks.len() == 0`).
   - If the user deletes 1 block at index `100` (`total == 1,024`, `delta = { start_block: 100, old_len: 1, new_len: 0 }`), `update_incremental_aux` (`worker.rs:972`) enters `splice_small_doc_minimap` (`worker.rs:1346-1366`):
     - `lo = 100.min(0) = 0`, `old_end = 101.min(0) = 0`, `new_end = 100.min(1024) = 100`.
     - It populates only blocks `0..100`, publishing a truncated 100-block minimap for a 1,024-block document.
   - Conversely, when a document grows from `1,024` to `1,025` blocks via an incremental edit, `update_incremental_aux` (`worker.rs:983`) returns `(None, next_ngrams)`, leaving the stale 1,024-block minimap published instead of clearing it to `DocumentMinimap::default()`.
2. **Stale `last_doc` snapshot in `HeightConvergenceWorker::recenter_viewport`**:
   - `DerivedLayout` writebacks intentionally never broadcast (`doc_hub.rs:284-286`).
   - After `HeightConvergenceWorker` measures blocks `0..2048` of a large document, `sub.last_doc` still holds the initial unmeasured snapshot (`root_pin = R0`) where blocks `0..2048` are still `HeightState::Estimated`.
   - When the user scrolls away and scrolls back without editing, `recenter_viewport` (`convergence.rs:211-230`) submits that stale `R0` snapshot again, causing the worker to re-visit already-measured blocks and emit `TreeWriteback` batches anchored to stale `R0` that always miss the O(1) root-swap fast path and force UI-thread `rebase_measured_heights`.

#### Minimal fix design

1. In `SpellWorkerLoop::update_incremental_aux`, compare `old_total <= MAX_LEGACY_MINIMAP_BLOCKS` against `total <= MAX_LEGACY_MINIMAP_BLOCKS`: if the document crossed downward into `<= 1,024`, call `build_small_doc_minimap`; if it crossed upward past `1,024`, return `Some(DocumentMinimap::default())`.
2. Let `HeightConvergenceWorker::recenter_viewport` (and `set_typography` / `notify_labels_changed`) accept a fresh snapshot or query a snapshot callback from `SharedDocument` when the live tree has advanced via `DerivedLayout` writebacks.

---

### CONC-15 (P3): Minor atomicity, locking, memory, and cancellation hygiene issues

Citations:
- `crates/folio-core/src/doc_hub.rs:224-235` (`set_active_viewport` / `active_viewport`): stores `active_viewport_start` and `active_viewport_end` in two separate `Relaxed` `AtomicUsize`s. A concurrent scroll from `1000..1030` to `0..30` can tear into `0..1030`, which then feeds a 1,030-block window into `SpellWorkerLoop::warm_viewport` (calling `eval_range_sparse_inline` with `EvalCancelToken::never()` at `block_eval.rs:526`). Fix: pack `(start as u32, end as u32)` into one `AtomicU64`.
- `crates/folio-core/src/doc_hub.rs:306-313` (`DocumentIndexHub::broadcast`): holds `self.subscribers.read()` while invoking `subscriber.on_document_event(event)`. Calling `register()` from a subscriber would deadlock. Fix: store `ArcSwap<Vec<Arc<dyn DocIndexSubscriber>>>`.
- `crates/folio-ui/src/search_worker.rs:348, 891-895`: `SearchSubscriptionConfig::last_event` is written on every `on_document_event` (even when `query.pattern` is empty) and is never read anywhere, pinning a `DocumentSnapshot` even after `cancel_and_clear()`. Fix: delete `last_event`.
- `crates/folio-spell/src/worker.rs:1020-1024` and `crates/folio-spell/src/script_lints.rs:158-250`: `scan_document_script_lints` iterates all `B` blocks on `folio-spellcheck` with no `EvalCancelToken` check, delaying cancellation on large screenplays. Fix: pass `&EvalCancelToken` and poll every `256` blocks.
- `crates/folio-spell/src/personal.rs:64-74`: `save_to_path` builds its temp filename from `std::process::id()` alone (`.dictionary.txt.tmp.<pid>`), which races if two threads in one process save concurrently. Fix: append a process-wide `AtomicU64` nonce.
- `crates/folio-ui/src/search_worker.rs:870-875`: `SearchWorker::wait_idle` polls `has_pending_work()` with `thread::sleep(Duration::from_millis(2))`. Fix: wait on a `(Mutex<()>, Condvar)` notified whenever `completed_scan_seq` or `completed_replace_id` advances.

## Suggested `tk create` tickets for newly discovered races

Note: `fol-e20y` already tracks the `SpellWorker::resubmit_last` vs `ActiveSwitch` portion of `CONC-01`. The titles below cover the newly discovered races and extensions:

1. `Serialize SpellWorker config, dict_epoch, and mailbox submission under one lock (extends fol-e20y)` (`CONC-01`, `CONC-02`)
2. `Fix HeightConvergenceWorker overtake, lost AllBlocks scope, and stale-typography writeback overwrite` (`CONC-02`, `CONC-07`, `CONC-14`)
3. `Store SharedSearchCache snapshot atomically in one ArcSwap to prevent torn matches/block_runs panics` (`CONC-03`)
4. `Prevent split-pane TreeWriteback::heights infinite ping-pong redraw loop across unequal pane widths` (`CONC-04`)
5. `Return reset flag from BlockEvalCache::prepare_epoch so SpellWorker repopulates after 65k-keystroke overflow` (`CONC-05`)
6. `Check EvalCancelToken inside BlockEvalCache::ensure_epoch_table swap_lock to prevent stale epoch rollbacks` (`CONC-06`)
7. `Fix SearchWorker coalescing drop of Scan behind ReplaceAll and ReplaceAll cancel publish TOCTOU` (`CONC-08`, `CONC-09`)
8. `Guard DerivedBibliography rebase against stale base_version writebacks in DocumentBuffer::apply_tree_writeback` (`CONC-10`)
9. `Implement cancelling Drop, EvalCancelToken, and bounded coalescing mailboxes across background workers` (`CONC-11`, `CONC-15`)
10. `Harden BlockEvalPool and worker coordinators against panics, 250us polling, and cross-batch stealing` (`CONC-12`)
11. `Serialize SharedDocument::edit publish order and active_viewport reads in DocumentIndexHub` (`CONC-13`, `CONC-15`)
12. `Fix SpellWorker incremental minimap boundary corruption across MAX_LEGACY_MINIMAP_BLOCKS (1,024)` (`CONC-14`)
