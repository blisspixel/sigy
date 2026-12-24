//! Opt-in isolated anomaly lens over news streams (OFF by default, never coupled to claims).

use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::Store;
use crate::{Error, Result, monitor::term_matches};

#[cfg(test)]
mod tests;

const DAY_MS: i64 = 86_400_000;
const BASELINE_DAYS: u32 = 28;
const MAX_KEYWORDS: usize = 16;
const MAX_SIGNALS_LIST: u32 = 100;

/// Opt-in configuration state for the anomaly lens (always defaults to `enabled: false`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnomalyLensStatus {
    pub enabled: bool,
    pub updated_ms: i64,
}

/// One transparent statistical outlier signal produced only when the opt-in lens is enabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnomalySignalView {
    pub id: String,
    pub subject_kind: String,
    pub subject_id: String,
    pub baseline_days: u32,
    pub baseline_count: u64,
    pub observed_count: u64,
    pub outlier_score_milli: u64,
    pub signals_fired: Vec<String>,
    pub provenance: String,
    pub status: String,
    pub created_ms: i64,
}

/// Snapshot returned by `Operation::Anomaly`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnomalySnapshot {
    pub status: AnomalyLensStatus,
    pub signals: Vec<AnomalySignalView>,
}

impl Store {
    /// Read current opt-in anomaly lens switch state.
    ///
    /// # Errors
    /// Fails closed on catalog corruption.
    pub fn anomaly_status(&self) -> Result<AnomalyLensStatus> {
        load_status(&self.connection)
    }

