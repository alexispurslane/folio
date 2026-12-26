//! Curated literary typography and paper themes (Paper Light, Warm Sepia, Dark Ink, OLED Black).

/// Converts one sRGB channel in `[0.0, 1.0]` to linear light per IEC 61966-2-1 / WCAG 2.1.
#[inline]
pub fn srgb_channel_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Computes exact WCAG 2.1 relative luminance (`[0.0, 1.0]`) for an sRGB `[r, g, b, a]` color.
#[inline]
pub fn relative_luminance(c: [f32; 4]) -> f32 {
    0.2126 * srgb_channel_to_linear(c[0])
        + 0.7152 * srgb_channel_to_linear(c[1])
        + 0.0722 * srgb_channel_to_linear(c[2])
}

/// Alpha-composites straight-alpha `fg` over opaque `bg` in sRGB space.
#[inline]
pub fn composite_over(fg: [f32; 4], bg: [f32; 4]) -> [f32; 4] {
    let a = fg[3].clamp(0.0, 1.0);
    let inv = 1.0 - a;
    [
        fg[0] * a + bg[0] * inv,
        fg[1] * a + bg[1] * inv,
        fg[2] * a + bg[2] * inv,
        1.0,
    ]
}

/// Computes the WCAG 2.1 contrast ratio (`[1.0, 21.0]`) of `fg` drawn over opaque `bg`.
#[inline]
pub fn contrast_ratio(fg: [f32; 4], bg: [f32; 4]) -> f32 {
    let eff_fg = if fg[3] < 0.999 {
        composite_over(fg, bg)
    } else {
        fg
    };
    let l1 = relative_luminance(eff_fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// Accessible WCAG AA semantic status colors derived for one theme's chrome and paper surfaces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SemanticStatusColors {
    pub success: [f32; 4],
    pub warning: [f32; 4],
    pub danger: [f32; 4],
}

/// OS or browser color-scheme appearance reported by Iced or a native mobile shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SystemAppearance {
    #[default]
    Light,
    Dark,
}

impl SystemAppearance {
    /// Converts Iced's reported system theme mode into a known appearance.
    ///
    /// Returns `None` for `iced::theme::Mode::None` so platforms without winit theme reporting
    /// (such as Android and iOS) never overwrite a known native OS appearance.
    #[must_use]
    pub const fn from_iced_mode(mode: iced::theme::Mode) -> Option<Self> {
        match mode {
            iced::theme::Mode::Light => Some(Self::Light),
            iced::theme::Mode::Dark => Some(Self::Dark),
            iced::theme::Mode::None => None,
        }
    }

    /// Returns `true` when the OS or browser requests a dark color scheme.
    #[must_use]
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }
}

/// User-selected theme preference persisted in `settings.json`.
///
/// The four fixed variants serialize identically to legacy `PaperTheme` names so existing
/// `settings.json` files stay backward compatible, while fresh installs default to `SystemDark`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum ThemePreference {
    #[default]
    SystemDark,
    SystemOled,
    PaperLight,
    WarmSepia,
    DarkInk,
    OledBlack,
}

impl ThemePreference {
    /// Returns all six theme choices in Settings dropdown display order.
    #[must_use]
    pub const fn all() -> [Self; 6] {
        [
            Self::SystemDark,
            Self::SystemOled,
            Self::PaperLight,
            Self::WarmSepia,
            Self::DarkInk,
            Self::OledBlack,
        ]
    }

    /// Returns the human-readable Settings dropdown label for `self`.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::SystemDark => "System (Light / Dark Ink)",
            Self::SystemOled => "System (Light / OLED Black)",
            Self::PaperLight => "Paper Light",
            Self::WarmSepia => "Warm Sepia",
            Self::DarkInk => "Dark Ink",
            Self::OledBlack => "OLED Black",
        }
    }

    /// Returns `true` when `self` tracks live OS or browser appearance changes.
    #[must_use]
    pub const fn follows_system(self) -> bool {
        matches!(self, Self::SystemDark | Self::SystemOled)
    }

    /// Resolves `self` to a concrete [`PaperTheme`] for the given OS `system` appearance.
    #[must_use]
    pub const fn resolve(self, system: SystemAppearance) -> PaperTheme {
        match self {
            Self::SystemDark => match system {
                SystemAppearance::Light => PaperTheme::PaperLight,
                SystemAppearance::Dark => PaperTheme::DarkInk,
            },
            Self::SystemOled => match system {
                SystemAppearance::Light => PaperTheme::PaperLight,
                SystemAppearance::Dark => PaperTheme::OledBlack,
            },
            Self::PaperLight => PaperTheme::PaperLight,
            Self::WarmSepia => PaperTheme::WarmSepia,
            Self::DarkInk => PaperTheme::DarkInk,
            Self::OledBlack => PaperTheme::OledBlack,
        }
    }
}

