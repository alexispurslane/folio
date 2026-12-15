//! Persistent personal dictionary stored at `$XDG_CONFIG_HOME/folio/dictionary.txt`.

use crate::dict::normalize_word_entry;
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SAVE_TMP_NONCE: AtomicU64 = AtomicU64::new(0);

/// User-maintained personal dictionary of custom words persisted across launches.
#[derive(Debug, Clone, Default)]
pub struct PersonalDictionary {
    words: HashSet<String>,
    path: Option<PathBuf>,
}

impl PersonalDictionary {
    /// Loads a newline-delimited personal wordlist from `path` (empty if missing) and binds
    /// subsequent [`Self::save`] calls to `path`.
    pub fn load_from_path(path: &Path) -> Self {
        let words = fs::read_to_string(path)
            .map(|raw| {
                raw.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(normalize_word_entry)
                    .filter(|w| !w.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        Self {
            words,
            path: Some(path.to_path_buf()),
        }
    }

    /// Loads from the default XDG config path (`$XDG_CONFIG_HOME/folio/dictionary.txt`).
    pub fn load_default() -> Self {
        default_personal_dict_path()
            .map(|p| Self::load_from_path(&p))
            .unwrap_or_default()
    }

    /// Atomically persists to the bound path if one was configured via [`Self::load_from_path`]
    /// or [`Self::load_default`]. In-memory instances created via [`Default`] do not touch disk.
    pub fn save(&self) -> io::Result<()> {
        let Some(ref path) = self.path else {
            return Ok(());
        };
        self.save_to_path(path)
    }

    /// Atomically writes sorted words to `path` via a sibling temp file and rename.
    pub fn save_to_path(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut sorted: Vec<&str> = self.words.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        let mut content = String::new();
        for w in sorted {
            content.push_str(w);
            content.push('\n');
        }
        let nonce = SAVE_TMP_NONCE.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.tmp.{}.{}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("dictionary.txt"),
            std::process::id(),
            nonce
        );
        let tmp_path = path.with_file_name(tmp_name);
        fs::write(&tmp_path, content)?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    /// Atomically persists to the default XDG config path.
    pub fn save_default(&self) -> io::Result<()> {
        let Some(path) = default_personal_dict_path() else {
            return Ok(());
        };
        self.save_to_path(&path)
    }

    /// Adds a trimmed, apostrophe-normalized word to the personal dictionary.
    /// Returns `true` if newly inserted.
    pub fn add_word(&mut self, word: &str) -> bool {
        let normalized = normalize_word_entry(word);
        if normalized.is_empty() {
            return false;
        }
        self.words.insert(normalized)
    }

    pub fn contains(&self, word: &str) -> bool {
        let normalized = normalize_word_entry(word);
        self.words.contains(&normalized) || self.words.contains(&normalized.to_lowercase())
    }

    pub fn words(&self) -> &HashSet<String> {
        &self.words
    }
}

/// Resolves the XDG personal dictionary path (`$XDG_CONFIG_HOME/folio/dictionary.txt`).
pub fn default_personal_dict_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("folio").join("dictionary.txt"))
}
