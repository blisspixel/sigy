# Decision 0140: Native desktop workstation shell (`crates/sigy-desktop`)

Date: 2026-12-15
Status: Accepted and implemented (Wave 14)
Relates to: [Decision 0138](0138-native-desktop-gui-stack.md), [Decision 0139](0139-sigy-client-ipc-v63-and-pcm-metering.md), [Roadmap](../../ROADMAP.md)

## Context

Wave 14 delivers the first true native macOS, Linux, and Windows desktop workstation (`sigy-desktop`) over the shared `sigy-client` IPC v63 SDK so users can run the CLI, the terminal explorer (`sigy tui`), and the native desktop application concurrently against one persistent `sigy-service` on the same machine.

## Decision

1. **Zero catalog handles in `sigy-desktop`:**
   - `DesktopBridge` connects strictly through `SigyClient::for_role(data_dir, ClientRole::Desktop)` over local IPC v63. It never opens `Library` or `catalog.sqlite3` directly, preserving single-owner SQLite WAL authority in `sigy-service`.
   - On exit (`eframe::App::on_exit`), `DesktopBridge::shutdown` calls `client.disconnect()` with a bounded two-second timeout, detaching only playback sessions owned by this desktop client ID while leaving CLI, TUI, and service captures unaffected.
2. **Native System, Light, Dark, and High-Contrast appearance (`theme`):**
   - Defaults to `ThemeMode::System` (`egui::ThemePreference::System`) and supports one-click or keyboard (`T`) switching across `System`, `Light`, `Dark`, `HC Light`, and `HC Dark`.
   - Unit tests enforce exact WCAG 2.1 contrast ratios (>= 10:1 primary text and >= 4.5:1 muted/semantic accents on Light and Dark; >= 20:1 primary text and >= 7.0:1 muted/semantic accents on High-Contrast Light and Dark).
3. **World Listening Desk (`globe`, `state`, `ui`):**
   - Renders an interactive drag-to-rotate orthographic globe and toggleable flat equirectangular day/night map using the shared Natural Earth 1:110m coastlines (`crates/sigy/assets/ne_110m_coastline.txt`) and `sigy_core::geo` orthographic/solar math.
   - Integrates offline 257-territory CLDR country lookup (`sigy_service::discovery::countries::page`), offline 2,639-place GeoNames radius lookup (`sigy_service::discovery::places::page`), combined station filters, click-to-select pin hit-testing, and explicit `(approximate)` coordinate labeling without contacting any remote station on click or filter change.
4. **Interactive Multi-Segment Radio DVR Workstation (`timeline`, `state`, `ui`):**
   - Projects sealed intervals, protected holds, explicit disconnect/pause gaps, and unreadable open tails proportionally on `egui::Painter` with playhead and range overlays.
   - Click-to-seek accepts only sealed/held audio and fails closed on gaps and open tails.
   - Displays Operation 37 metered PCM activity bars driven directly by `MeterFrame`, showing `IDLE / SILENT` with zero fabricated motion when inactive or disconnected and resetting automatically on `ServiceStopping` or `Disconnected`.
5. **Live multi-client push updates (`bridge`):**
   - A dedicated background `EventStream` task long-polls IPC v63 `Operation::Events`, immediately waking the native window via `egui::Context::request_repaint()` on capture, segment-seal, playback, directory, or source changes, and automatically reloading a clean snapshot on `ResyncRequired`.

## Consequences

- Wave 14 delivers the native shell, World Listening Desk, Radio DVR workstation, and System/Doctor panel with live CLI + TUI + Desktop coexistence tests and headless CI rendering across Windows, Ubuntu 26.04, and macOS.
- Wave 15 builds directly onto `DesktopModel` and `ui` to add full workspace parity (multilingual original/target reader, cue diffs, Watch topics, Findings, Briefings, Claims, Task Planner, offline report bundles, and OS menu bar / tray / service lifecycle integration).
