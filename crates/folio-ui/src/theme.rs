//! Curated literary typography and paper themes (Paper Light, Warm Sepia, Dark Ink).

/// Curated writing theme preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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
                paper: [0.980, 0.973, 0.957, 1.0],
                chrome_bg: [0.945, 0.937, 0.918, 1.0],
                ink: [0.110, 0.098, 0.090, 1.0],
                muted_ink: [0.471, 0.443, 0.424, 1.0],
                dimmed_ink: [0.725, 0.702, 0.663, 1.0],
                accent: [0.114, 0.306, 0.847, 1.0],
                selection: [0.859, 0.918, 0.996, 1.0],
                search_match: [0.996, 0.941, 0.541, 1.0],
                code_bg: [0.949, 0.937, 0.914, 1.0],
                border: [0.878, 0.863, 0.835, 1.0],
                caret: [0.114, 0.306, 0.847, 1.0],
            },
            Self::WarmSepia => ThemePalette {
                paper: [0.961, 0.937, 0.878, 1.0],
                chrome_bg: [0.925, 0.894, 0.820, 1.0],
                ink: [0.169, 0.129, 0.094, 1.0],
                muted_ink: [0.522, 0.459, 0.388, 1.0],
                dimmed_ink: [0.749, 0.702, 0.624, 1.0],
                accent: [0.604, 0.204, 0.071, 1.0],
                selection: [0.922, 0.855, 0.753, 1.0],
                search_match: [0.980, 0.875, 0.520, 1.0],
                code_bg: [0.925, 0.890, 0.808, 1.0],
                border: [0.855, 0.812, 0.722, 1.0],
                caret: [0.604, 0.204, 0.071, 1.0],
            },
            Self::DarkInk => ThemePalette {
                paper: [0.082, 0.086, 0.098, 1.0],
                chrome_bg: [0.110, 0.118, 0.133, 1.0],
                ink: [0.902, 0.894, 0.875, 1.0],
                muted_ink: [0.545, 0.557, 0.596, 1.0],
                dimmed_ink: [0.314, 0.325, 0.369, 1.0],
                accent: [0.376, 0.647, 0.980, 1.0],
                selection: [0.141, 0.204, 0.302, 1.0],
                search_match: [0.471, 0.365, 0.098, 1.0],
                code_bg: [0.114, 0.122, 0.141, 1.0],
                border: [0.165, 0.176, 0.208, 1.0],
                caret: [0.376, 0.647, 0.980, 1.0],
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
    pub chrome_bg: [f32; 4],
    pub ink: [f32; 4],
    pub muted_ink: [f32; 4],
    pub dimmed_ink: [f32; 4],
    pub accent: [f32; 4],
    pub selection: [f32; 4],
    pub search_match: [f32; 4],
    pub code_bg: [f32; 4],
    pub border: [f32; 4],
    pub caret: [f32; 4],
}
