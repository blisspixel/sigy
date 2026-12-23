//! Offline major-city and capital place discovery. Reference labels never authorize a fetch.

mod reference;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::countries;
use crate::{Error, Result, sources::unsafe_display};

/// Pinned label, inclusion, and Unicode matching contract. A change invalidates cursors.
pub const VERSION: &str = "geonames-2026-12-08-policy-1";
/// SHA-256 of the retained `provenance.json` manifest, including every upstream and derived hash.
pub const SOURCE_HASH: &str = "d6d7a4a7d26abf32e1e00a60469fc238f53cf3dde66c69e143db23a90a45f8e0";
/// Display locales, matching the bundled country reference.
pub const LOCALES: [&str; 8] = countries::LOCALES;
/// Place pages match the 16-entry bound used across discovery.
pub const PAGE_SIZE: usize = 16;
/// Verbatim CC BY 4.0 license embedded with the `GeoNames` place data.
pub const LICENSES: &str = include_str!("../../../../assets/places/geonames-2026-12-08/LICENSE");
const COVERAGE_RAW: &str =
    include_str!("../../../../assets/places/geonames-2026-12-08/coverage-manifest.json");
const QUERY_BYTES: usize = 128;
const KEY_BYTES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchReason {
    ReferenceList,
    ExplicitId,
    NameSubstring,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Place {
    pub id: String,
    pub name: String,
    pub english_name: String,
    pub country_code: String,
    pub admin1: String,
    pub feature_code: String,
    pub latitude: f64,
    pub longitude: f64,
    pub match_reason: MatchReason,
    pub matched_alias: Option<String>,
    pub matched_locale: Option<String>,
}

impl Place {
    #[must_use]
    pub fn lat_e5(&self) -> i32 {
        super::quantize_e5(self.latitude, -90.0..=90.0).unwrap_or(0)
    }

    #[must_use]
    pub fn lon_e5(&self) -> i32 {
        super::quantize_e5(self.longitude, -180.0..=180.0).unwrap_or(0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlacePage {
    pub reference_version: &'static str,
    pub source_hash: &'static str,
    pub requested_locale: String,
    pub display_locale: String,
    pub locale_fallback: bool,
    pub country_filter: String,
    pub query_key: String,
    pub total_candidates: usize,
    pub ambiguous: bool,
    pub entries: Vec<Place>,
    pub next_after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerritoryCoverage {
    pub code: String,
    pub places: u32,
    pub capitals: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absence_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoverageManifest {
    pub dataset_version: String,
    pub cldr_territory_count: usize,
    pub covered_territories: usize,
    pub uncovered_territories: Vec<String>,
    pub total_places: usize,
    pub rejected_source_rows: usize,
    pub inclusion_rule: String,
    pub locales: Vec<String>,
    pub territories: Vec<TerritoryCoverage>,
}

/// Offline place candidate inferred from multilingual article or transcript text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlaceTextMatch {
    pub place_id: String,
    pub place_name: String,
    pub country_code: String,
    pub lat_e5: i32,
    pub lon_e5: i32,
    pub matched_text: String,
    pub matched_script: String,
    pub ambiguous: bool,
    pub disambiguation_basis: String,
    pub confidence_milli: u16,
}

/// Extract bounded offline gazetteer matches across supported scripts without changing
/// any `source_declared` coordinates.
///
/// # Errors
/// Fails closed if `max_results` exceeds bounds, `outlet_country` is invalid, or bundled
/// assets fail integrity validation.
pub(crate) fn extract_places_from_text(
    text: &str,
    outlet_country: Option<&str>,
    max_results: usize,
) -> Result<Vec<PlaceTextMatch>> {
    if !(1..=32).contains(&max_results) {
        return Err(Error::InvalidInput("geotag max_results must be 1 to 32"));
    }
    let normalized_country = match outlet_country.map(str::trim).filter(|c| !c.is_empty()) {
        Some(cc) => Some(normalize_country(cc)?),
        None => None,
    };
    reference::get()?.extract_from_text(text, normalized_country.as_deref(), max_results)
}

/// Inspect a bounded, stable-ID place page offline without opening a library or network socket.
///
/// # Errors
/// Rejects unsafe or oversized queries, invalid country codes, stale cursors, or corrupt data.
pub fn page(query: &str, country: &str, locale: &str, after: Option<&str>) -> Result<PlacePage> {
    validate_text(query, QUERY_BYTES)?;
    validate_text(locale, 32)?;
    let country = normalize_country(country)?;
    let reference = reference::get()?;
    let trimmed = query.trim();
    let key = countries::fold_key(trimmed)?;
    if key.len() > KEY_BYTES {
        return Err(Error::InvalidInput("place query key exceeds 512 bytes"));
    }
    let locale_key = locale.to_ascii_lowercase();
    let display_locale = LOCALES
        .iter()
        .copied()
        .find(|candidate| *candidate == locale_key)
        .unwrap_or("en");
    let candidates = reference.candidates(trimmed, &key, &country, display_locale);
    let scope = scope_hash(&key, &country, &locale_key, display_locale);
    let start = cursor_start(after, &scope, &candidates)?;
    let entries = candidates
        .iter()
        .skip(start)
        .take(PAGE_SIZE)
        .cloned()
        .collect::<Vec<_>>();
    let next_after = if start + entries.len() < candidates.len() {
        entries.last().map(|entry| format!("{scope}:{}", entry.id))
    } else {
        None
    };
    Ok(PlacePage {
        reference_version: VERSION,
        source_hash: SOURCE_HASH,
        requested_locale: locale.to_owned(),
        display_locale: display_locale.to_owned(),
        locale_fallback: locale_key != display_locale,
        country_filter: country,
        query_key: key,
        total_candidates: candidates.len(),
        ambiguous: candidates.len() > 1,
        entries,
        next_after,
    })
}

/// Resolve a query only when it identifies exactly one place across the complete dataset.
///
/// # Errors
/// Refuses unknown or ambiguous names so multiple cities never resolve silently.
pub fn resolve(query: &str, country: &str) -> Result<Place> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidInput("place query must not be empty"));
    }
    let result = page(trimmed, country, "en", None)?;
    if result.total_candidates != 1 {
        return Err(Error::InvalidInput(
            "place name is unknown or ambiguous; use radio places QUERY and select a place ID",
        ));
    }
    result
        .entries
        .into_iter()
        .next()
        .ok_or(Error::InvalidInput("place reference"))
}

/// Look up one place by exact stable `geonames:<id>` identity.
///
/// # Errors
/// Rejects malformed or unlisted place identities.
pub fn lookup(id: &str) -> Result<Place> {
    validate_text(id, 64)?;
    reference::get()?
        .lookup(id, "en")
        .ok_or(Error::InvalidInput("unknown place identity"))
}

/// Return the declared per-territory coverage manifest covering all 257 CLDR codes.
///
/// # Errors
/// Fails closed if the bundled coverage manifest is corrupt.
pub fn coverage() -> Result<CoverageManifest> {
    if COVERAGE_RAW.len() > 128 * 1024 {
        return Err(Error::InvalidInput(
            "place coverage manifest exceeds 128 KiB",
        ));
    }
    let manifest: CoverageManifest = serde_json::from_str(COVERAGE_RAW)?;
    if manifest.dataset_version != VERSION {
        return Err(Error::InvalidInput(
            "place coverage manifest version mismatch",
        ));
    }
    Ok(manifest)
}

fn normalize_country(country: &str) -> Result<String> {
    let trimmed = country.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    countries::resolve(trimmed)
}

pub(super) fn validate_text(value: &str, maximum: usize) -> Result<()> {
    if value.len() > maximum || value.chars().any(unsafe_display) {
        return Err(Error::InvalidInput(
            "place query or locale has unsafe text or exceeds its byte bound",
        ));
    }
    Ok(())
}

fn scope_hash(key: &str, country: &str, locale: &str, display_locale: &str) -> String {
    let mut hash = Sha256::new();
    for field in [VERSION, SOURCE_HASH, key, country, locale, display_locale] {
        hash.update(field.as_bytes());
        hash.update([0]);
    }
    crate::storage::dvr::hex(&hash.finalize())
}

fn cursor_start(after: Option<&str>, scope: &str, candidates: &[Place]) -> Result<usize> {
    let Some(cursor) = after else {
        return Ok(0);
    };
    if cursor.len() > 128 {
        return Err(Error::InvalidInput("place cursor"));
    }
    let Some((prefix, id)) = cursor.split_once(':') else {
        return Err(Error::InvalidInput("place cursor"));
    };
    if prefix != scope {
        return Err(Error::InvalidInput(
            "place cursor belongs to another query, country, locale, or reference",
        ));
    }
    candidates
        .iter()
        .position(|entry| entry.id == id)
        .map(|index| index + 1)
        .ok_or(Error::InvalidInput("place cursor identity"))
}
