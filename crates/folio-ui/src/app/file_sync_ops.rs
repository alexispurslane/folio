//! Single-owner file and transclusion subscription synchronization, non-blocking external
//! disk conflict banner state, and UI rendering for `FolioApp`.

use super::{FolioApp, Message};
use crate::file_sync_worker::{
    ExternalDiskConflictEvent, FileSyncSubscription, TransclusionFileSub,
};
use crate::icons;
use crate::kit;
use crate::render_list::VisibleTransclusionRect;
use crate::transclusion_worker::{ParentTransclusionSlot, TransclusionDocRegistration};
use crate::workspace::{DocId, PaneId, TabEntry};
use folio_core::{TransclusionSlotState, canonical_transclusion_key, resolve_transclusion_path};
use iced::widget::{Id, button, container, opaque, pin, row, space, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Task, Vector};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Stable Iced widget ID for the non-blocking pane-top external disk conflict banner.
pub const EXTERNAL_DISK_CONFLICT_BANNER_ID: &str = "external-disk-conflict-banner";
/// Stable Iced widget ID for the pane-top conflict banner's "Reload from disk" button.
pub const EXTERNAL_DISK_CONFLICT_RELOAD_ID: &str = "external-disk-conflict-reload";
/// Stable Iced widget ID for the pane-top conflict banner's "Keep my edits" button.
pub const EXTERNAL_DISK_CONFLICT_KEEP_ID: &str = "external-disk-conflict-keep";

/// Stable Iced widget ID for a transclusion frame's external disk conflict banner.
pub fn transclusion_conflict_banner_id(block_idx: usize) -> String {
    format!("transclusion-conflict-banner-{block_idx}")
}

/// Stable Iced widget ID for a transclusion frame conflict banner's "Reload from disk" button.
pub fn transclusion_conflict_reload_id(block_idx: usize) -> String {
    format!("transclusion-conflict-reload-{block_idx}")
}

/// Stable Iced widget ID for a transclusion frame conflict banner's "Keep my edits" button.
pub fn transclusion_conflict_keep_id(block_idx: usize) -> String {
    format!("transclusion-conflict-keep-{block_idx}")
}

/// Active non-blocking external disk conflict tracked for one canonical file path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalDiskConflict {
    pub canon_path: PathBuf,
    pub display_name: String,
    pub disk_sha256: String,
    pub file_deleted: bool,
}

/// Compact subscription signature used to skip redundant worker messages during steady-state typing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocSyncSignature {
    self_canon: Option<PathBuf>,
    base_sha256: Option<String>,
    dirty: bool,
    slots: Vec<(u64, String, Option<PathBuf>, bool, bool)>,
}

impl FolioApp {
    /// Enables or disables the live OS `notify` watcher inside `FileSyncWorker`.
    pub fn set_os_file_watcher_enabled(&mut self, enabled: bool) {
        self.services.file_sync_worker.set_os_watcher_enabled(enabled);
    }

    /// Returns the number of parent directories currently watched by `FileSyncWorker`.
    pub fn file_sync_watched_dir_count(&self) -> usize {
        self.services.file_sync_worker.watched_dir_count()
    }

    /// Deterministically notifies `FileSyncWorker` that `path` changed on disk (for headless tests).
    pub fn notify_external_disk_path_changed(&mut self, path: &Path) {
        self.services
            .file_sync_worker
            .notify_path_changed(path.to_path_buf());
    }

    /// Returns sorted canonical paths currently showing an active external disk conflict banner.
    pub fn external_disk_conflicts(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self.external_disk_conflicts.keys().cloned().collect();
        paths.sort();
        paths
    }

    /// Returns the active external disk conflict SHA-256 for the focused document, if any.
    pub fn active_doc_external_disk_conflict(&self) -> Option<String> {
        let doc_id = self.active_doc_id()?;
        let path = self.documents.get(&doc_id)?.path.as_deref()?;
        self.external_disk_conflict_for_path(path)
    }

