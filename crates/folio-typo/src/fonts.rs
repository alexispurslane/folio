//! Bundled font discovery and registry for iA Writer Quattro/Duospace/Mono, Inter,
//! and STIX Two Text/Math.

use fontique::{Blob, Collection, CollectionOptions, FontInfoOverride, FontStyle, SourceCache};
use parley::FontContext;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::Read;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Built-in prose font families available in Folio.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum ArticleFont {
    #[default]
    IaWriterQuattro,
    IaWriterDuospace,
    IaWriterMono,
    IosevkaEtoile,
    IosevkaComfyDuo,
    CourierPrime,
    StixTwoText,
}

impl ArticleFont {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::IaWriterQuattro => "iA Writer Quattro",
            Self::IaWriterDuospace => "iA Writer Duospace",
            Self::IaWriterMono => "iA Writer Mono",
            Self::IosevkaEtoile => "Iosevka Etoile",
            Self::IosevkaComfyDuo => "Iosevka Comfy Duo",
            Self::CourierPrime => "Courier Prime",
            Self::StixTwoText => "STIX Two Text",
        }
    }

    pub fn all() -> [Self; 7] {
        [
            Self::IaWriterQuattro,
            Self::IaWriterDuospace,
            Self::IaWriterMono,
            Self::IosevkaEtoile,
            Self::IosevkaComfyDuo,
            Self::CourierPrime,
            Self::StixTwoText,
        ]
    }

    /// Returns `true` for fixed-pitch monospace fonts whose character grid must stay rigid.
    pub const fn is_monospace(self) -> bool {
        matches!(self, Self::IaWriterMono | Self::CourierPrime)
    }
}

/// Immutable font file bytes backed by a zero-copy OS memory mapping (`Mmap`) only when proven to
/// reside on an immutable read-only `/nix/store` mount, and heap-owned bytes (`Owned`) otherwise.
#[derive(Clone)]
pub enum FontBytes {
    #[cfg(not(target_arch = "wasm32"))]
    Mmap(Arc<memmap2::Mmap>),
    Owned(Arc<Vec<u8>>),
}

impl FontBytes {
    /// Loads `path` as a read-only memory map strictly when the open file descriptor resolves to a
    /// regular read-only file inside a read-only `/nix/store` mount; otherwise reads into owned
    /// heap bytes so external truncation or replacement cannot trigger `SIGBUS` or Rust UB.
    pub fn from_path(path: &Path) -> std::io::Result<Self> {
        let mut file = fs::File::open(path)?;
        #[cfg(target_os = "linux")]
        if can_soundly_mmap_open_file(&file)
            // SAFETY: `can_soundly_mmap_open_file` verified via `/proc/self/fd` and
            // `/proc/self/mountinfo` that this open file descriptor points to a non-empty,
            // read-only regular file inside a read-only `/nix/store` mount, preventing external
            // modification or truncation of the mapped backing pages.
            && let Ok(mapped) = unsafe { memmap2::Mmap::map(&file) }
        {
            return Ok(Self::Mmap(Arc::new(mapped)));
        }
        let hint = file
            .metadata()
            .map(|m| m.len().min(64 * 1024 * 1024) as usize)
            .unwrap_or(0);
        let mut bytes = Vec::with_capacity(hint);
        file.read_to_end(&mut bytes)?;
        Ok(Self::Owned(Arc::new(bytes)))
    }

    /// Returns `true` when backed by a zero-copy OS memory mapping rather than heap memory.
    #[must_use]
    pub fn is_mmap(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            matches!(self, Self::Mmap(_))
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    /// Returns `true` when both handles share the exact same underlying allocation or mapping.
    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        match (self, other) {
            #[cfg(not(target_arch = "wasm32"))]
            (Self::Mmap(a), Self::Mmap(b)) => Arc::ptr_eq(a, b),
            (Self::Owned(a), Self::Owned(b)) => Arc::ptr_eq(a, b),
            #[cfg(not(target_arch = "wasm32"))]
            _ => false,
        }
    }

