use std::{collections::BTreeSet, fs, path::Path};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::*;
use crate::discovery::{GeoRadiusFilter, distance_km};

#[derive(Deserialize)]
struct Provenance {
    version: String,
    license: String,
    derived_files: Vec<FileHash>,
}

#[derive(Deserialize)]
struct FileHash {
    file: String,
    sha256: String,
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(bytes);
    crate::storage::dvr::hex(&hash.finalize())
}

#[test]
fn pinned_place_manifest_hashes_and_cldr_coverage_audit_match() -> Result<()> {
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/places/geonames-2026-12-08");
    let provenance_bytes = fs::read(root.join("provenance.json"))?;
    assert_eq!(sha256_bytes(&provenance_bytes), SOURCE_HASH);
    let provenance: Provenance = serde_json::from_slice(&provenance_bytes)?;
    assert_eq!(provenance.version, VERSION);
    assert_eq!(provenance.license, "CC-BY-4.0");
    for entry in &provenance.derived_files {
        let bytes = fs::read(root.join(&entry.file))?;
        assert_eq!(sha256_bytes(&bytes), entry.sha256, "{}", entry.file);
    }

    let manifest = coverage()?;
    assert_eq!(manifest.cldr_territory_count, 257);
    assert_eq!(manifest.territories.len(), 257);
    assert_eq!(manifest.covered_territories, 244);
    assert_eq!(manifest.uncovered_territories.len(), 13);
    assert_eq!(manifest.total_places, 2639);
    for territory in &manifest.territories {
        if territory.places == 0 {
            assert!(
                territory.absence_note.is_some(),
                "missing absence note for {}",
                territory.code
            );
        } else {
            let first = page("", &territory.code, "en", None)?;
            assert_eq!(
                usize::try_from(territory.places).unwrap_or(0),
                first.total_candidates,
                "coverage mismatch for {}",
                territory.code
            );
        }
    }
    assert!(LICENSES.contains("Attribution 4.0 International"));
    Ok(())
}

#[test]
fn multilingual_aliases_ambiguity_and_explicit_id_resolution_work_offline() -> Result<()> {
    // Ambiguous across countries (London GB vs London CA) and even inside GB due to
    // cross-locale French alias ("District londonien d'Islington").
    let london = page("London", "", "en", None)?;
    assert!(london.ambiguous);
    assert!(london.total_candidates >= 2);
    assert!(resolve("London", "").is_err());
    assert!(resolve("London", "GB").is_err());

    // Scoped by country when unique, or explicit GeoNames ID, resolves unambiguously.
    let london_ca = resolve("London", "CA")?;
    assert_eq!(london_ca.id, "geonames:6058560");
    assert_eq!(london_ca.country_code, "CA");
    assert_eq!(london_ca.admin1, "Ontario");

    let nairobi = resolve("Nairobi", "KE")?;
    assert_eq!(nairobi.id, "geonames:184745");
    assert_eq!(nairobi.country_code, "KE");

    let london_gb = resolve("geonames:2643743", "")?;
    assert_eq!(london_gb.id, "geonames:2643743");
    assert_eq!(london_gb.country_code, "GB");
    assert_eq!(london_gb.admin1, "England");
    assert_eq!(london_gb.match_reason, MatchReason::ExplicitId);

    // Multilingual script search: Arabic, Chinese (Traditional and Simplified), Hindi, accented French, canonical equivalence.
    let cairo_ar = page("القاهرة", "", "ar", None)?;
    assert!(cairo_ar.entries.iter().any(|p| p.id == "geonames:360630"));
    let tokyo_zh = page("東京", "", "zh", None)?;
    assert!(tokyo_zh.entries.iter().any(|p| p.id == "geonames:1850147"));
    let beijing_zh = page("北京", "", "zh", None)?;
    assert!(
        beijing_zh
            .entries
            .iter()
            .any(|p| p.id == "geonames:1816670")
    );
    let tokyo_hi = page("टोक्यो", "", "hi", None)?;
    assert!(tokyo_hi.entries.iter().any(|p| p.id == "geonames:1850147"));
    let composed = page("Montréal", "CA", "fr", None)?;
    let decomposed = page("Montre\u{0301}al", "CA", "fr", None)?;
    assert_eq!(composed.entries, decomposed.entries);
    assert_eq!(composed.total_candidates, 1);
    assert_eq!(composed.entries[0].id, "geonames:6077243");

    // Unavailable locale falls back explicitly to en.
    let fallback = page("Tokyo", "JP", "fr-CA", None)?;
    assert!(fallback.locale_fallback);
    assert_eq!(fallback.display_locale, "en");

    // Unsafe input rejected.
    assert!(page("Paris\u{202e}", "", "en", None).is_err());
    assert!(page("Paris\n", "", "en", None).is_err());
    Ok(())
}

