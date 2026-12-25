//! Shared three-state progressive block cache (`NotCached -> Shaped -> Full`) and single
//! source of truth for per-block effective typography across the UI renderer and offscreen
//! convergence worker.
//!
//! # Invariants (`SharedBlockCache::check_invariants`)
//!
//! - `entries.len() <= shaped_limit`.
//! - `full_count == entries.values().filter(|e| e.full.is_some()).count()`.
//! - `full_count <= full_limit <= shaped_limit`.
//! - Every `Full` entry also carries valid `Shaped` data (`projection` and `layout`).
//! - Shaped-only promotions (`insert_worker_shaped` and `promote_shaped`) never downgrade an
//!   existing `Full` entry back to `Shaped`.
//! - Offscreen worker inserts (`insert_worker_shaped`) never evict a `Full` entry.

use crate::knuth_plass::AlignmentMode;
use crate::layout::{BaseFontSlant, PositionedParagraph, TypographyConfig};
use crate::screenplay::{script_block_height, script_block_typography};
use folio_core::{BlockData, DisplayProjection};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Default maximum number of blocks kept in `Shaped` (or `Full`) state.
/// Covers an entire 200,000+ word manuscript (~2,700 blocks) with headroom.
pub const DEFAULT_SHAPED_LIMIT: usize = 8_192;

/// Default maximum number of blocks retaining `Full` render payloads (block-local GPU quads).
/// Excess `Full` entries demote back to `Shaped` without discarding shaping.
pub const DEFAULT_FULL_LIMIT: usize = 512;

/// Horizontal text indent in logical pixels for `BlockData::Quote`.
pub const QUOTE_INDENT_PX: f32 = 36.0;

/// Desktop horizontal canvas margin (each side) in logical pixels at widths `>= 680 px`.
pub const DESKTOP_HORIZONTAL_MARGIN_PX: f32 = 48.0;

/// Mobile horizontal canvas margin (each side) in logical pixels at widths `<= 320 px`.
pub const MOBILE_HORIZONTAL_MARGIN_PX: f32 = 16.0;

/// Returns the fluid horizontal prose margin (each side) in logical pixels for `viewport_width`:
/// `48.0 px` for `>= 680 px`, scaling linearly down to `16.0 px` at `<= 320 px`.
pub fn responsive_horizontal_margin_px(viewport_width: f32) -> f32 {
    if !viewport_width.is_finite() || viewport_width >= 680.0 {
        return DESKTOP_HORIZONTAL_MARGIN_PX;
    }
    if viewport_width <= 320.0 {
        return MOBILE_HORIZONTAL_MARGIN_PX;
    }
    let t = (viewport_width - 320.0) / (680.0 - 320.0);
    (MOBILE_HORIZONTAL_MARGIN_PX
        + t * (DESKTOP_HORIZONTAL_MARGIN_PX - MOBILE_HORIZONTAL_MARGIN_PX))
        .floor()
}

/// Returns the centered horizontal prose origin `margin_x` for `viewport_width` and `measure_px`.
pub fn responsive_centered_margin_x(viewport_width: f32, measure_px: f32) -> f32 {
    ((viewport_width - measure_px) * 0.5).max(responsive_horizontal_margin_px(viewport_width))
}

/// Returns the symmetric horizontal quote indent (each side) for `measure_px`, keeping
/// `QUOTE_INDENT_PX` (`36.0`) at `>= 340 px` and scaling smoothly down to `14.0 px` on narrow
/// phone widths so block quotes never crush line width.
pub fn effective_quote_indent_px(measure_px: f32) -> f32 {
    if !measure_px.is_finite() || measure_px >= 340.0 {
        return QUOTE_INDENT_PX;
    }
    let t = ((measure_px - 200.0) / (340.0 - 200.0)).clamp(0.0, 1.0);
    14.0 + t * (QUOTE_INDENT_PX - 14.0)
}

/// Horizontal text indent in logical pixels for `BlockData::BulletItem`.
pub const BULLET_INDENT_PX: f32 = 22.0;

