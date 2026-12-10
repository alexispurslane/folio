//! Citation autocomplete, Hayagriva CSL formatting, bibliography reconciliation,
//! background SQLite store writer, Firefox Sync cloud helpers, favicons, and spellcheck jobs.

use super::widgets::citation_items_equal;
use super::{
    AutocompleteState, BOOKMARKS_PAGE_SIZE, ContextSpellHit, FolioApp, LeftDrawer,
    ManualAutocompleteEntry, Message, OpenDocument, RightDrawer,
};
use crate::doc_map::focused_source_map_y;
use crate::kit::rgba;
use crate::workspace::{DocId, PaneId};
use arc_swap::ArcSwap;
use crossbeam_channel::{Sender, unbounded};
use folio_cite::{
    BookmarkCitation, CitationSearchIndex, CitationStore, FormattedDocumentCitations,
    MetadataUpdate, SearchHit, fetch_citation_metadata, fetch_domain_favicon,
    format_document_citations, normalize_domain, parse_manual_citation_url, sync_cloud_collections,
};
use folio_core::{
    CitationOccurrence, CitationTrigger, DocPos, extract_document_citations, reconcile_bibliography,
};
use folio_spell::CheckContext;
use folio_typo::Rect;
use iced::widget::{Id, container, image, operation, scrollable, text};
use iced::{Background, Border, Element, Length, Task};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;

pub(super) type FaviconQueue = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

/// Asynchronous fire-and-forget SQLite persistence operations executed off the UI thread so
/// typing, block creation, citation editing, and scrolling never lock SQLite on the UI thread.
pub(super) enum StoreWriteOp {
    AddWords(u64),
    InsertManualCitation(Box<BookmarkCitation>),
    RecordDocUsages {
        doc_tag: String,
        keys: Vec<String>,
    },
    UpdateMetadata {
        cite_key: String,
        patch: Box<MetadataUpdate>,
    },
    UpsertFavicon {
        domain: String,
        png_bytes: Vec<u8>,
    },
}

pub(super) fn spawn_store_writer(
    store: Arc<Mutex<CitationStore>>,
    search_index: Arc<ArcSwap<CitationSearchIndex>>,
) -> Sender<StoreWriteOp> {
    let (tx, rx) = unbounded::<StoreWriteOp>();
    let _ = thread::Builder::new()
        .name("folio-store-writer".into())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut words_batch = 0u64;
                let mut manual_citations: Vec<Box<BookmarkCitation>> = Vec::new();
                let mut usage_batches: HashMap<String, Vec<String>> = HashMap::new();
                let mut meta_updates: Vec<(String, Box<MetadataUpdate>)> = Vec::new();
                let mut favicons: Vec<(String, Vec<u8>)> = Vec::new();

                let mut enqueue = |op: StoreWriteOp| match op {
                    StoreWriteOp::AddWords(d) => words_batch = words_batch.saturating_add(d),
                    StoreWriteOp::InsertManualCitation(rec) => manual_citations.push(rec),
                    StoreWriteOp::RecordDocUsages { doc_tag, keys } => {
                        usage_batches.insert(doc_tag, keys);
                    }
                    StoreWriteOp::UpdateMetadata { cite_key, patch } => {
                        meta_updates.push((cite_key, patch));
                    }
                    StoreWriteOp::UpsertFavicon { domain, png_bytes } => {
                        favicons.push((domain, png_bytes));
                    }
                };
                enqueue(first);
                while let Ok(more) = rx.try_recv() {
                    enqueue(more);
                }

                if let Ok(mut guard) = store.lock() {
                    if words_batch > 0 {
                        let _ = guard.add_words_typed_today(words_batch);
                    }
                    for rec in manual_citations {
                        let _ = guard.upsert_manual_citation(&rec);
                    }
                    if !favicons.is_empty() {
                        let _ = guard.upsert_domain_favicons(&favicons);
                    }
                    for (cite_key, patch) in meta_updates {
                        let _ = guard.update_metadata(&cite_key, &patch);
                    }
                    for (doc_tag, keys) in &usage_batches {
                        let _ = guard.record_document_citations(doc_tag, keys);
                    }
                }

                if !usage_batches.is_empty() {
                    let mut snap = (**search_index.load()).clone();
                    for (doc_tag, keys) in usage_batches {
                        let key_set: HashSet<String> = keys.into_iter().collect();
                        snap = snap.with_updated_doc_usages(&doc_tag, &key_set);
                    }
                    search_index.store(Arc::new(snap));
                }
            }
        });
    tx
}

