//! Native Light, Dark, System-follow, and WCAG AA/AAA High-Contrast themes for Sigy Desktop.
//!
//! While the terminal README hero stays dark-only, the native macOS/Linux/Windows desktop
//! application follows the OS appearance by default and lets users switch explicitly between
//! System, Light, Dark, High-Contrast Light, and High-Contrast Dark modes at any time.

use eframe::egui::{self, Color32, Stroke, Theme, ThemePreference, Visuals};

/// User-selectable appearance mode in the native desktop workstation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// Follow the operating system's current Light or Dark appearance automatically.
    #[default]
    System,
    /// Native desktop Light Mode (warm white and graphite).
    Light,
    /// Native desktop Dark Mode (warm white and graphite).
    Dark,
    /// High-contrast Light palette targeting >= 7:1 text contrast.
    HighContrastLight,
    /// High-contrast Dark palette targeting >= 7:1 text contrast.
    HighContrastDark,
}

impl ThemeMode {
    /// Human-readable label shown in the toolbar selector.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::HighContrastLight => "HC Light",
            Self::HighContrastDark => "HC Dark",
        }
    }

    /// Cycle through all five desktop appearance modes (`T` keyboard shortcut).
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::HighContrastLight,
            Self::HighContrastLight => Self::HighContrastDark,
            Self::HighContrastDark => Self::System,
        }
    }

    /// Parse a CLI flag value (`system`, `light`, `dark`, `hc-light`, `hc-dark`).
    #[must_use]
    pub fn parse_flag(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            "hc-light" => Some(Self::HighContrastLight),
            "hc-dark" => Some(Self::HighContrastDark),
            _ => None,
        }
    }

    /// Resolve the concrete palette given the current OS light/dark theme hint.
    #[must_use]
    pub const fn resolve_palette(self, system_theme: Option<Theme>) -> DesktopPalette {
        match self {
            Self::System => match system_theme {
                Some(Theme::Light) => DesktopPalette::light(),
                Some(Theme::Dark) | None => DesktopPalette::dark(),
            },
            Self::Light => DesktopPalette::light(),
            Self::Dark => DesktopPalette::dark(),
            Self::HighContrastLight => DesktopPalette::high_contrast_light(),
            Self::HighContrastDark => DesktopPalette::high_contrast_dark(),
        }
    }
}

/// Semantic color tokens shared across widgets, the World Desk globe, DVR timeline, and PCM meter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopPalette {
    pub is_dark: bool,
    pub high_contrast: bool,
    pub canvas_bg: Color32,
    pub panel_bg: Color32,
    pub card_bg: Color32,
    pub border: Color32,
    pub text_primary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_text: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub danger: Color32,
    pub globe_ocean_day: Color32,
    pub globe_ocean_night: Color32,
    pub globe_graticule: Color32,
    pub globe_coast_day: Color32,
    pub globe_coast_night: Color32,
    pub globe_pin: Color32,
    pub globe_pin_selected: Color32,
    pub dvr_sealed: Color32,
    pub dvr_hold: Color32,
    pub dvr_gap: Color32,
    pub dvr_open_tail: Color32,
    pub dvr_playhead: Color32,
    pub meter_track: Color32,
    pub meter_low: Color32,
    pub meter_mid: Color32,
    pub meter_clip: Color32,
}