    /// Returns the active external disk conflict SHA-256 for `path`, if any.
    pub fn external_disk_conflict_for_path(&self, path: &Path) -> Option<String> {
        let canon = canonical_transclusion_key(path);
        self.external_disk_conflicts
            .get(&canon)
            .filter(|c| self.dismissed_disk_conflicts.get(&canon) != Some(&c.disk_sha256))
            .map(|c| c.disk_sha256.clone())
    }

    /// Registers every initially open document on boot with `TransclusionSyncWorker` first and
    /// `FileSyncWorker` second so open targets resolve from memory before closed disk lookups.
    pub(super) fn register_all_open_documents_for_sync(&mut self) {
        let mut ids: Vec<DocId> = self.documents.keys().copied().collect();
        ids.sort_by_key(|d| d.0);
        let mut built = Vec::with_capacity(ids.len());
        for doc_id in ids {
            if let Some(bundle) = self.build_doc_sync_bundle(doc_id) {
                self.services
                    .transclusion_worker
                    .register_or_update_doc(bundle.trans_reg);
                built.push((doc_id, bundle.sig, bundle.file_sub));
            }
        }
        for (doc_id, sig, file_sub) in built {
            self.doc_sync_sigs.insert(doc_id, sig);
            self.services.file_sync_worker.update_subscription(file_sub);
        }
    }

    /// Synchronizes `TransclusionSyncWorker` and `FileSyncWorker` subscriptions for `doc_id`,
    /// skipping channel sends when `(path, base_sha256, dirty, transclusion_slots)` did not change.
    pub(super) fn sync_doc_subscriptions_if_changed(&mut self, doc_id: DocId) {
        let Some(bundle) = self.build_doc_sync_bundle(doc_id) else {
            return;
        };
        let has_pending = bundle.sig.slots.iter().any(|s| s.4);
        if !has_pending && self.doc_sync_sigs.get(&doc_id) == Some(&bundle.sig) {
            return;
        }
        self.doc_sync_sigs.insert(doc_id, bundle.sig);
        self.services
            .transclusion_worker
            .register_or_update_doc(bundle.trans_reg);
        self.services
            .file_sync_worker
            .update_subscription(bundle.file_sub);
        self.prune_stale_external_disk_conflicts();
    }

    /// Forces a fresh subscription update for `doc_id` (used on open, save, reload, or target swap).
    pub(super) fn force_sync_doc_subscriptions(&mut self, doc_id: DocId) {
        let Some(bundle) = self.build_doc_sync_bundle(doc_id) else {
            return;
        };
        self.doc_sync_sigs.insert(doc_id, bundle.sig);
        self.services
            .transclusion_worker
            .register_or_update_doc(bundle.trans_reg);
        self.services
            .file_sync_worker
            .update_subscription(bundle.file_sub);
        self.prune_stale_external_disk_conflicts();
    }

    /// Unregisters a closed document from both workers, reverts any surviving open parents that
    /// were streaming its unsaved buffer back to the saved file, and prunes orphaned conflicts.
    pub(super) fn unregister_closed_doc_sync(&mut self, doc_id: DocId) {
        self.doc_sync_sigs.remove(&doc_id);
        self.services
            .transclusion_worker
            .close_doc_and_revert_dependents(doc_id.0);
        self.services.file_sync_worker.remove_subscription(doc_id.0);
        self.prune_stale_external_disk_conflicts();
    }

    /// Records a Folio self-write for `path`, clears any active conflict on that path, and notifies
    /// `TransclusionSyncWorker` to clear `dirty_from_parent` on referencing open parents.
    pub(super) fn record_saved_path_for_sync(&mut self, path: &Path, saved_bytes: &[u8]) {
        let canon = canonical_transclusion_key(path);
        let sha = folio_core::sha256_hex(saved_bytes);
        self.external_disk_conflicts.remove(&canon);
        self.dismissed_disk_conflicts.remove(&canon);
        self.services
            .file_sync_worker
            .record_self_write(canon.clone(), sha);
        self.services
            .transclusion_worker
            .notify_target_saved(canon);
    }