fn collect_autocomplete_hits(
    snap: &CitationSearchIndex,
    query: &str,
) -> (
    Option<ManualAutocompleteEntry>,
    Vec<SearchHit>,
    bool,
    Vec<String>,
) {
    let mut domains = Vec::new();
    let Some(parsed) = parse_manual_citation_url(query) else {
        let hits = snap.search(query, 6);
        domains.extend(hits.iter().map(|h| h.domain.clone()));
        return (None, hits, false, domains);
    };
    domains.push(parsed.domain.clone());
    if let Some(exact_hit) = snap.hit_by_url(&parsed.url) {
        let mut combined = Vec::with_capacity(6);
        let exact_key = exact_hit.cite_key.clone();
        combined.push(exact_hit);
        for h in snap.search(&parsed.domain, 5) {
            if h.cite_key != exact_key && combined.len() < 5 {
                combined.push(h);
            }
        }
        domains.extend(combined.iter().map(|h| h.domain.clone()));
        return (None, combined, true, domains);
    }
    let preview = snap.build_manual_record(&parsed);
    let related = snap.search(&parsed.domain, 4);
    domains.extend(related.iter().map(|h| h.domain.clone()));
    let manual = ManualAutocompleteEntry {
        link: parsed,
        preview_cite_key: preview.cite_key,
    };
    (Some(manual), related, false, domains)
}

fn collect_author_tokens(cited_map: &HashMap<String, BookmarkCitation>) -> HashSet<String> {
    let mut authors = HashSet::new();
    for rec in cited_map.values() {
        for author in &rec.authors {
            for raw_tok in author.split(|c: char| !c.is_alphabetic() && c != '-') {
                let trimmed = raw_tok.trim_matches('-');
                if trimmed.chars().count() >= 2 {
                    authors.insert(trimmed.to_lowercase());
                }
            }
        }
    }
    authors
}

impl FolioApp {
    pub(super) fn open_or_update_autocomplete(
        &mut self,
        pane_id: PaneId,
        trigger: CitationTrigger,
        caret_rect: Rect,
    ) -> Task<Message> {
        let snap = self.search_index.load();
        let (manual_link, hits, exact_url_match, domains) =
            collect_autocomplete_hits(&snap, &trigger.query);
        self.autocomplete = Some(AutocompleteState {
            pane_id,
            trigger,
            caret_rect,
            manual_link,
            hits,
            exact_url_match,
            selected: 0,
        });
        self.queue_missing_favicons(domains)
    }

    pub(super) fn accept_autocomplete(&mut self, item_idx: usize) -> Task<Message> {
        let Some(ac) = self.autocomplete.take() else {
            return Task::none();
        };

        let mut added_domain: Option<String> = None;
        let mut enrich_doi: Option<String> = None;
        let mut force_enrich = false;

        let cite_key = if let Some(ref manual) = ac.manual_link
            && item_idx == 0
        {
            let snap = self.search_index.load();
            if let Some(existing) = snap.get_by_url(&manual.link.url) {
                existing.cite_key.clone()
            } else {
                let record = snap.build_manual_record(&manual.link);
                let key = record.cite_key.clone();
                enrich_doi = record.doi.clone();
                added_domain = Some(manual.link.domain.clone());
                force_enrich = true;

                let updated_idx = snap.with_added_entry(record.clone());
                self.search_index.store(Arc::new(updated_idx));
                let _ = self
                    .store_writer
                    .send(StoreWriteOp::InsertManualCitation(Box::new(record)));
                self.status_toast = format!("Added & cited @{key} (fetching metadata...)");
                key
            }
        } else {
            let hit_idx = item_idx.saturating_sub(ac.manual_offset());
            let Some(hit) = ac.hits.get(hit_idx) else {
                return Task::none();
            };
            hit.cite_key.clone()
        };

        let Some(tab_entry) = self.workspace.active_tab_of(ac.pane_id).cloned() else {
            return Task::none();
        };
        let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned() else {
            return Task::none();
        };

        let replacement = format!("[@{cite_key}]");
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(mut doc) = doc_arc.lock() {
                let b_idx = ac
                    .trigger
                    .block_idx
                    .min(doc.block_count().saturating_sub(1));
                let b_len = doc.block_text_len(b_idx);
                let start = DocPos::new(b_idx, ac.trigger.replace_range.start.min(b_len));
                let end = DocPos::new(b_idx, ac.trigger.replace_range.end.min(b_len));
                let cursor_before = tab.session.cursor;
                let out = doc.replace_range(start..end, &replacement, cursor_before);
                tab.session.cursor = out.new_cursor;
                tab.session.clear_selection();
            }
        }

