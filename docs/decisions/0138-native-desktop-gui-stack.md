# Decision 0138: Native desktop GUI stack (Decision D-45)

Date: 2026-12-15 (amended 2026-12-15 after empirical `cargo audit --deny warnings` gate)
Status: Accepted and implemented (Wave 14)
Relates to: [Delivery and decisions](../planning/05-delivery-and-decisions.md#3-decision-register) (D-45), [Intent](../../INTENT.md), [Roadmap](../../ROADMAP.md), [Decision 0001](0001-rust-foundation.md), [Decision 0139](0139-sigy-client-ipc-v63-and-pcm-metering.md), [Decision 0140](0140-native-desktop-workstation-shell.md)

## Context

Sigy requires true native desktop applications on macOS, Linux, and Windows that share one live `sigy-service` concurrently alongside the `sigy` CLI and `sigy tui` terminal explorer on the same machine, while scaling cleanly from low-power ARM64 single-board hosts to multi-node remote deployments.

Confirmed constraints:

1. **No web wrappers:** Electron, Tauri, WebView2, WKWebView, WebKitGTK, Chromium Embedded Framework, and any HTML/CSS/JavaScript runtime are excluded.
2. **Native Light, Dark, System, and High-Contrast modes:** While the terminal README hero stays dark-only, the native desktop application honors the operating system light/dark preference and exposes explicit System, Light, Dark, High-Contrast Light, and High-Contrast Dark palettes verified against WCAG AA/AAA contrast ratios.
3. **Multilingual typography:** Originals and directed translations span Latin, Arabic/Hebrew RTL, Devanagari, CJK, Cyrillic, and Navajo diacritics, requiring modern complex-script shaping and native OS font lookup without requiring Linux C `-dev` fontconfig headers at compile time.
4. **Custom interactive graphics with portable fallback:** The World Listening Desk needs a rotatable orthographic globe and flat day/night map over the pinned Natural Earth 1:110m coastlines, plus a multi-segment Radio DVR timeline and real-time Operation 37 metered PCM activity bars.
5. **Apache-2.0 compatibility and zero-advisory `cargo audit --deny warnings`:** Every workspace dependency must remain compatible with Sigy's Apache-2.0 license, satisfy `unsafe_code = "forbid"` in workspace crates, and pass locked `cargo audit --deny warnings` with zero ignored advisories.
6. **UI-independent service boundary:** The GUI holds zero SQLite or `Library` handles and communicates exclusively through `sigy-client` over IPC v63 (and later Wave 17 PQ-hybrid mTLS remote control).

## Empirical evaluation and audit evidence (2026-12-15)

| Option | License | Renderer & Shaping | `cargo audit --deny warnings` (1,651 advisories) | Verdict |
| --- | --- | --- | --- | --- |
| **`eframe` / `egui` 0.38.1** (`wgpu`, `glow`, `default_fonts`, `system_fonts`, `wayland`, `x11`) | MIT OR Apache-2.0 | `wgpu 30.0.2` (Metal/DX12/Vulkan) + `glow 0.17.0` (OpenGL/Mesa software fallback); `harfrust 0.15.0` + `skrifa 0.49.0` + `egui_system_font_provider` (`fontique` with `fontconfig-dlopen`) | **PASS (0 vulnerabilities, 0 warnings across 567 crates)** | **Selected** |
| `iced` 0.14.0 (`wgpu`, `tiny-skia`, `canvas`, `tokio`, `advanced-shaping`, `linux-theme-detection`) | MIT | `wgpu 27` + `tiny-skia`; `cosmic-text 0.15.0` | **FAIL (6 denied advisories):** `RUSTSEC-2026-0253` (unsound use-after-free in `lru 0.16.4`), `RUSTSEC-2026-0192` (unmaintained `ttf-parser 0.25.1`), `RUSTSEC-2024-0436` (unmaintained `paste 1.0.15`), `RUSTSEC-2026-0370..0372` (unmaintained `zvariant`/`zvariant_derive`/`zbus_names`) | Rejected until upstream clears all RustSec advisories |
| `gpui` 0.3.0 | Apache-2.0 | Metal / Vulkan / DirectX GPU-only | Not adopted: GPU-only (no software fallback for headless/Pi/VM hosts) and pre-1.0 churn | Rejected |
| `slint` 1.19.1 | GPL-3.0-only OR commercial `LicenseRef-Slint` | Skia / FemtoVG / software | Incompatible with Apache-2.0 distribution requirement | Disqualified on license |
| Separate SwiftUI/AppKit + WinUI 3 + GTK4/libadwaita shells | Platform SDKs | Native OS toolkits | Requires three separate non-Rust UI codebases | Deferred as optional future thin shells over `sigy-client` |
| Electron / Tauri / WebView | Mixed | Embedded browser | Explicitly excluded by product intent | Excluded |

## Decision

1. **Select `eframe` / `egui` 0.38.1 (`MIT OR Apache-2.0`, pure Rust, Rust 1.95+) for `crates/sigy-desktop` (Waves 14 and 15).**
   - Initial Wave 13 prose provisionally favored `iced 0.14.0`, subject to the explicit requirement that the selected stack pass `cargo audit --deny warnings`. When Wave 14 ran `cargo audit --deny warnings`, `iced 0.14.0` failed with six advisories including the unsound `lru 0.16.4` UAF (`RUSTSEC-2026-0253`), while `eframe 0.38.1` passed with zero vulnerabilities and zero warnings across all 567 workspace crates. Per repository policy, we never weaken or ignore `cargo audit --deny warnings`; we switched cleanly to `eframe 0.38.1`.
   - Enable `default-features = false` with `["default_fonts", "glow", "system_fonts", "wayland", "wgpu", "x11"]`. `egui_system_font_provider` uses `fontique` with `fontconfig-dlopen`, providing native OS multilingual fonts on macOS (CoreText), Windows (DirectWrite), and Linux (Fontconfig via runtime `dlopen`, zero build-time `libfontconfig1-dev` headers required) alongside `harfrust 0.15.0` shaping.
   - Keep sans-IO state (`DesktopModel`), geometry (`GlobeCamera`, `TimelineScene`), and WCAG AA/AAA theme contrast math completely separate from rendering, and exercise the full real `render_ui` widget tree headlessly in Windows, Ubuntu, and macOS CI via `egui::Context::run_ui`.
2. **Track explicit hold on `eframe`'s `accesskit` feature:**
   - Enabling `eframe`'s `accesskit` feature currently pulls Linux `accesskit_atspi_common` -> `atspi` -> `zbus` -> `zvariant` / `zvariant_derive` / `zbus_names` (`RUSTSEC-2026-0370..0372`, unmaintained as of 2026-10-16). Hold `accesskit` out of `Cargo.toml` until upstream `atspi` / `accesskit_unix` migrates off those unmaintained crates (revisit date: 2027-03-15); in the meantime provide full keyboard navigation, explicit focus-safe shortcuts, and verified WCAG AA/AAA light, dark, and high-contrast palettes.
3. **Keep `crates/sigy-client` strictly toolkit-agnostic.**
   - `sigy-client` contains zero `eframe`, `egui`, or `ratatui` imports. `sigy` (CLI/TUI) stays completely free of GUI dependencies so tiny and headless hosts compile only `sigy` without windowing or GPU crates.

## Consequences

- `crates/sigy-desktop` builds one true native macOS, Linux, and Windows binary (`sigy-desktop`) with zero web wrappers and zero RustSec advisories.
- Headless `egui::Context::run_ui` tests run natively inside `cargo verify` and Unix CI without X11, Wayland, or GPU requirements.
- Native OS screen-reader tree export (`accesskit`) remains explicitly tracked as a Wave 15 / dependency-hold item until upstream `atspi` clears `RUSTSEC-2026-0370..0372`.