/// Horizontal text indent in logical pixels for `BlockData::NumberedItem`.
pub const NUMBERED_INDENT_PX: f32 = 26.0;

/// Inner horizontal padding (each side) of a rendered GFM callout box in logical pixels.
pub const CALLOUT_PAD_X_PX: f32 = 14.0;

/// Vertical offset from a GFM callout block's top edge to its body prose origin in logical pixels.
pub const CALLOUT_HEADER_H_PX: f32 = 34.0;

/// Inner bottom padding inside a rendered GFM callout box in logical pixels.
pub const CALLOUT_BOTTOM_PAD_PX: f32 = 12.0;

/// Vertical gap below a rendered GFM callout box before the next block in logical pixels.
pub const CALLOUT_BLOCK_GAP_PX: f32 = 12.0;

/// Computes the total block height (box + bottom gap) for a GFM callout given its shaped body.
pub fn callout_total_height(laid: &PositionedParagraph, font_size_px: f32) -> f32 {
    let body_h = (laid.total_height - laid.paragraph_gap_px).max(font_size_px * 1.45);
    CALLOUT_HEADER_H_PX + body_h + CALLOUT_BOTTOM_PAD_PX + CALLOUT_BLOCK_GAP_PX
}

/// Single source of truth for converting a shaped `PositionedParagraph` into total block height.
pub fn measured_prose_block_height(
    data: &BlockData,
    laid: &PositionedParagraph,
    font_size_px: f32,
) -> f32 {
    match data {
        BlockData::Callout { .. } => callout_total_height(laid, font_size_px),
        BlockData::Script { kind, .. } => script_block_height(*kind, laid, font_size_px),
        _ => laid.total_height,
    }
}

/// Clamps the base document typography config to the active pane width and normalizes
/// `display_scale = 1.0` so both the UI renderer and the offscreen worker derive identical
/// line measures.
pub fn clamped_frame_typography(
    base_typo: &TypographyConfig,
    viewport_width: f32,
) -> TypographyConfig {
    let mut frame_typo = base_typo.clone();
    let margin = responsive_horizontal_margin_px(viewport_width);
    let avail = (viewport_width - 2.0 * margin).max(160.0);
    let mut clamped = base_typo.measure_px.min(avail);
    if viewport_width.is_finite()
        && viewport_width >= 2.0 * margin + 160.0
        && 2.0 * margin + clamped > viewport_width
    {
        clamped = f32::from_bits(clamped.to_bits().saturating_sub(1));
    }
    frame_typo.measure_px = clamped;
    frame_typo.display_scale = 1.0;
    frame_typo
}

/// Single source of truth deriving the effective `TypographyConfig` for prose-shaped blocks.
///
/// Returns `None` for non-prose blocks (`Divider`, `Code`, `Latex`, `Table`, `Image`) that
/// use dedicated frame renderers instead of prose `block_cache` entries.
pub fn effective_block_typography(
    data: &BlockData,
    frame_typo: &TypographyConfig,
) -> Option<TypographyConfig> {
    let mut cfg = frame_typo.clone();
    cfg.display_scale = 1.0;
    match data {
        BlockData::Text { .. } => Some(cfg),
        BlockData::Script { kind, .. } => Some(script_block_typography(frame_typo, *kind).0),
        BlockData::Heading { .. } => {
            cfg.alignment = frame_typo.heading_alignment.alignment_mode();
            Some(cfg)
        }
        BlockData::Quote { .. } => {
            let indent = effective_quote_indent_px(cfg.measure_px);
            cfg.measure_px = (cfg.measure_px - indent * 2.0).max(160.0);
            cfg.base_slant = BaseFontSlant::Italic;
            Some(cfg)
        }
        BlockData::Callout { .. } => {
            cfg.measure_px = (cfg.measure_px - CALLOUT_PAD_X_PX * 2.0).max(160.0);
            Some(cfg)
        }
        BlockData::BulletItem { .. } => {
            cfg.measure_px = (cfg.measure_px - BULLET_INDENT_PX).max(160.0);
            Some(cfg)
        }
        BlockData::NumberedItem { .. } => {
            cfg.measure_px = (cfg.measure_px - NUMBERED_INDENT_PX).max(160.0);
            Some(cfg)
        }
        BlockData::BibliographyEntry { .. } => {
            cfg.font_size_px = (cfg.font_size_px * 0.94).max(13.0);
            cfg.alignment = AlignmentMode::RaggedRight;
            cfg.hanging_indent_px = 28.0;
            Some(cfg)
        }
        BlockData::Divider
        | BlockData::DocumentMetadata(_)
        | BlockData::Code { .. }
        | BlockData::Latex { .. }
        | BlockData::Table { .. }
        | BlockData::Image { .. }
        | BlockData::Video { .. }
        | BlockData::Transclusion { .. } => None,
    }
}