    /// Drops any external disk conflict banners whose canonical path is no longer referenced by
    /// any live open document or transclusion slot.
    pub(super) fn prune_stale_external_disk_conflicts(&mut self) {
        if self.external_disk_conflicts.is_empty() && self.dismissed_disk_conflicts.is_empty() {
            return;
        }
        let mut referenced: HashSet<PathBuf> = HashSet::new();
        for open in self.documents.values() {
            collect_referenced_sync_paths(open, &mut referenced);
        }
        self.external_disk_conflicts
            .retain(|k, _| referenced.contains(k));
        self.dismissed_disk_conflicts
            .retain(|k, _| referenced.contains(k));
    }

    fn build_doc_sync_bundle(&self, doc_id: DocId) -> Option<DocSyncBundle> {
        let open = self.documents.get(&doc_id)?;
        let self_canon = open.path.as_deref().map(canonical_transclusion_key);
        let base_dir = open
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let mut parent_slots = Vec::new();
        let mut file_transclusions = Vec::new();
        let mut slot_sigs = Vec::new();

        open.doc.read(|buf| {
            for slot in buf.transclusions().values() {
                let canon = resolve_transclusion_path(slot.target.trim(), base_dir.as_deref())
                    .map(|p| canonical_transclusion_key(&p));
                let is_pending = matches!(slot.state, TransclusionSlotState::Pending);
                slot_sigs.push((
                    slot.id,
                    slot.target.clone(),
                    canon.clone(),
                    slot.dirty_from_parent,
                    is_pending,
                ));
                parent_slots.push(ParentTransclusionSlot {
                    slot_id: slot.id,
                    target: slot.target.clone(),
                    canon_path: canon.clone(),
                });
                if let Some(canon_path) = canon {
                    file_transclusions.push(TransclusionFileSub {
                        slot_id: slot.id,
                        target: slot.target.clone(),
                        canon_path,
                        dirty_from_parent: slot.dirty_from_parent,
                    });
                }
            }
        });

        let sig = DocSyncSignature {
            self_canon: self_canon.clone(),
            base_sha256: open.base_sha256.clone(),
            dirty: open.dirty,
            slots: slot_sigs,
        };
        let handle = open.doc.snapshot_handle();
        let trans_reg = TransclusionDocRegistration {
            doc_id: doc_id.0,
            doc: handle.clone(),
            canon_path: self_canon.clone(),
            slots: parent_slots,
        };
        let file_sub = FileSyncSubscription {
            doc_id: doc_id.0,
            doc: handle,
            self_canon_path: self_canon,
            base_sha256: open.base_sha256.clone(),
            dirty: open.dirty,
            transclusions: file_transclusions,
        };
        Some(DocSyncBundle {
            sig,
            trans_reg,
            file_sub,
        })
    }

    /// Handles an incoming `WorkerEvent::ExternalDiskConflict`, respecting prior per-hash dismissals.
    pub(super) fn handle_external_disk_conflict(
        &mut self,
        event: ExternalDiskConflictEvent,
    ) -> Task<Message> {
        let canon = canonical_transclusion_key(&event.canon_path);
        if self.dismissed_disk_conflicts.get(&canon) == Some(&event.disk_sha256) {
            return Task::none();
        }
        // Only keep conflicts for paths still backed by at least one live open document or slot.
        let has_live_holder = event
            .affected_self_docs
            .iter()
            .chain(event.affected_parent_docs.iter())
            .any(|&id| self.documents.contains_key(&DocId(id)));
        if !has_live_holder {
            return Task::none();
        }
        self.external_disk_conflicts.insert(
            canon.clone(),
            ExternalDiskConflict {
                canon_path: canon,
                display_name: event.display_name,
                disk_sha256: event.disk_sha256,
                file_deleted: event.file_deleted,
            },
        );
        Task::none()
    }

    /// Promotes a rejected concurrent `ReloadFromDisk` writeback (user typed while reload was in
    /// flight) into a non-blocking external disk conflict banner without losing edits.
    pub(super) fn record_concurrent_reload_conflict(
        &mut self,
        doc_id: DocId,
        disk_sha256: String,
    ) {
        let Some((path, display_name)) = self
            .documents
            .get(&doc_id)
            .and_then(|open| open.path.clone().map(|p| (p, open.title.clone())))
        else {
            return;
        };
        let canon = canonical_transclusion_key(&path);
        if self.dismissed_disk_conflicts.get(&canon) == Some(&disk_sha256) {
            return;
        }
        self.external_disk_conflicts.insert(
            canon.clone(),
            ExternalDiskConflict {
                canon_path: canon,
                display_name,
                disk_sha256,
                file_deleted: false,
            },
        );
    }