impl From<PaperTheme> for ThemePreference {
    fn from(theme: PaperTheme) -> Self {
        match theme {
            PaperTheme::PaperLight => Self::PaperLight,
            PaperTheme::WarmSepia => Self::WarmSepia,
            PaperTheme::DarkInk => Self::DarkInk,
            PaperTheme::OledBlack => Self::OledBlack,
        }
    }
}

/// Curated writing theme preset.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum PaperTheme {
    #[default]
    PaperLight,
    WarmSepia,
    DarkInk,
    OledBlack,
}

impl PaperTheme {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::PaperLight => "Paper Light",
            Self::WarmSepia => "Warm Sepia",
            Self::DarkInk => "Dark Ink",
            Self::OledBlack => "OLED Black",
        }
    }

    pub fn all() -> [Self; 4] {
        [
            Self::PaperLight,
            Self::WarmSepia,
            Self::DarkInk,
            Self::OledBlack,
        ]
    }

    pub fn palette(self) -> ThemePalette {
        match self {
            Self::PaperLight => ThemePalette {
                paper: [0.984, 0.978, 0.965, 1.0],
                paper_recessed: [0.957, 0.949, 0.925, 1.0],
                chrome_bg: [0.949, 0.941, 0.922, 1.0],
                ink: [0.110, 0.098, 0.090, 1.0],
                muted_ink: [0.416, 0.392, 0.365, 1.0],
                dimmed_ink: [0.718, 0.694, 0.659, 1.0],
                accent: [0.114, 0.306, 0.847, 1.0],
                selection: [0.878, 0.922, 0.992, 1.0],
                search_match: [0.996, 0.933, 0.541, 1.0],
                search_focus_match: [0.988, 0.804, 0.255, 1.0],
                search_minimap_pill: [0.625, 0.350, 0.015, 0.96],
                code_bg: [0.937, 0.925, 0.898, 1.0],
                border: [0.890, 0.875, 0.843, 1.0],
                caret: [0.114, 0.306, 0.847, 1.0],
                spell_error: [0.765, 0.145, 0.145, 0.94],
                spell_focus_bg: [0.996, 0.915, 0.915, 1.0],
            },
            Self::WarmSepia => ThemePalette {
                paper: [0.965, 0.941, 0.886, 1.0],
                paper_recessed: [0.937, 0.910, 0.851, 1.0],
                chrome_bg: [0.929, 0.898, 0.831, 1.0],
                ink: [0.165, 0.125, 0.090, 1.0],
                muted_ink: [0.415, 0.355, 0.292, 1.0],
                dimmed_ink: [0.737, 0.686, 0.608, 1.0],
                accent: [0.604, 0.204, 0.071, 1.0],
                selection: [0.922, 0.855, 0.753, 1.0],
                search_match: [0.980, 0.875, 0.520, 1.0],
                search_focus_match: [0.933, 0.725, 0.220, 1.0],
                search_minimap_pill: [0.625, 0.350, 0.015, 0.96],
                code_bg: [0.922, 0.886, 0.808, 1.0],
                border: [0.859, 0.816, 0.729, 1.0],
                caret: [0.604, 0.204, 0.071, 1.0],
                spell_error: [0.710, 0.140, 0.110, 0.94],
                spell_focus_bg: [0.960, 0.875, 0.835, 1.0],
            },
            Self::DarkInk => ThemePalette {
                paper: [0.090, 0.094, 0.106, 1.0],
                paper_recessed: [0.071, 0.075, 0.086, 1.0],
                chrome_bg: [0.118, 0.125, 0.141, 1.0],
                ink: [0.914, 0.906, 0.886, 1.0],
                muted_ink: [0.604, 0.616, 0.655, 1.0],
                dimmed_ink: [0.333, 0.345, 0.388, 1.0],
                accent: [0.431, 0.678, 0.988, 1.0],
                selection: [0.157, 0.224, 0.333, 1.0],
                search_match: [0.350, 0.255, 0.055, 1.0],
                search_focus_match: [0.500, 0.335, 0.025, 1.0],
                search_minimap_pill: [0.945, 0.718, 0.208, 0.96],
                code_bg: [0.137, 0.145, 0.169, 1.0],
                border: [0.184, 0.196, 0.227, 1.0],
                caret: [0.431, 0.678, 0.988, 1.0],
                spell_error: [0.965, 0.460, 0.460, 0.96],
                spell_focus_bg: [0.365, 0.165, 0.180, 1.0],
            },
            Self::OledBlack => ThemePalette {
                paper: [0.0, 0.0, 0.0, 1.0],
                paper_recessed: [0.024, 0.024, 0.028, 1.0],
                chrome_bg: [0.043, 0.043, 0.048, 1.0],
                ink: [0.935, 0.935, 0.940, 1.0],
                muted_ink: [0.580, 0.592, 0.630, 1.0],
                dimmed_ink: [0.300, 0.312, 0.350, 1.0],
                accent: [0.455, 0.706, 1.000, 1.0],
                selection: [0.125, 0.200, 0.325, 1.0],
                search_match: [0.320, 0.235, 0.050, 1.0],
                search_focus_match: [0.500, 0.335, 0.025, 1.0],
                search_minimap_pill: [0.960, 0.730, 0.220, 0.96],
                code_bg: [0.067, 0.071, 0.082, 1.0],
                border: [0.145, 0.150, 0.165, 1.0],
                caret: [0.455, 0.706, 1.000, 1.0],
                spell_error: [0.970, 0.460, 0.460, 0.96],
                spell_focus_bg: [0.330, 0.130, 0.145, 1.0],
            },
        }
    }

    pub fn to_iced_theme(self) -> iced::Theme {
        let p = self.palette();
        let status = p.semantic_status_colors();
        let c = |rgba: [f32; 4]| iced::Color::from_rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
        iced::Theme::custom(
            self.display_name().to_owned(),
            iced::theme::Palette {
                background: c(p.chrome_bg),
                text: c(p.ink),
                primary: c(p.accent),
                success: c(status.success),
                warning: c(status.warning),
                danger: c(status.danger),
            },
        )
    }
}