impl DesktopPalette {
    /// Curated warm white and graphite Light Mode palette (all text >= 4.5:1 WCAG AA; warm white and graphite).
    #[must_use]
    pub const fn light() -> Self {
        Self {
            is_dark: false,
            high_contrast: false,
            canvas_bg: Color32::from_rgb(247, 246, 243),
            panel_bg: Color32::from_rgb(255, 255, 255),
            card_bg: Color32::from_rgb(239, 238, 235),
            border: Color32::from_rgb(214, 212, 207),
            text_primary: Color32::from_rgb(28, 28, 27),
            text_muted: Color32::from_rgb(88, 87, 84),
            accent: Color32::from_rgb(30, 30, 29),
            accent_text: Color32::from_rgb(255, 255, 255),
            ok: Color32::from_rgb(22, 103, 45),
            warn: Color32::from_rgb(132, 72, 0),
            danger: Color32::from_rgb(171, 32, 45),
            globe_ocean_day: Color32::from_rgb(240, 239, 235),
            globe_ocean_night: Color32::from_rgb(197, 196, 192),
            globe_graticule: Color32::from_rgb(188, 187, 183),
            globe_coast_day: Color32::from_rgb(73, 72, 68),
            globe_coast_night: Color32::from_rgb(52, 51, 49),
            globe_pin: Color32::from_rgb(155, 65, 18),
            globe_pin_selected: Color32::from_rgb(30, 30, 29),
            dvr_sealed: Color32::from_rgb(22, 118, 42),
            dvr_hold: Color32::from_rgb(29, 78, 216),
            dvr_gap: Color32::from_rgb(180, 28, 28),
            dvr_open_tail: Color32::from_rgb(146, 82, 0),
            dvr_playhead: Color32::from_rgb(28, 25, 23),
            meter_track: Color32::from_rgb(224, 218, 210),
            meter_low: Color32::from_rgb(22, 118, 42),
            meter_mid: Color32::from_rgb(166, 94, 0),
            meter_clip: Color32::from_rgb(180, 28, 28),
        }
    }

