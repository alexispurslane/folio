//! Curated literary typography and paper themes (Paper Light, Warm Sepia, Dark Ink).

/// Curated writing theme preset.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum PaperTheme {
    #[default]
    PaperLight,
    WarmSepia,
    DarkInk,
}

impl PaperTheme {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::PaperLight => "Paper Light",
            Self::WarmSepia => "Warm Sepia",
            Self::DarkInk => "Dark Ink",
        }
    }

    pub fn all() -> [Self; 3] {
        [Self::PaperLight, Self::WarmSepia, Self::DarkInk]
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
