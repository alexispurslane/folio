//! Host display VSync frame-pacing authority for platforms where `winit` lacks native
//! choreographer redraw synchronization (Android `AChoreographer`).

use crate::core::time::{Duration, Instant};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Maximum acceptable drift between the anchored hardware VSync clock and wall-clock `Instant`
/// before re-anchoring after an idle gap or OS suspend/resume (nanoseconds).
const MAX_CLOCK_DRIFT_NANOS: u128 = 250_000_000;

/// Host VSync frame callback backend (for example Android `AChoreographer`).
pub trait PlatformVsyncBackend: Send + Sync {
    /// Requests one hardware VSync callback from the host display scheduler.
    fn request_vsync_frame(&self);
}

/// Outcome returned by [`VsyncPacer::request_redraw`] describing how a redraw should be scheduled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VsyncRequestAction {
    /// No host VSync backend is active; schedule `winit`'s `request_redraw` immediately.
    Immediate,
    /// Host VSync backend is active and idle; arm one host VSync callback now.
    ArmHost,
    /// Host VSync callback is already armed; coalesce this request without extra work.
    Coalesced,
}

/// Pure, deterministic VSync frame-pacing state machine coalescing mid-frame redraw requests
/// and mapping hardware `CLOCK_MONOTONIC` VSync timestamps to monotonic jitter-free `Instant`s.
#[derive(Debug, Default)]
pub struct VsyncPacer {
    pending_request: bool,
    pending_frame_instant: Option<Instant>,
    anchor: Option<(i64, Instant)>,
    last_emitted: Option<Instant>,
}

impl VsyncPacer {
    /// Creates an idle [`VsyncPacer`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pending_request: false,
            pending_frame_instant: None,
            anchor: None,
            last_emitted: None,
        }
    }

    /// Requests one redraw under the active host VSync mode (`has_host_backend`).
    pub fn request_redraw(&mut self, has_host_backend: bool) -> VsyncRequestAction {
        if !has_host_backend {
            return VsyncRequestAction::Immediate;
        }
        if self.pending_request {
            VsyncRequestAction::Coalesced
        } else {
            self.pending_request = true;
            VsyncRequestAction::ArmHost
        }
    }

    /// Records a hardware VSync tick (`frame_time_nanos` in monotonic nanoseconds) and returns
    /// whether the main event loop should wake to dispatch `RedrawRequested`.
    pub fn on_vsync_tick(&mut self, frame_time_nanos: i64, wall_now: Instant) -> bool {
        self.pending_request = false;
        let floor = self.last_emitted.unwrap_or(wall_now);
        let mapped = match self.anchor {
            Some((anchor_ns, anchor_inst)) if frame_time_nanos >= anchor_ns => {
                let delta_ns = (frame_time_nanos - anchor_ns) as u64;
                let candidate = anchor_inst + Duration::from_nanos(delta_ns);
                let drift_ns = if candidate >= wall_now {
                    candidate.saturating_duration_since(wall_now).as_nanos()
                } else {
                    wall_now.saturating_duration_since(candidate).as_nanos()
                };
                if drift_ns > MAX_CLOCK_DRIFT_NANOS {
                    let reanchored = wall_now.max(floor);
                    self.anchor = Some((frame_time_nanos, reanchored));
                    reanchored
                } else {
                    candidate.max(floor)
                }
            }
            _ => {
                let anchored = wall_now.max(floor);
                self.anchor = Some((frame_time_nanos, anchored));
                anchored
            }
        };
        self.pending_frame_instant = Some(mapped);
        self.last_emitted = Some(mapped);
        true
    }

    /// Consumes the pending hardware VSync timestamp as a monotonic `Instant`, or returns
    /// `fallback_now` when the redraw was not driven by a VSync tick.
    pub fn take_frame_instant(&mut self, fallback_now: Instant) -> Instant {
        self.pending_frame_instant.take().unwrap_or(fallback_now)
    }

    /// Resets armed VSync state and clock anchor across host suspend/resume transitions.
    pub fn on_lifecycle_reset(&mut self) {
        self.pending_request = false;
        self.pending_frame_instant = None;
        self.anchor = None;
    }
}

#[derive(Default)]
struct GlobalVsyncState {
    backend: Option<Arc<dyn PlatformVsyncBackend>>,
    wake_redraw: Option<Arc<dyn Fn() + Send + Sync>>,
    pacer: VsyncPacer,
}