    /// Wraps these font bytes in a zero-copy `fontique::Blob<u8>`.
    #[must_use]
    pub fn to_blob(&self) -> Blob<u8> {
        let arc: Arc<dyn AsRef<[u8]> + Send + Sync> = match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::Mmap(m) => {
                let cloned: Arc<memmap2::Mmap> = Arc::clone(m);
                cloned
            }
            Self::Owned(v) => {
                let cloned: Arc<Vec<u8>> = Arc::clone(v);
                cloned
            }
        };
        Blob::new(arc)
    }

    /// Materializes an owned `Arc<Vec<u8>>` for APIs that require owned byte vectors (small UI,
    /// math, and PDF-embedded faces only).
    #[must_use]
    pub fn to_vec_arc(&self) -> Arc<Vec<u8>> {
        match self {
            Self::Owned(v) => Arc::clone(v),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Mmap(m) => Arc::new(m.as_ref().to_vec()),
        }
    }
}

impl Deref for FontBytes {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::Mmap(m) => m.as_ref(),
            Self::Owned(v) => v.as_slice(),
        }
    }
}

impl AsRef<[u8]> for FontBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl fmt::Debug for FontBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(not(target_arch = "wasm32"))]
            Self::Mmap(m) => write!(f, "FontBytes::Mmap({} bytes)", m.len()),
            Self::Owned(v) => write!(f, "FontBytes::Owned({} bytes)", v.len()),
        }
    }
}

/// Raw bytes and family name for one registered font file.
#[derive(Debug, Clone)]
pub struct LoadedFontFace {
    pub family_name: String,
    pub path: PathBuf,
    pub data: FontBytes,
}

/// Raw TrueType font bytes for the four static Courier Prime faces used when
/// embedding fonts in exported screenplay PDFs.
#[derive(Debug, Clone, Default)]
pub struct CourierPrimePdfFonts {
    pub regular: Option<Arc<Vec<u8>>>,
    pub bold: Option<Arc<Vec<u8>>>,
    pub italic: Option<Arc<Vec<u8>>>,
    pub bold_italic: Option<Arc<Vec<u8>>>,
}

impl CourierPrimePdfFonts {
    /// Returns `true` when none of the four Courier Prime faces are populated.
    pub fn is_empty(&self) -> bool {
        self.regular.is_none()
            && self.bold.is_none()
            && self.italic.is_none()
            && self.bold_italic.is_none()
    }

    /// Returns the raw TTF bytes matching `(bold, italic)`, if loaded.
    pub fn face_for_style(&self, bold: bool, italic: bool) -> Option<&[u8]> {
        let face = match (bold, italic) {
            (false, false) => self.regular.as_ref(),
            (true, false) => self.bold.as_ref(),
            (false, true) => self.italic.as_ref(),
            (true, true) => self.bold_italic.as_ref(),
        };
        face.map(|bytes| bytes.as_slice())
    }
}

/// Manages bundled iA Writer, Inter, and STIX Two fonts registered into Parley's `FontContext`.
#[derive(Clone)]
pub struct FontLibrary {
    pub font_cx: FontContext,
    pub faces: Vec<LoadedFontFace>,
    pub family_by_preset: HashMap<ArticleFont, String>,
    pub ui_family: String,
    pub code_family: String,
    pub math_font_data: Option<Arc<Vec<u8>>>,
    /// Canonical paths of every font file found in the bundled font directory (including skipped
    /// duplicate files), shared between startup cache lookup and background discovery.
    #[cfg(target_os = "linux")]
    bundled_excluded_paths: Arc<HashSet<PathBuf>>,
    /// Monotonic counter bumped whenever background system-font registration finishes mutating the
    /// shared `fontique::Collection`, so every `ParagraphLayoutEngine` invalidates stale caches.
    font_epoch: Arc<AtomicU64>,
}

