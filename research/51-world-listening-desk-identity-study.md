# 51. World-listening desk identity and optional phosphor expression

Reviewed: 2026-12-06. Status: bounded design and visual comparison concluding [issue #53](https://github.com/blisspixel/sigy/issues/53). No new theme flag, color-palette override, or terminal backend change is introduced. All rendered comparisons use synthetic offline fixtures; they establish presentation behavior only, not live reception, coverage, or acoustic qualification.

## Scope and grounding

[Interface language](../docs/design/interface-language.md) defines Sigy's presentation contract: terminal-owned 16-slot ANSI semantic roles, default foreground/background text, reverse video plus `>` for focus, no shipped palette or `--theme` flag, no RGB or 256-color dependency, and independent `SIGY_LINEAR`, `SIGY_MONOCHROME` (`NO_COLOR`), `SIGY_REDUCED_MOTION`, and `SIGY_HIGH_CONTRAST` switches.

The current explorer already separates Home, Globe, and focused station detail ([screen.rs](../crates/sigy/src/explorer/screen.rs)), renders real coastlines and geometric day/night terminator on the braille globe ([globe.rs](../crates/sigy/src/explorer/globe.rs)), and centralizes semantic roles ([style.rs](../crates/sigy/src/style.rs)). Issue #53 asked whether Sigy should retain that restrained terminal-owned contract, adopt a narrow art-direction refinement, or introduce an app-owned phosphor/BBS theme.

## Synthetic three-state comparison

The reproducible comparison lives in [`identity_study.rs`](../crates/sigy/src/explorer/screen/tests/identity_study.rs) and runs through the production Ratatui renderer (`cargo test --locked -p sigy --bin sigy identity_study`). Every state uses the same synthetic connected-service desk fixture with an active listen, an active recording (`● REC`), and multilingual station names (`North Coast Relay / 東京放送 FM 84.7 / إذاعة المتوسط` and `Radio-Canada Montréal Première`):

| State | 80x24 observations (synthetic) | 132x40 observations (synthetic) |
| --- | --- | --- |
| 1. Home | Single-line brand + service header, live listen/recording strip, 8 numbered task rows, and `? more` hint fit without decorative boxes or row waste. | Identical hierarchy with breathing room; zero empty ornamental panels. |
| 2. Selected station on Globe | Globe centered on `140E 36N` with geometric night, `(approximate)` header qualifier preserved without mid-word cut, selected station marker, and compact bottom station drawer. | Full-width `(approximate)` header, wide orthographic globe beside the 38-column station panel, selected station highlighted with `>` and reverse video. |
| 3. Station detail with active listen/recording | Single-pane inspect view preserving full Latin, CJK (`東京放送`), and RTL (`إذاعة المتوسط`) name, word-wrapped provenance notes (no mid-word splits or leading spaces), truthful capture/listen snapshots marked unlinked to the station, and `Esc`/`q` hints. | Side-by-side 42%/58% cached list and inspect detail separated by one light vertical rule (`│`), matching the single-rule contract. |

### Non-color, reduced-motion, and accessibility parity

Across all three states and both sizes (`80x24` and `132x40`), `identity_study` verifies:

- **Monochrome (`NO_COLOR=1`)**: zero ANSI color codes emitted; brand, selected station, favorite (`*`), live status, and hints remain unambiguous through position, `>`, reverse video, and literal words.
- **Linear (`SIGY_LINEAR=1`)**: sequential reading order with plain ASCII fallbacks, preserving every required identity, status, and hint without relying on spatial columns or braille maps.
- **High contrast (`SIGY_HIGH_CONTRAST=1`)**: default foreground + bold for general emphasis, reverse video for selection, and ANSI color reserved for live and failure states next to their words.
- **Reduced motion (`SIGY_REDUCED_MOTION=1`)**: removes ease-out turning and pulse timing without removing geography, station identity, or hints; no flicker, blur, or input-blocking intro exists.

## External phosphor profile vs. app-owned theme

Because Sigy binds strictly to standard ANSI slots rather than hardcoded RGB values, an external terminal color scheme can deliver a full-strength P3 amber phosphor or P1 green phosphor BBS/instrument aesthetic with zero code changes in Sigy.

WCAG 2.1 contrast ratios verified by `external_phosphor_and_reference_palettes_meet_wcag_aa_contrast_across_all_roles` against each palette's own background:

| Semantic role (ANSI slot) | Dark ANSI (`#0c0f12`) | Light ANSI (`#f7f8fa`) | External Amber Phosphor (`#0d0904`) | External Green Phosphor (`#060e08`) |
| --- | --- | --- | --- | --- |
| Text (default fg) | `#d9dfe7` (>= 4.5:1) | `#1a1f26` (>= 4.5:1) | `#ffb642` (>= 4.5:1) | `#52f27a` (>= 4.5:1) |
| Accent (default fg, bold; zero cyan) | `#d9dfe7` (>= 4.5:1) | `#1a1f26` (>= 4.5:1) | `#ffb642` (>= 4.5:1) | `#52f27a` (>= 4.5:1) |
| Ok / Live (ANSI 2 green) | `#16c60c` (>= 4.5:1) | `#11662b` (>= 4.5:1) | `#a3e635` (>= 4.5:1) | `#7aff99` (>= 4.5:1) |
| Attention (ANSI 3 yellow, bold) | `#f9f1a5` (>= 4.5:1) | `#7a4f00` (>= 4.5:1) | `#ffcf40` (>= 4.5:1) | `#e8e864` (>= 4.5:1) |
| Fail (ANSI 1 red) | `#e74856` (>= 4.5:1) | `#b42318` (>= 4.5:1) | `#ff6b4a` (>= 4.5:1) | `#ff7066` (>= 4.5:1) |
| Record (ANSI 9 bright red) | `#ff6b6b` (>= 4.5:1) | `#c62828` (>= 4.5:1) | `#ff8266` (>= 4.5:1) | `#ff8a7a` (>= 4.5:1) |
| Favorite (ANSI 12 bright blue) | `#61a8ff` (>= 4.5:1) | `#1d4ed8` (>= 4.5:1) | `#7cc4ff` (>= 4.5:1) | `#75d4ff` (>= 4.5:1) |
| Muted / Globe rim (ANSI 8 bright black) | `#87919d` (>= 4.5:1) | `#57606a` (>= 4.5:1) | `#a67c37` (>= 4.5:1) | `#459e5c` (>= 4.5:1) |
| Selection (reverse video) | `bg` on `fg` (>= 7.0:1) | `bg` on `fg` (>= 7.0:1) | `bg` on `fg` (>= 7.0:1) | `bg` on `fg` (>= 7.0:1) |

Every semantic role in both external phosphor profiles passes WCAG AA (>= 4.5:1) while keeping live green, failure red, favorite blue-cyan, and dimmed phosphor muted visually distinct.

### Example external Windows Terminal amber-phosphor scheme

Users who want an authored amber-phosphor desk today can add this optional profile to their terminal emulator (for example, Windows Terminal `settings.json` under `schemes`) without modifying Sigy:

```json
{
  "name": "Sigy Amber Phosphor",
  "background": "#0D0904",
  "foreground": "#FFB642",
  "black": "#0D0904",
  "red": "#FF6B4A",
  "green": "#A3E635",
  "yellow": "#FFCF40",
  "blue": "#5FA8E6",
  "purple": "#D98A4E",
  "cyan": "#FFD97D",
  "white": "#FFE3B3",
  "brightBlack": "#A67C37",
  "brightRed": "#FF8266",
  "brightGreen": "#B8F25A",
  "brightYellow": "#FFE07A",
  "brightBlue": "#7CC4FF",
  "brightPurple": "#F0A870",
  "brightCyan": "#FFF0B8",
  "brightWhite": "#FFF7E6"
}
```

## Maintenance cost and decision

| Option | Character and clarity | Maintenance and compatibility cost | Recommendation |
| --- | --- | --- | --- |
| **A. Retain terminal-owned ANSI contract + external phosphor profile example** | Real geography, geometric night, crisp alignment, and truthful status carry the instrument identity; phosphor fans get full-strength P3/P1 styling through their terminal profile. | Zero new CLI/env flags, zero 24-bit RGB assumptions, zero drift with `NO_COLOR`, light/dark switching, or high contrast. | **Selected.** |
| **B. Narrow zero-row-cost composition polish** | Word-boundary wrapping in station detail and non-truncated `(approximate)` Globe headers (implemented for #59) directly improve legibility without adding decorative chrome. | Low; stays inside existing layout tests and visual QA matrix. | **Permitted incrementally** when it costs zero rows at 80x24 and preserves linear/monochrome parity. |
| **C. App-owned `--theme` / RGB phosphor palette** | Strong branded color even on default terminals, but overrides user light/dark/high-contrast choices and creates terminal-background mismatches when the app paints RGB backgrounds. | High: new flag/env contract, palette maintenance across every widget and CLI command, extra visual QA matrix multiplier, and risk of breaking 16-color/SSH/tmux environments. | **Rejected for now.** Revisit only if real user feedback after first release shows terminal profiles are insufficient. |

## Conclusion

Retain the terminal-owned ANSI role contract in [interface-language.md](../docs/design/interface-language.md). Do not add a `--theme` flag or app-owned RGB palette. Let real geography, crisp alignment, word-wrapped detail panes, and truthful status readouts carry Sigy's world-listening desk identity, and offer the external phosphor terminal scheme above for users who want a CRT/BBS aesthetic.
