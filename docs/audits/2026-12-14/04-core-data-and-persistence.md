# Folio core data structures, parsing, and persistence audit

Audit scope: `crates/folio-core/src/document/`, `crates/folio-core/src/markdown/`, `crates/folio-core/src/sum_tree/`, `crates/folio-core/src/emacs/`, `crates/folio-core/src/entity_index/`, `crates/folio-core/src/script_io/`, `crates/folio-core/src/autosave.rs`, `crates/folio-core/src/doc_sidecar.rs`, `crates/folio-core/src/table_export.rs`, `crates/folio-core/src/unicode_catalog.rs`, `crates/folio-core/src/unicode_picker.rs`, and `crates/folio-core/src/lib.rs` (41 source files, excluding `doc_hub.rs`, `block_eval.rs`, and `search.rs`).

## Executive summary

This read-only review inspected all 41 source files in the core document, tree, persistence, interchange, and editing modules. The `BlockSumTree` B+ tree balancing algorithms (`split_node`, `concat_nodes`, `push_left`, `push_right`, and `with_batch_heights`) and `compose_block_deltas` maintain structural balance and summary arithmetic soundly. However, the review uncovered 25 concrete defects across invariant checks, UTF-8 handling, undo/redo index stability, crash recovery, parser complexity, and screenplay round-trip fidelity.

| Severity | Count | Summary of impact |
|---|---:|---|
| P0 | 4 | Release-build panics on valid user input, Markdown file corruption, and `O(N^2)` UI freezes |
| P1 | 12 | Word-count invariant drift, undo corruption and duplicate `BlockId`s, autosave/sidecar data loss, non-deterministic entity indexing, and parser/exporter data loss |
| P2 | 7 | Unicode search offset drift, kill-ring/selection/scaling bugs, broken Unicode picker queries, and Fountain/table/link edge cases |
| P3 | 2 | Minor line-count, alt-cycling, metadata YAML, XML/XLSX, and ZIP validation gaps |
| **Total** | **25** | |

### Defect map across core boundaries

```mermaid
flowchart TD
    UI["Editing & Emacs commands\n(emacs/, inline_format.rs, smart_typography.rs, unicode_picker.rs)"]
    BUF["DocumentBuffer & BlockSumTree\n(document/mod.rs, edits.rs, undo.rs, block.rs, block_text.rs, text_utils.rs, flags.rs)"]
    PARSE["Markdown & Screenplay I/O\n(markdown/, md_escape.rs, metadata.rs, script_io/, table_export.rs)"]
    IDX["Derived Indexes & Writebacks\n(markdown/mod.rs bib, entity_index/)"]
    DISK["Crash Persistence & Sidecars\n(autosave.rs, doc_sidecar.rs)"]

    UI -->|"F-02 panic, F-17 ISearch, F-18 Emacs,\nF-19 picker, F-21 smart typo, F-22 links"| BUF
    BUF -->|"F-01 panic, F-03 Latex, F-05 VT words,\nF-07 transient edit, F-12 meta replace,\nF-13 default Video, F-23/F-24"| PARSE
    BUF -->|"F-06 bib undo shift, F-08 bib canonicalize,\nF-14 entity index/rename, F-15 math tags"| IDX
    PARSE -->|"F-04 O(N^2) parse, F-11 image regex-less,\nF-16 FDX, F-20 Fountain, F-25"| DISK
    DISK -->|"F-09 autosave crash/ENOENT/backoff,\nF-10 sidecar loss/symlink/case"| BUF
```

## Findings table

