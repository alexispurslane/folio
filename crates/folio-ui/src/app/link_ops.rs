//! Link hover previews, target resolution, tab deduplication, and system opener dispatch
//! for unfocused Markdown links and autolinks.

use super::widgets::open_url_in_browser;
use super::{FolioApp, Message};
use crate::workspace::PaneId;
use folio_core::{
    DocPos, InlineKind, ResolvedLinkTarget, parse_inlines, resolve_link_target,
    should_open_local_path_in_folio,
};
use iced::Task;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, File};
#[cfg(not(target_arch = "wasm32"))]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const TEXT_SNIFF_BYTES: usize = 4096;

/// Callback type for launching external URLs or non-document local paths.
pub type ExternalOpener = Arc<dyn Fn(&str) + Send + Sync>;

impl FolioApp {
    /// Installs a custom external opener callback for URLs and non-document local files.
    /// When unset, Folio launches the platform system opener (`xdg-open` / `open`).
    pub fn set_external_opener(&mut self, opener: ExternalOpener) {
        self.test_hooks.external_opener = Some(opener);
    }

    pub(super) fn open_external_target(&self, target: &str) {
        if let Some(ref opener) = self.test_hooks.external_opener {
            opener(target);
        } else {
            open_url_in_browser(target);
        }
    }

    pub(super) fn handle_link_hover_changed(&mut self, pane_id: PaneId, target: Option<String>) {
        if self.drag.is_active() || self.overlay.blocks_hover_chrome() {
            self.hover.link = None;
            return;
        }
        self.hover.link = target.map(|t| (pane_id, t));
    }

    pub(super) fn lookup_context_link_target(
        &self,
        pane_id: PaneId,
        click_pos: DocPos,
    ) -> Option<String> {
        let doc_id = self.workspace.active_tab_of(pane_id)?.doc_id;
        let open = self.documents.get(&doc_id)?;
        open.doc.read(|buf| {
            if click_pos.block >= buf.block_count() {
                return None;
            }
            let block = buf.block(click_pos.block);
            if !block.data.supports_inline_markdown() {
                return None;
            }
            let text = block.data.editable_text();
            parse_inlines(&text, 0).into_iter().find_map(|span| {
                let inside =
                    span.raw_range.start <= click_pos.offset && click_pos.offset <= span.raw_range.end;
                match (inside, span.kind) {
                    (true, InlineKind::Link { url }) if !url.trim().is_empty() => Some(url),
                    _ => None,
                }
            })
        })
    }

    pub(super) fn handle_link_activated(
        &mut self,
        pane_id: PaneId,
        raw_target: &str,
    ) -> Task<Message> {
        self.hover.link = None;
        if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.hovered_link = None;
        }
        let active_doc_dir = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.documents.get(&e.doc_id))
            .and_then(|d| d.path.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let home_dir = std::env::var_os("HOME").map(PathBuf::from);

        match resolve_link_target(raw_target, active_doc_dir.as_deref(), home_dir.as_deref()) {
            Some(ResolvedLinkTarget::ExternalUrl(url)) => {
                self.open_external_target(&url);
                self.status_toast = format!("Opened {url}");
                Task::none()
            }
            Some(ResolvedLinkTarget::LocalPath { path, .. }) => {
                self.open_local_link_path(pane_id, path)
            }
            Some(ResolvedLinkTarget::UnresolvedRelative(rel)) => {
                self.status_toast = format!("Save this document first to open relative link {rel}");
                Task::none()
            }
            None => {
                self.status_toast = format!("Unsupported link target: {raw_target}");
                Task::none()
            }
        }
    }

    fn open_local_link_path(&mut self, pane_id: PaneId, path: PathBuf) -> Task<Message> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Ok(meta) = fs::metadata(&path) else {
                self.status_toast = format!("File not found: {}", path.display());
                return Task::none();
            };
            if meta.is_dir() {
                let s = path.to_string_lossy().into_owned();
                self.open_external_target(&s);
                self.status_toast = format!("Opened folder {}", path.display());
                return Task::none();
            }
        }
        #[cfg(target_arch = "wasm32")]
        if !folio_core::vfs::exists(&path) {
            self.status_toast = format!("File not found: {}", path.display());
            return Task::none();
        }
        let sample = read_file_prefix(&path);
        if !should_open_local_path_in_folio(&path, false, sample.as_deref()) {
            let s = path.to_string_lossy().into_owned();
            self.open_external_target(&s);
            self.status_toast = format!("Opened {}", path.display());
            return Task::none();
        }
        if let Some((existing_pane, tab_idx, title)) = self.find_open_tab_for_path(pane_id, &path) {
            self.workspace.select_tab(existing_pane, tab_idx);
            self.dismiss_all_modals_and_popups();
            self.on_active_document_changed();
            self.status_toast = format!("Switched to {title}");
            return self.focus_editor();
        }
        let open_task = self.open_path_in_pane(pane_id, path);
        let focus_task = self.focus_editor();
        Task::batch([open_task, focus_task])
    }

    pub(super) fn find_open_tab_for_path(
        &self,
        preferred_pane: PaneId,
        target_path: &Path,
    ) -> Option<(PaneId, usize, String)> {
        let canonical = |p: &Path| {
            #[cfg(not(target_arch = "wasm32"))]
            {
                fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
            }
            #[cfg(target_arch = "wasm32")]
            {
                folio_core::canonical_transclusion_key(p)
            }
        };
        let target_canon = canonical(target_path);
        let matching_docs: Vec<_> = self
            .documents
            .iter()
            .filter_map(|(&doc_id, open)| {
                let p = open.path.as_deref()?;
                let open_canon = canonical(p);
                (open_canon == target_canon).then_some((doc_id, open.title.clone()))
            })
            .collect();
        if matching_docs.is_empty() {
            return None;
        }
        let mut pane_order = vec![preferred_pane];
        for pid in self.workspace.pane_ids() {
            if pid != preferred_pane {
                pane_order.push(pid);
            }
        }
        for pid in pane_order {
            let Some(tabs) = self.workspace.tabs_of(pid) else {
                continue;
            };
            for (idx, entry) in tabs.iter().enumerate() {
                if let Some((_, title)) = matching_docs.iter().find(|(id, _)| *id == entry.doc_id) {
                    return Some((pid, idx, title.clone()));
                }
            }
        }
        None
    }
}

fn read_file_prefix(path: &Path) -> Option<Vec<u8>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut file = File::open(path).ok()?;
        let mut buf = vec![0u8; TEXT_SNIFF_BYTES];
        let n = file.read(&mut buf).ok()?;
        buf.truncate(n);
        Some(buf)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let mut bytes = folio_core::vfs::read(path).ok()?;
        bytes.truncate(TEXT_SNIFF_BYTES);
        Some(bytes)
    }
}
