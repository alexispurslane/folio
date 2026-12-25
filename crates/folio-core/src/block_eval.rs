//! Shared persistent thread pool (`BlockEvalPool`) and lock-free generation-keyed
//! block evaluation cache (`BlockEvalCache`).
//!
//! This module implements Folio's single model for whole-document per-block operations:
//! split `B` blocks evenly into `M` contiguous slices of `N = ceil(B / M)` blocks across
//! a persistent `M`-thread pool, evaluate each block directly into a lock-free
//! `papaya::HashMap` keyed by `(block.generation, epoch)`, and let single-block edits
//! bust only their new `block.generation` so unchanged blocks hit cache.
//!
//! # Invariants (`BlockEvalCache::check_invariants`)
//!
//! - An uninitialized or cleared table (`epoch.is_none()`) holds zero entries.
//! - `max_entries >= min_capacity` at all times.

use crate::document::{Block, DocumentSnapshot};
use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::any::Any;
use std::cell::Cell;
use std::hash::{BuildHasher, Hasher};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
#[cfg(not(target_arch = "wasm32"))]
use std::thread;
use std::thread::JoinHandle;

/// Stride (in blocks) between cancellation polls and `papaya` epoch guard re-pins.
const CANCEL_CHECK_INTERVAL: usize = 256;

/// Upper bound on automatic worker threads so huge-core systems do not over-partition.
#[cfg(not(target_arch = "wasm32"))]
const MAX_POOL_WORKERS: usize = 32;

/// Lock-free monotonic cancellation token backed by an `Arc<AtomicU64>` sequence counter.
///
/// Cancels as soon as the counter diverges from the expected job sequence, avoiding
/// racy `AtomicBool` flags across concurrent worker submissions.
#[derive(Clone, Default)]
pub struct EvalCancelToken {
    counter: Option<Arc<AtomicU64>>,
    expected: u64,
}

impl EvalCancelToken {
    /// Returns a cancellation token that never cancels.
    pub fn never() -> Self {
        Self::default()
    }

    /// Returns a token that cancels whenever `counter.load(Ordering::Acquire) != expected`.
    pub fn when_neq(counter: Arc<AtomicU64>, expected: u64) -> Self {
        Self {
            counter: Some(counter),
            expected,
        }
    }

    /// Returns `true` if a newer sequence has superseded this job.
    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.counter
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Acquire) != self.expected)
    }
}

/// Parameters for one full-document sparse block evaluation on an explicit `BlockEvalPool`.
#[derive(Clone)]
pub struct BlockEvalJob<E> {
    pub snapshot: DocumentSnapshot,
    pub epoch: E,
    pub cancel: EvalCancelToken,
}

type PoolTask = Box<dyn FnOnce() + Send + 'static>;
type SlotResult<R> = Mutex<Option<Result<R, Box<dyn Any + Send + 'static>>>>;

thread_local! {
    static IN_EVAL_POOL_WORKER: Cell<bool> = const { Cell::new(false) };
}

struct BatchState<T, R> {
    inputs: Vec<Mutex<Option<T>>>,
    next_idx: AtomicUsize,
    slots: Vec<SlotResult<R>>,
    remaining: AtomicUsize,
    done_lock: Mutex<bool>,
    done_cvar: Condvar,
}

impl<T, R> BatchState<T, R> {
    fn new(items: Vec<T>) -> Self {
        let len = items.len();
        let inputs = items.into_iter().map(|it| Mutex::new(Some(it))).collect();
        let mut slots = Vec::with_capacity(len);
        for _ in 0..len {
            slots.push(Mutex::new(None));
        }
        Self {
            inputs,
            next_idx: AtomicUsize::new(0),
            slots,
            remaining: AtomicUsize::new(len),
            done_lock: Mutex::new(false),
            done_cvar: Condvar::new(),
        }
    }

