# Typography, fonts, and PDF audit

Audit scope: all files in `crates/folio-typo/src/` except `convergence.rs`.
Audit date: 2026-12-14.

## Executive summary

This review covers font loading, Linux fallback caching, Knuth-Plass line breaking, optical margin alignment, math layout, the GPU glyph atlas, CPU block PNG rasterization, and screenplay pagination and PDF export in `folio-typo`.

Severity definitions used in this report:

- P0 (critical): process crash (`SIGBUS`, `SIGSEGV`, stack overflow), Rust undefined behavior, or silent rendering corruption on normal documents.
- P1 (high): broken behavior on common real-world documents (CJK, RTL, Unicode PDF export, screenplay pagination orphans, broken on-disk cache, stale font fallback cache, worker livelock).
- P2 (medium): edge-case correctness defects, inner-loop heap allocations violating `AGENTS.md` rule 5, lock contention, or architectural duplication.
- P3 (low): minor edge cases, convention options, or metric and documentation mismatches.

| Severity | Count | Finding IDs |
|---|---|---|
| P0 | 4 | TYPO-01, TYPO-06, TYPO-09, TYPO-11 |
| P1 | 11 | TYPO-02, TYPO-03, TYPO-04, TYPO-07, TYPO-08, TYPO-10, TYPO-12, TYPO-14, TYPO-15, TYPO-16, TYPO-17 |
| P2 | 3 | TYPO-05, TYPO-13, TYPO-18 |
| P3 | 1 | TYPO-19 |
| Total | 19 | TYPO-01 to TYPO-19 |

### Key systemic patterns

Three recurring patterns drive most high-severity findings in `folio-typo`:

1. Missing invalidation epochs across caches (`User`, `Ousterhout`). `FontLibrary` updates its shared `fontique::Collection` on a background thread without bumping a shared epoch. Downstream caches (`ParagraphLayoutEngine::para_cache`, `SharedBlockCache`, `GlyphAtlas`) cannot detect the update or preserve coherence across clears.
2. Unsafe memory mapping paired with redundant heap copies (`Muratori`). Font discovery maps mutable user and system files with `unsafe memmap2::Mmap::map`, yet `ParagraphLayoutEngine::extract_atoms` later copies every shaped font file onto the heap with `.to_vec()` and keys caches by raw memory address.
3. Incomplete script, Unicode, and grammar handling. Line breaking assumes space-delimited LTR text, PDF encoding maps non-Latin-1 text to `'?'`, and `TexParser`, `block_raster.rs`, and `paginator.rs` use ad-hoc parsers that break on nesting or standard syntax.

```mermaid
flowchart TD
    A["load_default_for_app()"] --> B["load_bundled_only() builds excluded_1 (all files in font_dir)"]
    B --> C["try_apply_cached_linux_system_fonts() checks plan.excluded_files == excluded_1"]
    C -- "Mismatch on every launch (TYPO-02)" --> D["Background thread: finish_background_linux_system_fonts()"]
    D --> E["Rebuilds excluded_2 from self.faces (omits skipped duplicates)"]
    E --> F["Writes plan.excluded_files = excluded_2 to disk"]
    D --> G["apply_linux_fallback_plan() mutates shared Collection 40+ times (TYPO-04)"]
    G --> H["FolioApp receives SystemFontsReady, clears block_cache"]
    H --> I["Next paint hits stale ParagraphLayoutEngine::para_cache with tofu glyphs (TYPO-04)"]
```

## Findings table

| ID | Severity | File:Line | Bug / risk | Concrete fix |
|---|---|---|---|---|
| TYPO-01 | P0 | `crates/folio-typo/src/fonts.rs:64-73`, `crates/folio-typo/src/linux_fonts_cache.rs:419-450, 657` | `unsafe memmap2::Mmap::map` maps mutable user and system font files, risking `SIGBUS` crashes and Rust UB on external file truncation or overwrite. | Read streaming system-font scans into one reused `Vec<u8>` buffer (zero `unsafe`), read bundled and winning fallback fonts with `fs::read` (or restrict mmap strictly to read-only `/nix/store`), and register fallback bytes via `register_fonts`. |
| TYPO-02 | P1 | `crates/folio-typo/src/fonts.rs:247-251, 283-288, 309-314`, `crates/folio-typo/src/linux_fonts_cache.rs:246` | `excluded_files` differs between `load_bundled_only` (includes skipped duplicates) and `finish_background_linux_system_fonts` (reads `self.faces`), giving a 0% cache hit rate on bundled builds. | Store `bundled_excluded_paths: Arc<HashSet<PathBuf>>` on `FontLibrary` in `load_bundled_only` and pass that same set to both cache lookup and background scan. |
| TYPO-03 | P1 | `crates/folio-typo/src/linux_fonts_cache.rs:194-258`, `crates/folio-typo/src/linux_fonts.rs:180-219` | On-disk fallback cache misses changes in nested font subdirectories, Fontconfig `<include>` targets, NixOS `FONTCONFIG_FILE` includes, in-place `.conf` or font overwrites, and `generic_aliases`. | Return `fc.config_files` from `parse_linux_font_config`, stamp all recursive font subdirectories, all `config_files`, and all `winning_paths` (mtime and size), and include canonical `generic_aliases` in `CacheFingerprint`. |
| TYPO-04 | P1 | `crates/folio-typo/src/fonts.rs:185-192, 290-355`, `crates/folio-typo/src/layout.rs:346, 388-420`, `crates/folio-typo/src/block_cache.rs:452-460`, `crates/folio-typo/src/linux_fonts_cache.rs:655-676` | `ParagraphLayoutEngine::para_cache` never clears when background system fonts finish loading (re-inserting tofu into `block_cache`), `promote_full` retains stale layout, `SourceCache` is unshared, and `apply_linux_fallback_plan` triggers 40+ `CommonData` deep clones. | Add shared `font_epoch: Arc<AtomicU64>` to `FontLibrary`, auto-clear `para_cache` and include `font_epoch` in `BlockCacheKey`, populate `Collection` unshared before `make_shared()` with `SourceCache::new_shared()`, and resolve all family IDs once before mutating `Collection`. |
| TYPO-05 | P2 | `crates/folio-typo/src/linux_fonts_cache.rs:260-277, 544-550`, `crates/folio-typo/src/fonts.rs:489-508` | `write_cache_atomic` races across same-PID threads on `.linux-font-fallbacks-{pid}.tmp` and leaks temp files on error. `collect_font_files` has no symlink-cycle guard. `GenericFamily::Emoji` omits `MAX_EMOJI_FALLBACKS`. | Use `(pid, AtomicU64)` + `create_new(true)` and remove temp files on error. Track canonical `visited_dirs` in `collect_font_files`. Cap `GenericFamily::Emoji` at `MAX_EMOJI_FALLBACKS`. |
| TYPO-06 | P0 | `crates/folio-typo/src/layout.rs:156-208, 280-291, 641-707, 744-813, 847-932, 1149-1219` | CJK paragraphs have zero wrap opportunities and overflow on one line. RTL paragraphs break in reverse line order (last words on line 1) with broken byte ranges and caret hit-testing. | Extract clusters in logical order, run Knuth-Plass logically, reorder per-line BiDi visually, make caret lookup order-independent, and emit CJK/UAX #14 and emergency grapheme break penalties. |
| TYPO-07 | P1 | `crates/folio-typo/src/knuth_plass.rs:154-175, 291-392, 585-608`, `crates/folio-typo/src/layout.rs:936-941, 1000-1006, 1249, 1349-1355` | DP early `break` skips valid line-0 fits under `hanging_indent_px`. `NaN`/`Inf` widths poison DP. Multi-space line wraps drop caret spans. Hyphen glyph width ignores variable-font coordinates and break-point style. | Do not break out of `a_idx` until overflowing `target_w` (line 0 width). Sanitize non-finite inputs and skip non-finite demerits. Append all contiguous wrap spaces. Pass `LocationRef` for the break-point atom and cache hyphen metrics. |
| TYPO-08 | P1 | `crates/folio-typo/src/layout.rs:341, 479, 537-538, 651-657, 674-682, 766-997, 1414`, `crates/folio-typo/src/knuth_plass.rs:106-117, 159-269`, `crates/folio-typo/src/optical_margin.rs:216, 225`, `crates/folio-typo/src/atlas.rs:39, 70` | Per-cluster `Vec<RawGlyph>` and per-word `Vec<ShapedAtom>` clones violate `AGENTS.md` rule 5. `blob_cache` copies multi-MB fonts via `.to_vec()`. Raw-pointer keys create ABA cache aliasing. `para_cache` hashes only `object.is_some()`. | Store `fontique::Blob<u8>` on glyphs and key caches by `Blob::id()`, use flat glyph buffers and index ranges in `BoxPayload`, cache hyphen lookups, reuse DP scratch buffers, and hash `InlineObject` contents. |
| TYPO-09 | P0 | `crates/folio-typo/src/atlas.rs:191-197, 462-474` (with `crates/folio-ui/src/wgpu_doc.rs:232-269`) | `GlyphAtlas::clear()` empties `self.dirty`, leaving stale GPU texture pixels after an atlas reset. `pack_rendered_mask` lacks an oversized-glyph check and wipes the whole atlas every frame on an oversized glyph. | Guard `alloc_w > self.width || alloc_h > self.height` before allocating in `pack_rendered_mask`, queue a full-atlas dirty region in `clear()`, and check `atlas.epoch()` in GPU upload and frame render retry. |
| TYPO-10 | P1 | `crates/folio-typo/src/atlas.rs:64-79, 359-409` | Color bitmap emoji pack 4 identical copies per glyph across `subpixel_x_bin` (16x atlas pressure at 2x HiDPI), ignore `ppem_x`, resize before checking atlas bounds, and lack `COLR`/`CPAL` and `Bgra` support. | Normalize `subpixel_x_bin = 0` for bitmap/color glyphs, validate `dst_w`/`dst_h` against atlas bounds before `Lanczos3` resize, use `ppem_x` for X scaling, handle `BitmapData::Bgra`, and support `COLR`/`CPAL` or exclude `COLR`-only fonts from color ranking. |
| TYPO-11 | P0 | `crates/folio-typo/src/math.rs:256-299, 358-402, 557-704, 778-801, 839-1091` | Unbounded recursion in `TexParser` and `MathLayoutEngine` causes stack overflow (`SIGSEGV`) on deeply nested LaTeX. Minus (`'−'`) fails `is_spaced_operator`. `\sqrt[n]` drops `n`. Tall delimiters misalign vertically. `MATH` table is re-parsed per node. | Enforce `MAX_TEX_DEPTH` (64) in parser and layout, sanitize `font_size`, read `ScaledMathConstants` once per size level, match `'−'` in `is_spaced_operator`, render `[n]` indices, and center delimiters on the math axis. |
| TYPO-12 | P1 | `crates/folio-typo/src/block_raster.rs:91-99, 188-218, 499-511, 564-575, 596-628` | `split_math_lines` splits `\\` inside LaTeX matrix environments. Wide tables and tall equations clip silently at `MAX_CANVAS_W_PX`/`MAX_CANVAS_H_PX`. Table cells skip `line.inline_boxes` (inline math vanishes). | Split on `\\` only at `\begin`/`\end` depth 0, scale against both max width and max height in table and math rasterizers, and render `line.inline_boxes` in `CpuCanvas::draw_paragraph`. |
| TYPO-13 | P2 | `crates/folio-typo/src/block_cache.rs:284, 353-380, 435-446, 580-614` | `insert_worker_shaped` performs an `O(N)` write-lock scan on every call when `full_count == shaped_limit`. Poisoned locks are ignored silently. `full_limit == 0` skips updating recency on hits. | Add an `O(1)` `inner.full_count >= self.shaped_limit` fast-path return before eviction, update recency in the `full_limit == 0` branch, and reset or verify `full_count` if recovering from lock poisoning. |
| TYPO-14 | P1 | `crates/folio-typo/src/screenplay_pdf/paginator.rs:394-423, 581-625, 645, 736, 783` | `next_unit_keep_lines` reserves fewer rows than 3-line Action, `>= 3`-line DialogueTurn, DualDialogue, or chained headings require, leaving orphaned `SceneHeading`/`Shot` lines at page bottoms. `Transition` can orphan at page top. | Compute exact minimum first-chunk height in `next_unit_keep_lines` (accounting for 3-line Action, `(MORE)` line in DialogueTurn, unsplit DualDialogue, and chained headings) and prevent orphan `Transition` at row 0. |
| TYPO-15 | P1 | `crates/folio-typo/src/screenplay_pdf/pdf_encode.rs:71-92, 125, 188-246, 315-355` | PDF export maps all non-WinAnsi Unicode, 19 valid WinAnsi `0x80..=0x9F` characters (`€`, `œ`, `™`, `•`, etc.), and `\t`/`\r` to `'?'`. It embeds full TTFs without subsetting and does not reject CFF `.otf` fonts before emitting `/FontFile2`. | Complete Windows-1252 `0x80..=0x9F` escaping, strip/expand `\r`/`\t`, require a `glyf` table for `/FontFile2`, and migrate to Type0 + `CIDFontType2` (`/Identity-H` + `/ToUnicode`) with TTF subsetting and Flate-compressed page streams. |
| TYPO-16 | P1 | `crates/folio-typo/src/screenplay_pdf/paginator.rs:321-349, 681-768, 782-806`, `crates/folio-typo/src/screenplay_pdf/mod.rs:280-285` | `(CONT'D)` cues skip inline parsing and wrapping (leaking `**` and overflowing right margin). Parenthetical dialogue splits break on alternating lines. Multi-page Dual Dialogue omits `(MORE)`/`(CONT'D)`. A4 `.round()` overflows right margin by 2.32 pt. | Parse and wrap `(CONT'D)` cues to `spec.char_chars`, allow clean breaks before `Parenthetical` (never after), emit `(MORE)`/`(CONT'D)` for multi-page Dual Dialogue, and use `.floor()` in `PageLayoutSpec::new`. |
| TYPO-17 | P1 | `crates/folio-typo/src/screenplay_pdf/worker.rs:84-90, 101-134, 155-235`, `crates/folio-typo/src/screenplay_pdf/mod.rs:180-209` | Worker busy-spins between `submitted_seq` increment and channel send, and leaks an infinite 100% CPU zombie thread if `tx` drops while `pending_by_doc` is non-empty. Single-run screenplays ignore cancellation. Missing callback suppresses future publish. | Handle `TryRecvError::Disconnected` explicitly, block on `rx.recv()` when cancelled with empty `rx`, check `cancel` inside block/unit loops every 256 items, and only update `last_published` when a callback runs. |
| TYPO-18 | P2 | `crates/folio-typo/src/screenplay_pdf/paginator.rs:808-887, 892-1017`, `crates/folio-typo/src/screenplay.rs:95-104` | Parallel ad-hoc Markdown parser in `paginator.rs` has `O(N^2)` scans, unbounded recursion, and corrupts `snake_case` underscores. Title-page footer blocks can overlap. Canvas adds 2 blank lines below `SceneHeading` vs 1 in PDF. | Reuse `folio_core::parse_inlines` (`User`), bound recursion, wrap title-page `contact` and `draft`/`date` into disjoint columns, and align `SceneHeading` bottom spacing across canvas and PDF. |
| TYPO-19 | P3 | `crates/folio-typo/src/screenplay_pdf/pdf_encode.rs:369-371`, `crates/folio-typo/src/layout.rs:1370-1374`, `crates/folio-typo/src/atlas.rs:156, 185, 288-292` | Body page 1 prints `"1."` (standard screenplay omits page 1 number). `PositionedLine::width` includes `hanging_indent_px` for left-aligned lines only. `zeno 0.3.3` offset workaround is fragile under `zeno = "0.3"`. `stem_darkening` doc states `0.18` vs `0.26`. | Add a `show_first_page_number` option, exclude `line_indent` from `PositionedLine::width`, pin `zeno = "=0.3.3"` (or remove the workaround when upgrading), and fix the `stem_darkening` doc comment. |

