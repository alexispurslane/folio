//! Workbench mode switching, single-owner `MotionClock` reconciliation, frame stepping,
//! and zero-idle-CPU Focus Veil lifecycle handlers.

use super::{ActiveOverlay, FolioApp, LeftDrawer, Message, RightDrawer};
use crate::motion::{FOCUS_VEIL_IDLE_MS, MotionClock, MotionClockInit};
use crate::settings::AppSettings;
use crate::workspace::{PaneId, PaneNode, WorkspaceLayout};
use iced::Task;
use iced::futures::{Stream, stream};
use crate::platform::{Duration, Instant, sleep};

/// Stable semantic Iced widget ID for the single titlebar Workbench / Focus toggle button.
pub const TITLEBAR_WORKBENCH_ID: &str = "titlebar-toggle-workbench";

/// Stable semantic Iced widget ID for the `Reduce motion` checkbox in `Settings > Writing`.
pub const SETTINGS_REDUCE_MOTION_ID: &str = "settings-reduce-motion";

/// Subscription identity key for the one-shot Focus Veil idle deadline timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct FocusVeilDeadlineKey {
    pub(super) epoch: u64,
}

/// Subscription identity key for the one-shot 500 ms touch long-press timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct TouchLongPressDeadlineKey {
    pub(super) pane_id: PaneId,
    pub(super) seq: u64,
}

/// One-shot Iced subscription stream that sleeps once for `TOUCH_LONG_PRESS_MS` and emits
/// a single [`Message::TouchLongPressTick`] before terminating cleanly (0% idle CPU).
pub(super) fn touch_long_press_deadline_stream(
    key: &TouchLongPressDeadlineKey,
) -> impl Stream<Item = Message> + use<> {
    let pane_id = key.pane_id;
    let seq = key.seq;
    stream::unfold(Some(()), move |state| async move {
        let () = state?;
        sleep(Duration::from_millis(crate::doc_widget::TOUCH_LONG_PRESS_MS)).await;
        Some((Message::TouchLongPressTick { pane_id, seq }, None))
    })
}

/// One-shot Iced subscription stream that sleeps once for [`FOCUS_VEIL_IDLE_MS`] and emits
/// a single [`Message::FocusVeilTimeout`] before terminating cleanly (0% idle CPU).
pub(super) fn focus_veil_deadline_stream(
    _key: &FocusVeilDeadlineKey,
) -> impl Stream<Item = Message> + use<> {
    stream::unfold(Some(()), |state| async move {
        let () = state?;
        sleep(Duration::from_millis(FOCUS_VEIL_IDLE_MS)).await;
        Some((Message::FocusVeilTimeout, None))
    })
}

pub(super) fn left_drawer_slot(drawer: LeftDrawer) -> usize {
    match drawer {
        LeftDrawer::Outline => 0,
        LeftDrawer::Search => 1,
        LeftDrawer::Spelling => 2,
    }
}

pub(super) fn right_drawer_slot(drawer: RightDrawer) -> usize {
    match drawer {
        RightDrawer::DocumentCitations => 0,
        RightDrawer::AllBookmarks => 1,
        RightDrawer::Entities => 2,
    }
}

pub(super) fn initial_motion_clock(
    settings: &AppSettings,
    workspace: &WorkspaceLayout,
) -> MotionClock {
    MotionClock::new(MotionClockInit {
        panels: settings.panels,
        workbench_framed: settings.panels.outline_open
            || settings.panels.right_panel_open
            || !workspace.is_single_pane(),
        left_tab_idx: left_drawer_slot(settings.left_drawer_tab),
        right_tab_idx: right_drawer_slot(settings.right_drawer_tab),
        reduce_motion: settings.writing.reduce_motion,
        instant_mode: true,
    })
}

struct JumpVisualSpec {
    pane_id: PaneId,
    prev_block: usize,
    target_block: usize,
}

fn collect_pane_ids_into(
    node: &PaneNode,
    stack: &mut [u64; 16],
    len: &mut usize,
    overflow: &mut Vec<u64>,
) {
    match node {
        PaneNode::Leaf { pane_id, .. } => {
            if overflow.is_empty() && *len < stack.len() {
                stack[*len] = pane_id.0;
                *len += 1;
            } else {
                if overflow.is_empty() {
                    overflow.extend_from_slice(&stack[..*len]);
                }
                overflow.push(pane_id.0);
            }
        }
        PaneNode::Split { first, second, .. } => {
            collect_pane_ids_into(first, stack, len, overflow);
            collect_pane_ids_into(second, stack, len, overflow);
        }
    }
}