    fn run_next<F>(&self, func: &F) -> bool
    where
        F: Fn(T) -> R,
    {
        let idx = self.next_idx.fetch_add(1, Ordering::AcqRel);
        let Some(slot_in) = self.inputs.get(idx) else {
            return false;
        };
        let Some(item) = slot_in.lock().expect("pool input lock").take() else {
            return false;
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| func(item)));
        self.complete_slot(idx, outcome);
        true
    }

    fn complete_slot(&self, idx: usize, outcome: Result<R, Box<dyn Any + Send + 'static>>) {
        *self.slots[idx].lock().expect("pool slot lock") = Some(outcome);
        if self.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
            let mut done = self.done_lock.lock().expect("pool done lock");
            *done = true;
            self.done_cvar.notify_all();
        }
    }
}

/// Persistent `M`-thread worker pool shared across Folio's whole-document operations.
///
/// Calling threads help execute unclaimed items from their own batch while waiting for pool
/// workers to finish the rest, keeping all `M` cores busy without stealing unrelated batches
/// or busy-polling on a timer.
pub struct BlockEvalPool {
    tx: Option<Sender<PoolTask>>,
    rx: Receiver<PoolTask>,
    worker_count: usize,
    handles: Vec<JoinHandle<()>>,
}

static GLOBAL_POOL: OnceLock<BlockEvalPool> = OnceLock::new();

