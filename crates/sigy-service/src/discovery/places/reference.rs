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
