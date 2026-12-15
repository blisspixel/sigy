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
    /// Native desktop Light Mode (warm alabaster canvas, deep slate ink).
    Light,
    /// Native desktop Dark Mode (deep obsidian cockpit, cool phosphor accents).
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
    /// Curated warm-alabaster Light Mode palette (all text >= 4.5:1 WCAG AA).
    #[must_use]
    pub const fn light() -> Self {
        Self {
            is_dark: false,
            high_contrast: false,
            canvas_bg: Color32::from_rgb(245, 246, 248),
            panel_bg: Color32::from_rgb(252, 253, 254),
            card_bg: Color32::from_rgb(236, 240, 245),
            border: Color32::from_rgb(192, 200, 212),
            text_primary: Color32::from_rgb(19, 25, 36),
            text_muted: Color32::from_rgb(68, 79, 96),
            accent: Color32::from_rgb(11, 95, 165),
            accent_text: Color32::from_rgb(255, 255, 255),
            ok: Color32::from_rgb(18, 114, 62),
            warn: Color32::from_rgb(154, 88, 0),
            danger: Color32::from_rgb(180, 35, 24),
            globe_ocean_day: Color32::from_rgb(218, 232, 246),
            globe_ocean_night: Color32::from_rgb(158, 179, 205),
            globe_graticule: Color32::from_rgb(174, 194, 216),
            globe_coast_day: Color32::from_rgb(31, 61, 89),
            globe_coast_night: Color32::from_rgb(20, 39, 60),
            globe_pin: Color32::from_rgb(196, 72, 16),
            globe_pin_selected: Color32::from_rgb(11, 95, 165),
            dvr_sealed: Color32::from_rgb(23, 128, 92),
            dvr_hold: Color32::from_rgb(11, 95, 165),
            dvr_gap: Color32::from_rgb(180, 35, 24),
            dvr_open_tail: Color32::from_rgb(154, 88, 0),
            dvr_playhead: Color32::from_rgb(19, 25, 36),
            meter_track: Color32::from_rgb(218, 224, 232),
            meter_low: Color32::from_rgb(18, 114, 62),
            meter_mid: Color32::from_rgb(176, 108, 0),
            meter_clip: Color32::from_rgb(180, 35, 24),
        }
    }

    /// Curated obsidian Dark Mode palette matching Sigy's listening desk identity.
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            is_dark: true,
            high_contrast: false,
            canvas_bg: Color32::from_rgb(13, 18, 24),
            panel_bg: Color32::from_rgb(19, 26, 35),
            card_bg: Color32::from_rgb(27, 36, 48),
            border: Color32::from_rgb(56, 71, 90),
            text_primary: Color32::from_rgb(235, 241, 248),
            text_muted: Color32::from_rgb(154, 171, 191),
            accent: Color32::from_rgb(56, 189, 248),
            accent_text: Color32::from_rgb(9, 17, 26),
            ok: Color32::from_rgb(52, 211, 153),
            warn: Color32::from_rgb(251, 191, 36),
            danger: Color32::from_rgb(248, 113, 113),
            globe_ocean_day: Color32::from_rgb(22, 41, 61),
            globe_ocean_night: Color32::from_rgb(11, 20, 31),
            globe_graticule: Color32::from_rgb(44, 67, 92),
            globe_coast_day: Color32::from_rgb(125, 211, 252),
            globe_coast_night: Color32::from_rgb(66, 128, 168),
            globe_pin: Color32::from_rgb(251, 191, 36),
            globe_pin_selected: Color32::from_rgb(52, 211, 153),
            dvr_sealed: Color32::from_rgb(16, 185, 129),
            dvr_hold: Color32::from_rgb(56, 189, 248),
            dvr_gap: Color32::from_rgb(239, 68, 68),
            dvr_open_tail: Color32::from_rgb(245, 158, 11),
            dvr_playhead: Color32::from_rgb(248, 250, 252),
            meter_track: Color32::from_rgb(30, 41, 55),
            meter_low: Color32::from_rgb(52, 211, 153),
            meter_mid: Color32::from_rgb(251, 191, 36),
            meter_clip: Color32::from_rgb(248, 113, 113),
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
            card_bg: Color32::from_rgb(242, 242, 242),
            border: Color32::from_rgb(0, 0, 0),
            text_primary: Color32::from_rgb(0, 0, 0),
            text_muted: Color32::from_rgb(38, 38, 38),
            accent: Color32::from_rgb(0, 62, 146),
            accent_text: Color32::from_rgb(255, 255, 255),
            ok: Color32::from_rgb(0, 92, 42),
            warn: Color32::from_rgb(122, 62, 0),
            danger: Color32::from_rgb(156, 0, 0),
            globe_ocean_day: Color32::from_rgb(235, 242, 250),
            globe_ocean_night: Color32::from_rgb(185, 198, 214),
            globe_graticule: Color32::from_rgb(110, 120, 134),
            globe_coast_day: Color32::from_rgb(0, 0, 0),
            globe_coast_night: Color32::from_rgb(0, 0, 0),
            globe_pin: Color32::from_rgb(156, 0, 0),
            globe_pin_selected: Color32::from_rgb(0, 62, 146),
            dvr_sealed: Color32::from_rgb(0, 92, 42),
            dvr_hold: Color32::from_rgb(0, 62, 146),
            dvr_gap: Color32::from_rgb(156, 0, 0),
            dvr_open_tail: Color32::from_rgb(122, 62, 0),
            dvr_playhead: Color32::from_rgb(0, 0, 0),
            meter_track: Color32::from_rgb(220, 220, 220),
            meter_low: Color32::from_rgb(0, 92, 42),
            meter_mid: Color32::from_rgb(122, 62, 0),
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
            panel_bg: Color32::from_rgb(8, 8, 8),
            card_bg: Color32::from_rgb(20, 20, 20),
            border: Color32::from_rgb(255, 255, 255),
            text_primary: Color32::from_rgb(255, 255, 255),
            text_muted: Color32::from_rgb(214, 214, 214),
            accent: Color32::from_rgb(110, 218, 255),
            accent_text: Color32::from_rgb(0, 0, 0),
            ok: Color32::from_rgb(102, 255, 166),
            warn: Color32::from_rgb(255, 224, 71),
            danger: Color32::from_rgb(255, 128, 128),
            globe_ocean_day: Color32::from_rgb(12, 24, 38),
            globe_ocean_night: Color32::from_rgb(0, 0, 0),
            globe_graticule: Color32::from_rgb(120, 140, 160),
            globe_coast_day: Color32::from_rgb(255, 255, 255),
            globe_coast_night: Color32::from_rgb(180, 225, 255),
            globe_pin: Color32::from_rgb(255, 224, 71),
            globe_pin_selected: Color32::from_rgb(102, 255, 166),
            dvr_sealed: Color32::from_rgb(102, 255, 166),
            dvr_hold: Color32::from_rgb(110, 218, 255),
            dvr_gap: Color32::from_rgb(255, 128, 128),
            dvr_open_tail: Color32::from_rgb(255, 224, 71),
            dvr_playhead: Color32::from_rgb(255, 255, 255),
            meter_track: Color32::from_rgb(38, 38, 38),
            meter_low: Color32::from_rgb(102, 255, 166),
            meter_mid: Color32::from_rgb(255, 224, 71),
            meter_clip: Color32::from_rgb(255, 128, 128),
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
        visuals.selection.bg_fill = self.accent;
        visuals.selection.stroke = Stroke::new(1.5, self.accent_text);
        visuals.widgets.noninteractive.bg_fill = self.card_bg;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.border);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text_primary);
        visuals.widgets.inactive.bg_fill = self.card_bg;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, self.border);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, self.text_primary);
        visuals.widgets.hovered.bg_fill = self.card_bg;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.5, self.accent);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, self.text_primary);
        visuals.widgets.active.bg_fill = self.accent;
        visuals.widgets.active.bg_stroke = Stroke::new(1.5, self.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.5, self.accent_text);
        visuals
    }
}

/// Apply the chosen [`ThemeMode`] to `egui::Context` and return its resolved [`DesktopPalette`].
#[must_use]
pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) -> DesktopPalette {
    let preference = match mode {
        ThemeMode::System => ThemePreference::System,
        ThemeMode::Light | ThemeMode::HighContrastLight => ThemePreference::Light,
        ThemeMode::Dark | ThemeMode::HighContrastDark => ThemePreference::Dark,
    };
    ctx.set_theme(preference);
    let palette = mode.resolve_palette(ctx.system_theme());
    ctx.set_visuals(palette.to_visuals());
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
}
