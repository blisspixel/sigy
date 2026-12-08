# Offline major-city and capital place reference

Reviewed: 2026-12-08. Source extracts are pinned from the [GeoNames dump archive](https://download.geonames.org/export/dump/) (`cities15000.zip`, `admin1CodesASCII.txt`, `alternateNamesV2.zip`, and `readme.txt`) published 2026-12-08 under Creative Commons Attribution 4.0 International (CC BY 4.0). `LICENSE` retains the verbatim CC BY 4.0 legal code obtained from [Creative Commons](https://creativecommons.org/licenses/by/4.0/legalcode.txt) and is embedded unchanged in the executable, accessible through `radio places --licenses` in text or JSON.

`provenance.json` records exact upstream URLs, upstream SHA-256 hashes, and derived asset SHA-256 hashes. `coverage-manifest.json` audits all 257 CLDR country/territory codes from `assets/countries/cldr-48.2.0`, reporting covered place and capital counts for 244 territories and explicit absence reasons for the 13 territories not represented as municipalities in `cities15000` (`AC`, `AQ`, `BV`, `CP`, `CQ`, `DG`, `EA`, `HM`, `IC`, `IO`, `TA`, `TK`, `UM`). Runtime parsing and matching live in `sigy-service::discovery::places`; there is no build-time or runtime network fetch.

## Inclusion rule

For each of the 257 CLDR country/territory codes:

- Every GeoNames `cities15000` entry with feature code `PPLC` (capital of a political entity) or `PPLG` (seat of government of a political entity).
- Every GeoNames `cities15000` entry with population >= 250,000.
- The top 2 entries per territory ordered by `(population desc, geonameid asc)`.

This produces 2,639 places with stable `geonames:<id>` identities, WGS84 latitude/longitude coordinates, primary names, `admin1` subdivision labels, and non-historic, non-colloquial localized names and alternate aliases across the eight bundled locales (`en`, `fr`, `es`, `ar`, `hi`, `zh`, `pt`, `sw`). Inclusion is a geographic naming reference only; it asserts neither sovereignty, complete city or metropolitan coverage, Radio Browser availability, nor broadcast reception range.

## Matching and proximity contract

Matching shares `discovery::normalization::canonical_key` and the pinned Unicode 17.0 full case-folding table from `assets/countries/cldr-48.2.0/CaseFolding.txt`. Scripts and diacritics remain distinct; there is no silent accent stripping or transliteration. An explicit `geonames:<id>` query resolves directly by ID. Name queries search primary names, localized display labels, and alternate aliases across all bundled locales, computing the full candidate set before 16-entry paging. Multiple matches require an explicit place ID selection before station search.

Radius filtering over cached Radio Browser stations uses `sigy_core::geo::LonLat::angular_distance` scaled by the declared spherical mean Earth radius (`6371.0088 km`), inclusive up to the requested integer kilometer radius (`1..=20000 km`). Directory coordinates are approximate metadata supplied by Radio Browser and are not transmitter, studio, or audience locations. Stations without coordinates are excluded from radius filtering and counted explicitly in `missing_coordinates_count`, remaining discoverable through country or text filters.