impl FontLibrary {
    /// Loads bundled fonts from `font_dir` (or falls back to system fonts) and registers
    /// them into a `FontContext`.
    pub fn load_from_dir(font_dir: Option<&Path>) -> Self {
        #[cfg(target_os = "linux")]
        {
            let env = crate::linux_fonts::FontDiscoveryEnv::from_process();
            Self::load_from_dir_with_linux_env(font_dir, &env)
        }
        #[cfg(not(target_os = "linux"))]
        {
            Self::load_bundled_only(font_dir, false)
        }
    }

    /// Constructs a `FontLibrary` directly from in-memory `(file_name, raw_bytes)` font blobs
    /// without accessing the host filesystem or scanning system fonts.
    pub fn from_named_font_blobs<I, S>(blobs: I) -> Self
    where
        I: IntoIterator<Item = (S, Vec<u8>)>,
        S: Into<String>,
    {
        let mut reg = FontRegistrationState::new(false);
        for (raw_name, bytes) in blobs {
            if bytes.is_empty() {
                continue;
            }
            let name = raw_name.into();
            let file_name = Path::new(&name)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(name.as_str())
                .to_ascii_lowercase();
            let data = FontBytes::Owned(Arc::new(bytes));
            reg.register_font_bytes(&file_name, PathBuf::from(name), data);
        }
        reg.finish(
            false,
            #[cfg(target_os = "linux")]
            HashSet::new(),
        )
    }

    /// Returns a monotonic counter incremented whenever background font registration updates the
    /// shared `fontique::Collection`.
    #[must_use]
    pub fn font_epoch(&self) -> u64 {
        self.font_epoch.load(Ordering::Acquire)
    }

    /// Loads bundled fonts for interactive desktop startup without blocking window creation on a
    /// cold Linux system-font scan.
    ///
    /// Returns `(library, needs_background_system_font_scan)`. When the second value is `true`,
    /// the caller should invoke [`Self::finish_background_linux_system_fonts`] on a worker thread
    /// using a clone of `library` (both share one thread-safe `fontique::Collection`).
    pub fn load_default_for_app() -> (Self, bool) {
        #[cfg(target_os = "linux")]
        {
            let dir = resolve_default_font_dir();
            let env = crate::linux_fonts::FontDiscoveryEnv::from_process();
            let cache_path = crate::linux_fonts::default_linux_font_cache_path();
            Self::load_for_app_with_linux_env(dir.as_deref(), &env, cache_path.as_deref())
        }
        #[cfg(not(target_os = "linux"))]
        {
            (Self::load_default(), false)
        }
    }

    /// Loads bundled fonts for app startup using an explicit Linux discovery environment and
    /// fallback cache path.
    #[cfg(target_os = "linux")]
    pub fn load_for_app_with_linux_env(
        font_dir: Option<&Path>,
        env: &crate::linux_fonts::FontDiscoveryEnv,
        cache_path: Option<&Path>,
    ) -> (Self, bool) {
        // Populate bundled fonts and synchronous cache hit or seeding while `Collection` is still
        // unshared so startup avoids repeated `CommonData` deep clones, then promote to shared.
        let mut lib = Self::load_bundled_only(font_dir, true);
        let cache_hit = crate::linux_fonts::try_apply_cached_linux_system_fonts(
            &mut lib.font_cx.collection,
            env,
            &lib.bundled_excluded_paths,
            cache_path,
        );
        if !cache_hit {
            crate::linux_fonts::seed_bundled_generic_fallbacks(&mut lib.font_cx.collection);
        }
        lib.font_cx.collection.make_shared();
        (lib, !cache_hit)
    }

    /// Completes a cold Linux system-font fallback scan on a background thread and updates the
    /// shared `fontique::Collection` plus on-disk fallback cache.
    pub fn finish_background_linux_system_fonts(&mut self) {
        #[cfg(target_os = "linux")]
        {
            let env = crate::linux_fonts::FontDiscoveryEnv::from_process();
            let cache_path = crate::linux_fonts::default_linux_font_cache_path();
            self.finish_background_linux_system_fonts_with_env(&env, cache_path.as_deref());
        }
    }

