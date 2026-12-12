//! Composable screenplay block kinds (`ScriptElementKind`), optional general-purpose
//! document title-page metadata (`TitlePageMeta`), and pure screenplay text helpers.

use super::block::BlockType;
use serde::{Deserialize, Serialize};

/// Closed enum of all seven composable screenplay block kinds stored inside [`super::BlockData::Script`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptElementKind {
    SceneHeading,
    Action,
    Character,
    Parenthetical,
    Dialogue,
    Transition,
    Shot,
}

impl ScriptElementKind {
    /// All seven screenplay element kinds in canonical display order.
    pub const ALL: [Self; 7] = [
        Self::SceneHeading,
        Self::Action,
        Self::Character,
        Self::Parenthetical,
        Self::Dialogue,
        Self::Transition,
        Self::Shot,
    ];

    /// Canonical snake_case wire name used in `.folio` JSON and `<!-- folio:block ... -->`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SceneHeading => "scene_heading",
            Self::Action => "action",
            Self::Character => "character",
            Self::Parenthetical => "parenthetical",
            Self::Dialogue => "dialogue",
            Self::Transition => "transition",
            Self::Shot => "shot",
        }
    }

    /// Parses a case-insensitive snake_case element name back into [`Self`].
    pub fn from_str_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("scene_heading") {
            Some(Self::SceneHeading)
        } else if name.eq_ignore_ascii_case("action") {
            Some(Self::Action)
        } else if name.eq_ignore_ascii_case("character") {
            Some(Self::Character)
        } else if name.eq_ignore_ascii_case("parenthetical") {
            Some(Self::Parenthetical)
        } else if name.eq_ignore_ascii_case("dialogue") {
            Some(Self::Dialogue)
        } else if name.eq_ignore_ascii_case("transition") {
            Some(Self::Transition)
        } else if name.eq_ignore_ascii_case("shot") {
            Some(Self::Shot)
        } else {
            None
        }
    }

    /// Human-readable display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::SceneHeading => "Scene Heading",
            Self::Action => "Action",
            Self::Character => "Character",
            Self::Parenthetical => "Parenthetical",
            Self::Dialogue => "Dialogue",
            Self::Transition => "Transition",
            Self::Shot => "Shot",
        }
    }

    /// Whether this screenplay element displays in uppercase by convention.
    pub const fn is_uppercase(self) -> bool {
        matches!(
            self,
            Self::SceneHeading | Self::Character | Self::Transition | Self::Shot
        )
    }

    /// Whether pagination keeps this element attached to the following block.
    pub const fn is_keep_with_next(self) -> bool {
        matches!(
            self,
            Self::SceneHeading | Self::Character | Self::Parenthetical | Self::Shot
        )
    }

    /// Corresponding [`BlockType`] variant.
    pub const fn block_type(self) -> BlockType {
        match self {
            Self::SceneHeading => BlockType::SceneHeading,
            Self::Action => BlockType::Action,
            Self::Character => BlockType::Character,
            Self::Parenthetical => BlockType::Parenthetical,
            Self::Dialogue => BlockType::Dialogue,
            Self::Transition => BlockType::Transition,
            Self::Shot => BlockType::Shot,
        }
    }
}

/// Optional general-purpose title page metadata persisted on `FolioDocumentFile` and
/// `DocumentBuffer` (orthogonal to block types; omitted when `None`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitlePageMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
}

impl TitlePageMeta {
    /// Returns `true` when every field is `None` or an empty string.
    pub fn is_empty(&self) -> bool {
        self.title.as_deref().is_none_or(str::is_empty)
            && self.subtitle.as_deref().is_none_or(str::is_empty)
            && self.author.as_deref().is_none_or(str::is_empty)
            && self.credit.as_deref().is_none_or(str::is_empty)
            && self.draft.as_deref().is_none_or(str::is_empty)
            && self.date.as_deref().is_none_or(str::is_empty)
            && self.contact.as_deref().is_none_or(str::is_empty)
    }
}

/// Matches case-insensitive screenplay scene-heading intro prefixes typed at column 0 of a
/// `Text` block (`INT. `, `EXT. `, `INT./EXT. `, `I/E. `), returning the canonical uppercased prefix.
pub(super) fn match_scene_heading_prefix(prefix: &str) -> Option<&'static str> {
    if prefix.eq_ignore_ascii_case("int. ") {
        Some("INT. ")
    } else if prefix.eq_ignore_ascii_case("ext. ") {
        Some("EXT. ")
    } else if prefix.eq_ignore_ascii_case("int./ext. ") {
        Some("INT./EXT. ")
    } else if prefix.eq_ignore_ascii_case("i/e. ") {
        Some("I/E. ")
    } else {
        None
    }
}

/// Returns `true` when `line` is non-empty, contains no lowercase characters, and ends with `TO:`
/// after trimming (for example `CUT TO:`, `DISSOLVE TO:`, `SMASH CUT TO:`).
pub(super) fn is_uppercase_transition(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && trimmed.ends_with("TO:")
        && trimmed.chars().any(char::is_alphabetic)
        && !trimmed.chars().any(char::is_lowercase)
}