    /// Curated warm white and graphite Dark Mode palette (zero cyan/teal; warm white and graphite).
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            is_dark: true,
            high_contrast: false,
            canvas_bg: Color32::from_rgb(19, 19, 19),
            panel_bg: Color32::from_rgb(27, 27, 27),
            card_bg: Color32::from_rgb(39, 39, 39),
            border: Color32::from_rgb(59, 59, 59),
            text_primary: Color32::from_rgb(246, 246, 245),
            text_muted: Color32::from_rgb(182, 182, 180),
            accent: Color32::from_rgb(244, 244, 242),
            accent_text: Color32::from_rgb(21, 21, 21),
            ok: Color32::from_rgb(114, 223, 150),
            warn: Color32::from_rgb(255, 194, 114),
            danger: Color32::from_rgb(255, 134, 142),
            globe_ocean_day: Color32::from_rgb(61, 61, 60),
            globe_ocean_night: Color32::from_rgb(26, 26, 26),
            globe_graticule: Color32::from_rgb(80, 80, 79),
            globe_coast_day: Color32::from_rgb(220, 220, 217),
            globe_coast_night: Color32::from_rgb(160, 160, 156),
            globe_pin: Color32::from_rgb(255, 192, 114),
            globe_pin_selected: Color32::from_rgb(244, 244, 242),
            dvr_sealed: Color32::from_rgb(74, 212, 102),
            dvr_hold: Color32::from_rgb(96, 154, 255),
            dvr_gap: Color32::from_rgb(244, 98, 98),
            dvr_open_tail: Color32::from_rgb(245, 182, 54),
            dvr_playhead: Color32::from_rgb(250, 246, 240),
            meter_track: Color32::from_rgb(48, 43, 38),
            meter_low: Color32::from_rgb(74, 212, 102),
            meter_mid: Color32::from_rgb(245, 182, 54),
            meter_clip: Color32::from_rgb(244, 98, 98),
        }
    }

    /// High-contrast Light Mode palette (primary text >= 15:1, muted >= 7:1 WCAG AAA).
    #[must_use]
    pub const fn high_contrast_light() -> Self {
        Self {
            is_dark: false,
            high_contrast: true,
            canvas_bg: Color32::from_rgb(255, 255, 255),
            panel_bg: Color32::from_rgb(255, 255, 255),
            card_bg: Color32::from_rgb(242, 240, 236),
            border: Color32::from_rgb(0, 0, 0),
            text_primary: Color32::from_rgb(0, 0, 0),
            text_muted: Color32::from_rgb(38, 36, 34),
            accent: Color32::from_rgb(132, 44, 0),
            accent_text: Color32::from_rgb(255, 255, 255),
            ok: Color32::from_rgb(0, 96, 24),
            warn: Color32::from_rgb(118, 56, 0),
            danger: Color32::from_rgb(156, 0, 0),
            globe_ocean_day: Color32::from_rgb(242, 238, 232),
            globe_ocean_night: Color32::from_rgb(198, 192, 184),
            globe_graticule: Color32::from_rgb(120, 114, 108),
            globe_coast_day: Color32::from_rgb(0, 0, 0),
            globe_coast_night: Color32::from_rgb(0, 0, 0),
            globe_pin: Color32::from_rgb(132, 44, 0),
            globe_pin_selected: Color32::from_rgb(12, 58, 178),
            dvr_sealed: Color32::from_rgb(0, 96, 24),
            dvr_hold: Color32::from_rgb(12, 58, 178),
            dvr_gap: Color32::from_rgb(156, 0, 0),
            dvr_open_tail: Color32::from_rgb(118, 56, 0),
            dvr_playhead: Color32::from_rgb(0, 0, 0),
            meter_track: Color32::from_rgb(224, 220, 214),
            meter_low: Color32::from_rgb(0, 96, 24),
            meter_mid: Color32::from_rgb(118, 56, 0),
            meter_clip: Color32::from_rgb(156, 0, 0),
        }
    }

    /// High-contrast Dark Mode palette (primary text >= 15:1, muted >= 7:1 WCAG AAA).
    #[must_use]
    pub const fn high_contrast_dark() -> Self {
        Self {
            is_dark: true,
            high_contrast: true,
            canvas_bg: Color32::from_rgb(0, 0, 0),
            panel_bg: Color32::from_rgb(10, 9, 8),
            card_bg: Color32::from_rgb(22, 20, 18),
            border: Color32::from_rgb(255, 255, 255),
            text_primary: Color32::from_rgb(255, 255, 255),
            text_muted: Color32::from_rgb(220, 216, 210),
            accent: Color32::from_rgb(255, 166, 77),
            accent_text: Color32::from_rgb(0, 0, 0),
            ok: Color32::from_rgb(94, 242, 122),
            warn: Color32::from_rgb(255, 214, 70),
            danger: Color32::from_rgb(255, 118, 118),
            globe_ocean_day: Color32::from_rgb(24, 21, 18),
            globe_ocean_night: Color32::from_rgb(0, 0, 0),
            globe_graticule: Color32::from_rgb(130, 122, 112),
            globe_coast_day: Color32::from_rgb(255, 255, 255),
            globe_coast_night: Color32::from_rgb(212, 198, 178),
            globe_pin: Color32::from_rgb(255, 214, 70),
            globe_pin_selected: Color32::from_rgb(122, 174, 255),
            dvr_sealed: Color32::from_rgb(94, 242, 122),
            dvr_hold: Color32::from_rgb(122, 174, 255),
            dvr_gap: Color32::from_rgb(255, 118, 118),
            dvr_open_tail: Color32::from_rgb(255, 214, 70),
            dvr_playhead: Color32::from_rgb(255, 255, 255),
            meter_track: Color32::from_rgb(38, 35, 32),
            meter_low: Color32::from_rgb(94, 242, 122),
            meter_mid: Color32::from_rgb(255, 214, 70),
            meter_clip: Color32::from_rgb(255, 118, 118),
        }
    }

    /// Build `egui::Visuals` aligned with this semantic palette.
    #[must_use]
    pub fn to_visuals(self) -> Visuals {
        let mut visuals = if self.is_dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };
        visuals.panel_fill = self.panel_bg;
        visuals.window_fill = self.panel_bg;
        visuals.extreme_bg_color = self.canvas_bg;
        visuals.faint_bg_color = self.card_bg;
        visuals.override_text_color = Some(self.text_primary);
        visuals.weak_text_color = Some(self.text_muted);
        visuals.hyperlink_color = self.accent;
        visuals.warn_fg_color = self.warn;
        visuals.error_fg_color = self.danger;
        visuals.selection.bg_fill = if self.high_contrast {
            self.card_bg
        } else {
            self.panel_bg.lerp_to_gamma(self.accent, 0.17)
        };
        visuals.widgets.inactive.weak_bg_fill = self.card_bg;
        visuals.widgets.hovered.weak_bg_fill = visuals.selection.bg_fill;
        for widget in [
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.noninteractive,
        ] {
            widget.corner_radius = 7.into();
        }
        visuals.selection.stroke = Stroke::new(1.5, self.accent);
        visuals.widgets.noninteractive.bg_fill = self.card_bg;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.border);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text_primary);
        visuals.widgets.inactive.bg_fill = self.card_bg;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, self.border);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, self.text_primary);
        visuals.widgets.hovered.bg_fill = self.card_bg;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.5, self.accent);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, self.text_primary);
        visuals.widgets.active.bg_fill = self.card_bg;
        visuals.widgets.active.weak_bg_fill = self.card_bg;
        visuals.widgets.active.bg_stroke = Stroke::new(2.0, self.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.5, self.text_primary);
        visuals
    }
}