    /// Completes a cold Linux system-font fallback scan using an explicit Linux discovery
    /// environment and fallback cache path.
    #[cfg(target_os = "linux")]
    pub fn finish_background_linux_system_fonts_with_env(
        &mut self,
        env: &crate::linux_fonts::FontDiscoveryEnv,
        cache_path: Option<&Path>,
    ) {
        let _ = crate::linux_fonts::load_linux_system_fonts_with_cache(
            &mut self.font_cx.collection,
            env,
            &self.bundled_excluded_paths,
            cache_path,
        );
        self.font_epoch.fetch_add(1, Ordering::Release);
    }

    /// Loads bundled fonts from `font_dir` and discovers Linux system fonts strictly according to
    /// `env` without linking `libfontconfig`.
    #[cfg(target_os = "linux")]
    pub fn load_from_dir_with_linux_env(
        font_dir: Option<&Path>,
        env: &crate::linux_fonts::FontDiscoveryEnv,
    ) -> Self {
        let mut lib = Self::load_bundled_only(font_dir, false);
        crate::linux_fonts::load_linux_system_fonts(
            &mut lib.font_cx.collection,
            env,
            &lib.bundled_excluded_paths,
        );
        lib
    }

    fn load_bundled_only(font_dir: Option<&Path>, shared_source_cache: bool) -> Self {
        let mut font_files = Vec::new();
        if let Some(dir) = font_dir {
            collect_font_files(dir, &mut font_files);
        }
        font_files.sort();

        #[cfg(target_os = "linux")]
        let excluded_canonical = {
            let mut set = HashSet::new();
            for path in &font_files {
                if let Ok(canon) = fs::canonicalize(path) {
                    set.insert(canon);
                }
            }
            set
        };

        // Keep `Collection` unshared during bulk bundled registration to avoid per-face mutex
        // locks and `sync_shared()` deep clones. Callers needing cross-thread sharing call
        // `collection.make_shared()` after startup seeding completes.
        let mut reg = FontRegistrationState::new(cfg!(all(
            not(target_os = "linux"),
            not(target_arch = "wasm32")
        )));

        for path in font_files {
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();

            // Skip unused font duplicates BEFORE mapping or reading bytes from disk.
            if file_name == "inter.ttc"
                || (file_name.starts_with("stixtwotext") && file_name.ends_with(".ttf"))
                || file_name.starts_with("iawriterquattros")
            {
                continue;
            }

            let Ok(data) = FontBytes::from_path(&path) else {
                continue;
            };
            reg.register_font_bytes(&file_name, path, data);
        }

        reg.finish(
            shared_source_cache,
            #[cfg(target_os = "linux")]
            excluded_canonical,
        )
    }

    /// Loads fonts from disk without process-wide caching, using `FOLIO_FONT_DIR` if present,
    /// then bundled directories adjacent to the executable (`../share/folio/fonts`,
    /// `../Resources/fonts`, `./fonts`), falling back to system fonts.
    pub fn load_default_uncached() -> Self {
        let dir = resolve_default_font_dir();
        Self::load_from_dir(dir.as_deref())
    }

    /// Returns the process-wide cached default `FontLibrary` loaded via
    /// [`Self::load_default_uncached`], avoiding redundant multi-megabyte `.ttc` reads across
    /// workers and parallel test threads.
    pub fn load_default() -> Self {
        static DEFAULT_FONTS: OnceLock<FontLibrary> = OnceLock::new();
        DEFAULT_FONTS
            .get_or_init(Self::load_default_uncached)
            .clone()
    }

    pub fn family_name(&self, preset: ArticleFont) -> &str {
        self.family_by_preset
            .get(&preset)
            .map(String::as_str)
            .unwrap_or("sans-serif")
    }

    /// Returns the primary upright raw font file bytes for the UI font (`Inter`), if loaded.
    ///
    /// Prefers an upright (`Style::Normal`) face so alphabetically earlier italic files such as
    /// `InterVariable-Italic.ttf` are never chosen over `InterVariable.ttf`.
    pub fn ui_font_bytes(&self) -> Option<Arc<Vec<u8>>> {
        self.ui_font_faces().into_iter().next()
    }