impl FolioApp {
    /// Enables or disables instant-settle motion mode (tests default to `true`; live desktop uses `false`).
    pub fn set_motion_instant_mode(&mut self, instant: bool) {
        self.motion.set_instant_mode(instant);
    }

    /// Returns a read-only view of the live `MotionClock` for tests and invariants.
    pub fn motion_clock(&self) -> &MotionClock {
        &self.motion
    }

    /// Steps the motion clock deterministically by `dt_ms` milliseconds (headless test helper).
    /// Returns `true` when at least one animation was active before stepping.
    pub fn step_motion_ms(&mut self, dt_ms: f32) -> bool {
        let was_active = self.motion.has_active();
        if let Some((tab_id, new_scroll_y)) = self.motion.advance_dt_ms(dt_ms) {
            self.apply_scroll_glide_position(tab_id, new_scroll_y);
        }
        was_active
    }

    /// Returns the remembered `(outline_open, right_panel_open)` pair restored by `ToggleWorkbench`.
    pub fn saved_workbench_panels(&self) -> (bool, bool) {
        self.chrome.saved_workbench_panels
    }

    /// Returns `true` whenever the workspace displays floating document card(s) on the seamless
    /// `paper_recessed` desk (at least one sidebar open or split panes active).
    pub(super) fn is_workbench_sheet_active(&self) -> bool {
        self.settings.panels.outline_open
            || self.settings.panels.right_panel_open
            || !self.workspace.is_single_pane()
    }

    /// Single owner of whether the bottom status HUD takes layout space: it needs
    /// `show_status_bar`, and in pure Focus mode it also needs `hide_status_bar_in_focus` off.
    pub(super) fn status_hud_visible(&self) -> bool {
        self.settings.show_status_bar
            && !(self.settings.focus_chrome.hide_status_bar_in_focus && !self.is_workbench_sheet_active())
    }

    /// Returns `true` when pure Focus mode allows the Focus Veil to recede quiet titlebar/HUD chrome.
    pub(super) fn is_eligible_for_focus_veil(&self) -> bool {
        !self.is_workbench_sheet_active()
            && matches!(self.overlay, ActiveOverlay::None)
            && !self.drag.is_active()
    }

    /// Single-owner toggle between pure Focus mode (both sidebars closed) and the remembered
    /// Workbench panel pair (defaults to both Document and Sources sidebars open).
    pub(super) fn toggle_workbench(&mut self) -> Task<Message> {
        self.overlay.close_file_menu();
        if self.settings.panels.outline_open || self.settings.panels.right_panel_open {
            self.chrome.saved_workbench_panels = (
                self.settings.panels.outline_open,
                self.settings.panels.right_panel_open,
            );
            self.settings.panels.outline_open = false;
            self.settings.panels.right_panel_open = false;
            self.persist_settings();
            self.sync_search_highlights();
            return self.focus_editor();
        }
        let (left, right) = if self.chrome.saved_workbench_panels == (false, false) {
            (true, true)
        } else {
            self.chrome.saved_workbench_panels
        };
        self.settings.panels.outline_open = left;
        self.settings.panels.right_panel_open = right;
        self.persist_settings();
        self.sync_search_highlights();
        let mut tasks = Vec::new();
        if left {
            tasks.push(self.on_left_drawer_activated(self.settings.left_drawer_tab));
        }
        if right {
            tasks.push(self.on_right_drawer_activated(self.settings.right_drawer_tab));
        }
        if tasks.is_empty() {
            self.focus_editor()
        } else {
            Task::batch(tasks)
        }
    }

    pub(super) fn set_reduce_motion(&mut self, enabled: bool) -> Task<Message> {
        if self.settings.writing.reduce_motion != enabled {
            self.settings.writing.reduce_motion = enabled;
            self.motion.set_reduce_motion(enabled);
            self.persist_settings();
        }
        Task::none()
    }

