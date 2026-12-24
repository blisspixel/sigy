//! Offline multi-script news text geotagging and cross-source corroboration (#13 Phase 2).

use std::collections::{BTreeMap, HashSet};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::super::{Store, validate_key};
use crate::{
    Error, Result,
    discovery::{countries, places::extract_places_from_text},
    monitor::term_matches,
    news::{
        AudioCorroborationRef, CrossSourceCorroborationReport, NewsCorroborationRef,
        NewsGeoInferenceView, NewsGeoOrigin,
    },
};

const MAX_GEOTAG_RESULTS: usize = 16;
const MAX_CORROBORATE_HOURS: u32 = 168;
const MAX_CORROBORATE_REFS: usize = 100;
const HOUR_MS: i64 = 3_600_000;

/// Apply schema v67 migration (`news_item_geo_inferences` and widened `'place'` anomaly check).
///
/// # Errors
/// Fails closed if SQL execution, integrity, or foreign-key checks fail.
pub(in crate::storage) fn migrate_067(transaction: &Transaction<'_>) -> Result<()> {
    transaction.execute_batch(include_str!("../067-news-geotag-and-corroboration.sql"))?;
    let violations: i64 =
        transaction.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Idempotent v67 -> v66 downgrade for migration and rollback tests.
#[cfg(test)]
pub(crate) fn revert_067_for_tests(connection: &Connection) -> Result<()> {
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'news_item_geo_inferences')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(());
    }
    connection.execute_batch(
        "DROP TRIGGER IF EXISTS news_item_geo_inferences_retained;
         DROP TRIGGER IF EXISTS news_item_geo_inferences_no_update;
         DROP INDEX IF EXISTS idx_news_geo_country_place;
         DROP TABLE IF EXISTS news_item_geo_inferences;
         DROP TRIGGER IF EXISTS news_outlier_signals_retained;
         DELETE FROM news_outlier_signals WHERE subject_kind = 'place';
         ALTER TABLE news_outlier_signals RENAME TO news_outlier_signals_v67;
         CREATE TABLE news_outlier_signals (
             id TEXT PRIMARY KEY NOT NULL CHECK(
                 length(id) BETWEEN 1 AND 128 AND id NOT GLOB '*[^A-Za-z0-9_.:-]*'
             ),
             subject_kind TEXT NOT NULL CHECK(
                 subject_kind IN ('news_item', 'source_window', 'topic')
             ),
             subject_id TEXT NOT NULL CHECK(length(subject_id) BETWEEN 1 AND 256),
             baseline_days INTEGER NOT NULL CHECK(baseline_days = 28),
             baseline_count INTEGER NOT NULL CHECK(baseline_count >= 0),
             observed_count INTEGER NOT NULL CHECK(observed_count >= 0),
             outlier_score_milli INTEGER NOT NULL CHECK(outlier_score_milli >= 0),
             signals_fired_json TEXT NOT NULL CHECK(
                 json_valid(signals_fired_json) AND length(CAST(signals_fired_json AS BLOB)) BETWEEN 2 AND 4096
             ),
             provenance TEXT NOT NULL CHECK(length(provenance) BETWEEN 1 AND 512),
             status TEXT NOT NULL DEFAULT 'unverified' CHECK(status = 'unverified'),
             created_ms INTEGER NOT NULL CHECK(created_ms >= 0)
         ) STRICT;
         INSERT INTO news_outlier_signals(
             id, subject_kind, subject_id, baseline_days, baseline_count,
             observed_count, outlier_score_milli, signals_fired_json, provenance,
             status, created_ms
         )
         SELECT
             id, subject_kind, subject_id, baseline_days, baseline_count,
             observed_count, outlier_score_milli, signals_fired_json, provenance,
             status, created_ms
         FROM news_outlier_signals_v67;
         DROP TABLE news_outlier_signals_v67;
         CREATE TRIGGER news_outlier_signals_retained
         BEFORE DELETE ON news_outlier_signals
         BEGIN
             SELECT RAISE(ABORT, 'news outlier signal is retained');
         END;
         PRAGMA user_version = 66;",
    )?;
    Ok(())
}

