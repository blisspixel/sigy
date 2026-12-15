# Decision 0134: Segment-seal durability and power-loss contract (Operation 39)

Date: 2026-12-15
Status: Accepted (Wave 10; Operation 39)

## Context

Segmented DVR capture writes received audio into private temporary `.part` files and publishes sealed `.media` files into `<library>/media/` on a 5000 ms receive window or 32 MiB ceiling, whichever arrives first ([Decision 0005](0005-recording-and-retention.md), [Decision 0025](0025-segmented-recording-seals.md)). Roadmap Operation 39 requires:

1. Auditing file and parent-directory durability boundaries across Unix and Windows for segment publication, deletion, and backup/restore publication.
2. Stating exact filesystem and storage-controller assumptions.
3. Explicitly separating automated process-kill evidence from physical power-loss guarantees and defining the exact outcome for the uncommitted 5000 ms live tail.

## Decision

1. **Layered durability boundary for segment seals and library publication.**
   - **SQLite catalog (`catalog.sqlite3`):** Opened with `PRAGMA journal_mode = WAL` and `PRAGMA synchronous = FULL` in `sigy-service::storage::Store::open`. Each segment open, segment seal, retention release, gap journal entry, playhead state transition, and schedule admission commits atomically inside an `IMMEDIATE` transaction.
   - **Media file bytes before publish:** Every `.part` file (`recordings/segment.rs::read_segment` and `recordings.rs::single_file`) calls `flush().await?` and `sync_all().await?` before FFmpeg verification, SHA-256 hashing, and `rename(&part, &destination)`. Backup catalog snapshots (`VACUUM INTO`), copied media files, backup manifests (`manifest.json`), report bundles, and support bundles call `sync_all()` on writable file handles before publication.
   - **Cross-platform directory-entry sync (`library::sync_dir` and `library::sync_parent_dir`):**
     - On **Unix (Linux and macOS)**, `library::sync_dir` opens the target directory read-only (`File::open(dir)?.sync_all()?`, zero `unsafe`) and issues `fsync(dir_fd)` after:
       - creating `<library>/media/` (`recordings::checked_directory`),
       - atomically renaming `.part` -> `.media` (`recordings/segment.rs::publish_file`, `recordings.rs::single_file`),
       - unlinking deleted or released segments (`recordings.rs::delete`, `recordings.rs::release_segments_at`),
       - finalizing backup directories (`backup::backup`: `media/`, backup root, and backup parent),
       - staging and publishing restored libraries (`backup::restore`: `staging/media/`, `staging`, and destination parent after `rename`),
       - finalizing report bundles and support bundles (`report_bundle.rs`, `diagnostics.rs`).
     - On **Windows (NTFS / ReFS)**, `FlushFileBuffers` cannot be called on unprivileged directory handles (`ERROR_ACCESS_DENIED`). `library::sync_dir` and `library::sync_parent_dir` are therefore explicit, documented no-ops on Windows. File data durability relies on `FlushFileBuffers` (`File::sync_all()` on writable file handles) and SQLite `WAL` + `synchronous = FULL`, and directory metadata relies on NTFS/ReFS metadata journaling rather than an explicit user-space directory fsync barrier.
2. **Exact uncommitted 5000 ms live tail contract.**
   - The 5000 ms receive window (`SEGMENT_RECEIVE_WINDOW`) and 32 MiB ceiling (`OPEN_SEGMENT_CEILING`) bound how much audio can remain open in an unpublished `.part` file before sealing.
   - On process death, service crash, or sudden power loss before `SealAction::Seal` commits in SQLite:
     - All previously sealed segments remain durable and playable with exact byte-length and SHA-256 provenance.
     - The open `.part` tail is **never** considered published, **never** exposed to playback (`timeline::locate` and `live_edge` stop strictly at the last committed sealed interval), and **never** included in `backup::backup` (`retained_objects()` excludes `open_object_key`).
     - On next startup, `recover_captures` marks the capture `Interrupted`, records an explicit `GapCause::Recovery` interval, releases unused byte escrow, and invalidates stale writer tokens (`CaptureVersion` generation fence).
   - Therefore, the expected loss window for live capture on crash is up to one uncommitted segment (up to 5000 ms of receive time or 32 MiB) plus any unreceived wire bytes. This window is a **design bound verified under process-kill fault cycles**, NOT a physical power-loss guarantee on unverified storage hardware.
3. **Process-kill evidence versus physical power-loss evidence.**
   - Automated CI and local verification (`storage::durability_tests`, `storage::resources::tests::s07_multi_cycle_mixed_workload_fault_matrix_and_clean_restore`, and real-FFmpeg `multi_segment_fault_matrix_survives_kill_restart_and_clean_restore`) prove **process-kill and crash-restart behavior** across repeated fault cycles covering segments, playheads, schedules, disk pressure, concurrent reservations, and clean-destination restore.
   - Process-kill tests do **not** establish physical power-loss durability. Physical power-loss durability depends on host filesystem and hardware assumptions outside Sigy's process boundary:
     - **Assumed local filesystems:** Local POSIX journaling or copy-on-write filesystems with barrier/flush support enabled (for example ext4 with `data=ordered` and barriers enabled, XFS, APFS, or NTFS on a local volume). Network filesystems (NFS, SMB/CIFS) and FUSE overlays without strict flush semantics are unsupported for live libraries (`catalog.sqlite3`, `-wal`, `-shm`, `service.lock`, and `media/` must stay colocated on one local volume).
     - **Storage controller / drive cache assumption:** Physical power-loss recovery of committed SQLite WAL frames and synced `.media` files requires that the OS and storage device honor cache-flush / FUA commands (no volatile write-back cache ignoring `fsync` / `F_FULLFSYNC` / `FlushFileBuffers`). On macOS, standard `fsync` flushes to the drive controller without `F_FULLFSYNC` disk-platter barriers; macOS remains non-native-capture-qualified pending macOS containment and hardware testing.
   - Until dedicated physical power-cut or dm-flakey/block-layer fault-injection testing is executed on each declared filesystem profile, Sigy does **not** claim physical power-loss certification and states the 5000 ms window only as an automated process-kill bound under the filesystem assumptions above.

## Consequences and limits

- All Unix atomic rename, unlink, backup, restore, report-bundle, and support-bundle boundaries now share one zero-`unsafe` `library::{sync_dir, sync_parent_dir}` contract.
- Multi-cycle crash, disk-pressure, concurrent-reservation, playhead, and schedule fault tests (`storage::durability_tests`) run in both Windows `cargo verify` and Unix CI (`ubuntu-26.04`, `macos-latest`).
- Stage 3 exit remains honest about the boundary between automated process-kill evidence (verified) and physical power-loss hardware verification (not yet run).