/// Theme-derived colors for a GFM callout block (`[!NOTE]` .. `[!CAUTION]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalloutVisualColors {
    pub accent: [f32; 4],
    pub surface_tint: [f32; 4],
    pub border: [f32; 4],
}

fn mix_rgb(base: [f32; 4], tint: [f32; 4], weight: f32) -> [f32; 4] {
    let inv = 1.0 - weight;
    [
        base[0] * inv + tint[0] * weight,
        base[1] * inv + tint[1] * weight,
        base[2] * inv + tint[2] * weight,
        1.0,
    ]
}

impl ThemePalette {
    /// Slightly lighter ink tone for indented italic block quotations, keeping strong
    /// WCAG AA/AAA readability across all four themes.
    #[inline]
    pub fn quote_ink(self) -> [f32; 4] {
        mix_rgb(self.ink, self.muted_ink, 0.68)
    }

    /// Returns `true` when this palette uses a dark paper surface (computed with true linearized
    /// WCAG relative luminance).
    #[inline]
    pub fn is_dark(self) -> bool {
        relative_luminance(self.paper) < 0.2
    }

    /// Selects the highest-contrast readable ink (pure white vs this theme's dark ink/paper) for
    /// text or icons drawn over `bg`, using exact WCAG 2.1 relative luminance.
    #[inline]
    pub fn contrasting_ink(self, bg: [f32; 4]) -> [f32; 4] {
        let opaque_bg = if bg[3] < 0.999 {
            composite_over(bg, self.chrome_bg)
        } else {
            bg
        };
        let light_cand = [1.0, 1.0, 1.0, 1.0];
        let dark_cand = if self.is_dark() {
            self.paper
        } else {
            self.ink
        };
        if contrast_ratio(light_cand, opaque_bg) >= contrast_ratio(dark_cand, opaque_bg) {
            light_cand
        } else {
            dark_cand
        }
    }

    /// Interactive control border token meeting WCAG 2.1 SC 1.4.11 (`>= 3.0:1`) against `paper`,
    /// `chrome_bg`, and resting secondary-button fills, separate from decorative hairlines (`border`).
    #[inline]
    pub fn control_border(self) -> [f32; 4] {
        if self.is_dark() {
            // Lift dark borders clearly above `code_bg` / `control_button_bg` (>= 3.1:1).
            let lift = if relative_luminance(self.paper) < 0.002 {
                0.405
            } else {
                0.460
            };
            [lift - 0.012, lift, lift + 0.036, 1.0]
        } else {
            // Mix `muted_ink` gently toward `border` so warm sepia stays warm while hitting >= 3.2:1.
            mix_rgb(self.muted_ink, self.border, 0.18)
        }
    }

