# Interface image provenance

Reviewed 2026-12-27. The README leads with the native World Desk and terminal explorer.

## README hero

The README first screen uses [hero-dark.png](../images/hero-dark.png), one 100 by 32 production render on a dark terminal palette. `cargo readme-hero` regenerates and re-verified it on 2026-12-23. The command runs the ignored `readme_hero` test, draws the explorer through Ratatui's `TestBackend`, and rasterizes every cell. It does not open a library, contact a station, start audio, or use the private cell rasterizer.

The frame is synthetic. Service process 1842 is connected. The selected station is North Coast, a favorite, at directory coordinates 2.2 W, 48.2 N. Ribeira and Kyst are two other synthetic markers on the same page. The listen strip says playing and names North Coast. The breadcrumb reads `Home / Globe`. The clock is 2026-10-21 16:00 UTC, so the geometric night layer is fixed. Spin is off and the live marker stays lit. The connection line uses the service role. The frame has no fixture refresh, listen, or recording id.

The image is not a live station, a coverage survey, native terminal pixels, or acoustic proof. Coastlines are the vendored offline geometry. Directory coordinates are not reception coverage. Selecting a station does not start playback; the listen strip is part of this constructed frame.

Each cell is 8 by 16 pixels with a 12 pixel margin. ASCII uses the public-domain `font8x8` basic Latin table, with each row doubled. Braille dots and the live marker are drawn from their code points. Other scripts are not shaped. The TUI uses terminal-owned ANSI roles with no shipped terminal theme; the README presents it on the dark palette below rather than a light-background terminal screenshot.

Dark reset foreground `#d9dfe7`, background `#0c0f12`. ANSI slots 0 through 15: `#0c0f12`, `#c50f1f`, `#13a10e`, `#c19c00`, `#0037da`, `#881798`, `#3a96dd`, `#cccccc`, `#87919d`, `#e74856`, `#16c60c`, `#f9f1a5`, `#3b78ff`, `#b4009e`, `#61d6d6`, `#ffffff`.

## Native desktop workstation

The 2026-12-27 [shaded globe](../images/desktop-atlas.png) and [light flat map](../images/desktop-map.png) use the same seven stations and clock as the schematic. Set `SIGY_DESKTOP_CAPTURE` to `dark`, `land`, `atlas`, `contrast` or `map` before `cargo readme-desktop`. Set `SIGY_DESKTOP_CAPTURE_SCALE` to `100`, `150` or `200` to write comparison frames under `target/atlas-qa/` at that many hundredths of a pixel per point. Leave scale unset for the README images. The override exercises native rendering at different logical sizes on one Windows display. It cannot validate other displays or assistive technology. See [measurements](../../research/53-evidence-review.md).

The 2026-12-26 gallery adds two native captures. Set `SIGY_DESKTOP_CAPTURE=reader` for the [four French cues with English translations](../images/desktop-reader.png) or `SIGY_DESKTOP_CAPTURE=outlets` for the [saved headline wall](../images/desktop-outlets.png). Both are offline display fixtures. The wall uses the same two fictional outlets at one Nairobi coverage point as the news view. The Reader text is illustrative and provides no model quality or playback evidence. Run `cargo readme-desktop` once per mode. Run `cargo readme-hero` separately for the terminal image.

Use `SIGY_DESKTOP_CAPTURE=finding` for the [saved pair](../images/desktop-finding.png) with an invented bilingual passage. Set `SIGY_DESKTOP_CAPTURE=compare` and run `cargo readme-desktop` to reproduce the [comparison](../images/desktop-compare.png). The fixed Nairobi example has two news groups across three fictional articles and two invented recordings. It exercises the real layout without acquiring media or running a recognizer.

