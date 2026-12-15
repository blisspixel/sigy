# Decision 0139: Shared `sigy-client` SDK, multi-client IPC v63, and Operation 37 PCM metering

Date: 2026-12-15
Status: Accepted and implemented (Wave 13)
Relates to: [Decision 0002](0002-local-controller.md), [Decision 0071](0071-local-stream-close.md), [Decision 0091](0091-responsive-player-observation.md), [Decision 0138](0138-native-desktop-gui-stack.md)

## Context

CLI commands, the interactive terminal explorer (`sigy tui`), MCP clients, and the upcoming native desktop application (`sigy-desktop`, Wave 14) must run concurrently on the same machine against one live `sigy-service` without stepping on each other's playback sessions, starving capture or playback stop behind metadata reads, or relying on polling loops that miss changes or block the service actor. In addition, both the TUI and native desktop app require truthful Operation 37 audio activity meters derived directly from measured decoded PCM frames.

## Decision

1. **Multi-client concurrent IPC v63 (`PROTOCOL_VERSION = 63`):**
   - **Bounded cursor event ring (`sigy-service::control::events`):** `Actor` maintains a fixed-capacity in-memory `EventHub` (`EVENT_RING_CAPACITY = 512`) with monotonic `u64` cursors and a non-blocking `tokio::sync::broadcast` wakeup channel (capacity 256). Every live `Snapshot` includes `event_cursor`, and `Operation::Events { since_cursor, max_events, wait_ms }` returns an `EventBatch { events, earliest_cursor, latest_cursor, gap }` bounded to `MAX_EVENT_BATCH = 64` events and `MAX_EVENT_WAIT_MS = 2000` ms (well inside `REQUEST_TIMEOUT = 5s`).
   - **Capture isolation from slow subscribers:** Emitting events never waits on any subscriber. When a slow subscriber falls behind `EVENT_RING_CAPACITY` (or holds a cursor from a restarted service instance where `since_cursor > latest_cursor`), `EventBatch.gap` is `true`, signaling the client to reload a fresh snapshot. Long-poll waiting happens inside the per-connection handler in `control::server` after subscribing before the initial actor read, so `Actor` never blocks.
   - **Per-client playback session isolation (`sigy-service::control::playback`):** Optional validated `client_id` (`1..=64` ASCII `[A-Za-z0-9._:-]`) is added to `PlaybackOperation::{Attach, Pause, Seek, Live, Detach}` and `PlaybackView`, alongside `PlaybackOperation::List { client_id }` and `PlaybackOperation::DetachClient { client_id }`. Cross-client mutation of a session owned by a different `client_id` fails closed with `Error::RequestState`. Client disconnect calls `DetachClient`, closing only that client's playback sessions while leaving other connected clients and all running captures intact. Existing CLI calls with `client_id: None` remain compatible.

2. **Shared UI-independent `crates/sigy-client` crate:**
   - Provides `ClientId` / `ClientRole` (`Cli`, `Tui`, `Desktop`, `Mcp`), `SigyClient`, `EventStream` / `EventUpdate`, and `WorkspaceSummary`.
   - Separates bounded `control_lane` and `metadata_lane` semaphores plus a generation fence (`generation()` / `bump_generation()`), never opens SQLite or `Library` locks directly, and reloads the local endpoint descriptor per request so clients recover cleanly across service restarts.

3. **Operation 37 metered PCM activity streams (`sigy-service::recordings::audio::meter`):**
   - Adds zero-`unsafe`, exact integer-scaled (`0..=1000` milli-units) `PcmMeter`, `MeterFrame`, and non-blocking coalescing `MeterChannel` (`MeterPublisher` / `MeterSubscriber` over `tokio::sync::watch`).
   - Computes RMS, peak, per-channel levels, and clipping counts directly from actual decoded `f32` LE PCM samples, rejecting non-finite samples and emitting `MeterFrame::silent` (`active = false`, zero levels) before playback starts and automatically on `mark_inactive()`, `finish()`, or `Drop` so no UI can fabricate waveform activity or display frozen bars when silent, paused, or disconnected.
   - Wired into `crates/sigy/src/audio/play.rs::forward_with_meter`.

## Consequences

- `PROTOCOL_VERSION` advances from `62` to `63`; catalog schema stays `v59` (no SQLite migration required).
- `sigy-client` carries zero UI framework dependencies (`iced` or `ratatui`), keeping CLI and headless builds slim while providing one shared tested contract for CLI, TUI, and Wave 14 `sigy-desktop`.
- Live multi-client concurrency (`crates/sigy-client/tests/multi_client.rs`) proves simultaneous `cli`, `tui`, and `desktop` clients on one `sigy-service`, strict playback isolation, clean disconnect, immediate long-poll push wakeup, slow-subscriber gap detection, and restart resync.
