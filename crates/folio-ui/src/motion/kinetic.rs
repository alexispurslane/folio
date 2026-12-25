//! Analytical exponential kinetic momentum scroll state for touch flings.

/// Exponential velocity decay rate (`1/s`) applied during touch momentum coasting.
pub const TOUCH_FLING_FRICTION_PER_SEC: f32 = 4.2;
/// Minimum per-60Hz-frame scroll displacement (logical pixels) before kinetic coasting stops.
const TOUCH_FLING_STOP_STEP_PX: f32 = 0.5;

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
    /// Returns `(new_scroll_y, still_active)`. Stops cleanly at bounds or once the projected
    /// displacement per 16.67 ms frame falls below `0.5 px`.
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
        let step_per_frame = self.velocity_px_per_sec.abs() * (1.0 / 60.0);
        let still_active = !hit_bound && step_per_frame >= TOUCH_FLING_STOP_STEP_PX;
        (self.scroll_y, still_active)
    }

    /// Checks finiteness and bound invariants on demand.
    pub(super) fn check_invariants(&self) {
        assert!(self.scroll_y.is_finite());
        assert!(self.max_scroll_y.is_finite() && self.max_scroll_y >= 0.0);
        assert!(self.velocity_px_per_sec.is_finite());
    }
}
