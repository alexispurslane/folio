//! Curated literary typography and paper themes (Paper Light, Warm Sepia, Dark Ink, OLED Black).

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
                search_minimap_pill: [0.847, 0.525, 0.055, 0.96],
                code_bg: [0.937, 0.925, 0.898, 1.0],
                border: [0.890, 0.875, 0.843, 1.0],
                caret: [0.114, 0.306, 0.847, 1.0],
                spell_error: [0.835, 0.196, 0.196, 0.92],
                spell_focus_bg: [0.996, 0.878, 0.878, 1.0],
            },
            Self::WarmSepia => ThemePalette {
                paper: [0.965, 0.941, 0.886, 1.0],
                paper_recessed: [0.937, 0.910, 0.851, 1.0],
                chrome_bg: [0.929, 0.898, 0.831, 1.0],
                ink: [0.165, 0.125, 0.090, 1.0],
                muted_ink: [0.467, 0.408, 0.341, 1.0],
                dimmed_ink: [0.737, 0.686, 0.608, 1.0],
                accent: [0.604, 0.204, 0.071, 1.0],
                selection: [0.922, 0.855, 0.753, 1.0],
                search_match: [0.980, 0.875, 0.520, 1.0],
                search_focus_match: [0.933, 0.725, 0.220, 1.0],
                search_minimap_pill: [0.765, 0.455, 0.055, 0.96],
                code_bg: [0.922, 0.886, 0.808, 1.0],
                border: [0.859, 0.816, 0.729, 1.0],
                caret: [0.604, 0.204, 0.071, 1.0],
                spell_error: [0.765, 0.180, 0.145, 0.92],
                spell_focus_bg: [0.955, 0.840, 0.790, 1.0],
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
                search_match: [0.471, 0.365, 0.098, 1.0],
                search_focus_match: [0.718, 0.533, 0.125, 1.0],
                search_minimap_pill: [0.945, 0.718, 0.208, 0.96],
                code_bg: [0.137, 0.145, 0.169, 1.0],
                border: [0.184, 0.196, 0.227, 1.0],
                caret: [0.431, 0.678, 0.988, 1.0],
                spell_error: [0.945, 0.412, 0.412, 0.95],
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
                search_match: [0.420, 0.320, 0.080, 1.0],
                search_focus_match: [0.718, 0.533, 0.125, 1.0],
                search_minimap_pill: [0.960, 0.730, 0.220, 0.96],
                code_bg: [0.067, 0.071, 0.082, 1.0],
                border: [0.145, 0.150, 0.165, 1.0],
                caret: [0.455, 0.706, 1.000, 1.0],
                spell_error: [0.960, 0.412, 0.412, 0.95],
                spell_focus_bg: [0.330, 0.130, 0.145, 1.0],
            },
        }
    }

    pub fn to_iced_theme(self) -> iced::Theme {
        let p = self.palette();
        let c = |rgba: [f32; 4]| iced::Color::from_rgba(rgba[0], rgba[1], rgba[2], rgba[3]);
        iced::Theme::custom(
            self.display_name().to_owned(),
            iced::theme::Palette {
                background: c(p.chrome_bg),
                text: c(p.ink),
                primary: c(p.accent),
                success: iced::Color::from_rgb(0.18, 0.62, 0.38),
                warning: iced::Color::from_rgb(0.85, 0.56, 0.14),
                danger: iced::Color::from_rgb(0.80, 0.24, 0.24),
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
    /// Returns accessible accent, soft background tint, and 1 px border colors for a GFM callout.
    pub fn callout_colors(self, kind: folio_core::CalloutKind) -> CalloutVisualColors {
        let dark = (0.2126 * self.paper[0] + 0.7152 * self.paper[1] + 0.0722 * self.paper[2]) < 0.4;
        let accent = match (kind, dark) {
            (folio_core::CalloutKind::Note, false) => [0.145, 0.388, 0.855, 1.0],
            (folio_core::CalloutKind::Note, true) => [0.455, 0.706, 0.988, 1.0],
            (folio_core::CalloutKind::Tip, false) => [0.118, 0.510, 0.306, 1.0],
            (folio_core::CalloutKind::Tip, true) => [0.353, 0.784, 0.545, 1.0],
            (folio_core::CalloutKind::Important, false) => [0.478, 0.255, 0.745, 1.0],
            (folio_core::CalloutKind::Important, true) => [0.729, 0.545, 0.973, 1.0],
            (folio_core::CalloutKind::Warning, false) => [0.690, 0.435, 0.055, 1.0],
            (folio_core::CalloutKind::Warning, true) => [0.933, 0.690, 0.255, 1.0],
            (folio_core::CalloutKind::Caution, false) => [0.773, 0.188, 0.188, 1.0],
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
        let dark = (0.2126 * self.paper[0] + 0.7152 * self.paper[1] + 0.0722 * self.paper[2]) < 0.4;
        match (kind, dark) {
            (folio_core::BlockFlagKind::Todo, false) => self.search_minimap_pill,
            (folio_core::BlockFlagKind::Todo, true) => self.search_minimap_pill,
            (folio_core::BlockFlagKind::Critique, false) => [0.145, 0.388, 0.855, 1.0],
            (folio_core::BlockFlagKind::Critique, true) => [0.455, 0.706, 0.988, 1.0],
            (folio_core::BlockFlagKind::Synopsis, false) => [0.106, 0.514, 0.431, 1.0],
            (folio_core::BlockFlagKind::Synopsis, true) => [0.325, 0.788, 0.678, 1.0],
            (folio_core::BlockFlagKind::Omitted, false) => self.muted_ink,
            (folio_core::BlockFlagKind::Omitted, true) => self.muted_ink,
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
    /// Paper Light, Warm Sepia, and Dark Ink themes.
    pub fn entity_tag_colors(self, dimmed: bool) -> ([f32; 4], [f32; 4]) {
        if dimmed {
            return (
                self.dimmed_ink,
                mix_rgb(self.paper, self.dimmed_ink, 0.42),
            );
        }
        let dark = (0.2126 * self.paper[0] + 0.7152 * self.paper[1] + 0.0722 * self.paper[2]) < 0.4;
        let tint_w = if dark { 0.30 } else { 0.34 };
        let underline_w = if dark { 0.46 } else { 0.42 };
        (
            mix_rgb(self.ink, self.accent, tint_w),
            mix_rgb(self.paper, self.accent, underline_w),
        )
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