impl BlockEvalPool {
    /// Returns the process-wide shared pool sized from `std::thread::available_parallelism()`.
    pub fn global() -> &'static Self {
        GLOBAL_POOL.get_or_init(|| {
            #[cfg(target_arch = "wasm32")]
            {
                Self::new(1)
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let workers = thread::available_parallelism()
                    .map(usize::from)
                    .unwrap_or(1)
                    .clamp(1, MAX_POOL_WORKERS);
                Self::new(workers)
            }
        })
    }

    /// Creates a persistent pool with `worker_count.max(1)` reusable OS threads
    /// (or a single-worker inline pool with zero OS threads on `wasm32`).
    #[cfg(target_arch = "wasm32")]
    pub fn new(_worker_count: usize) -> Self {
        let (_tx, rx) = unbounded::<PoolTask>();
        Self {
            tx: None,
            rx,
            worker_count: 1,
            handles: Vec::new(),
        }
    }

    /// Creates a persistent pool with `worker_count.max(1)` reusable OS threads
    /// (or a single-worker inline pool with zero OS threads on `wasm32`).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new(worker_count: usize) -> Self {
        let count = worker_count.max(1);
        let (tx, rx) = unbounded::<PoolTask>();
        let mut handles = Vec::with_capacity(count);
        for idx in 0..count {
            let worker_rx = rx.clone();
            let handle = thread::Builder::new()
                .name(format!("folio-eval-{idx}"))
                .spawn(move || {
                    IN_EVAL_POOL_WORKER.with(|flag| flag.set(true));
                    while let Ok(task) = worker_rx.recv() {
                        let _ = catch_unwind(AssertUnwindSafe(task));
                    }
                })
                .expect("failed to spawn folio-eval worker thread");
            handles.push(handle);
        }
        Self {
            tx: Some(tx),
            rx,
            worker_count: count,
            handles,
        }
    }

    /// Number of persistent worker threads `M` in this pool.
    pub fn worker_count(&self) -> usize {
        self.worker_count
    }

    /// Partitions `0..total_blocks` into at most `worker_count` contiguous non-empty slices
    /// of size `N = ceil(total_blocks / M)`.
    pub fn partition_blocks(total_blocks: usize, worker_count: usize) -> Vec<Range<usize>> {
        if total_blocks == 0 {
            return Vec::new();
        }
        let workers = worker_count.max(1).min(total_blocks);
        let chunk_size = total_blocks.div_ceil(workers);
        (0..total_blocks)
            .step_by(chunk_size)
            .map(|start| start..(start + chunk_size).min(total_blocks))
            .collect()
    }

    /// Maps `f` over `items` in parallel across the pool, returning outputs in exact input order.
    pub fn map_parallel<T, R, F>(&self, items: Vec<T>, f: F) -> Vec<R>
    where
        T: Send + 'static,
        R: Send + 'static,
        F: Fn(T) -> R + Send + Sync + 'static,
    {
        if items.is_empty() {
            return Vec::new();
        }
        if items.len() == 1 || self.worker_count <= 1 {
            return items.into_iter().map(f).collect();
        }

        let Some(tx) = self.tx.as_ref() else {
            return items.into_iter().map(f).collect();
        };

        let helper_count = (items.len() - 1).min(self.worker_count);
        let state = Arc::new(BatchState::<T, R>::new(items));
        let func = Arc::new(f);

        for _ in 0..helper_count {
            let st = Arc::clone(&state);
            let fn_ref = Arc::clone(&func);
            let _ = tx.send(Box::new(move || {
                while st.run_next(fn_ref.as_ref()) {}
            }));
        }

        // Calling thread helps execute unclaimed items from this batch only (never stealing
        // unrelated batches from the shared channel).
        while state.run_next(func.as_ref()) {}
        drop(func);

        self.wait_for_batch(&state);
        collect_batch_results(&state)
    }

    /// Evaluates every block in `job.snapshot` across `M` pool threads (`N = ceil(B / M)` blocks
    /// per thread), reading and populating `cache` lock-freely and returning only `Some(item)`
    /// outputs in exact ascending block order. Returns `None` if `job.cancel` trips.
    pub fn eval_sparse<E, T, F>(
        &self,
        cache: &Arc<BlockEvalCache<E, Option<T>>>,
        job: BlockEvalJob<E>,
        eval_block: F,
    ) -> Option<Vec<(usize, T)>>
    where
        E: Eq + Clone + Send + Sync + 'static,
        T: Clone + Send + Sync + 'static,
        F: Fn(&Block) -> Option<T> + Send + Sync + 'static,
    {
        let total = job.snapshot.block_count();
        if total == 0 {
            return Some(Vec::new());
        }
        let (table, _) = cache.ensure_epoch_table_if_active(job.epoch, total, &job.cancel)?;
        let ranges = Self::partition_blocks(total, self.worker_count);
        let eval_fn = Arc::new(eval_block);
        let snapshot = job.snapshot;
        let cancel = job.cancel;

        let slices: Vec<Option<Vec<(usize, T)>>> = self.map_parallel(ranges, move |range| {
            eval_slice_sparse(&table, &snapshot, range, &cancel, eval_fn.as_ref())
        });

        let mut total_hits = 0usize;
        for maybe in &slices {
            total_hits += maybe.as_ref()?.len();
        }
        let mut merged = Vec::with_capacity(total_hits);
        for maybe in slices {
            merged.extend(maybe?);
        }
        Some(merged)
    }

    fn wait_for_batch<T, R>(&self, state: &BatchState<T, R>) {
        if IN_EVAL_POOL_WORKER.with(Cell::get) {
            while state.remaining.load(Ordering::Acquire) > 0 {
                if let Ok(task) = self.rx.try_recv() {
                    let _ = catch_unwind(AssertUnwindSafe(task));
                    continue;
                }
                break;
            }
        }
        let mut guard = state.done_lock.lock().expect("pool done lock");
        while !*guard {
            guard = state.done_cvar.wait(guard).expect("pool done cvar");
        }
    }
}

