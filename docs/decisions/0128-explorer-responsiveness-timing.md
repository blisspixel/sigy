# Decision 0128: Explorer responsiveness draw optimization and scripted timing harness (EX-02C)

Date: 2026-12-08
Status: Implemented (in-process scripted loop and delayed-IPC receipt; OS PTY and Windows Terminal compositor latency remain separately scoped)

## Context

`crates/sigy/src/explorer/terminal.rs` previously called `plain(frame)` inside `Session::draw` on every interactive redraw, allocating and copying a full-screen string buffer even when `--inspect` was not requested. In addition, the `run_loop` was hardcoded to `Session` (`PlatformTerminal`), so EX-02C's 100-input timing contract could not be exercised directly through the production event loop in automated verification.

## Decision

1. **Skip unnecessary plain-text extraction on interactive redraws.** `Session::draw` accepts `capture_text: bool` and only materializes `plain(frame)` when `--inspect` requires it.
2. **Drive the production `run_loop` through a private `Driver` trait.** `Session` implements `Driver` for live Termina sessions with no external API or dependency changes. Tests drive the exact production `run_loop_with_audio` via `TestBackend` (`ScriptedDriver`).
3. **Automate EX-02C's 100-input timing contract.** `crates/sigy/src/explorer/terminal/timing_tests.rs` runs 100 scripted keys across workspaces, filtering, Globe navigation, overlays, redraw, and repeated stop (`S`) through the production loop against a live `sigy_service::control::run` service holding an active capture while a real five-second withheld status exchange is in flight. It computes exact integer nearest-rank `p50`, `p95`, and `max` microseconds, asserts `p95 <= 100_000` us (100 ms target) at both 80x24 and 132x40, proves stop-lane independence without multiplying stop dispatches, proves zero idle redraws, and verifies quit leaves the service-owned capture and budgets unchanged.

## Limits

This harness measures in-process event-loop, state-transition, Ratatui layout/render, and non-blocking IPC-dispatch latency. It does not measure OS PTY buffering, terminal emulator rasterization/compositor latency (such as Windows Terminal or Wayland/X11 compositors), or physical audio-device latency. Those remain separate host-local measurements.