/// Register light and dark pairs independently of OS appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accent {
    pub name: &'static str,
    pub light: Color32,
    pub dark: Color32,
}

pub const GRAPHITE: Accent = Accent {
    name: "Graphite",
    light: DesktopPalette::light().accent,
    dark: DesktopPalette::dark().accent,
};

pub const ACCENTS: &[Accent] = &[
    Accent {
        name: "Violet",
        light: Color32::from_rgb(86, 52, 189),
        dark: Color32::from_rgb(187, 166, 255),
    },
    Accent {
        name: "Copper",
        light: Color32::from_rgb(148, 58, 8),
        dark: Color32::from_rgb(255, 167, 99),
    },
    Accent {
        name: "Rose",
        light: Color32::from_rgb(157, 24, 78),
        dark: Color32::from_rgb(255, 150, 192),
    },
    GRAPHITE,
    Accent {
        name: "Carmine",
        light: Color32::from_rgb(177, 16, 49),
        dark: Color32::from_rgb(255, 140, 146),
    },
    Accent {
        name: "Sienna",
        light: Color32::from_rgb(131, 64, 14),
        dark: Color32::from_rgb(247, 176, 103),
    },
    Accent {
        name: "Grove",
        light: Color32::from_rgb(47, 97, 48),
        dark: Color32::from_rgb(160, 215, 144),
    },
];

impl Default for Accent {
    fn default() -> Self {
        GRAPHITE
    }
}

impl std::str::FromStr for Accent {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if let Some(accent) = ACCENTS.iter().find(|a| a.name.eq_ignore_ascii_case(value)) {
            return Ok(*accent);
        }
        let (light, dark) = value
            .split_once(',')
            .ok_or("use an accent name or light,dark RGB pair")?;
        Ok(Self {
            name: "Custom",
            light: parse_color(light, DesktopPalette::light())?,
            dark: parse_color(dark, DesktopPalette::dark())?,
        })
    }
}

fn parse_color(value: &str, palette: DesktopPalette) -> Result<Color32, &'static str> {
    let hex = value.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected six hexadecimal RGB digits");
    }
    let color = Color32::from_hex(&format!("#{hex}")).map_err(|_| "invalid RGB value")?;
    if [
        palette.canvas_bg,
        palette.panel_bg,
        palette.card_bg,
        palette.accent_text,
    ]
    .iter()
    .any(|&surface| contrast_ratio(color, surface) < 4.5)
    {
        return Err("accent must have 4.5:1 contrast against its surfaces and button text");
    }
    Ok(color)
}

