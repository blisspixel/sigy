# Decision 0149: News NMT translation, cross-source findings, Globe news toggle, Music Intelligence, and Receive-Only Signals

Date: 2026-12-23
Status: Accepted (implemented in Wave 18B)
Amends: [Decision 0148](0148-news-sources-and-claim-corroboration.md) catalog schema v64 and IPC v68
Builds on: [Decision 0041](0041-local-translation-worker.md), [Decision 0044](0044-terminal-globe.md), [Decision 0057](0057-stored-findings.md), [Decision 0131](0131-target-aware-translation-migration.md), [Decision 0144](0144-publication-log-and-design-pass.md)

## Context

Completing Stage 9 (#13 Phase 1) alongside Stage 8 (Music Intelligence) and Stage 10 (Receive-Only Signal Integration) requires three cross-cutting contracts without weakening existing containment, accounting, MCP schema stability, or RF safety boundaries:

1. **News items must reuse contained translation profiles and cross-source findings.** Storing translations and monitor findings against news articles must never widen transcript `TranslationJob` invariants or mutate existing `monitor_findings` schemas or open the closed ten-variant `PublicationKind` enum, while still preserving immutable originals, machine-translation status, literal match grounding, and stale-revision flags.
2. **TUI Globe news visibility must leave default radio rendering unchanged.** Adding an explicit overlay toggle (`N` in the Globe workspace) must only read source-declared coordinates when enabled and keep all existing default Globe renders untouched.
3. **Stage 8 and Stage 10 foundations must stay strictly non-transmitting and denominator-honest.** Music airplay share calculations must use `total_sampled_seconds` (including `unknown_airtime_seconds`) as the denominator across non-English Unicode scripts and deduplicated repeats, while signal workflows must refuse any transmit mode in both domain parsing and SQLite `CHECK` constraints, separate RF occupancy from decoded identity, hold transforms on incomplete IQ metadata, preserve uncalibrated axis units, and model ON/OFF RFI checks (BLC1 counterexamples).

## Decision

1. **Schema v65 (`065-news-translation-findings-music-signals.sql`, `storage::{news_items::extensions, music, signals}`).**
   - Advances `SCHEMA_VERSION` to `65` adding append-only/retained `STRICT` tables: `news_item_translations` (FK to `news_item_revisions` and `translation_profiles`), `monitor_news_findings` (FK to `monitors`, `news_item_revisions`, and optional composite FK to `news_item_translations` computing live `stale_item` and `stale_translation` flags), `music_observations`, and `signal_artifacts` (`receive_only INTEGER NOT NULL DEFAULT 1 CHECK(receive_only = 1)`).
   - Records cross-source news findings and translations into `publication_log` reusing closed `PublicationKind::Finding` and `PublicationKind::TranslationRevision` variants (`parent_id = news:<source>:<item>`).

2. **Contained news translation worker and IPC v69 (`recognizer::translate`, `control`, `sigy-client`).**
   - Adds `NewsTranslationTask` and `run_news_item` reusing `LocalProcessExecutor`, bounded `InlineText` cues (`<= 4096` UTF-8 bytes per section), `TranslationProfile` identity/target validation (`declares_target`), and `envelope.accept(...)` containment verification.
   - Advances `PROTOCOL_VERSION` to `69`, extending `NewsOperation` (`TranslateItem`, `ListTranslations`, `PublishFinding`, `ShowFinding`, `ListFindings`), adding `MusicOperation` and `SignalOperation`, boxing `Snapshot::{music, signal}`, wiring async `news_translation_worker` / `Message::NewsTranslationFinished` in `Actor`, extending `sigy-client` and read-only explorer fences, adding `sigy music` / `sigy signal` / `sigy news {translate, translations, find, findings}`, keeping monitor findings off MCP per [Decision 0021](0021-agent-plugin.md) and [Decision 0057](0057-stored-findings.md), and keeping new MCP tools (`news_translations`, `music_summary`, `signal_list`) strictly read-only (`HINT_QUERY`).

3. **TUI Globe news toggle, Music Intelligence (`sigy-service::music`), and Receive-Only Signals (`sigy-service::signals`).**
   - Adds `N` in `Workspace::Globe` (`Effect::NewsLayerLoad`, `NewsGlobeMarker` overlay with explicit `+M/T news (source-declared)` header and unchanged OFF baseline renders).
   - Adds pure-Rust `music` (Unicode-preserving track normalization, 180s per-source cooldown deduplication, integer basis-point shares against `total_sampled_seconds`) and `signals` (`ReceiveMode::ReceiveOnly`, 5 receive-only band plans, incomplete IQ metadata flag, integer-scaled ASCII waterfall without fabricated `dBm`, `LoRaWAN` MAC header inspection separating RF occupancy from decoded identity, and BLC1 ON/OFF cadence RFI verdicts).

## Consequences

- Zero new Cargo dependencies (`Cargo.lock` and all five standalone experiment lockfiles stay unchanged) and external spend stays USD 0.
- All 16 Phase 1 criteria of `#13` are now implemented across Waves 18A and 18B; Phase 2/3 enhancements, Stage 11 (Morse/Enigma workbench), Stage 12 (modern PQC/AEAD workbench), and Wave 12 language qualification remain next.
