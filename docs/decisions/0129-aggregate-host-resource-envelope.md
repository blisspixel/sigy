# Decision 0129: Durable aggregate host resource envelope, capture headroom, and mid-capture disk-space enforcement (S-06, S-07)

Date: 2026-12-08
Status: Implemented (catalog schema v56; local IPC remains v59)

## Context

Previously, captures (`MAX_ACTIVE_CAPTURES = 2`), direct listens, retained readers, and analysis pool workers (`PoolCaps { 1, 1, 1 }`) admitted independently without a shared aggregate host resource ledger or reserved capture headroom. In addition, `Actor::apply_segment` checked free disk space at initial recording admission (`spawn_recording`) but did not re-check `recordings::check_free_space` before opening subsequent segments (`SealAction::Open`).

## Decision

1. **Catalog schema v56 (`056-host-resources.sql`).**
   - Adds a `STRICT` singleton `host_resource_policy` table enforcing exact integer bounds on `max_memory_bytes`, `max_cpu_milli`, `max_worker_slots`, `max_device_slots`, and reserved capture headroom (`capture_headroom_memory_bytes`, `capture_headroom_cpu_milli`, `capture_headroom_worker_slots`). Defaults fit one single-host profile: 8 GiB memory (1.5 GiB capture headroom = 2 x 768 MiB), 8,000 mCPU (1,500 mCPU headroom = 2 x 750 mCPU), 8 worker slots (2 capture headroom), and 1 optional exclusive device slot.
   - Adds a `STRICT` `resource_claims` table with immutable-identity, no-delete, terminal-immutability, and state-transition (`active -> recovery_held | released`, `recovery_held -> released`) triggers, plus partial unique indexes enforcing one active/held claim per `(workload_class, owner_id)` and exclusive active/held ownership per optional `device_id`.
   - Backfills existing active/recovery-held captures, listens, retained readers, verification, recognition, and translation rows during v55 -> v56 migration, and audits policy and totals on every `Store::open`.

2. **Reserved capture headroom and fair non-capture deferral.**
   - All six workload classes (`capture`, `listen`, `retained_reader`, `verification`, `recognition`, `translation`) acquire and release claims inside the same immediate SQLite transactions that mutate their durable lifecycle rows.
   - Captures may draw from the full envelope including reserved headroom. Non-capture workloads are bounded by both the total envelope and `max - capture_headroom`, so saturated playback or analysis backlogs cannot starve captures.
   - When the host envelope defers an analysis claim (`verification`, `recognition`, `translation`), the job remains `queued`, `Actor::schedule` stops claiming that kind for the pass without advancing `FairCursor`, and completing any capture, listen, retained reader, or worker immediately re-runs `Actor::schedule`.
   - Unproven restart recovery (retained readers and unproven native stop targets) transitions claims to `recovery_held`, keeping their capacity reserved and surfacing `DoctorState::Attention` on `sigy doctor`'s `host_resources` check until resolved.

3. **Mid-capture free-space hardening and S-07 fault matrix.**
   - `Actor::apply_segment` now calls `recordings::check_free_space(&self.library)?` on `SealAction::Open` before opening each new segment, refusing cleanly on low disk space while preserving previously sealed segments and exact accounting.
   - Automated S-07 fault matrices cover multi-segment sealing, slow retained readers vs pruning, mid-capture disk pressure, backward-clock gaps, abrupt service restart, stale worker rejection, and byte-verified clean-destination restore in both non-FFmpeg (`cargo verify` / Unix CI) and real-FFmpeg (`cargo verify-media` / Linux CI) tiers.

## Limits

`host_resource_policy` enforces configured local integer bounds and reserved headroom; it is not a measured host-capacity or thermal qualification for a specific machine profile. Physical power-loss durability remains Operation 39.