---

## Detailed technical analysis

### TYPO-01 [P0]: Unsound `unsafe memmap2::Mmap::map` on mutable font files (`SIGBUS` and Rust UB)

Files:
- `crates/folio-typo/src/fonts.rs:64-73`
- `crates/folio-typo/src/linux_fonts_cache.rs:419-450, 655-658`

`FontBytes::from_path` maps any non-empty font file with `unsafe { memmap2::Mmap::map(&file) }` and keeps that mapping alive inside `FontLibrary` and `fontique::Blob<u8>` for the entire lifetime of the process:

```rust
pub fn from_path(path: &Path) -> std::io::Result<Self> {
    let file = fs::File::open(path)?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len > 0
        && let Ok(mapped) = unsafe { memmap2::Mmap::map(&file) }
    {
        return Ok(Self::Mmap(Arc::new(mapped)));
    }
    fs::read(path).map(|bytes| Self::Owned(Arc::new(bytes)))
}
```

where

- `path` = filesystem path to a bundled or `FOLIO_FONT_DIR` font file.
- `file` = open read-only file descriptor for `path`.
- `len` = file size in bytes returned by `file.metadata()`.
- `mapped` = OS read-only virtual memory mapping of `file`, kept alive in `Arc<memmap2::Mmap>`.

During Linux system-font discovery, `scan_system_files_streaming` maps every font file discovered under `/usr/share/fonts`, `~/.local/share/fonts`, `~/.fonts`, and Fontconfig `<dir>` entries:

```rust
let Ok(mapped) = (unsafe { memmap2::Mmap::map(&file) }) else {
    continue;
};
let Ok(file_ref) = FileRef::new(&mapped) else {
    continue;
};
```

where

- `file` = open file descriptor for one arbitrary system or user font file.
- `mapped` = OS read-only mapping exposed as `&[u8]` to `skrifa::raw::FileRef::new`.
- `file_ref` = parsed OpenType single-font or font-collection handle borrowing directly from `mapped`.

In addition, `apply_linux_fallback_plan` (`linux_fonts_cache.rs:657`) calls `collection.load_fonts_from_paths(&plan.winning_paths)`. Inside `fontique 0.14.0` (`source_cache.rs:250-254`), `SourceKind::Path` resolves via `unsafe { memmap2::Mmap::map(&file) }` as well.

Why this fails: in Rust, creating `&[u8]` over a file mapping is undefined behavior if any external process modifies the file while mapped. If an external process truncates or replaces the file in place (for example, `apt`, `pacman`, `dnf`, `brew`, a user copying a new font into `~/.local/share/fonts`, or editing files in `FOLIO_FONT_DIR`), touching a truncated page delivers a fatal `SIGBUS` signal and crashes Folio. Only immutable read-only mounts (such as NixOS `/nix/store`) prevent external mutation, and neither `FontBytes::from_path` nor `scan_system_files_streaming` checks mount immutability.

Concrete fix:

1. In `scan_system_files_streaming`, allocate one reusable `let mut scratch = Vec::new()` outside the loop, call `scratch.clear(); file.read_to_end(&mut scratch)` (with a sane max file size cap, or read only the SFNT table directory and `name`, `OS/2`, and `cmap` tables), and pass `&scratch` to `FileRef::new`. This removes `unsafe` and keeps peak scan memory equal to one font file.
2. In `FontBytes::from_path`, default to `fs::read(path)` (bundled fonts are ~15 MB total). If zero-copy mapping is desired on NixOS, enable `Mmap::map` only when `fs::canonicalize(path)` starts with `/nix/store/` and `statvfs` reports `ST_RDONLY`.
3. In `apply_linux_fallback_plan`, load the bounded set of `winning_paths` via `fs::read` into `Blob::new(Arc::new(bytes))` and call `collection.register_fonts(blob, None)` instead of `load_fonts_from_paths`. That also prevents `fontique::SourceCache::load_blob` from calling `Mmap::map` on mutable user fonts.

---

### TYPO-02 [P1]: `excluded_files` mismatch gives a 0% Linux font cache hit rate on bundled builds

Files:
- `crates/folio-typo/src/fonts.rs:215-259, 273-368`
- `crates/folio-typo/src/linux_fonts_cache.rs:84-101, 237-258`

In `load_bundled_only`, `excluded_canonical` records every font file found in `font_dir` before lines 309-314 skip duplicate faces (`inter.ttc`, `stixtwotext*.ttf`, `iawriterquattros*`):

```rust
let mut excluded_canonical = std::collections::HashSet::new();
for path in &font_files {
    if let Ok(canon) = fs::canonicalize(path) {
        excluded_canonical.insert(canon);
    }
}
...
if file_name == "inter.ttc"
    || (file_name.starts_with("stixtwotext") && file_name.ends_with(".ttf"))
    || file_name.starts_with("iawriterquattros")
{
    continue;
}
```

where