impl Drop for BlockEvalPool {
    fn drop(&mut self) {
        self.tx.take();
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

fn collect_batch_results<T, R>(state: &BatchState<T, R>) -> Vec<R> {
    let mut out = Vec::with_capacity(state.slots.len());
    let mut panic_payload: Option<Box<dyn Any + Send + 'static>> = None;
    for slot in &state.slots {
        let entry = slot
            .lock()
            .expect("pool slot lock")
            .take()
            .expect("completed pool slot");
        match entry {
            Ok(val) => out.push(val),
            Err(payload) => {
                if panic_payload.is_none() {
                    panic_payload = Some(payload);
                }
            }
        }
    }
    if let Some(payload) = panic_payload {
        resume_unwind(payload);
    }
    out
}

/// Fast SplitMix64 `BuildHasher` for monotonic `u64` block generations, giving full bit
/// avalanche across both `papaya`'s bucket index and H2 metadata tags with zero SipHash cost.
#[derive(Clone, Default)]
struct GenHashBuilder;

struct GenHasher(u64);

impl Hasher for GenHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.wrapping_mul(0x517c_c1b7_2722_0a95) ^ u64::from(b);
        }
    }

    #[inline]
    fn write_u64(&mut self, mut x: u64) {
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        self.0 = x ^ (x >> 31);
    }
}

impl BuildHasher for GenHashBuilder {
    type Hasher = GenHasher;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        GenHasher(0)
    }
}

struct EpochTable<E, V> {
    epoch: Option<E>,
    map: papaya::HashMap<u64, V, GenHashBuilder>,
    max_entries: AtomicUsize,
}

impl<E, V> EpochTable<E, V> {
    fn empty(min_capacity: usize) -> Self {
        Self {
            epoch: None,
            map: papaya::HashMap::with_capacity_and_hasher(0, GenHashBuilder),
            max_entries: AtomicUsize::new(min_capacity.max(64)),
        }
    }

    fn for_epoch(epoch: E, expected_blocks: usize, min_capacity: usize) -> Self {
        let initial_cap = (expected_blocks.saturating_mul(5) / 4).max(64);
        let max_entries = expected_blocks.saturating_mul(2).max(min_capacity).max(64);
        Self {
            epoch: Some(epoch),
            map: papaya::HashMap::with_capacity_and_hasher(initial_cap, GenHashBuilder),
            max_entries: AtomicUsize::new(max_entries),
        }
    }
}

/// Lock-free generation-keyed per-block cache backed by `papaya::HashMap` and `ArcSwap`.
///
/// Reads on the UI thread and concurrent writes from all `BlockEvalPool` workers are lock-free.
/// Changing the cache epoch swaps the underlying table atomically in O(1), and capacity scales
/// dynamically with document block count so large manuscripts never self-clear mid-sweep.
pub struct BlockEvalCache<E, V> {
    table: ArcSwap<EpochTable<E, V>>,
    swap_lock: Mutex<()>,
    min_capacity: usize,
}

