# Recognition language evidence settlement

Date: 2026-12-08. Status: implemented and tested. Catalog schema advances to v55 (`055-recognition-evidence-failures.sql`). Local IPC stays v59. Resolves [Issue 69](https://github.com/blisspixel/sigy/issues/69). This slice does not qualify recognition or language-detection accuracy and does not exit any roadmap stage.

## Context

Previously, `note_recognition_evidence` in `crates/sigy-service/src/control/actor/analysis/settlement.rs` published the recognizer's block language evidence after recognition publication committed and discarded any error (`let _ = ...publish_language_evidence(...)`). Unlike job settlement (`SETTLEMENT_ATTEMPTS = 3`, `SETTLEMENT_DEADLINE = 15s`), this write received no retry on transient `SQLITE_BUSY` or `SQLITE_LOCKED` errors and left no visible failure state. Downstream translation (`storage/translations.rs`) reads that evidence to apply `source-english` and `unsupported-language` rules ([Decision 0041](0041-local-translation-worker.md)); silently dropping it caused English or unsupported transcripts to be sent through translation without warning.

## Decision

1. **Bounded retry on transient catalog contention.** `ParkedRecognition` tracks a second settlement phase (`RecognitionPhase::Evidence`) once a `succeeded` recognition job with non-empty recognizer block languages commits. Transient `SQLITE_BUSY` and `SQLITE_LOCKED` errors retry under the same bounded settlement limits (`SETTLEMENT_ATTEMPTS = 3`, `SETTLEMENT_DEADLINE = 15s`) via `drive_settlement()` and shutdown. Uncertain I/O rechecks whether evidence already committed before holding until deadline. Storage also provides `Store::publish_language_evidence_retrying` for bounded storage-level busy/locked retries.
2. **Visible durable recording on permanent failure or retry exhaustion.** When the evidence write fails with a non-retryable error or exhausts bounded retries, the error is never discarded:
   - The actor attempts to publish a `failed` `LanguageEvidence` row (`outcome = "failed"`, `reason = Some(...)`, `spans = []`) so the transcript's evidence view (`analysis languages list`) exposes the failed write and reason.
   - The actor also records an immutable row in `recognition_evidence_failures` (catalog schema v55, audited on `Store::open`, preserved across backup/restore), which remains durable even when `language_evidence` has reached its 256-track or 64 MiB capacity cap or has a replay conflict.
   - If both durable fallback writes fail (for example, a persistently unwritable database), the actor retains a bounded in-memory failure entry (cap 256) and surfaces it in `Operation::Doctor`.
3. **Doctor visibility.** `sigy doctor` checks `Store::missing_recognition_evidence()` (and any in-memory unrecorded failures on the actor). When zero succeeded recognition transcripts have missing/failed recognizer evidence, the `recognition` check output stays unchanged (`ok`). When one or more exist, the `recognition` check becomes `attention` and names the count, latest job ID, and reason, noting that translation without a recognizer label is attempted without language routing.

## Evidence

- Storage fixtures (`crates/sigy-service/src/storage/languages/tests.rs`): a real second SQLite connection holding `BEGIN IMMEDIATE` forces genuine `SQLITE_BUSY` on attempt 1 via `busy_handler`, then releases before attempt 2, proving `publish_language_evidence_retrying` stores the evidence; a persistent write lock proves retry exhaustion returns `SQLITE_BUSY` without discarding it.
- Actor settlement fixtures (`crates/sigy-service/src/control/actor/analysis/tests/settlement_tests.rs`): verify transient `SQLITE_BUSY` retries in `RecognitionPhase::Evidence` and stores evidence cleanly; permanent `Constraint` failure and 3-attempt `Busy` exhaustion record failed evidence and `recognition_evidence_failures` and surface `DoctorState::Attention` (surviving catalog reopen and audit); unwritable fallback retains the failure on the actor and surfaces it in `Operation::Doctor`.

## Limitations

- Process crash between recognition publication commit and recognizer language evidence commit still leaves the transcript committed without recognizer evidence until a later evidence pass or retranscription runs.
- Translation cue rows keep their existing schema v29/v54 shape (`translated` rows carry no separate `unlabeled` marker); target-aware translation identity and cue metadata follow in Wave 7 (S-05).
- Recognizer block labels remain unevaluated evidence; measured language detection remains open.