    /// Returns all raw font file bytes for the UI font (`Inter`) with upright faces first so
    /// Iced/cosmic-text registers both upright Regular and true Italic weights without relying on
    /// host system fonts.
    pub fn ui_font_faces(&self) -> Vec<Arc<Vec<u8>>> {
        self.collect_family_faces(&self.ui_family, true)
    }

    /// Returns upright raw font file bytes for the bundled monospace code font (`iA Writer Mono`)
    /// so Iced UI widgets showing paths or code render crisply without host monospace fonts.
    ///
    /// Omits italic variable masters whose OS/2 italic bit is cleared (such as
    /// `iAWriterMonoV-Italic.ttf`) so `fontdb` never mistakes an italic master for Regular.
    pub fn code_font_faces(&self) -> Vec<Arc<Vec<u8>>> {
        self.collect_family_faces(&self.code_family, false)
    }

    fn collect_family_faces(&self, family: &str, include_italic: bool) -> Vec<Arc<Vec<u8>>> {
        let mut upright: Vec<FontBytes> = Vec::new();
        let mut italic: Vec<FontBytes> = Vec::new();
        for face in &self.faces {
            if !face.family_name.eq_ignore_ascii_case(family) {
                continue;
            }
            let (_, is_italic) = face_style_flags(face);
            if is_italic && !include_italic {
                continue;
            }
            if upright.iter().any(|existing| existing.ptr_eq(&face.data))
                || italic.iter().any(|existing| existing.ptr_eq(&face.data))
            {
                continue;
            }
            let bucket = if is_italic { &mut italic } else { &mut upright };
            bucket.push(face.data.clone());
        }
        upright
            .into_iter()
            .chain(italic)
            .map(|bytes| bytes.to_vec_arc())
            .collect()
    }

    /// Returns the loaded static Courier Prime Regular, Bold, Italic, and Bold Italic
    /// TrueType font bytes for screenplay PDF embedding.
    pub fn courier_prime_pdf_fonts(&self) -> CourierPrimePdfFonts {
        let mut out = CourierPrimePdfFonts::default();
        for face in &self.faces {
            if !face.family_name.to_ascii_lowercase().contains("courier prime") {
                continue;
            }
            let (is_bold, is_italic) = face_style_flags(face);
            let target = match (is_bold, is_italic) {
                (false, false) => &mut out.regular,
                (true, false) => &mut out.bold,
                (false, true) => &mut out.italic,
                (true, true) => &mut out.bold_italic,
            };
            if target.is_none() {
                *target = Some(face.data.to_vec_arc());
            }
        }
        out
    }
}

struct FontRegistrationState {
    collection: Collection,
    faces: Vec<LoadedFontFace>,
    family_by_preset: HashMap<ArticleFont, String>,
    ui_family: String,
    code_family: String,
    math_font_data: Option<Arc<Vec<u8>>>,
}

impl FontRegistrationState {
    fn new(system_fonts: bool) -> Self {
        Self {
            collection: Collection::new(CollectionOptions {
                shared: false,
                system_fonts,
            }),
            faces: Vec::new(),
            family_by_preset: HashMap::new(),
            ui_family: String::from("Inter"),
            code_family: String::from("iA Writer Mono"),
            math_font_data: None,
        }
    }

