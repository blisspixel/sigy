//! Bounded parsing of pinned `GeoNames` CC BY 4.0 place assets.

use std::{collections::BTreeMap, sync::OnceLock};

use serde::Deserialize;

use super::{MatchReason, Place, validate_text};
use crate::{Error, Result, discovery::countries};

const PLACES_RAW: &str =
    include_str!("../../../../../assets/places/geonames-2026-12-08/places.json");
const MAX_PLACES_BYTES: usize = 1024 * 1024;
const MAX_PLACES_ENTRIES: usize = 4096;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlace {
    id: String,
    name: String,
    country: String,
    admin1: String,
    kind: String,
    lat: f64,
    lon: f64,
    labels: BTreeMap<String, String>,
    aliases: Vec<[String; 2]>,
}

#[derive(Debug)]
struct Alias {
    key: String,
    label: String,
    locale: Option<String>,
}

#[derive(Debug)]
struct Entry {
    id: String,
    name: String,
    country: String,
    admin1: String,
    kind: String,
    lat: f64,
    lon: f64,
    labels: BTreeMap<String, String>,
    aliases: Vec<Alias>,
}

#[derive(Debug)]
pub(super) struct Reference {
    entries: Vec<Entry>,
    by_id: BTreeMap<String, usize>,
}

pub(super) fn get() -> Result<&'static Reference> {
    static REFERENCE: OnceLock<Result<Reference>> = OnceLock::new();
    REFERENCE
        .get_or_init(load)
        .as_ref()
        .map_err(|_| Error::InvalidInput("bundled place reference"))
}

fn valid_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("geonames:") else {
        return false;
    };
    !rest.is_empty() && rest.len() <= 16 && rest.bytes().all(|b| b.is_ascii_digit())
}

fn load() -> Result<Reference> {
    if PLACES_RAW.len() > MAX_PLACES_BYTES {
        return Err(Error::InvalidInput("place reference exceeds 1 MiB"));
    }
    let raw: Vec<RawPlace> = serde_json::from_str(PLACES_RAW)?;
    if raw.is_empty() || raw.len() > MAX_PLACES_ENTRIES {
        return Err(Error::InvalidInput("place reference entry count"));
    }
    let mut entries = Vec::with_capacity(raw.len());
    let mut by_id = BTreeMap::new();
    for item in raw {
        if !valid_id(&item.id)
            || item.country.len() != 2
            || !item.country.bytes().all(|b| b.is_ascii_uppercase())
            || !item.lat.is_finite()
            || !item.lon.is_finite()
            || !(-90.0..=90.0).contains(&item.lat)
            || !(-180.0..=180.0).contains(&item.lon)
        {
            return Err(Error::InvalidInput("place reference record"));
        }
        validate_text(&item.name, 128)?;
        validate_text(&item.admin1, 128)?;
        validate_text(&item.kind, 16)?;
        let mut seen = BTreeMap::new();
        insert_alias(&mut seen, &item.name, None)?;
        for (locale, label) in &item.labels {
            validate_text(locale, 16)?;
            validate_text(label, 128)?;
            insert_alias(&mut seen, label, Some(locale))?;
        }
        for [locale, label] in &item.aliases {
            validate_text(locale, 16)?;
            validate_text(label, 128)?;
            insert_alias(&mut seen, label, Some(locale))?;
        }
        let aliases = seen.into_values().collect::<Vec<_>>();
        if aliases.len() > 64 {
            return Err(Error::InvalidInput("place alias count"));
        }
        let index = entries.len();
        if by_id.insert(item.id.clone(), index).is_some() {
            return Err(Error::InvalidInput("duplicate place identity"));
        }
        entries.push(Entry {
            id: item.id,
            name: item.name,
            country: item.country,
            admin1: item.admin1,
            kind: item.kind,
            lat: item.lat,
            lon: item.lon,
            labels: item.labels,
            aliases,
        });
    }
    Ok(Reference { entries, by_id })
}