    /// Finalizes `FolioApp` metadata, autosave cleanup, tab cursors, outline, and subscriptions
    /// after `DocumentBuffer::apply_tree_writeback` committed an `ExternalDiskReload` writeback.
    pub(super) fn on_external_disk_reload_committed(&mut self, doc_id: DocId, disk_sha256: String) {
        let Some((doc_handle, path_opt)) = self
            .documents
            .get(&doc_id)
            .map(|open| (open.doc.clone(), open.path.clone()))
        else {
            return;
        };
        let (words, paragraphs, block_count) = doc_handle.read(|buf| {
            (
                buf.total_words(),
                buf.non_empty_block_count(),
                buf.block_count(),
            )
        });
        if let Some(open) = self.documents.get_mut(&doc_id) {
            open.word_count = words;
            open.paragraph_count = paragraphs;
            open.collapsed_headings = std::sync::Arc::new(std::collections::BTreeSet::new());
            open.screenplay_page_breaks = None;
        }
        self.media.metadata_editors.remove(&doc_id);
        self.media.metadata_secondary_expanded.remove(&doc_id);
        if let Some(ref path) = path_opt {
            self.clear_autosave_on_external_reload(doc_id, path, &disk_sha256);
            let canon = canonical_transclusion_key(path);
            self.external_disk_conflicts.remove(&canon);
            self.dismissed_disk_conflicts.remove(&canon);
        } else if let Some(open) = self.documents.get_mut(&doc_id) {
            open.base_sha256 = Some(disk_sha256);
            open.dirty = false;
            open.autosave_state = folio_core::AutosaveState::Clean;
        }
        self.workspace
            .update_doc_save_state(doc_id, None, folio_core::TabSaveState::Clean);
        self.clamp_tab_models_for_doc(doc_id, block_count);
        for tab in self.tab_models.values_mut().filter(|t| t.doc_id == doc_id.0) {
            tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
            tab.session.clear_selection();
            tab.selected_blocks.clear();
        }
        self.sync_metadata_editors_for_doc(doc_id);
        if self.active_doc_id() == Some(doc_id) {
            self.overlay.close_autocomplete();
            self.refresh_active_focus_filter_cache();
            if self.settings.panels.outline_open {
                self.refresh_active_outline();
            }
            self.refresh_active_doc_map();
            self.pull_search_cache_after_context_change();
        }
        self.force_sync_doc_subscriptions(doc_id);
    }

    /// Resolves an active external disk conflict banner via "Reload from disk" or "Keep my edits".
    pub(super) fn resolve_external_disk_conflict(
        &mut self,
        canon_path: PathBuf,
        reload: bool,
    ) -> Task<Message> {
        let canon = canonical_transclusion_key(&canon_path);
        let Some(conflict) = self.external_disk_conflicts.remove(&canon) else {
            return Task::none();
        };
        if !reload {
            self.dismissed_disk_conflicts
                .insert(canon, conflict.disk_sha256);
            return Task::none();
        }
        self.dismissed_disk_conflicts.remove(&canon);
        if let Some(bg) = self.transclusion_targets.remove(&canon) {
            self.services
                .transclusion_worker
                .unregister_doc(bg.doc.doc_id());
        }
        self.services.file_sync_worker.force_reload_path(canon);
        Task::none()
    }