    fn register_font_bytes(&mut self, file_name_lower: &str, path: PathBuf, data: FontBytes) {
        let blob = data.to_blob();
        // iAWriterQuattroV-Italic.ttf and iAWriterMonoV-Italic.ttf clear the variable master
        // italic bit in OS/2; declare FontStyle::Italic explicitly so Parley matches *italic*.
        let info_override = file_name_lower
            .contains("italic")
            .then(|| FontInfoOverride {
                style: Some(FontStyle::Italic),
                ..Default::default()
            });
        let registered = self.collection.register_fonts(blob, info_override);
        if registered.is_empty() {
            return;
        }
        if file_name_lower.contains("stixtwomath")
            && (self.math_font_data.is_none() || file_name_lower.ends_with(".otf"))
        {
            self.math_font_data = Some(data.to_vec_arc());
        }
        for (family_id, _infos) in registered {
            let Some(name) = self.collection.family_name(family_id).map(str::to_owned) else {
                continue;
            };
            classify_registered_family(
                &name,
                &mut self.family_by_preset,
                &mut self.ui_family,
                &mut self.code_family,
            );
            self.faces.push(LoadedFontFace {
                family_name: name,
                path: path.clone(),
                data: data.clone(),
            });
        }
    }

    fn finish(
        self,
        shared_source_cache: bool,
        #[cfg(target_os = "linux")] bundled_excluded_paths: HashSet<PathBuf>,
    ) -> FontLibrary {
        let source_cache = if shared_source_cache {
            SourceCache::new_shared()
        } else {
            SourceCache::default()
        };
        let font_cx = FontContext {
            collection: self.collection,
            source_cache,
        };
        FontLibrary {
            font_cx,
            faces: self.faces,
            family_by_preset: self.family_by_preset,
            ui_family: self.ui_family,
            code_family: self.code_family,
            math_font_data: self.math_font_data,
            #[cfg(target_os = "linux")]
            bundled_excluded_paths: Arc::new(bundled_excluded_paths),
            font_epoch: Arc::new(AtomicU64::new(0)),
        }
    }
}

fn face_style_flags(face: &LoadedFontFace) -> (bool, bool) {
    use skrifa::MetadataProvider as _;

    let name = face
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let name_italic = name.contains("italic") || name.contains("oblique");
    if let Ok(font_ref) = skrifa::FontRef::new(&face.data) {
        let attrs = font_ref.attributes();
        (
            attrs.weight.value() >= 600.0,
            name_italic || !matches!(attrs.style, skrifa::attribute::Style::Normal),
        )
    } else {
        (name.contains("bold"), name_italic)
    }
}

/// Recursively visits `dir` and all reachable subdirectories (following symlinks while guarding
/// against cycles via canonicalized `visited_dirs`), invoking `on_dir` for each canonical
/// directory and `on_file` for each discovered file path.
pub(crate) fn walk_dir_tree(
    dir: &Path,
    visited_dirs: &mut HashSet<PathBuf>,
    on_dir: &mut impl FnMut(&Path),
    on_file: &mut impl FnMut(&Path),
) {
    let Ok(canon_dir) = fs::canonicalize(dir) else {
        return;
    };
    if !visited_dirs.insert(canon_dir.clone()) {
        return;
    }
    on_dir(&canon_dir);
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        // Follow symlinks (Nix symlinkJoin creates symlinked subdirectories), while avoiding
        // redundant `stat` syscalls on regular files and directories.
        let (is_dir, is_file) = if ft.is_symlink() {
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            (meta.is_dir(), meta.is_file())
        } else {
            (ft.is_dir(), ft.is_file())
        };
        if is_dir {
            walk_dir_tree(&path, visited_dirs, on_dir, on_file);
        } else if is_file {
            on_file(&path);
        }
    }
}

fn collect_font_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut visited_dirs = HashSet::new();
    walk_dir_tree(
        dir,
        &mut visited_dirs,
        &mut |_| {},
        &mut |path| {
            if let Some(ext) = path.extension().and_then(|e| e.to_str())
                && matches!(ext.to_ascii_lowercase().as_str(), "otf" | "ttf" | "ttc")
            {
                out.push(path.to_path_buf());
            }
        },
    );
}

/// Returns portable bundled-font candidate directories relative to an executable path.
pub fn candidate_font_dirs_for_exe(exe_path: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(exe_dir) = exe_path.parent() {
        if let Some(prefix) = exe_dir.parent() {
            dirs.push(prefix.join("share").join("folio").join("fonts"));
            dirs.push(prefix.join("Resources").join("fonts"));
        }
        dirs.push(exe_dir.join("fonts"));
    }
    dirs
}