fn canonical_f32_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0_f32.to_bits()
    } else {
        v.to_bits()
    }
}

/// Lossless, `Copy + Eq + Hash` mirror of all shaping fields in `TypographyConfig`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ExactTypographyKey {
    article_font: crate::fonts::ArticleFont,
    font_size_bits: u32,
    line_height_bits: u32,
    measure_bits: u32,
    alignment: AlignmentMode,
    heading_alignment: crate::knuth_plass::HeadingAlignment,
    flags: u8,
    hanging_indent_bits: u32,
    display_scale_bits: u32,
}

impl ExactTypographyKey {
    fn from_config(config: &TypographyConfig) -> Self {
        let flags = u8::from(config.enable_ligatures)
            | (u8::from(config.enable_hyphenation) << 1)
            | (u8::from(config.enable_hanging_punctuation) << 2)
            | (u8::from(config.base_slant == BaseFontSlant::Italic) << 3);
        Self {
            article_font: config.article_font,
            font_size_bits: canonical_f32_bits(config.font_size_px),
            line_height_bits: canonical_f32_bits(config.line_height_mult),
            measure_bits: canonical_f32_bits(config.measure_px),
            alignment: config.alignment,
            heading_alignment: config.heading_alignment,
            flags,
            hanging_indent_bits: canonical_f32_bits(config.hanging_indent_px),
            display_scale_bits: canonical_f32_bits(config.display_scale),
        }
    }
}

/// Deterministic hash of all fields in `TypographyConfig` that affect paragraph shaping.
pub fn hash_typography_config(config: &TypographyConfig) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ExactTypographyKey::from_config(config).hash(&mut h);
    h.finish()
}

/// Identity of one inactive block's shaped representation inside `SharedBlockCache`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockCacheKey {
    pub block_generation: u64,
    pub labels_epoch: u64,
    pub config_hash: u64,
    config: ExactTypographyKey,
}

impl Hash for BlockCacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.block_generation.hash(state);
        self.labels_epoch.hash(state);
        self.config_hash.hash(state);
    }
}

impl BlockCacheKey {
    /// Builds a cache key for one block generation, citation-label epoch, and effective typography.
    pub fn new(block_generation: u64, labels_epoch: u64, config: &TypographyConfig) -> Self {
        let exact = ExactTypographyKey::from_config(config);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        exact.hash(&mut h);
        Self {
            block_generation,
            labels_epoch,
            config_hash: h.finish(),
            config: exact,
        }
    }
}

/// Progressive caching state for one block key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockCacheStage {
    /// Entry is absent: neither shaping nor block-local quads are cached.
    NotCached,
    /// Projection, shaped paragraph, and height are cached; style-matched quads are not.
    Shaped,
    /// Projection, shaped paragraph, height, and style-matched block-local quads are cached.
    Full,
}