impl Store {
    /// Audit v67 geotagging schema invariants at [`Store::open`].
    ///
    /// # Errors
    /// Fails closed if stored geotag inferences violate `text_inferred` origin or confidence bounds.
    pub(crate) fn audit_v67_extensions(&self) -> Result<()> {
        let bad: bool = self.connection.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM news_item_geo_inferences
                WHERE geo_origin != 'text_inferred'
                   OR confidence_milli NOT BETWEEN 0 AND 1000
            )",
            [],
            |row| row.get(0),
        )?;
        if bad {
            return Err(Error::CatalogIntegrity);
        }
        Ok(())
    }

    /// Infer and store offline text-based place tags for an existing news item revision
    /// without ever altering `source_declared` coordinates.
    ///
    /// # Errors
    /// Fails closed if the source, item, or revision is missing or on invalid clocks.
    pub fn geotag_news_item(
        &mut self,
        source_id: &str,
        item_id: &str,
        revision: Option<i64>,
        now_ms: i64,
    ) -> Result<Vec<NewsGeoInferenceView>> {
        validate_key(source_id, "news source ID")?;
        validate_key(item_id, "news item ID")?;
        if now_ms < 0 || revision.is_some_and(|r| r < 1) {
            return Err(Error::InvalidInput("news geotag revision or clock"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (target_rev, outlet_country, combined) =
            load_item_text_for_geotag(&tx, source_id, item_id, revision)?;
        let matches =
            extract_places_from_text(&combined, Some(&outlet_country), MAX_GEOTAG_RESULTS)?;
        for candidate in matches {
            tx.execute(
                "INSERT OR IGNORE INTO news_item_geo_inferences(
                    source_id, item_id, item_revision, place_id, geo_origin,
                    confidence_milli, ambiguous, matched_text, matched_script,
                    disambiguation_basis, lat_e5, lon_e5, place_name, country_code, inferred_ms
                 ) VALUES (?1, ?2, ?3, ?4, 'text_inferred', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    source_id,
                    item_id,
                    target_rev,
                    candidate.place_id,
                    i64::from(candidate.confidence_milli),
                    i64::from(candidate.ambiguous),
                    candidate.matched_text,
                    candidate.matched_script,
                    candidate.disambiguation_basis,
                    i64::from(candidate.lat_e5),
                    i64::from(candidate.lon_e5),
                    candidate.place_name,
                    candidate.country_code,
                    now_ms,
                ],
            )?;
        }
        let rows = query_geo_inferences(&tx, source_id, item_id, target_rev)?;
        tx.commit()?;
        Ok(rows)
    }

    /// List stored `text_inferred` place candidates for a news item revision read-only.
    ///
    /// # Errors
    /// Fails closed when the news item or requested revision does not exist.
    pub fn list_news_geo_inferences(
        &self,
        source_id: &str,
        item_id: &str,
        revision: Option<i64>,
    ) -> Result<Vec<NewsGeoInferenceView>> {
        validate_key(source_id, "news source ID")?;
        validate_key(item_id, "news item ID")?;
        if revision.is_some_and(|r| r < 1) {
            return Err(Error::InvalidInput("news revision must be >= 1"));
        }
        let target_rev = resolve_item_revision(&self.connection, source_id, item_id, revision)?;
        query_geo_inferences(&self.connection, source_id, item_id, target_rev)
    }

    /// Propose unresolved cross-source links matching `term` across stored news items and
    /// radio/podcast transcripts/translations inside a bounded UTC window.
    ///
    /// Syndicated news copies collapse onto shared `repetition_group` values so repetition counts
    /// once, independence stays `"unknown"`, and status stays `"unresolved"`.
    ///
    /// # Errors
    /// Rejects invalid terms, windows outside `1..=168` hours, invalid country codes, or negative clocks.
    pub fn corroborate_cross_source(
        &self,
        term: &str,
        place_filter: Option<&str>,
        country_filter: Option<&str>,
        window_hours: u32,
        now_ms: i64,
    ) -> Result<CrossSourceCorroborationReport> {
        let trimmed_term = term.trim();
        if trimmed_term.is_empty()
            || trimmed_term.len() > 200
            || trimmed_term.chars().any(char::is_control)
            || !(1..=MAX_CORROBORATE_HOURS).contains(&window_hours)
            || now_ms < 0
        {
            return Err(Error::InvalidInput("corroboration query bounds"));
        }
        let norm_place = place_filter
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
        if norm_place
            .as_deref()
            .is_some_and(|p| p.len() > 128 || p.chars().any(char::is_control))
        {
            return Err(Error::InvalidInput("corroboration place filter"));
        }
        let norm_country = match country_filter.map(str::trim).filter(|c| !c.is_empty()) {
            Some(c) => Some(countries::resolve(c)?),
            None => None,
        };
        let window_start = now_ms.saturating_sub(i64::from(window_hours).saturating_mul(HOUR_MS));
        let news_matches = query_corroborating_news(
            &self.connection,
            trimmed_term,
            norm_place.as_deref(),
            norm_country.as_deref(),
            window_start,
            now_ms,
        )?;
        let audio_matches = query_corroborating_audio(
            &self.connection,
            trimmed_term,
            norm_place.as_deref(),
            norm_country.as_deref(),
            window_start,
            now_ms,
        )?;
        let distinct_groups = news_matches
            .iter()
            .map(|n| n.repetition_group.as_str())
            .collect::<HashSet<_>>()
            .len();
        let station_count = audio_matches
            .iter()
            .map(|a| a.source_revision.as_str())
            .collect::<HashSet<_>>()
            .len();
        let outlet_count = news_matches.len();
        let mut summary = format!(
            "{outlet_count} outlet item(s) ({distinct_groups} distinct group(s)) + {station_count} station(s) mention '{trimmed_term}'"
        );
        if let Some(near) = norm_place.as_deref().or(norm_country.as_deref()) {
            summary.push_str(" near ");
            summary.push_str(near);
        }
        Ok(CrossSourceCorroborationReport {
            term: trimmed_term.to_owned(),
            place_filter: norm_place,
            country_filter: norm_country,
            window_hours,
            status: "unresolved".to_owned(),
            independence: "unknown".to_owned(),
            outlet_count,
            distinct_repetition_group_count: distinct_groups,
            station_count,
            summary,
            news_matches,
            audio_matches,
        })
    }
}

fn resolve_item_revision(
    conn: &Connection,
    source_id: &str,
    item_id: &str,
    revision: Option<i64>,
) -> Result<i64> {
    let target_rev: i64 = match revision {
        Some(rev) => {
            let exists: bool = conn.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM news_item_revisions
                    WHERE source_id = ?1 AND item_id = ?2 AND revision = ?3
                )",
                params![source_id, item_id, rev],
                |row| row.get(0),
            )?;
            if !exists {
                return Err(Error::NotFound);
            }
            rev
        }
        None => conn
            .query_row(
                "SELECT latest_revision FROM news_items WHERE source_id = ?1 AND item_id = ?2",
                params![source_id, item_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound)?,
    };
    Ok(target_rev)
}

