# Decision 0131: Target-aware translation migration (S-05)

Date: 2026-12-08
Status: Accepted (Wave 7; S-05)

## Context

Prior to catalog schema v57 and IPC v60, local translation was structurally constrained to English (`en`):

1. `translation_profiles` allowed only `template = 'hy-mt2-plain-v1'` and carried no declared target list.
2. `translation_jobs` and `task_processing` carried no target column, and `translations` enforced `CHECK(target = 'en')`.
3. `latest_translation_revision`, `archive_search`, `monitor_coverage`, `monitor_matches`, `findings`, `briefings`, and `claims` selected or compared revisions by `(transcript_id, transcript_revision, revision)` alone. Introducing any second target language revision on the same transcript revision would either hijack default English reads or mark existing English findings, briefings, claims, and search hits falsely stale.

Per [reliability-and-scale.md](../development/reliability-and-scale.md#translation-for-people-and-agents), translation target identity must be a service-validated, immutable processing parameter independent of interface locale, source metadata, user hints, and language evidence spans, while preserving all historical English IDs, digests, revision ordinals, task grants, and monitor policies bit-for-bit.

## Decision

1. **Canonical bounded BCP 47 target identity (`crates/sigy-service/src/translation.rs`).**
   - `DEFAULT_TARGET = "en"` remains the default across storage, monitors, tasks, IPC, CLI, and MCP.
   - `canonical_target` rejects control characters, validates ASCII `[A-Za-z0-9-]` within 2 to 35 bytes, and normalizes tag case via `languages::normalize_tag` (`oxilangtag`) without claiming registry alias rewrites (preserving regional and script distinctions such as `fr-CA`, `zh-Hant`, `tlh-Latn`, `nv`, and `iw`, and refusing `und`, `mul`, `zxx`).
   - `canonical_targets` produces a sorted, unique, comma-separated list of 1 to 32 canonical target tags within 512 bytes.
2. **Profile templates and backward-compatible digest preservation.**
   - `TranslationProfile` gains `targets` (defaulting to `"en"` on deserialization).
   - `hy-mt2-plain-v1` enforces `targets == "en"` at Rust validation, `TaskSpec` validation, executor dispatch, and SQLite `CHECK(template != 'hy-mt2-plain-v1' OR targets = 'en')`, and preserves the exact `"sigy-translation-profile-v1"` digest bit-for-bit.
   - `hy-mt2-directed-v1` accepts any valid canonical `targets` list, computes a `"sigy-translation-profile-v2"` digest including `targets`, renders a deterministic target-bound prompt, skips only when detected source language matches the requested target (preserving `"source-english"` for `en -> en` and emitting `"source-matches-target"` otherwise), and fails closed if a requested target is absent from `declared_targets`.
3. **Catalog schema v57 migration and audit (`crates/sigy-service/src/storage/057-translation-targets.sql`, `storage/translations.rs`).**
   - Rebuilds `translation_profiles` (adding `targets DEFAULT 'en'`, widening `template`, enforcing plain-template English check), `translation_jobs` (adding `target DEFAULT 'en'`), `translations` (widening `target` check while keeping PK `(transcript_id, transcript_revision, revision)`), and `task_processing` (adding `translation_target DEFAULT 'en'`) inside one atomic transaction with deferred foreign keys and post-migration `pragma_foreign_key_check`.
   - Adds `translation_by_target` index on `translations(transcript_id, transcript_revision, target, revision)`.
   - Tightens `translation_job_request_immutable` to guard `target`, `translation_publish` to require `j.target = NEW.target`, and `task_processing_translation_binding` to require `j.target = p.translation_target`.
   - Adds `Store::audit_translations` to `Store::open` verifying every stored profile, job, and translation target binding.
   - Retains the `translation_cues.english` SQL column and JSON wire field name so historical cues, triggers, and existing read contracts stay intact while headers, pages, search hits, matches, findings, briefings, claims, and task snapshots carry explicit target identity.
4. **Target-scoped queries and zero cross-target false staleness.**
   - `latest_translation_revision` selects the newest `"en"` revision; `latest_translation_revision_for` selects the newest revision for any canonical target.
   - `archive_search` supports optional `target` filtering, exposes `translation_target` on hits, scans coexisting current targets without marking earlier targets stale, and scopes `stale_translation` strictly within each target.
   - `findings`, `briefings`, and `claims` join the cited `translations` row, expose `translation_target`, and scope `stale_translation` / `ClaimBasisReason::Superseded` strictly to newer revisions of the same target.
   - `MonitorSpec` and `TaskProcessingSpec` gain optional `translation_target` (`skip_serializing_if = "Option::is_none"` so omitted `en` specs preserve historical `spec_sha256` and `grant_sha256` bit-for-bit). `pipeline::translation_job_id_for_target` preserves `"sigy-monitor-mt-v1"` for `"en"` and uses `"sigy-monitor-mt-v2"` with `target` for non-English targets so same-target jobs share and cross-target jobs never collide.
   - `monitor_coverage`, `monitor_matches`, `task_evidence`, and `task_evidence_snapshots` bind to the configured/observed target and evaluate literal term matching via `searches_translation(term_language, target)`.
5. **Local IPC v60, CLI, MCP, and output schemas.**
   - Bumps `PROTOCOL_VERSION` to 60 with optional `target` on `AnalysisOperation::{Translate, Translation}`.
   - Adds CLI flags `--targets` (`analysis translation-profile add`), `--target` (`analysis translate`, `analysis translation`, `analysis search`), and `--translation-target` (`monitor create/revise`, `task process`), plus matching MCP slots on `analysis_translate`, `analysis_translation`, and `analysis_search` and updated schemas in `docs/schemas/{analysis_translation,analysis_search,monitor_matches}.schema.json`.

## Consequences and limits

- Schema correctness and language quality remain separate gates: declaring a target such as `fr-CA`, `nv`, or `tlh-Latn` in a profile does not qualify any local or hosted model on that direction.
- Canadian French, Navajo, and Klingon remain unqualified content-processing directions pending measured evaluation against lawful reference corpora.
- All Wave 7 acceptance fixtures run at USD 0 spend (`storage::recognition::tests::translation::targets`, `execution::tests::directed_translation_specs_enforce_target_declarations_and_plain_rejects_non_english`, `analysis_output_tests`, and `mcp_output_schemas`) in both Windows `cargo verify` and Unix CI.
