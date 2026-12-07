//! Bounded visual-identity comparison for issue #53.
//!
//! All observations are synthetic. This module verifies that the same three-state fixture
//! (Home, selected station on Globe, station detail with active listen/recording) preserves
//! identity, controls, long/CJK/RTL names, and equivalent monochrome/linear/high-contrast
//! routes at 80x24 and 132x40, and computes exact WCAG 2.1 contrast ratios for terminal-owned
//! dark, light, and external amber-phosphor ANSI slot palettes.

use super::*;
use crate::explorer::state::{Coordinates, Emphasis, Health, Modes, StationRow};

struct PaletteSpec {
    name: &'static str,
    bg: (u8, u8, u8),
    fg: (u8, u8, u8),
    accent: (u8, u8, u8),
    ok_live: (u8, u8, u8),
    attention: (u8, u8, u8),
    fail: (u8, u8, u8),
    record: (u8, u8, u8),
    favorite: (u8, u8, u8),
    muted: (u8, u8, u8),
}

const DARK_STANDARD: PaletteSpec = PaletteSpec {
    name: "Dark ANSI (gallery reference)",
    bg: (0x0c, 0x0f, 0x12),
    fg: (0xd9, 0xdf, 0xe7),
    accent: (0x3a, 0x96, 0xdd),
    ok_live: (0x16, 0xc6, 0x0c),
    attention: (0xf9, 0xf1, 0xa5),
    fail: (0xe7, 0x48, 0x56),
    record: (0xff, 0x6b, 0x6b),
    favorite: (0x61, 0xa8, 0xff),
    muted: (0x87, 0x91, 0x9d),
};

const LIGHT_STANDARD: PaletteSpec = PaletteSpec {
    name: "Light ANSI (high-readability terminal)",
    bg: (0xf7, 0xf8, 0xfa),
    fg: (0x1a, 0x1f, 0x26),
    accent: (0x00, 0x5b, 0x7f),
    ok_live: (0x11, 0x66, 0x2b),
    attention: (0x7a, 0x4f, 0x00),
    fail: (0xb4, 0x23, 0x18),
    record: (0xc6, 0x28, 0x28),
    favorite: (0x1d, 0x4e, 0xd8),
    muted: (0x57, 0x60, 0x6a),
};

const EXTERNAL_AMBER_PHOSPHOR: PaletteSpec = PaletteSpec {
    name: "External Amber Phosphor (P3 CRT ANSI profile)",
    bg: (0x0d, 0x09, 0x04),
    fg: (0xff, 0xb6, 0x42),
    accent: (0xff, 0xd9, 0x7d),
    ok_live: (0xa3, 0xe6, 0x35),
    attention: (0xff, 0xcf, 0x40),
    fail: (0xff, 0x6b, 0x4a),
    record: (0xff, 0x82, 0x66),
    favorite: (0x7c, 0xc4, 0xff),
    muted: (0xa6, 0x7c, 0x37),
};

const EXTERNAL_GREEN_PHOSPHOR: PaletteSpec = PaletteSpec {
    name: "External Green Phosphor (P1 CRT ANSI profile)",
    bg: (0x06, 0x0e, 0x08),
    fg: (0x52, 0xf2, 0x7a),
    accent: (0x9c, 0xff, 0xb5),
    ok_live: (0x7a, 0xff, 0x99),
    attention: (0xe8, 0xe8, 0x64),
    fail: (0xff, 0x70, 0x66),
    record: (0xff, 0x8a, 0x7a),
    favorite: (0x75, 0xd4, 0xff),
    muted: (0x45, 0x9e, 0x5c),
};