#[test]
fn place_cursors_are_scope_bound_and_cover_every_candidate() -> Result<()> {
    let mut after = None;
    let mut ids = BTreeSet::new();
    let mut pages = 0usize;
    let mut total;
    loop {
        let current = page("", "CA", "en", after.as_deref())?;
        total = current.total_candidates;
        pages += 1;
        for entry in &current.entries {
            assert!(ids.insert(entry.id.clone()));
        }
        if current.next_after.is_none() {
            break;
        }
        after = current.next_after;
    }
    assert_eq!(ids.len(), total);
    assert!(pages >= 2);

    // Cross-query and cross-country cursor reuse fails closed.
    let first = page("", "CA", "en", None)?;
    let cursor = first.next_after.as_deref().ok_or(Error::NotFound)?;
    assert!(page("", "US", "en", Some(cursor)).is_err());
    assert!(page("London", "CA", "en", Some(cursor)).is_err());
    assert!(page("", "CA", "fr", Some(cursor)).is_err());
    Ok(())
}

#[test]
fn spherical_radius_handles_antimeridian_poles_and_exact_bounds() -> Result<()> {
    // Antimeridian: 179.9E to -179.9W at equator is ~22.24 km.
    let near_date_line = GeoRadiusFilter::from_degrees(0.0, 179.9, 50, None, None)?;
    let (min_lat, max_lat, lon_box) = near_date_line.bounding_box();
    assert!(min_lat < 0.0 && max_lat > 0.0);
    assert!(
        lon_box.is_none(),
        "antimeridian skips naive longitude SQL box"
    );
    assert!(near_date_line.contains(0.0, -179.9));
    assert!(!near_date_line.contains(0.0, -178.0));

    // North pole: longitude prefilter skipped, exact distance handles all longitudes.
    let north_pole = GeoRadiusFilter::from_degrees(89.5, 0.0, 200, None, None)?;
    assert!(north_pole.bounding_box().2.is_none());
    assert!(north_pole.contains(89.5, 180.0));
    assert!(!north_pole.contains(85.0, 0.0));

    // Identical point and antipode checks.
    assert_eq!(distance_km(48.8566, 2.3522, 48.8566, 2.3522), Some(0.0));
    let antipode = distance_km(0.0, 0.0, 0.0, 180.0).ok_or(Error::NotFound)?;
    assert!(
        (antipode - std::f64::consts::PI * crate::discovery::EARTH_MEAN_RADIUS_KM).abs() < 1e-6
    );

    // Invalid coordinates and radius bounds rejected.
    assert!(GeoRadiusFilter::from_degrees(91.0, 0.0, 10, None, None).is_err());
    assert!(GeoRadiusFilter::from_degrees(0.0, 181.0, 10, None, None).is_err());
    assert!(GeoRadiusFilter::from_degrees(0.0, 0.0, 0, None, None).is_err());
    assert!(GeoRadiusFilter::from_degrees(0.0, 0.0, 20_001, None, None).is_err());
    assert!(GeoRadiusFilter::from_degrees(f64::NAN, 0.0, 10, None, None).is_err());
    Ok(())
}
