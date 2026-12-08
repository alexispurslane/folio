//! Core document buffer, incremental Markdown parser, live preview projection,
//! managed bibliography rewriter, and Emacs keybinding engine.

pub mod document;
pub mod emacs;
pub mod markdown;

pub use document::{
    BlockHeightTree, BlockSpan, DocumentBuffer, DocumentSnapshot, EditOutcome, HeightState,
};
pub use emacs::{
    CommandEffect, EditorCommand, EditorSession, ISearchState, Key, KeyOutcome, KeyPrefix,
    KeyStroke, KeymapDispatcher, KeymapMode, KillRing, KillRingMatch, Modifiers,
};
pub use markdown::{
    BIBLIOGRAPHY_END, BIBLIOGRAPHY_START, BlockKind, CitationOccurrence, CitationToken,
    CitationTrigger, DisplayProjection, HeadingEntry, InlineKind, InlineObject, InlineSpan,
    ParsedBlock, RunStyle, StyledRun, TableAlign, detect_active_citation_trigger,
    extract_document_citations, extract_headings, parse_block, project_block,
    upsert_managed_bibliography,
};