fn load_item_text_for_geotag(
    tx: &Transaction<'_>,
    source_id: &str,
    item_id: &str,
    revision: Option<i64>,
) -> Result<(i64, String, String)> {
    let target_rev = resolve_item_revision(tx, source_id, item_id, revision)?;
    let (outlet_country, title, summary, body): (String, Option<String>, String, String) = tx
        .query_row(
            "SELECT s.country_code, r.title, r.summary_text, r.body_text
             FROM news_sources s
             JOIN news_item_revisions r
               ON r.source_id = s.id AND r.item_id = ?2 AND r.revision = ?3
             WHERE s.id = ?1",
            params![source_id, item_id, target_rev],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
    let mut parts = Vec::new();
    if let Some(t) = title.as_deref().filter(|s| !s.trim().is_empty()) {
        parts.push(t.to_owned());
    }
    if !summary.trim().is_empty() {
        parts.push(summary);
    }
    if !body.trim().is_empty() {
        parts.push(body);
    }
    let mut tr_stmt = tx.prepare(
        "SELECT translated_title, translated_summary, translated_body
         FROM news_item_translations
         WHERE source_id = ?1 AND item_id = ?2 AND item_revision = ?3 AND state = 'translated'",
    )?;
    let tr_rows = tr_stmt.query_map(params![source_id, item_id, target_rev], |row| {
        Ok((
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    for row in tr_rows {
        let (tt, ts, tb) = row?;
        for seg in [tt, ts, tb].into_iter().flatten() {
            if !seg.trim().is_empty() {
                parts.push(seg);
            }
        }
    }
    Ok((target_rev, outlet_country, parts.join(" \n ")))
}

fn query_geo_inferences(
    conn: &Connection,
    source_id: &str,
    item_id: &str,
    item_revision: i64,
) -> Result<Vec<NewsGeoInferenceView>> {
    let mut stmt = conn.prepare(
        "SELECT source_id, item_id, item_revision, place_id, geo_origin, confidence_milli,
                ambiguous, matched_text, matched_script, disambiguation_basis,
                lat_e5, lon_e5, place_name, country_code, inferred_ms
         FROM news_item_geo_inferences
         WHERE source_id = ?1 AND item_id = ?2 AND item_revision = ?3
         ORDER BY confidence_milli DESC, place_id ASC
         LIMIT 64",
    )?;
    let rows = stmt.query_map(params![source_id, item_id, item_revision], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, String>(7)?,
            row.get::<_, String>(8)?,
            row.get::<_, String>(9)?,
            row.get::<_, i64>(10)?,
            row.get::<_, i64>(11)?,
            row.get::<_, String>(12)?,
            row.get::<_, String>(13)?,
            row.get::<_, i64>(14)?,
        ))
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|r| {
            Ok(NewsGeoInferenceView {
                source_id: r.0,
                item_id: r.1,
                item_revision: r.2,
                place_id: r.3,
                geo_origin: NewsGeoOrigin::parse(&r.4)?,
                confidence_milli: u16::try_from(r.5).map_err(|_| Error::CatalogIntegrity)?,
                ambiguous: match r.6 {
                    0 => false,
                    1 => true,
                    _ => return Err(Error::CatalogIntegrity),
                },
                matched_text: r.7,
                matched_script: r.8,
                disambiguation_basis: r.9,
                lat_e5: i32::try_from(r.10).map_err(|_| Error::CatalogIntegrity)?,
                lon_e5: i32::try_from(r.11).map_err(|_| Error::CatalogIntegrity)?,
                place_name: r.12,
                country_code: r.13,
                inferred_ms: r.14,
            })
        })
        .collect()
}

struct GeoTagRow {
    place_id: String,
    place_name: String,
    country_code: String,
    matched_text: String,
}

fn load_geo_map(conn: &Connection) -> Result<BTreeMap<(String, String, i64), Vec<GeoTagRow>>> {
    let mut stmt = conn.prepare(
        "SELECT source_id, item_id, item_revision, place_id, place_name, country_code, matched_text
         FROM news_item_geo_inferences
         ORDER BY confidence_milli DESC, place_id ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            GeoTagRow {
                place_id: row.get(3)?,
                place_name: row.get(4)?,
                country_code: row.get(5)?,
                matched_text: row.get(6)?,
            },
        ))
    })?;
    let mut map: BTreeMap<(String, String, i64), Vec<GeoTagRow>> = BTreeMap::new();
    for row in rows {
        let (sid, iid, rev, tag) = row?;
        map.entry((sid, iid, rev)).or_default().push(tag);
    }
    Ok(map)
}

