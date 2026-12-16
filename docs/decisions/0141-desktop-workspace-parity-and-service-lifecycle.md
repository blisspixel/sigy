# Decision 0141: Native desktop full workspace parity and OS service lifecycle templates

Date: 2026-12-15
Status: Accepted (implemented in Wave 15; OS screen-reader tree export remains held on upstream `accesskit`/`atspi` RustSec advisories)
Amends: None
Builds on: [Decision 0133](0133-local-task-planner-report-bundles-and-diagnostics.md), [Decision 0138](0138-native-desktop-gui-stack.md), [Decision 0139](0139-sigy-client-ipc-v63-and-pcm-metering.md), [Decision 0140](0140-native-desktop-workstation-shell.md)

## Context

Wave 14 established the pure-Rust `sigy-desktop` workstation over `eframe` / `egui` 0.38.1 and `sigy-client` IPC v63 with zero SQLite handles, zero web/WebView wrappers, native OS System/Light/Dark/High-Contrast themes, World Listening Desk, Radio DVR, and System & Doctor views. To deliver full everyday parity with `sigy` CLI and `sigy tui` on the same machine, the desktop workstation also needs native workspaces for multilingual original/target reading, bounded archive literal search, Operation 46 revision diffs and staleness dependencies, Watch topics/findings/briefings, manual claims, finite tasks and bounded local task planner (`monitor-observation-plan-v1`) inspection, schedules, offline provenance report bundle verification, private diagnostics tailing, ambient tray status alignment, and read-only cross-platform OS service lifecycle templates (`systemd --user`, macOS `launchd`, and Windows Task Scheduler).

## Decision

1. **Extend `sigy-client` read-only metadata helpers over IPC v63:** Add typed async methods (`transcript_cues`, `translation_cues`, `archive_search`, `compare_revisions`, `revision_dependencies`, `show_monitor`, `monitor_coverage`, `monitor_matches`, `show_finding`, `show_briefing`, `show_claim`, `show_task`, `task_evidence`, `task_plan_status`, `list_planner_profiles`, and `diagnostics_tail`) over `SigyClient`'s bounded metadata semaphore lane. `sigy-client` and `sigy-desktop` still open zero SQLite or `Library` lock handles.
2. **Full 6-workspace native desktop parity (`crates/sigy-desktop`):**
   - `1` **World Desk:** Interactive orthographic globe and flat day/night map, offline 257-territory CLDR country and 2,639-place GeoNames radius search, cached station inspector.
   - `2` **Radio DVR:** Proportional multi-segment timeline over sealed intervals, holds, gaps, and unreadable open tails, isolated client-owned playback transport, and Operation 37 live PCM activity meter bars.
   - `3` **Reader & Diffs (`reader_ui.rs`):** Side-by-side original script (shaped via `harfrust 0.15` + `skrifa 0.49` + `egui_system_font_provider`) and chosen-target translation (`en`, `fr-CA`, etc.), cue-aligned `Jump to DVR` switching directly to Radio DVR and seeking the desktop client's isolated playback session to `cue.start_us`, bounded Archive literal search, Operation 46 cue-level revision diff table, and dependent-artifact staleness panel.
   - `4` **Watch & Claims (`watch_ui.rs`):** Watch monitors, stage-by-stage coverage before matches, literal matches, explicit finding/briefing lookup, and manual claims presenting `ClaimTimeline` ("searched / languages / gaps") before sightings with honest `ClaimBasis` review flags and zero invented scores.
   - `5` **Tasks & Bundles (`tasks_ui.rs`):** Finite tasks, reconciled task evidence, bounded local planner (`monitor-observation-plan-v1`) redacted profiles and append-only step log, recording schedules, and an offline `sigy-report-bundle-v1` verifier running `sigy_service::report_bundle::verify` inside `tokio::task::spawn_blocking` (zero catalog handles, zero network egress).
   - `6` **System & Doctor (`system_ui.rs`):** Ambient status tray summary aligned with `sigy panel`, service coexistence and DVR quota summary, Preflight Doctor checks, Operation 47 private diagnostics ring status and allow-listed event tail, read-only cross-platform OS service lifecycle unit generator, and verified release update contract card (zero background phone-home checks).
3. **Pure, read-only OS service lifecycle templates (`sigy_service::lifecycle`, `sigy service unit`):**
   - Render deterministic user-level unit definitions for Linux (`systemd --user` with `Delegate=cpu memory pids`, `DelegateSubgroup=sigy-control`, `KillMode=control-group`, `SendSIGKILL=yes`, `TimeoutStopSec=5s`, `UMask=0077`), macOS (`launchd` user `LaunchAgent` plist with `ProgramArguments`, `RunAtLoad`, `KeepAlive`, `Umask` 63), and Windows (Task Scheduler XML with `InteractiveToken`, `RunLevel=LeastPrivilege`, `MultipleInstancesPolicy=IgnoreNew`, `RestartOnFailure`).
   - Escape all XML and systemd metacharacters cleanly and fail closed on empty, overlong, or control-bearing paths with zero shell interpolation.
   - Expose read-only preview via `sigy service unit --platform <linux|macos|windows> [--executable PATH] [--json]` and inside `sigy-desktop`'s System tab. Sigy never silently mutates OS service managers.
4. **Zero-advisory tray and accessibility posture:** Native Linux system-tray crates (`tray-icon` / `ksni`) and `eframe`'s `accesskit` feature currently pull either unmaintained D-Bus `zvariant`/`zbus_names` (`RUSTSEC-2026-0370..0372`) or system GTK C `-dev` headers. Wave 15 preserves 0 RustSec advisories and zero C desktop-toolkit headers by keeping `accesskit` on documented hold (revisit 2027-03-15) and aligning `sigy-desktop`'s ambient status bar summary with `sigy panel status` and Waybar `sigy panel bar`.

## Consequences

- CLI, `sigy tui`, and `sigy-desktop` operate simultaneously on the same machine over one persistent `sigy-service` (IPC v63) with full workspace visibility and independent per-client playback sessions.
- External CLI or TUI changes to monitors, claims, tasks, schedules, captures, playback, or sources live-update open `sigy-desktop` workspaces automatically via IPC v63 cursor events.
- Operators on Linux, macOS, and Windows can inspect and explicitly install deterministic user-level background service definitions without hidden elevation or shell injection risk.
- OS screen-reader tree export (`accesskit`), native OS menu-bar/tray daemons, and physical display/audio device qualification remain explicit open limits rather than unverified claims.