fn insert_alias(
    seen: &mut BTreeMap<String, Alias>,
    label: &str,
    locale: Option<&str>,
) -> Result<()> {
    let key = countries::fold_key(label)?;
    if key.len() > super::KEY_BYTES {
        return Err(Error::InvalidInput("place alias key exceeds 512 bytes"));
    }
    seen.entry(key.clone()).or_insert_with(|| Alias {
        key,
        label: label.to_owned(),
        locale: locale.map(str::to_owned),
    });
    Ok(())
}

impl Reference {
    pub(super) fn lookup(&self, id: &str, locale: &str) -> Option<Place> {
        let index = *self.by_id.get(id)?;
        let entry = self.entries.get(index)?;
        Some(entry.to_place(locale, MatchReason::ExplicitId, None))
    }

    pub(super) fn candidates(
        &self,
        query: &str,
        key: &str,
        country: &str,
        locale: &str,
    ) -> Vec<Place> {
        if valid_id(query) {
            if let Some(index) = self.by_id.get(query)
                && let Some(entry) = self.entries.get(*index)
                && (country.is_empty() || entry.country == country)
            {
                return vec![entry.to_place(locale, MatchReason::ExplicitId, None)];
            }
            return Vec::new();
        }
        let mut exact = Vec::new();
        let mut substring = Vec::new();
        for entry in &self.entries {
            if !country.is_empty() && entry.country != country {
                continue;
            }
            if key.is_empty() {
                substring.push(entry.to_place(locale, MatchReason::ReferenceList, None));
                continue;
            }
            if let Some(alias) = entry.aliases.iter().find(|alias| alias.key == key) {
                exact.push(entry.to_place(locale, MatchReason::NameSubstring, Some(alias)));
            } else if let Some(alias) = entry.aliases.iter().find(|alias| alias.key.contains(key)) {
                substring.push(entry.to_place(locale, MatchReason::NameSubstring, Some(alias)));
            }
        }
        exact.extend(substring);
        exact
    }

    pub(super) fn extract_from_text(
        &self,
        text: &str,
        outlet_country: Option<&str>,
        max_results: usize,
    ) -> Result<Vec<super::PlaceTextMatch>> {
        if text.trim().is_empty() || max_results == 0 {
            return Ok(Vec::new());
        }
        let clipped = clip_to_bytes(text, 262_144);
        let folded = countries::fold_key(clipped)?;
        if folded.is_empty() {
            return Ok(Vec::new());
        }
        let mut by_alias: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (idx, entry) in self.entries.iter().enumerate() {
            for alias in &entry.aliases {
                let script = classify_script(&alias.label);
                if !alias_long_enough(&alias.key, script) {
                    continue;
                }
                if folded.contains(&alias.key) && has_match_in_text(&folded, &alias.key, script) {
                    by_alias.entry(alias.key.clone()).or_default().push(idx);
                }
            }
        }
        Ok(rank_alias_matches(
            &self.entries,
            by_alias,
            outlet_country,
            max_results,
        ))
    }
}

