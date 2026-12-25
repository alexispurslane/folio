//! Analytical exponential kinetic momentum scroll state, touch velocity estimation, and
//! consecutive-flick acceleration shared by `DocumentWidget` and `KineticScrollable`.

use crate::platform::{Duration, Instant};

/// Exponential velocity decay rate (`1/s`) matching mobile `UIScrollView` normal deceleration
/// (`0.998 / ms`, `ln(0.998) * -1000 ≈ 2.0 / s`).
pub const TOUCH_FLING_FRICTION_PER_SEC: f32 = 2.0;
/// Minimum vertical release speed (logical px/s) required to launch a kinetic coast.
pub const TOUCH_FLING_MIN_VELOCITY_PX_PER_SEC: f32 = 100.0;
/// Maximum vertical fling speed in logical pixels per second (including stacked flicks).
pub const TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC: f32 = 9000.0;
/// Speed (logical px/s) below which kinetic coasting stops cleanly (`~0.33 px` per 60 Hz frame).
const TOUCH_FLING_STOP_SPEED_PX_PER_SEC: f32 = 20.0;
/// Maximum lookback span (ms) included in release-velocity regression.
const VELOCITY_WINDOW_MS: u64 = 100;
/// Maximum silence (ms) between the last touch move and finger lift before velocity zeros out.
const TOUCH_FLING_MAX_STALE_MS: u64 = 100;
/// Maximum time (ms) between interrupting an active coast and releasing a stacked follow-up flick.
pub const TOUCH_FLING_CHAIN_WINDOW_MS: u64 = 350;
/// Speed threshold (px/s) below which flick velocity stays 1:1 linear for fine reading adjustments.
const FLICK_GAIN_LINEAR_KNEE_PX_PER_SEC: f32 = 600.0;
/// Dimensionless super-linear exponent applied to `(abs / knee)` above `600 px/s`.
const FLICK_GAIN_EXPONENT: f32 = 1.38;
/// Fraction of interrupted same-direction coast velocity carried into a consecutive flick.
const CONSECUTIVE_FLICK_CARRY_RATIO: f32 = 0.85;
/// Fixed ring-buffer capacity for recent `(timestamp, y)` touch samples (zero heap allocation).
const VELOCITY_RING_CAPACITY: usize = 12;

/// Fixed-capacity ring-buffer tracker estimating vertical scroll release velocity (logical px/s)
/// using ordinary least-squares regression over the trailing 100 ms touch window.
#[derive(Debug, Clone)]
pub struct TouchVelocityTracker {
    samples: [(Instant, f32); VELOCITY_RING_CAPACITY],
    len: usize,
    next: usize,
}

impl Default for TouchVelocityTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchVelocityTracker {
    #[must_use]
    pub fn new() -> Self {
        Self {
            samples: [(Instant::now(), 0.0); VELOCITY_RING_CAPACITY],
            len: 0,
            next: 0,
        }
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.next = 0;
    }

    pub fn reset(&mut self, now: Instant, y: f32) {
        self.clear();
        self.push(now, y);
    }

    pub fn push(&mut self, now: Instant, y: f32) {
        if !y.is_finite() {
            return;
        }
        self.samples[self.next] = (now, y);
        self.next = (self.next + 1) % VELOCITY_RING_CAPACITY;
        if self.len < VELOCITY_RING_CAPACITY {
            self.len += 1;
        }
    }

    /// Computes vertical scroll release velocity in logical pixels per second at `now`.
    ///
    /// Positive velocity scrolls downward through the document/list (finger moved upward).
    /// Returns `0.0` when fewer than 2 samples exist or when the finger paused longer than
    /// `TOUCH_FLING_MAX_STALE_MS` before lifting.
    #[must_use]
    pub fn release_velocity(&self, now: Instant) -> f32 {
        if self.len < 2 {
            return 0.0;
        }
        let mut ordered = [(now, 0.0_f32); VELOCITY_RING_CAPACITY];
        let start = if self.len == VELOCITY_RING_CAPACITY {
            self.next
        } else {
            0
        };
        for (i, slot) in ordered.iter_mut().take(self.len).enumerate() {
            *slot = self.samples[(start + i) % VELOCITY_RING_CAPACITY];
        }

        let latest = ordered[self.len - 1];
        if now.saturating_duration_since(latest.0) > Duration::from_millis(TOUCH_FLING_MAX_STALE_MS) {
            return 0.0;
        }

        // Keep only samples within the trailing 100 ms lookback window from the newest sample.
        let max_age = Duration::from_millis(VELOCITY_WINDOW_MS);
        let mut win_start = 0usize;
        while win_start + 2 < self.len
            && latest.0.saturating_duration_since(ordered[win_start].0) > max_age
        {
            win_start += 1;
        }
        let mut window = &ordered[win_start..self.len];

        // Drop a trailing 120 Hz thumb-lift micro-jitter sample (< 1.5 px over <= 14 ms) when
        // the preceding gesture span moved meaningfully, preventing lift jitter from crushing speed.
        if window.len() >= 3 {
            let last = window[window.len() - 1];
            let prev = window[window.len() - 2];
            let first = window[0];
            let last_dt = last.0.saturating_duration_since(prev.0).as_secs_f32();
            let last_dy = (last.1 - prev.1).abs();
            let prior_dy = (prev.1 - first.1).abs();
            if last_dt <= 0.014 && last_dy < 1.5 && prior_dy >= 4.0 {
                window = &window[..window.len() - 1];
            }
        }
        if window.len() < 2 {
            return 0.0;
        }

        let t0 = window[0].0;
        let t_span = window[window.len() - 1]
            .0
            .saturating_duration_since(t0)
            .as_secs_f32();
        if t_span < 0.002 {
            // Synthetic sub-millisecond event burst fallback (120 Hz nominal step).
            let dy = window[window.len() - 1].1 - window[0].1;
            return (-dy / (1.0 / 120.0)).clamp(
                -TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC,
                TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC,
            );
        }

        // Ordinary least-squares slope of y(t) across the window for low-noise velocity recovery.
        let n = window.len() as f64;
        let mut sum_t = 0.0_f64;
        let mut sum_y = 0.0_f64;
        for &(ts, y) in window {
            sum_t += ts.saturating_duration_since(t0).as_secs_f64();
            sum_y += f64::from(y);
        }
        let mean_t = sum_t / n;
        let mean_y = sum_y / n;
        let mut num = 0.0_f64;
        let mut den = 0.0_f64;
        for &(ts, y) in window {
            let dt = ts.saturating_duration_since(t0).as_secs_f64() - mean_t;
            let dy = f64::from(y) - mean_y;
            num += dt * dy;
            den += dt * dt;
        }
        if den <= 1e-12 {
            return 0.0;
        }
        let scroll_vel = -(num / den) as f32;
        if !scroll_vel.is_finite() {
            return 0.0;
        }
        scroll_vel.clamp(
            -TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC,
            TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC,
        )
    }
}

