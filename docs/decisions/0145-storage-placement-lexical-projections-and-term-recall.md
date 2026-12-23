# Decision 0145: Media storage placement, rebuildable lexical projections, and named-term recall

Date: 2026-12-22
Status: Accepted (implemented in Wave 16B)
Amends: [Decision 0005](0005-recording-and-retention.md) media path resolution and quota checks, [Decision 0144](0144-publication-log-and-design-pass.md) IPC v64 protocol version
Builds on: [Decision 0045](0045-library-backup-and-restore.md), [Decision 0126](0126-maintained-sqlite-and-query-scopes.md), [storage and memory](../design/storage-and-memory.md), [topic monitoring](../design/topic-monitoring.md)

## Context

Three foundational scaling and evaluation gaps blocked single-host multi-volume storage and archive retrieval work under Wave 16 (`ST-01`..`ST-04`, `AR-01`..`AR-02`) and `#87`:

1. **Fixed single-directory media layout and silent disappearance risk (`ST-01`..`ST-04`).** All retained audio objects previously resolved exclusively under `<library>/media/`, with no catalog placement inventory in `sigy doctor`, no ownership verification on external volumes or network mounts, no crash-safe offline move journal, and no fail-closed mount-loss guard preventing pruning or backup from mistaking a missing mount for deleted media.
2. **Unbounded canonical archive scans across growing libraries (`AR-01`..`AR-02`).** `Store::archive_search` previously scanned canonical transcript tables directly without scoping SQLite's cooperative `QueryWork` progress hook or using an accelerator index across multilingual scripts and English translations.
3. **Unmeasured named-term recall and documentation drift (`#87`).** `research/experiments/language-scorer` scored CER, WER, LID, chrF++, and judge controls, but lacked a literal named-term recall and precision metric porting `monitor::term_matches`, while `docs/design/topic-monitoring.md` inaccurately described Unicode NFC and whitespace folding not performed by `term_matches`.

## Decision

1. **Catalog schema v61 owned media placement (`061-media-stores-and-projections.sql`, `storage::media_store`).**
   - Adds `STRICT` tables `media_stores` (seeded with immutable `'default'` `local_default`), `media_object_locations`, and `media_move_receipts`, advancing catalog `SCHEMA_VERSION` to `61`.
   - External stores (`local_volume` and `nas_profile`) require an existing non-symlink/non-reparse root directory holding a matching `.sigy-media-store` JSON identity marker (`sigy-media-store-v1`); `resolve_media_path` and store checks fail closed with `Error::MissingMediaStore` and never auto-create missing external directories.
   - All live consumer paths (`recordings`, `recordings::retained::stream_retained_resolved`, `processing::verify_resolved`, `recognizer::recognition_stage`, `backup::backup`, `backup::verify_library_media`, `report_bundle`) resolve through `media_store::resolve_media_path`.
   - Offline relocation (`media_store::move_media_object`) holds the exclusive library lock, refuses active captures, running analysis jobs, and open `retained_readers`, charges temporary duplicate-byte headroom inside DVR quota, verifies SHA-256 before committing location ownership, and reconciles interrupted `staged`/`verified`/`committed` receipts (`reconcile_interrupted_moves`). `recordings::delete` verifies mount health before mutating recording state so unmounted NAS/external stores fail closed without false pruning, and `backup::restore` consolidates objects onto `'default'` and clears prior store locations.
   - `doctor` adds read-only `storage_placement` (`Ok` with unmeasured-locality label, `Attention` for empty unhealthy mounts or pending moves, `Blocked` when an active store holding data loses its mount or marker). Catalog, WAL, SHM, and library lock remain strictly local.

2. **Cooperative `QueryWork` archive search and versioned lexical projections (`AR-01`..`AR-02`, `storage::lexical_projection`).**
   - `QueryWork` adds `Limits::ARCHIVE_SEARCH` (4,000,000 VM ops, 10 ms lock wait, request-bounded wall time) around `Store::archive_search`, preserving forward progress when a page already advanced while returning `query-work-exhausted` and clearing the progress hook on exhaustion before progress.
   - Schema v61 adds `lexical_projection_meta` (seeded `generation = 1`, tokenizer `unicode-trigram-lower-v1`), `lexical_projection_docs`, and `lexical_projection_trigrams` (`idx_lexical_trigrams_lookup`), indexing unique lowercase Unicode scalar 3-grams of both `transcript_cues.script` and `translation_cues.english` incrementally via `publication_log` watermarks (`transcript_revision`, `transcript_correction`, colon-prefixed `translation_revision`) and rotating generation cleanly on `log_epoch` change, watermark truncation gaps, or backup restore.
   - `archive::search` narrows candidates via `candidate_docs_for_query` only when backfill is complete, `log_epoch` matches, `watermark_seq >= latest_log_seq`, and the query yields 3+ Unicode scalar characters; otherwise (and for `< 3`-char queries) it falls back transparently to canonical table scan while running identical `monitor::term_matches` verification on every candidate cue.

3. **IPC v65, `sigy library` subcommands, and `sigy-client` helpers.**
   - Local IPC advances to `PROTOCOL_VERSION = 65` adding `StorageOperation` (`Placement`, `RegisterStore`, `SetStoreState`, `ProjectionStatus`, `ProjectionSync`), `Operation::Storage`, and optional `skip_serializing_if = "Option::is_none"` `Snapshot::{placement, projection}` (preserving all existing read-only MCP output schemas).
   - CLI adds `sigy library storage-status`, `storage-add`, offline `move-media` and `reconcile-moves`, `projection-status`, and `projection-sync`. `sigy-client` exposes read-only `placement_inventory()` and `projection_status()`.

4. **Literal named-term recall metric in `research/experiments/language-scorer` and matcher spec fix (#87).**
   - Adds `term_recall` (`term-recall` and `term-compare` subcommands on `scorer-probe`) porting `monitor::term_matches` (`text.to_lowercase().contains(&term.to_lowercase())`) verbatim across bounded pinned `TermSet` inputs (`MAX_TERMS = 512`), reporting per-term, per-language, and total macro/micro recall, precision, Wilson 95% intervals, and paired McNemar discordant counts with seeded bootstrap recall-delta CIs, hashed into `source_bundle_digest()`.
   - Updates `docs/design/topic-monitoring.md` so the comparator specification accurately documents exact `term_matches` behavior (no unimplemented NFC or whitespace folding).

## Consequences

- Relocating retained media across local volumes and mounted NAS profiles stays crash-safe, quota-balanced, offline-verified by SHA-256, and fail-closed on mount loss across capture, playback, ASR, verification, deletion, and backup.
- Archive search transparently accelerates 3+ character queries across caught-up multilingual projections while keeping `< 3`-char queries and lagging watermarks exact against canonical tables.
- Physical storage medium endurance, NAS transport/locking behavior across real SMB/NFS servers, single-host deployment profiles (`ST-05`), topic timelines/frozen context/OKF export (`KM-01`..`KM-04`), and real-audio `sherpa-onnx` boosting evaluation (#87) remain separate open items.
