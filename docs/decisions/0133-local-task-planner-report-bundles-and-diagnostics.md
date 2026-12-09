# Decision 0133: Finite local task planner, provenance report bundles, and private local diagnostics (Operations 45-47, S-08)

Date: 2026-12-08
Status: Accepted (Wave 9; Operations 45-47, S-08)

## Context

Prior to catalog schema v59 and local IPC v62:

1. **Private local diagnostics (Operation 47):** Service failures and runtime diagnostics had no finite, fault-isolated local ring outside `catalog.sqlite3` and `media/`, no canary-secret-enforced allow-list preventing sensitive payloads from entering diagnostic records, and no redacted local support bundle export.
2. **Revision inspection and portable report bundles (Operation 46):** Users could read individual transcript or translation revisions, but had no read-only cue-level revision diff, no dependent-artifact/staleness inspection across translations, findings, briefings, claims, and retained media, and no redacted self-contained report bundle with an independent offline verifier.
3. **Bounded local task planner (S-08):** Durable monitor-bound tasks supported manual checkpoints, evidence snapshots, and bounded publications (`task execute`/`task publish`), but had no versioned reusable skill or contained local planner runtime able to propose closed typed steps strictly inside immutable `TaskSpec` scope at USD 0 spend.

## Decision

1. **Finite private local diagnostics and redacted support export (Operation 47).**
   - Store diagnostic records in a private `<library>/diagnostics/` directory (`0700` directory and `0600` files on Unix; symlinks and Windows reparse points refused via `library::reject_symlink`/`reject_link`), strictly outside `catalog.sqlite3`, `media/` DVR quota, and `backup::backup`.
   - Cap the ring at two rotated JSONL files (`current.jsonl`, `previous.jsonl`) of `512 KiB` each (`1 MiB` hard ceiling).
   - Enforce a closed allow-list on `DiagnosticEvent` (`DiagnosticComponent`, static ASCII `stage`/`outcome`, closed `classify_error(&Error) -> &'static str`, and ASCII-sanitized `entity_id` <= 128 bytes). Reject URLs, headers, prompts, transcripts, translations, credentials, raw filesystem paths, and raw OS error text before formatting.
   - Keep `DiagnosticSink::record` best-effort and fault-isolated so disk pressure, missing permissions, or tampered diagnostic paths never fail or block capture, retention, or ledger transactions. Surface write faults, dropped counts, and corrupt-tail recovery via `sigy doctor` (`"diagnostics"` check returning `Ok` or `Attention`, never `Blocked`), `sigy diagnostics {status, tail, clear, export}`, and `sigy doctor --export-support PATH` (`sigy-support-bundle-v1`, fresh `0700` directory, manifest-last, zero network egress).
2. **Revision comparison, dependency inspection, and self-contained provenance report bundles (Operation 46).**
   - Add read-only `Store::compare_revisions` (cue-level diffs plus `RevisionMeta` for transcript-vs-transcript or translation-vs-translation comparisons) and `Store::revision_dependencies` (dependent translations, findings, briefings, claims with explicit staleness flags, and retained `ArchiveMedia` status) under bounded `QueryWork` limits (`Limits::TASK_EVIDENCE`), exposed via IPC v62 (`AnalysisOperation::{CompareRevisions, Dependencies}`) and `sigy analysis {compare, dependencies}`.
   - Add manifest-last `sigy-report-bundle-v1` export (`report_bundle::{export_monitor_briefing, export_task_briefing, export_finding}`) into a fresh `0700` directory containing `provenance.json`, optional verified retained segment audio (`media/<object_key>.media` checked against `recording_intervals.sha256` with `128 MiB` cap), and `manifest.json`. Omit full URLs, endpoints, credentials, local filesystem paths, and raw SQLite databases; include redacted `SourceView` origins only.
   - Provide an independent zero-catalog, zero-network verifier (`report_bundle::verify`, CLI `sigy report verify DIR` running before library resolution without `--data-dir`) that enforces symlink/reparse refusal, path containment, exact file inventory, SHA-256 and byte-length equality, internal citation/audio digest cross-checks, and `deny_unknown_fields`.
3. **Finite local task planner and versioned reusable skill (S-08).**
   - Advance catalog schema from v58 to v59 (`059-planner-and-bundles.sql`, chaining idempotent `revert_059_for_tests` at the top of `revert_058_for_tests`) and local IPC from v61 to v62 (`Operation::Diagnostics`, `TaskOperation::{AddPlannerProfile, ListPlannerProfiles, Plan, PlanStatus, CancelPlan}`).
   - Widen `WorkloadClass` with `Planning` (rebuilding `resource_claims` via `storage::widen`) so planner steps share `HostResourcePolicy` non-capture headroom and never preempt captures.
   - Add `STRICT` `planner_profiles`, `task_plans` (`amount_micros = 0` check constraint, `one_running_task_plan` unique index, immutable identity triggers), and append-only `task_plan_steps` (immutable no-update/no-delete triggers, storing typed proposal digests and validation outcomes with zero hidden chain-of-thought).
   - Pin the versioned reusable skill `monitor-observation-plan-v1` (version `1`, deterministic `monitor_observation_skill_sha256()`) and closed `#[serde(deny_unknown_fields)]` `PlannerProposal` (`ObserveCheckpoint`, `FreezeEvidence`, `PublishBriefing`, `Abstain`, `Done`). Frame untrusted task goals and cue excerpts inside `<UNTRUSTED_OBSERVATION_DATA>` with control/bidi stripping, parse strictly, validate deterministically against `PlanContext` before any catalog write, enforce `max_steps`/`max_calls`/`max_no_progress` caps, and execute each step in a contained `processkit` `LocalProcessExecutor` (`TaskKind::Planning`, `--offline -dev none -ngl 0`, blocking runtime/model SHA-256 verification, stdout byte cap).
   - Recover interrupted `task_plans` on service startup (`recover_task_plans`), audit invariants on `Store::open` (`audit_task_plans`), keep Explorer and MCP read-only with respect to planning and diagnostics mutations per [Decision 0021](0021-agent-plugin.md), and expose `sigy task {planner-profile, plan, plan-status, cancel-plan}`.

## Consequences and limits

- Local task planning runs strictly at USD 0 spend inside an existing task's immutable `TaskSpec` scope; it cannot alter budgets, add sources, widen windows, invoke shell commands, or open network sockets.
- As on prior local inference boundaries, Linux `cgroup_v2` and Windows Job Objects enforce CPU, memory, and process limits rather than OS-level network sandboxing; real model quality on general tasks remains unqualified until separately evaluated under measured local LLM profiles.
- Report bundle SHA-256 manifests detect tampering and accidental corruption; they are not cryptographic publisher signatures.
- Automated local and hosted CI verify ring rotation, corrupt-tail recovery, disk-pressure isolation, 7-source canary-secret redaction, revision diffs/dependencies, offline report bundle verification with and without audio, v58->v59 migration/rollback, frozen useful-task and adversarial prompt-injection/abstention planner suites, and live-service contained planner execution through `sigy-test-recognizer` (`planner-*` stand-ins) at USD 0 spend.