fn classify_registered_family(
    name: &str,
    family_by_preset: &mut HashMap<ArticleFont, String>,
    ui_family: &mut String,
    code_family: &mut String,
) {
    let lower = name.to_ascii_lowercase();
    if lower.contains("quattro") {
        family_by_preset
            .entry(ArticleFont::IaWriterQuattro)
            .and_modify(|cur| {
                if lower.contains("quattro v") {
                    *cur = name.to_owned();
                }
            })
            .or_insert_with(|| name.to_owned());
    } else if lower.contains("iosevka comfy") && lower.contains("duo") {
        family_by_preset
            .entry(ArticleFont::IosevkaComfyDuo)
            .and_modify(|cur| {
                if !lower.ends_with(" ex") {
                    *cur = name.to_owned();
                }
            })
            .or_insert_with(|| name.to_owned());
    } else if lower.contains("iosevka etoile") && !lower.contains("oblique") {
        family_by_preset
            .entry(ArticleFont::IosevkaEtoile)
            .or_insert_with(|| name.to_owned());
    } else if lower.contains("courier prime") {
        family_by_preset
            .entry(ArticleFont::CourierPrime)
            .or_insert_with(|| name.to_owned());
    } else if lower.contains("ia writer duo") || lower.contains("duospace") {
        family_by_preset
            .entry(ArticleFont::IaWriterDuospace)
            .or_insert_with(|| name.to_owned());
    } else if lower.contains("ia writer mono") || lower.contains("iawritermono") {
        family_by_preset
            .entry(ArticleFont::IaWriterMono)
            .or_insert_with(|| name.to_owned());
        *code_family = name.to_owned();
    } else if lower.contains("stix two text") {
        family_by_preset
            .entry(ArticleFont::StixTwoText)
            .or_insert_with(|| name.to_owned());
    } else if lower.contains("inter") {
        *ui_family = name.to_owned();
    }
}

fn resolve_default_font_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("FOLIO_FONT_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if let Ok(exe) = std::env::current_exe() {
        for cand in candidate_font_dirs_for_exe(&exe) {
            if cand.is_dir() {
                return Some(cand);
            }
        }
    }
    None
}

/// Returns `true` when `path` currently resolves inside a read-only `/nix/store` mount in
/// `/proc/self/mountinfo` (false inside Linux Nix build sandboxes where store inputs are
/// bind-mounted read-write).
#[cfg(target_os = "linux")]
#[must_use]
pub fn is_readonly_nix_store_path(path: &Path) -> bool {
    let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    is_mountinfo_path_readonly_nix_store(path, &mountinfo)
}

#[cfg(target_os = "linux")]
fn can_soundly_mmap_open_file(file: &fs::File) -> bool {
    use std::os::fd::AsRawFd;

    let Ok(meta) = file.metadata() else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 || !meta.permissions().readonly() {
        return false;
    }
    let Ok(fd_path) = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())) else {
        return false;
    };
    if fd_path.to_string_lossy().ends_with(" (deleted)") {
        return false;
    }
    let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    is_mountinfo_path_readonly_nix_store(&fd_path, &mountinfo)
}

#[cfg(any(target_os = "linux", test))]
fn is_mountinfo_path_readonly_nix_store(path: &Path, mountinfo: &str) -> bool {
    let nix_store = Path::new("/nix/store");
    if !path.starts_with(nix_store) || path == nix_store {
        return false;
    }

    let mut best_match: Option<(usize, bool, bool)> = None;
    for line in mountinfo.lines() {
        let Some((mount_point, is_ro)) = parse_mountinfo_entry(line) else {
            continue;
        };
        if !path.starts_with(&mount_point) {
            continue;
        }
        let len = mount_point.as_os_str().len();
        let under_nix_store = mount_point.starts_with(nix_store);
        if best_match.is_none_or(|(best_len, _, _)| len >= best_len) {
            best_match = Some((len, under_nix_store, is_ro));
        }
    }

    matches!(best_match, Some((_, true, true)))
}

