# Decision 0152: Wave 20 security and reliability hardening

Date: 2026-12-23
Status: Accepted (implemented in Wave 20)
Amends: [Decision 0021](0021-agent-plugin.md) (`podcast_subscribe` MCP slots), [Decision 0148](0148-news-sources-and-claim-corroboration.md) (`robots.txt` and same-origin scrape bounds), [Decision 0141](0141-desktop-workspace-parity-and-service-lifecycle.md) (Windows Task quoting and desktop lifecycle/reconnect sync)
Builds on: [Decision 0078](0078-exact-task-evidence-publication.md), [Decision 0079](0079-task-interest-withdrawal.md), [Decision 0133](0133-local-task-planner-report-bundles-and-diagnostics.md), [Decision 0147](0147-pq-mtls-worker-leases-memo-and-conformance.md), [Decision 0150](0150-workbench-morse-enigma-and-modern-pqc-crypto.md), [Decision 0151](0151-news-geotagging-corroboration-and-place-anomalies.md)

## Context

Following Wave 19, a codebase security audit and reliability bug hunt identified concrete attack-surface, fail-closed containment, and correctness edge cases across MCP tool exposure, bounded news scraping, `robots.txt` parsing, remote mTLS connection concurrency, OS service quoting, backup verification, task-planner publication retries, desktop workstation state sync, crypto/anomaly replay guards, and workbench/signal validators.

## Decision

1. **MCP SSRF boundary (`crates/sigy/src/mcp/tools.rs`, `agent-plugin/skills/sigy-library/SKILL.md`).**
   - Removes `pin_address` (`--pin-address`) from MCP `podcast_subscribe` (`SUBSCRIBE`), keeping MCP podcast subscriptions restricted to `NetworkScope::PublicInternet {}` and preserving `--pin-address` as CLI-only explicit user authority. `crates/sigy/src/mcp/mod.rs` remains unchanged.

2. **News scraping containment, `robots.txt` fail-closed handling, and backoff (`sigy-service::news`, `control::actor::news`).**
   - Enforces `scrape.allowed_origin == origin_source.origin()` and refuses `RedirectPolicy::Public` on scraping sources in `NewsSourceSpec::validate`; enforces exact `origin().ascii_serialization() == scrape.allowed_origin` in `ScrapeRunner::push_candidate_url` and `fetch_article`, caps scraping redirects to `SameOrigin`/`Deny`, handles `RateLimited`/`HttpStatus` in `collect_sitemap`, and enforces `MAX_ITEMS_PER_SOURCE` in `merge_or_push_item`.
   - Truncates oversized `robots.txt` bodies at valid UTF-8 character boundaries (`floor_char_boundary`), treats HTTP `429` and unsolicited `304` on `/robots.txt` as `RobotsPolicy::DisallowAll`, and loads persisted `consecutive_failures` before computing transport/parse failure backoff in `finish_news_refresh`.

3. **Remote mTLS concurrency isolation, PEM Base64, Windows Task quoting, and backup symlinks (`control::server`, `remote_tls`, `lifecycle`, `backup`).**
   - Isolates remote mTLS connections into `remote_clients` capped at `MAX_REMOTE_CLIENTS = 16` independently of local IPC `clients`, and keeps the daemon alive across transient remote `TcpListener::accept()` errors (`ConnectionAborted`, `ConnectionReset`, `Interrupted`, `WouldBlock`, `TimedOut`).
   - Rejects interior `=` padding in `decode_base64`, rejects embedded `"` in Windows Task Scheduler paths and applies exact `CommandLineToArgvW` backslash/quote escaping in `quote_windows_argv`, and calls `reject_symlink` on both the backup root and its `media/` subdirectory in `backup::verify`.

4. **Task planner resilience, desktop sync, and catalog/workbench/signal correctness (`tasks::planner`, `sigy-desktop`, `news_items`, `anomaly`, `crypto`, `workbench`, `signals`).**
   - Preserves the `100 ms` `Limits::TASK_EVIDENCE` cooperative SQL guard ([Decisions 0078 and 0079](0078-exact-task-evidence-publication.md)), resumes existing `Running` runs in `dispatch_plan_publish` from `run.generation` without passing `expected != 0`, adds bounded (3-attempt) retries for transient `query-work-exhausted`/`OperationInterrupted` interrupts while propagating persistent storage failures, and passes `now` cleanly into `advance_task_run` without advancing `recorded_ms` ahead of the service clock.
   - Refreshes `DesktopModel` via `queue_refresh_all` upon `LocalLifecycleCompleted { library_exists: true }`, transitions `Disconnected` on initial `load_workspace_summary` failure and back to `Connected` with refresh when subsequent event polls succeed, and advances `utc_unix_seconds` on `DesktopApp::pump()`.
   - Canonicalizes `translation_target` in `publish_news_finding` before storage and replay checks, adds `ORDER BY COALESCE(r.published_ms, r.fetched_ms) DESC` before `LIMIT 5000` and monotonic sequence IDs plus the `score_milli >= 2_000` gate on `place_baseline_outlier_28d` in `anomaly`, verifies plaintext and explicit nonce equality on AEAD and hybrid envelope replay in `crypto`, preserves inter-character Morse gaps after unknown symbols, normalizes Enigma challenge positions/rings to ASCII uppercase, and rejects `Some(0)` frequency/rate/bandwidth in `SignalArtifactSpec::validate`.

## Consequences

- Zero schema changes (stays at `v67`), zero IPC changes (stays at `v71`), zero changes to `Cargo.lock` or standalone experiment lockfiles, and USD 0 external spend.
