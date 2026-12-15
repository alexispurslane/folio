//! Real Iced `Subscription` runtime driver for `ui_stateful_pbt`.
//!
//! Runs the unmodified `FolioApp::subscription()` recipes (including `autosave_deadline_stream`
//! and `worker_event_stream`) on a `start_paused(true)` Tokio runtime using Iced's exact
//! recipe-hashing `Tracker` lifecycle (spawn on new hash, keep alive on identical hash, cancel
//! on removed hash) with zero real wall-clock sleeps.

use folio_ui::app::{FolioApp, Message, WorkerEvent};
use iced::advanced::subscription::{Event, Hasher, into_recipes};
use iced::futures::channel::{mpsc, oneshot};
use iced::futures::{SinkExt, StreamExt, future};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::hash::Hasher as _;
use std::thread;
use std::time::{Duration, Instant};
use tokio::runtime::{Builder, EnterGuard, Runtime};

struct Execution {
    _cancel: oneshot::Sender<()>,
    _event_tx: mpsc::Sender<Event>,
}

/// Headless Iced subscription runtime driving `FolioApp::subscription()` on paused Tokio time.
///
/// Holds an `EnterGuard` for the entire lifetime outside `block_on` so every `FolioApp` boot,
/// `update`, and clock read sees the exact same paused `tokio::time::Instant` virtual clock as
/// the live Iced subscription tasks.
pub struct IcedSubscriptionDriver<'rt> {
    rt: &'rt Runtime,
    enter_guard: Option<EnterGuard<'rt>>,
    subscriptions: HashMap<u64, Execution>,
    msg_tx: mpsc::UnboundedSender<Message>,
    msg_rx: mpsc::UnboundedReceiver<Message>,
    spawned_count: usize,
    canceled_count: usize,
    delivered_autosave_ticks: usize,
    delivered_autosave_completions: usize,
    delivered_session_timer_ticks: usize,
}

impl<'rt> IcedSubscriptionDriver<'rt> {
    /// Builds a single-threaded Tokio runtime with paused virtual time (`start_paused(true)`).
    pub fn build_runtime() -> Runtime {
        Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .expect("build paused current_thread tokio runtime")
    }

    /// Creates a driver attached to `rt` and enters `rt` immediately on the current thread.
    pub fn new(rt: &'rt Runtime) -> Self {
        let (msg_tx, msg_rx) = mpsc::unbounded();
        Self {
            rt,
            enter_guard: Some(rt.enter()),
            subscriptions: HashMap::new(),
            msg_tx,
            msg_rx,
            spawned_count: 0,
            canceled_count: 0,
            delivered_autosave_ticks: 0,
            delivered_autosave_completions: 0,
            delivered_session_timer_ticks: 0,
        }
    }

    /// Returns and resets how many `Message::SessionTimerTick` events were delivered since last take.
    pub fn take_delivered_session_timer_ticks(&mut self) -> usize {
        std::mem::take(&mut self.delivered_session_timer_ticks)
    }

    /// Returns the number of live subscription streams currently tracked by the driver.
    pub fn active_subscription_count(&self) -> usize {
        self.subscriptions.len()
    }

    /// Returns how many subscription streams have been spawned since creation.
    pub fn spawned_count(&self) -> usize {
        self.spawned_count
    }

    /// Returns how many subscription streams have been canceled since creation.
    pub fn canceled_count(&self) -> usize {
        self.canceled_count
    }

    /// Returns how many `Message::AutosaveTick` events were delivered by live subscriptions.
    pub fn delivered_autosave_ticks(&self) -> usize {
        self.delivered_autosave_ticks
    }

    /// Returns how many `WorkerEvent::AutosaveCompleted` events arrived via `worker_event_stream`.
    pub fn delivered_autosave_completions(&self) -> usize {
        self.delivered_autosave_completions
    }

    fn block_on<F: Future>(&mut self, fut: F) -> F::Output {
        self.enter_guard = None;
        let out = self.rt.block_on(fut);
        self.enter_guard = Some(self.rt.enter());
        out
    }

    fn record_delivered(&mut self, msg: &Message) {
        match msg {
            Message::AutosaveTick => {
                self.delivered_autosave_ticks += 1;
            }
            Message::Worker(WorkerEvent::AutosaveCompleted { .. }) => {
                self.delivered_autosave_completions += 1;
            }
            Message::SessionTimerTick => {
                self.delivered_session_timer_ticks += 1;
            }
            _ => {}
        }
    }

    /// Cancels all live subscriptions and discards queued messages (simulating hard crash or quit).
    pub fn reset(&mut self) {
        self.canceled_count += self.subscriptions.len();
        self.subscriptions.clear();
        self.block_on(async {
            for _ in 0..4 {
                tokio::task::yield_now().await;
            }
        });
        while self.msg_rx.try_recv().is_ok() {}
    }

