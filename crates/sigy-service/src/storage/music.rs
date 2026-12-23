//! Catalog storage for Stage 8 receive-only music observations and airplay reports.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{Store, validate_key};
use crate::{
    Error, Result,
    music::{
        MusicAirplayWindowSpec, MusicObservationInput, MusicObservationView, MusicProvenance,
        MusicWeeklyReport, canonical_track_key, compute_weekly_report,
    },
};

const MAX_OBSERVATIONS_LIST: u32 = 256;

impl Store {
    /// Record or deterministically replay one immutable music observation row.
    ///
    /// # Errors
    /// Refuses bad identifiers, negative clocks, or conflicting payloads for an existing ID.
    pub fn record_music_observation(
        &mut self,
        input: &MusicObservationInput,
        now_ms: i64,
    ) -> Result<MusicObservationView> {
        input.validate()?;
        if now_ms < 0 {
            return Err(Error::InvalidInput("music observation clock"));
        }
        let track_key = canonical_track_key(
            &input.artist,
            &input.title,
            input.fingerprint_sha256.as_deref(),
        );
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = load_observation(&tx, &input.id)? {
            if observation_matches_input(&existing, input, &track_key) {
                tx.commit()?;
                return Ok(existing);
            }
            return Err(Error::IdempotencyConflict);
        }
        if let Some(rec) = input.recording_id.as_deref() {
            let found: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM capture_jobs WHERE id = ?1)",
                [rec],
                |row| row.get(0),
            )?;
            if !found {
                return Err(Error::NotFound);
            }
        }
        if let Some(src) = input.source_revision.as_deref() {
            let found: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM source_revisions WHERE id = ?1)",
                [src],
                |row| row.get(0),
            )?;
            if !found {
                return Err(Error::NotFound);
            }
        }
        tx.execute(
            "INSERT INTO music_observations(
                id, recording_id, source_revision, canonical_track_key, title, artist,
                script_language, fingerprint_sha256, provenance, category, confidence_milli,
                start_ms, duration_seconds, created_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                input.id,
                input.recording_id,
                input.source_revision,
                track_key,
                input.title.trim(),
                input.artist.trim(),
                input.script_language.as_deref().map(str::trim),
                input.fingerprint_sha256,
                input.provenance.as_str(),
                input.category.as_deref().map(str::trim),
                input.confidence_milli.map(i64::from),
                input.start_ms,
                i64::from(input.duration_seconds),
                now_ms,
            ],
        )?;
        let stored = load_observation(&tx, &input.id)?.ok_or(Error::CatalogIntegrity)?;
        tx.commit()?;
        Ok(stored)
    }

    /// List recorded music observations ordered newest-first, optionally filtered by recording ID.
    ///
    /// # Errors
    /// Rejects invalid filters or limits outside `1..=256`.
    pub fn list_music_observations(
        &self,
        recording_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<MusicObservationView>> {
        if !(1..=MAX_OBSERVATIONS_LIST).contains(&limit) {
            return Err(Error::InvalidInput("music observation list limit"));
        }
        if let Some(rec) = recording_id {
            validate_key(rec, "music recording ID")?;
        }
        query_observations(&self.connection, recording_id, limit)
    }

    /// Build a weekly deduplicated airplay ranking report over stored observations inside `spec`.
    ///
    /// # Errors
    /// Fails closed on invalid sampled window denominators or corrupt rows.
    pub fn music_weekly_report(&self, spec: &MusicAirplayWindowSpec) -> Result<MusicWeeklyReport> {
        spec.validate()?;
        let mut stmt = self.connection.prepare(
            "SELECT id, recording_id, source_revision, canonical_track_key, title, artist,
                    script_language, fingerprint_sha256, provenance, category, confidence_milli,
                    start_ms, duration_seconds, created_ms
             FROM music_observations
             WHERE start_ms >= ?1 AND start_ms < ?2
             ORDER BY start_ms ASC, id ASC
             LIMIT 10000",
        )?;
        let rows = stmt
            .query_map(params![spec.week_start_ms, spec.week_end_ms], map_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let observations: Vec<MusicObservationView> =
            rows.into_iter().collect::<Result<Vec<_>>>()?;
        compute_weekly_report(spec, &observations)
    }
}

fn observation_matches_input(
    existing: &MusicObservationView,
    input: &MusicObservationInput,
    track_key: &str,
) -> bool {
    existing.recording_id == input.recording_id
        && existing.source_revision == input.source_revision
        && existing.canonical_track_key == track_key
        && existing.title == input.title.trim()
        && existing.artist == input.artist.trim()
        && existing.script_language.as_deref() == input.script_language.as_deref().map(str::trim)
        && existing.fingerprint_sha256 == input.fingerprint_sha256
        && existing.provenance == input.provenance
        && existing.category.as_deref() == input.category.as_deref().map(str::trim)
        && existing.confidence_milli == input.confidence_milli
        && existing.start_ms == input.start_ms
        && existing.duration_seconds == input.duration_seconds
}

fn load_observation(conn: &Connection, id: &str) -> Result<Option<MusicObservationView>> {
    conn.query_row(
        "SELECT id, recording_id, source_revision, canonical_track_key, title, artist,
                script_language, fingerprint_sha256, provenance, category, confidence_milli,
                start_ms, duration_seconds, created_ms
         FROM music_observations WHERE id = ?1",
        [id],
        map_row,
    )
    .optional()?
    .transpose()
}

fn query_observations(
    conn: &Connection,
    recording_id: Option<&str>,
    limit: u32,
) -> Result<Vec<MusicObservationView>> {
    if let Some(rec) = recording_id {
        let mut stmt = conn.prepare(
            "SELECT id, recording_id, source_revision, canonical_track_key, title, artist,
                    script_language, fingerprint_sha256, provenance, category, confidence_milli,
                    start_ms, duration_seconds, created_ms
             FROM music_observations
             WHERE recording_id = ?1
             ORDER BY start_ms DESC, id ASC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![rec, i64::from(limit)], map_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().collect()
    } else {
        let mut stmt = conn.prepare(
            "SELECT id, recording_id, source_revision, canonical_track_key, title, artist,
                    script_language, fingerprint_sha256, provenance, category, confidence_milli,
                    start_ms, duration_seconds, created_ms
             FROM music_observations
             ORDER BY start_ms DESC, id ASC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([i64::from(limit)], map_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().collect()
    }
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<MusicObservationView>> {
    let id: String = row.get(0)?;
    let recording_id: Option<String> = row.get(1)?;
    let source_revision: Option<String> = row.get(2)?;
    let canonical_track_key: String = row.get(3)?;
    let title: String = row.get(4)?;
    let artist: String = row.get(5)?;
    let script_language: Option<String> = row.get(6)?;
    let fingerprint_sha256: Option<String> = row.get(7)?;
    let provenance_raw: String = row.get(8)?;
    let category: Option<String> = row.get(9)?;
    let confidence_raw: Option<i64> = row.get(10)?;
    let start_ms: i64 = row.get(11)?;
    let duration_raw: i64 = row.get(12)?;
    let created_ms: i64 = row.get(13)?;

    Ok((|| {
        let confidence_milli = confidence_raw
            .map(|v| u32::try_from(v).map_err(|_| Error::CatalogIntegrity))
            .transpose()?;
        let duration_seconds = u32::try_from(duration_raw).map_err(|_| Error::CatalogIntegrity)?;
        Ok(MusicObservationView {
            id,
            recording_id,
            source_revision,
            start_ms,
            duration_seconds,
            canonical_track_key,
            title,
            artist,
            script_language,
            fingerprint_sha256,
            provenance: MusicProvenance::parse(&provenance_raw)?,
            category,
            confidence_milli,
            created_ms,
        })
    })())
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;
    use crate::Error;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn music_observation_idempotency_conflict_and_weekly_report() -> TestResult {
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("catalog.db"))?;
        let obs = MusicObservationInput {
            id: "obs-1".to_owned(),
            recording_id: None,
            source_revision: None,
            start_ms: 10_000,
            duration_seconds: 180,
            title: "نسم علينا الهوى".to_owned(),
            artist: "فيروز".to_owned(),
            script_language: Some("ar".to_owned()),
            fingerprint_sha256: None,
            provenance: MusicProvenance::Manual,
            category: Some("levant".to_owned()),
            confidence_milli: Some(900),
        };
        let saved = store.record_music_observation(&obs, 10_000)?;
        assert_eq!(store.record_music_observation(&obs, 12_000)?, saved);

        let mut conflict = obs;
        conflict.title = "Different Title".to_owned();
        assert!(matches!(
            store.record_music_observation(&conflict, 15_000),
            Err(Error::IdempotencyConflict)
        ));

        let report = store.music_weekly_report(&MusicAirplayWindowSpec {
            week_start_ms: 0,
            week_end_ms: 604_800_000,
            total_sampled_seconds: 3600,
            observed_music_seconds: 180,
            unknown_airtime_seconds: 1800,
            panel_source_count: 1,
            stable_panel: true,
        })?;
        assert_eq!(report.deduplicated_play_count, 1);
        assert_eq!(report.unknown_share_bps, 5_000);
        assert_eq!(report.rankings[0].share_of_sampled_bps, 500);
        Ok(())
    }
}
