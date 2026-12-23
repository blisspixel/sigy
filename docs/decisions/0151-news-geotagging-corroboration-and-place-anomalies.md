# Decision 0151: Offline multi-script news geotagging, cross-source corroboration, and place-baseline anomalies

Date: 2026-12-23
Status: Accepted (implemented in Wave 19)
Amends: [Decision 0150](0150-workbench-morse-enigma-and-modern-pqc-crypto.md) catalog schema v66 and IPC v70
Builds on: [Decision 0132](0132-resolved-places-source-maintenance-and-dvr-range.md), [Decision 0148](0148-news-sources-and-claim-corroboration.md), [Decision 0149](0149-news-integration-music-and-receive-only-signals.md), [Decision 0021](0021-agent-plugin.md)

## Context

Completing [#13](https://github.com/blisspixel/sigy/issues/13) Phase 2 and Phase 3 requires offline multi-script text geotagging of stored news item revisions without conflating outlet-declared coverage coordinates (`source_declared`) with article text inferences (`text_inferred`), cross-source news plus directory-linked audio corroboration that collapses syndicated wire copies without claiming confirmation or independent verification, and opt-in place-baseline anomaly evaluation schema-isolated from manual `claims*` tables, all with zero new external crate dependencies (`Cargo.lock` and experiment lockfiles unchanged) and USD 0 external spend.

## Decision

1. **Schema v67 (`067-news-geotag-and-corroboration.sql`, `storage::news_items::geotag`, `storage::anomaly`) and IPC v71 (`control`, `sigy-client`).**
   - Advances `SCHEMA_VERSION` to `67` with append-only `STRICT` table `news_item_geo_inferences` (composite FK to `news_item_revisions(source_id, item_id, revision)`, `geo_origin = 'text_inferred'` CHECK, `confidence_milli BETWEEN 0 AND 1000`, trigger-guarded append-only against `UPDATE` and `DELETE`) and rebuilds `news_outlier_signals` widening `subject_kind` CHECK to include `'place'`.
   - Advances `PROTOCOL_VERSION` to `71`, adding `NewsOperation::{GeotagItem, ListGeoInferences, Corroborate}`, `AnomalyOperation::EvaluatePlace`, `NewsSnapshot::{geo_inferences, corroboration}`, emitting `publication_log` events only on `GeotagItem` (keeping `ListGeoInferences` and `Corroborate` silent on read), and extending `sigy-client` (`news_geotag_item`, `news_list_geo_inferences`, `news_corroborate`, `anomaly_evaluate_place`) and read-only Explorer fences (`explorer::client`).

2. **Offline multi-script text-inferred geotagging (`discovery::places::reference::extract_places_from_text`, `sigy news {geotag, geo}`).**
   - Uses the bundled CC BY 4.0 GeoNames 2026-12-08 dataset with Unicode NFC + full case-folding (`countries::fold_key`) preserving Arabic, CJK, Cyrillic, Devanagari, and Latin scripts.
   - Enforces boundary guards (token-interior adjacency checks for non-CJK text; minimum matched token lengths CJK `>= 2`, non-Latin alphabetic `>= 3`, Latin `>= 4`) and deterministic disambiguation ranking duplicate city names by outlet country match first and feature class (`PPLC > PPLA > PPLA2 > PPL`), recording ambiguity and disambiguation basis on each `NewsGeoInferenceView`.
   - `source_declared` coordinates on `news_sources` and `news_items` remain untouched; text inferences are always tagged `geo_origin = 'text_inferred'`.

3. **Unresolved cross-source corroboration (`Store::corroborate_cross_source`, `sigy news corroborate`).**
   - Queries latest stored news item revisions (including stored `news_item_translations` text and text-inferred place tags or outlet cities) alongside retained local ASR transcript cues from directory-linked radio stations (`directory_stations` / `source_directory_links`) inside a bounded (`<= 168h`) lookback window.
   - Collapses syndicated news copies by `repetition_group`, surfaces distinct group counts alongside station counts, and unconditionally enforces `status = "unresolved"` and `independence = "unknown"` without confirmation scoring or independence inference.

4. **Phase 3 place-baseline anomaly evaluation (`Store::evaluate_place_anomalies`, `sigy anomaly evaluate-place`) and read-only MCP `news_geo`.**
   - Fails closed when the Stage 9 outlier lens is OFF (`news_outlier_lens_config.enabled = 0`) or `min_count < 2`. Records `subject_kind = 'place'`, `status = 'unverified'`, and `provenance` noting `novelty=not_assessed` in `news_outlier_signals`, strictly schema-isolated from `claims*`.
   - Adds read-only MCP `2026-07-28` tool `news_geo` (`HINT_QUERY`) backed by `sigy news geo`, while keeping geotag mutation, cross-source corroboration dispatch, monitor findings, and anomaly evaluation off MCP.

## Consequences and Standing Limits

- Zero new packages in `Cargo.lock` and zero changes to all five standalone experiment lockfiles; external spend remains USD 0.
- Optional live GDELT DOC 2.0 discovery adapter and live regional feed checks from [#13](https://github.com/blisspixel/sigy/issues/13) remain open and explicitly unverified.