    /// Renders a compact, non-blocking inline conflict bar at the top of a leaf pane when its
    /// active dirty document has changed on disk.
    pub(super) fn view_pane_external_disk_conflict_banner<'a>(
        &'a self,
        pane_id: PaneId,
        active_entry: Option<&'a TabEntry>,
    ) -> Option<Element<'a, Message>> {
        let doc_id = active_entry?.doc_id;
        let path = self.documents.get(&doc_id)?.path.as_deref()?;
        let canon = canonical_transclusion_key(path);
        let conflict = self.external_disk_conflicts.get(&canon)?;
        let is_primary_pane = self.is_height_authority_pane(pane_id, doc_id);
        let p = self.settings.theme.palette();
        let status_colors = p.semantic_status_colors();

        let banner_id = if is_primary_pane {
            EXTERNAL_DISK_CONFLICT_BANNER_ID.to_owned()
        } else {
            format!("{EXTERNAL_DISK_CONFLICT_BANNER_ID}-{}", pane_id.0)
        };
        let reload_id = if is_primary_pane {
            EXTERNAL_DISK_CONFLICT_RELOAD_ID.to_owned()
        } else {
            format!("{EXTERNAL_DISK_CONFLICT_RELOAD_ID}-{}", pane_id.0)
        };
        let keep_id = if is_primary_pane {
            EXTERNAL_DISK_CONFLICT_KEEP_ID.to_owned()
        } else {
            format!("{EXTERNAL_DISK_CONFLICT_KEEP_ID}-{}", pane_id.0)
        };

        let notice = if conflict.file_deleted {
            format!("{} was removed on disk", conflict.display_name)
        } else {
            format!("{} changed on disk", conflict.display_name)
        };
        let canon_reload = canon.clone();
        let canon_keep = canon;

        let mut actions = row![].spacing(6).align_y(Alignment::Center);
        if !conflict.file_deleted {
            actions = actions.push(
                container(
                    button(
                        text("Reload from disk")
                            .size(11.5)
                            .wrapping(text::Wrapping::None)
                            .color(kit::on_accent_color(p)),
                    )
                    .padding([4, 10])
                    .style(move |_, s| kit::primary_button_style(s, p))
                    .on_press(Message::ResolveExternalDiskConflict {
                        canon_path: canon_reload,
                        reload: true,
                    }),
                )
                .id(Id::from(reload_id)),
            );
        }
        actions = actions.push(
            container(
                button(
                    text("Keep my edits")
                        .size(11.5)
                        .wrapping(text::Wrapping::None)
                        .color(kit::rgba(p.ink)),
                )
                .padding([4, 10])
                .style(move |_, s| kit::secondary_button_style(s, p))
                .on_press(Message::ResolveExternalDiskConflict {
                    canon_path: canon_keep,
                    reload: false,
                }),
            )
            .id(Id::from(keep_id)),
        );

        let accent_bar = container(space::horizontal())
            .width(Length::Fixed(3.0))
            .height(Length::Fixed(18.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(kit::rgba(status_colors.warning))),
                border: Border {
                    radius: 1.5.into(),
                    ..Border::default()
                },
                ..container::Style::default()
            });

        let notice_box = container(
            text(notice)
                .size(12.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.ink)),
        )
        .width(Length::Fill)
        .clip(true);

        let compact = self.responsive_metrics().chrome_tier == crate::responsive::ChromeTier::Compact;
        let content: Element<'_, Message> = if compact {
            iced::widget::column![
                row![
                    accent_bar,
                    icons::icon_svg(icons::REFRESH_CW_SVG, 13.0, kit::rgba(status_colors.warning)),
                    notice_box,
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .width(Length::Fill),
                actions,
            ]
            .spacing(6)
            .width(Length::Fill)
            .into()
        } else {
            row![
                accent_bar,
                icons::icon_svg(icons::REFRESH_CW_SVG, 13.0, kit::rgba(status_colors.warning)),
                notice_box,
                actions,
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
        };

        Some(
            container(content)
                .id(Id::from(banner_id))
                .width(Length::Fill)
                .padding(if compact { [6, 10] } else { [6, 14] })
                .style(move |_| container::Style {
                    background: Some(Background::Color(kit::rgba(p.chrome_bg))),
                    border: Border {
                        color: kit::rgba(p.border),
                        width: 1.0,
                        radius: 0.0.into(),
                    },
                    ..container::Style::default()
                })
                .into(),
        )
    }

    /// Renders a compact non-blocking conflict chip anchored to the top of a visible transclusion
    /// frame when its target file changed on disk while Folio holds unsaved edits.
    pub(super) fn view_transclusion_conflict_banner<'a>(
        &'a self,
        doc_id: DocId,
        tr: &VisibleTransclusionRect,
        viewport: (f32, f32),
    ) -> Option<Element<'a, Message>> {
        if self.external_disk_conflicts.is_empty() {
            return None;
        }
        let base_dir = self
            .documents
            .get(&doc_id)
            .and_then(|d| d.path.as_deref())
            .and_then(Path::parent);
        let resolved = resolve_transclusion_path(tr.target.trim(), base_dir)?;
        let canon = canonical_transclusion_key(&resolved);
        let conflict = self.external_disk_conflicts.get(&canon)?;

        let (vp_w, vp_h) = viewport;
        let p = self.settings.theme.palette();
        let status_colors = p.semantic_status_colors();
        let max_chip_w = (vp_w - 16.0).clamp(180.0, 320.0);
        let banner_x = (tr.x + 8.0).clamp(8.0, (vp_w - max_chip_w - 8.0).max(8.0));
        let banner_y = (tr.y - 8.0).clamp(6.0, (vp_h - 38.0).max(6.0));
        let label = if conflict.file_deleted {
            format!("{} removed", conflict.display_name)
        } else {
            format!("{} changed on disk", conflict.display_name)
        };

        let mut chip = row![
            icons::icon_svg(icons::REFRESH_CW_SVG, 11.5, kit::rgba(status_colors.warning)),
            container(
                text(label)
                    .size(11.0)
                    .wrapping(text::Wrapping::None)
                    .color(kit::rgba(p.ink)),
            )
            .max_width((max_chip_w - 130.0).max(60.0))
            .clip(true),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if !conflict.file_deleted {
            chip = chip.push(
                container(
                    button(
                        text("Reload")
                            .size(11.0)
                            .wrapping(text::Wrapping::None)
                            .color(kit::on_accent_color(p)),
                    )
                    .padding([2, 8])
                    .style(move |_, s| kit::primary_button_style(s, p))
                    .on_press(Message::ResolveExternalDiskConflict {
                        canon_path: canon.clone(),
                        reload: true,
                    }),
                )
                .id(Id::from(transclusion_conflict_reload_id(tr.block_idx))),
            );
        }
        chip = chip.push(
            container(
                button(
                    text("Keep")
                        .size(11.0)
                        .wrapping(text::Wrapping::None)
                        .color(kit::rgba(p.ink)),
                )
                .padding([2, 8])
                .style(move |_, s| kit::secondary_button_style(s, p))
                .on_press(Message::ResolveExternalDiskConflict {
                    canon_path: canon,
                    reload: false,
                }),
            )
            .id(Id::from(transclusion_conflict_keep_id(tr.block_idx))),
        );

        let bar = container(chip)
            .id(Id::from(transclusion_conflict_banner_id(tr.block_idx)))
            .padding([4, 8])
            .style(move |_| container::Style {
                background: Some(Background::Color(kit::rgba(p.chrome_bg))),
                border: Border {
                    color: kit::rgba(status_colors.warning),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.14),
                    offset: Vector::new(0.0, 2.0),
                    blur_radius: 6.0,
                },
                ..container::Style::default()
            });
        Some(pin(opaque(bar)).x(banner_x).y(banner_y).into())
    }
}

struct DocSyncBundle {
    sig: DocSyncSignature,
    trans_reg: TransclusionDocRegistration,
    file_sub: FileSyncSubscription,
}

fn collect_referenced_sync_paths(open: &super::OpenDocument, out: &mut HashSet<PathBuf>) {
    let base_dir = open
        .path
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    if let Some(ref p) = open.path {
        out.insert(canonical_transclusion_key(p));
    }
    open.doc.read(|buf| {
        for slot in buf.transclusions().values() {
            let Some(resolved) = resolve_transclusion_path(slot.target.trim(), base_dir.as_deref())
            else {
                continue;
            };
            out.insert(canonical_transclusion_key(&resolved));
        }
    });
}
