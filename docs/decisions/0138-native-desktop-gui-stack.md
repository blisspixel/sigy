# Decision 0138: Native desktop GUI stack (Decision D-45)

Date: 2026-12-15
Status: Accepted (Wave 13; desktop shell implemented in Waves 14-15)
Relates to: [Delivery and decisions](../planning/05-delivery-and-decisions.md#3-decision-register) (D-45), [Intent](../../INTENT.md), [Roadmap](../../ROADMAP.md), [Decision 0001](0001-rust-foundation.md), [Decision 0139](0139-sigy-client-ipc-v63-and-pcm-metering.md)

## Context

Sigy requires true native desktop applications on macOS, Linux, and Windows that share one live `sigy-service` concurrently alongside the `sigy` CLI and `sigy tui` terminal explorer on the same machine, while scaling cleanly from low-power ARM64 single-board hosts to multi-node remote deployments.

Confirmed constraints:

1. **No web wrappers:** Electron, Tauri, WebView2, WKWebView, WebKitGTK, Chromium Embedded Framework, and any HTML/CSS/JavaScript runtime are excluded.
2. **Native Light, Dark, System, and High-Contrast modes:** While the terminal README hero stays dark-only, the native desktop application must honor the operating system light/dark preference and expose explicit System, Light, Dark, and High-Contrast themes.
3. **Multilingual typography:** Originals and directed translations span Latin, Arabic/Hebrew RTL, Devanagari, CJK, Cyrillic, and Navajo diacritics, requiring proper complex-script text shaping rather than bitmap or ASCII-only rendering.
4. **Custom interactive graphics with software fallback:** The World Listening Desk needs a rotatable 2D/3D globe over the pinned Natural Earth 110m coastlines with day/night terminator, plus a multi-segment Radio DVR timeline and real-time Operation 37 metered PCM activity bars. Rendering must work on discrete/integrated GPUs and also fall back cleanly to CPU rendering on headless, VM, or low-end ARM64 hosts.
5. **Apache-2.0 license and workspace safety rules:** Every dependency must remain compatible with Sigy's Apache-2.0 license and pass `cargo audit --deny warnings`, with `unsafe_code = "forbid"` in all workspace crates.
6. **UI-independent service boundary:** The GUI must hold zero SQLite or `Library` handles and communicate exclusively through `sigy-client` over IPC v63 (and later Wave 17 PQ-hybrid mTLS remote control).

## Options evaluated (crates.io state verified 2026-12-15)

| Option | License | Renderer & Fallback | Multilingual Shaping | Architecture & CI | Verdict |
| --- | --- | --- | --- | --- | --- |
| **`iced` 0.14.0** | MIT | `wgpu` GPU + `tiny-skia` CPU software fallback | `cosmic-text` (`advanced-shaping`, RTL/CJK/Devanagari/diacritics) | Pure Rust Elm architecture (`Model`, `Message`, `update`, `view`, `Subscription`), native `tokio` async, OS light/dark theme detection, `canvas` custom drawing, `iced_tester` headless CI testing | **Selected** |
| `eframe` / `egui` 0.38.1 | MIT OR Apache-2.0 | `wgpu` / glow (GPU-oriented) | Basic shaping; complex RTL/Indic shaping weaker | Immediate mode; good `accesskit` support, less natural fit with Sigy's existing Elm-style sans-IO state machines | Rejected as primary |
| `gpui` 0.3.0 | Apache-2.0 | Metal / Vulkan / DirectX GPU-only | CoreText / DirectWrite / cosmic-text | GPU-only (no software CPU fallback for Pi/VM/headless CI), pre-1.0 rapid API churn | Rejected |
| `slint` 1.19.1 | GPL-3.0-only OR commercial `LicenseRef-Slint` | Skia / FemtoVG / software | Good | Strong licensing conflict with Sigy's Apache-2.0 distribution requirement | Disqualified on license |
| Separate SwiftUI/AppKit + WinUI 3 + GTK4/libadwaita shells | Platform SDKs | Native OS toolkits | Native OS shaping | Highest platform-chrome fidelity, but requires maintaining three separate non-Rust UI codebases (Swift, C++/C#, C/Rust) and three divergent state layers | Deferred as optional future thin shells over `sigy-client` |
| Electron / Tauri / WebView | Mixed | Embedded browser | Browser engine | Explicitly excluded by product intent (no web wrapper overhead or browser attack surface) | Excluded |

## Decision

1. **Select `iced` 0.14.0 (`MIT`, pure Rust) as the primary native desktop toolkit for `crates/sigy-desktop`** (Waves 14 and 15).
   - Enable `wgpu` + `tiny-skia` software fallback so the exact same native binary renders on Metal (macOS), DirectX 12 / Vulkan (Windows), Vulkan / OpenGL (Linux), and CPU-only VMs, Raspberry Pi hosts, and headless CI runners.
   - Enable `advanced-shaping` (`cosmic-text`) for proper RTL, CJK, Devanagari, and diacritic text layout in the multilingual transcript and translation reader.
   - Use `canvas` for the interactive rotatable World Listening Desk globe, day/night terminator, multi-segment Radio DVR timeline, and Operation 37 metered PCM activity bars.
   - Support automatic OS Light/Dark theme detection plus explicit Light, Dark, and High-Contrast palette selection.
   - Follow Sigy's sans-IO Elm architecture (`Model` / `Message` / `update` / `view`), enabling pure unit tests of all desktop interactions alongside `iced_tester` headless verification in Windows, Ubuntu, and macOS CI.
2. **Keep `crates/sigy-client` strictly toolkit-agnostic.**
   - `sigy-client` contains zero `iced` or `ratatui` imports. All transport, IPC v63 cursor event streaming, playback session isolation, workspace summaries, and Operation 37 PCM metering live in `sigy-client` and `sigy-service`.
   - If future OS-specific thin shells (for example SwiftUI on macOS or GTK4 on Linux) are ever warranted, they can sit directly atop `sigy-client` without duplicating business logic or catalog contracts.

## Consequences

- Wave 14 creates `crates/sigy-desktop` as a workspace member depending on `sigy-client` and `iced 0.14`, leaving `sigy` (CLI/TUI) completely free of GUI dependencies so tiny/headless servers compile only `sigy` without GPU/windowing crates.
- Desktop accessibility (keyboard navigation, focus traversal, high-contrast palettes, and screen-reader semantics) must be verified explicitly in Waves 14 and 15 rather than assumed from toolkit selection.
- Any `iced` upgrade or transitive dependency must continue passing `cargo audit --deny warnings` and per-crate >= 80% line coverage.