/// Read-lock lookup outcome returned to the UI renderer for one `(BlockCacheKey, style_key)`.
pub enum BlockCacheLookup<F> {
    /// Entry is absent; caller must shape and then emit `Full`.
    NotCached,
    /// Entry has `Shaped` data, either without `Full` yet or with a different style key.
    Shaped {
        projection: Arc<DisplayProjection>,
        layout: Arc<PositionedParagraph>,
    },
    /// Entry already holds `Full` data matching the requested style key.
    Full {
        projection: Arc<DisplayProjection>,
        layout: Arc<PositionedParagraph>,
        full: Arc<F>,
    },
}

/// Snapshot of occupancy and configured limits inside `SharedBlockCache`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockCacheStats {
    pub shaped_entries: usize,
    pub full_entries: usize,
    pub shaped_limit: usize,
    pub full_limit: usize,
}

/// Style-keyed render payload and shaped geometry promoted together into `SharedBlockCache`.
#[derive(Debug)]
pub struct FullBlockPayload<S, F> {
    pub style_key: S,
    pub projection: Arc<DisplayProjection>,
    pub layout: Arc<PositionedParagraph>,
    pub full: Arc<F>,
}

struct CacheEntry<S, F> {
    projection: Arc<DisplayProjection>,
    layout: Arc<PositionedParagraph>,
    full: Option<(S, Arc<F>)>,
    last_used: AtomicU64,
    full_last_used: AtomicU64,
    ui_touched: AtomicBool,
}

struct CacheInner<S, F> {
    entries: HashMap<BlockCacheKey, CacheEntry<S, F>>,
    full_count: usize,
}

/// Thread-safe three-state progressive block cache shared between the offscreen convergence
/// worker (`NotCached -> Shaped`) and the UI renderer (`NotCached | Shaped -> Full`).
///
/// The internal `RwLock` is only held for O(1) `HashMap` lookups and `Arc` pointer installs.
/// Text shaping, inline Markdown parsing, and glyph rasterization always run outside the lock.
pub struct SharedBlockCache<S, F> {
    inner: RwLock<CacheInner<S, F>>,
    clock: AtomicU64,
    shaped_limit: usize,
    full_limit: usize,
}

impl<S, F> Default for SharedBlockCache<S, F>
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    fn default() -> Self {
        Self::new()
    }
}

