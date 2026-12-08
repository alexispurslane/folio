//! Core document buffer, incremental Markdown parser, live preview projection,
//! managed bibliography rewriter, and Emacs keybinding engine.

pub mod document;
pub mod emacs;

pub use document::{
    BlockHeightTree, BlockSpan, DocumentBuffer, DocumentSnapshot, EditOutcome, HeightState,
};
pub use emacs::{
    CommandEffect, EditorCommand, EditorSession, ISearchState, Key, KeyOutcome, KeyPrefix,
    KeyStroke, KeymapDispatcher, KeymapMode, KillRing, Modifiers,
};