The [Nairobi view](../images/desktop-news.png) uses `SIGY_DESKTOP_CAPTURE=news` with a resolved offline city and fictional stories and outlets. No publisher was contacted. The README links to [Dark](../images/desktop-dark.png) and [Light](../images/desktop-light.png) captures of a 1280 by 820 logical point window (1920 by 1230 pixels at 150% scaling) from the native `sigy-desktop` workstation (`eframe` / `egui` 0.38.1). `cargo readme-desktop` regenerates Dark by default. Use `SIGY_DESKTOP_CAPTURE=display` or `SIGY_DESKTOP_CAPTURE=orbit` for the fictional relay simulation with a fixed solar clock. Set `SIGY_DESKTOP_CAPTURE=light` for Light or use `carmine`, `sienna` or `grove` to capture the optional color combinations. A separate [first launch](../images/desktop-home.png) capture uses `SIGY_DESKTOP_CAPTURE=home` with the same harness and an offline model with a placeholder path and no library. The [Radio DVR](../images/desktop-dvr.png) capture uses `SIGY_DESKTOP_CAPTURE=dvr` with synthetic interval metadata, a disconnect and a held segment. It starts no audio. Generate these images by running the explicit `--ignored` binary test (`crates/sigy-desktop/tests/readme_desktop.rs`), which stays a zero-work no-op during normal `cargo test` runs when `--ignored` is omitted.

Unlike the synthetic terminal raster hero, `cargo readme-desktop` launches a real disposable `sigy-service` instance in a temporary directory, populates seven synthetic world stations (`North Coast`, `Ribeira`, `Kyst`, `Radio Tokyo`, `Nile Dispatch`, `Andes FM`, and `Reykjavik Harbor`) through an offline loopback Radio Browser listener on `127.0.0.1`, favorites and selects `North Coast`, connects `DesktopApp` over live local IPC v74 with the selected appearance, pins the World Listening Desk globe clock to `2026-10-21 16:00 UTC` centered near `-2 deg lon, 44 deg lat`, and captures the settled frame via `egui::Context::request_screenshot`.

No external network request or audio playback happens during capture, and all station URLs use `.example.invalid` placeholders. The image is not a live station, a coverage survey, or acoustic proof.

## 2026-10-04 checkpoint

Images captured: 2026-10-04.

These images preserve that dated checkpoint. Current quick playback and confirmed filtered fetch keys are documented in [usage](../usage.md#list-explorer) and [desktop controls](../desktop.md); the images are not evidence that those later controls were exercised on a native terminal.

[globe.png](../images/globe.png) remains in the README below the install section. [tui.png](../images/tui.png) is no longer the first screen. Both are production terminal-cell renders at 100 by 32 cells, rasterized with a fixed dark terminal palette and Cascadia Mono. They show a retained real directory page through the canonical local library loader, current state/key handler, layout and offline geography. The disposable capture uses copies of the production explorer modules, with visibility widened only in its module entry point. The interface images are not native operating-system pixel captures.

The original bounded Radio Browser refresh completed on 2026-09-23 at 04:12:38.345 UTC. It searched `france` with the upstream healthy filter and a limit of 16. All 16 station records remain from that observation; only two contain coordinates. The selected station is Douce France. Its displayed 11-day age and two-of-sixteen geographic coverage preserve the limits of that stale page. Directory health and language fields are provider metadata, not measured playback or detected speech. The geometric night layer uses the capture's 2026-10-04 UTC instant and vendored offline coastlines.

The capture migrated a private quiescent library copy through the current canonical owner to schema 50. No service was started. There was no refresh, station request, click, playback, capture, inference, model download or paid request. Recording and playback are idle. Original images, input records, cell JSON, text and capture logs remain in private ignored artifacts. The images do not qualify worldwide coverage, terminal font shaping, audio devices or a language profile.

For a repeatable review of all implemented workspaces, dialogs, narrow layouts and failure states, use [the offline visual QA gallery](visual-qa.md). Those gallery observations are synthetic and have separate source and frame hashes. They are not the retained real metadata used in `globe.png`, and they are not the README hero.