impl Accent {
    #[must_use]
    pub fn apply(self, mut palette: DesktopPalette) -> DesktopPalette {
        if palette.high_contrast {
            return palette;
        }
        let dark = palette.is_dark;
        palette.accent = if dark { self.dark } else { self.light };
        palette.globe_pin_selected = palette.accent;
        // Tonal adaptations of Wada I-122, I-269 and I-005. Separate map
        // pigments keep the land, sea and stations distinct at either brightness.
        let rgb = Color32::from_rgb;
        let (paper, sea, land, pin) = match self.name {
            "Carmine" => (
                rgb(253, 191, 104),
                rgb(37, 113, 73),
                rgb(253, 191, 104),
                rgb(204, 18, 54),
            ),
            "Sienna" => (
                rgb(187, 113, 37),
                rgb(128, 38, 38),
                rgb(163, 106, 165),
                rgb(187, 113, 37),
            ),
            "Grove" => (
                rgb(67, 119, 66),
                rgb(21, 65, 152),
                rgb(67, 119, 66),
                rgb(67, 119, 66),
            ),
            "Graphite" | "Custom" => return palette,
            _ => (
                palette.accent,
                palette.accent,
                palette.accent,
                palette.globe_pin,
            ),
        };
        palette.canvas_bg = palette.canvas_bg.lerp_to_gamma(paper, 0.045);
        palette.panel_bg = palette.panel_bg.lerp_to_gamma(paper, 0.025);
        palette.card_bg = palette.card_bg.lerp_to_gamma(paper, 0.045);
        palette.globe_ocean_day = palette
            .globe_ocean_day
            .lerp_to_gamma(sea, if dark { 0.45 } else { 0.18 });
        palette.globe_ocean_night = palette
            .globe_ocean_night
            .lerp_to_gamma(sea, if dark { 0.23 } else { 0.32 });
        palette.globe_coast_day = palette
            .globe_coast_day
            .lerp_to_gamma(land, if dark { 0.55 } else { 0.23 });
        palette.globe_coast_night = palette
            .globe_coast_night
            .lerp_to_gamma(land, if dark { 0.48 } else { 0.16 });
        palette.globe_pin = pin.lerp_to_gamma(
            if dark { Color32::WHITE } else { Color32::BLACK },
            if dark { 0.44 } else { 0.22 },
        );
        palette
    }
}

/// Apply the chosen [`ThemeMode`] to `egui::Context` and return its resolved [`DesktopPalette`].
#[must_use]
pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) -> DesktopPalette {
    apply_accent(ctx, mode, Accent::default())
}

pub(crate) fn apply_accent(ctx: &egui::Context, mode: ThemeMode, accent: Accent) -> DesktopPalette {
    let preference = match mode {
        ThemeMode::System => ThemePreference::System,
        ThemeMode::Light | ThemeMode::HighContrastLight => ThemePreference::Light,
        ThemeMode::Dark | ThemeMode::HighContrastDark => ThemePreference::Dark,
    };
    ctx.set_theme(preference);
    let palette = accent.apply(mode.resolve_palette(ctx.system_theme()));
    ctx.global_style_mut(|style| {
        style.visuals = palette.to_visuals();
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.spacing.interact_size.y = 28.0;
        style.spacing.text_edit_width = 210.0;
        for (kind, size) in [
            (egui::TextStyle::Heading, 21.0),
            (egui::TextStyle::Body, 14.0),
            (egui::TextStyle::Button, 14.0),
        ] {
            style
                .text_styles
                .insert(kind, egui::FontId::proportional(size));
        }
    });
    palette
}

/// Compute exact WCAG 2.1 contrast ratio (`1.0..=21.0`) between two sRGB colors.
#[must_use]
pub fn contrast_ratio(a: Color32, b: Color32) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let lighter = la.max(lb);
    let darker = la.min(lb);
    (lighter + 0.05) / (darker + 0.05)
}

