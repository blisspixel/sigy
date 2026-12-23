# Decision 0146: Temporal knowledge memory, frozen task context, OKF v0.2 export, and single-host deployment profiles

Date: 2026-12-22
Status: Accepted (implemented in Wave 16C)
Amends: [Decision 0141](0141-desktop-workspace-parity-and-service-lifecycle.md) OS service unit rendering, [Decision 0145](0145-storage-placement-lexical-projections-and-term-recall.md) IPC v65 protocol version
Builds on: [Decision 0133](0133-local-task-planner-report-bundles-and-diagnostics.md), [Decision 0144](0144-publication-log-and-design-pass.md), [storage and memory](../design/storage-and-memory.md), [OKF research](../../research/37-knowledge-formats-and-temporal-memory.md)

## Context

Completing Wave 16 (`ST-05`, `KM-01`..`KM-04`) required four capabilities over the `publication_log`, `media_store`, and task foundations:

1. **Temporal memory roles, clock separation, and non-inferential topic projections (`KM-01`..`KM-02`).** Derived topic summaries previously had no rebuildable edge/timeline representation distinguishing capture time, catalog commit time, and translation derivation time, no committed `publication_log` sequence cutoff isolating late-arriving records from knowledge-as-of queries, and no automatic invalidation/rebuild across backup restores.
2. **Immutable bounded working-context envelopes for tasks (`KM-03`).** Admitted tasks needed a replayable, size-capped input envelope capturing exact source/transcript/translation revisions, cutoff identity, staleness, missing original audio, and truncation counts without expanding task scope.
3. **Portable redacted Markdown and OKF v0.2 export (`KM-04`).** Operators needed a deterministic, staged, redacted topic/provenance bundle export pinned to OKF v0.2 (`0b87c52c6ef999286c745e19998fdfcd03d5dbee`) paired with an offline zero-catalog validator enforcing byte caps, YAML frontmatter safety, path containment, and script/executable block refusal.
4. **Reproducible single-host deployment profiles (`ST-05`).** `sigy service unit` needed explicit non-measuring deployment profile targets (`desktop_local`, `small_server_arm64`, `dedicated_storage_host`), explicit volume/scratch annotations, and optional `MemoryMax` bounds while leaving operator service managers untouched.

## Decision

1. **Catalog schema v62 (`062-knowledge-memory.sql`, `knowledge`, `storage::knowledge`, `KM-01`..`KM-03`).**
   - Defines explicit domain types for the six logical memory roles (`MemoryRole`), five separated clocks (`TimeSemantics`), committed `KnowledgeCutoff`, non-inferential `TopicEdgeKind` (`MonitorFinding`, `FindingBriefing`, `SupersedesCorrection`, `TranslationDerivation`, `MechanicalRepetition`, `ClaimSighting`), and bounded `ContextEnvelopeLimits`.
   - Advances catalog `SCHEMA_VERSION` to `62` adding `topic_projection_meta`, `topic_projection_edges`, and immutable trigger-guarded `task_context_envelopes` (`task_context_envelope_version_order`, `_no_update`, `_no_delete`), audited on `Store::open` (`audit_knowledge_memory`) via SHA-256 digest verification and reset cleanly via `reset_topic_projection_on_restore` during `backup::restore`.
   - Evaluates `topic_projection` and `sync_topic_projection` under cooperative `QueryWork` (`Limits::TASK_EVIDENCE`), filtering findings, briefings, corrections, translations, and claim sightings/status strictly at `cutoff_seq` regardless of wall-clock or capture timestamps.
   - Freezes immutable `task_context_envelopes` (`freeze_task_context`) with fixed-point `envelope_bytes` and domain-tagged SHA-256 digests (`sigy-frozen-context-v1`), supporting idempotent `(task_id, request_id)` replay, conflict rejection, tail truncation under explicit byte/passage/edge ceilings, and explicit staleness/omission/missing counters.

2. **Deterministic OKF v0.2 export and offline bounded validator (`knowledge_export`, `KM-04`).**
   - `export_knowledge_bundle` publishes into a private sibling staging directory (`manifest.json` written last, mode `0700`/`0600` on Unix) before atomic rename onto a fresh destination, deriving timestamps from the frozen snapshot so repeated exports of identical state are byte-for-byte identical.
   - Redacts private URLs, local tool paths, and raw credentials using `SourceView`, sanitizes untrusted inline text against HTML tags, Markdown link injection, and code fences, and pins YAML frontmatter + companion `provenance.json` to OKF v0.2 commit `0b87c52c6ef999286c745e19998fdfcd03d5dbee`.
   - `verify_knowledge_export` validates offline with zero catalog access: rejects symlinks/reparse points and path traversal, checks exact SHA-256 hashes and byte caps, verifies frontmatter headers and internal links, and refuses executable scripts or YAML tag directives (`!!` / `!<`).

3. **Single-host deployment profiles (`lifecycle`, `service::execute_unit`, `ST-05`).**
   - Adds `HostDeploymentProfile` (`desktop_local`, `small_server_arm64`, `dedicated_storage_host`) and optional validated fields (`host_profile`, `media_store_root`, `scratch_dir`, `memory_max_mib` in `256..=65536`) on `ServiceUnitSpec`, rendered deterministically across Linux `systemd --user` (`MemoryMax`, escaped `Environment=`), macOS `launchd` (`EnvironmentVariables`, advisory note), and Windows Task Scheduler XML while preserving legacy output when omitted.
   - CLI exposes `--host-profile`, `--media-store-root`, `--scratch-dir`, and `--memory-max-mib` on `sigy service unit` with explicit unmeasured-hardware disclaimers.

4. **IPC v66, CLI subcommands, TUI read-only policy, and `sigy-client`.**
   - Advances local IPC to `PROTOCOL_VERSION = 66` adding `KnowledgeOperation` (`TopicProjection`, `SyncProjection`, `FreezeContext`, `ShowContext`), `Operation::Knowledge`, and boxed optional `Snapshot::{topic_projection, context_envelope}` (`#[serde(default, skip_serializing_if = "Option::is_none")]`, preventing Unix `clippy::large_futures` bloat while leaving all `sigy mcp` read-only schemas unchanged).
   - CLI adds `monitor topic`, `monitor sync-topics`, `monitor freeze-context`, `monitor context`, `report export-knowledge`, and offline `report verify-knowledge`; TUI client fence allows read-only `TopicProjection` / `ShowContext` only; `sigy-client` exports knowledge/export types and read-only `topic_projection` / `task_context`.

## Consequences

- Wave 16 engineering deliverables (`ST-01`..`ST-05`, `AR-01`..`AR-02`, `KM-01`..`KM-04`) are complete and verified with zero new Cargo dependencies (`Cargo.lock` and all standalone experiment lockfiles unchanged) and zero paid spend.
- Structural OKF verification establishes byte/hash integrity and sandbox safety of exported files, not semantic truth of recognized/translated speech or source independence; entity/claim semantic extraction (`KM-05`) and optional semantic embeddings (`AR-03`) stay deferred.
- Unmeasured hardware endurance, thermal behavior, and physical ARM64/Workstation sustained workload benchmarks stay explicitly labeled pending real-device qualification runs.