fn load_news_translation_texts(
    conn: &Connection,
) -> Result<BTreeMap<(String, String, i64), Vec<String>>> {
    let mut stmt = conn.prepare(
        "SELECT source_id, item_id, item_revision,
                COALESCE(translated_title, '') || ' ' || COALESCE(translated_summary, '') || ' ' || COALESCE(translated_body, '')
         FROM news_item_translations
         WHERE state = 'translated'",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut map: BTreeMap<(String, String, i64), Vec<String>> = BTreeMap::new();
    for row in rows {
        let (sid, iid, rev, txt) = row?;
        map.entry((sid, iid, rev)).or_default().push(txt);
    }
    Ok(map)
}

fn query_corroborating_news(
    conn: &Connection,
    term: &str,
    place_filter: Option<&str>,
    country_filter: Option<&str>,
    window_start: i64,
    window_end: i64,
) -> Result<Vec<NewsCorroborationRef>> {
    let geo_map = load_geo_map(conn)?;
    let trans_map = load_news_translation_texts(conn)?;
    let mut stmt = conn.prepare(
        "SELECT s.id, s.name, i.item_id, r.revision, r.repetition_group, s.country_code,
                r.city, COALESCE(r.published_ms, r.fetched_ms) AS obs_ms,
                COALESCE(r.title, '') || ' ' || r.summary_text || ' ' || r.body_text
         FROM news_items i
         JOIN news_sources s ON s.id = i.source_id
         JOIN news_item_revisions r
           ON r.source_id = i.source_id AND r.item_id = i.item_id AND r.revision = i.latest_revision
         WHERE COALESCE(r.published_ms, r.fetched_ms) BETWEEN ?1 AND ?2
         ORDER BY obs_ms DESC, s.id ASC, i.item_id ASC
         LIMIT 1000",
    )?;
    let rows = stmt.query_map(params![window_start, window_end], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, i64>(7)?,
            row.get::<_, String>(8)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (sid, sname, iid, rev, rep_group, src_cc, city, obs_ms, base_text) = row?;
        let key = (sid.clone(), iid.clone(), rev);
        let tags = geo_map.get(&key);
        if let Some(cc) = country_filter {
            let tag_cc = tags.is_some_and(|list| list.iter().any(|t| t.country_code == cc));
            if src_cc != cc && !tag_cc {
                continue;
            }
        }
        let mut matched_place: Option<String> = None;
        let mut matched_country = src_cc.clone();
        let mut geo_origin = NewsGeoOrigin::SourceDeclared;
        if let Some(pf) = place_filter {
            if let Some(hit) = tags.and_then(|list| {
                list.iter().find(|t| {
                    country_filter.is_none_or(|cc| t.country_code == cc)
                        && (t.place_id == pf
                            || term_matches(pf, &t.place_name)
                            || term_matches(pf, &t.matched_text))
                })
            }) {
                matched_place = Some(hit.place_id.clone());
                matched_country.clone_from(&hit.country_code);
                geo_origin = NewsGeoOrigin::TextInferred;
            } else if country_filter.is_none_or(|cc| src_cc == cc)
                && city.as_deref().is_some_and(|c| term_matches(pf, c))
            {
                matched_place = None;
            } else {
                continue;
            }
        } else if let Some(first_tag) = tags.and_then(|list| {
            list.iter()
                .find(|t| country_filter.is_none_or(|cc| t.country_code == cc))
        }) {
            matched_place = Some(first_tag.place_id.clone());
            matched_country.clone_from(&first_tag.country_code);
            geo_origin = NewsGeoOrigin::TextInferred;
        }
        let matched_text = find_matching_excerpt(term, &base_text, trans_map.get(&key));
        let Some(excerpt) = matched_text else {
            continue;
        };
        out.push(NewsCorroborationRef {
            source_id: sid,
            source_name: sname,
            item_id: iid,
            revision: rev,
            repetition_group: rep_group,
            country_code: matched_country,
            place_id: matched_place,
            geo_origin,
            observed_ms: obs_ms,
            matched_excerpt: excerpt,
        });
        if out.len() >= MAX_CORROBORATE_REFS {
            break;
        }
    }
    Ok(out)
}

fn find_matching_excerpt(
    term: &str,
    base_text: &str,
    translations: Option<&Vec<String>>,
) -> Option<String> {
    if term_matches(term, base_text) {
        return Some(clip_excerpt(base_text, 240));
    }
    if let Some(list) = translations {
        for tr in list {
            if term_matches(term, tr) {
                return Some(clip_excerpt(tr, 240));
            }
        }
    }
    None
}

fn query_corroborating_audio(
    conn: &Connection,
    term: &str,
    place_filter: Option<&str>,
    country_filter: Option<&str>,
    window_start: i64,
    window_end: i64,
) -> Result<Vec<AudioCorroborationRef>> {
    let mut stmt = conn.prepare(
        "SELECT cj.id, cj.source_revision, sr.name, t.id, t.revision, c.ordinal,
                c.start_us, c.end_us, ds.country, cj.starts_ms, c.script,
                (SELECT GROUP_CONCAT(COALESCE(tc.english, ''), ' ')
                 FROM translation_cues tc
                 WHERE tc.transcript_id = t.id AND tc.transcript_revision = t.revision
                   AND tc.ordinal = c.ordinal AND tc.state = 'translated')
         FROM transcripts t
         JOIN transcript_cues c ON c.transcript_id = t.id AND c.revision = t.revision
         JOIN capture_jobs cj ON cj.id = t.recording_id
         JOIN source_revisions sr ON sr.id = cj.source_revision
         LEFT JOIN source_directory_links sdl ON sdl.source_revision = sr.id
         LEFT JOIN directory_stations ds ON ds.provider = sdl.provider AND ds.id = sdl.station_id
         WHERE t.outcome = 'text'
           AND t.revision = (SELECT MAX(t2.revision) FROM transcripts t2 WHERE t2.id = t.id)
           AND cj.starts_ms BETWEEN ?1 AND ?2
         ORDER BY cj.starts_ms DESC, t.id ASC, c.ordinal ASC
         LIMIT 1000",
    )?;
    let rows = stmt.query_map(params![window_start, window_end], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, i64>(7)?,
            row.get::<_, Option<String>>(8)?,
            row.get::<_, i64>(9)?,
            row.get::<_, String>(10)?,
            row.get::<_, Option<String>>(11)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (
            rec_id,
            srev,
            sname,
            tid,
            trev,
            ord,
            start_us,
            end_us,
            ds_country,
            obs_ms,
            script,
            eng,
        ) = row?;
        let station_cc = ds_country
            .as_deref()
            .and_then(|c| countries::resolve(c).ok());
        if let Some(cc) = country_filter
            && station_cc.as_deref() != Some(cc)
        {
            continue;
        }
        if let Some(pf) = place_filter
            && !term_matches(pf, &sname)
            && !ds_country.as_deref().is_some_and(|c| term_matches(pf, c))
            && !term_matches(pf, &script)
            && !eng.as_deref().is_some_and(|e| term_matches(pf, e))
        {
            continue;
        }
        let matched = if term_matches(term, &script) {
            Some(clip_excerpt(&script, 240))
        } else {
            eng.as_deref()
                .filter(|e| term_matches(term, e))
                .map(|e| clip_excerpt(e, 240))
        };
        let Some(excerpt) = matched else {
            continue;
        };
        out.push(AudioCorroborationRef {
            recording_id: rec_id,
            source_revision: srev,
            source_name: sname,
            transcript_id: tid,
            transcript_revision: trev,
            cue_ordinal: ord,
            start_us,
            end_us,
            country_code: station_cc,
            observed_ms: obs_ms,
            matched_excerpt: excerpt,
        });
        if out.len() >= MAX_CORROBORATE_REFS {
            break;
        }
    }
    Ok(out)
}

fn clip_excerpt(raw: &str, max_chars: usize) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max_chars)
        .collect()
}