impl<S, F> SharedBlockCache<S, F>
where
    S: Eq + Copy + Send + Sync + 'static,
    F: Send + Sync + 'static,
{
    /// Creates a cache with `DEFAULT_SHAPED_LIMIT` (`8,192`) and `DEFAULT_FULL_LIMIT` (`512`).
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_SHAPED_LIMIT, DEFAULT_FULL_LIMIT)
    }

    /// Creates a cache with custom `shaped_limit` (clamped `>= 1`) and `full_limit` (clamped `<= shaped_limit`).
    pub fn with_limits(shaped_limit: usize, full_limit: usize) -> Self {
        let shaped_limit = shaped_limit.max(1);
        let full_limit = full_limit.min(shaped_limit);
        Self {
            inner: RwLock::new(CacheInner {
                entries: HashMap::with_capacity(shaped_limit.min(1024)),
                full_count: 0,
            }),
            clock: AtomicU64::new(0),
            shaped_limit,
            full_limit,
        }
    }

    fn next_tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }

    fn write_inner(&self) -> RwLockWriteGuard<'_, CacheInner<S, F>> {
        match self.inner.write() {
            Ok(guard) => guard,
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                guard.full_count = 0;
                guard.entries.clear();
                self.inner.clear_poison();
                guard
            }
        }
    }

    fn read_inner(&self) -> RwLockReadGuard<'_, CacheInner<S, F>> {
        loop {
            match self.inner.read() {
                Ok(guard) => return guard,
                Err(poisoned) => drop(poisoned),
            }
            drop(self.write_inner());
        }
    }

    /// Reports the current stage (`NotCached`, `Shaped`, or `Full`) for `key`.
    /// When `style_key` is `Some(s)`, returns `Full` only if the stored `Full` payload matches `s`.
    pub fn stage(&self, key: BlockCacheKey, style_key: Option<S>) -> BlockCacheStage {
        let guard = self.read_inner();
        match guard.entries.get(&key) {
            None => BlockCacheStage::NotCached,
            Some(entry) => match (&entry.full, style_key) {
                (Some((stored, _)), Some(expected)) if *stored == expected => BlockCacheStage::Full,
                (Some(_), None) => BlockCacheStage::Full,
                _ => BlockCacheStage::Shaped,
            },
        }
    }

    /// Non-touching read for the offscreen worker to reuse an existing `Shaped` height without
    /// marking the entry as UI-touched.
    pub fn peek_shaped(
        &self,
        key: BlockCacheKey,
    ) -> Option<(Arc<DisplayProjection>, Arc<PositionedParagraph>)> {
        let guard = self.read_inner();
        guard
            .entries
            .get(&key)
            .map(|e| (Arc::clone(&e.projection), Arc::clone(&e.layout)))
    }

    /// UI read-lock lookup for `Shaped` data (used by blocks with live selection/search overlays).
    /// Marks the entry UI-touched and updates its recency clock.
    pub fn lookup_shaped(
        &self,
        key: BlockCacheKey,
    ) -> Option<(Arc<DisplayProjection>, Arc<PositionedParagraph>)> {
        let guard = self.read_inner();
        let entry = guard.entries.get(&key)?;
        let tick = self.next_tick();
        entry.last_used.store(tick, Ordering::Relaxed);
        entry.ui_touched.store(true, Ordering::Relaxed);
        Some((Arc::clone(&entry.projection), Arc::clone(&entry.layout)))
    }

    /// UI read-lock lookup for `(key, style_key)`, returning `Full`, `Shaped`, or `NotCached`.
    /// Acquires only a shared read lock and marks any hit UI-touched.
    pub fn lookup(&self, key: BlockCacheKey, style_key: S) -> BlockCacheLookup<F> {
        let guard = self.read_inner();
        let Some(entry) = guard.entries.get(&key) else {
            return BlockCacheLookup::NotCached;
        };
        let tick = self.next_tick();
        entry.last_used.store(tick, Ordering::Relaxed);
        entry.ui_touched.store(true, Ordering::Relaxed);
        if let Some((stored_style, full)) = &entry.full
            && *stored_style == style_key
        {
            entry.full_last_used.store(tick, Ordering::Relaxed);
            return BlockCacheLookup::Full {
                projection: Arc::clone(&entry.projection),
                layout: Arc::clone(&entry.layout),
                full: Arc::clone(full),
            };
        }
        BlockCacheLookup::Shaped {
            projection: Arc::clone(&entry.projection),
            layout: Arc::clone(&entry.layout),
        }
    }

    /// Offscreen worker promotion (`NotCached -> Shaped`).
    ///
    /// Monotonic: if `key` already exists (`Shaped` or `Full`), leaves it untouched.
    /// Priority eviction: never evicts a `Full` entry; if the cache is completely occupied by
    /// `Full` entries, silently drops the worker insert.
    pub fn insert_worker_shaped(
        &self,
        key: BlockCacheKey,
        projection: Arc<DisplayProjection>,
        layout: Arc<PositionedParagraph>,
    ) {
        let tick = self.next_tick();
        let mut inner = self.write_inner();
        if inner.entries.contains_key(&key) {
            return;
        }
        if inner.entries.len() >= self.shaped_limit
            && (inner.full_count >= self.shaped_limit
                || !self.evict_shaped_quarter(&mut inner, false))
        {
            return;
        }
        inner.entries.insert(
            key,
            CacheEntry {
                projection,
                layout,
                full: None,
                last_used: AtomicU64::new(tick),
                full_last_used: AtomicU64::new(0),
                ui_touched: AtomicBool::new(false),
            },
        );
        self.debug_assert_postconditions(&inner);
    }

    /// UI-initiated shaped promotion (`NotCached -> Shaped`), marking the entry UI-touched.
    /// Monotonic: never downgrades an existing `Full` entry back to `Shaped`.
    pub fn promote_shaped(
        &self,
        key: BlockCacheKey,
        projection: Arc<DisplayProjection>,
        layout: Arc<PositionedParagraph>,
    ) {
        let tick = self.next_tick();
        let mut inner = self.write_inner();
        if let Some(existing) = inner.entries.get(&key) {
            existing.last_used.store(tick, Ordering::Relaxed);
            existing.ui_touched.store(true, Ordering::Relaxed);
            return;
        }
        if inner.entries.len() >= self.shaped_limit {
            let _ = self.evict_shaped_quarter(&mut inner, true);
        }
        inner.entries.insert(
            key,
            CacheEntry {
                projection,
                layout,
                full: None,
                last_used: AtomicU64::new(tick),
                full_last_used: AtomicU64::new(0),
                ui_touched: AtomicBool::new(true),
            },
        );
        self.debug_assert_postconditions(&inner);
    }

    /// UI promotion (`NotCached | Shaped -> Full`) attaching a style-keyed render payload.
    ///
    /// If promoting a new `Full` entry would exceed `full_limit`, demotes the oldest quarter of
    /// `Full` entries back to `Shaped` so their shaped geometry stays warm.
    pub fn promote_full(&self, key: BlockCacheKey, payload: FullBlockPayload<S, F>) {
        let FullBlockPayload {
            style_key,
            projection,
            layout,
            full,
        } = payload;
        let tick = self.next_tick();
        let mut inner = self.write_inner();

        let already_present = inner.entries.contains_key(&key);
        let already_full = inner.entries.get(&key).is_some_and(|e| e.full.is_some());

        if !already_present && inner.entries.len() >= self.shaped_limit {
            let _ = self.evict_shaped_quarter(&mut inner, true);
        }

        if self.full_limit == 0 {
            if let Some(existing) = inner.entries.get(&key) {
                existing.last_used.store(tick, Ordering::Relaxed);
                existing.ui_touched.store(true, Ordering::Relaxed);
            } else {
                inner.entries.insert(
                    key,
                    CacheEntry {
                        projection,
                        layout,
                        full: None,
                        last_used: AtomicU64::new(tick),
                        full_last_used: AtomicU64::new(0),
                        ui_touched: AtomicBool::new(true),
                    },
                );
            }
            self.debug_assert_postconditions(&inner);
            return;
        }

        if !already_full && inner.full_count >= self.full_limit {
            self.demote_oldest_full_quarter(&mut inner, Some(key));
        }

        if let Some(existing) = inner.entries.get_mut(&key) {
            let was_full = existing.full.is_some();
            existing.full = Some((style_key, full));
            existing.last_used.store(tick, Ordering::Relaxed);
            existing.full_last_used.store(tick, Ordering::Relaxed);
            existing.ui_touched.store(true, Ordering::Relaxed);
            if !was_full {
                inner.full_count += 1;
            }
        } else {
            inner.entries.insert(
                key,
                CacheEntry {
                    projection,
                    layout,
                    full: Some((style_key, full)),
                    last_used: AtomicU64::new(tick),
                    full_last_used: AtomicU64::new(tick),
                    ui_touched: AtomicBool::new(true),
                },
            );
            inner.full_count += 1;
        }

        debug_assert!(
            inner
                .entries
                .get(&key)
                .and_then(|e| e.full.as_ref())
                .is_some_and(|(s, _)| *s == style_key),
            "promote_full postcondition failed: entry must hold promoted style_key"
        );
        self.debug_assert_postconditions(&inner);
    }

    /// Clears all cached `Shaped` and `Full` entries while preserving cache limits.
    pub fn clear(&self) {
        let mut inner = self.write_inner();
        inner.entries.clear();
        inner.full_count = 0;
        self.debug_assert_postconditions(&inner);
    }

    /// Returns occupancy counts and limits for telemetry and tests.
    pub fn stats(&self) -> BlockCacheStats {
        let guard = self.read_inner();
        BlockCacheStats {
            shaped_entries: guard.entries.len(),
            full_entries: guard.full_count,
            shaped_limit: self.shaped_limit,
            full_limit: self.full_limit,
        }
    }

    /// Checks all cache invariants on demand in both debug and release builds.
    // Equivalent mutant note: replacing this invariant checker with `()` is unobservable on any
    // bug-free execution because valid cache transitions never violate these assertions.
    pub fn check_invariants(&self) {
        let inner = self.read_inner();
        assert!(
            self.full_limit <= self.shaped_limit,
            "full_limit {} exceeded shaped_limit {}",
            self.full_limit,
            self.shaped_limit
        );
        assert!(
            inner.entries.len() <= self.shaped_limit,
            "entries {} exceeded shaped_limit {}",
            inner.entries.len(),
            self.shaped_limit
        );
        assert!(
            inner.full_count <= self.full_limit,
            "full_count {} exceeded full_limit {}",
            inner.full_count,
            self.full_limit
        );
        let actual_full = inner.entries.values().filter(|e| e.full.is_some()).count();
        assert_eq!(
            inner.full_count, actual_full,
            "tracked full_count {} drifted from actual Full entries {}",
            inner.full_count, actual_full
        );
    }

    // Equivalent mutant note: replacing these debug postcondition checks with `()` is unobservable
    // when every state transition maintains the documented invariants.
    fn debug_assert_postconditions(&self, inner: &CacheInner<S, F>) {
        debug_assert!(inner.entries.len() <= self.shaped_limit);
        debug_assert!(inner.full_count <= self.full_limit);
        debug_assert_eq!(
            inner.full_count,
            inner.entries.values().filter(|e| e.full.is_some()).count()
        );
    }

    fn demote_oldest_full_quarter(
        &self,
        inner: &mut CacheInner<S, F>,
        protected_key: Option<BlockCacheKey>,
    ) {
        let mut full_keys: Vec<(u64, BlockCacheKey)> = inner
            .entries
            .iter()
            .filter(|&(&k, e)| e.full.is_some() && Some(k) != protected_key)
            .map(|(&k, e)| (e.full_last_used.load(Ordering::Relaxed), k))
            .collect();
        if full_keys.is_empty() {
            return;
        }
        let demote_count = (full_keys.len() / 4).max(1);
        if demote_count < full_keys.len() {
            full_keys.select_nth_unstable_by_key(demote_count, |&(t, _)| t);
        }
        for &(_, k) in full_keys.iter().take(demote_count) {
            if let Some(entry) = inner.entries.get_mut(&k)
                && entry.full.take().is_some()
            {
                inner.full_count -= 1;
            }
        }
    }

    /// Evicts up to 25% of entries in strict priority order:
    /// 1. Worker-only `Shaped` entries (oldest first)
    /// 2. UI-touched `Shaped` entries (oldest first)
    /// 3. `Full` entries (only when `allow_evict_full` is true)
    fn evict_shaped_quarter(&self, inner: &mut CacheInner<S, F>, allow_evict_full: bool) -> bool {
        let mut candidates: Vec<(u8, u64, BlockCacheKey)> = inner
            .entries
            .iter()
            .filter_map(|(&k, e)| {
                let tier = if e.full.is_none() {
                    if !e.ui_touched.load(Ordering::Relaxed) {
                        0u8
                    } else {
                        1u8
                    }
                } else if allow_evict_full {
                    2u8
                } else {
                    return None;
                };
                Some((tier, e.last_used.load(Ordering::Relaxed), k))
            })
            .collect();

        if candidates.is_empty() {
            return false;
        }
        let evict_count = (inner.entries.len() / 4).max(1).min(candidates.len());
        if evict_count < candidates.len() {
            candidates.select_nth_unstable_by_key(evict_count, |&(tier, t, _)| (tier, t));
        }
        for &(_, _, k) in candidates.iter().take(evict_count) {
            if let Some(removed) = inner.entries.remove(&k)
                && removed.full.is_some()
            {
                inner.full_count -= 1;
            }
        }
        true
    }
}