    /// Accessible WCAG AA (`>= 4.5:1`) semantic status colors against this theme's chrome and paper.
    #[inline]
    pub fn semantic_status_colors(self) -> SemanticStatusColors {
        if self.is_dark() {
            SemanticStatusColors {
                success: [0.353, 0.784, 0.545, 1.0],
                warning: [0.933, 0.690, 0.255, 1.0],
                danger: [0.965, 0.460, 0.460, 1.0],
            }
        } else {
            SemanticStatusColors {
                success: [0.075, 0.430, 0.240, 1.0],
                warning: [0.555, 0.330, 0.015, 1.0],
                danger: [0.710, 0.140, 0.140, 1.0],
            }
        }
    }

    /// Returns accessible accent, soft background tint, and 1 px border colors for a GFM callout.
    pub fn callout_colors(self, kind: folio_core::CalloutKind) -> CalloutVisualColors {
        let dark = self.is_dark();
        let accent = match (kind, dark) {
            (folio_core::CalloutKind::Note, false) => [0.115, 0.340, 0.800, 1.0],
            (folio_core::CalloutKind::Note, true) => [0.455, 0.706, 0.988, 1.0],
            (folio_core::CalloutKind::Tip, false) => [0.075, 0.435, 0.245, 1.0],
            (folio_core::CalloutKind::Tip, true) => [0.353, 0.784, 0.545, 1.0],
            (folio_core::CalloutKind::Important, false) => [0.455, 0.235, 0.720, 1.0],
            (folio_core::CalloutKind::Important, true) => [0.729, 0.545, 0.973, 1.0],
            (folio_core::CalloutKind::Warning, false) => [0.555, 0.330, 0.015, 1.0],
            (folio_core::CalloutKind::Warning, true) => [0.933, 0.690, 0.255, 1.0],
            (folio_core::CalloutKind::Caution, false) => [0.710, 0.145, 0.145, 1.0],
            (folio_core::CalloutKind::Caution, true) => [0.957, 0.435, 0.435, 1.0],
        };
        let tint_w = if dark { 0.11 } else { 0.075 };
        let border_w = if dark { 0.34 } else { 0.28 };
        CalloutVisualColors {
            accent,
            surface_tint: mix_rgb(self.paper, accent, tint_w),
            border: mix_rgb(self.paper, accent, border_w),
        }
    }

    /// Returns accessible accent color for one per-block [`folio_core::BlockFlagKind`].
    pub fn flag_accent_color(self, kind: folio_core::BlockFlagKind) -> [f32; 4] {
        let dark = self.is_dark();
        match (kind, dark) {
            (folio_core::BlockFlagKind::Todo, _) => self.search_minimap_pill,
            (folio_core::BlockFlagKind::Critique, false) => [0.145, 0.388, 0.855, 1.0],
            (folio_core::BlockFlagKind::Critique, true) => [0.455, 0.706, 0.988, 1.0],
            (folio_core::BlockFlagKind::Synopsis, false) => [0.106, 0.514, 0.431, 1.0],
            (folio_core::BlockFlagKind::Synopsis, true) => [0.325, 0.788, 0.678, 1.0],
            (folio_core::BlockFlagKind::Omitted, _) => self.muted_ink,
            (folio_core::BlockFlagKind::Alt, false) => [0.494, 0.278, 0.749, 1.0],
            (folio_core::BlockFlagKind::Alt, true) => [0.714, 0.541, 0.941, 1.0],
        }
    }

    /// Returns the primary accent color for a block's or comment's [`folio_core::BlockFlags`].
    pub fn primary_flag_accent(self, flags: folio_core::BlockFlags) -> [f32; 4] {
        if flags.contains(folio_core::BlockFlags::TODO) {
            self.flag_accent_color(folio_core::BlockFlagKind::Todo)
        } else if flags.contains(folio_core::BlockFlags::CRITIQUE) {
            self.flag_accent_color(folio_core::BlockFlagKind::Critique)
        } else if flags.contains(folio_core::BlockFlags::SYNOPSIS) {
            self.flag_accent_color(folio_core::BlockFlagKind::Synopsis)
        } else if flags.contains(folio_core::BlockFlags::ALT) {
            self.flag_accent_color(folio_core::BlockFlagKind::Alt)
        } else if flags.contains(folio_core::BlockFlags::OMITTED) {
            self.flag_accent_color(folio_core::BlockFlagKind::Omitted)
        } else {
            self.accent
        }
    }