static VSYNC_STATE: OnceLock<Mutex<GlobalVsyncState>> = OnceLock::new();
static HAS_VSYNC_BACKEND: AtomicBool = AtomicBool::new(false);

fn vsync_state() -> &'static Mutex<GlobalVsyncState> {
    VSYNC_STATE.get_or_init(|| Mutex::new(GlobalVsyncState::default()))
}

/// Registers the process-wide host VSync backend (Android `AChoreographer`).
pub fn set_vsync_backend(backend: Arc<dyn PlatformVsyncBackend>) {
    if let Ok(mut st) = vsync_state().lock() {
        st.backend = Some(backend);
        st.pacer.on_lifecycle_reset();
        HAS_VSYNC_BACKEND.store(true, Ordering::Release);
    }
}

/// Clears the process-wide host VSync backend (restoring immediate redraw dispatch).
pub fn clear_vsync_backend() {
    if let Ok(mut st) = vsync_state().lock() {
        st.backend = None;
        st.pacer.on_lifecycle_reset();
        HAS_VSYNC_BACKEND.store(false, Ordering::Release);
    }
}

/// Registers the raw window wakeup closure invoked when a host VSync tick fires.
pub fn set_wake_redraw(wake: Option<Arc<dyn Fn() + Send + Sync>>) {
    if let Ok(mut st) = vsync_state().lock() {
        st.wake_redraw = wake;
    }
}

/// Schedules a redraw for `window`, routing through the registered VSync pacer when active.
pub fn request_redraw(window: &winit::window::Window) {
    if !HAS_VSYNC_BACKEND.load(Ordering::Acquire) {
        window.request_redraw();
        return;
    }
    let backend_to_arm = match vsync_state().lock() {
        Ok(mut st) => {
            let has_backend = st.backend.is_some();
            match st.pacer.request_redraw(has_backend) {
                VsyncRequestAction::Immediate => {
                    drop(st);
                    window.request_redraw();
                    return;
                }
                VsyncRequestAction::ArmHost => st.backend.clone(),
                VsyncRequestAction::Coalesced => None,
            }
        }
        Err(_) => {
            window.request_redraw();
            return;
        }
    };
    if let Some(backend) = backend_to_arm {
        backend.request_vsync_frame();
    }
}

/// Delivers one hardware VSync tick (`frame_time_nanos`) from the host scheduler and wakes `winit`.
pub fn deliver_vsync(frame_time_nanos: i64) {
    let wake = match vsync_state().lock() {
        Ok(mut st) => {
            if st.pacer.on_vsync_tick(frame_time_nanos, Instant::now()) {
                st.wake_redraw.clone()
            } else {
                None
            }
        }
        Err(_) => None,
    };
    if let Some(wake) = wake {
        wake();
    }
}

/// Returns the monotonic `Instant` for the current `RedrawRequested` frame.
#[must_use]
pub fn take_frame_instant(fallback_now: Instant) -> Instant {
    if !HAS_VSYNC_BACKEND.load(Ordering::Acquire) {
        return fallback_now;
    }
    vsync_state()
        .lock()
        .map_or(fallback_now, |mut st| st.pacer.take_frame_instant(fallback_now))
}

/// Clears armed VSync state across suspend/resume lifecycle transitions.
pub fn reset_on_lifecycle() {
    if !HAS_VSYNC_BACKEND.load(Ordering::Acquire) {
        return;
    }
    if let Ok(mut st) = vsync_state().lock() {
        st.pacer.on_lifecycle_reset();
    }
}

type SuspendObserver = Arc<dyn Fn() + Send + Sync>;

static SUSPEND_OBSERVER: OnceLock<Mutex<Option<SuspendObserver>>> = OnceLock::new();

fn suspend_observer_cell() -> &'static Mutex<Option<SuspendObserver>> {
    SUSPEND_OBSERVER.get_or_init(|| Mutex::new(None))
}

/// Registers a process-wide observer invoked when the windowing layer enters `Event::Suspended`.
pub fn set_suspend_observer(observer: Option<SuspendObserver>) {
    if let Ok(mut guard) = suspend_observer_cell().lock() {
        *guard = observer;
    }
}

/// Notifies any registered suspend observer that the application entered `Event::Suspended`.
/// Drops the observer mutex before calling the closure so callbacks cannot deadlock re-entrantly.
pub fn notify_lifecycle_suspended() {
    let observer = suspend_observer_cell()
        .lock()
        .ok()
        .and_then(|guard| guard.clone());
    if let Some(observer) = observer {
        observer();
    }
}