fn srgb_channel(channel: u8) -> f64 {
    let value = f64::from(channel) / 255.0;
    if value <= 0.03928 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance((r, g, b): (u8, u8, u8)) -> f64 {
    0.2126 * srgb_channel(r) + 0.7152 * srgb_channel(g) + 0.0722 * srgb_channel(b)
}

fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
    let la = luminance(a);
    let lb = luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn study_desk() -> Desk {
    let mut desk = sample_desk();
    desk.stations = vec![
        StationRow {
            id: "00000000-0000-4000-8000-000000000101".into(),
            name: "North Coast Relay / 東京放送 FM 84.7 / إذاعة المتوسط".into(),
            favorite: true,
            directory_health: Health::Succeeded,
            directory_languages: "english, japanese, arabic".into(),
            observed_ms: 4_000,
            hls: false,
            coordinates: Some(Coordinates {
                latitude: 35.6762,
                longitude: 139.6503,
            }),
            metadata: None,
        },
        StationRow {
            id: "00000000-0000-4000-8000-000000000102".into(),
            name: "Radio-Canada Montréal Premie\u{300}re".into(),
            favorite: false,
            directory_health: Health::Succeeded,
            directory_languages: "french".into(),
            observed_ms: 4_000,
            hls: false,
            coordinates: Some(Coordinates {
                latitude: 45.5017,
                longitude: -73.5673,
            }),
            metadata: None,
        },
    ];
    desk
}

fn study_model(presentation: Modes) -> Explorer {
    let mut explorer = Explorer::new(presentation, 10_000);
    explorer.apply_desk(study_desk());
    explorer
}

fn check_three_states(
    label: &str,
    presentation: Modes,
    expect_color: bool,
    width: u16,
    height: u16,
) {
    // State 1: Home
    let mut home = study_model(presentation);
    home.handle(Key::Char('0'));
    let (home_text, home_colored) = frame(&home, width, height);
    assert_eq!(home_colored, expect_color, "{label} home {width}x{height}");
    assert!(home_text.contains("Sigy"), "{label} home missing brand");
    assert!(
        home_text.contains("Find stations") && home_text.contains("Globe"),
        "{label} home missing task rows"
    );
    assert!(
        home_text.contains("Listen:") && home_text.contains("REC"),
        "{label} home missing live listen/recording state"
    );
    assert!(
        home_text.contains("? more"),
        "{label} home missing help hint"
    );

    // State 2: Selected station on Globe
    let mut globe = study_model(presentation);
    globe.handle(Key::Char('7'));
    globe.handle(Key::Char('c'));
    let (globe_text, globe_colored) = frame(&globe, width, height);
    assert_eq!(
        globe_colored, expect_color,
        "{label} globe {width}x{height}"
    );
    assert!(
        globe_text.contains("Globe centered 140E 36N"),
        "{label} globe {width}x{height}: {globe_text}"
    );
    assert!(
        globe_text.contains("(approximate)"),
        "{label} globe header lost qualifier at {width}x{height}: {globe_text}"
    );
    assert!(
        globe_text.contains("North Coast Relay"),
        "{label} globe missing selected station at {width}x{height}"
    );
    assert!(globe_text.contains("? more"), "{label} globe missing hints");

    // State 3: Station detail with active listen/recording state
    let mut detail = study_model(presentation);
    detail.handle(Key::Char('1'));
    detail.handle(Key::Enter);
    let (detail_text, detail_colored) = frame(&detail, width, height);
    let detail_expect_color = expect_color && label != "high-contrast";
    assert_eq!(
        detail_colored, detail_expect_color,
        "{label} detail {width}x{height}"
    );
    assert!(
        detail_text.contains("North Coast Relay")
            && detail_text.contains("東京放送")
            && detail_text.contains("إذاعة المتوسط"),
        "{label} detail lost multilingual name at {width}x{height}: {detail_text}"
    );
    assert!(
        detail_text.contains("Library capture snapshot: 1 active")
            && detail_text.contains("Library play-session snapshot: listen-1 | running"),
        "{label} detail missing truthful capture/listen state at {width}x{height}"
    );
    assert!(
        detail_text.contains("Esc") && detail_text.contains("quit"),
        "{label} detail missing back/quit hints"
    );
}

#[test]
fn identity_study_preserves_three_states_scripts_and_accessibility_at_80x24_and_132x40() {
    let mode_matrix = [
        (
            "color-standard",
            Modes {
                reduced_motion: true,
                linear: false,
                monochrome: false,
                emphasis: Emphasis::Standard,
            },
            true,
        ),
        (
            "monochrome",
            Modes {
                reduced_motion: true,
                linear: false,
                monochrome: true,
                emphasis: Emphasis::Standard,
            },
            false,
        ),
        (
            "linear",
            Modes {
                reduced_motion: true,
                linear: true,
                monochrome: true,
                emphasis: Emphasis::Standard,
            },
            false,
        ),
        (
            "high-contrast",
            Modes {
                reduced_motion: true,
                linear: false,
                monochrome: false,
                emphasis: Emphasis::HighContrast,
            },
            true,
        ),
    ];

    for (label, presentation, expect_color) in mode_matrix {
        for (width, height) in [(80, 24), (132, 40)] {
            check_three_states(label, presentation, expect_color, width, height);
        }
    }
}

#[test]
fn external_phosphor_and_reference_palettes_meet_wcag_aa_contrast_across_all_roles() {
    for palette in [
        DARK_STANDARD,
        LIGHT_STANDARD,
        EXTERNAL_AMBER_PHOSPHOR,
        EXTERNAL_GREEN_PHOSPHOR,
    ] {
        let roles = [
            ("text", palette.fg),
            ("accent", palette.accent),
            ("ok/live", palette.ok_live),
            ("attention", palette.attention),
            ("fail", palette.fail),
            ("record", palette.record),
            ("favorite", palette.favorite),
            ("muted", palette.muted),
        ];
        for (role, color) in roles {
            let ratio = contrast(color, palette.bg);
            assert!(
                ratio >= 4.5,
                "{} role {role} contrast {ratio:.2}:1 fell below WCAG AA 4.5:1",
                palette.name
            );
        }
        // Selection uses reverse video (bg on fg); contrast equals text-on-bg.
        assert!(contrast(palette.bg, palette.fg) >= 7.0, "{}", palette.name);
    }
}