impl<E, V> BlockEvalCache<E, V>
where
    E: Eq + Clone + Send + Sync + 'static,
    V: Clone + Send + Sync + 'static,
{
    /// Creates an empty cache with a floor capacity of `min_capacity` entries.
    pub fn new(min_capacity: usize) -> Self {
        let floor = min_capacity.max(64);
        Self {
            table: ArcSwap::from_pointee(EpochTable::empty(floor)),
            swap_lock: Mutex::new(()),
            min_capacity: floor,
        }
    }

    /// Ensures the active table matches `epoch` and has capacity for `expected_blocks`,
    /// atomically swapping in a fresh pre-sized table on epoch change or stale-entry overflow.
    ///
    /// Returns `true` when a fresh empty table was swapped in and `false` when the existing
    /// table was kept in place.
    pub fn prepare_epoch(&self, epoch: E, expected_blocks: usize) -> bool {
        let (_, was_reset) = self.ensure_epoch_table(epoch, expected_blocks);
        was_reset
    }

    /// Cancellation-aware variant of [`Self::prepare_epoch`] that re-checks `cancel` inside
    /// `swap_lock` so a cancelled job can never roll the cache backward to a stale epoch.
    ///
    /// Returns `None` if `cancel` is already triggered; otherwise returns `Some(was_reset)`.
    pub fn prepare_epoch_if_active(
        &self,
        epoch: E,
        expected_blocks: usize,
        cancel: &EvalCancelToken,
    ) -> Option<bool> {
        self.ensure_epoch_table_if_active(epoch, expected_blocks, cancel)
            .map(|(_, was_reset)| was_reset)
    }

    /// Wait-free lookup of a cached value for `(epoch, generation)`.
    #[inline]
    pub fn get(&self, epoch: &E, generation: u64) -> Option<V> {
        let table = self.table.load();
        if table.epoch.as_ref() != Some(epoch) {
            return None;
        }
        let guard = table.map.pin();
        guard.get(&generation).cloned()
    }

    /// Lock-free lookup that evaluates and inserts `eval()` on a cache miss for `(epoch, generation)`.
    pub fn get_or_eval(&self, epoch: &E, generation: u64, eval: impl FnOnce() -> V) -> V {
        let (table, _) = self.ensure_epoch_table(epoch.clone(), 64);
        let guard = table.map.pin();
        if let Some(hit) = guard.get(&generation) {
            return hit.clone();
        }
        let computed = eval();
        guard.insert(generation, computed.clone());
        computed
    }

    /// Inserts `value` for `(epoch, generation)` if the active table matches `epoch`.
    pub fn insert(&self, epoch: &E, generation: u64, value: V) {
        let table = self.table.load();
        if table.epoch.as_ref() != Some(epoch) {
            return;
        }
        let guard = table.map.pin();
        guard.insert(generation, value);
    }

    /// Atomically clears all cached entries and resets the active epoch to empty.
    pub fn clear(&self) {
        let _guard = self.swap_lock.lock().expect("block eval cache swap lock");
        self.table
            .store(Arc::new(EpochTable::empty(self.min_capacity)));
    }

    /// Number of block generations currently stored in the active epoch table.
    pub fn len(&self) -> usize {
        self.table.load().map.len()
    }

    /// Returns `true` when the active epoch table stores zero block generations.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Verifies structural invariants on demand (used by tests and `check_invariants`).
    pub fn check_invariants(&self) {
        let table = self.table.load();
        assert!(
            table.epoch.is_some() || table.map.is_empty(),
            "cleared BlockEvalCache table must hold zero entries"
        );
        assert!(
            table.max_entries.load(Ordering::Relaxed) >= self.min_capacity,
            "BlockEvalCache max_entries fell below min_capacity"
        );
    }

    fn ensure_epoch_table(
        &self,
        epoch: E,
        expected_blocks: usize,
    ) -> (Arc<EpochTable<E, V>>, bool) {
        self.ensure_epoch_table_if_active(epoch, expected_blocks, &EvalCancelToken::never())
            .expect("EvalCancelToken::never() cannot cancel")
    }

    fn ensure_epoch_table_if_active(
        &self,
        epoch: E,
        expected_blocks: usize,
        cancel: &EvalCancelToken,
    ) -> Option<(Arc<EpochTable<E, V>>, bool)> {
        if cancel.is_cancelled() {
            return None;
        }
        let needed_max = expected_blocks
            .saturating_mul(2)
            .max(self.min_capacity)
            .max(64);
        let cur = self.table.load_full();
        if cur.epoch.as_ref() == Some(&epoch) {
            cur.max_entries.fetch_max(needed_max, Ordering::Relaxed);
            if cur.map.len() <= cur.max_entries.load(Ordering::Relaxed) {
                return Some((cur, false));
            }
        }

        let _guard = self.swap_lock.lock().expect("block eval cache swap lock");
        if cancel.is_cancelled() {
            return None;
        }
        let cur = self.table.load_full();
        if cur.epoch.as_ref() == Some(&epoch) {
            cur.max_entries.fetch_max(needed_max, Ordering::Relaxed);
            if cur.map.len() <= cur.max_entries.load(Ordering::Relaxed) {
                return Some((cur, false));
            }
        }

        let fresh = Arc::new(EpochTable::for_epoch(
            epoch,
            expected_blocks,
            self.min_capacity,
        ));
        self.table.store(Arc::clone(&fresh));
        Some((fresh, true))
    }
}