| ID | Severity | File:Line | Bug / Risk | Concrete Fix |
|---|---|---|---|---|
| F-01 | P0 | [flags.rs:263](/home/alexis/Development/folio/crates/folio-core/src/document/flags.rs:263), [mod.rs:751](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:751) | `normalize_comment_author` leaves leading `@` on inputs like `"@ @alice"`, causing a release-build `assert!` panic in `mutate_block_annotations_by_id` | Loop trimming whitespace and `'@'` until fixed point in `normalize_comment_author` |
| F-02 | P0 | [inline_format.rs:137](/home/alexis/Development/folio/crates/folio-core/src/document/inline_format.rs:137) | `try_peel_inward` omits `len > 2` check for single `*`, yielding inverted range `1..0` and panicking on slice indexing | Require `stars == 1 && len > 2` in `try_peel_inward` |
| F-03 | P0 | [edits.rs:219](/home/alexis/Development/folio/crates/folio-core/src/document/edits.rs:219), [undo.rs:259](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:259) | Deleting characters inside a `Latex` block (for example `"$a$"` to `"$$"`) bypasses bare-fence escaping, violating invariants and corrupting saved `.md` files | Check `latex_has_bare_fence_line` on every `Latex` edit regardless of `replacement`, including `apply_text_replacements` and `undo` |
| F-04 | P0 | [inlines.rs:120](/home/alexis/Development/folio/crates/folio-core/src/markdown/inlines.rs:120), [inlines.rs:389](/home/alexis/Development/folio/crates/folio-core/src/markdown/inlines.rs:389), [fdx.rs:681](/home/alexis/Development/folio/crates/folio-core/src/script_io/fdx.rs:681), [fountain.rs:597](/home/alexis/Development/folio/crates/folio-core/src/script_io/fountain.rs:597), [fountain.rs:831](/home/alexis/Development/folio/crates/folio-core/src/script_io/fountain.rs:831) | Repeated unclosed delimiters (`<u>`, `[`, `[@`, `<`, `[[`) trigger `O(N^2)` rescans to EOF across inline Markdown, FDX export, and Fountain import/export | Track furthest failed closing delimiter position (memoized high-water mark) in each scanner so unmatched openers skip rescanning in `O(1)` |
| F-05 | P1 | [text_utils.rs:22](/home/alexis/Development/folio/crates/folio-core/src/document/text_utils.rs:22) | `count_words_str` ASCII fast path treats `0x0B` (vertical tab) as a word byte while `count_word_transitions` and `count_words_rope` treat it as whitespace, drifting `word_count` | Check `b.is_ascii_whitespace() || b == 0x0B` in `count_words_str` to match `char::is_whitespace()` |
| F-06 | P1 | [mod.rs:702](/home/alexis/Development/folio/crates/folio-core/src/markdown/mod.rs:702), [undo.rs:726](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:726) | `reconcile_bibliography` splices blocks without updating `undo_log` block indices, so Undo corrupts unrelated trailing blocks and can insert duplicate `BlockId`s | Adjust or anchor `undo_log` block indices across derived bibliography splices, or keep managed bibliography blocks isolated at the tail / keyed by `BlockId` |
| F-07 | P1 | [mod.rs:913](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:913), [block.rs:905](/home/alexis/Development/folio/crates/folio-core/src/document/block.rs:905) | `commit_transient_edit` mutates `BlockData` and `generation` without `record_mutation` or undo, desynchronizing workers and breaking Undo offsets/variants for `Table`/`Image`/`Video` | Record `EditText` undo against structured state (or snapshot `ReplaceBlockData` on raw edit) and call `record_mutation` on commit |
| F-08 | P1 | [mod.rs:622](/home/alexis/Development/folio/crates/folio-core/src/markdown/mod.rs:622) | `build_bibliography_writeback` builds `Arc<Block>` without calling `data.canonicalize()`, allowing non-canonical blocks via the fast-path root swap | Call `data.canonicalize()` before computing `word_count` and `estimate_height_px()` in `build_bibliography_writeback` |
| F-09 | P1 | [autosave.rs:408](/home/alexis/Development/folio/crates/folio-core/src/autosave.rs:408), [autosave.rs:440](/home/alexis/Development/folio/crates/folio-core/src/autosave.rs:440), [autosave.rs:478](/home/alexis/Development/folio/crates/folio-core/src/autosave.rs:478), [autosave.rs:151](/home/alexis/Development/folio/crates/folio-core/src/autosave.rs:151) | Two-file `.meta`+`.md` crash window can restore stale drafts, empty `base_sha256=` discards valid drafts, bare filenames fail `sync_parent_dir("")` after rename, and flush failure retries with zero backoff | Store `autosave_sha256` alongside `base_sha256` (or single atomic envelope), treat `parent == ""` as `"."`, treat empty hash as missing `.meta`, and add retry backoff |
| F-10 | P1 | [doc_sidecar.rs:86](/home/alexis/Development/folio/crates/folio-core/src/doc_sidecar.rs:86), [doc_sidecar.rs:186](/home/alexis/Development/folio/crates/folio-core/src/doc_sidecar.rs:186), [doc_sidecar.rs:219](/home/alexis/Development/folio/crates/folio-core/src/doc_sidecar.rs:219) | Corrupt/unreadable sidecars silently default to empty and get deleted on save/migrate, lexical `..` runs before symlink resolution, case-insensitive FS keys diverge, and untitled slots allow path traversal | Return `Result` or quarantine corrupt JSON to `.corrupt`, resolve existing path prefixes before collapsing `..`, and validate untitled slots in `DocumentKey::untitled` |
| F-11 | P1 | [md_escape.rs:372](/home/alexis/Development/folio/crates/folio-core/src/document/md_escape.rs:372) | `parse_escaped_image_markdown` matches `![a](x.png) and ![b](y.png)` as one corrupted `Image` block (or `Video` if ending in `.mp4`) | Scan destination from `(` with balanced parenthesis depth and reject unescaped `)` before the final character |
| F-12 | P1 | [edits.rs:119](/home/alexis/Development/folio/crates/folio-core/src/document/edits.rs:119), [edits.rs:154](/home/alexis/Development/folio/crates/folio-core/src/document/edits.rs:154) | Cross-block `replace_range` starting on `DocumentMetadata` discards inserted replacement text while deleting selected prose blocks | Keep `DocumentMetadata` intact at index 0 and place replacement text into block 1 (`Text`), or exclude block 0 from text range replacement |
| F-13 | P1 | [block.rs:381](/home/alexis/Development/folio/crates/folio-core/src/document/block.rs:381), [md_escape.rs:504](/home/alexis/Development/folio/crates/folio-core/src/document/md_escape.rs:504) | `BlockType::Video.default_data()` has empty `path`, failing `check_invariants()` and silently turning into `BlockData::Text("Video")` on `insert_block` | Either allow empty `path` on `BlockData::Video` (matching `BlockData::Image`) with a directive fallback, or remove `Video` from unparameterized `default_data()` |
| F-14 | P1 | [mod.rs:510](/home/alexis/Development/folio/crates/folio-core/src/entity_index/mod.rs:510), [matcher.rs:167](/home/alexis/Development/folio/crates/folio-core/src/entity_index/matcher.rs:167), [rename.rs:199](/home/alexis/Development/folio/crates/folio-core/src/entity_index/rename.rs:199) | `HashMap` overwrite drops aliased script stats non-deterministically, prose matcher/rename corrupts URLs, citations, and code spans, rename allows invalid `[[...]]` chars and overlapping ranges, and non-ASCII Title Case is missed | Merge stats by `entity_idx`, exclude non-prose inline spans from `EntityDictionary::eval_block`, validate `new_name` and reject overlaps in `plan_entity_rename`, and add a Title Case variant |
| F-15 | P1 | [entity_tags.rs:125](/home/alexis/Development/folio/crates/folio-core/src/markdown/entity_tags.rs:125) | `parse_entity_tags` and `strip_entity_tags_to_display` ignore `$...$` math, `[label](url)` links, and `[@cite]` spans, disagreeing with `parse_inlines` | Derive entity tags from the shared inline scanner (or skip `$...$`, links/images, and citations identically to `inlines.rs`) |
| F-16 | P1 | [fdx.rs:520](/home/alexis/Development/folio/crates/folio-core/src/script_io/fdx.rs:520), [fdx.rs:662](/home/alexis/Development/folio/crates/folio-core/src/script_io/fdx.rs:662), [xml.rs:65](/home/alexis/Development/folio/crates/folio-core/src/script_io/xml.rs:65) | FDX export drops Bold/Italic inside `<u>...</u>`, corrupts `foo_bar_baz` via unguarded `_` matching, import leaves whitespace inside `*...*`, and XML writer emits illegal control characters | Parse nested inline styles recursively in `fdx.rs`, enforce word boundaries on `_`, trim spaces outside delimiters on import, and strip illegal XML 1.0 chars in `write_xml_escaped` |
| F-17 | P2 | [mod.rs:1136](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:1136) | `ISearch` `find_in_slice` applies `.to_lowercase()` byte offsets directly to original UTF-8 text, shifting match ranges after characters like `'İ'` or `'ẞ'` | Map lowercase byte offsets back to original character/byte indices while building the folded string |
| F-18 | P2 | [mod.rs:304](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:304), [mod.rs:696](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:696), [mod.rs:1014](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:1014), [keymap.rs:475](/home/alexis/Development/folio/crates/folio-core/src/emacs/keymap.rs:475) | `C-k` mutates kill ring/clipboard on no-op deletes, smart dash eats unselected `-` before selection, `step_word_*` scans `O(B log B)` and disagrees with `word_range_at` on `_`, and `Shift+PageUp/Down` clears selection | Check whether `smart_delete_forward` changed version before pushing to kill ring, disable `replace_back_bytes` when selection is non-empty, cap block scan and align word predicates, and add `SelectPageUp`/`SelectPageDown` |
| F-19 | P2 | [unicode_picker.rs:78](/home/alexis/Development/folio/crates/folio-core/src/unicode_picker.rs:78), [unicode_picker.rs:112](/home/alexis/Development/folio/crates/folio-core/src/unicode_picker.rs:112) | `parse_hex_codepoint` matches bare English words (`"face"`, `"cafe"`, `"dead"`) and pins unrelated CJK/Hangul codepoints at `u32::MAX` while ignoring `category` | Require `U+`/`0x` prefix (or at least one digit `0-9`) for hex lookup, or rank bare hex below catalog matches and respect `category` |
| F-20 | P2 | [fountain.rs:610](/home/alexis/Development/folio/crates/folio-core/src/script_io/fountain.rs:610), [fountain.rs:663](/home/alexis/Development/folio/crates/folio-core/src/script_io/fountain.rs:663) | Fountain `parse_title_page` silently drops `source`/`copyright`/`notes` and rejects the entire title page on any unrecognized `Key: Value` line | Accept standard Fountain `Key: Value` syntax on the title page, map `notes` to `abstract_text`, and preserve unknown keys in `extra_yaml` |
| F-21 | P2 | [smart_typography.rs:74](/home/alexis/Development/folio/crates/folio-core/src/document/smart_typography.rs:74) | Smart typography activates in `BlockData::Table` (breaking `---` GFM separator editing) and skips `BlockData::Callout` prose | Remove `BlockData::Table` from `block_supports_smart_typography` and add `BlockData::Callout` |
| F-22 | P2 | [inline_format.rs:147](/home/alexis/Development/folio/crates/folio-core/src/document/inline_format.rs:147), [inline_format.rs:386](/home/alexis/Development/folio/crates/folio-core/src/document/inline_format.rs:386), [link_target.rs:108](/home/alexis/Development/folio/crates/folio-core/src/markdown/link_target.rs:108) | `try_peel_inward` merges two adjacent links into one, `apply_inline_link` produces broken Markdown on URLs with `)`, and `should_open_local_path_in_folio` misclassifies UTF-8 split at sample buffer end | Reject `](` inside peeled link labels, angle-bracket or percent-encode `)` in link URLs, and allow an incomplete trailing UTF-8 scalar in `sample_bytes` |
| F-23 | P2 | [mod.rs:1185](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:1185), [undo.rs:251](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:251), [mod.rs:1054](/home/alexis/Development/folio/crates/folio-core/src/entity_index/mod.rs:1054), [mod.rs:625](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:625) | `apply_edit_text` and `apply_text_replacements` record unfloored/unclamped byte ranges, `EntityIndexWorker` fast path skips `revision` bump and `on_published`, and `from_markdown` spawns `thread::scope` instead of `BlockEvalPool` | Return actual floored range from `replace_editable_range_incremental`, skip `DocumentMetadata` in `apply_text_replacements`, bump revision/notify on doc switch, and route parallel parse onto `BlockEvalPool::global()` |
| F-24 | P3 | [block_text.rs:195](/home/alexis/Development/folio/crates/folio-core/src/document/block_text.rs:195), [script_edits.rs:448](/home/alexis/Development/folio/crates/folio-core/src/document/script_edits.rs:448) | `BlockText::len_lines()` counts only `\n` in `Compact` mode but all Unicode line breaks in `Rope` mode, and `cycle_alt` collapses newlines on multi-line alt comments swapped into single-line blocks | Align `len_lines` across both representations and normalize or preserve single-line alt variants cleanly |
| F-25 | P3 | [entity_tags.rs:54](/home/alexis/Development/folio/crates/folio-core/src/markdown/entity_tags.rs:54), [mod.rs:867](/home/alexis/Development/folio/crates/folio-core/src/markdown/mod.rs:867), [metadata.rs:922](/home/alexis/Development/folio/crates/folio-core/src/document/metadata.rs:922), [table_export.rs:86](/home/alexis/Development/folio/crates/folio-core/src/table_export.rs:86), [fadein.rs:208](/home/alexis/Development/folio/crates/folio-core/src/script_io/fadein.rs:208) | Trigger backtick parity breaks on `` \` `` or multi-tick spans, `markdown/mod.rs` table split ignores `\|`, YAML entity aliases at equal indent drop, XLSX keeps `U+FFFE`/`U+FFFF` and converts 16+ digit IDs to float, and `.fadein` omits inflated-size and encryption checks | Reuse real code-span scanner for triggers, call `split_escaped_pipe_row`, support equal-indent YAML lists, filter `U+FFFE`/`U+FFFF` and cap Excel numeric length at 15 digits, and validate ZIP flags and inflated length |

---

## Detailed technical analysis

### F-01 (P0): Release-build panic in `BlockAnnotations::check_invariants()` from incomplete comment-author normalization

Location: [flags.rs:263-267](/home/alexis/Development/folio/crates/folio-core/src/document/flags.rs:263), [flags.rs:553-561](/home/alexis/Development/folio/crates/folio-core/src/document/flags.rs:553), [mod.rs:751](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:751)

```rust
pub fn normalize_comment_author(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_start_matches('@').trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}
```

where

- `raw` = the untrusted author string entered by the user or parsed from Markdown.
- `collapsed` = `raw` with every internal whitespace run collapsed to a single ASCII space.
- `trimmed` = `collapsed` after one pass of stripping leading `'@'` characters followed by trimming outer whitespace.

```rust
pub fn check_invariants(&self) {
    ...
    if let Some(ref author) = c.author {
        assert!(
            !author.is_empty()
                && author.trim() == author
                && !author.contains('\n')
                && !author.starts_with('@'),
            "BlockComment {i} author ({author:?}) must be normalized"
        );
    }
}
```

where

- `self` = the block's `BlockAnnotations` struct verified unconditionally by `assert!` inside `DocumentBuffer::mutate_block_annotations_by_id` at [mod.rs:751](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:751).
- `author` = the stored author label on comment `i`.

Failing sequence:

1. Call `ann.update_comment(0, Some("@ @alice"), "note")` inside `DocumentBuffer::mutate_block_annotations`, or construct `BlockComment::with_author(BlockFlags::CRITIQUE, Some("@ @ @alice"), "note")` and pass it to `DocumentBuffer::push_block_comment` or `DocumentBuffer::replace_block_comment`.
2. The first call to `normalize_comment_author("@ @ @alice")` yields `Some("@ @alice")`. The second call inside `push_comment` or `update_comment` strips the leading `@` and space, returning `Some("@alice")`.
3. `DocumentBuffer::mutate_block_annotations_by_id` runs `after.check_invariants()` in release builds as well as debug builds. The assertion `!author.starts_with('@')` fails and crashes Folio.
4. Opening a Markdown file with `<!-- folio:comment critique @@ @alice: fix -->` produces an unnormalized author that panics on the next annotation edit to that block.

Minimal fix design:

Strip leading `'@'` and whitespace in a loop until the slice stabilizes (`trimmed = trimmed.trim_start_matches(|c: char| c == '@' || c.is_whitespace()).trim_end()`). Also keep `check_invariants()` checks behind `debug_assert!` on hot mutation paths or guarantee `normalize_comment_author` is strictly idempotent.

---

### F-02 (P0): Out-of-bounds reverse-slice panic when selecting a single `*` in `inline_format.rs`

Location: [inline_format.rs:123-146](/home/alexis/Development/folio/crates/folio-core/src/document/inline_format.rs:123), [inline_format.rs:261-272](/home/alexis/Development/folio/crates/folio-core/src/document/inline_format.rs:261), [inline_format.rs:358-374](/home/alexis/Development/folio/crates/folio-core/src/document/inline_format.rs:358)

```rust
let bytes = slice.as_bytes();
let ls = bytes.iter().take_while(|&&b| b == b'*').count();
let rs = bytes.iter().rev().take_while(|&&b| b == b'*').count();
let stars = ls.min(rs);
if stars >= 2 && len > 4 {
    return Some((
        WrapperLayer::Format {
            kind: InlineFormatKind::Bold,
            open: range.start..(range.start + 2),
            close: (range.end - 2)..range.end,
        },
        (range.start + 2)..(range.end - 2),
    ));
}
if stars == 1 {
    return Some((
        WrapperLayer::Format {
            kind: InlineFormatKind::Italic,
            open: range.start..(range.start + 1),
            close: (range.end - 1)..range.end,
        },
        (range.start + 1)..(range.end - 1),
    ));
}
```

where

- `slice` = the UTF-8 substring `text[range.clone()]` currently selected by the user.
- `len` = the byte length of `slice`.
- `ls` = the number of leading `'*'` bytes in `slice`.
- `rs` = the number of trailing `'*'` bytes in `slice`.
- `stars` = the minimum of `ls` and `rs`.
- `open`, `close` = the byte ranges of the opening and closing delimiters stripped from `range`.

Failing sequence:

1. Create a prose block containing `"a * b"` (or `"*"`).
2. Select the single asterisk (`range = 2..3`, so `slice = "*"`, `len = 1`).
3. `ls == 1`, `rs == 1`, `stars == 1`. Because the `if stars == 1` branch does not check `len > 2`, `try_peel_inward` returns `open = 2..3`, `close = 2..3`, and `next_inner = 3..2` (an inverted range where `start > end`).
4. Clicking Italic invokes `rebuild_without_delimiters`, which evaluates `&text[open.end..close.start]` (`&text[3..2]`) and panics with `slice index starts at 3 but ends at 2`. Clicking Bold, Underline, Strikethrough, or Link evaluates `&text[inner.clone()]` (`&text[3..2]`) and also panics.

Minimal fix design:

Change line 137 from `if stars == 1 {` to `if stars == 1 && len > 2 {`. Add a defensive check `inner.start <= inner.end` in `peel_selection`.

---

### F-03 (P0): `DocumentBuffer` invariant violation and Markdown corruption when editing a `Latex` block produces a bare `$$` line

Location: [edits.rs:219-235](/home/alexis/Development/folio/crates/folio-core/src/document/edits.rs:219), [undo.rs:254-269](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:254)

```rust
fn replace_single_block_range(
    &mut self,
    start: DocPos,
    end_offset: usize,
    replacement: &str,
    cursor_before: DocPos,
) -> EditOutcome {
    if replacement.contains('$')
        && let BlockData::Latex { tex } = &self.block(start.block).data
    {
        let mut candidate = tex.as_cow().into_owned();
        candidate.replace_range(start.offset..end_offset, replacement);
        if super::md_escape::latex_has_bare_fence_line(&candidate) {
            ...
        }
    }
    let removed = self.apply_edit_text(start.block, start.offset..end_offset, replacement);
    ...
}
```

where

- `start` = the clamped starting `(block, byte_offset)` of the single-block edit.
- `end_offset` = the clamped ending byte offset inside `start.block`.
- `replacement` = the normalized UTF-8 string replacing `start.offset..end_offset`.
- `tex` = the current `BlockText` stored in `BlockData::Latex`.
- `latex_has_bare_fence_line` = predicate returning `true` when any line trims to `"$$"`.

Failing sequence:

1. Create a `BlockData::Latex` block containing `"x\n$a$\ny"` (valid because no line trims to `"$$"`).
2. Delete `"a"` (offset `3..4`, `replacement = ""`) via Backspace, Delete, `replace_range`, or Find & Replace (`apply_text_replacements`).
3. Because `replacement.contains('$')` is `false` (and `apply_text_replacements_and_upsert_metadata` at [undo.rs:259](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:259) never checks `latex_has_bare_fence_line` at all), `apply_edit_text` runs directly and stores `"x\n$$\ny"`.
4. `DocumentBuffer::check_invariants()` panics with `Latex block contains bare $$ delimiter line`.
5. Saving to `.md` writes an unescaped `$$` line inside `$$\n...\n$$`, closing the math block early and swallowing all following paragraphs into a bogus math block on reload.

Minimal fix design:

In `replace_single_block_range`, check `BlockData::Latex` whenever the edit touches a line containing `'$'` (not only when `replacement.contains('$')`). Apply the same post-edit bare-fence canonicalization for `BlockData::Latex` inside `apply_text_replacements_and_upsert_metadata` (or fall back to `ReplaceBlockData` when a replacement creates a bare `$$` line).

---

### F-04 (P0): Quadratic `O(N^2)` parsing hangs in inline Markdown, FDX export, and Fountain import/export

Location: [inlines.rs:113-137](/home/alexis/Development/folio/crates/folio-core/src/markdown/inlines.rs:113), [inlines.rs:274-317](/home/alexis/Development/folio/crates/folio-core/src/markdown/inlines.rs:274), [inlines.rs:385-400](/home/alexis/Development/folio/crates/folio-core/src/markdown/inlines.rs:385), [fdx.rs:680-711](/home/alexis/Development/folio/crates/folio-core/src/script_io/fdx.rs:680), [fountain.rs:565-608](/home/alexis/Development/folio/crates/folio-core/src/script_io/fountain.rs:565), [fountain.rs:810-849](/home/alexis/Development/folio/crates/folio-core/src/script_io/fountain.rs:810)

```rust
fn try_parse_underline_span(text: &str, i: usize) -> Option<InlineSpan> {
    let open = text.get(i..i + 3)?;
    if !open.eq_ignore_ascii_case("<u>") {
        return None;
    }
    let content_start = i + 3;
    let rest = &text[content_start..];
    for j in 0..=rest.len().saturating_sub(4) {
        if rest
            .get(j..j + 4)
            .is_some_and(|s| s.eq_ignore_ascii_case("</u>"))
        {
            ...
        }
    }
    None
}
```

where

- `text` = the entire raw block text passed to `parse_inlines`.
- `i` = the current byte cursor in `parse_inlines`.
- `rest` = the suffix of `text` starting after `<u>`.
- `j` = the byte offset scanned linearly to EOF on every unmatched `<u>`.

```rust
fn try_consume_standalone_note(
    lines: &[&str],
    start: usize,
    blocks: &mut [AnnotatedBlock],
    pending: &mut Vec<BlockComment>,
) -> Option<usize> {
    ...
    let mut collected = String::from(rest);
    let mut j = start + 1;
    while j < lines.len() {
        if let Some(close) = lines[j].find("]]") {
            ...
        }
        collected.push('\n');
        collected.push_str(lines[j]);
        j += 1;
    }
    None
}
```

where

- `lines` = all lines in the Fountain segment.
- `start` = the current line index starting with `"[["`.
- `j` = the scan index advancing to `lines.len()` when no closing `"]]"` exists.
- `collected` = a freshly allocated `String` that copies every remaining line in the file on every unmatched `"[["` line.

Failing inputs:

1. `"<u>".repeat(50_000)` in a single block triggers ~3.75 billion iterations in `parse_inlines`, `fdx.rs`'s `find_ascii_case_insensitive`, and `fountain.rs`'s `find_closing_u_tag`.
2. `"[".repeat(50_000)`, `"![".repeat(50_000)`, `"[@".repeat(50_000)`, or `"<".repeat(50_000)` each trigger >1.25 billion byte scans in `parse_bracket_paren`, `try_parse_bracket_span`, and `try_parse_angle_autolink`.
3. A Fountain file with 10,000 lines of `"[[unclosed note"` executes ~50 million line copies in `try_consume_standalone_note`, consuming seconds of CPU and gigabytes of transient allocations.

Minimal fix design:

Maintain per-delimiter failure flags (for example `no_close_u`, `no_close_bracket`, `no_close_angle`, `no_close_note`) in the scanner loop. Once a forward search from `i` reaches EOF without finding its closer, set the flag so all later openers of that delimiter fail in `O(1)` without rescanning. In `try_consume_standalone_note`, scan for `"]]"` before allocating `collected`.

---

### F-05 (P1): ASCII `count_words_str` disagrees with `count_word_transitions` and `count_words_rope` on vertical tab (`0x0B`)

Location: [text_utils.rs:17-41](/home/alexis/Development/folio/crates/folio-core/src/document/text_utils.rs:17), [block_text.rs:381-428](/home/alexis/Development/folio/crates/folio-core/src/document/block_text.rs:381)

```rust
pub fn count_words_str(s: &str) -> usize {
    if s.is_ascii() {
        let mut words = 0usize;
        let mut in_word = false;
        for &b in s.as_bytes() {
            let ws = b.is_ascii_whitespace();
            if !ws && !in_word {
                words += 1;
            }
            in_word = !ws;
        }
        return words;
    }
    ...
    for ch in s.chars() {
        if ch.is_whitespace() {
```

where

- `s` = a compact UTF-8 block string slice.
- `b.is_ascii_whitespace()` = Rust standard library method returning `true` only for `0x09`, `0x0A`, `0x0C`, `0x0D`, and `0x20` (returning `false` for `0x0B`).
- `ch.is_whitespace()` = Unicode `White_Space` predicate returning `true` for `'\u{000B}'` (also used by `count_words_rope` and `count_word_transitions`).

Failing sequence:

1. Construct a `DocumentBuffer` with a compact ASCII block `"a\x0bb"`. `count_words_str` returns `1`, so `block.word_count = 1` and `tree.total_words() = 1`.
2. Delete `"b"` (bytes `2..3`). `replace_range_incremental` calls `count_word_transitions`, which sees `'\x0b'.is_whitespace() == true`, computes `word_delta = -1`, and updates `block.word_count` to `0`.
3. `block.data.count_words()` on `"a\x0b"` returns `1`, while `block.word_count` is `0`. `DocumentBuffer::check_invariants()` panics with `word_count mismatch at block 0: stored 0, actual 1`.
4. Inserting `"é"` into `"a\x0bb"` or promoting it past `BLOCK_TEXT_ROPE_THRESHOLD` (`2048` bytes) also flips `block.data.count_words()` from `1` to `2` while `word_delta` is `0`.

Minimal fix design:

Change line 22 in [text_utils.rs:22](/home/alexis/Development/folio/crates/folio-core/src/document/text_utils.rs:22) to `let ws = b.is_ascii_whitespace() || b == 0x0B;`, matching [block_text.rs:223](/home/alexis/Development/folio/crates/folio-core/src/document/block_text.rs:223).

---

### F-06 (P1): `reconcile_bibliography` shifts block indices without updating `undo_log`, causing Undo/Redo corruption and duplicate `BlockId`s

Location: [mod.rs:702-739](/home/alexis/Development/folio/crates/folio-core/src/markdown/mod.rs:702), [mod.rs:696-715](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:696), [undo.rs:726-804](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:726)

```rust
pub fn replace_blocks_without_undo(
    &mut self,
    start: usize,
    remove_count: usize,
    inserted: &[BlockData],
) {
    ...
    let _ = self.apply_recorded_splice(start, remove_count, &entries);
}
```

where

- `start` = the block index where derived bibliography blocks are inserted or removed.
- `remove_count` = the number of existing blocks removed without creating an undo record.
- `inserted` = the replacement bibliography blocks.

```rust
BlockUndoOp::SpliceBlocks {
    start,
    removed,
    inserted,
} => {
    let s = (*start).min(self.block_count());
    let dirty = self.apply_recorded_splice(s, inserted.len(), removed);
    (
        BlockUndoOp::SpliceBlocks {
            start: s,
            removed: inserted.clone(),
            inserted: removed.clone(),
        },
        dirty,
    )
}
```

where

- `start` = the historical block index recorded before `reconcile_bibliography` shifted the document.
- `s` = `start` clamped to `self.block_count()`.
- `inserted` = the blocks originally inserted by the user edit (and stored back into the inverse record's `removed` field).

Failing sequence:

1. Start with `[Block 0: Text("See [@a]."), Block 1: Heading2("References"), Block 2: BibliographyEntry("a")]`.
2. User inserts Block 3 (`Text("Postscript")`, `id = 4`). `undo_log` records `SpliceBlocks { start: 3, removed: [], inserted: [id=4] }`.
3. User deletes `"[@a]"` from Block 0. `CitationWorker` runs `reconcile_bibliography` (either via `apply_tree_writeback` or `replace_blocks_without_undo`), removing Blocks 1 and 2. Block `id = 4` shifts from index `3` to index `1`.
4. User presses Undo twice before `CitationWorker` finishes re-inserting Blocks 1 and 2.
5. On the second Undo, `s = 3.min(2) = 2`. `apply_recorded_splice(2, 1, &[])` removes zero blocks (leaving `id = 4` at index 1) and pushes an inverse `SpliceBlocks { start: 2, removed: [id=4], inserted: [] }`.
6. Pressing Redo inserts a second copy of `id = 4` at index 2. `DocumentBuffer` now contains two blocks with `id = 4`, panicking `check_invariants()` with `duplicate block id 4`.
7. Similarly, if user edited Block 3 and Block 4 after a bibliography, removing the 2-block bibliography causes `EditText { block_idx: 3 }` on Undo to mutate Block 5 (or clamp and corrupt the wrong block).

Minimal fix design:

Either rebase block indices inside `undo_log` (or track `block_id` on `EditText`/`ReplaceBlockData`/`MoveBlock` and use `block_index_by_id`) whenever `replace_blocks_without_undo` or fast-path `DerivedBibliography` `apply_tree_writeback` splices blocks strictly before the end of the document, and ensure `SpliceBlocks` undo never records removed blocks that were not actually removed from `self.tree`.

---

### F-07 (P1): `commit_transient_edit` mutates `BlockSumTree` without recording version/delta or undo, desynchronizing workers and breaking Undo

Location: [mod.rs:913-940](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:913), [block.rs:850-949](/home/alexis/Development/folio/crates/folio-core/src/document/block.rs:850), [edits.rs:212-252](/home/alexis/Development/folio/crates/folio-core/src/document/edits.rs:212)

```rust
pub fn commit_transient_edit(&mut self, block_idx: usize) {
    ...
    if needs_commit {
        let next_gen = alloc_block_generation();
        self.tree.update_at(block_idx, |b| {
            b.data.commit_transient_edit();
            b.word_count = b.data.count_words();
            let est = b.data.estimate_height_px();
            b.height_state = HeightState::Estimated(est);
            b.generation = next_gen;
        });
    }
}
```

where

- `block_idx` = index of the `Table`, `Image`, or `Video` block whose `raw_edit` buffer is being committed.
- `next_gen` = a fresh global block generation assigned to the block without incrementing `self.version` or pushing a `BlockDelta` to `self.recent_deltas`.
- `b.data.commit_transient_edit()` = consumes `raw_edit`, parses fields, and runs `self.canonicalize()`, which can change `Image` to `Video` or `Video` to `Text`.

Failing sequences:

1. Worker desync: user edits a `Video` block's `raw_edit` to remove its `src` path, then moves cursor to another block. `commit_transient_edit` turns the block into `BlockData::Text` and bumps `b.generation` without calling `self.record_mutation(block_idx, 1, 1)`. `self.version` stays unchanged, so `composed_delta_since` returns `Some(None)` (zero edits) and `SpellWorker`, `SearchWorker`, `CitationWorker`, and `EntityIndexWorker` permanently miss the new `Text` block even after later edits to other blocks.
2. Undo corruption on `Table`: user inserts `"   x"` into a `Table` cell (`raw_edit` grows by 4 bytes, `EditText` records `byte_start` and `inserted = "   x"`). Moving focus away calls `commit_transient_edit`, which drops `raw_edit` and trims cell padding (`editable_text()` shrinks by 3 bytes). Pressing Undo applies `EditText` at the old byte offset against the shorter table text, deleting pipe delimiters or neighboring cell text.
3. Undo corruption on `Image`/`Video`: editing `![pic](a.png)` to `![pic](a.mp4)` records `EditText` (`"png"` -> `"mp4"`). Leaving the block runs `commit_transient_edit`, which (unlike `replace_editable_range_incremental`) does not reject video paths on `Image`, so `canonicalize_block_data` converts the block into `BlockData::Video` (`<video src="a.mp4" title="pic" controls></video>`). Pressing Undo applies byte offsets from `![pic](a.mp4)` onto the `<video ...>` string, corrupting the markup and never restoring `BlockData::Image`.

Minimal fix design:

1. Call `self.record_mutation(block_idx, 1, 1)` (and emit `BlockContentChange::BlockRemoved { block_id }`) whenever `commit_transient_edit` alters `b.data` or `b.generation`.
2. For structured blocks (`Table`, `Image`, `Video`), record `BlockUndoOp::ReplaceBlockData` (or preserve `raw_edit` inside `ReplaceBlockData` / commit atomically on edit) instead of `BlockUndoOp::EditText` byte diffs that become invalid once `raw_edit` is cleared or canonicalized.

---

### F-08 (P1): `build_bibliography_writeback` skips `BlockData::canonicalize()` on the fast-path `TreeWriteback`

Location: [mod.rs:622-635](/home/alexis/Development/folio/crates/folio-core/src/markdown/mod.rs:622)

```rust
for data in desired {
    let word_count = data.count_words();
    let est = data.estimate_height_px();
    let id = next_id;
    next_id += 1;
    new_nodes.push(Arc::new(Block {
        id,
        data,
        word_count,
        height_state: HeightState::Estimated(est),
        generation: alloc_block_generation(),
        omitted: false,
    }));
}
```

where

- `desired` = `Vec<BlockData>` containing the managed `Heading` and `BibliographyEntry` blocks constructed directly from `heading_title` and `BibliographyEntrySpec`.
- `new_nodes` = `Arc<Block>` nodes spliced into `candidate` and installed by `DocumentBuffer::apply_tree_writeback` when `matches_root_pin` succeeds.

Failing input:

Pass a `BibliographyEntrySpec` whose `formatted_markdown` contains a `\n` (for example from a multiline CSL note or title) or whose `cite_key` contains leading/trailing whitespace or `"-->"`, or a `heading_title` containing `\n`, into `build_bibliography_writeback` followed by `doc.apply_tree_writeback(wb)`. Unlike `apply_recorded_splice` (rebase path, [undo.rs:622](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:622)), the fast path installs non-canonical `BlockData`, panicking `DocumentBuffer::check_invariants()` and emitting malformed `.md` directives.

Minimal fix design:

Make `data` mutable in the loop at [mod.rs:622](/home/alexis/Development/folio/crates/folio-core/src/markdown/mod.rs:622) and call `data.canonicalize();` before `data.count_words()` and `data.estimate_height_px()`.

---

### F-09 (P1): Crash-safety, bare-path `ENOENT`, and infinite retry bugs in `autosave.rs`

Location: [autosave.rs:151-156](/home/alexis/Development/folio/crates/folio-core/src/autosave.rs:151), [autosave.rs:403-452](/home/alexis/Development/folio/crates/folio-core/src/autosave.rs:403), [autosave.rs:470-506](/home/alexis/Development/folio/crates/folio-core/src/autosave.rs:470)

```rust
pub fn atomic_write_bytes(
    target: &Path,
    bytes: &[u8],
    mtime: Option<SystemTime>,
) -> io::Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }
    ...
        fs::rename(&tmp_path, target)?;
        sync_parent_dir(parent)?;
        Ok(())
    })();
```

where

- `target` = destination file path to replace atomically.
- `parent` = `target.parent()`, which is `Some(Path::new(""))` (not `None`) when `target` is a bare relative filename such as `Path::new("draft.md")`.
- `sync_parent_dir(parent)` = calls `fs::File::open(parent)` on Unix, which fails with `ENOENT` on `""`.

```rust
pub fn atomic_write_autosave(
    autosave_md_path: &Path,
    markdown_bytes: &[u8],
    base_sha256: Option<&str>,
    mtime: Option<SystemTime>,
) -> io::Result<()> {
    if let Some(hash) = base_sha256 {
        let meta_path = autosave_meta_path(autosave_md_path);
        let meta_body = format!("base_sha256={hash}\n");
        atomic_write_bytes(&meta_path, meta_body.as_bytes(), mtime)?;
    }
    atomic_write_bytes(autosave_md_path, markdown_bytes, mtime)
}
```

where

- `autosave_md_path` = path to `<stem>.md` in the autosave cache.
- `meta_path` = companion `<stem>.meta` file holding `base_sha256=<hash>`.
- `base_sha256` = SHA-256 hex digest of the target file on disk when editing began.

Four concrete defects:

1. Stale-draft resurrection across the two-file crash window: if an old autosave `.md` already exists on disk (from an earlier session or crash) and a new flush writes the updated `.meta` (`base_sha256=H2`) and crashes before renaming the new `.md`, restart sees `sha256(target) == H2 == base_sha256` and restores the stale `.md` draft over the newer target file. Nothing in `.meta` binds it to the content hash of `.md`.
2. Valid draft discarded on empty or corrupt `.meta`: in `decide_autosave_on_open` ([autosave.rs:478-485](/home/alexis/Development/folio/crates/folio-core/src/autosave.rs:478)), if `.meta` contains `"base_sha256=\n"`, `read_meta_base_sha256` returns `Some("")`. The guard `!base_hash.is_empty()` fails and returns `DiscardStaleAutosave`, discarding a potentially valid recovery draft instead of falling back to mtime.
3. Bare relative path fails after overwriting target: calling `atomic_write_bytes(Path::new("draft.md"), ...)` writes and renames `"draft.md"` successfully, then fails `sync_parent_dir(Path::new(""))` with `ENOENT`, returning `Err` after `target` was already modified. `delete_autosave_if_exists` ([autosave.rs:513](/home/alexis/Development/folio/crates/folio-core/src/autosave.rs:513)) and `delete_document_sidecar_if_exists` ([doc_sidecar.rs:213](/home/alexis/Development/folio/crates/folio-core/src/doc_sidecar.rs:213)) share the same empty-parent bug.
4. Zero-backoff retry storm on write failure: in `AutosaveState::complete_flush` ([autosave.rs:151-156](/home/alexis/Development/folio/crates/folio-core/src/autosave.rs:151)), returning `DirtyPending { oldest_unautosaved_ms, ... }` when `ok == false` keeps the already-expired timestamp, so `is_flush_due(now_ms, true)` remains `true` on every subsequent tick when the disk is full or unwritable. Temp files also inherit the process umask (typically `0o644`) instead of restrictive `0o600` permissions on Unix.

Minimal fix design:

1. Write `autosave_sha256=<sha256(markdown_bytes)>` into `.meta` and write `.md` *before* `.meta` (or verify `sha256(autosave_bytes) == autosave_sha256` in `decide_autosave_on_open`), so a partial crash never pairs a new base hash with an old draft.
2. In `read_meta_base_sha256`, filter out empty or non-64-hex values (`filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))`) so corrupt `.meta` falls back safely.
3. Normalize empty parent paths: `let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));` (and apply `mode(0o600)` on Unix via `OpenOptionsExt`).
4. Add a bounded retry delay (for example setting `next_retry_ms` or advancing `oldest_unautosaved_ms` on failed flushes) so I/O failures do not spin.

---

### F-10 (P1): Sidecar data loss on corrupt/unreadable JSON and `DocumentKey` normalization collisions

Location: [doc_sidecar.rs:36-50](/home/alexis/Development/folio/crates/folio-core/src/doc_sidecar.rs:36), [doc_sidecar.rs:86-115](/home/alexis/Development/folio/crates/folio-core/src/doc_sidecar.rs:86), [doc_sidecar.rs:186-233](/home/alexis/Development/folio/crates/folio-core/src/doc_sidecar.rs:186)

```rust
pub fn normalize_path_for_document_key(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    let lexical = normalize_lexical(path);
    let mut tail = Vec::new();
    let mut cur = lexical.as_path();
    while let Some(parent) = cur.parent() {
        ...
```

where

- `path` = the document filesystem path to normalize before SHA-256 hashing.
- `normalize_lexical` = removes `.` and pops the preceding path segment for `..` without inspecting the filesystem.
- `cur` = the prefix walked upward to find the deepest canonicalizable ancestor.

```rust
pub fn load_document_sidecar(sidecar_dir: &Path, key: &DocumentKey) -> DocumentSidecar {
    let path = sidecar_path(sidecar_dir, key);
    let Ok(bytes) = fs::read(&path) else {
        return DocumentSidecar::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}
...
pub fn migrate_document_sidecar(
    sidecar_dir: &Path,
    from: &DocumentKey,
    to: &DocumentKey,
) -> io::Result<()> {
    if from == to || from.stem() == to.stem() {
        return Ok(());
    }
    let sidecar = load_document_sidecar(sidecar_dir, from);
    if !sidecar.is_empty() {
        save_document_sidecar(sidecar_dir, to, &sidecar)?;
    }
    delete_document_sidecar_if_exists(sidecar_dir, from);
    Ok(())
}
```

where

- `sidecar_dir` = directory storing `<stem>.json` durable sidecar files.
- `from`, `to` = source and destination `DocumentKey`s during Save As or tab detach.
- `load_document_sidecar` = swallows all read and JSON parse errors and returns an empty `DocumentSidecar`.

Four concrete defects:

1. Silent destruction of corrupt or unreadable sidecars: if `from`'s JSON file has a temporary read error, corruption, or an incompatible future schema field, `load_document_sidecar` returns an empty default. Calling `migrate_document_sidecar` skips writing `to` and permanently deletes `from`. Calling `save_document_sidecar` overwrites or deletes the file with zero backup.
2. Stale sidecar left at `to` when `from` is empty: in `migrate_document_sidecar`, if `from` has no sidecar and the user executes Save As overwriting an existing document `to` that had ATProto/Substack links, `to`'s old publication links stay attached to the unrelated document.
3. Symlink plus `..` collision and pre/post-creation mismatch: suppose `/tmp/link` is a symlink to `/var/data/sub` and `/var/data/new.md` does not yet exist. On POSIX, `/tmp/link/../new.md` resolves to `/var/data/new.md`. Because `normalize_path_for_document_key` calls `normalize_lexical` before resolving symlinks, it collapses `link/..` to `/tmp/new.md` before creation, colliding with a distinct `/tmp/new.md` and then switching keys to `/var/data/new.md` once the file is saved. On macOS APFS (case-insensitive), a non-existent `/Users/a/Foo.md` and `/Users/a/foo.md` produce distinct hashes until created on disk.
4. Path traversal in `DocumentKey::untitled`: `DocumentKey::untitled("../escape").sidecar_filename()` produces `"untitled-../escape.json"`, allowing `sidecar_path` to escape `sidecar_dir` if an untrusted slot string reaches `DocumentKey::untitled`.

Minimal fix design:

1. Return `Result<Option<DocumentSidecar>, SidecarLoadError>` (or quarantine unparseable files by renaming to `<stem>.json.corrupt` before returning default) and never delete `from` on read/parse error during migration. Clear `to` explicitly when `from` is genuinely absent.
2. Walk the raw `path` upward to canonicalize the deepest existing ancestor *before* applying `normalize_lexical` to the remaining non-existent tail components (or step component-by-component, canonicalizing existing prefixes before applying `..`).
3. Validate or sanitize `slot` inside `DocumentKey::untitled` (rejecting empty strings, `.`, `/`, and `\`, matching `parse_untitled_slot_with_suffix`).

---

### F-11 (P1): `parse_escaped_image_markdown` greedily swallows multi-image paragraphs and trailing parenthetical text

Location: [md_escape.rs:372-392](/home/alexis/Development/folio/crates/folio-core/src/document/md_escape.rs:372), [markdown_blocks.rs:432-447](/home/alexis/Development/folio/crates/folio-core/src/document/markdown_blocks.rs:432)

```rust
pub(super) fn parse_escaped_image_markdown(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix("![")?;
    let mut chars = rest.char_indices();
    let mut close_bracket = None;
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            let _ = chars.next();
            continue;
        }
        if ch == ']' && rest[idx + 1..].starts_with('(') {
            close_bracket = Some(idx);
            break;
        }
    }
    let close = close_bracket?;
    let alt = unescape_backslash_chars(&rest[..close], &['[', ']']);
    let after = &rest[close + 2..];
    let path = after.strip_suffix(')')?.to_owned();
    Some((alt, path))
}
```

where

- `raw` = a single Markdown line being tested as a standalone `Image` or `Video` block.
- `close` = byte offset of the first unescaped `]` followed by `(`.
- `after` = everything after `](` up to the end of the line.
- `path` = `after` with only the very last `)` stripped, with no check for earlier closing `)` characters.

Failing input:

Load a Markdown paragraph containing `![first](a.png) and ![second](b.png)` or `![logo](logo.png) (copyright 2026)`. `parse_escaped_image_markdown` matches `alt = "first"` and `path = "a.png) and ![second](b.png"`, turning the paragraph into one broken `BlockData::Image` block and silently corrupting both images and prose. If the paragraph is `![logo](logo.png) (see demo.mp4)`, `parse_video_markdown` sees `is_video_path` match `.mp4` and turns the paragraph into a `BlockData::Video` block.

Minimal fix design:

Scan `after` tracking balanced parenthesis nesting depth (`(` increments, `)` decrements, respecting `\` escapes and rejecting unescaped whitespace outside angle-bracket destinations) and require that the opening `(` closes at the exact final byte of `trimmed`.

---

### F-12 (P1): Cross-block `replace_range` starting on `DocumentMetadata` silently drops replacement text

Location: [edits.rs:110-168](/home/alexis/Development/folio/crates/folio-core/src/document/edits.rs:110), [block.rs:1264-1267](/home/alexis/Development/folio/crates/folio-core/src/document/block.rs:1264)

```rust
let start_type = if matches!(start_data, BlockData::Divider) {
    BlockType::Text
} else {
    start_data.block_type()
};
...
} else if !replacement.contains('\n') {
    let mut merged = head_text;
    merged.push_str(replacement);
    let caret_off = merged.len_bytes();
    let merged = BlockText::concat(&merged, &tail_text);
    let first = if matches!(start_data, BlockData::Divider) {
        BlockData::Text { text: merged }
    } else {
        make_block_with_text(start_type, &start_data, merged)
    };
    inserted_entries.push(SpliceEntry::preserve(start_id, first));
    DocPos::new(start.block, caret_off)
}
```

where

- `start_data` = the `BlockData` at `start.block`.
- `start_type` = `BlockType::DocumentMetadata` when the selection begins at block 0 and block 0 is `DocumentMetadata`.
- `merged` = the replacement text concatenated with the tail of `end.block`.
- `make_block_with_text` = ignores its `text` parameter when `target == BlockType::DocumentMetadata` ([block.rs:1264-1267](/home/alexis/Development/folio/crates/folio-core/src/document/block.rs:1264)).

Failing sequence:

1. Create a document with `[Block 0: DocumentMetadata, Block 1: Text("Hello")]`.
2. Select all (`MarkWholeBuffer`, which sets `mark = 0:0`, `cursor = 1:5`) and type `"World"` or paste `"Line 1\nLine 2"`.
3. `replace_range` enters the structural path (`start.block = 0 != end.block = 1`), builds `first = make_block_with_text(BlockType::DocumentMetadata, &start_data, "World")`, deletes Block 1, and discards `"World"` completely (or drops `"Line 1"` on multi-line paste).

Minimal fix design:

When `start.block == 0` is `BlockData::DocumentMetadata` and `end.block > 0`, preserve Block 0 untouched (advancing `start` to `DocPos::new(1, 0)`), or emit Block 0 (`DocumentMetadata`) followed by a `Text` block containing `replacement` + `tail_text`.

---

### F-13 (P1): `BlockType::Video.default_data()` violates invariants and silently converts into `Text("Video")` on insert

Location: [block.rs:381-385](/home/alexis/Development/folio/crates/folio-core/src/document/block.rs:381), [md_escape.rs:504-507](/home/alexis/Development/folio/crates/folio-core/src/document/md_escape.rs:504), [md_escape.rs:609-616](/home/alexis/Development/folio/crates/folio-core/src/document/md_escape.rs:609)

```rust
Self::Video => BlockData::Video {
    caption: "Video".to_owned(),
    path: String::new(),
    raw_edit: None,
},
```

where

- `BlockType::Video.default_data()` = default payload created by the `+` inserter menu ([block.rs:190](/home/alexis/Development/folio/crates/folio-core/src/document/block.rs:190)).
- `path` = empty string `""`.

```rust
BlockData::Video { caption, path, .. } => {
    ...
    if path.trim().is_empty() {
        let text = BlockText::from(std::mem::take(caption));
        *data = BlockData::Text { text };
    }
}
```

where

- `canonicalize_block_data` = called unconditionally inside `splice_blocks_with_undo` ([undo.rs:498](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:498)) and `apply_replace_block_data` ([undo.rs:527](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:527)).

Failing sequence:

1. Call `doc.insert_block(0, BlockType::Video.default_data(), DocPos::ZERO)` or `doc.set_video_block(0, String::new(), "Clip".into(), DocPos::ZERO)`.
2. `canonicalize_block_data` sees `path.trim().is_empty()` and silently converts the block into `BlockData::Text { text: "Video" }` (or `"Clip"`).
3. Calling `BlockType::Video.default_data().check_invariants()` directly panics with `Video block must hold a non-empty source path`.

Minimal fix design:

Match `BlockData::Image` semantics: allow an empty placeholder `path` on `BlockData::Video` while editing (serializing empty-path `<video src="" ...>` or keeping `parse_html_video_tag` accepting `src=""` when `title` or `controls` is present), or require a non-empty path at construction time and remove `BlockType::Video` from unparameterized `default_data()`.

---

### F-14 (P1): Non-deterministic entity aggregation and prose/URL/citation corruption in `entity_index/`

Location: [mod.rs:509-525](/home/alexis/Development/folio/crates/folio-core/src/entity_index/mod.rs:509), [matcher.rs:167-248](/home/alexis/Development/folio/crates/folio-core/src/entity_index/matcher.rs:167), [rename.rs:199-231](/home/alexis/Development/folio/crates/folio-core/src/entity_index/rename.rs:199)

```rust
let mut characters: Vec<CharacterStats> = Vec::with_capacity(char_map.len());
for acc in char_map.into_values() {
    if let Some(idx) = acc.entity_idx {
        reg.entities[idx].script_character = Some(acc.stats.clone());
    }
    characters.push(acc.stats);
}
```

where

- `char_map` = `HashMap<String, CharacterAcc>` keyed by cue string (separate keys for `"ALICE"` and alias `"ALI"`), iterating in randomized hash order.
- `acc.entity_idx` = the shared index in `reg.entities` when both cues resolve to the same explicit `EntityEntry` via aliases.
- `reg.entities[idx].script_character` = overwritten by whichever `HashMap` entry is visited last, discarding the other cue's `line_count`, `word_count`, `scene_count`, and `character_block_indices`.

Additional defects in the same pipeline:

1. The same `HashMap` overwrite occurs in `loc_map` at [mod.rs:519-524](/home/alexis/Development/folio/crates/folio-core/src/entity_index/mod.rs:519) when two scene locations alias one `Location` entity.
2. Prose matching and rename corrupt Markdown syntax because `EntityDictionary::eval_block` ([matcher.rs:205-231](/home/alexis/Development/folio/crates/folio-core/src/entity_index/matcher.rs:205)) only skips `[[...]]` ranges. It matches plain-prose entities inside inline code spans `` `alice` ``, inline math `$alice$`, link destinations `[bio](https://alice.com/page)`, and Pandoc citations `[@alice]`. Enabling prose rename in `plan_entity_rename` silently rewrites those URLs, citation keys, and code identifiers.
3. `plan_entity_rename` lacks `new_name` validation and overlap filtering. Replacing `tag.target_range` inside `[[Alice]]` with a `new_name` containing `|`, `[`, `]`, or `\n` corrupts every entity tag in the document. Line 230 (`replacements.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1)`) only removes exact duplicate ranges and fails to guard against partial overlaps on the same block.
4. `pattern_variants` ([matcher.rs:234-248](/home/alexis/Development/folio/crates/folio-core/src/entity_index/matcher.rs:234)) inserts only `term`, `term.to_lowercase()`, and `term.to_uppercase()`. For an uppercase screenplay character `"ÉLODIE"`, prose `"Élodie"` is neither all-uppercase nor all-lowercase and never matches.

Minimal fix design:

1. Merge `CharacterStats` and `LocationStats` into `reg.entities[idx]` by summing counts, taking min/max block indices, and deduplicating sorted block indices (or key `char_map`/`loc_map` by `entity_idx`).
2. In `EntityDictionary::eval_block`, also pass inline code, inline math, link destination, image, and citation byte ranges from `parse_inlines` into `skip_ranges`.
3. Reject `new_name` containing `[`, `]`, `|`, `\n`, or `\r` when updating `[[...]]` tags (or sanitize) and filter out overlapping ranges after descending sort.
4. Add a title-cased variant (capitalizing each word's first scalar) in `pattern_variants` or perform Unicode case-folded matching when non-ASCII patterns exist.

---

### F-15 (P1): `parse_entity_tags` and `strip_entity_tags_to_display` disagree with `parse_inlines` inside inline math, links, and citations

Location: [entity_tags.rs:125-165](/home/alexis/Development/folio/crates/folio-core/src/markdown/entity_tags.rs:125), [inlines.rs:30-60](/home/alexis/Development/folio/crates/folio-core/src/markdown/inlines.rs:30)

```rust
while i < len {
    match bytes[i] {
        b'\\' => { ... }
        b'`' => { ... }
        b'[' if bytes.get(i + 1) == Some(&b'[') => {
            if let Some(tag) = try_parse_entity_tag_at(raw, i) {
                i = tag.raw_range.end;
                out.push(tag);
            } else {
                i += 1;
            }
        }
        _ => { ... }
    }
}
```

where

- `parse_entity_tags` = standalone scanner for `[[Target]]` and `[[Target|Display]]` tags used by `EntityIndexWorker`, `plan_entity_rename`, and `strip_entity_tags_to_display`.
- Missing branches = `$...$` inline math, `![alt](url)` images, `[label](url)` links, and `[@key]` citations, all of which `parse_inlines` consumes atomically.

Failing input:

A prose block containing LaTeX math `"$[[Alice]]$"` (a valid double-bracket notation in LaTeX/category theory). `parse_inlines` produces `InlineKind::InlineMath { tex: "[[Alice]]" }` and zero `EntityTag` spans, whereas `parse_entity_tags` extracts an `EntityTagRange` inside the math expression. `EntityIndexWorker` indexes `"Alice"`, `plan_entity_rename` mutates the math formula, and `strip_entity_tags_to_display` strips the brackets during Fountain and FDX export.

Minimal fix design:

Share inline-span skipping with `parse_inlines` (or extract entity tags directly from `parse_inlines` when `$`, `!`, or `[` precedes `[[`), so live-preview projection, entity indexing, rename, and export always observe the exact same tag set.

---

### F-16 (P1): Final Draft (`.fdx`) style round-trip loss, unguarded `_` corruption, and illegal XML control characters

Location: [fdx.rs:520-555](/home/alexis/Development/folio/crates/folio-core/src/script_io/fdx.rs:520), [fdx.rs:662-695](/home/alexis/Development/folio/crates/folio-core/src/script_io/fdx.rs:662), [xml.rs:65-76](/home/alexis/Development/folio/crates/folio-core/src/script_io/xml.rs:65)

```rust
if rest.as_bytes().get(..3).is_some_and(|b| b.eq_ignore_ascii_case(b"<u>"))
    && let Some(end) = find_ascii_case_insensitive(&rest[3..], "</u>")
    && end > 0
    && find_ascii_case_insensitive(&rest[3..3 + end], "<u>").is_none()
{
    return Some((
        i + 3 + end + 4,
        StyledTextRun {
            text: rest[3..3 + end].to_owned(),
            bold: false,
            italic: false,
            underline: true,
        },
    ));
}
```

where

- `rest` = the remaining block text starting at `<u>`.
- `StyledTextRun` = exported FDX `<Text Style="Underline">` run whose inner `**...**` or `*...*` markers are emitted literally instead of parsed into `Bold+Underline` or `Italic+Underline`.

Four concrete defects:

1. Combined underline styles break on FDX round-trip: `import_fdx` converts `<Text Style="Bold+Underline">Hi</Text>` to `<u>**Hi**</u>`, `<Text Style="Italic+Underline">Hi</Text>` to `<u>*Hi*</u>`, and `<Text Style="Bold+Italic+Underline">Hi</Text>` to `<u>***Hi***</u>`. `export_fdx` does not recurse into `<u>...</u>`, exporting `<Text Style="Underline">**Hi**</Text>` with literal asterisks and losing Bold/Italic.
2. Snake-case text is corrupted on FDX export: lines 662-679 match `_..._` without word-boundary checks, so `ACTION_SCENE_ONE` exports as `ACTION` plus `<Text Style="Underline">SCENE</Text>` plus `ONE`, stripping the underscores. It also maps Markdown italic `_word_` to FDX `Underline`.
3. Whitespace-padded styled runs break Markdown on FDX import: unlike `fadein.rs:736-765`, `fdx.rs:520-555` places leading and trailing spaces inside `*...*` and `**...**` (for example `<Text Style="Italic">hello </Text>` becomes `*hello *`), which fails `parse_inlines` and displays raw asterisks.
4. Illegal XML 1.0 characters are emitted: `write_xml_escaped` ([xml.rs:65-76](/home/alexis/Development/folio/crates/folio-core/src/script_io/xml.rs:65)) does not filter control bytes (`0x00..0x08`, `0x0B`, `0x0C`, `0x0E..0x1F`) or `U+FFFE`/`U+FFFF`, producing malformed XML rejected by Final Draft.

Minimal fix design:

1. Recursively parse nested `***`, `**`, `*`, and `<u>` spans with a style-flags stack in `parse_inline_style_runs` and require word boundaries around `_` (or treat `_` as Italic matching `inlines.rs`).
2. Extract shared `append_markdown_styled_run` (trimming outer whitespace outside delimiters as in `fadein.rs:736-765`) for both `fdx.rs` and `fadein.rs`.
3. Strip illegal XML 1.0 scalar values in `write_xml_escaped`.

---

### F-17 (P2): Unicode case-folding byte-offset mismatch in Emacs `ISearch` (`find_in_slice`)

Location: [mod.rs:1136-1145](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:1136)

```rust
let lower = sub.to_lowercase();
let rel = if reverse {
    lower.rfind(needle_lower)
} else {
    lower.find(needle_lower)
}?;
let s = floor_char_boundary(text, range.start + rel);
let e = floor_char_boundary(text, (s + needle_lower.len()).min(text.len()));
Some(s..e)
```

where

- `sub` = `&text[range.clone()]`, the original UTF-8 slice.
- `lower` = `sub.to_lowercase()`, whose byte offsets diverge from `sub` whenever any scalar expands or shrinks on lowercasing.
- `rel` = byte index inside `lower`, mistakenly added directly to `range.start` in `text`.

Failing input:

In a block containing `"İstanbul hello"`, run incremental search (`C-s`) for `"hello"`. `'İ'` (2 bytes) lowercases to `"i\u{0307}"` (3 bytes), shifting `rel` by +1 byte. `find_in_slice` returns bytes `10..15` (`"ello"`) instead of `9..14` (`"hello"`). Similarly, `"ẞ hello"` (`'ẞ'` 3 bytes -> `'ß'` 2 bytes) shifts `rel` backward by 1 byte, matching `" hell"`.

Minimal fix design:

Build `lower` alongside a `Vec<usize>` mapping each byte offset in `lower` back to its originating byte offset in `sub` (one entry per `char` boundary), then map both `rel` and `rel + needle_lower.len()` back into `text`.

---

### F-18 (P2): Emacs kill-line no-op pollution, selection-eating smart dash, `O(B log B)` word motion, and `Shift+PageUp/Down`

Location: [mod.rs:298-329](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:298), [mod.rs:687-709](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:687), [mod.rs:949-1054](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:949), [keymap.rs:475-486](/home/alexis/Development/folio/crates/folio-core/src/emacs/keymap.rs:475)

```rust
if self.cursor.block + 1 < doc.block_count()
    || self.cursor.offset < doc.block_text_len(self.cursor.block)
{
    // At end of line/block, kill the newline / join next block (Emacs C-k).
    self.kill_ring.push("\n".to_owned(), prev_was_kill, false);
    let out = doc.smart_delete_forward(self.cursor, None);
    self.cursor = out.new_cursor;
    self.clear_selection();
    return CommandEffect::CopiedToClipboard(
        self.kill_ring.current().unwrap_or("\n").to_owned(),
    );
}
```

where

- `self.cursor` = current caret at the end of a line/block.
- `doc.smart_delete_forward` = returns a no-op outcome (`out.version == prev_version`) when the next block is `Code`, `Latex`, `Table`, `Image`, or `Video`.

Four concrete defects:

1. No-op `C-k` overwrites the kill ring and clipboard: pressing `C-k` at the end of a `Text` block immediately before a `Code`/`Table`/`Image` block leaves the document unchanged yet pushes `"\n"` into `kill_ring` and copies `"\n"` to the clipboard.
2. Smart dash eats unselected text before a selection: in `insert_typed_text` ([mod.rs:298-318](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:298)), selecting `"world"` in `"foo-world"` and typing `"-"` computes `replace_back_bytes = 1` from `"foo-"` and deletes the unselected hyphen, turning `"foo-world"` into `"foo–"`.
3. Word stepping runs in `O(B log B)` and disagrees on `_`: `step_word_forward` and `step_word_backward` ([mod.rs:1014-1054](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:1014)) iterate through all remaining blocks on long runs of blank or divider blocks (violating the `O(viewport)` UI-thread rule), and use `char::is_alphanumeric()` while `word_range_at` ([mod.rs:959](/home/alexis/Development/folio/crates/folio-core/src/emacs/mod.rs:959)) uses `c.is_alphanumeric() || c == '_'`.
4. `Shift+PageUp` and `Shift+PageDown` clear selection: [keymap.rs:475-486](/home/alexis/Development/folio/crates/folio-core/src/emacs/keymap.rs:475) omits `PageUp` and `PageDown` from the `if stroke.mods.shift()` match, so they fall through to unshifted `PageUp`/`PageDown` and drop the selection.

Minimal fix design:

1. Check `prev_version = doc.version()` before `smart_delete_forward`, and push `"\n"` or return `CopiedToClipboard` only when `out.version != prev_version`.
2. In `insert_typed_text`, skip `compute_smart_typography` (or disable `replace_back_bytes > 0`) when `range.start != range.end`.
3. Bound cross-block word stepping (or stop after skipping empty/non-word blocks beyond a bounded window) and unify the word-character predicate with `word_range_at`.
4. Add `SelectPageUp` and `SelectPageDown` commands in `keymap.rs` and `EditorSession`.

---

### F-19 (P2): `rank_unicode_entries` hijacks common English words spelled with hex letters and ignores category filter

Location: [unicode_picker.rs:78-125](/home/alexis/Development/folio/crates/folio-core/src/unicode_picker.rs:78)

```rust
let hex = if let Some(rest) = trimmed
    .strip_prefix("U+")
    .or_else(|| trimmed.strip_prefix("u+"))
    .or_else(|| trimmed.strip_prefix("0x"))
    .or_else(|| trimmed.strip_prefix("0X"))
{
    rest
} else if (4..=6).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
    trimmed
} else {
    return None;
};
...
if let Some(ch) = parse_hex_codepoint(trimmed) {
    ...
    out.push(UnicodeMatch {
        ...
        score: u32::MAX,
    });
}
```

where

- `trimmed` = user query typed into the Unicode & Emoji picker.
- `category` = active category tab filter (such as `Some(UnicodeCategory::Emoji)`), ignored by lines 112-125.

Failing inputs:

1. Typing `"face"` in the Emoji tab searches for smiley faces, but `parse_hex_codepoint("face")` parses `0xFACE` (`U+FACE`, CJK Compatibility Ideograph `龜`, category `Symbols`) and places it at index 0 with `score = u32::MAX`.
2. Typing `"cafe"` (an explicit keyword of `Hot Beverage` at [unicode_catalog.rs:200](/home/alexis/Development/folio/crates/folio-core/src/unicode_catalog.rs:200)) or `"dead"` (explicit keyword of `Skull` at [unicode_catalog.rs:119](/home/alexis/Development/folio/crates/folio-core/src/unicode_catalog.rs:119)) pins `U+CAFE` (`쫾`) or `U+DEAD` (`뺭`) above the actual emoji matches.

Minimal fix design:

Require either an explicit prefix (`U+`, `u+`, `0x`, `0X`) or at least one ASCII digit (`0..=9`) for bare 4..=6-character hex queries, and suppress synthesized hex results whose category mismatches an active `category` filter (unless the user typed an explicit `U+`/`0x` prefix).

---

### F-20 (P2): Fountain title-page parser drops `source`/`copyright`/`notes` and aborts on any unrecognized key

Location: [fountain.rs:9-22](/home/alexis/Development/folio/crates/folio-core/src/script_io/fountain.rs:9), [fountain.rs:610-697](/home/alexis/Development/folio/crates/folio-core/src/script_io/fountain.rs:610)

```rust
if let Some((key, value)) = split_title_kv(raw_line) {
    set_title_field(&mut meta, &key, value.trim());
    current_key = Some(key);
} else if (raw_line.starts_with("   ") || raw_line.starts_with('\t'))
    && let Some(ref key) = current_key
{
    append_title_field(&mut meta, key, raw_line.trim());
} else {
    return (None, input);
}
```

where

- `split_title_kv` = returns `None` for any key not in the 12-item `TITLE_PAGE_KEYS` allowlist.
- `set_title_field` / `append_title_field` = silently ignore `"source"`, `"copyright"`, and `"notes"` even though `TITLE_PAGE_KEYS` accepts them.

Failing input:

Import a standard Fountain file starting with:

```text
Title: Pilot
Author: Jane Doe
Episode: 101

INT. OFFICE - DAY
```

Because `"episode"` is not in `TITLE_PAGE_KEYS`, `parse_title_page` returns `(None, input)` and turns `Title: Pilot`, `Author: Jane Doe`, and `Episode: 101` into `Action` blocks in the screenplay body. Importing a title page with `Notes: Draft remarks` or `Copyright: 2026` drops those fields completely.

Minimal fix design:

Accept any valid Fountain title-page key (`[A-Za-z0-9 _-]+:`) in `split_title_kv` (requiring at least one known key or blank-line termination), map `"notes"` to `meta.abstract_text` (matching `fadein.rs:857`), and preserve unrecognized keys (`source`, `copyright`, `episode`, etc.) in `meta.extra_yaml`.

---

### F-21 (P2): Smart typography corrupts GFM `Table` separators while skipping `Callout` blocks

Location: [smart_typography.rs:74-85](/home/alexis/Development/folio/crates/folio-core/src/document/smart_typography.rs:74)

```rust
fn block_supports_smart_typography(data: &BlockData) -> bool {
    matches!(
        data,
        BlockData::Text { .. }
            | BlockData::Heading { .. }
            | BlockData::Quote { .. }
            | BlockData::BulletItem { .. }
            | BlockData::NumberedItem { .. }
            | BlockData::Table { .. }
            | BlockData::Script { .. }
    )
}
```

where

- `data` = the active block receiving a typed `'`, `"`, or `-`.

Failing sequence:

1. Edit a `BlockData::Table` block in raw mode and type `| --- | --- |`. Typing the second `-` converts `--` into `–` (en-dash) and the third `-` converts it into `—` (em-dash), breaking `is_gfm_separator_row`.
2. Edit a `BlockData::Callout` block (which is prose supporting inline Markdown) and type `"hello" -- world`. Quotes and dashes stay straight ASCII because `Callout` is missing from the match.

Minimal fix design:

Replace `BlockData::Table { .. }` with `BlockData::Callout { .. }` in `block_supports_smart_typography`.

---

### F-22 (P2): Inline link peeling across two links, `)` in link URLs, and truncated UTF-8 file sniffing

Location: [inline_format.rs:147-165](/home/alexis/Development/folio/crates/folio-core/src/document/inline_format.rs:147), [inline_format.rs:386](/home/alexis/Development/folio/crates/folio-core/src/document/inline_format.rs:386), [link_target.rs:91-109](/home/alexis/Development/folio/crates/folio-core/src/markdown/link_target.rs:91)

```rust
if slice.starts_with('[')
    && slice.ends_with(')')
    && let Some(mid) = slice.rfind("](")
    && mid > 1
{
    let label_end = range.start + mid;
    let url_start = label_end + 2;
    let url_end = range.end - 1;
    if !text[url_start..url_end].contains([')', '\n']) {
```

where

- `slice` = selected Markdown text such as `"[a](https://a.test) and [b](https://b.test)"`.
- `mid` = index of the last `](` inside `slice`, ignoring that `slice[1..mid]` already closed a prior link with `](...)`.

```rust
sample_bytes.is_some_and(|bytes| !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok())
```

where

- `sample_bytes` = a fixed-length byte prefix read from an extensionless or unknown-extension local file to test whether Folio should open it as text.

Failing inputs:

1. Selecting `"[a](https://a.test) and [b](https://b.test)"` and removing the link via `apply_inline_link(..., "")` produces broken Markdown `"a](https://a.test) and [b"`.
2. Applying `https://en.wikipedia.org/wiki/Rust_(programming_language)` via `apply_inline_link` emits unescaped `)` inside `[label](...)`, which `parse_bracket_paren` truncates at the first `)`.
3. Reading a 4096-byte prefix of a valid UTF-8 file where a 3-byte character starts at byte 4094 makes `std::str::from_utf8(bytes)` return `Err` with `error_len() == None`, falsely rejecting the file as binary.

Minimal fix design:

1. In `try_peel_inward`, verify `&slice[1..mid]` contains no unescaped `]` (or balanced brackets without `](`).
2. In `apply_inline_link`, percent-encode `(` / `)` (or wrap destinations containing parentheses/spaces in `<...>`) and support balanced parens in `parse_bracket_paren`.
3. In `should_open_local_path_in_folio`, accept `Err(e) if e.error_len().is_none()` (valid UTF-8 prefix truncated mid-scalar at EOF of the sample).

---

### F-23 (P2): Unfloored byte ranges in edit tracking, `EntityIndexWorker` fast-path notification gap, and `thread::scope` in `from_markdown`

Location: [mod.rs:1178-1216](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:1178), [undo.rs:245-269](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:245), [mod.rs:1048-1071](/home/alexis/Development/folio/crates/folio-core/src/entity_index/mod.rs:1048), [markdown_blocks.rs:119](/home/alexis/Development/folio/crates/folio-core/src/document/markdown_blocks.rs:119), [mod.rs:625](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:625)

```rust
let edit_start = byte_range.start;
let edit_end = byte_range.end;
...
self.pending_content_changes
    .push(BlockContentChange::TextEdit {
        block_id,
        byte_start: edit_start,
        byte_end: edit_end,
        inserted_len,
    });
```

where

- `byte_range` = caller-supplied range that `replace_editable_range_incremental` clamps and floors to UTF-8 char boundaries internally, without returning the actual floored bounds.
- `edit_start`, `edit_end` = unclamped/unfloored bounds recorded in `pending_content_changes` (and similarly in `TextEditUndo` inside `apply_text_replacements_and_upsert_metadata` at [undo.rs:265](/home/alexis/Development/folio/crates/folio-core/src/document/undo.rs:265)).

Three related gaps:

1. Passing a non-char-boundary `range` into `apply_text_replacements` records the unfloored `range.start` in `TextEditUndo` and `pending_content_changes` while editing the floored range, causing Undo and `SearchIgnoreStore` span shifts to drift. `apply_text_replacements` also permits `0..0` edits on `DocumentMetadata` blocks.
2. `EntityIndexWorker::on_document_event` ([mod.rs:1054-1066](/home/alexis/Development/folio/crates/folio-core/src/entity_index/mod.rs:1054)) stores an empty `EntityIndexSnapshot` with the new `doc_id` on the caller thread without incrementing `self.cache.revision` or calling `on_published`, so push-driven UI subscribers can miss active-document transitions to plain prose documents.
3. `parse_markdown_to_annotated_blocks` ([markdown_blocks.rs:119](/home/alexis/Development/folio/crates/folio-core/src/document/markdown_blocks.rs:119)) and `DocumentBuffer::from_markdown` ([mod.rs:625](/home/alexis/Development/folio/crates/folio-core/src/document/mod.rs:625)) spawn fresh OS threads via `std::thread::scope` rather than running on `BlockEvalPool::global()` as required by `AGENTS.md` Rule 4.

Minimal fix design:

Clamp and floor `byte_range` before calling `replace_editable_range_incremental`, skip `DocumentMetadata` in `apply_text_replacements_and_upsert_metadata`, fire `notify_published` (via `store_snapshot`) on `doc_id` change in `EntityIndexWorker`, and dispatch large-file Markdown chunk parsing through `BlockEvalPool::global()`.

---

### F-24 (P3): `BlockText::len_lines()` representation divergence and `cycle_alt` newline loss

Location: [block_text.rs:195-200](/home/alexis/Development/folio/crates/folio-core/src/document/block_text.rs:195), [script_edits.rs:448-483](/home/alexis/Development/folio/crates/folio-core/src/document/script_edits.rs:448)

```rust
pub fn len_lines(&self) -> usize {
    match &self.repr {
        BlockTextRepr::Compact(s) => 1 + s.bytes().filter(|&b| b == b'\n').count(),
        BlockTextRepr::Rope(r) => r.len_lines(),
    }
}
```

where

- `Compact(s)` = counts only ASCII `b'\n'`.
- `Rope(r)` = `ropey::Rope::len_lines()`, which also counts `\r`, `\x0B`, `\x0C`, `\u{0085}`, `\u{2028}`, and `\u{2029}` under `ropey`'s default Unicode line-break mode.

1. Promoting a block containing `\u{2028}` or `\x0C` from `Compact` to `Rope` changes `len_lines()` and `estimate_height_px()` abruptly.
2. In `DocumentBuffer::cycle_alt` ([script_edits.rs:472-482](/home/alexis/Development/folio/crates/folio-core/src/document/script_edits.rs:472)), swapping a multi-line `Alt` comment into a single-line block (`Text` or `Script`) passes through `new_data.canonicalize()`, collapsing `\n` to `' '` and violating the documented multiset conservation of alt variants.

Minimal fix design:

Use `s.split('\n').count()` consistently (or count `\n` chunks in `Rope` if LF-only line counts are intended), and enforce single-line normalization on `Alt` comments attached to single-line blocks (or reject newlines in `Alt` edits on single-line blocks).

---

### F-25 (P3): Secondary parser, metadata YAML, table export, and `.fadein` ZIP edge cases

Location: [entity_tags.rs:54-57](/home/alexis/Development/folio/crates/folio-core/src/markdown/entity_tags.rs:54), [mod.rs:388-391](/home/alexis/Development/folio/crates/folio-core/src/markdown/mod.rs:388), [mod.rs:867-875](/home/alexis/Development/folio/crates/folio-core/src/markdown/mod.rs:867), [metadata.rs:922-1023](/home/alexis/Development/folio/crates/folio-core/src/document/metadata.rs:922), [table_export.rs:86-117](/home/alexis/Development/folio/crates/folio-core/src/table_export.rs:86), [table_export.rs:215-267](/home/alexis/Development/folio/crates/folio-core/src/table_export.rs:215), [fadein.rs:208-268](/home/alexis/Development/folio/crates/folio-core/src/script_io/fadein.rs:208)

1. Autocomplete trigger backtick parity breaks on escapes and multi-tick spans: both `detect_active_entity_trigger` ([entity_tags.rs:54-57](/home/alexis/Development/folio/crates/folio-core/src/markdown/entity_tags.rs:54)) and `detect_active_citation_trigger` ([mod.rs:388-391](/home/alexis/Development/folio/crates/folio-core/src/markdown/mod.rs:388)) count raw `` ` `` bytes mod 2. An escaped `` \` `` or a closed multi-backtick span containing one tick (`` `` ` `` ``) makes the count odd and disables `[[` and `[@` autocomplete for the rest of the block.
2. Table cell escape handling diverges in `markdown/mod.rs`: `split_table_row` ([mod.rs:867-875](/home/alexis/Development/folio/crates/folio-core/src/markdown/mod.rs:867)) splits blindly on `'|'`, breaking on `\|` escapes unlike `document/md_escape.rs:299`.
3. YAML frontmatter entity parsing drops equal-indent aliases: `consume_indented_yaml_list` ([metadata.rs:1009](/home/alexis/Development/folio/crates/folio-core/src/document/metadata.rs:1009)) requires `parent_indent + 1`, so valid YAML where `- alias` aligns at the same indent as `aliases:` drops all aliases. `DocumentMetadata` invariants also do not prevent empty `EntityEntry::canonical_name`, which `consume_yaml_entities` silently drops on reload.
4. Table export has XML, numeric, and ZIP boundary gaps: `escape_xml_text` ([table_export.rs:103-117](/home/alexis/Development/folio/crates/folio-core/src/table_export.rs:103)) does not strip illegal XML 1.0 non-characters `U+FFFE` and `U+FFFF`. `is_excel_number` ([table_export.rs:86-101](/home/alexis/Development/folio/crates/folio-core/src/table_export.rs:86)) classifies 16+ digit numeric IDs (such as ISBNs or account numbers) as floats, which Excel silently truncates. `build_zip_archive` ([table_export.rs:215-267](/home/alexis/Development/folio/crates/folio-core/src/table_export.rs:215)) casts lengths and entry counts to `u32`/`u16` without overflow checks.
5. `.fadein` ZIP validation omits encryption and inflated-size checks: `extract_fadein_document_xml` ([fadein.rs:208-268](/home/alexis/Development/folio/crates/folio-core/src/script_io/fadein.rs:208)) does not reject encrypted entries (general-purpose bit 0) with a clear error and does not verify `plain.len() == entry.uncomp_size as usize` after Deflate inflation (relying only on CRC-32).

Minimal fix design:

1. Reuse `in_open_code_or_math_span` (or `find_closing_ticks`) for autocomplete triggers.
2. Delegate `markdown/mod.rs`'s `split_table_row` to `split_escaped_pipe_row`.
3. Allow `indent >= parent_indent` for YAML sequence items under `aliases:`.
4. Strip `U+FFFE`/`U+FFFF`, cap `is_excel_number` at `<= 15` significant digits, and assert ZIP `u32`/`u16` bounds in `table_export.rs`.
5. Check the ZIP encryption bit and inflated byte length in `fadein.rs`.