#[cfg(any(target_os = "linux", test))]
fn parse_mountinfo_entry(line: &str) -> Option<(PathBuf, bool)> {
    let (pre_sep, post_sep) = line.split_once(" - ")?;
    let mut fields = pre_sep.split(' ');
    let mount_point_raw = fields.nth(4)?;
    let mount_opts = fields.next()?;
    let super_opts = post_sep.split(' ').nth(2).unwrap_or("");
    let is_ro =
        mount_opts.split(',').any(|o| o == "ro") || super_opts.split(',').any(|o| o == "ro");
    Some((PathBuf::from(unescape_mountinfo_path(mount_point_raw)), is_ro))
}

#[cfg(any(target_os = "linux", test))]
fn unescape_mountinfo_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let decoded = match &bytes[i + 1..i + 4] {
                b"040" => Some(' '),
                b"011" => Some('\t'),
                b"012" => Some('\n'),
                b"134" => Some('\\'),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                i += 4;
                continue;
            }
        }
        if let Some(ch) = raw[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_font_dirs_cover_unix_tarball_macos_bundle_and_flat_layout() {
        let dirs = candidate_font_dirs_for_exe(Path::new("/opt/folio/bin/folio"));
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/opt/folio/share/folio/fonts"),
                PathBuf::from("/opt/folio/Resources/fonts"),
                PathBuf::from("/opt/folio/bin/fonts"),
            ]
        );
    }

    #[test]
    fn mountinfo_predicate_allows_only_readonly_nix_store_mounts() {
        let ro_store = "\
22 1 0:20 / / rw,relatime - btrfs /dev/root rw\n\
54 22 0:37 /@nix/store /nix/store ro,nosuid,nodev,noatime - btrfs /dev/root rw\n";
        assert!(is_mountinfo_path_readonly_nix_store(
            Path::new("/nix/store/abc-fonts/share/fonts/a.ttf"),
            ro_store
        ));
        assert!(!is_mountinfo_path_readonly_nix_store(
            Path::new("/nix/store"),
            ro_store
        ));
        assert!(!is_mountinfo_path_readonly_nix_store(
            Path::new("/usr/share/fonts/a.ttf"),
            ro_store
        ));

        let rw_store = "\
22 1 0:20 / / rw,relatime - btrfs /dev/root rw\n\
54 22 0:37 /@nix/store /nix/store rw,nosuid,nodev - btrfs /dev/root rw\n";
        assert!(!is_mountinfo_path_readonly_nix_store(
            Path::new("/nix/store/abc-fonts/share/fonts/a.ttf"),
            rw_store
        ));

        // A writable sub-mount over a specific store path must override the parent ro /nix/store.
        let rw_overmount = format!(
            "{ro_store}99 54 0:40 / /nix/store/abc-fonts rw,relatime - tmpfs tmpfs rw\n"
        );
        assert!(!is_mountinfo_path_readonly_nix_store(
            Path::new("/nix/store/abc-fonts/share/fonts/a.ttf"),
            &rw_overmount
        ));
        assert!(is_mountinfo_path_readonly_nix_store(
            Path::new("/nix/store/other-fonts/share/fonts/a.ttf"),
            &rw_overmount
        ));

        // Per-derivation read-only bind-mount inside a Nix sandbox.
        let sandbox = "\
22 1 0:20 / / rw - tmpfs tmpfs rw\n\
60 22 0:37 /@nix/store/abc-fonts /nix/store/abc-fonts ro,nosuid,nodev - btrfs /dev/root rw\n";
        assert!(is_mountinfo_path_readonly_nix_store(
            Path::new("/nix/store/abc-fonts/share/fonts/a.ttf"),
            sandbox
        ));
        assert!(!is_mountinfo_path_readonly_nix_store(
            Path::new("/nix/store/unmounted/a.ttf"),
            sandbox
        ));
    }
}