    /// Explicitly enable or disable the isolated anomaly lens.
    ///
    /// # Errors
    /// Refuses negative clocks or corrupt config rows.
    pub fn set_anomaly_enabled(&mut self, enabled: bool, now_ms: i64) -> Result<AnomalyLensStatus> {
        if now_ms < 0 {
            return Err(Error::InvalidInput("clock"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE news_outlier_lens_config SET enabled = ?1, updated_ms = ?2 WHERE id = 1",
            params![i64::from(enabled), now_ms],
        )?;
        let status = load_status(&tx)?;
        tx.commit()?;
        Ok(status)
    }

    /// List recorded unverified anomaly signals newest first.
    ///
    /// # Errors
    /// Rejects out-of-range limits or corrupt rows.
    pub fn list_anomaly_signals(&self, limit: u32) -> Result<AnomalySnapshot> {
        if !(1..=MAX_SIGNALS_LIST).contains(&limit) {
            return Err(Error::InvalidInput("anomaly signal list limit"));
        }
        Ok(AnomalySnapshot {
            status: load_status(&self.connection)?,
            signals: load_signals(&self.connection, limit)?,
        })
    }

    /// Evaluate keyword and trailing 28-day baseline frequency outliers over stored news items.
    ///
    /// Never reads or writes `claims*` tables, fails closed when the opt-in lens is OFF,
    /// and always records `status = "unverified"` with the explicit baseline denominator.
    ///
    /// # Errors
    /// Refuses evaluation when the opt-in lens is OFF or when keywords exceed bounds.
    pub fn evaluate_news_anomalies(
        &mut self,
        keywords: &[String],
        now_ms: i64,
    ) -> Result<AnomalySnapshot> {
        if now_ms < 0 || keywords.is_empty() || keywords.len() > MAX_KEYWORDS {
            return Err(Error::InvalidInput("anomaly evaluation bounds"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let status = load_status(&tx)?;
        if !status.enabled {
            return Err(Error::InvalidInput(
                "anomaly lens is disabled; enable explicitly",
            ));
        }
        let items = load_news_window(&tx, now_ms)?;
        let next_seq = next_signal_seq(&tx)?;
        let recent_start = now_ms.saturating_sub(DAY_MS);
        let baseline_start = now_ms.saturating_sub(i64::from(BASELINE_DAYS).saturating_mul(DAY_MS));
        let mut recorded = Vec::new();
        let mut emitted: i64 = 0;
        for raw_kw in keywords {
            let kw = raw_kw.trim();
            if kw.is_empty() || kw.len() > 128 {
                return Err(Error::InvalidInput("anomaly keyword"));
            }
            let (baseline_count, observed_count) =
                count_keyword_windows(&items, kw, baseline_start, recent_start, now_ms);
            if observed_count == 0 {
                continue;
            }
            let score_milli = observed_count
                .saturating_mul(u64::from(BASELINE_DAYS).saturating_mul(1_000))
                / baseline_count.max(1);
            let mut fired = vec!["keyword_match".to_owned()];
            if score_milli >= 2_000 {
                fired.push("volume_outlier_28d".to_owned());
            }
            emitted = emitted.saturating_add(1);
            let seq = next_seq.saturating_add(emitted);
            let id = format!("anom-{now_ms}-{seq}");
            let provenance = format!(
                "trailing {BASELINE_DAYS}d news_item_revisions baseline: baseline={baseline_count}/{BASELINE_DAYS}d vs recent_24h={observed_count}"
            );
            let fired_json = serde_json::to_string(&fired)?;
            tx.execute(
                "INSERT INTO news_outlier_signals(
                    id, subject_kind, subject_id, baseline_days, baseline_count,
                    observed_count, outlier_score_milli, signals_fired_json, provenance,
                    status, created_ms
                 ) VALUES (?1, 'topic', ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'unverified', ?9)",
                params![
                    id,
                    kw,
                    i64::from(BASELINE_DAYS),
                    i64::try_from(baseline_count).unwrap_or(i64::MAX),
                    i64::try_from(observed_count).unwrap_or(i64::MAX),
                    i64::try_from(score_milli).unwrap_or(i64::MAX),
                    fired_json,
                    provenance,
                    now_ms,
                ],
            )?;
            recorded.push(AnomalySignalView {
                id,
                subject_kind: "topic".to_owned(),
                subject_id: kw.to_owned(),
                baseline_days: BASELINE_DAYS,
                baseline_count,
                observed_count,
                outlier_score_milli: score_milli,
                signals_fired: fired,
                provenance,
                status: "unverified".to_owned(),
                created_ms: now_ms,
            });
        }
        tx.commit()?;
        Ok(AnomalySnapshot {
            status,
            signals: recorded,
        })
    }

    /// Evaluate place-scoped keyword and trailing 28-day baseline outliers (`min_count >= 2`).
    ///
    /// Never reads or writes `claims*` tables, fails closed when the opt-in lens is OFF or when
    /// `min_count < 2`, requires `observed_count >= min_count`, and records `status = "unverified"`
    /// with `novelty=not_assessed` and explicit baseline denominator in provenance.
    ///
    /// # Errors
    /// Refuses evaluation when disabled, `min_count < 2`, or on out-of-bounds place/keywords.
    pub fn evaluate_place_anomalies(
        &mut self,
        place_or_country: &str,
        keywords: &[String],
        min_count: u64,
        now_ms: i64,
    ) -> Result<AnomalySnapshot> {
        let place_trimmed = place_or_country.trim();
        if now_ms < 0
            || min_count < 2
            || place_trimmed.is_empty()
            || place_trimmed.len() > 128
            || place_trimmed.chars().any(char::is_control)
            || keywords.is_empty()
            || keywords.len() > MAX_KEYWORDS
        {
            return Err(Error::InvalidInput("place anomaly evaluation bounds"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let status = load_status(&tx)?;
        if !status.enabled {
            return Err(Error::InvalidInput(
                "anomaly lens is disabled; enable explicitly",
            ));
        }
        let items = load_place_news_window(&tx, place_trimmed, now_ms)?;
        let next_seq = next_signal_seq(&tx)?;
        let recent_start = now_ms.saturating_sub(DAY_MS);
        let baseline_start = now_ms.saturating_sub(i64::from(BASELINE_DAYS).saturating_mul(DAY_MS));
        let mut recorded = Vec::new();
        let mut emitted: i64 = 0;
        for raw_kw in keywords {
            let kw = raw_kw.trim();
            if kw.is_empty() || kw.len() > 128 {
                return Err(Error::InvalidInput("anomaly keyword"));
            }
            let (baseline_count, observed_count) =
                count_keyword_windows(&items, kw, baseline_start, recent_start, now_ms);
            if observed_count < min_count {
                continue;
            }
            let score_milli = observed_count
                .saturating_mul(u64::from(BASELINE_DAYS).saturating_mul(1_000))
                / baseline_count.max(1);
            let mut fired = vec!["keyword_match".to_owned()];
            if score_milli >= 2_000 {
                fired.push("place_baseline_outlier_28d".to_owned());
            }
            emitted = emitted.saturating_add(1);
            let seq = next_seq.saturating_add(emitted);
            let id = format!("anom-place-{now_ms}-{seq}");
            let subject_id: String = format!("{place_trimmed}:{kw}").chars().take(256).collect();
            let provenance = format!(
                "place={place_trimmed} trailing {BASELINE_DAYS}d baseline={baseline_count}/{BASELINE_DAYS}d recent_24h={observed_count} min_count={min_count}; novelty=not_assessed"
            );
            let fired_json = serde_json::to_string(&fired)?;
            tx.execute(
                "INSERT INTO news_outlier_signals(
                    id, subject_kind, subject_id, baseline_days, baseline_count,
                    observed_count, outlier_score_milli, signals_fired_json, provenance,
                    status, created_ms
                 ) VALUES (?1, 'place', ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'unverified', ?9)",
                params![
                    id,
                    subject_id,
                    i64::from(BASELINE_DAYS),
                    i64::try_from(baseline_count).unwrap_or(i64::MAX),
                    i64::try_from(observed_count).unwrap_or(i64::MAX),
                    i64::try_from(score_milli).unwrap_or(i64::MAX),
                    fired_json,
                    provenance,
                    now_ms,
                ],
            )?;
            recorded.push(AnomalySignalView {
                id,
                subject_kind: "place".to_owned(),
                subject_id,
                baseline_days: BASELINE_DAYS,
                baseline_count,
                observed_count,
                outlier_score_milli: score_milli,
                signals_fired: fired,
                provenance,
                status: "unverified".to_owned(),
                created_ms: now_ms,
            });
        }
        tx.commit()?;
        Ok(AnomalySnapshot {
            status,
            signals: recorded,
        })
    }
}

fn load_place_news_window(
    conn: &Connection,
    place_or_country: &str,
    now_ms: i64,
) -> Result<Vec<WindowItem>> {
    let baseline_start = now_ms.saturating_sub(i64::from(BASELINE_DAYS).saturating_mul(DAY_MS));
    let mut stmt = conn.prepare(
        "SELECT COALESCE(r.published_ms, r.fetched_ms),
                coalesce(r.title, '') || '\n' || r.summary_text || '\n' || r.body_text
         FROM news_items i
         JOIN news_sources s ON s.id = i.source_id
         JOIN news_item_revisions r
           ON r.source_id = i.source_id AND r.item_id = i.item_id AND r.revision = i.latest_revision
         WHERE COALESCE(r.published_ms, r.fetched_ms) >= ?1
           AND (
               LOWER(s.country_code) = LOWER(?2)
               OR LOWER(COALESCE(r.city, '')) = LOWER(?2)
               OR EXISTS (
                   SELECT 1 FROM news_item_geo_inferences g
                   WHERE g.source_id = r.source_id
                     AND g.item_id = r.item_id
                     AND g.item_revision = r.revision
                     AND (
                         LOWER(g.place_id) = LOWER(?2)
                         OR LOWER(g.country_code) = LOWER(?2)
                         OR LOWER(g.place_name) = LOWER(?2)
                         OR LOWER(g.matched_text) = LOWER(?2)
                     )
               )
           )
         ORDER BY COALESCE(r.published_ms, r.fetched_ms) DESC
         LIMIT 5000",
    )?;
    let rows = stmt.query_map(params![baseline_start, place_or_country], |row| {
        Ok(WindowItem {
            fetched_ms: row.get(0)?,
            text: row.get(1)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Error::from)
}

struct WindowItem {
    fetched_ms: i64,
    text: String,
}

fn load_news_window(conn: &Connection, now_ms: i64) -> Result<Vec<WindowItem>> {
    let baseline_start = now_ms.saturating_sub(i64::from(BASELINE_DAYS).saturating_mul(DAY_MS));
    let mut stmt = conn.prepare(
        "SELECT COALESCE(r.published_ms, r.fetched_ms),
                coalesce(r.title, '') || '\n' || r.summary_text || '\n' || r.body_text
         FROM news_items i
         JOIN news_item_revisions r
           ON r.source_id = i.source_id AND r.item_id = i.item_id AND r.revision = i.latest_revision
         WHERE COALESCE(r.published_ms, r.fetched_ms) >= ?1
         ORDER BY COALESCE(r.published_ms, r.fetched_ms) DESC
         LIMIT 5000",
    )?;
    let rows = stmt.query_map([baseline_start], |row| {
        Ok(WindowItem {
            fetched_ms: row.get(0)?,
            text: row.get(1)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Error::from)
}

fn next_signal_seq(conn: &Connection) -> Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(rowid), 0) FROM news_outlier_signals",
        [],
        |row| row.get(0),
    )
    .map_err(Error::from)
}

fn count_keyword_windows(
    items: &[WindowItem],
    kw: &str,
    baseline_start: i64,
    recent_start: i64,
    now_ms: i64,
) -> (u64, u64) {
    let mut baseline = 0_u64;
    let mut observed = 0_u64;
    for item in items {
        if !term_matches(kw, &item.text) {
            continue;
        }
        if item.fetched_ms >= recent_start && item.fetched_ms <= now_ms {
            observed = observed.saturating_add(1);
        } else if item.fetched_ms >= baseline_start && item.fetched_ms < recent_start {
            baseline = baseline.saturating_add(1);
        }
    }
    (baseline, observed)
}

fn load_status(conn: &Connection) -> Result<AnomalyLensStatus> {
    let (enabled, updated_ms): (i64, i64) = conn.query_row(
        "SELECT enabled, updated_ms FROM news_outlier_lens_config WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(AnomalyLensStatus {
        enabled: match enabled {
            0 => false,
            1 => true,
            _ => return Err(Error::CatalogIntegrity),
        },
        updated_ms,
    })
}

fn load_signals(conn: &Connection, limit: u32) -> Result<Vec<AnomalySignalView>> {
    let mut stmt = conn.prepare(
        "SELECT id, subject_kind, subject_id, baseline_days, baseline_count, observed_count,
                outlier_score_milli, signals_fired_json, provenance, status, created_ms
         FROM news_outlier_signals
         ORDER BY created_ms DESC, id ASC
         LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([i64::from(limit)], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, i64>(10)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|r| {
            let fired: Vec<String> =
                serde_json::from_str(&r.7).map_err(|_| Error::CatalogIntegrity)?;
            if r.9 != "unverified" {
                return Err(Error::CatalogIntegrity);
            }
            Ok(AnomalySignalView {
                id: r.0,
                subject_kind: r.1,
                subject_id: r.2,
                baseline_days: u32::try_from(r.3).map_err(|_| Error::CatalogIntegrity)?,
                baseline_count: u64::try_from(r.4).map_err(|_| Error::CatalogIntegrity)?,
                observed_count: u64::try_from(r.5).map_err(|_| Error::CatalogIntegrity)?,
                outlier_score_milli: u64::try_from(r.6).map_err(|_| Error::CatalogIntegrity)?,
                signals_fired: fired,
                provenance: r.8,
                status: r.9,
                created_ms: r.10,
            })
        })
        .collect()
}