- `font_files` = sorted list of all `.otf`, `.ttf`, and `.ttc` files under `font_dir`.
- `excluded_canonical` = set of canonical paths passed to `try_apply_cached_linux_system_fonts` on startup.
- `file_name` = lowercased file basename tested against the skipped-duplicate filter.

On a cache miss, `finish_background_linux_system_fonts` rebuilds `excluded` from `self.faces` instead:

```rust
let excluded: std::collections::HashSet<PathBuf> = self
    .faces
    .iter()
    .filter_map(|f| fs::canonicalize(&f.path).ok())
    .collect();
```

where

- `self.faces` = list of `LoadedFontFace` entries that survived the duplicate filter and registered into `Collection`.
- `excluded` = canonical path set written into `plan.excluded_files` in `linux-font-fallbacks-v1.json`.

Because Nix's `bundledFonts` (`flake.nix:64-76`) bundles `pkgs.inter`, `pkgs.stix-two`, and `pkgs.ia-writer-quattro`, those skipped files exist in `font_dir`. Launch 1 writes `plan.excluded_files` without them. Launch 2 computes `expected_excluded` with them. Line 246 (`plan.excluded_files != expected_excluded`) fails on every launch, so the on-disk cache never hits in production.

Design source (`User`, `Ousterhout`): `excluded_canonical` is computed in two separate places with two different rules (information leakage and duplicate state).

Concrete fix:

Store `bundled_excluded_paths: Arc<HashSet<PathBuf>>` on `FontLibrary` inside `load_bundled_only`. Pass `&lib.bundled_excluded_paths` in both `load_default_for_app` and `finish_background_linux_system_fonts`.

---

### TYPO-03 [P1]: Linux fallback cache invalidation holes

Files:
- `crates/folio-typo/src/linux_fonts_cache.rs:194-258`
- `crates/folio-typo/src/linux_fonts.rs:180-219, 368-399`

`collect_validation_stamps` builds the cache fingerprint from a static list of top-level paths:

```rust
if let Some(ref explicit) = env.fontconfig_file {
    raw_paths.push(explicit.clone());
} else {
    if let Some(ref cfg_home) = env.xdg_config_home {
        raw_paths.push(cfg_home.join("fontconfig/fonts.conf"));
        raw_paths.push(cfg_home.join("fontconfig/conf.d"));
    }
    raw_paths.extend(env.system_config_paths.iter().cloned());
    raw_paths.push(PathBuf::from("/etc/fonts/conf.d"));
}
raw_paths.extend(parsed.font_dirs.iter().cloned());
```

where

- `env.fontconfig_file` = optional explicit `FONTCONFIG_FILE` override (always set on NixOS).
- `parsed.font_dirs` = top-level canonical font directories parsed from Fontconfig XML.
- `raw_paths` = list of paths whose `PathStamp` (canonical path, mtime, and file length) forms `expected_stamps`.

And `try_read_valid_cache` validates `winning_paths` only for file existence:

```rust
if !plan
    .winning_paths
    .iter()
    .all(|p| fs::metadata(p).is_ok_and(|m| m.is_file()))
{
    return None;
}
```

where

- `plan.winning_paths` = list of cached fallback font file paths that will be loaded on a cache hit.

Four concrete invalidation holes follow:

1. Nested font subdirectories are unstamped. `walk_font_dir` (`linux_fonts.rs:368-399`) scans all nested subdirectories recursively, but `collect_validation_stamps` stamps only the top-level directory in `parsed.font_dirs`. Installing or removing a font inside `~/.local/share/fonts/custom/` or `/usr/share/fonts/noto/` updates the child directory's mtime, not the parent's.
2. Fontconfig `<include>` files and NixOS `FONTCONFIG_FILE` includes are unstamped. When `FONTCONFIG_FILE` is set (standard on NixOS), `collect_validation_stamps` stamps only `explicit` and skips user `fontconfig/fonts.conf`, `conf.d`, and every `<include>` target. Even when `FONTCONFIG_FILE` is unset, individual `.conf` files inside `conf.d` and custom `<include>` paths are unstamped, so in-place edits or edits to symlinked targets go undetected. `fontconfig_parser::FontConfig` already records every parsed config path in `fc.config_files`, which `parse_linux_font_config` discards.
3. `parsed.generic_aliases` is excluded from the cache fingerprint. `try_apply_cached_linux_system_fonts` already runs `parse_linux_font_config(env)` before reading the cache, yet `try_read_valid_cache` never verifies that `parsed.generic_aliases` matches what built the cached plan.
4. `winning_paths` are checked only with `is_file()`. Overwriting a winning font file in place (same path, new glyphs or version) never invalidates the cache.

Concrete fix:

1. Expose `pub config_files: Vec<PathBuf>` on `ParsedLinuxFontConfig`, populated from `fc.config_files` (sorted).
2. Stamp every file in `parsed.config_files` and every visited subdirectory under `parsed.font_dirs` (walking only directories via `read_dir` and `canonicalize` with a cycle-detection set).
3. Store `winning_stamps: Vec<PathStamp>` instead of bare `winning_paths` so `try_read_valid_cache` verifies each winning font's mtime and length.
4. Include a canonical sorted representation (or hash) of `parsed.generic_aliases` in `LinuxFallbackPlan` and bump `CACHE_SCHEMA_VERSION` from `1` to `2`.

---

### TYPO-04 [P1]: Stale caches and 40+ `Collection` deep clones when background Linux system fonts load

Files:
- `crates/folio-typo/src/fonts.rs:185-192, 242-259, 290-355`
- `crates/folio-typo/src/layout.rs:346, 388-420`
- `crates/folio-typo/src/block_cache.rs:153-168, 452-460`
- `crates/folio-typo/src/linux_fonts_cache.rs:655-676`
- Consumer context: `crates/folio-ui/src/app/update.rs:509-515`

Four defects interact during cold startup with `FontLibrary::load_default_for_app()`:

1. `ParagraphLayoutEngine::para_cache` never invalidates when system fonts arrive (`layout.rs:388-420`):

```rust
let key = hash_projection_key(projection, config);
if let Some(entry) = self.para_cache.get_mut(&key)
    && entry.display_text == projection.display_text
    && entry.runs == projection.runs
    && entry.config == *config
{
    entry.last_used = tick;
    return Arc::clone(&entry.layout);
}
```

where

- `key` = 64-bit hash of `projection` and `config`, independent of loaded system fonts.
- `self.para_cache` = private 512-entry LRU map inside `ParagraphLayoutEngine` with no `clear()` method and no font epoch check.

When `finish_background_linux_system_fonts` completes and sends `WorkerEvent::SystemFontsReady`, `FolioApp` (`crates/folio-ui/src/app/update.rs:509-515`) clears `block_cache` and `cpu_doc_cache`. It cannot clear `para_cache` on the UI `ParagraphLayoutEngine` or on `HeightConvergenceWorker`'s `ParagraphLayoutEngine`. On the very next frame, `layout_projection_cached` hits the pre-scan `para_cache` entry containing `.notdef` tofu glyphs and re-inserts it into `block_cache`.

2. `SharedBlockCache::promote_full` keeps stale `projection` and `layout` (`block_cache.rs:452-460`):

```rust
if let Some(existing) = inner.entries.get_mut(&key) {
    let was_full = existing.full.is_some();
    existing.full = Some((style_key, full));
    existing.last_used.store(tick, Ordering::Relaxed);
    ...
```

where

- `existing` = previously inserted `Shaped` or `Full` cache entry for `key`.
- `full` = newly built render payload, installed while `payload.projection` and `payload.layout` are silently discarded.

If `HeightConvergenceWorker` inserted a pre-scan `Shaped` entry and the UI later promotes a post-scan `Full` entry with the same `BlockCacheKey` (which lacks a font epoch), `existing.layout` (used for caret and selection geometry) permanently disagrees with `existing.full` (the drawn GPU quads).

3. `apply_linux_fallback_plan` triggers 40+ full `CommonData` deep clones (`linux_fonts_cache.rs:655-676`):

```rust
for (generic_code, names) in &plan.generic_families {
    if let Some(generic) = generic_from_u8(*generic_code) {
        let resolved = resolve_family_names(collection, names);
        if !resolved.is_empty() {
            collection.set_generic_families(generic, resolved.into_iter());
        }
    }
}
for (script_bytes, names) in &plan.script_fallbacks {
    let resolved = resolve_family_names(collection, names);
    if !resolved.is_empty() {
        collection.set_fallbacks(
            FallbackKey::new(Script::from_bytes(*script_bytes), None),
            resolved.into_iter(),
        );
    }
}
```

where

- `collection` = `fontique::Collection` created with `shared: true`.
- `resolve_family_names` = calls `collection.family_id(name)`, which calls `Inner::sync_shared()`.
- `set_generic_families` / `set_fallbacks` = each locks `shared.data`, mutates one table, and increments `shared.version`.

In `fontique 0.14.0` (`collection/mod.rs:593-607`), whenever `self.shared_version != shared.version`, `sync_shared()` deep-clones the entire `CommonData` struct under the mutex. Interleaving `resolve_family_names` with `set_generic_families` and `set_fallbacks` forces 40+ full `CommonData` deep clones on the background thread, plus redundant deep clones and partially updated fallback tables on any concurrent shaping thread. The same pattern happens per bundled font in `load_bundled_only` (`fonts.rs:290-350`) because `shared: true` is enabled before the registration loop.

4. Unshared `SourceCache` (`fonts.rs:352-355`): `FontContext` initializes `source_cache: SourceCache::default()` (`shared: false`), so every `FontLibrary` clone (UI, convergence worker, block rasterizer) independently loads and caches the same system font files from disk.

Concrete fix:

1. Add `font_epoch: Arc<AtomicU64>` to `FontLibrary` and expose `pub fn font_epoch(&self) -> u64`. Increment it with `Ordering::Release` at the end of `finish_background_linux_system_fonts()`.
2. Track `seen_font_epoch: u64` on `ParagraphLayoutEngine`. At the start of `layout_projection_cached`, if `self.seen_font_epoch != self.fonts.font_epoch()`, clear `self.para_cache` and update `self.seen_font_epoch`. Include `font_epoch` in `BlockCacheKey` so stale `SharedBlockCache` entries can never match post-scan queries.
3. In `load_bundled_only`, construct `Collection` with `shared: false`, finish all bundled registrations and synchronous cache hits or seeding, and call `collection.make_shared()` only if `shared_collection` is true. Initialize `SourceCache::new_shared()` when `shared_collection` is true.
4. In `apply_linux_fallback_plan`, resolve all generic and script family IDs in one pass after loading fonts (one `sync_shared()`), then apply `set_generic_families` and `set_fallbacks` without calling `family_id` between writes.