fn clip_to_bytes(raw: &str, max_bytes: usize) -> &str {
    if raw.len() <= max_bytes {
        return raw;
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    &raw[..end]
}

fn rank_alias_matches(
    entries: &[Entry],
    by_alias: BTreeMap<String, Vec<usize>>,
    outlet_country: Option<&str>,
    max_results: usize,
) -> Vec<super::PlaceTextMatch> {
    let mut chosen: BTreeMap<String, super::PlaceTextMatch> = BTreeMap::new();
    for (alias_key, mut indices) in by_alias {
        indices.sort_unstable();
        indices.dedup();
        let ambiguous = indices.len() > 1;
        indices.sort_by(|a, b| {
            rank_key(&entries[*a], outlet_country).cmp(&rank_key(&entries[*b], outlet_country))
        });
        let Some(&best_idx) = indices.first() else {
            continue;
        };
        let entry = &entries[best_idx];
        let matched_label = entry
            .aliases
            .iter()
            .find(|a| a.key == alias_key)
            .map_or_else(|| entry.name.clone(), |a| a.label.clone());
        let matched_script = classify_script(&matched_label).to_owned();
        let country_hit = outlet_country.is_some_and(|cc| cc == entry.country);
        let (basis, confidence_milli) = match (ambiguous, country_hit) {
            (false, true) => ("exact_unique_outlet_country", 920_u16),
            (false, false) => ("exact_unique", 850_u16),
            (true, true) => ("outlet_country_disambiguated", 720_u16),
            (true, false) => ("ambiguous_ranked", 450_u16),
        };
        let candidate = super::PlaceTextMatch {
            place_id: entry.id.clone(),
            place_name: entry.name.clone(),
            country_code: entry.country.clone(),
            lat_e5: crate::discovery::quantize_e5(entry.lat, -90.0..=90.0).unwrap_or(0),
            lon_e5: crate::discovery::quantize_e5(entry.lon, -180.0..=180.0).unwrap_or(0),
            matched_text: matched_label,
            matched_script,
            ambiguous,
            disambiguation_basis: basis.to_owned(),
            confidence_milli,
        };
        match chosen.get(&candidate.place_id) {
            Some(prev) if prev.confidence_milli >= candidate.confidence_milli => {}
            _ => {
                chosen.insert(candidate.place_id.clone(), candidate);
            }
        }
    }
    let mut ranked = chosen.into_values().collect::<Vec<_>>();
    ranked.sort_by(|a, b| {
        b.confidence_milli
            .cmp(&a.confidence_milli)
            .then_with(|| a.place_id.cmp(&b.place_id))
    });
    ranked.truncate(max_results);
    ranked
}

fn rank_key<'a>(entry: &'a Entry, outlet_country: Option<&'a str>) -> (u8, u8, &'a str) {
    let country_rank = u8::from(outlet_country != Some(entry.country.as_str()));
    let feature_rank = match entry.kind.as_str() {
        "PPLC" => 0,
        "PPLA" => 1,
        "PPLA2" => 2,
        "PPL" => 3,
        _ => 4,
    };
    (country_rank, feature_rank, entry.id.as_str())
}

fn classify_script(label: &str) -> &'static str {
    for ch in label.chars() {
        if !ch.is_alphabetic() {
            continue;
        }
        let cp = ch as u32;
        return match cp {
            0x4E00..=0x9FFF | 0x3040..=0x30FF | 0xAC00..=0xD7AF => "cjk",
            0x0600..=0x06FF | 0x0750..=0x077F => "arabic",
            0x0900..=0x097F => "devanagari",
            0x0400..=0x052F => "cyrillic",
            0x0370..=0x03FF => "greek",
            _ if ch.is_ascii_alphabetic() || (0x00C0..=0x024F).contains(&cp) => "latin",
            _ => "other",
        };
    }
    "other"
}

fn alias_long_enough(key: &str, script: &str) -> bool {
    let chars = key.chars().count();
    match script {
        "cjk" => chars >= 2,
        "latin" => chars >= 4,
        _ => chars >= 3,
    }
}

fn is_token_interior(ch: char) -> bool {
    ch.is_alphanumeric()
        || matches!(
            ch as u32,
            0x0300..=0x036F
                | 0x064B..=0x065F
                | 0x0670
                | 0x0900..=0x0903
                | 0x093A..=0x094F
                | 0x0951..=0x0957
                | 0x0962..=0x0963
        )
}

fn has_match_in_text(folded_text: &str, needle: &str, script: &str) -> bool {
    if script == "cjk" {
        return folded_text.contains(needle);
    }
    for (idx, _) in folded_text.match_indices(needle) {
        let before_ok = folded_text[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !is_token_interior(c));
        let after_ok = folded_text[idx + needle.len()..]
            .chars()
            .next()
            .is_none_or(|c| !is_token_interior(c));
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

impl Entry {
    fn to_place(&self, locale: &str, reason: MatchReason, matched: Option<&Alias>) -> Place {
        let english = self.labels.get("en").unwrap_or(&self.name);
        let display = self.labels.get(locale).unwrap_or(english);
        Place {
            id: self.id.clone(),
            name: display.clone(),
            english_name: english.clone(),
            country_code: self.country.clone(),
            admin1: self.admin1.clone(),
            feature_code: self.kind.clone(),
            latitude: self.lat,
            longitude: self.lon,
            match_reason: reason,
            matched_alias: matched.map(|alias| alias.label.clone()),
            matched_locale: matched.and_then(|alias| alias.locale.clone()),
        }
    }
}