    /// Returns `(ink_tint, dotted_underline)` for unfocused `[[Entity]]` spans calibrated across
    /// Paper Light, Warm Sepia, Dark Ink, and OLED Black themes.
    pub fn entity_tag_colors(self, dimmed: bool) -> ([f32; 4], [f32; 4]) {
        if dimmed {
            return (
                self.dimmed_ink,
                mix_rgb(self.paper, self.dimmed_ink, 0.42),
            );
        }
        let dark = self.is_dark();
        let tint_w = if dark { 0.30 } else { 0.34 };
        let underline_w = if dark { 0.46 } else { 0.42 };
        (
            mix_rgb(self.ink, self.accent, tint_w),
            mix_rgb(self.paper, self.accent, underline_w),
        )
    }

    /// Returns a subtly attenuated palette for inline transcluded document blocks so they read
    /// naturally as part of the current document with only a whisper-faint dimming across all themes.
    pub fn transcluded_palette(self) -> Self {
        let dark = (0.2126 * self.paper[0] + 0.7152 * self.paper[1] + 0.0722 * self.paper[2]) < 0.4;
        let ink_fade = if dark { 0.08 } else { 0.09 };
        let surface_fade = if dark { 0.10 } else { 0.12 };
        Self {
            ink: mix_rgb(self.ink, self.paper, ink_fade),
            muted_ink: mix_rgb(self.muted_ink, self.paper, ink_fade),
            dimmed_ink: mix_rgb(self.dimmed_ink, self.paper, ink_fade * 0.5),
            accent: mix_rgb(self.accent, self.paper, ink_fade),
            code_bg: mix_rgb(self.code_bg, self.paper, surface_fade),
            border: mix_rgb(self.border, self.paper, surface_fade),
            ..self
        }
    }

    /// Returns `(border_color, fill_color)` for the restrained rounded box around a transclusion
    /// block when hovered, active, or unconfigured/broken.
    pub fn transclusion_box_colors(self, active: bool, placeholder: bool) -> ([f32; 4], [f32; 4]) {
        let dark = (0.2126 * self.paper[0] + 0.7152 * self.paper[1] + 0.0722 * self.paper[2]) < 0.4;
        if placeholder {
            let mut border = if active {
                mix_rgb(self.paper, self.accent, if dark { 0.50 } else { 0.40 })
            } else {
                mix_rgb(self.paper, self.border, if dark { 0.88 } else { 0.80 })
            };
            border[3] = 0.90;
            let mut fill = mix_rgb(self.paper, self.code_bg, if dark { 0.55 } else { 0.48 });
            fill[3] = 0.85;
            return (border, fill);
        }
        let mut border = if active {
            mix_rgb(self.border, self.accent, if dark { 0.28 } else { 0.24 })
        } else {
            mix_rgb(self.paper, self.border, if dark { 0.72 } else { 0.65 })
        };
        border[3] = if active {
            if dark { 0.46 } else { 0.40 }
        } else if dark {
            0.34
        } else {
            0.30
        };
        let mut fill = self.ink;
        fill[3] = if dark { 0.014 } else { 0.009 };
        (border, fill)
    }
}

/// sRGB floating-point `[r, g, b, a]` colors shared by the wgpu renderer and Iced chrome.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemePalette {
    pub paper: [f32; 4],
    /// Quietly recessed wash for unfocused split panes in Tonal Focus Wash mode.
    pub paper_recessed: [f32; 4],
    pub chrome_bg: [f32; 4],
    pub ink: [f32; 4],
    pub muted_ink: [f32; 4],
    pub dimmed_ink: [f32; 4],
    pub accent: [f32; 4],
    pub selection: [f32; 4],
    pub search_match: [f32; 4],
    pub search_focus_match: [f32; 4],
    pub search_minimap_pill: [f32; 4],
    pub code_bg: [f32; 4],
    pub border: [f32; 4],
    pub caret: [f32; 4],
    pub spell_error: [f32; 4],
    pub spell_focus_bg: [f32; 4],
}