    /// Synchronizes live streams against `FolioApp::subscription()` using Iced's recipe hasher.
    pub fn sync(&mut self, app: &FolioApp) {
        let recipes = into_recipes(app.subscription());
        let mut alive = HashSet::new();

        for recipe in recipes {
            let mut hasher = Hasher::default();
            recipe.hash(&mut hasher);
            let id = hasher.finish();
            let _ = alive.insert(id);

            if self.subscriptions.contains_key(&id) {
                continue;
            }

            let (cancel_tx, canceled) = oneshot::channel::<()>();
            let (event_tx, event_rx) = mpsc::channel::<Event>(100);
            let tx = self.msg_tx.clone();
            let stream = recipe.stream(event_rx.boxed());
            self.rt.spawn(pump_recipe_stream(canceled, stream, tx));

            self.spawned_count += 1;
            self.subscriptions.insert(
                id,
                Execution {
                    _cancel: cancel_tx,
                    _event_tx: event_tx,
                },
            );
        }

        let before = self.subscriptions.len();
        self.subscriptions.retain(|id, _| alive.contains(id));
        self.canceled_count += before.saturating_sub(self.subscriptions.len());
    }

    /// Non-blocking drain of all ready subscription messages (without advancing virtual time).
    pub fn drain_ready(&mut self, app: &mut FolioApp) -> usize {
        self.sync(app);
        let mut total = 0usize;
        loop {
            self.block_on(async {
                for _ in 0..4 {
                    tokio::task::yield_now().await;
                }
            });
            let mut batch = Vec::new();
            while let Ok(msg) = self.msg_rx.try_recv() {
                batch.push(msg);
            }
            if batch.is_empty() {
                if app.has_autosave_in_flight() {
                    app.wait_for_autosave_worker_io();
                    continue;
                }
                break;
            }
            total += batch.len();
            for msg in batch {
                self.record_delivered(&msg);
                let _ = app.update(msg);
                self.sync(app);
            }
        }
        total
    }

    /// Syncs subscriptions and finishes any already-started background autosave write (without
    /// advancing virtual time or manually triggering pending deadlines).
    pub fn sync_and_settle_autosave(&mut self, app: &mut FolioApp) {
        self.sync(app);
        if app.has_autosave_in_flight() {
            app.wait_for_autosave_worker_io();
        }
        let _ = self.drain_ready(app);
    }

    /// Advances Tokio's paused virtual clock by `delta_ms` while running real Iced subscriptions
    /// (`autosave_deadline_stream`, `worker_event_stream`, etc.) and routing every emitted
    /// `Message` directly into `FolioApp::update`.
    pub fn advance_time_and_pump(&mut self, app: &mut FolioApp, delta_ms: u64) {
        self.sync(app);
        let end = tokio::time::Instant::now() + Duration::from_millis(delta_ms);

        loop {
            let _ = self.drain_ready(app);
            if tokio::time::Instant::now() >= end {
                break;
            }

            self.enter_guard = None;
            let next_msg = self.rt.block_on(async {
                tokio::select! {
                    biased;
                    msg = self.msg_rx.next() => msg,
                    () = tokio::time::sleep_until(end) => {
                        for _ in 0..8 {
                            tokio::task::yield_now().await;
                        }
                        None
                    }
                }
            });
            self.enter_guard = Some(self.rt.enter());

            if let Some(msg) = next_msg {
                self.record_delivered(&msg);
                let _ = app.update(msg);
                self.sync(app);
                if app.has_autosave_in_flight() {
                    app.wait_for_autosave_worker_io();
                }
            }
        }

        let _ = self.drain_ready(app);
    }

    /// Waits for all OS background worker threads to finish and pumps every `WorkerEvent`
    /// through the live `worker_event_stream` subscription without advancing virtual time.
    pub fn settle_workers(&mut self, app: &mut FolioApp) {
        self.sync(app);
        let timeout_secs = if std::env::var("FOLIO_PBT_SHRINK_ITERS").as_deref() == Ok("0")
            || std::env::var("FOLIO_MUTATION_TESTING").as_deref() == Ok("1")
        {
            3
        } else {
            30
        };
        let deadline = Instant::now() + Duration::from_secs(timeout_secs);
        while Instant::now() < deadline {
            let mut spins = 0u32;
            while Instant::now() < deadline {
                if app.has_autosave_in_flight() {
                    app.wait_for_autosave_worker_io();
                }
                if !app.has_pending_background_workers() {
                    break;
                }
                if spins < 64 {
                    spins += 1;
                    thread::yield_now();
                } else {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            let drained = self.drain_ready(app);
            if !app.has_pending_background_workers()
                && !app.has_pending_writebacks()
                && !app.has_autosave_in_flight()
                && drained == 0
            {
                return;
            }
            if drained == 0 {
                thread::yield_now();
            }
        }
        panic!("IcedSubscriptionDriver::settle_workers timed out after {timeout_secs}s");
    }
}

async fn pump_recipe_stream<S>(
    mut canceled: oneshot::Receiver<()>,
    mut stream: S,
    mut tx: mpsc::UnboundedSender<Message>,
) where
    S: iced::futures::Stream<Item = Message> + Unpin,
{
    while let future::Either::Right((Some(message), _)) =
        future::select(&mut canceled, stream.next()).await
    {
        let _ = tx.send(message).await;
    }
}
