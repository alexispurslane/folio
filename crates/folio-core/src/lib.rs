//! Core two-level persistent rope document buffer (`BlockSumTree` of typed Notion-style
//! blocks with inner `ropey::Rope` text), inline Markdown parser, live preview projection,
//! managed bibliography rewriter, native Markdown persistence, and Emacs engine.

pub mod autosave;
pub mod block_eval;
pub mod doc_hub;
pub mod doc_sidecar;
pub mod document;
pub mod emacs;
pub mod entity_index;
pub mod markdown;
pub mod script_io;
pub mod search;
pub mod sum_tree;
pub mod table_export;
pub mod time;
mod unicode_catalog;
pub mod unicode_picker;
pub mod vfs;

pub use autosave::{
    AUTOSAVE_FLUSH_DELAY_MS, AUTOSAVE_IO_BUDGET_MS, AutosaveOpenDecision, AutosaveState,
    CRASH_LOSS_BOUND_MS, TabSaveState, atomic_write_autosave, atomic_write_autosave_in,
    atomic_write_bytes, atomic_write_bytes_in, autosave_filename_for_path, autosave_meta_path,
    decide_autosave_on_open, decide_autosave_on_open_in, delete_autosave_if_exists,
    delete_autosave_if_exists_in, list_untitled_autosaves, list_untitled_autosaves_in,
    next_free_untitled_slot, normalize_path_for_autosave_key, parse_untitled_slot_from_filename,
    sha256_hex, untitled_autosave_filename,
};
pub use block_eval::{BlockEvalCache, BlockEvalJob, BlockEvalPool, EvalCancelToken};
pub use doc_hub::{
    DocIndexSubscriber, DocumentEvent, DocumentIndexHub, DocumentSnapshotHandle, EditOrigin,
    SharedDocument, TreePatch, TreeWriteback, WritebackOutcome, WritebackSender,
};
pub use doc_sidecar::{
    DOCUMENT_SIDECAR_SCHEMA_VERSION, DocumentKey, DocumentSidecar, PublishedPostLink,
    SubstackDraftLink, delete_document_sidecar_if_exists, delete_document_sidecar_if_exists_in,
    list_untitled_sidecar_slots, list_untitled_sidecar_slots_in, load_document_sidecar,
    load_document_sidecar_in, migrate_document_sidecar, migrate_document_sidecar_in,
    next_free_untitled_slot_across, normalize_path_for_document_key, save_document_sidecar,
    save_document_sidecar_in, sidecar_path, try_load_document_sidecar,
    try_load_document_sidecar_in,
};
pub use vfs::{ByteStore, VfsFlushHook, VfsMutation, WasmVfs, global_wasm_vfs, set_vfs_flush_hook};

