# Decision 0147: PQ-hybrid mTLS remote control, fenced worker leases, exact memoization, per-job batch pipes, and backend conformance

Date: 2026-12-23
Status: Accepted (implemented in Wave 17)
Amends: [Decision 0146](0146-knowledge-memory-context-okf-and-host-profiles.md) catalog schema v62 and IPC v66
Builds on: [Decision 0137](0137-cross-platform-containment-sandboxing-and-pq-releases.md), [Decision 0139](0139-sigy-client-ipc-v63-and-pcm-metering.md), [Decision 0141](0141-desktop-workspace-parity-and-service-lifecycle.md), [scaling architecture](../design/scaling-architecture.md)

## Context

Wave 17 scales Sigy's control, execution, and queue contracts across machines and workloads without altering the zero-external-infrastructure local SQLite default or weakening any exact accounting or containment invariant:

1. **Authenticated remote control without exposing local IPC.** Operators running `sigy-service` on a home server or dedicated workstation need CLI and `sigy-client` access over TLS 1.3 with post-quantum hybrid key exchange and strict mutual client authentication while keeping default `sigy service run` strictly local with zero open TCP sockets.
2. **Fenced worker leases and scoped blob capabilities.** Remote, container, and Kubernetes workers must receive content-addressed job identity (`spec_sha256`) and HMAC-SHA256 lease-bound blob read capabilities without ever receiving raw source URLs, API credentials, or SQLite catalog handles, while fencing stale generations and holding paid uncertain liability on expiry or revocation.
3. **Bounded exact translation memoization (#86 support) and per-job pipe translation (#86 Lever 1).** Exact cue-level memoization must isolate `(engine, template, profile_sha256, source_language, target, input_cue_sha256)` keys, evict deterministically by LRU, and tag every reused hit (`reused: true`), while per-job contained batch translation runs a single sandboxed child over private stdin/stdout JSON pipes with zero listening TCP sockets.
4. **Shared backend conformance.** SQLite and multi-writer queue designs (`PostgreSQL` `FOR UPDATE SKIP LOCKED`) need one executable conformance contract verifying atomic non-overlapping claims, idempotent replays, stale-generation rejection, cancellation fencing, and unpaid-only requeue on expiry.

## Decision

1. **Opt-in PQ-hybrid mTLS remote control (`sigy-service::{remote_tls, control::remote}`, `control::server::run_with_remote`, `sigy-client`, `sigy service run`).**
   - `remote_tls` builds TLS 1.3-only `ServerConfig` and `ClientConfig` over `aws-lc-rs`, refusing symlinks, non-regular files, and oversized (`> 256 KiB`) credentials, parsing both DER and DER-in-PEM certificates/keys with zero new dependencies, requiring mandatory `WebPkiClientVerifier` client authentication, negotiating `ALPN` `sigy-control-v1`, and enforcing `NamedGroup::X25519MLKEM768` by default (`--allow-classical-tls` opts out explicitly on the service CLI).
   - Default `control::run` remains local-socket-only and binds zero TCP listeners. `control::run_with_remote` runs the shared `dispatch_request` handler over accepted mTLS connections.
   - `SigyClient::connect_remote` / `remote_for_role` route `control_request` and `metadata_request` (and `EventStream`) transparently over PQ-hybrid mTLS with boxed transport futures keeping caller async frames compact.

2. **Schema v63 worker leases, HMAC-SHA256 capabilities, container/K8s templates, and bounded LRU memo (`063-worker-leases-and-memo.sql`, `worker_lease`, `storage::{worker_leases, memo}`).**
   - Advances `SCHEMA_VERSION` to `63` adding `worker_registrations`, `worker_leases` (guarded by `worker_lease_no_delete` and `worker_lease_no_reopen` SQL triggers, atomic generation increment per job, single-active-lease concurrency limits, paid `uncertain_liability` retention on expiry/revocation, idempotent `CompleteLeaseRequest` replay, and `Error::IdempotencyConflict` on changed output digests), and bounded `translation_memo_entries` (capacity `16,384` entries, LRU eviction, `audit_worker_leases_and_memo` on `Store::open`, cleanly reverted on test downgrade and preserved/rebuilt across backup restore).
   - Adds pure-Rust RFC 2104 HMAC-SHA256 `BlobCapabilitySecret` / `BlobCapabilityToken` bound to `(lease_id, worker_id, blob_sha256, max_bytes, expires_ms)` verified in constant time, and deterministic zero-shell `render_rootless_container_spec` / `render_k8s_job_spec` requiring pinned `@sha256:` images and network-disabled execution (`--network none`, `--cap-drop=ALL`, `backoffLimit: 0`, `sigy.dev/network-egress: "deny-default"`).

3. **Shared `LeaseJobBackend` conformance suite (`storage::backend_conformance`).**
   - Defines `LeaseJobBackend` and executes an identical conformance suite (`sqlite_and_skip_locked_backends_pass_identical_conformance_suite`) against both `SqliteConformanceBackend` and `SkipLockedReferenceBackend` (modeling PostgreSQL `FOR UPDATE SKIP LOCKED` generation fencing).

4. **Per-job contained batch translation runner contract (`execution::translate_batch`, `#86` Lever 1).**
   - Implements `PerJobTranslationSpec` and `run_per_job_contained_translation` running `max_processes(1)` inside `contained` + `sandbox::command` over private stdin/stdout JSON pipes, refusing `--port` / URL flags and any listening TCP socket, enforcing per-cue deadlines and output caps, cancelling cleanly, and draining the empty process group before returning. Real `Hy-MT2` / `translator-cli` host benchmarks stay open in `#86` before replacing default per-cue `execution::translate`.

5. **IPC v67, `sigy worker` CLI, and read-only explorer fences (`control`, `sigy::worker`, `explorer::client`).**
   - Advances `PROTOCOL_VERSION` to `67` adding `WorkerOperation`, `Operation::Worker`, and boxed `Snapshot::worker` (`skip_serializing_if = "Option::is_none"`), keeping `WorkerOperation::{Status, List, MemoStats}` free of spurious mutation events and keeping all `sigy mcp` schemas unchanged and read-only.
   - Adds `sigy worker {status, list, register, set-state, reap-expired, memo-stats, memo-clear, render-container [--k8s]}` and `SigyClient::{worker_status, worker_list, worker_register, worker_memo_stats}`.

## Consequences

- Zero new Cargo dependencies were added (`Cargo.lock` and all five standalone experiment lockfiles stay unchanged), external spend remains USD 0, and single-machine local SQLite remains zero-infra by default.
- External live PostgreSQL driver integration, S3 object-store spooling, multi-host sharded capture failover, physical multi-node throughput benchmarks, and `#86` real-model `Hy-MT2` / NMT receipts remain explicit follow-ups outside this foundation slice.
