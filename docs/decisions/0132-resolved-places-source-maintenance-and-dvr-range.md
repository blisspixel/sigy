# Decision 0132: Resolved place discovery, bounded source maintenance, and DVR range selection (EX-03, EX-04, DV-02)

Date: 2026-12-08
Status: Accepted (Wave 8; EX-03, EX-04, DV-02)

## Context

Prior to catalog schema v58 and local IPC v61:

1. **Place discovery (EX-03):** Offline discovery resolved countries via the pinned CLDR 48.2.0 / Unicode 17.0.0 reference ([Decision 0080](0080-offline-country-reference.md)), but had no pinned offline city/place dataset, no per-territory coverage audit, and no stated-radius geographic filter over cached stations. Radio Browser coordinates lived only inside `directory_stations.metadata_json` without indexed numeric columns.
2. **Source maintenance (EX-04):** Saved directory refresh policies fetched at most one page per execution, there was no bounded local stream validation command separate from Radio Browser's third-party `lastcheckok` field, and there was no explicit workflow to propose and accept an immutable replacement revision from a directory refresh or observed redirect without overwriting history or recordings.
3. **Interactive DVR desk (DV-02):** Retained playback in the explorer supported confirmed single-segment intervals, 10-second seeks, and manual next-segment handoff, but had no free-form interior range editor across contiguous sealed segments and no bounded one-segment prefetch ahead of a segment boundary.

## Decision

1. **Pinned offline place reference and radius search (EX-03).**
   - Pin `assets/places/geonames-2026-12-08/` under Creative Commons Attribution 4.0 International (CC BY 4.0, verbatim `LICENSE`, `README.md`, and `provenance.json` SHA-256 `d6d7a4a726abf32e1e00a60469fc238f53cf3dde66c69e143db23a90a45f8e0`).
   - Selection policy `geonames-2026-12-08-policy-1` includes every national or regional capital (`PPLC`, `PPLG`), every populated place with population >= 250,000, and the top 2 populated places per CLDR territory from `cities15000.zip`, yielding 2,639 places across 244 of 257 CLDR territories with multilingual labels and aliases across all eight explorer locales (`en`, `fr`, `es`, `ar`, `hi`, `zh`, `pt`, `sw`).
   - Ship `coverage-manifest.json` auditing all 257 CLDR codes and recording explicit absence reasons for the 13 territories with no populated settlements in `cities15000` (`AC`, `AQ`, `BV`, `CP`, `CQ`, `DG`, `EA`, `HM`, `IC`, `IO`, `TA`, `TK`, `UM`).
   - Share `discovery::countries::fold_key` (pinned Unicode 17.0.0 case folding) for NFC/NFD-safe multilingual place matching, returning ambiguity flags and scope-bound pagination cursors.
   - Add `GeoRadiusFilter` (`EARTH_MEAN_RADIUS_KM = 6_371.008_8`, exact quantized `center_lat_e5`/`center_lon_e5` for deterministic cursor SHA-256 binding, spherical `sigy_core::geo::LonLat::angular_distance`, inclusive radius membership, and pole/antimeridian-safe bounding box) on `StationFilter.near`. Reject `near` on `RefreshRequest::validate()` so radius search remains strictly local-cache only.
   - Add numeric `latitude`/`longitude` columns and partial index `directory_station_coords` on `directory_stations` (backfilled from `metadata_json` in migration 058 and audited on `Store::open`), surface `missing_coordinates_count` on `OrderedStationPage`, and label directory coordinates approximate across CLI (`radio places`, `radio search --place/--near/--radius-km`), read-only MCP (`radio_places`, `radio_search`), and the TUI Place picker (`G`).
2. **Bounded source maintenance and immutable endpoint repair (EX-04).**
   - Advance catalog schema to v58 (`058-places-and-source-maintenance.sql`, chaining idempotent `revert_058_for_tests` into `revert_057_for_tests`) and local IPC to v61 (`Operation::SourceMaintenance`, optional `Snapshot.source_maintenance` with `skip_serializing_if = "Option::is_none"`).
   - Add `max_pages` (`1..=4`, default `1`) to `directory_refresh_policies` with bounded page deduplication and early stop in `discovery::radio_browser::refresh_pages`, without pruning unseen stations or favorites.
   - Add `STRICT` `source_validations` (bounded `max_bytes` 4 KiB to 1 MiB, `max_ms` 1 to 15 s, optional `decode_check`, redacted `final_origin` and `http_route_json`, `one_source_validation` unique running index, immutable identity/terminal/no-delete triggers) executed through `HttpAcquirer::open_audio`/`copy_audio` (GET only, no HEAD probe, no DVR quota charge). When `decode_check` is requested, already-fetched bytes are verified via the configured local FFmpeg decoder over a private temporary file under `NativeAudioGroup` and `-protocol_whitelist pipe`, never passing a source URL to FFmpeg.
   - Charge active source validations against `WorkloadClass::Verification` inside `HostResourcePolicy` non-capture headroom and wake deferred jobs via `Actor::schedule()` on completion or restart recovery (`recover_source_validations`).
   - Add `STRICT` `source_repairs` (`directory_refresh`, `validation_redirect`, `explicit`, immutable identity/terminal/no-delete triggers, unique `child_revision` foreign key to `source_revisions`). `ValidationRedirect` proposals enforce `parent.source.redirect_target(&candidate)` so redirects disallowed by the parent's `RedirectPolicy` fail closed. Accepting a repair registers a brand-new immutable child revision (and consistent `source_directory_links` row when `station_id` is set) without altering the parent revision, recordings, or favorites.
   - Surface `latest_validation` separately from Radio Browser's directory check on `LinkedSource`, `radio linked`, and the TUI context view (`i`), while keeping Explorer browsing and MCP strictly read-only with respect to source maintenance.
3. **Interactive DVR free-form range selection and bounded prefetch (DV-02).**
   - Add `explorer::range` and `screen::range` (`g` on Recordings) for interactive Start/End stepping across contiguous sealed segments with aligned `[===]` timeline overlay, gap preview for `plan_hold` (reusing `Store::hold_range`), and fail-closed refusal in `plan_play` for gaps, open tails, released segments, and truncated maps.
   - Add `explorer::prefetch` (`PREFETCH_LEAD_US = 3_000_000`) admitting at most one next contiguous sealed segment through the existing `RetainedOperation` path, refusing open tails, gaps, released segments, truncated maps, cited findings, active pause/stop, and live playback.
   - Fall back cleanly to standard segment handoff if host resource policy or reader slots refuse prefetch, and cancel any armed prefetch via `RetainedOperation::Stop` on pause (`H`), seek (`[`/`]`), stop (`S`), replacement, or quit (`q`).
   - Expand `cargo visual-qa` from 117 to 133 synthetic frames covering the Place picker and Recordings range editor at `80x24` and `132x40` across color, monochrome, linear, and high-contrast modes.

## Consequences and limits

- GeoNames coordinates and Radio Browser station coordinates remain approximate; stations lacking coordinates are excluded from radius matches and counted explicitly.
- Source validation checks reachability and optional bounded local decode at the moment of invocation; it does not predict future uptime or replace explicit user consent before accepting a candidate repair revision.
- Bounded one-segment prefetch reduces handoff latency only between adjacent sealed segments and never reads the open capture tail.
- Local and hosted CI cover offline place/coverage/radius tests, loopback validation/redirect/repair and multi-page policy tests, real-FFmpeg local decode validation without DVR charge, TUI place/range/prefetch unit tests, and 133 visual QA frames at USD 0 spend.
