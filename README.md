# Sigy

**Practical signals intelligence for everyday people.** Explore internet radio, podcasts, and bounded news outlets, keep recordings, read across languages, record receive-only music airplay and RF signal artifacts, practice offline Morse/Enigma/PQC workbenches, and trace findings back to their sources. The CLI (`sigy`), terminal explorer (`sigy tui`), and true native macOS/Linux/Windows desktop workstation (`sigy-desktop`, zero web or WebView wrappers) all share one persistent background service on the same machine over IPC v71 (`sigy-client`, plus opt-in PQ-hybrid mTLS remote control) so capture keeps running when you close any client.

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

These commands build `main` from source. Set `SIGY_WITH_DESKTOP=1` in that shell to also install the optional `sigy-desktop` workstation. The default install builds `sigy` only. [Installation details](docs/install.md#install-from-github) cover Git, the pinned Rust toolchain, FFmpeg, and platform limits.

![Sigy globe with a connected service, a selected station, and a listen in progress](docs/images/hero-dark.png)

Offline production render at 100 by 32 cells. The service is connected, one synthetic station is selected on the globe, and a listen is in progress. This is not a live station, a coverage survey, or acoustic proof. [Explore the current controls](docs/usage.md#list-explorer).

## What you can do

- **Explore world radio.** Search the cached directory by name, country, language, tag, or place, save favorites, and inspect a globe or map. Fetching and playing are explicit. See [radio directory](docs/usage.md#radio-directory) and [list explorer](docs/usage.md#list-explorer).
- **Keep a useful record.** Capture streams in the background, schedule recordings, and replay a retained interval. Capture stays independent of listening. See [listening](docs/usage.md#listening) and [list explorer](docs/usage.md#list-explorer).
- **Read across languages.** Run experimental local recognition and target-aware translation on retained audio, then search and compare revisions. Non-English quality is not qualified. See [analysis](docs/usage.md#analysis).
- **Follow a topic with evidence.** Bound a monitor, ingest bounded news outlet feeds and depth-1 articles (`sigy news`), translate stored articles (`sigy news translate`), cite cross-source news findings (`sigy news find`), overlay source-declared news outlets on the Globe (`N`), record receive-only music airplay (`sigy music`) and typed RF/LoRa signal artifacts (`sigy signal`), save cited findings, group syndicated claim carriers (`sigy claim`), and run finite tasks that publish coverage-aware results. See [news sources](docs/usage.md#news-sources), [tasks](docs/usage.md#tasks), [provenance report bundles](docs/usage.md#provenance-report-bundles), and [private diagnostics](docs/usage.md#private-diagnostics).
- **Practice offline signal and PQC workbenches.** Encode and decode ITU-R Morse timings with explicit `?` ambiguity markers, trace historical Enigma I/M3/M4 rotors with isolated hidden-answer challenges (`sigy workbench`), and exercise FIPS 203/204/205 post-quantum KEMs, hybrid `X25519 + ML-KEM-768` envelopes, and AEAD nonce uniqueness checks with demonstration keys (`sigy crypto`). See [workbench](docs/usage.md#workbench) and [crypto](docs/usage.md#crypto).
- **Use the native desktop.** Optional `sigy-desktop` is a pure-Rust workstation with seven tabs (`Home` onboarding and recent publications plus six analysis tabs), a theme menu, and the same local service as the CLI and explorer. See [native desktop](docs/usage.md#native-desktop-sigy-desktop).
- **Check the desk from a panel.** `sigy panel` reports service status for a desktop shell. The read-only desk does not play. See [desktop panel](docs/usage.md#desktop-panel).

![Sigy native desktop workstation showing the World Listening Desk globe, offline country and place search, and station inspector](docs/images/desktop-dark.png)

Native `sigy-desktop` workstation capture at 1280 by 820 pixels in Dark mode connected to a live disposable local `sigy-service` over IPC v71, seeded with seven synthetic world stations and a fixed `2026-10-21 16:00 UTC` clock. This is not a live station, a coverage survey, or acoustic proof. See [native desktop](docs/usage.md#native-desktop-sigy-desktop) and [image provenance](docs/development/interface-images.md).

![Sigy's globe view over retained station metadata](docs/images/globe.png)

The globe uses offline geometry and cached station coordinates. This 2026-10-04 render shows directory observations, not a live coverage survey. See [terminal controls](docs/usage.md#list-explorer) and [image provenance](docs/development/interface-images.md).

## Get started

Create your local library and open the explorer:

```text
sigy init --radio
sigy tui
```

Home lists eight tasks. [Quick start](docs/usage.md#quick-start) and [list explorer](docs/usage.md#list-explorer) cover filters, keys, and the first fetch.

Configure your own decoder before listening, then check the local platform:

```text
sigy dvr configure --decoder ABSOLUTE_PATH_TO_FFMPEG
sigy doctor
sigy play STATION_UUID
```

Replace the placeholders with your decoder path and an ID from search. Windows and macOS live output use bounded native helpers. Linux output still uses a local FFmpeg adapter. See [listening](docs/usage.md#listening) and [first use](docs/install.md#first-use).

Your library and local processing stay on your machine by default. Paid processing is unavailable. The [progress record](docs/development/progress.md) keeps known faults and verification gaps visible.

## Where it's going

A full-screen world listening desk with major-city discovery, playback, and a radio DVR across the CLI, terminal explorer, and native desktop. All clients share one service over IPC v71 (`sigy-client` local sockets by default, plus opt-in `X25519MLKEM768` mTLS remote control and fenced remote workers). Later waves cover external PostgreSQL/S3 production drivers, remaining live news/ASR/MT quality gates (`#13` optional GDELT DOC 2.0 / regional feed checks, `#84`-`#87`), and measured language quality. The native desktop, target-aware translation identity, Wave 17 worker/mTLS/memo/conformance foundations, Wave 18A bounded news sources/claim syndication/isolated outlier lens, Wave 18B news NMT translation/cross-source findings/Globe news toggle/Stage 8 music airplay/Stage 10 receive-only RF signals, Wave 18C Stage 11 Morse/Enigma/learning workbench and Stage 12 modern AEAD/PQC demonstrations (`aws-lc-rs` + `slh-dsa`), and Wave 19 offline multi-script news geotagging, unresolved cross-source corroboration, and place-baseline anomaly checks (Schema v67, IPC v71), Wave 20 security and reliability hardening, and Wave 21 dependency currency, desktop contrast fixes, and source-only checkpoint `0.1.0-dev.20261223` are implemented. Non-English quality, OS screen-reader tree export, physical audio and display matrices, physical SDR device qualification, and physical remote-node benchmarks remain open. See the [roadmap](ROADMAP.md#whats-next) and [near-term briefs](docs/development/near-term-implementation.md).

Later work includes [larger libraries and time-aware knowledge](docs/design/storage-and-memory.md), [receive-only SDR and packet sources](docs/design/recording-metadata.md#receive-only-source-qualification), an optional [learning campaign](docs/design/learning-experiences.md), and a [Strange Signals Desk](docs/design/strange-signals.md). Capacity, language quality, and recovery must be measured before support claims.

## Learn more

- [Installation and updates](docs/install.md) and [command reference](docs/usage.md)
- [Reproducible terminal screenshot review](docs/development/visual-qa.md)
- [Current progress and verification evidence](docs/development/progress.md)
- [Product intent](INTENT.md) and [what comes next](ROADMAP.md#whats-next)
- [Near-term build briefs](docs/development/near-term-implementation.md) and [workflow invariants](docs/design/workflow-invariants.md)
- [Architecture, design and research](docs/README.md)

## Use responsibly

Laws about receiving, recording, decoding, storing and sharing signals and broadcasts vary by country and region, and they can differ for internet streams, radio frequencies, encrypted traffic and personal data. You are solely responsible for knowing and following every law, regulation, license condition and terms of service that applies to you, your equipment, your location and your use. Only access sources you are permitted to access, keep hardware receive-only unless you hold the required authorization, and respect privacy and copyright. That a signal can be received does not mean you may record, decode, publish or reuse it. For news sources, follow each outlet's terms, prefer publisher feeds when available, and do not defeat paywalls or access controls. The [usage guide](docs/usage.md#lawful-use) has more detail.

Transcriptions, translations and findings are machine output and can be wrong. Check anything important against the original.

Sigy is provided "as is", without warranty of any kind. The authors and contributors are not liable for any claim, damage or other liability arising from its use or misuse, as set out in the license. Nothing in this project is legal advice.

## License

Copyright 2026 Nick Seal. Sigy is licensed under the [Apache License, Version 2.0](LICENSE), including its warranty disclaimer and limitation of liability. Third-party software and content retain their own licenses and notices. See [contributing](CONTRIBUTING.md) and [security reporting](SECURITY.md).