    /// Reconciles `self.motion` targets against authoritative `FolioApp` UI state after every `update`.
    pub(super) fn sync_motion_targets(&mut self, was_overlay_open: bool) {
        self.motion
            .set_reduce_motion(self.settings.writing.reduce_motion);
        self.motion
            .set_left_sidebar(self.settings.panels.outline_open);
        self.motion
            .set_right_sidebar(self.settings.panels.right_panel_open);
        self.motion
            .set_workbench_sheet(self.is_workbench_sheet_active());
        self.motion
            .set_left_tab_index(left_drawer_slot(self.settings.left_drawer_tab));
        self.motion
            .set_right_tab_index(right_drawer_slot(self.settings.right_drawer_tab));

        if let PaneNode::Leaf { pane_id, .. } = &self.workspace.root {
            self.motion
                .sync_pane_focus(self.workspace.focused_pane.0, &[pane_id.0]);
        } else {
            let mut stack = [0u64; 16];
            let mut len = 0usize;
            let mut overflow = Vec::new();
            collect_pane_ids_into(&self.workspace.root, &mut stack, &mut len, &mut overflow);
            let live_panes: &[u64] = if overflow.is_empty() {
                &stack[..len]
            } else {
                &overflow
            };
            self.motion
                .sync_pane_focus(self.workspace.focused_pane.0, live_panes);
        }

        let now_overlay_open = !matches!(self.overlay, ActiveOverlay::None);
        if !was_overlay_open && now_overlay_open {
            self.motion.trigger_modal_appear();
        }
        if !self.is_eligible_for_focus_veil() {
            self.motion.disarm_and_wake_focus_veil();
        }
    }

    pub(super) fn push_motion_subscriptions(&self, subs: &mut Vec<iced::Subscription<Message>>) {
        // MotionFrame advances synchronously on RedrawRequested inside GlobalShortcutLayer
        // before draw() (zero 1-frame subscription lag, zero idle CPU when motion settles).

        // One-shot Focus Veil idle deadline timer in pure Focus mode (0 wakeups while typing, 0% idle).
        if let Some(epoch) = self.motion.focus_veil_armed_epoch() {
            subs.push(iced::Subscription::run_with(
                FocusVeilDeadlineKey { epoch },
                focus_veil_deadline_stream,
            ));
        }

        // One-shot 180 ms WordStar dwell deadline timer (0% idle CPU when Ctrl is not held).
        if self.settings.keymap_mode == folio_core::KeymapMode::WordStar
            && let Some(epoch) = self.input.wordstar_hud.armed_dwell_epoch()
        {
            subs.push(iced::Subscription::run_with(
                super::wordstar_ops::WordStarDwellDeadlineKey { epoch },
                super::wordstar_ops::wordstar_dwell_deadline_stream,
            ));
        }

        // One-shot 500 ms touch long-press timer (0% idle CPU when no touch hold is pending).
        if let Some(hold) = self.input.pending_touch_hold
            && !hold.fired
        {
            subs.push(iced::Subscription::run_with(
                TouchLongPressDeadlineKey {
                    pane_id: hold.pane_id,
                    seq: hold.seq,
                },
                touch_long_press_deadline_stream,
            ));
        }

        // Wake the Focus Veil immediately on pointer or touch activity strictly while chrome is veiled.
        if self.motion.focus_veil_needs_pointer_wake() {
            subs.push(iced::event::listen_with(|ev, _status, _id| match ev {
                iced::Event::Mouse(iced::mouse::Event::CursorMoved { .. })
                | iced::Event::Touch(iced::touch::Event::FingerPressed { .. }) => {
                    Some(Message::FocusVeilWake)
                }
                _ => None,
            }));
        }
    }

    pub(super) fn handle_motion_frame(&mut self, now: Instant) -> Task<Message> {
        if let Some((tab_id, new_scroll_y)) = self.motion.advance(now) {
            self.apply_scroll_glide_position(tab_id, new_scroll_y);
        }
        Task::none()
    }

    fn apply_scroll_glide_position(&mut self, tab_id: u64, new_scroll_y: f64) {
        if let Some(tab) = self.tab_models.get_mut(&crate::workspace::TabId(tab_id)) {
            let doc_handle = tab.doc.clone();
            let vh = tab.last_viewport_height;
            let dy = new_scroll_y - tab.scroll_y;
            if dy.abs() > 0.01 {
                doc_handle.read(|doc| {
                    let _ = tab.apply_scroll_delta(doc, dy, vh);
                });
            }
        }
        if self.motion.active_scroll_glide().is_none()
            && self.motion.active_kinetic_scroll().is_none()
        {
            if let Some(tab) = self.tab_models.get_mut(&crate::workspace::TabId(tab_id)) {
                tab.sync_from_shared_drawn_geometry();
            }
            self.ensure_visible_images_loaded();
            self.recenter_convergence_for_viewport();
            self.sync_selection_toolbar_on_change();
        }
    }