pub use document::{
    ActiveInlineFormats, AnnotatedBlock, BLOCK_TEXT_ROPE_THRESHOLD, Block, BlockAnnotations,
    BlockComment, BlockContentChange, BlockData, BlockDelta, BlockFlagKind, BlockFlags, BlockText,
    BlockType, CalloutKind, CommentChainRef, ComposedBlockDelta, DEFAULT_MAX_TRANSCLUSION_BLOCKS,
    DOCUMENT_METADATA_HEIGHT_PX, DocPos, DocumentBuffer, DocumentMetadata, DocumentMetadataField,
    DocumentSnapshot, DualDialogueSpan, EditOutcome, EntityCategory, EntityEntry, HeightState,
    InlineFormatKind, ScriptElementKind, SmartReplacement, TransclusionExpansion, TransclusionSlot,
    TransclusionSlotState, TransclusionStatus, TransclusionSyncPolicy, TransclusionUndoStep,
    TransclusionWritebackTracker, build_transclusion_rebase_writeback_with_policy,
    build_transclusion_writeback, build_transclusion_writeback_with_policy,
    canonical_transclusion_key, compose_block_deltas, compute_smart_typography,
    detect_dual_dialogue_pair, escape_folio_comment_body, expand_single_level_transclusion,
    expand_single_level_transclusion_with_limit, format_transclusion_markdown,
    format_video_markdown, group_comment_chains, in_citation_or_link_url, is_auto_transition,
    is_video_path, normalize_comment_author, normalize_lexical_path,
    parse_markdown_to_annotated_blocks, parse_markdown_to_annotated_blocks_sequential,
    parse_markdown_to_blocks, parse_transclusion_markdown, parse_video_markdown,
    parse_yaml_frontmatter, relative_or_absolute_transclusion_target, resolve_transclusion_path,
    resolve_transclusion_snapshot, split_leading_frontmatter, unescape_folio_comment_body,
    write_block_annotations_markdown, write_yaml_frontmatter,
};
pub use emacs::{
    CommandEffect, EditorCommand, EditorSession, ISearchState, Key, KeyOutcome, KeyPrefix,
    KeyStroke, KeymapDispatcher, KeymapMode, KillRing, KillRingMatch, Modifiers,
    step_block_backward, step_block_forward, step_char_backward, step_char_forward,
    step_word_backward, step_word_forward, word_range_at,
};
pub use markdown::{
    BIBLIOGRAPHY_END, BIBLIOGRAPHY_START, BibliographyEntrySpec, BlockKind, CitationOccurrence,
    CitationToken, CitationTrigger, DisplayProjection, EntityTagRange, EntityTagSpan,
    EntityTrigger, HeadingEntry, InlineKind, InlineObject, InlineSpan, ParsedBlock,
    ProjectedCitationSpan, ProjectedLinkSpan, ResolvedLinkTarget, RunStyle, StyledRun, TableAlign,
    bibliography_matches_snapshot, build_bibliography_writeback, citation_full_sig,
    citation_occurrence_label_key, detect_active_citation_trigger,
    detect_active_entity_trigger, detect_active_slash_trigger, extract_block_citations, extract_document_citations,
    extract_headings, extract_snapshot_citations, is_managed_bibliography_heading, parse_block,
    parse_entity_tags, parse_inlines, project_block, project_block_data,
    project_block_data_with_offsets, reconcile_bibliography, replace_inline_citations,
    resolve_citation_label, resolve_citation_label_at, resolve_link_target,
    should_open_local_path_in_folio, try_parse_entity_tag_at,
};
pub use entity_index::{
    CharacterStats, EntityFocusMatcher, EntityIndexSnapshot, EntityIndexWorker, EntityOccurrence,
    EntityOccurrenceKind, EntityProseHit, EntityRenameMatch, EntityRenamePlan, EntityStats,
    LocationStats, PassAFact, PassATag, ProseHitRaw, ScriptBlockFact, SharedEntityIndexCache,
    TextReplacement, canonical_character_name, compute_entity_index_uncached,
    find_entity_prose_mentions, parse_scene_heading, plan_entity_rename,
    plan_entity_rename_from_index, prose_mentions_from_entity_stats,
    rename_entity_in_metadata, speaker_turn_canonical_name, upsert_entity_in_metadata,
};
pub use script_io::{
    export_fdx, export_fountain, import_fadein, import_fdx, import_fountain, import_osf_xml,
};
pub use search::{
    BlockKindMask, CompiledSearchPattern, IgnoredMatch, SearchIgnoreSet, SearchIgnoreStore,
    SearchMatch, SearchMatchSpan, SearchQuery, SearchQueryKey, adapt_replacement_case,
    apply_precomputed_replacements, escape_regex_literal, find_document_matches,
    regex_pattern_has_uppercase_literal, replace_all_search_matches, replace_search_match,
};
pub use sum_tree::{BlockRangeIter, BlockSumTree, BlockSummary, MeasuredHeightEntry, TreeRootPin};
pub use table_export::{build_zip_archive, excel_col_name, table_to_csv, table_to_xlsx};
pub use unicode_picker::{
    UNICODE_PICKER_GRID_COLS, UNICODE_PICKER_MAX_RESULTS, UnicodeCategory, UnicodeEntry,
    UnicodeMatch, format_codepoint_label, parse_hex_codepoint, rank_unicode_entries,
    step_unicode_grid,
};