        self.mark_document_dirty(tab_entry.doc_id);
        let mut tasks = vec![self.refresh_document_citations(tab_entry.doc_id, true)];
        if force_enrich {
            tasks.push(self.spawn_enrichment(&cite_key, enrich_doi));
        } else {
            tasks.push(self.maybe_enrich_on_first_cite(&cite_key));
        }
        if let Some(domain) = added_domain {
            tasks.push(self.queue_missing_favicons(vec![domain]));
            if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                tasks.push(self.refresh_bookmarks_drawer_cache());
            }
        }
        Task::batch(tasks)
    }

    pub(super) fn insert_citation_at_active_cursor(&mut self, cite_key: &str) -> Task<Message> {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned() else {
            return Task::none();
        };
        let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned() else {
            return Task::none();
        };

        let insertion = format!("[@{cite_key}]");
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(mut doc) = doc_arc.lock() {
                tab.session.insert_text(&mut doc, &insertion);
            }
        }
        self.mark_document_dirty(tab_entry.doc_id);
        let cite_task = self.refresh_document_citations(tab_entry.doc_id, true);
        let enrich_task = self.maybe_enrich_on_first_cite(cite_key);
        Task::batch([cite_task, enrich_task])
    }

    fn maybe_enrich_on_first_cite(&mut self, cite_key: &str) -> Task<Message> {
        let needs_enrich = self
            .search_index
            .load()
            .get_by_key(cite_key)
            .is_some_and(|c| !c.enriched);
        if needs_enrich {
            self.spawn_enrichment(cite_key, None)
        } else {
            Task::none()
        }
    }

    pub(super) fn spawn_cloud_sync(&mut self) -> Task<Message> {
        if self.cloud_sync.in_flight {
            return Task::none();
        }
        let Some(mut creds) = self.cloud_sync.creds.clone() else {
            return Task::none();
        };
        self.cloud_sync.in_flight = true;
        let client = self.http_client.clone();
        Task::perform(
            async move {
                match sync_cloud_collections(&client, &mut creds).await {
                    Ok(batch) => Ok((creds, batch)),
                    Err(e) => Err(e.to_string()),
                }
            },
            Message::CloudSyncFinished,
        )
    }

    pub(super) fn queue_missing_favicons(&mut self, domains: Vec<String>) -> Task<Message> {
        let mut tasks = Vec::new();
        for raw_dom in domains {
            if tasks.len() >= 12 {
                break;
            }
            let dom = normalize_domain(&raw_dom);
            if dom.is_empty()
                || self.favicon_handles.contains_key(&dom)
                || self.favicon_fetching.contains(&dom)
                || self.favicon_missing.contains(&dom)
            {
                continue;
            }
            self.favicon_fetching.insert(dom.clone());
            let client = self.favicon_client.clone();
            tasks.push(Task::perform(
                async move {
                    let png = fetch_domain_favicon(&client, &dom).await.ok().flatten();
                    (dom, png)
                },
                |(dom, png)| Message::FaviconFetched(dom, png),
            ));
        }
        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }

    pub(super) fn refresh_bookmarks_drawer_cache(&mut self) -> Task<Message> {
        let snap = self.search_index.load();
        let hits = snap.search_filtered(
            &self.bookmarks_query,
            self.library_filter,
            (self.bookmarks_page + 1) * BOOKMARKS_PAGE_SIZE,
        );
        let start = self.bookmarks_page * BOOKMARKS_PAGE_SIZE;
        let page_hits: Vec<SearchHit> = hits
            .into_iter()
            .skip(start)
            .take(BOOKMARKS_PAGE_SIZE)
            .collect();
        let domains: Vec<String> = page_hits.iter().map(|h| h.domain.clone()).collect();
        self.bookmarks_page_hits = page_hits;
        self.queue_missing_favicons(domains)
    }

    pub(super) fn view_domain_icon(&self, domain: &str) -> Element<'_, Message> {
        let p = self.theme.palette();
        if let Some(handle) = self.favicon_handles.get(domain) {
            return container(
                image(handle.clone())
                    .width(Length::Fixed(16.0))
                    .height(Length::Fixed(16.0)),
            )
            .width(Length::Fixed(18.0))
            .height(Length::Fixed(18.0))
            .center_x(Length::Fixed(18.0))
            .center_y(Length::Fixed(18.0))
            .into();
        }
        let initial = domain
            .chars()
            .find(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase().to_string())
            .unwrap_or_else(|| "·".into());
        let hash: u32 = domain.bytes().fold(2166136261u32, |acc, b| {
            acc.wrapping_mul(16777619) ^ u32::from(b)
        });
        let palette_tints = [
            [0.24, 0.45, 0.78, 0.16],
            [0.18, 0.56, 0.44, 0.16],
            [0.68, 0.42, 0.18, 0.16],
            [0.54, 0.34, 0.72, 0.16],
            [0.64, 0.28, 0.36, 0.16],
        ];
        let tint = palette_tints[(hash as usize) % palette_tints.len()];
        container(text(initial).size(10.0).color(rgba(p.ink)))
            .width(Length::Fixed(18.0))
            .height(Length::Fixed(18.0))
            .center_x(Length::Fixed(18.0))
            .center_y(Length::Fixed(18.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(rgba(tint))),
                border: Border {
                    color: rgba(p.border),
                    width: 0.75,
                    radius: 4.0.into(),
                },
                ..container::Style::default()
            })
            .into()
    }

    pub(super) fn spawn_enrichment(
        &mut self,
        cite_key: &str,
        doi_override: Option<String>,
    ) -> Task<Message> {
        let info = self
            .search_index
            .load()
            .get_by_key(cite_key)
            .map(|c| (c.url.clone(), c.doi.clone()));
        let Some((url, stored_doi)) = info else {
            return Task::none();
        };
        let effective_doi = doi_override.or(stored_doi);
        let client = self.http_client.clone();
        let key_owned = cite_key.to_owned();
        self.status_toast = format!("Enriching metadata for @{cite_key}...");
        Task::perform(
            async move {
                let res = fetch_citation_metadata(&client, &url, effective_doi.as_deref())
                    .await
                    .map_err(|e| e.to_string());
                (key_owned, res)
            },
            |(cite_key, result)| Message::EnrichmentFinished { cite_key, result },
        )
    }

    /// Checks whether `doc_id`'s citations changed using O(C log B) `BlockSumTree` pruning.
    /// When work is needed, offloads Hayagriva CSL formatting and SQLite usage recording
    /// completely off the UI thread so typing, block creation, and scrolling never stall.
    pub(super) fn refresh_document_citations(
        &mut self,
        doc_id: DocId,
        force_reformat: bool,
    ) -> Task<Message> {
        let (usage_tag, occs, seq, style, placement) = {
            let Some(open) = self.documents.get_mut(&doc_id) else {
                return Task::none();
            };
            let usage_tag = open.usage_tag();
            let Ok(buf) = open.doc.lock() else {
                return Task::none();
            };
            open.word_count = buf.total_words();
            open.paragraph_count = buf.non_empty_block_count();
            let buf_cite_ver = buf.citations_version();
            let bib_count = buf.bibliography_entry_count();
            let bib_matches = bib_count == open.formatted.entries.len();
            if !force_reformat && open.citations_version == buf_cite_ver && bib_matches {
                return Task::none();
            }
            let occs = extract_document_citations(&buf);
            let same_items = citation_items_equal(&occs, &open.citations);
            if !force_reformat && same_items && bib_matches {
                open.citations = occs;
                open.citations_version = buf_cite_ver;
                return Task::none();
            }
            open.citation_job_seq = open.citation_job_seq.wrapping_add(1);
            (
                usage_tag,
                occs,
                open.citation_job_seq,
                open.citation_style,
                open.placement,
            )
        };

        let keys: Vec<String> = occs
            .iter()
            .flat_map(|o| o.items.iter().map(|i| i.key.clone()))
            .collect();
        let _ = self.store_writer.send(StoreWriteOp::RecordDocUsages {
            doc_tag: usage_tag,
            keys,
        });

        if occs.is_empty() {
            self.apply_formatted_citations(
                doc_id,
                seq,
                occs,
                FormattedDocumentCitations::default(),
            );
            return Task::none();
        }

        let snap = self.search_index.load_full();

        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let library_map = snap.collect_by_keys(
                        occs.iter()
                            .flat_map(|o| o.items.iter().map(|i| i.key.as_str())),
                    );
                    let formatted =
                        format_document_citations(&occs, &library_map, style, placement);
                    (occs, formatted)
                })
                .await
                .unwrap_or_else(|_| (Vec::new(), FormattedDocumentCitations::default()))
            },
            move |(occs, formatted)| Message::CitationsFormatted {
                doc_id,
                seq,
                occs,
                formatted,
            },
        )
    }

    /// Synchronous lock-free citation reconciliation used ONLY right before explicit user
    /// Save/Export file writes so the written file always reflects the latest edits.
    pub(super) fn ensure_citations_formatted_sync(&mut self, doc_id: DocId) {
        let (occs, seq, style, placement) = {
            let Some(open) = self.documents.get_mut(&doc_id) else {
                return;
            };
            let Ok(buf) = open.doc.lock() else {
                return;
            };
            let buf_cite_ver = buf.citations_version();
            let bib_count = buf.bibliography_entry_count();
            let bib_matches = bib_count == open.formatted.entries.len();
            if open.citations_version == buf_cite_ver && bib_matches {
                return;
            }
            let occs = extract_document_citations(&buf);
            if citation_items_equal(&occs, &open.citations) && bib_matches {
                open.citations = occs;
                open.citations_version = buf_cite_ver;
                return;
            }
            open.citation_job_seq = open.citation_job_seq.wrapping_add(1);
            (
                occs,
                open.citation_job_seq,
                open.citation_style,
                open.placement,
            )
        };
        let snap = self.search_index.load();
        let library_map = snap.collect_by_keys(
            occs.iter()
                .flat_map(|o| o.items.iter().map(|i| i.key.as_str())),
        );
        let formatted = format_document_citations(&occs, &library_map, style, placement);
        self.apply_formatted_citations(doc_id, seq, occs, formatted);
    }

    pub(super) fn apply_formatted_citations(
        &mut self,
        doc_id: DocId,
        seq: u64,
        occs: Vec<CitationOccurrence>,
        formatted: FormattedDocumentCitations,
    ) {
        let (bib_changed, block_count_after) = {
            let Some(open) = self.documents.get_mut(&doc_id) else {
                return;
            };
            if seq != open.citation_job_seq {
                return;
            }
            let specs = formatted.bibliography_specs();
            let (changed, count) = if let Ok(mut buf) = open.doc.lock() {
                let changed = reconcile_bibliography(&mut buf, &formatted.heading_title, &specs);
                open.word_count = buf.total_words();
                open.paragraph_count = buf.non_empty_block_count();
                open.citations_version = buf.citations_version();
                (changed, buf.block_count())
            } else {
                (false, 0)
            };
            open.citations = occs;
            open.formatted = formatted;
            (changed, count)
        };

        if bib_changed {
            self.clamp_tab_models_for_doc(doc_id, block_count_after);
            if self.chrome.outline_open && self.active_doc_id() == Some(doc_id) {
                self.refresh_active_outline();
            }
        }

        self.sync_document_inline_labels(doc_id);
    }

    fn clamp_tab_models_for_doc(&mut self, doc_id: DocId, block_count_after: usize) {
        for tab_arc in self.tab_models.values() {
            let Ok(mut tab) = tab_arc.lock() else {
                continue;
            };
            if tab.doc_id != doc_id.0 {
                continue;
            }
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(buf) = doc_arc.lock() {
                tab.session.cursor = buf.clamp_pos(tab.session.cursor);
                if let Some(mark) = tab.session.mark {
                    tab.session.mark = Some(buf.clamp_pos(mark));
                }
                tab.selected_blocks.retain(|&idx| idx < buf.block_count());
            }
        }
        if let Some((_, hb)) = self.hovered_block
            && hb.block_idx >= block_count_after
        {
            self.hovered_block = None;
        }
    }

    pub(super) fn reformat_all_open_documents(&mut self) -> Task<Message> {
        let doc_ids: Vec<DocId> = self.documents.keys().copied().collect();
        let mut tasks = Vec::with_capacity(doc_ids.len());
        for id in doc_ids {
            tasks.push(self.refresh_document_citations(id, true));
        }
        Task::batch(tasks)
    }

    pub(super) fn sync_active_inline_labels(&self) {
        if let Some(doc_id) = self.active_doc_id() {
            self.sync_document_inline_labels(doc_id);
        }
    }

    fn sync_document_inline_labels(&self, doc_id: DocId) {
        let Some(doc) = self.documents.get(&doc_id) else {
            return;
        };
        let mut map = HashMap::new();
        for (occ, label) in doc.citations.iter().zip(doc.formatted.inline_labels.iter()) {
            let full_sig: String = occ
                .items
                .iter()
                .map(|i| match &i.locator {
                    Some(loc) => format!("{}@{loc}", i.key),
                    None => i.key.clone(),
                })
                .collect::<Vec<_>>()
                .join(";");
            map.insert(full_sig, label.clone());
            let key_sig: String = occ
                .items
                .iter()
                .map(|i| i.key.as_str())
                .collect::<Vec<_>>()
                .join(";");
            map.entry(key_sig).or_insert_with(|| label.clone());
        }
        let has_labels = !map.is_empty();
        let mut all_docs = (**self.services.inline_citation_labels.load()).clone();
        all_docs.insert(doc_id.0, Arc::new(map));
        self.services
            .inline_citation_labels
            .store(Arc::new(all_docs));
        self.services.labels_epoch.fetch_add(1, Ordering::Relaxed);
        if self.active_doc_id() == Some(doc_id) {
            self.sync_active_cited_authors(doc);
            if has_labels {
                self.resubmit_active_convergence();
            }
        }
    }

    fn sync_active_cited_authors(&self, doc: &OpenDocument) {
        let authors = if doc.citations.is_empty() {
            HashSet::new()
        } else {
            let snap = self.search_index.load();
            let cited_map = snap.collect_by_keys(
                doc.citations
                    .iter()
                    .flat_map(|occ| occ.items.iter().map(|i| i.key.as_str())),
            );
            collect_author_tokens(&cited_map)
        };
        let current = self.services.spell_cited_authors.load();
        if *current.as_ref() != authors {
            self.services.spell_cited_authors.store(Arc::new(authors));
            self.services
                .spell_dict_epoch
                .fetch_add(1, Ordering::AcqRel);
            self.resubmit_active_spell_job();
        }
    }

    pub(super) fn suggest_for_word(&self, word: &str, max_results: usize) -> Vec<String> {
        let personal = self.services.spell_personal.load();
        let ignore = self.services.spell_ignore.load();
        let authors = self.services.spell_cited_authors.load();
        let ctx = CheckContext {
            personal: &personal,
            session_ignore: &ignore,
            cited_authors: &authors,
        };
        self.services.spell_dict.suggest(word, max_results, &ctx)
    }

    pub(super) fn lookup_context_spell_hit(
        &self,
        pane_id: PaneId,
        click_pos: DocPos,
    ) -> Option<ContextSpellHit> {
        if !self.spellcheck_enabled || self.services.spell_dict.is_empty() {
            return None;
        }
        let tab_entry = self.workspace.active_tab_of(pane_id)?;
        let tab_arc = self.tab_models.get(&tab_entry.tab_id)?;
        let tab = tab_arc.lock().ok()?;
        let doc = tab.doc.lock().ok()?;
        if click_pos.block >= doc.block_count() {
            return None;
        }
        let block_gen = doc.block(click_pos.block).generation;
        let epoch = self.services.spell_dict_epoch.load(Ordering::Acquire);
        let spans = self.services.spell_cache.block_spans(block_gen, epoch)?;
        let hit = spans.iter().find(|s| {
            s.raw_range.start <= click_pos.offset && click_pos.offset <= s.raw_range.end
        })?;
        let suggestions = self.suggest_for_word(&hit.word, 5);
        Some(ContextSpellHit {
            block: click_pos.block,
            raw_range: hit.raw_range.clone(),
            word: hit.word.clone(),
            suggestions,
        })
    }

    pub(super) fn resubmit_active_spell_job(&self) {
        let Some(tab_arc) = self.active_tab_model() else {
            return;
        };
        let Ok(tab) = tab_arc.lock() else {
            return;
        };
        let Ok(doc) = tab.doc.lock() else {
            return;
        };
        let vp = tab.visible_block_range(&doc);
        self.services
            .submit_spell_job(doc.snapshot(), vp, self.spellcheck_enabled);
    }

    pub(super) fn reconcile_focused_spell_issue(&mut self) {
        let issues = self.services.spell_cache.doc_issues();
        if issues.is_empty() {
            self.focused_spell_issue_idx = None;
            self.focused_spell_issue = None;
            return;
        }
        if let Some(idx) = self.focused_spell_issue_idx {
            let clamped = idx.min(issues.len() - 1);
            self.focused_spell_issue_idx = Some(clamped);
            if self.focused_spell_issue.is_some() {
                let it = &issues[clamped];
                self.focused_spell_issue = Some((it.block, it.raw_range.clone()));
            }
        }
    }

    pub(super) fn focus_spelling_issue(&mut self, idx: usize) -> Task<Message> {
        let issues = self.services.spell_cache.doc_issues();
        if idx >= issues.len() {
            return Task::none();
        }
        let issue = issues[idx].clone();
        self.focused_spell_issue_idx = Some(idx);
        self.focused_spell_issue = Some((issue.block, issue.raw_range.clone()));

        if let Some(tab_arc) = self.active_tab_model()
            && let Ok(mut tab) = tab_arc.lock()
        {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(doc) = doc_arc.lock()
                && issue.block < doc.block_count()
            {
                tab.session.cursor = doc.clamp_pos(DocPos::new(issue.block, issue.raw_range.end));
                tab.session.clear_selection();
                tab.active_word_ghost = None;
                let vh = f64::from(tab.last_viewport_height.max(160.0));
                let max_scroll = (doc.total_height() - vh + 200.0).max(0.0);
                let target_y = doc.block_y_offset(issue.block) - vh * 0.28;
                tab.scroll_y = target_y.clamp(0.0, max_scroll);
            }
        }

        if self.is_left_drawer_open(LeftDrawer::Spelling) {
            let collapsed = self.active_collapsed_headings();
            if let Some(pill_y) = focused_source_map_y(&self.doc_map_source, &collapsed, idx, 296.0)
            {
                return operation::scroll_to(
                    Id::new("spelling-minimap-scroll"),
                    scrollable::AbsoluteOffset {
                        x: Some(0.0),
                        y: Some((pill_y - 120.0).max(0.0)),
                    },
                );
            }
        }
        Task::none()
    }
}