    pub(super) fn handle_focus_veil_timeout(&mut self) -> Task<Message> {
        let eligible = self.is_eligible_for_focus_veil();
        self.motion.on_focus_veil_timeout(eligible);
        Task::none()
    }

    pub(super) fn handle_focus_veil_wake(&mut self) -> Task<Message> {
        self.motion.disarm_and_wake_focus_veil();
        Task::none()
    }

    pub(super) fn arm_focus_veil_if_eligible(&mut self) {
        if self.is_eligible_for_focus_veil() {
            self.motion.arm_focus_veil();
        }
    }

    /// Single-owner programmatic jump scroll helper for `tab_id`.
    ///
    /// When `animated` is true and motion is enabled, starts a smooth `ScrollGlide` whose completion
    /// (`apply_scroll_glide_position`) loads newly visible images and re-centers height convergence.
    /// When non-animated (or when motion snaps immediately), updates `tab.scroll_y` and calls
    /// `ensure_visible_images_loaded()` and `recenter_convergence_for_viewport()` immediately.
    pub(super) fn jump_active_pane_to_scroll(
        &mut self,
        tab_id: crate::workspace::TabId,
        target_y: f64,
        animated: bool,
    ) {
        let Some(from_y) = self.tab_models.get(&tab_id).map(|t| t.scroll_y) else {
            return;
        };
        let immediate_y = if animated {
            self.motion.start_scroll_glide(tab_id.0, from_y, target_y)
        } else {
            self.motion.cancel_scroll_glide(Some(tab_id.0));
            target_y
        };
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            tab.scroll_y = immediate_y;
        }
        if self.motion.active_scroll_glide().is_none() {
            self.ensure_visible_images_loaded();
            self.recenter_convergence_for_viewport();
        }
    }

    /// Moves the focused pane's cursor to `(block_idx, char_offset)` (clamped if `clamp_block`),
    /// starts smooth glide scrolling toward the target Y returned by `compute_target_y`, and
    /// triggers the marginal landing ink tick + optional reading-lamp fade.
    pub(super) fn navigate_active_tab_to_block<F>(
        &mut self,
        block_idx: usize,
        offset: usize,
        clear_ghost: bool,
        compute_target_y: F,
    ) where
        F: FnOnce(&folio_core::DocumentBuffer, usize, f64) -> Option<f64>,
    {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id) else {
            return;
        };
        let Some(tab) = self.tab_models.get_mut(&tab_id) else {
            return;
        };
        let doc_handle = tab.doc.clone();
        let prev_block = tab.session.cursor.block;
        let mut resolved: Option<(usize, f64)> = None;
        doc_handle.read(|doc| {
            let vh = f64::from(tab.last_viewport_height.max(160.0));
            let Some(target_y) = compute_target_y(doc, block_idx, vh) else {
                return;
            };
            let clamped = block_idx.min(doc.block_count().saturating_sub(1));
            tab.session.cursor = doc.clamp_pos(folio_core::DocPos::new(clamped, offset));
            tab.session.clear_selection();
            tab.session.reset_kill_yank_chain();
            if clear_ghost {
                tab.active_word_ghost = None;
            }
            let max_scroll = (doc.total_height() - vh + 200.0).max(0.0);
            resolved = Some((clamped, target_y.clamp(0.0, max_scroll)));
        });
        let Some((target_block, target_scroll)) = resolved else {
            return;
        };
        self.trigger_jump_visuals(JumpVisualSpec {
            pane_id,
            prev_block,
            target_block,
        });
        self.jump_active_pane_to_scroll(tab_id, target_scroll, true);
    }

    /// Triggers marginal landing ink tick + optional reading-lamp fade when jumping to `target_block`.
    fn trigger_jump_visuals(&mut self, spec: JumpVisualSpec) {
        self.motion
            .trigger_landing_pulse(spec.pane_id.0, spec.target_block);
        if self.settings.focus_dimming != crate::render_list::FocusDimmingMode::Off
            && spec.prev_block != spec.target_block
        {
            self.motion
                .trigger_focus_lamp(spec.pane_id.0, spec.prev_block, spec.target_block);
        }
    }
}