/// Applies a smooth super-linear gain curve above `600 px/s` while keeping slower reading drags
/// 1:1 linear, odd-symmetric, monotonic, and clamped to `[-TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC,
/// TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC]`.
#[must_use]
pub fn apply_flick_gain(raw_vel_px_per_sec: f32) -> f32 {
    if !raw_vel_px_per_sec.is_finite() || raw_vel_px_per_sec == 0.0 {
        return 0.0;
    }
    let abs = raw_vel_px_per_sec.abs();
    let boosted = if abs <= FLICK_GAIN_LINEAR_KNEE_PX_PER_SEC {
        abs
    } else {
        FLICK_GAIN_LINEAR_KNEE_PX_PER_SEC
            * (abs / FLICK_GAIN_LINEAR_KNEE_PX_PER_SEC).powf(FLICK_GAIN_EXPONENT)
    };
    (raw_vel_px_per_sec.signum() * boosted).clamp(
        -TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC,
        TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC,
    )
}

/// Stacks momentum when a consecutive same-direction fling interrupts an active kinetic coast.
/// Opposite-direction flings discard prior momentum and return `new_vel` cleanly.
#[must_use]
pub fn combine_kinetic_velocity(interrupted_vel: Option<f32>, new_vel: f32) -> f32 {
    if !new_vel.is_finite() {
        return 0.0;
    }
    let stacked = match interrupted_vel {
        Some(prev) if prev.is_finite() && prev.abs() > 1.0 && prev.signum() == new_vel.signum() => {
            new_vel + prev * CONSECUTIVE_FLICK_CARRY_RATIO
        }
        _ => new_vel,
    };
    stacked.clamp(
        -TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC,
        TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC,
    )
}

/// Active coasting scroll animation spawned after a fast vertical touch release.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KineticScroll {
    pub tab_id: u64,
    pub scroll_y: f64,
    pub max_scroll_y: f64,
    pub velocity_px_per_sec: f32,
}

impl KineticScroll {
    /// Advances the kinetic scroll by `step_ms` milliseconds using analytical exponential decay.
    ///
    /// Returns `(new_scroll_y, still_active)`. Stops cleanly at bounds or once speed drops below
    /// `TOUCH_FLING_STOP_SPEED_PX_PER_SEC`.
    pub fn advance_ms(&mut self, step_ms: f32) -> (f64, bool) {
        let dt_s = (step_ms.max(0.0)) / 1000.0;
        let decay = (-TOUCH_FLING_FRICTION_PER_SEC * dt_s).exp();
        // Analytical integral of v0 * exp(-k * t) over [0, dt_s].
        let delta = if dt_s > 0.0 {
            f64::from(self.velocity_px_per_sec * (1.0 - decay) / TOUCH_FLING_FRICTION_PER_SEC)
        } else {
            0.0
        };
        let prev = self.scroll_y;
        self.scroll_y = (prev + delta).clamp(0.0, self.max_scroll_y.max(0.0));
        self.velocity_px_per_sec *= decay;

        let hit_bound = (self.scroll_y - prev).abs() + 1e-4 < delta.abs()
            || (self.scroll_y <= 0.0 && self.velocity_px_per_sec <= 0.0)
            || (self.scroll_y >= self.max_scroll_y && self.velocity_px_per_sec >= 0.0);
        let still_active =
            !hit_bound && self.velocity_px_per_sec.abs() >= TOUCH_FLING_STOP_SPEED_PX_PER_SEC;
        (self.scroll_y, still_active)
    }

    /// Checks finiteness and bound invariants on demand.
    pub(super) fn check_invariants(&self) {
        assert!(self.scroll_y.is_finite());
        assert!(self.max_scroll_y.is_finite() && self.max_scroll_y >= 0.0);
        assert!(self.velocity_px_per_sec.is_finite());
    }
}
