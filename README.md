# Sigy

**Practical signals intelligence for everyday people.** Explore internet radio and podcasts, keep recordings, read across languages, and trace findings back to their sources. The CLI (`sigy`), terminal explorer (`sigy tui`), and true native macOS/Linux/Windows desktop workstation (`sigy-desktop`, zero web or WebView wrappers) all share one persistent background service on the same machine over IPC v63 (`sigy-client`) so capture keeps running when you close any client.

**Development preview.** Language quality and broad platform support are not qualified. See [platform limits](docs/install.md#platform-limits).

## Install

Windows PowerShell:

```powershell
irm https://raw.githubusercontent.com/blisspixel/sigy/main/scripts/install.ps1 -ErrorAction Stop | iex
```

macOS or Linux:

```sh
sh -c 's=$(curl --proto =https --tlsv1.2 -fsS https://raw.githubusercontent.com/blisspixel/sigy/main/scripts/install.sh) && sh -c "$s"'
```

These commands build `main` from source. Set `SIGY_WITH_DESKTOP=1` in that shell to also install the optional `sigy-desktop` workstation. The default install builds `sigy` only. [Installation details](docs/install.md) cover Git, the pinned Rust toolchain, FFmpeg and platform limits.

![Sigy globe with a connected service, a selected station, and a listen in progress](docs/images/hero-dark.png)

Offline production render at 100 by 32 cells. The service is connected, one synthetic station is selected on the globe, and a listen is in progress. This is not a live station, a coverage survey, or acoustic proof. [Explore the current controls](docs/usage.md#list-explorer).

## What you can do

- **Explore world radio.** Search by station name, country name/code, language, tag, or resolved place radius (`radio places`, `radio search --place/--near/--radius-km`, or `G` in the explorer). Use `radio search --tag jazz --fetch` to explicitly fill a short cache page, or `sigy tui --country Canada --tag jazz` and `R` then `y`. Press `C` for an offline country picker, `G` for an offline capital and major-city radius picker (2,639 places across 244 of 257 CLDR territories under CC BY 4.0 GeoNames), or `F` to combine filters, browse stations in name order, save favorites and explore a globe or map. Run bounded local stream checks and propose immutable replacement revisions with `source validate` and `source repair`. Use `sigy play STATION_UUID`, or `P` then `y` in the explorer, to explicitly start a listen. The country reference has 257 entries and names in eight locales; cached station coverage varies.
- **Keep a useful record.** Capture streams in the background, schedule recordings across time zones, and retain selected intervals. Replay an explicit excerpt, a contiguous free-form range (`g` on Recordings with bounded one-segment prefetch), or an exact stored finding through the CLI or explorer. Recording timelines distinguish audio, gaps and expired material.
- **Read across languages.** Run experimental local recognition and target-aware translation (`--targets` / `--target`, preserving historical English results while keeping non-English directions unqualified) on retained audio, search originals and translations, correct a transcript without erasing its history, and inspect cue-level diffs and dependent artifacts with `analysis compare` and `analysis dependencies`.
- **Follow a topic with evidence.** Bound a monitor's sources and resources, inspect literal matches, and save cited findings and briefings. Finite tasks can collect, process, freeze their exact evidence, publish cited findings with coverage-aware partial results, and run a bounded zero-spend local task planner (`task plan`) inside immutable task scope (real LLM planning quality and general unconstrained planning remain unqualified/ahead). Export redacted self-contained provenance report bundles (`report bundle-*`) verified offline with `report verify`, and inspect private finite local diagnostics or redacted support exports (`diagnostics`, `doctor --export-support`). [Explicit interest withdrawal](docs/decisions/0079-task-interest-withdrawal.md) preserves shared processing. Selected operations are available through the [agent plugin](docs/decisions/0021-agent-plugin.md).
- **True native desktop workstation (`sigy-desktop`).** Pure-Rust macOS, Linux, and Windows GUI (`eframe` / `egui` 0.38.1 over `wgpu` and `glow`, `harfrust` multilingual shaping, zero Electron/Tauri/WebView wrappers) connecting strictly over `sigy-client` IPC v63 with zero direct SQLite handles so CLI, `sigy tui`, and `sigy-desktop` coexist simultaneously on one service. Includes native OS System, Light Mode, Dark Mode, High-Contrast Light, and High-Contrast Dark WCAG AA/AAA themes (`T` to switch), an `F1` keyboard help overlay, favorite toggles that reload the current cached station page, copy actions for identifiers and generated service-unit text, an interactive drag-to-rotate globe and flat day/night map, offline country and GeoNames radius search, an interactive multi-segment DVR timeline with Operation 37 live PCM activity meters, a side-by-side multilingual original/target reader with cue-aligned DVR jumps and Operation 46 revision diffs, Watch topics/findings/briefings/manual claims, finite tasks and local planner inspection with offline `sigy-report-bundle-v1` verification, private diagnostics tailing, and read-only OS service lifecycle unit templates (`sigy service unit` for `systemd --user`, `launchd`, and Windows Task Scheduler). OS screen-reader tree export (`accesskit`) stays held pending upstream `atspi` RustSec advisory resolution, and physical audio/display matrices remain separate qualification gates.
- **Desktop status and one-station play.** Inspect ambient service status, directory freshness and active recordings with `sigy panel status`, emit Waybar-compatible JSON with `sigy panel bar`, or open the read-only keyboard desk with `sigy panel desk`. `sigy panel play` still launches one bounded favorite for a desktop shell such as Omarchy. The desk does not play. Outputs truthfully report qualification boundaries.

![Sigy's globe view over retained station metadata](docs/images/globe.png)

The globe uses offline geometry and cached station coordinates. This 2026-10-04 render shows directory observations, not a live coverage survey. Enter inspects a station; `i` inspects its exact registrations and recording metadata. Escape restores your search and selection. In an interactive color terminal, `s` toggles slow turning and `r` reloads, including on the globe. See [terminal controls and listening](docs/usage.md#list-explorer) and [image provenance](docs/development/interface-images.md).

## Get started

For discovery by chance, use `sigy explore --country Canada` or press `e` in the explorer. Each pick comes from all cached coordinate-bearing stations under the active filters. The globe jumps to its approximate directory position; playing still requires the explicit play action. `g` opens the first cached page.

Create your local library, start the background service and load a first station page:

```text
sigy init --radio
sigy tui
```

`sigy tui` opens on Home unless a country, name, language, tag, or health filter is set. Home lists eight tasks. Digit `4` opens Watch topics, digit `5` opens Findings, and digit `8` opens the read-only Jobs screen.

Press `:` to search actions and jump to another screen. Press `?` to filter keys for the current screen. Actions started from either list use the same confirmations as direct shortcuts.

An empty cache shows country selection and an explicitly confirmed directory fetch. For scripts and agents, use `sigy --data-dir LIBRARY mcp` or CLI commands with `--json`. A noninteractive `tui` invocation suggests a cache-only search; add `--fetch` to request network discovery.

For a more useful first page, choose a country and tag: `sigy init --radio --country Canada --tag jazz`. Later, `sigy radio search --country CA --tag jazz --fetch` searches the cache and explicitly requests one matching directory page when needed. `sigy radio refresh --wait` requests a fresh page with an automatic request ID.

Configure your own decoder before listening, then check the local platform:

```text
sigy dvr configure --decoder ABSOLUTE_PATH_TO_FFMPEG
sigy doctor
sigy play STATION_UUID
```

Replace the placeholders with your decoder path and an ID from search. `sigy stop` stops the latest play. The explorer also offers `P`, confirmation with `y`, and `S` to stop; selection and Enter inspection remain passive. Delayed player status and metadata replies leave navigation, resize, stop and quit available. A late metadata reply cannot replace a newer view. In-process explorer key-to-frame timing is measured under delayed IPC and live capture; OS PTY and terminal compositor latency remain separate host-local measurements. Windows live output uses Sigy's bounded native helper; Linux needs a usable local FFmpeg output and delegated execution. Null decoding and a running receipt do not prove audible output.

For retained audio, open Recordings with `3`. On a loaded timeline, use `,` and `.` to select a sealed interval, `I` and `y` to hear it, or `g` to open the free-form range editor across contiguous sealed segments. During a retained listen, `H` pauses or resumes at the reported decoder position, and `[` or `]` seeks ten seconds within the admitted range. Capture continues independently. See [retained playback controls](docs/usage.md#list-explorer).

Windows and macOS use `~/.sigy/library` by default. A new Linux library uses the XDG data directory, and an existing `~/.sigy/library` stays until `sigy init --move-xdg`. Use `sigy init` for setup without a directory fetch, or `sigy init --no-start` to prepare storage without starting a service. See [first use](docs/install.md#first-use) for custom libraries and recording setup, and the [usage guide](docs/usage.md) for full commands.

Your library and local processing stay on your machine by default. Paid processing: unavailable. The [progress record](docs/development/progress.md#tracked-intermittent-test-issues) keeps known faults and verification gaps visible.

## Where it's going

A full-screen, retro-futuristic world listening desk with major-city discovery, integrated playback and an interactive radio DVR across the CLI, terminal explorer (`sigy tui`), and true native macOS, Linux, and Windows desktop workstation (`sigy-desktop`, supporting native System, Light, Dark, and High-Contrast modes with zero web or WebView wrappers). All clients share the same persistent service on one machine over `sigy-client` IPC v63 and follow a staged architecture scaling from tiny single-board hosts up to multi-volume/NAS storage, PQ-hybrid mTLS remote control, remote workers, and multi-node deployments. Original scripts, chosen qualified translations and cited findings connect discovery to understanding. Target-aware translation identity and the native desktop workstation are implemented and CI-tested; non-English language quality, OS screen-reader tree export, physical audio/display matrices, and scaled storage/distributed backends remain open or upcoming per the [roadmap delivery waves](ROADMAP.md#whats-next) and [near-term briefs](docs/development/near-term-implementation.md).

Later work includes [larger libraries and time-aware knowledge](docs/design/storage-and-memory.md), [receive-only SDR and packet sources](docs/design/recording-metadata.md#receive-only-source-qualification), an optional [learning campaign](docs/design/learning-experiences.md) and a rigorous, playful [Strange Signals Desk](docs/design/strange-signals.md). Capacity, language quality and recovery must be measured before support claims.

## Learn more

- [Installation and updates](docs/install.md) and [command reference](docs/usage.md)
- [Reproducible terminal screenshot review](docs/development/visual-qa.md)
- [Current progress and verification evidence](docs/development/progress.md)
- [Product intent](INTENT.md) and [what comes next](ROADMAP.md#whats-next)
- [Near-term build briefs](docs/development/near-term-implementation.md) and [workflow invariants](docs/design/workflow-invariants.md)
- [Architecture, design and research](docs/README.md)

## Use responsibly

Laws about receiving, recording, decoding, storing and sharing signals and broadcasts vary by country and region, and they can differ for internet streams, radio frequencies, encrypted traffic and personal data. You are solely responsible for knowing and following every law, regulation, license condition and terms of service that applies to you, your equipment, your location and your use. Only access sources you are permitted to access, keep hardware receive-only unless you hold the required authorization, and respect privacy and copyright. That a signal can be received does not mean you may record, decode, publish or reuse it. The [usage guide](docs/usage.md#lawful-use) has more detail.

Transcriptions, translations and findings are machine output and can be wrong. Check anything important against the original.

Sigy is provided "as is", without warranty of any kind. The authors and contributors are not liable for any claim, damage or other liability arising from its use or misuse, as set out in the license. Nothing in this project is legal advice.

## License

Copyright 2026 Nick Seal. Sigy is licensed under the [Apache License, Version 2.0](LICENSE), including its warranty disclaimer and limitation of liability. Third-party software and content retain their own licenses and notices. See [contributing](CONTRIBUTING.md) and [security reporting](SECURITY.md).
