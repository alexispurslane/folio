//! Core document buffer, incremental Markdown parser, live preview projection,
//! managed bibliography rewriter, and Emacs keybinding engine.

pub mod document;

pub use document::{BlockHeightTree, BlockSpan, DocumentBuffer, DocumentSnapshot, EditOutcome, HeightState};