impl<E, T> BlockEvalCache<E, Option<T>>
where
    E: Eq + Clone + Send + Sync + 'static,
    T: Clone + Send + Sync + 'static,
{
    /// Evaluates `range` inline on the calling thread (for Phase 1 viewport warming),
    /// populating the lock-free cache directly and returning `Some(item)` matches in order.
    pub fn eval_range_sparse_inline<F>(
        &self,
        snapshot: &DocumentSnapshot,
        range: Range<usize>,
        epoch: &E,
        eval_block: F,
    ) -> Vec<(usize, T)>
    where
        F: Fn(&Block) -> Option<T>,
    {
        let total = snapshot.block_count();
        let clamped = range.start.min(total)..range.end.min(total);
        if clamped.is_empty() {
            return Vec::new();
        }
        let (table, _) = self.ensure_epoch_table(epoch.clone(), total);
        let cancel = EvalCancelToken::never();
        eval_slice_sparse(&table, snapshot, clamped, &cancel, &eval_block)
            .expect("inline eval never cancels")
    }

    /// Evaluates every block in `snapshot` across `BlockEvalPool::global()`'s `M` threads
    /// (`N = ceil(B / M)` blocks per thread), reusing lock-free cache hits by `block.generation`
    /// and returning only `Some(item)` outputs in exact ascending block order.
    pub fn eval_all_sparse<F>(
        self: &Arc<Self>,
        snapshot: DocumentSnapshot,
        epoch: E,
        cancel: EvalCancelToken,
        eval_block: F,
    ) -> Option<Vec<(usize, T)>>
    where
        F: Fn(&Block) -> Option<T> + Send + Sync + 'static,
    {
        BlockEvalPool::global().eval_sparse(
            self,
            BlockEvalJob {
                snapshot,
                epoch,
                cancel,
            },
            eval_block,
        )
    }
}

fn eval_slice_sparse<E, T, F>(
    table: &EpochTable<E, Option<T>>,
    snapshot: &DocumentSnapshot,
    range: Range<usize>,
    cancel: &EvalCancelToken,
    eval_block: &F,
) -> Option<Vec<(usize, T)>>
where
    T: Clone + Send + Sync + 'static,
    F: Fn(&Block) -> Option<T>,
{
    let mut matched = Vec::new();
    for chunk_start in (range.start..range.end).step_by(CANCEL_CHECK_INTERVAL) {
        if cancel.is_cancelled() {
            return None;
        }
        let chunk_end = (chunk_start + CANCEL_CHECK_INTERVAL).min(range.end);
        let guard = table.map.pin();
        for (offset, block) in snapshot.iter_blocks(chunk_start..chunk_end).enumerate() {
            let block_idx = chunk_start + offset;
            let value = if let Some(cached) = guard.get(&block.generation) {
                cached.clone()
            } else {
                let computed = eval_block(block);
                guard.insert(block.generation, computed.clone());
                computed
            };
            if let Some(item) = value {
                matched.push((block_idx, item));
            }
        }
    }
    Some(matched)
}

#[cfg(test)]
mod tests {
    use super::GenHashBuilder;
    use std::collections::HashSet;
    use std::hash::{BuildHasher, Hasher};

    #[test]
    fn gen_hasher_mixes_sequential_u64_and_bytes_with_high_bit_dispersion() {
        let builder = GenHashBuilder;
        let mut hashes = HashSet::new();
        let mut high_byte_tags = HashSet::new();
        for g in 1u64..=64 {
            let mut h = builder.build_hasher();
            h.write_u64(g);
            let out = h.finish();
            assert!(hashes.insert(out), "duplicate hash for generation {g}");
            high_byte_tags.insert((out >> 56) as u8);
        }
        // Full 64-bit avalanche spreads sequential keys across many distinct top-byte H2 tags.
        assert!(high_byte_tags.len() >= 32);

        let mut hb1 = builder.build_hasher();
        hb1.write(b"alpha");
        let mut hb2 = builder.build_hasher();
        hb2.write(b"alphb");
        assert_ne!(hb1.finish(), hb2.finish());
    }
}
