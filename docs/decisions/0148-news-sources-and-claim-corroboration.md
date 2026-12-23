# Decision 0148: Bounded news sources (#13), claim syndication grouping (#14), and isolated outlier checks

Date: 2026-12-23
Status: Accepted (implemented in Wave 18A)
Amends: [Decision 0147](0147-pq-mtls-worker-leases-memo-and-conformance.md) catalog schema v63 and IPC v67
Builds on: [Decision 0007](0007-authorized-redirects.md), [Decision 0018](0018-podcast-feeds-and-enclosures.md), [Decision 0104](0104-manual-claims.md), [Decision 0109](0109-claim-status-basis.md), [Decision 0116](0116-claim-passage.md)

## Context

Stage 9 and issues [#13](https://github.com/blisspixel/sigy/issues/13) and [#14](https://github.com/blisspixel/sigy/issues/14) require bounded news outlet ingestion alongside multi-carrier syndication grouping for manual claims while preserving Sigy's non-negotiable invariants:

1. **Untrusted web and feed acquisition must stay contained.** Registering a news source must perform zero DNS or network work, reuse `HttpAcquirer` with bounded conditional GETs (`If-None-Match`, `If-Modified-Since`), strictly obey RFC 9309 `robots.txt` (`Allow`, `Disallow`, `Crawl-delay`, `Sitemap:`, `5xx`/unreachable fail closed), respect `X-Robots-Tag` and HTML `<meta name="robots">` (`noindex`/`noarchive`), cap crawl breadth to depth 1 within an explicit same-origin listing policy, and never bypass paywalls, execute scripts, spoof User-Agent strings, or invent geographic coordinates.
2. **Corrections and syndication must be visible, not hidden.** Updated feed or article text appends a new immutable revision while keeping earlier revisions intact, omitted feed entries remain retained (`in_latest_feed = 0`), and wire-service or syndicated copies across outlets or radio transcripts collapse into one shared `rep:<16-hex>` repetition group without ever upgrading `independence` from `"unknown"`.
3. **Claims and statistical outlier detection stay isolated.** Optional Stage 9 anomaly/outlier evaluation must remain OFF by default, show explicit trailing 28-day baseline denominators, mark every signal `status = "unverified"`, and never couple to `claims*` schema or evaluation.

## Decision

1. **News parsing, politeness, conditional HTTP, and pure-Rust dedup (`sigy-service::news`, `sources::http::documents::ConditionalFetch`).**
   - Adds `NewsSourceSpec`, `NewsMode` (`feed`, `scrape`, `both`), `NewsCoverageArea` (validating CLDR 2-letter country codes offline via `discovery::countries::resolve` with `geo_origin = source_declared`), and `NewsScrapePolicy` (`max_pages <= 50`, `max_bytes_per_page <= 2 MiB`, `min_delay_ms >= 5_000`, same-origin listings/prefixes).
   - Implements bounded RSS 2.0 and Atom parsing (`news::feed`, max depth 32, max 500 items, max 8 MiB, zero DTD/entities/`XInclude`, Atom `summary`/`content` and `published`/`updated` kept separate), RFC 9309 `RobotsPolicy` (`news::robots`), bounded XML `<urlset>`/`<sitemapindex>`/`Google News` sitemap filtering (`news::sitemap`), readable article HTML and JSON-LD extraction (`news::extract`, `Full`/`Partial`/`Unsupported` plus depth-1 same-origin link extraction), fake-clock `HostPolitenessState` (`news::politeness`, 30-minute automatic poll floor, single in-flight per host, `Retry-After`, exponential backoff with jitter, circuit breaker), and exact normalized SHA-256 plus weighted unigram/3-shingle 64-bit `SimHash` repetition grouping (`news::dedup`, `SIMHASH_MAX_DISTANCE = 12`).
   - Extends `HttpAcquirer` (`sources::http::{OpenRequest, open_with}`, `ConditionalFetch`, `NEWS_USER_AGENT`) while leaving existing audio/podcast `open` behavior unchanged.

2. **Schema v64 storage and claim syndication grouping (`064-news-and-anomaly.sql`, `storage::{news_items, anomaly, claims}`).**
   - Advances `SCHEMA_VERSION` to `64` adding `news_sources`, `news_politeness`, `news_items`, append-only trigger-guarded `news_item_revisions`, and isolated opt-in `news_outlier_lens_config` (seeded `enabled = 0`) + `news_outlier_signals` (SQL-enforced `status = 'unverified'` and retention trigger), keeping `sqlite_schema` free of `anomaly` table names so existing `claims` isolation invariants remain intact.
   - Updates `storage::claims::carriers_of` to load cited transcript/translation cue text per carrier and collapse two or more syndicated carriers (`>= 2` distinct sources within exact normalized SHA-256 or `SIMHASH_MAX_DISTANCE`) onto one shared `rep:<16-hex>` group, keeping single/unshared carriers as `"unknown"` and always leaving `independence = "unknown"`.

3. **IPC v68, actor refresh, CLI, read-only MCP, and `sigy-client` (`control`, `sigy`, `sigy-client`).**
   - Advances `PROTOCOL_VERSION` to `68` adding `NewsOperation`, `AnomalyOperation`, boxed `Snapshot::{news, anomaly}` (`skip_serializing_if = "Option::is_none"`), and asynchronous `control::actor::news` execution via shared `HttpAcquirer::conditional_document`, reusing `ServiceEventKind::SourceChanged` and keeping `PublicationKind` closed so MCP event schemas stay unchanged.
   - Adds `sigy news {add, list, show, refresh, items, item, match}` and `sigy anomaly {status, enable, disable, list, evaluate}` CLI commands, read-only explorer fences, typed `SigyClient` helpers, and strictly read-only MCP tools `news_list`, `news_items`, and `news_show` (`HINT_QUERY`).

## Consequences

- Zero new Cargo dependencies were added (`Cargo.lock` and all five standalone experiment lockfiles stay unchanged) and external spend remains USD 0.
- Phase 2 enhancements (named-entity recognition inferred coordinates `text_inferred`, live non-English NMT routing on foreign news items, and TUI/desktop news tabs) remain explicit follow-ups building cleanly on Schema v64 and IPC v68.