---

### TYPO-05 [P2]: Cache temp-file race, symlink-cycle stack overflow, and uncapped emoji loading

Files:
- `crates/folio-typo/src/linux_fonts_cache.rs:260-277, 544-550`
- `crates/folio-typo/src/fonts.rs:489-508`

Three localized hygiene issues exist in font discovery:

1. Same-PID temp-file collision (`linux_fonts_cache.rs:270-276`):

```rust
let tmp = parent.join(format!(
    ".linux-font-fallbacks-{}.tmp",
    std::process::id()
));
if fs::write(&tmp, bytes).is_ok() {
    let _ = fs::rename(&tmp, cache_path);
}
```

where

- `tmp` = temporary cache file path keyed only by OS process ID (`std::process::id()`).
- `cache_path` = final JSON cache file path.

Two threads in the same process (such as parallel tests or concurrent `FontLibrary` loads) write and rename the exact same `tmp` path simultaneously, risking truncated JSON or rename errors. Failed `write` or `rename` calls also leave orphan `.tmp` files behind.

2. Symlink-cycle stack overflow in `collect_font_files` (`fonts.rs:489-508`):

```rust
let Ok(meta) = fs::metadata(&path) else {
    continue;
};
if meta.is_dir() {
    collect_font_files(&path, out);
}
```

where

- `meta` = symlink-following metadata for `path`.
- `out` = accumulated font file paths.

Unlike `walk_font_dir` (`linux_fonts.rs:374-379`), `collect_font_files` tracks no `visited_dirs` set. A symlink loop inside `FOLIO_FONT_DIR` recurses until stack overflow (`SIGSEGV`).

3. Uncapped `GenericFamily::Emoji` in `build_plan_from_coverage` (`linux_fonts_cache.rs:544-550`): `Script::COMMON` caps emoji fallbacks at `MAX_EMOJI_FALLBACKS` (`4`, line 621), but `GenericFamily::Emoji` adds every matching family to `needed_families` without `.take(MAX_EMOJI_FALLBACKS)`.

Concrete fix:

1. Include a process-wide `AtomicU64` counter in the temp filename, open it with `OpenOptions::new().write(true).create_new(true)`, and remove `tmp` on any write or rename error.
2. Add `visited_dirs: &mut HashSet<PathBuf>` populated via `fs::canonicalize` to `collect_font_files`.
3. Apply `.take(MAX_EMOJI_FALLBACKS)` when populating `GenericFamily::Emoji` in `build_plan_from_coverage`.

---

### TYPO-06 [P0]: CJK prose never wraps and RTL paragraphs break backwards with corrupted caret geometry

Files:
- `crates/folio-typo/src/layout.rs:156-208, 280-291, 641-707, 744-813, 847-932, 1149-1219`

1. CJK and unbreakable tokens never wrap (`layout.rs:801-812, 865-896`):

```rust
while i < atoms.len()
    && !atoms[i].is_space
    && !atoms[i].is_newline
    && atoms[i].inline_object.is_none()
{
    i += 1;
}
let word_atoms = &atoms[word_start..i];
...
emit_word_with_hyphenation(text, word_atoms, config, optical_cache, &mut items);
```

where

- `atoms` = slice of shaped `ShapedAtom` clusters for one hard line.
- `word_atoms` = maximal contiguous run of non-whitespace, non-inline-object atoms.

Chinese, Japanese, and Korean prose contains no spaces between words. Every CJK ideograph returns `true` for `char::is_alphabetic()`, so `emit_word_with_hyphenation` sends an entire 500-character CJK paragraph into the English `en_us_hyphenator()`. It returns zero breaks, finds none of `"/" | "-" | "?" | "&" | "="`, and emits the entire paragraph as one indivisible `KpItem::Box`. The paragraph never wraps and overflows right off the page. Long unbreakable Latin tokens (such as SHA hashes, long underscored code identifiers, or long words with hyphenation disabled) suffer the same overflow.

2. RTL (Arabic and Hebrew) paragraphs wrap in reverse line order and corrupt caret placement (`layout.rs:666, 858-860, 1149-1152, 187-200`):

```rust
for cluster in run.visual_clusters() {
    let byte_range = cluster.text_range();
...
let first_byte = word_atoms.first().map_or(0, |a| a.byte_range.start);
let last_byte = word_atoms.last().map_or(0, |a| a.byte_range.end);
let word_str = text.get(first_byte..last_byte).unwrap_or("");
...
self.byte_start.get_or_insert(atom.byte_range.start);
self.byte_end = self.byte_end.max(atom.byte_range.end);
```

where

- `run.visual_clusters()` = clusters in left-to-right visual order on Parley's single unbroken line (`layout.break_all_lines(None)`).
- `first_byte`, `last_byte` = start byte of the first visual atom and end byte of the last visual atom in `word_atoms`.
- `self.byte_start`, `self.byte_end` = byte range recorded on `PositionedLine`.

For RTL text, `run.visual_clusters()` returns clusters from the end of the string to the start (decreasing byte offsets). Four failures follow:

- Knuth-Plass breaks the reversed visual stream into lines, placing the last words of the paragraph on line 1 and the first words on the bottom line.
- `first_byte > last_byte`, so `text.get(first_byte..last_byte)` returns `None` (`""`).
- `LineAssembler` sets `byte_start` to the first (highest-offset) visual atom, making `display_byte_range` collapse to only the trailing cluster of the line.
- `caret_rect_for_display_byte` (`layout.rs:188-200`) assumes `caret_spans` are sorted in ascending byte order and exits on the first span for almost every byte offset.

Concrete fix:

1. Extract atoms in logical order (`run.clusters()`) instead of `run.visual_clusters()`, run Knuth-Plass line breaking on logical order, and apply Unicode BiDi visual reordering per broken line (or delegate RTL/BiDi paragraphs directly to Parley's native `break_all_lines(Some(measure_px))`).
2. Compute `LineAssembler`'s `byte_start` with `min` and `byte_end` with `max`, and make `caret_rect_for_display_byte` and `display_byte_on_line` handle both LTR and RTL span directions.
3. Add UAX #14 CJK break opportunities (zero-width penalties between ideographs/kana respecting opening/closing kinsoku characters) and add high-penalty (`5000.0`) emergency grapheme-cluster breaks inside any indivisible token wider than `config.measure_px`.

---

### TYPO-07 [P1]: Knuth-Plass hanging-indent pruning bug, `NaN`/`Inf` poisoning, lost wrap-space carets, and wrong variable-font hyphen width

Files:
- `crates/folio-typo/src/knuth_plass.rs:154-175, 291-392, 585-608`
- `crates/folio-typo/src/layout.rs:936-941, 1000-1006, 1249, 1349-1355`

1. Early `break` skips legal line-0 solutions under `hanging_indent_px` (`knuth_plass.rs:310-335`):

```rust
let line_target_w = if a_idx == 0 {
    target_w
} else {
    (target_w - hanging_indent_px).max(40.0)
};
...
if ratio < -1.0 {
    let single_box = count_boxes(items, start_pos, end_pos) <= 1;
    if !single_box {
        break;
    }
}
```

where

- `a_idx` = candidate start breakpoint index, walked in descending order from `b_idx - 1` down to `0`.
- `target_w` = line 0 measure in logical pixels (wider by `hanging_indent_px`).
- `line_target_w` = measure for the current candidate line (`target_w` at `a_idx == 0`, narrower for `a_idx > 0`).
- `ratio` = adjustment ratio computed against `line_target_w`.

When `hanging_indent_px > 0` (such as `28.0 px` on bibliography entries), `a_idx == 1` has a narrower `line_target_w` than `a_idx == 0`. If `words[1..end]` overflows `target_w - hanging_indent_px`, `ratio < -1.0` executes `break` and skips `a_idx == 0`, even when `words[0..end]` fits inside the wider `target_w`.

2. `NaN` and `Inf` poisoning (`knuth_plass.rs:154-175, 348, 372-375, 585-608`):

- Passing `line_width = f32::INFINITY` produces `slack = (INF - raw_w) / INF = NaN` in `RaggedRight` and `Centered` modes (line 348).
- Any non-finite `KpItem` width turns `sum_w` to `NaN` (or `Inf - Inf = NaN`). In `compute_ratio` (lines 586-607), both `raw_w < target_w` and `raw_w > target_w` evaluate to `false` for `NaN`, so `compute_ratio` silently returns `0.0`.
- If the first evaluated candidate produces `total_d = NaN`, `best_for_end` accepts it (`None => true`), and every later finite candidate fails `total_d < cur.demerits` (`false` against `NaN`), permanently poisoning the DP table.

3. Multi-space line wrap drops caret spans (`layout.rs:1349-1355` and `knuth_plass.rs:537-545`):

When two or more spaces sit at a line wrap boundary (`"hello   world"`), `position_broken_line` appends only the first consumed `Glue` (`ctx.kp_items[bl.item_range.end]`), while `skip_leading_discardables` skips all remaining spaces at the start of the next line. Those skipped space bytes disappear from every `PositionedLine`'s `caret_spans` and `display_byte_range`.

4. Hyphen width ignores variable-font coordinates and break-point style (`layout.rs:936-941, 1000-1006, 1249`):

`lookup_hyphen_glyph` passes `LocationRef::default()` to `font.glyph_metrics(...)`, measuring weight 400 even when the word uses iA Writer's optical weight 430 or Bold weight 700. It also measures `word_atoms[0]` even if a bold or italic span changed font or size before the hyphen break point.

Concrete fix:

1. In `solve_kp_dp`, break out of the `a_idx` loop only when `raw_w` also overflows `target_w` (after shrink), or explicitly evaluate `a_idx == 0` when breaking early with `hanging_indent_px > 0.0`.
2. Sanitize `line_width`, `hanging_indent_px`, and item widths/stretch/shrink/penalties to finite non-negative values (with a finite upper bound), and add `if !total_d.is_finite() { continue; }`.
3. In `position_broken_line`, append every contiguous `Glue` between `bl.item_range.end` and the next line's `item_range.start`.
4. Pass `normalized_coords` via `LocationRef` into a cached hyphen-metrics helper and query the atom at `idx - 1` (immediately preceding each break point).

---

### TYPO-08 [P1]: Inner-loop heap allocations violating `AGENTS.md` rule 5, multi-MB `.to_vec()` copies, and ABA raw-pointer keys

Files:
- `crates/folio-typo/src/layout.rs:341, 479, 537-538, 651-657, 674-682, 766, 792, 876, 892, 907, 927, 936-941, 949-952, 973, 995, 1414`
- `crates/folio-typo/src/knuth_plass.rs:106-117, 159-161, 178, 269`
- `crates/folio-typo/src/optical_margin.rs:216, 225`
- `crates/folio-typo/src/atlas.rs:39, 70`

`AGENTS.md` rule 5 requires keeping per-word and per-line inner loops allocation-free. `layout.rs` violates this rule across every stage of paragraph shaping:

1. Per-cluster heap allocation (`layout.rs:674-682`):

```rust
let glyphs: Vec<RawGlyph> = cluster
    .glyphs()
    .map(|g| RawGlyph {
        id: g.id,
        x_offset: g.x,
        y_offset: g.y,
        advance: g.advance,
    })
    .collect();
```

where

- `cluster` = one shaped grapheme cluster (typically 1 glyph).
- `glyphs` = freshly allocated heap `Vec<RawGlyph>` created for every character in the paragraph.

2. Per-word deep clones (`layout.rs:766, 792, 892, 907, 927, 973, 995`): `BoxPayload` owns `atoms: Vec<ShapedAtom>`. Every emitted word, syllable, space box, or inline box calls `.to_vec()` or `vec![atom.clone()]`, which clones every `ShapedAtom`, allocates a second `Vec<RawGlyph>` per character, and increments `Arc<Vec<u8>>` reference counts for every character.

3. Per-word hyphenation allocations and SFNT reparsing (`layout.rs:876, 936-941, 949-952, 1000-1006`): every hyphenatable word allocates `breaks: Vec<usize>`, allocates a second `abs_breaks: Vec<usize>`, and calls `lookup_hyphen_glyph`, which re-parses `skrifa::FontRef::from_index` (`head`, `cmap`, `hmtx`) on every word.

4. Per-hard-line allocations (`layout.rs:479, 537-538`): `shape_with_parley` allocates two `String`s (`primary_family`, `code_family`) per hard line, and `clip_runs_to_slice` allocates a `Vec<StyledRun>` even when the paragraph has no `\n`.

5. Full-font `.to_vec()` heap copies and ABA raw-pointer keys (`layout.rs:651-657`, `optical_margin.rs:225`, `atlas.rs:70`):

```rust
let font_data_ref = run.font();
let ptr = font_data_ref.data.as_ref().as_ptr() as usize;
let font_arc = self
    .blob_cache
    .entry(ptr)
    .or_insert_with(|| Arc::new(font_data_ref.data.as_ref().to_vec()))
    .clone();
```

where

- `font_data_ref` = `parley::FontData` whose `.data` field is already a zero-copy `fontique::Blob<u8>` with a unique monotonic `Blob::id()`.
- `ptr` = raw virtual address of the underlying byte slice, used as the key in `blob_cache`, `OpticalMarginCache` (`optical_margin.rs:225`), and `GlyphKey` (`atlas.rs:70`).

Calling `.to_vec()` copies entire 15 to 30 MB CJK or emoji font files onto the heap inside every `ParagraphLayoutEngine` instance (UI, convergence worker, block rasterizer), defeating zero-copy `FontBytes` and never evicting `blob_cache`. Keying caches by raw memory address `as_ptr() as usize` creates an ABA hazard if a temporary font buffer is freed and a different font is allocated at the same address.

6. `para_cache` hash collision on inline objects (`layout.rs:1414`): `hash_projection_key` hashes only `r.object.is_some()`, so two paragraphs with different inline math expressions (`$x$` vs `$y$`) and identical placeholder text collide on the same `u64` map key and evict each other.

Concrete fix:

1. Replace `Arc<Vec<u8>>` on `PositionedGlyph` and `ShapedAtom` with `fontique::Blob<u8>` (zero-copy `Arc` clone, no `blob_cache`, no `.to_vec()`), and key `OpticalMarginCache` and `GlyphKey` by `Blob::id()` instead of raw pointers.
2. Store all `RawGlyph`s in one flat `Vec<RawGlyph>` per hard line with `Range<u32>` on `ShapedAtom`, and store `Range<usize>` into `&[ShapedAtom]` in `BoxPayload` instead of cloning `Vec<ShapedAtom>`.
3. Reuse scratch buffers on `ParagraphLayoutEngine` for `atoms`, `kp_items`, `breakpoints`, and `dp` tables, cache hyphen `(gid, adv)` by `(BlobId, font_index, size_q, coords)`, and avoid `String`/`Vec` allocations in `shape_with_parley` and single-line `clip_runs_to_slice`.
4. Hash the `InlineObject` variant and payload (such as `tex` or image path) in `hash_projection_key`.

---

### TYPO-09 [P0]: `GlyphAtlas::clear()` leaves stale GPU VRAM and oversized outline glyphs wipe the atlas every frame

Files:
- `crates/folio-typo/src/atlas.rs:191-197, 462-474`
- Consumer context: `crates/folio-ui/src/wgpu_doc.rs:232-269`, `crates/folio-ui/src/render_list/prose.rs:556-570`

1. `GlyphAtlas::clear()` drops dirty regions (`atlas.rs:191-197`):

```rust
pub fn clear(&mut self) {
    Arc::make_mut(&mut self.pixels).fill(0);
    self.allocator.clear();
    self.cache.clear();
    self.dirty.clear();
    self.epoch = self.epoch.wrapping_add(1);
}
```

where

- `self.pixels` = CPU-side RGBA8 atlas buffer, zeroed on clear.
- `self.dirty` = list of dirty rectangles drained by `wgpu_doc.rs:264` (`atlas.take_dirty_regions()`) for incremental GPU texture uploads.
- `self.epoch` = monotonic reset counter.

In `crates/folio-ui/src/wgpu_doc.rs:240-268`, `upload_dirty_atlas` uploads the full atlas texture only once (`!self.uploaded_full_once`), and on every later frame uploads only `atlas.take_dirty_regions()` without checking `atlas.epoch()`. Because `clear()` calls `self.dirty.clear()` without queueing a full-atlas dirty region, GPU VRAM retains stale glyphs outside newly packed tiles. Furthermore, when `clear()` fires mid-frame (more likely at 2x HiDPI where glyphs take 4x area), `emit_static_block_quads` (`prose.rs:556-570`) retries only the current block. Quads already emitted by earlier blocks in the same frame keep stale UVs that now sample overwritten or blank atlas slots.

2. Missing oversized-glyph guard in `pack_rendered_mask` (`atlas.rs:462-474`):

```rust
let gw = mask.width;
let gh = mask.height;
let alloc_w = gw as i32 + ATLAS_PAD * 2;
let alloc_h = gh as i32 + ATLAS_PAD * 2;
let alloc = self
    .allocator
    .allocate(size2(alloc_w, alloc_h))
    .or_else(|| {
        self.clear();
        self.allocator.allocate(size2(alloc_w, alloc_h))
    })?;
```

where

- `gw`, `gh` = rasterized glyph bitmap width and height in physical pixels.
- `alloc_w`, `alloc_h` = padded allocation dimensions requested from `etagere::AtlasAllocator`.

Unlike `pack_color_rgba` (`atlas.rs:420-422`), `pack_rendered_mask` does not reject `alloc_w > self.width as i32 || alloc_h > self.height as i32` before calling `allocator.allocate`. A single oversized glyph (for example, a tall scaled math delimiter at 2x HiDPI) fails allocation, calls `self.clear()` wiping the entire atlas, fails again, and returns `None`. Every subsequent frame containing that glyph wipes the entire atlas again.

Concrete fix:

1. At the top of `pack_rendered_mask`, return `None` immediately when `alloc_w > self.width as i32 || alloc_h > self.height as i32` (and use `checked_add` or `u32` comparisons to avoid `i32` overflow).
2. In `GlyphAtlas::clear()`, push `AtlasDirtyRegion { x: 0, y: 0, width: self.width, height: self.height }` onto `self.dirty`, and in `pack_rendered_mask` / `pack_color_rgba` skip pushing small dirty rects if a full-atlas dirty rect is already queued.
3. In `wgpu_doc.rs`, track `uploaded_epoch: Option<u64>` and upload the full texture whenever `uploaded_epoch != Some(atlas.epoch())`. In `render_list`, retry the whole frame pass if `atlas.epoch()` changes mid-frame.

---

### TYPO-10 [P1]: Color emoji atlas 4x duplication at HiDPI, missing `COLR`/`CPAL` and `Bgra`, and unguarded resize

Files:
- `crates/folio-typo/src/atlas.rs:64-79, 217-219, 359-409`

In `try_rasterize_bitmap_glyph`:

```rust
let target_px = key.font_size_px().max(4.0);
let bitmap = strikes.glyph_for_size(SkrifaSize::new(target_px), gid)?;
let BitmapData::Png(png_bytes) = bitmap.data else {
    return None;
};
let decoded =
    image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png).ok()?;
let rgba = decoded.to_rgba8();
let ppem_y = bitmap.ppem_y.max(1.0);
let scale = target_px / ppem_y;
let dst_w = ((rgba.width() as f32) * scale).round().max(1.0) as u32;
let dst_h = ((rgba.height() as f32) * scale).round().max(1.0) as u32;
let resized = if rgba.width() == dst_w && rgba.height() == dst_h {
    rgba
} else {
    image::imageops::resize(&rgba, dst_w, dst_h, FilterType::Lanczos3)
};
```

where

- `key` = `GlyphKey` including `subpixel_x_bin` in `0..=3`.
- `bitmap` = `skrifa::bitmap::BitmapGlyph` selected from `BitmapStrikes`.
- `ppem_y` = vertical pixels-per-em of the selected bitmap strike.
- `dst_w`, `dst_h` = target physical bitmap width and height in pixels.

Four concrete defects:

1. 4x atlas bloat and CPU waste on color emoji: `GlyphKey::from_position` splits every glyph into 4 `subpixel_x_bin` keys, yet `try_rasterize_bitmap_glyph` ignores `subpixel_x_bin`. Every color emoji gets PNG-decoded, `Lanczos3`-resized, and packed up to 4 identical times. Combined with 4x pixel area at 2x HiDPI, emoji consume 16x atlas space compared to 1x single-bin packing and accelerate `GlyphAtlas::clear()` resets.
2. No `COLR`/`CPAL` color-glyph rasterization and no `BitmapData::Bgra` support: line 371 accepts only `BitmapData::Png`, and `GlyphAtlas` never calls `skrifa::color::ColorGlyphCollection`. Yet `linux_fonts.rs:408-414` explicitly ranks `COLR` fonts ahead of monochrome fonts as color emoji. Users with `COLR` v0/v1 emoji fonts (modern Noto Color Emoji COLR, Twemoji COLR, Segoe UI Emoji) get monochrome outlines or empty glyphs.
3. Unguarded resize before atlas bounds check: `image::imageops::resize` allocates and filters `dst_w * dst_h * 4` bytes before `pack_color_rgba` (`atlas.rs:420`) rejects bitmaps exceeding `self.width` or `self.height`.
4. Non-square strikes ignore `bitmap.ppem_x`: horizontal width and `inner_bearing_x` scale by `target_px / ppem_y` instead of `target_px / bitmap.ppem_x.max(1.0)`.

Concrete fix:

1. In `try_rasterize_bitmap_glyph`, check `self.cache` under `GlyphKey { subpixel_x_bin: 0, ..key }` and alias `key` (or normalize `subpixel_x_bin = 0` for bitmap/color glyphs before packing) so each emoji packs once per size.
2. Check `dst_w + (ATLAS_PAD as u32) * 2 > self.width || dst_h + (ATLAS_PAD as u32) * 2 > self.height` before calling `imageops::resize`.
3. Compute `scale_x = target_px / bitmap.ppem_x.max(1.0)` for `dst_w` and `inner_bearing_x`, and decode `BitmapData::Bgra` by swizzling BGRA to RGBA.
4. Implement `COLR`/`CPAL` color painting via `skrifa::color` (or remove `COLR` and `SVG ` from `has_color_table` in `linux_fonts.rs:408-413` until rasterization supports them, so `CBDT`/`sbix` color fonts win over unsupported `COLR` fonts).

---

### TYPO-11 [P0]: Unbounded recursion stack overflow (`SIGSEGV`) and math layout bugs in `math.rs`

Files:
- `crates/folio-typo/src/math.rs:256-299, 358-402, 557-704, 778-801, 839-1091`

1. Unbounded recursion in `TexParser` and `MathLayoutEngine` (`math.rs:358-402, 839-1091`):

```rust
fn parse_atom(&mut self) -> Option<MathNode> {
    ...
    match ch {
        '{' => {
            self.pos += 1;
            let inner = self.parse_until(&["}"]);
            ...
        }
        ...
        '\\' => self.parse_command(),
```

where

- `parse_until` calls `parse_atom`, which recursively calls `parse_until` on `{`, `\left`, `\begin`, and recursively calls `parse_atom` on `\frac`, `\sqrt`, `_`, and `^`.
- `MathLayoutEngine::layout_node` and `layout_seq` recursively traverse the resulting `MathNode` tree with no depth limit.

A document containing a few thousand nested `{`, `\frac{1}{...}`, or `\sqrt{...}` tokens overflows the call stack and crashes Folio with `SIGSEGV`.

2. Binary minus operator never receives spacing (`math.rs:778-801` vs `math.rs:900-906`):

```rust
// parse_atom (line 900):
'-' => {
    self.pos += 1;
    Some(MathNode::Char {
        ch: '−',
        italic: false,
    })
}

// is_spaced_operator (line 778):
fn is_spaced_operator(node: &MathNode) -> bool {
    matches!(
        node,
        MathNode::Char {
            ch: '+'
                | '-'
                | '='
                ...
```

where

- `'-'` = ASCII hyphen-minus (`U+002D`), always converted to `'−'` (`U+2212`) by `parse_atom`.
- `is_spaced_operator` = checks only ASCII `'-'`, never `'−'`.

Consequently, `$a - b$` never matches `is_spaced_operator` and renders with zero operator spacing.

3. Additional math defects:

- Per-node `MATH` table reparsing (`math.rs:369`): `layout_node` calls `ScaledMathConstants::read_from_font(font, font_size, display_style)` on every single AST node (every character) instead of computing constants once per `(font_size, display_style)`.
- Unvalidated `font_size` (`math.rs:256-299`): passing `NaN`, `Inf`, or `<= 0.0` caches invalid layouts and propagates `NaN` glyph coordinates.
- Silent dropping of root degree (`math.rs:980-984`): `\sqrt[3]{x}` skips `[3]` and renders as a square root.
- Misaligned tall delimiters and radicals (`math.rs:557-704`): `layout_delimited`, `layout_matrix`, and `layout_sqrt` scale `'('`, `')'`, and `'√'` by `font_size` at baseline `y = 0.0` without shifting them vertically to cover `body`'s descent or center on `axis_height`. `layout_matrix` (lines 697-703) also ignores `l_box` and `r_box` ascent/descent in its returned bounding metrics.

Concrete fix:

1. Enforce `const MAX_TEX_DEPTH: usize = 64` in both `TexParser` and `MathLayoutEngine::layout_node` (treating excess nesting as flat text).
2. Add `'−'` (`U+2212`) to `is_spaced_operator`.
3. Clamp `font_size` to finite positive bounds at the entry of `layout_cached`, pass `MathLayoutCtx` down recursive calls (recomputing `ScaledMathConstants` only when `font_size` or `display_style` changes), render optional `[n]` indices on `MathNode::Sqrt`, and shift stretched delimiters vertically so their ink midpoint aligns with `body`'s vertical midpoint (or use OpenType `MATH` `variants` glyph assembly).

---

### TYPO-12 [P1]: `block_raster.rs` breaks LaTeX matrices, silently clips canvases, and omits inline math in table cells

Files:
- `crates/folio-typo/src/block_raster.rs:91-99, 188-218, 499-511, 564-575, 596-628`

1. `split_math_lines` splits `\\` inside LaTeX matrices (`block_raster.rs:564-575`):

```rust
fn split_math_lines(tex: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    for raw_line in tex.split("\\\\") {
        for sub in raw_line.lines() {
            let trimmed = sub.trim();
            if !trimmed.is_empty() {
                lines.push(trimmed);
            }
        }
    }
    lines
}
```

where

- `tex` = raw display LaTeX string passed to `rasterize_math_png`.
- `tex.split("\\\\")` = unconditional split on every `\\`, ignoring `\begin{...}` and `\end{...}` environments.

Every multi-row matrix (`\begin{pmatrix} 1 & 2 \\ 3 & 4 \end{pmatrix}`) gets split into broken fragments (`\begin{pmatrix} 1 & 2` and `3 & 4 \end{pmatrix}`), destroying matrix rendering in Substack/PNG export.

2. Silent clipping at canvas bounds (`block_raster.rs:91-99, 501-511, 617-628`):

- `rasterize_styled_table_png` fits `effective_scale` only against `MAX_CANVAS_H_PX` (`4096`), never `MAX_CANVAS_W_PX` (`2048`). With `max_width_pt = 960.0` and `scale = 3.0`, `total_w_pt * scale = 2880 px`, which `CpuCanvas::new` silently truncates to `2048 px`, clipping the rightmost columns.
- `rasterize_math_png` does not clamp scale against `MAX_CANVAS_W_PX` or `MAX_CANVAS_H_PX` at all, silently clipping tall multi-line equations at `4096 px`.

3. Table cells drop inline math and text decorations (`block_raster.rs:188-218`):

`CpuCanvas::draw_paragraph` iterates `line.glyphs` and ignores `line.inline_boxes`. Any inline `$math$` expression inside a Markdown table cell leaves an empty blank gap in the exported PNG.

Concrete fix:

1. Scan `tex` tracking `\begin{...}` / `\end{...}` depth and split on `\\` only at nesting depth `0`.
2. Compute `effective_scale = opts.scale.min(MAX_CANVAS_W_PX as f32 / total_w_pt).min(MAX_CANVAS_H_PX as f32 / total_h_pt)` in both `rasterize_styled_table_png` and `rasterize_math_png`, returning `Err` if `effective_scale < 1.0`.
3. In `CpuCanvas::draw_paragraph`, render `line.inline_boxes` (dispatching `InlineObject::Math` through `MathLayoutEngine` and `draw_math_layout`).

---

### TYPO-13 [P2]: `SharedBlockCache` `O(N)` write-lock spin, silent lock-poisoning recovery, and `full_limit == 0` inconsistency

Files:
- `crates/folio-typo/src/block_cache.rs:284, 353-380, 435-446, 580-614`

1. `O(N)` write-lock scan when full of `Full` entries (`block_cache.rs:364`):

```rust
if inner.entries.len() >= self.shaped_limit && !self.evict_shaped_quarter(&mut inner, false)
{
    return;
}
```

where

- `inner.entries.len()` = current total cached entries (up to `shaped_limit`, default `8,192`).
- `self.evict_shaped_quarter(&mut inner, false)` = acquires the exclusive write lock and iterates all entries to build a candidate vector, skipping `Full` entries.

When `full_limit == shaped_limit` (valid per `with_limits`) and every slot holds a `Full` entry (`inner.full_count >= self.shaped_limit`), every single `insert_worker_shaped` call scans all `shaped_limit` entries under the exclusive write lock, finds zero candidates, and returns.

2. Silent poison recovery (`block_cache.rs:284` and all lock sites): every `read()` and `write()` calls `.unwrap_or_else(|e| e.into_inner())`. If a thread panics while mutating `inner.entries` and `inner.full_count`, subsequent callers continue using a corrupted `CacheInner` where `inner.full_count -= 1` can panic on underflow.

3. `promote_full` with `full_limit == 0` (`block_cache.rs:435-446`): `inner.entries.entry(key).or_insert_with(...)` does not update `last_used` or `ui_touched` when `key` already exists, diverging from `promote_shaped` (`lines 392-396`).

Concrete fix:

1. Check `if inner.full_count >= self.shaped_limit { return; }` before calling `evict_shaped_quarter(&mut inner, false)`.
2. In the `full_limit == 0` branch of `promote_full`, update `last_used` and `ui_touched` on existing entries.
3. On a poisoned write lock, either propagate the panic (per `AGENTS.md` contract rule: a failed invariant is a bug, never catch to recover) or clear `inner.entries` and reset `inner.full_count = 0` before continuing.

---

### TYPO-14 [P1]: `next_unit_keep_lines` orphans `SceneHeading`/`Shot` at page bottoms and `Transition` orphans at page tops

Files:
- `crates/folio-typo/src/screenplay_pdf/paginator.rs:394-423, 581-625, 645, 736, 783`

`next_unit_keep_lines` estimates how many lines a heading must reserve for the following unit:

```rust
fn next_unit_keep_lines(next: Option<&PaginationUnit>) -> usize {
    let Some(unit) = next else {
        return 0;
    };
    match unit {
        PaginationUnit::HeadingLike { kind, lines } => {
            let gap = if *kind == ScriptElementKind::SceneHeading {
                2
            } else {
                1
            };
            gap + lines.len().min(2)
        }
        PaginationUnit::Action { lines } | PaginationUnit::Transition { lines } => {
            1 + lines.len().min(2)
        }
        PaginationUnit::DialogueTurn { lines, .. } => {
            let char_n = lines
                .iter()
                .take_while(|l| l.kind == ScriptElementKind::Character)
                .count();
            let body_n = lines.len().saturating_sub(char_n);
            1 + char_n + body_n.min(2)
        }
        PaginationUnit::DualDialogue {
            left_lines,
            right_lines,
        } => 1 + left_lines.len().max(right_lines.len()).min(3),
    }
}
```

where

- `next` = the single immediately following `PaginationUnit` (`units.get(idx + 1)`).
- Return value = number of rows (including leading blank line) reserved after a `SceneHeading` or `Shot` in `paginate_heading_like` (`line 594`).

Four concrete cases violate strict keep-with-next and orphan `SceneHeading` or `Shot` at the bottom of the page:

1. `SceneHeading` followed by a 3-line `Action` (e.g., at `row = 49` on 55-line US Letter): `next_unit_keep_lines` returns `1 + 2 = 3`. `SceneHeading` fits (`49 + 2 + 1 + 3 = 55 <= 55`) and prints at `row = 51` (`row` becomes `52`). Then `paginate_action` runs with `avail = 55 - 53 = 2` and `remaining.len() = 3`. Line 645 (`let can_split = avail >= 2 && remaining.len() >= 4`) is `false`, so `paginate_action` calls `self.start_new_page()` and leaves `SceneHeading` completely orphaned at the bottom of page 1.
2. `SceneHeading` followed by a `DialogueTurn` with `>= 3` dialogue lines: `next_unit_keep_lines` returns `1 + 1 + 2 = 4` (`avail = 3` for the turn). Then `paginate_dialogue_turn` calls `find_clean_dialogue_split(&slice, avail = 3)`. Line 783 (`if avail < 4`) immediately returns `None` because splitting requires at least `Character(1) + Dialogue(2) + (MORE)(1) = 4` rows. The entire `DialogueTurn` jumps to the next page, leaving `SceneHeading` orphaned at the bottom.
3. `SceneHeading` followed by a `DualDialogue` taller than 3 lines: `next_unit_keep_lines` returns `1 + 3 = 4`, but `paginate_dual_dialogue` (`line 736`) never splits Dual Dialogue when `self.row > 0` and jumps the entire block to the next page, leaving `SceneHeading` orphaned.
4. Chained `SceneHeading` -> `Shot` -> `Action`: `next_unit_keep_lines` looks ahead only one unit (`units.get(idx + 1)`), so `SceneHeading` can fit with `Shot`, only for `Shot` to push to the next page because `Action` does not fit.

Separately, `paginate_transition` (`paginator.rs:609-625`) pushes a `Transition` (such as `CUT TO:`) onto row 0 of a new page whenever it overflows the bottom margin, violating standard screenplay pagination where a transition must not appear orphaned at the top of a page.

Concrete fix:

Compute `min_keep_lines(units: &[PaginationUnit], idx: usize, max_lines: usize) -> usize` from the exact same split rules used by each paginator method:

- `Action`: if `lines.len() <= 3`, `1 + lines.len()`, else `1 + 2`.
- `DialogueTurn`: if `find_clean_dialogue_split(lines, min_avail)` can succeed, `1 + min_split_avail` (the smallest `avail` where `find_clean_dialogue_split` returns `Some`, at least `4` for `char_n + 2 + 1`), else `1 + lines.len()` (clamped to `max_lines`).
- `DualDialogue`: `1 + left.len().max(right.len())` (clamped to `max_lines`) unless Dual Dialogue supports splitting.
- `HeadingLike`: `gap + lines.len() + min_keep_lines(units, idx + 1, max_lines)`.
- For `Transition`: check ahead from the preceding unit (or reserve 1 blank + transition lines when keeping the final 2 lines of the preceding Action/Dialogue with the Transition so `Transition` never lands alone at row 0).

---

### TYPO-15 [P1]: PDF export corrupts Unicode and 19 WinAnsi characters into `'?'`, skips subsetting, and fails to guard CFF `.otf` fonts

Files:
- `crates/folio-typo/src/screenplay_pdf/pdf_encode.rs:71-92, 125, 188-246, 315-355`

1. Silent character destruction in `write_pdf_escaped_winansi` (`pdf_encode.rs:71-92`):

```rust
fn write_pdf_escaped_winansi(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\x20'..='\x7E' => out.push(ch),
            '\u{2018}' => out.push_str("\\221"),
            '\u{2019}' => out.push_str("\\222"),
            '\u{201C}' => out.push_str("\\223"),
            '\u{201D}' => out.push_str("\\224"),
            '\u{2013}' => out.push_str("\\226"),
            '\u{2014}' => out.push_str("\\227"),
            '\u{2026}' => out.push_str("\\205"),
            '\u{00A0}'..='\u{00FF}' => {
                let b = ch as u8;
                let _ = write!(out, "\\{b:03o}");
            }
            _ => out.push('?'),
        }
    }
}
```

where

- `s` = UTF-8 text segment from a screenplay line or title-page field.
- `out` = PDF 1.4 literal string inside a content stream referencing `/Encoding /WinAnsiEncoding`.

Three encoding bugs follow directly:

- Nineteen standard Windows-1252 (`0x80..=0x9F`) characters are missing and turn into `'?'`: `'€'` (`\200`), `'‚'` (`\202`), `'ƒ'` (`\203`), `'„'` (`\204`), `'†'` (`\206`), `'‡'` (`\207`), `'ˆ'` (`\210`), `'‰'` (`\211`), `'Š'` (`\212`), `'‹'` (`\213`), `'Œ'` (`\214`), `'Ž'` (`\216`), `'•'` (`\225`), `'˜'` (`\230`), `'™'` (`\231`), `'š'` (`\232`), `'›'` (`\233`), `'œ'` (`\234`), and `'Ÿ'` (`\237`). French words like `cœur` or currency like `€50` export as `c?ur` and `?50`.
- Every Unicode character outside Windows-1252 (Polish, Czech, Turkish, Greek, Cyrillic, Arabic, Hebrew, CJK, combining marks, math symbols) is silently replaced with `'?'`, even though bundled Courier Prime includes Latin Extended-A and Cyrillic glyphs.
- Tabs (`'\t'`) and carriage returns (`'\r'`, common in CRLF files) are not normalized before wrapping and fall into `_ => out.push('?')`, printing literal `?` glyphs in the PDF.

2. Invalid `/FontFile2` embedding for CFF `.otf` fonts (`pdf_encode.rs:188-246, 326, 333`):

`extract_truetype_metrics` never checks `font.table_data(Tag::new(b"glyf")).is_some()`. Per the PDF 1.4 specification, `/Subtype /TrueType` with `/FontFile2` is valid only for TrueType (`glyf`) outlines. Passing a CFF `.otf` font embeds invalid bytes into `/FontFile2`, causing PDF viewers to reject or misrender the font.

3. No font subsetting and uncompressed page streams (`pdf_encode.rs:289-355, 416-423`): every used style embeds the complete Courier Prime TTF file (~200 to 400 KB raw per face) rather than a subset of used glyphs, and page content streams are emitted uncompressed.

Concrete fix:

1. Immediate fix: map all 27 defined Windows-1252 `0x80..=0x9F` code points, strip `'\r'` and expand `'\t'` to spaces before wrapping, and reject fonts without a `glyf` table in `extract_truetype_metrics`.
2. Full Unicode fix: emit PDF Type0 + `CIDFontType2` fonts with `/Encoding /Identity-H`, glyph-ID hex strings (`<GGGG>`), a `/ToUnicode` CMap stream for copy/paste, TTF subsetting (with a 6-letter `ABCDEF+` tag prefix), and `/FlateDecode` on page content streams.

---

### TYPO-16 [P1]: `(MORE)`/`(CONT'D)` dialogue splitting defects and A4 margin overflow

Files:
- `crates/folio-typo/src/screenplay_pdf/paginator.rs:321-349, 681-768, 782-806`
- `crates/folio-typo/src/screenplay_pdf/mod.rs:280-285`

1. Unparsed and unwrapped `(CONT'D)` cue (`paginator.rs:758-768`):

```rust
fn build_continuation_chunk(cue_base: &str, remaining: &[TurnLine]) -> Vec<TurnLine> {
    let mut next_chunk = Vec::with_capacity(remaining.len() + 1);
    if !cue_base.is_empty() {
        next_chunk.push(TurnLine {
            kind: ScriptElementKind::Character,
            line: WrappedLine::plain(append_contd_if_missing(cue_base), 0),
        });
    }
    next_chunk.extend_from_slice(remaining);
    next_chunk
}
```

where

- `cue_base` = raw unparsed text of the Character block (`turn_blocks[0].text.trim()`).
- `WrappedLine::plain(...)` = creates one single un-wrapped `StyledSegment` with `style = 0`.

When a dialogue turn splits across pages:

- Any inline Markdown in the Character cue (such as `**ALICE**` or `_ALICE_`) prints literal `**ALICE** (CONT'D)` on page 2 instead of styled bold/underlined text.
- Any Character cue whose length plus `" (CONT'D)"` exceeds `spec.char_chars` is never wrapped and overflows past the right page margin.

2. Parenthetical split defects (`paginator.rs:782-806` and `line 707`):

`find_clean_dialogue_split` requires `prev.kind == ScriptElementKind::Dialogue && next.kind == ScriptElementKind::Dialogue`. It refuses to split immediately BEFORE a `Parenthetical` (which is a legal, clean split keeping `(beat)` attached to its following dialogue on the next page). Worse, on a long monologue alternating 1-line dialogue and parentheticals (> 55 lines), `find_clean_dialogue_split` returns `None`, and the fallback branch (`line 707`) splits blindly at `avail - 1`, which can leave an orphaned `(Parenthetical)` followed by `(MORE)` at the bottom of the page.

3. Multi-page Dual Dialogue drops `(MORE)` and `(CONT'D)` (`paginator.rs:730-755`):

If a Dual Dialogue pair exceeds `lines_per_page`, lines 742-744 call `self.start_new_page()` mid-speech without emitting `(MORE)` at the bottom or `(CONT'D)` character cues at the top of the next page.

4. A4 right-margin overflow (`mod.rs:280-282`):

`body_chars` and `char_chars` use `.round()` instead of `.floor()`. On A4 (`width_pt = 595.28`, `body_w = 415.28`), `415.28 / 7.2 = 57.68` rounds up to `58` chars (`417.6 pt > 415.28 pt`), and `char_chars` rounds up to `36` chars (`259.2 pt > 256.88 pt`), overflowing the 1.0 in right margin by `2.32 pt`.

Concrete fix:

1. In `build_continuation_chunk`, pass `spec.char_chars`, run `parse_pdf_inlines(&append_contd_if_missing(cue_base), 0)`, and wrap with `wrap_styled_segments(..., spec.char_chars)`.
2. In `find_clean_dialogue_split`, permit splits where `prev.kind == Dialogue && matches!(next.kind, Dialogue | Parenthetical)` (still forbidding splits immediately after `Parenthetical` or `Character`) with `dial_before >= 2 && dial_after >= 2`. In the forced fallback at `row == 0`, back up by 1 line if `slice[take - 1].kind == Parenthetical`.
3. Add `(MORE)` / `(CONT'D)` continuation support to `paginate_dual_dialogue` when `total > lines_per_page`.
4. Change `.round()` to `.floor()` in `PageLayoutSpec::new` (`mod.rs:280, 282`).

---

### TYPO-17 [P1]: `ScreenplayPaginationWorker` busy-spin / zombie livelock, un-cancellable scans, and dropped first publish

Files:
- `crates/folio-typo/src/screenplay_pdf/worker.rs:84-90, 101-134, 155-235`
- `crates/folio-typo/src/screenplay_pdf/mod.rs:180-209`

1. Busy-spin and infinite zombie-thread livelock (`worker.rs:123-133, 165-185, 201, 229-233`):

```rust
// on_document_event (line 123):
let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
...
if self.tx.send(PaginationCommand::Compute(req)).is_err() {
    self.completed_seq.store(seq, Ordering::Release);
}

// run_pagination_loop (line 165):
loop {
    if pending_by_doc.is_empty() {
        let Ok(first) = rx.recv() else {
            break;
        };
        ...
    }
    while let Ok(more) = rx.try_recv() {
        ...
    }
    ...
    let cancel = EvalCancelToken::when_neq(Arc::clone(&submitted_seq), max_seen_seq);
    if let Some(map) =
        compute_screenplay_page_breaks_cancellable(&req.snapshot, &opts, &cancel)
    {
        ...
    } else {
        pending_by_doc.insert(req.doc_id, req);
    }
}
```

where

- `submitted_seq` = atomic counter incremented before `tx.send(...)`.
- `max_seen_seq` = highest `seq` drained from `rx` by the worker thread so far.
- `pending_by_doc` = map of coalesced pending pagination requests per `doc_id`.

Two concurrency failures follow:

- Busy-spin window: if a sender increments `submitted_seq` and is descheduled before `tx.send`, the worker sees `max_seen_seq < submitted_seq`, immediately cancels `compute_screenplay_page_breaks_cancellable`, re-inserts `req` into `pending_by_doc`, skips `rx.recv()` because `!pending_by_doc.is_empty()`, sees `rx.try_recv()` empty, and spins at 100% CPU.
- Infinite zombie thread on drop: `while let Ok(more) = rx.try_recv()` does not distinguish `TryRecvError::Empty` from `TryRecvError::Disconnected`. If the `ScreenplayPaginationWorker` handle drops while `pending_by_doc` is non-empty and `submitted_seq != max_seen_seq` (for instance, if a sender panicked or dropped `tx` after incrementing `submitted_seq`), `rx.try_recv()` returns `Err(Disconnected)`, `pending_by_doc` stays non-empty, and the thread loops forever at 100% CPU.

2. Un-cancellable single-run pagination (`mod.rs:180-209`):

`compute_screenplay_page_breaks_cancellable` checks `cancel.is_cancelled()` only at the top of `for run in runs_ranges`. A pure screenplay document is a single contiguous run (`runs_ranges.len() == 1`). Neither `collect_visible_blocks_in_range`, `build_pagination_units_in_range`, nor `paginate_units` checks `cancel`, so edits on a large screenplay cannot abort an in-flight pass.

3. Dropped publication before `set_on_published` (`worker.rs:214-225`):

If an event completes before `set_on_published` registers a callback, lines 215-220 still store `arc_map` in `last_published` while `cb` is `None`. Later identical maps are suppressed by `prev.as_ref() != &map`. Separately, `set_paper_size` (`worker.rs:84-90`) updates the atomic without triggering repagination of open documents until a later edit arrives.

Concrete fix:

1. Match `rx.try_recv()` explicitly on `Ok(cmd)`, `Err(TryRecvError::Empty)` (break drain), and `Err(TryRecvError::Disconnected)` (exit worker loop immediately).
2. When `compute_screenplay_page_breaks_cancellable` returns `None` and `rx.is_empty()` while `submitted_seq.load(Acquire) != max_seen_seq`, block on `rx.recv()` (exiting on `Err`) to wait for the in-flight send instead of busy-spinning.
3. Pass `cancel: &EvalCancelToken` into `collect_visible_blocks_in_range`, `build_pagination_units_in_range`, and `paginate_units`, checking `(idx & 255) == 0 && cancel.is_cancelled()`.
4. Check `let Some(cb) = on_published.read().ok().and_then(|g| g.clone())` BEFORE updating `last_published`, and send a `RepaginateAll { seq, paper }` command from `set_paper_size` (or require callers to re-submit active snapshots).

---

### TYPO-18 [P2]: Parallel inline Markdown parser in `paginator.rs`, title-page overlaps, and canvas-vs-PDF heading spacing

Files:
- `crates/folio-typo/src/screenplay_pdf/paginator.rs:808-887, 892-1017`
- `crates/folio-typo/src/screenplay.rs:95-104`

1. Parallel ad-hoc inline parser (`paginator.rs:892-1017`, design source: `User`, parallel mechanism):

Instead of reusing `folio_core::parse_inlines` (already used by `screenplay.rs:249`), `paginator.rs` implements a second inline Markdown parser with four bugs:

- Intraword underscores break: `b'_' => find_delimited_span(text, i, "_")` has no word-boundary check, so `INT. FILE_NAME_HERE - NIGHT` turns into `INT. FILENAMEHERE - NIGHT` with `NAME` underlined and underscores removed.
- `O(N^2)` scanning on unmatched markers: every unmatched `*`, `_`, `<`, or `[` scans to the end of the string (`rest.find` / byte-by-byte loop in `find_html_underline`).
- Unbounded recursion: `parse_inlines_into` (`line 1006`) recurses without a depth cap on nested spans (`[[[[...](x)](x)`).
- Strikethrough (`~~text~~`, lines 986-989) strips `~~` markers with `add_style = 0` without rendering strike lines.

2. Unwrapped title-page footer overlaps (`paginator.rs:845-884`):

`contact` (bottom-left) and `draft`/`date` (bottom-right) are emitted verbatim without wrapping to half-width columns. Long values overflow the margins, collide horizontally on the same `y` baseline, or collide vertically with a long centered title/subtitle/author stack.

3. Canvas-vs-PDF `SceneHeading` spacing divergence (`screenplay.rs:97` vs `paginator.rs:587-606`):

`script_vertical_spacing_lines(ScriptElementKind::SceneHeading)` returns `(2.0, 1.0)` on canvas, and `Action` returns `(1.0, 0.0)`. Between a `SceneHeading` and `Action`, canvas layout inserts `1.0 + 1.0 = 2.0` blank lines, whereas `paginator.rs` (and standard screenplay formatting) inserts 1 blank line after a `SceneHeading`.

Concrete fix:

1. Build `Vec<StyledSegment>` from `folio_core::parse_inlines` so PDF export and canvas rendering share one authoritative inline Markdown parser (and cap nesting depth).
2. Wrap title-page `contact` to `(body_chars / 2).saturating_sub(2)` on the left, wrap `draft`/`date` to the same width on the right, and clamp the centered stack bottom above the footer top.
3. Change `script_vertical_spacing_lines(ScriptElementKind::SceneHeading)` bottom spacing to `0.0` (matching `paginator.rs` where the following element supplies its 1-line top spacing) or reconcile both to one shared spacing function.

---

### TYPO-19 [P3]: Minor edge cases and convention notes

Files:
- `crates/folio-typo/src/screenplay_pdf/pdf_encode.rs:369-371`
- `crates/folio-typo/src/layout.rs:1370-1374`
- `crates/folio-typo/src/atlas.rs:156, 185, 288-292`

1. Body page 1 number header (`pdf_encode.rs:370`): Folio prints `"1."` in the top-right header of body page 1 (explicitly asserted by `crates/folio-typo/tests/screenplay_pdf.rs:288-354`). Standard WGA/Nicholl/Fountain screenplay convention omits the page number on body page 1 and starts numbering on page 2 (`"2."`). Adding `pub show_first_page_number: bool` to `ScreenplayPdfOptions` supports industry-standard output without breaking existing callers.
2. `PositionedLine::width` double-counts `hanging_indent_px` (`layout.rs:1370-1374`): for non-centered lines (`x_origin = line_indent`), `line_width = assembler.x + left_hang = line_indent + content_w`, while for centered lines `line_width = content_w`. Any caller computing the right edge as `line.x_origin + line.width` double-counts `line_indent`. Set `line_width = content_w` uniformly.
3. `zeno 0.3.3` workaround fragility (`atlas.rs:288-292`): `placement_top: placement.top + placement.height as i32` patches an upstream `zeno 0.3.3` bug while `Cargo.toml:79` specifies `zeno = "0.3"`. A future `zeno 0.3.4` fix would silently shift every glyph vertically by its height. Pin `zeno = "=0.3.3"` until upstream is upgraded and verified against `tests/math_and_atlas.rs:159-203`.
4. Doc-comment mismatch (`atlas.rs:156` vs `atlas.rs:185`): `GlyphAtlas::new` sets `stem_darkening: 0.26`, while `set_stem_darkening`'s doc comment says `(default 0.18)`. Update the doc comment to `0.26`.