fn relative_luminance(color: Color32) -> f64 {
    let r = linearize_channel(color.r());
    let g = linearize_channel(color.g());
    let b = linearize_channel(color.b());
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn linearize_channel(channel: u8) -> f64 {
    let srgb = f64::from(channel) / 255.0;
    if srgb <= 0.03928 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}

/// Lossless-lint-safe IEEE 754 `f64` to `f32` helper for screen coordinates.
#[must_use]
pub(crate) fn f64_to_f32(value: f64) -> f32 {
    if !value.is_finite() || value == 0.0 {
        return 0.0;
    }
    let bits = value.to_bits();
    let sign = u32::from((bits >> 63) != 0) << 31;
    let exp = i32::try_from((bits >> 52) & 0x7ff).unwrap_or(0) - 1023;
    let mantissa = u32::try_from((bits & 0x000f_ffff_ffff_ffff) >> 29).unwrap_or(0);
    if exp < -126 {
        return 0.0;
    }
    if exp > 127 {
        return f32::from_bits(sign | (0xfe << 23) | 0x007f_ffff);
    }
    let biased = u32::try_from(exp + 127).unwrap_or(0);
    f32::from_bits(sign | (biased << 23) | mantissa)
}

pub(crate) fn surface(palette: &DesktopPalette) -> egui::Frame {
    egui::Frame::NONE
        .fill(palette.panel_bg)
        .corner_radius(12)
        .inner_margin(16)
        .stroke(Stroke::new(1.0, palette.border))
}
pub(crate) fn primary(label: &str, palette: &DesktopPalette) -> egui::Button<'static> {
    egui::Button::new(egui::RichText::new(label).color(palette.accent_text))
        .fill(palette.accent)
        .min_size(egui::vec2(112.0, 34.0))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_desktop_palettes_meet_wcag_aa_and_high_contrast_meets_aaa() {
        for palette in [DesktopPalette::light(), DesktopPalette::dark()] {
            assert!(contrast_ratio(palette.text_primary, palette.canvas_bg) >= 10.0);
            assert!(contrast_ratio(palette.text_primary, palette.panel_bg) >= 10.0);
            assert!(contrast_ratio(palette.text_primary, palette.card_bg) >= 8.0);
            assert!(contrast_ratio(palette.text_muted, palette.panel_bg) >= 4.5);
            assert!(contrast_ratio(palette.accent_text, palette.accent) >= 4.5);
            assert!(contrast_ratio(palette.ok, palette.panel_bg) >= 4.5);
            assert!(contrast_ratio(palette.warn, palette.panel_bg) >= 4.5);
            assert!(contrast_ratio(palette.danger, palette.panel_bg) >= 4.5);

            let visuals = palette.to_visuals();
            assert!(contrast_ratio(visuals.strong_text_color(), palette.panel_bg) >= 10.0);
            assert!(contrast_ratio(visuals.strong_text_color(), palette.card_bg) >= 8.0);
            assert!(contrast_ratio(visuals.weak_text_color(), palette.panel_bg) >= 4.5);
            assert!(
                contrast_ratio(
                    visuals.widgets.active.fg_stroke.color,
                    visuals.widgets.active.bg_fill
                ) >= 8.0
            );
        }

        for palette in [
            DesktopPalette::high_contrast_light(),
            DesktopPalette::high_contrast_dark(),
        ] {
            assert!(palette.high_contrast);
            assert!(contrast_ratio(palette.text_primary, palette.canvas_bg) >= 20.0);
            assert!(contrast_ratio(palette.text_muted, palette.panel_bg) >= 7.0);
            assert!(contrast_ratio(palette.accent_text, palette.accent) >= 7.0);
            assert!(contrast_ratio(palette.ok, palette.panel_bg) >= 7.0);
            assert!(contrast_ratio(palette.warn, palette.panel_bg) >= 7.0);
            assert!(contrast_ratio(palette.danger, palette.panel_bg) >= 7.0);

            let visuals = palette.to_visuals();
            assert!(contrast_ratio(visuals.strong_text_color(), palette.panel_bg) >= 15.0);
            assert!(contrast_ratio(visuals.strong_text_color(), palette.card_bg) >= 15.0);
            assert!(contrast_ratio(visuals.weak_text_color(), palette.panel_bg) >= 7.0);
            assert!(
                contrast_ratio(
                    visuals.widgets.active.fg_stroke.color,
                    visuals.widgets.active.bg_fill
                ) >= 15.0
            );
        }
    }

    #[test]
    fn graphite_default_and_color_families_follow_appearance() {
        assert_eq!(Accent::default(), GRAPHITE);
        for base in [DesktopPalette::light(), DesktopPalette::dark()] {
            assert_eq!(GRAPHITE.apply(base), base);
            for name in ["Carmine", "Sienna", "Grove"] {
                let Ok(family) = name.parse::<Accent>() else {
                    panic!("missing family")
                };
                let p = family.apply(base);
                assert_ne!(p.globe_ocean_day, base.globe_ocean_day);
                assert_ne!(p.globe_coast_day, base.globe_coast_day);
                for surface in [
                    p.panel_bg,
                    p.canvas_bg,
                    p.card_bg,
                    p.to_visuals().selection.bg_fill,
                ] {
                    assert!(contrast_ratio(p.text_muted, surface) >= 4.5, "{name}");
                }
            }
        }
    }

    #[test]
    fn custom_accents_validate_both_modes() {
        assert_eq!("cOPPer".parse::<Accent>(), Ok(ACCENTS[1]));
        let Ok(accent) = "5634bd,#bba6ff".parse::<Accent>() else {
            panic!("valid pair rejected")
        };
        assert_eq!(accent.light, ACCENTS[0].light);
        assert_eq!(accent.dark, ACCENTS[0].dark);
        for value in [
            "other",
            "ffffff,000000",
            "101010,121212",
            "123,ffffff",
            "unknown,123456",
            "abcdef00,123456",
        ] {
            assert!(value.parse::<Accent>().is_err());
        }
    }

    #[test]
    fn accent_families_preserve_text_contrast() {
        for accent in ACCENTS {
            for base in [
                DesktopPalette::light(),
                DesktopPalette::dark(),
                DesktopPalette::high_contrast_light(),
                DesktopPalette::high_contrast_dark(),
            ] {
                let p = accent.apply(base);
                assert_allowed_hue(accent.name, p.accent);
                if p.high_contrast {
                    assert_eq!(p.accent, base.accent);
                }
                for surface in [p.panel_bg, p.card_bg, p.canvas_bg, p.accent_text] {
                    assert!(
                        contrast_ratio(p.accent, surface)
                            >= if p.high_contrast { 7.0 } else { 4.5 },
                        "{}",
                        accent.name
                    );
                }
                assert!(contrast_ratio(p.text_primary, p.to_visuals().selection.bg_fill) >= 7.0);
            }
        }
    }

    #[test]
    fn theme_mode_cycle_parsing_and_system_resolution_work() {
        assert_eq!(ThemeMode::System.next(), ThemeMode::Light);
        assert_eq!(ThemeMode::Light.next(), ThemeMode::Dark);
        assert_eq!(ThemeMode::Dark.next(), ThemeMode::HighContrastLight);
        assert_eq!(
            ThemeMode::HighContrastLight.next(),
            ThemeMode::HighContrastDark
        );
        assert_eq!(ThemeMode::HighContrastDark.next(), ThemeMode::System);

        assert_eq!(ThemeMode::parse_flag("light"), Some(ThemeMode::Light));
        assert_eq!(ThemeMode::parse_flag("DARK"), Some(ThemeMode::Dark));
        assert_eq!(
            ThemeMode::parse_flag("hc-light"),
            Some(ThemeMode::HighContrastLight)
        );
        assert_eq!(
            ThemeMode::parse_flag("hc-dark"),
            Some(ThemeMode::HighContrastDark)
        );
        assert_eq!(ThemeMode::parse_flag("system"), Some(ThemeMode::System));
        assert_eq!(ThemeMode::parse_flag("invalid"), None);

        assert!(
            !ThemeMode::System
                .resolve_palette(Some(Theme::Light))
                .is_dark
        );
        assert!(ThemeMode::System.resolve_palette(Some(Theme::Dark)).is_dark);
        assert!(ThemeMode::System.resolve_palette(None).is_dark);
    }

    #[test]
    fn f64_to_f32_helper_preserves_sign_and_precision() {
        assert!((f64_to_f32(0.0)).abs() < 1e-6);
        assert!((f64_to_f32(0.75) - 0.75).abs() < 1e-6);
        assert!((f64_to_f32(-123.5) - (-123.5)).abs() < 1e-4);
        assert!((f64_to_f32(f64::NAN)).abs() < 1e-6);
        assert!((f64_to_f32(1e-200)).abs() < 1e-6);
        assert!(f64_to_f32(1e200).is_finite());
    }

    fn rgb_to_hsl(color: Color32) -> (f64, f64, f64) {
        let red = f64::from(color.r()) / 255.0;
        let green = f64::from(color.g()) / 255.0;
        let blue = f64::from(color.b()) / 255.0;
        let max = red.max(green).max(blue);
        let min = red.min(green).min(blue);
        let lightness = f64::midpoint(max, min);
        let delta = max - min;
        if delta <= 1e-9 {
            return (0.0, 0.0, lightness);
        }
        let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());
        let mut hue = if (max - red).abs() <= 1e-9 {
            (green - blue) / delta + if green < blue { 6.0 } else { 0.0 }
        } else if (max - green).abs() <= 1e-9 {
            (blue - red) / delta + 2.0
        } else {
            (red - green) / delta + 4.0
        };
        hue *= 60.0;
        (hue, saturation, lightness)
    }

    fn assert_allowed_hue(label: &str, color: Color32) {
        let (hue, sat, _) = rgb_to_hsl(color);
        if sat < 0.15 {
            return;
        }
        assert!(
            !(155.0..=205.0).contains(&hue),
            "{label} fell into forbidden cyan/teal/turquoise band (H={hue:.1}, S={sat:.2}, {color:?})"
        );
        assert!(
            !(55.0..=105.0).contains(&hue),
            "{label} fell into forbidden olive band (H={hue:.1}, S={sat:.2}, {color:?})"
        );
        assert!(
            !((205.0..=235.0).contains(&hue) && sat < 0.55),
            "{label} fell into desaturated denim band (H={hue:.1}, S={sat:.2}, {color:?})"
        );
    }

    #[test]
    fn palettes_and_egui_visuals_forbid_cyan_teal_denim_and_olive_hues() {
        for (name, palette) in [
            ("light", DesktopPalette::light()),
            ("dark", DesktopPalette::dark()),
            ("hc_light", DesktopPalette::high_contrast_light()),
            ("hc_dark", DesktopPalette::high_contrast_dark()),
        ] {
            for (slot, color) in [
                ("canvas_bg", palette.canvas_bg),
                ("panel_bg", palette.panel_bg),
                ("card_bg", palette.card_bg),
                ("border", palette.border),
                ("text_primary", palette.text_primary),
                ("text_muted", palette.text_muted),
                ("accent", palette.accent),
                ("accent_text", palette.accent_text),
                ("ok", palette.ok),
                ("warn", palette.warn),
                ("danger", palette.danger),
                ("globe_ocean_day", palette.globe_ocean_day),
                ("globe_ocean_night", palette.globe_ocean_night),
                ("globe_graticule", palette.globe_graticule),
                ("globe_coast_day", palette.globe_coast_day),
                ("globe_coast_night", palette.globe_coast_night),
                ("globe_pin", palette.globe_pin),
                ("globe_pin_selected", palette.globe_pin_selected),
                ("dvr_sealed", palette.dvr_sealed),
                ("dvr_hold", palette.dvr_hold),
                ("dvr_gap", palette.dvr_gap),
                ("dvr_open_tail", palette.dvr_open_tail),
                ("dvr_playhead", palette.dvr_playhead),
                ("meter_track", palette.meter_track),
                ("meter_low", palette.meter_low),
                ("meter_mid", palette.meter_mid),
                ("meter_clip", palette.meter_clip),
            ] {
                assert_allowed_hue(&format!("{name}.{slot}"), color);
            }

            let visuals = palette.to_visuals();
            for (slot, color) in [
                ("hyperlink_color", visuals.hyperlink_color),
                ("warn_fg_color", visuals.warn_fg_color),
                ("error_fg_color", visuals.error_fg_color),
                ("selection.bg_fill", visuals.selection.bg_fill),
                ("inactive.bg_fill", visuals.widgets.inactive.bg_fill),
                ("inactive.fg", visuals.widgets.inactive.fg_stroke.color),
                ("hovered.bg_stroke", visuals.widgets.hovered.bg_stroke.color),
                ("active.bg_fill", visuals.widgets.active.bg_fill),
            ] {
                assert_allowed_hue(&format!("{name}.visuals.{slot}"), color);
            }
        }
    }
}
