//! Schema v65 migration/audit and storage for Stage 10 strictly receive-only signal artifacts.

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::{Store, validate_key};
use crate::{
    Error, Result,
    signals::{
        CalibrationState, NumericSampleFormat, SignalArtifactKind, SignalArtifactSpec,
        SignalArtifactView, TuningEpoch,
    },
};

const MAX_ARTIFACTS_LIST: u32 = 128;

/// Apply schema v65 migration (`news_item_translations`, `monitor_news_findings`,
/// `music_observations`, `signal_artifacts`).
///
/// # Errors
/// Fails closed if schema execution or foreign-key checks fail.
pub(super) fn migrate_065(transaction: &Transaction<'_>) -> Result<()> {
    transaction.execute_batch(include_str!(
        "065-news-translation-findings-music-signals.sql"
    ))?;
    let violations: i64 =
        transaction.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Idempotent v65 -> v64 downgrade for migration/rollback tests.
#[cfg(test)]
pub(crate) fn revert_065_for_tests(connection: &Connection) -> Result<()> {
    super::crypto::revert_066_for_tests(connection)?;
    let tables = [
        "news_item_translations",
        "monitor_news_findings",
        "music_observations",
        "signal_artifacts",
    ];
    let mut exists = false;
    for table in tables {
        let found: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
            [table],
            |row| row.get(0),
        )?;
        if found {
            exists = true;
            break;
        }
    }
    if !exists {
        return Ok(());
    }
    connection.execute_batch(
        "DROP TRIGGER IF EXISTS signal_artifacts_retained;
         DROP TRIGGER IF EXISTS signal_artifacts_no_update;
         DROP TABLE IF EXISTS signal_artifacts;
         DROP TRIGGER IF EXISTS music_observations_retained;
         DROP TRIGGER IF EXISTS music_observations_no_update;
         DROP INDEX IF EXISTS idx_music_observations_track_start;
         DROP TABLE IF EXISTS music_observations;
         DROP TRIGGER IF EXISTS monitor_news_findings_retained;
         DROP TRIGGER IF EXISTS monitor_news_findings_no_update;
         DROP TABLE IF EXISTS monitor_news_findings;
         DROP TRIGGER IF EXISTS news_item_translations_retained;
         DROP TRIGGER IF EXISTS news_item_translations_no_update;
         DROP TABLE IF EXISTS news_item_translations;
         PRAGMA user_version = 64;",
    )?;
    Ok(())
}

impl Store {
    /// Audit v65 invariants at `Store::open`.
    ///
    /// # Errors
    /// Fails closed if any stored signal artifact disables `receive_only` or corrupts metadata.
    pub(crate) fn audit_v65_extensions(&self) -> Result<()> {
        let bad_rx: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM signal_artifacts WHERE receive_only != 1)",
            [],
            |row| row.get(0),
        )?;
        let bad_news_finding: bool = self.connection.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM monitor_news_findings
                WHERE (translation_target IS NULL) != (translation_revision IS NULL)
            )",
            [],
            |row| row.get(0),
        )?;
        if bad_rx || bad_news_finding {
            return Err(Error::CatalogIntegrity);
        }
        Ok(())
    }

    /// Register or deterministically replay a strictly receive-only typed signal artifact.
    ///
    /// # Errors
    /// Fails closed on invalid specs, zero payload length, or conflicting attributes for an ID.
    pub fn register_signal_artifact(
        &mut self,
        spec: &SignalArtifactSpec,
        now_ms: i64,
    ) -> Result<SignalArtifactView> {
        let complete = spec.validate()?;
        if now_ms < 0 {
            return Err(Error::InvalidInput("signal clock"));
        }
        let calibration_json = serde_json::to_string(&spec.calibration)?;
        let epochs_json = serde_json::to_string(&spec.epochs)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = load_artifact(&tx, &spec.id)? {
            if artifact_matches_spec(&existing, spec) {
                tx.commit()?;
                return Ok(existing);
            }
            return Err(Error::IdempotencyConflict);
        }
        tx.execute(
            "INSERT INTO signal_artifacts(
                id, kind, receive_only, sample_format, sample_rate_hz, center_freq_hz,
                bandwidth_hz, duration_ms, dropped_samples, calibration_json, units_label,
                provenance_source, license, payload_sha256, byte_len, metadata_complete,
                epochs_json, created_ms
             ) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                spec.id,
                spec.kind.as_str(),
                spec.sample_format.as_str(),
                spec.sample_rate_hz.map(i64::try_from).transpose().map_err(|_| Error::InvalidInput("signal sample rate"))?,
                spec.center_freq_hz.map(i64::try_from).transpose().map_err(|_| Error::InvalidInput("signal center freq"))?,
                spec.bandwidth_hz.map(i64::try_from).transpose().map_err(|_| Error::InvalidInput("signal bandwidth"))?,
                i64::try_from(spec.duration_ms).map_err(|_| Error::InvalidInput("signal duration"))?,
                i64::try_from(spec.dropped_samples).map_err(|_| Error::InvalidInput("signal dropped samples"))?,
                calibration_json,
                spec.calibration.units_label(),
                spec.provenance_source.trim(),
                spec.license.trim(),
                spec.payload_sha256,
                i64::try_from(spec.byte_len).map_err(|_| Error::InvalidInput("signal byte length"))?,
                i64::from(complete),
                epochs_json,
                now_ms,
            ],
        )?;
        let stored = load_artifact(&tx, &spec.id)?.ok_or(Error::CatalogIntegrity)?;
        tx.commit()?;
        Ok(stored)
    }

    /// List registered receive-only signal artifacts ordered newest-first.
    ///
    /// # Errors
    /// Rejects limits outside `1..=128` or corrupt stored rows.
    pub fn list_signal_artifacts(&self, limit: u32) -> Result<Vec<SignalArtifactView>> {
        if !(1..=MAX_ARTIFACTS_LIST).contains(&limit) {
            return Err(Error::InvalidInput("signal artifact list limit"));
        }
        let mut stmt = self.connection.prepare(
            "SELECT id, receive_only, kind, sample_format, sample_rate_hz, center_freq_hz,
                    bandwidth_hz, duration_ms, dropped_samples, calibration_json, units_label,
                    provenance_source, license, payload_sha256, byte_len, metadata_complete,
                    epochs_json, created_ms
             FROM signal_artifacts
             ORDER BY created_ms DESC, id ASC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([i64::from(limit)], map_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows.into_iter().collect()
    }

    /// Inspect one registered signal artifact by ID.
    ///
    /// # Errors
    /// Returns [`Error::NotFound`] when missing.
    pub fn show_signal_artifact(&self, id: &str) -> Result<SignalArtifactView> {
        validate_key(id, "signal artifact ID")?;
        load_artifact(&self.connection, id)?.ok_or(Error::NotFound)
    }
}

fn artifact_matches_spec(existing: &SignalArtifactView, spec: &SignalArtifactSpec) -> bool {
    existing.kind == spec.kind
        && existing.sample_format == spec.sample_format
        && existing.sample_rate_hz == spec.sample_rate_hz
        && existing.center_freq_hz == spec.center_freq_hz
        && existing.bandwidth_hz == spec.bandwidth_hz
        && existing.duration_ms == spec.duration_ms
        && existing.dropped_samples == spec.dropped_samples
        && existing.calibration == spec.calibration
        && existing.provenance_source == spec.provenance_source.trim()
        && existing.license == spec.license.trim()
        && existing.payload_sha256 == spec.payload_sha256
        && existing.byte_len == spec.byte_len
        && existing.epochs == spec.epochs
}

fn load_artifact(conn: &Connection, id: &str) -> Result<Option<SignalArtifactView>> {
    conn.query_row(
        "SELECT id, receive_only, kind, sample_format, sample_rate_hz, center_freq_hz,
                bandwidth_hz, duration_ms, dropped_samples, calibration_json, units_label,
                provenance_source, license, payload_sha256, byte_len, metadata_complete,
                epochs_json, created_ms
         FROM signal_artifacts WHERE id = ?1",
        [id],
        map_row,
    )
    .optional()?
    .transpose()
}

fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<SignalArtifactView>> {
    let id: String = row.get(0)?;
    let receive_only_raw: i64 = row.get(1)?;
    let kind_raw: String = row.get(2)?;
    let sample_format_raw: String = row.get(3)?;
    let sample_rate_raw: Option<i64> = row.get(4)?;
    let center_freq_raw: Option<i64> = row.get(5)?;
    let bandwidth_raw: Option<i64> = row.get(6)?;
    let duration_raw: i64 = row.get(7)?;
    let dropped_raw: i64 = row.get(8)?;
    let calibration_json: String = row.get(9)?;
    let units_label: String = row.get(10)?;
    let provenance_source: String = row.get(11)?;
    let license: String = row.get(12)?;
    let payload_sha256: String = row.get(13)?;
    let byte_len_raw: i64 = row.get(14)?;
    let metadata_complete_raw: i64 = row.get(15)?;
    let epochs_json: String = row.get(16)?;
    let created_ms: i64 = row.get(17)?;

    Ok((|| {
        if receive_only_raw != 1 {
            return Err(Error::CatalogIntegrity);
        }
        let calibration: CalibrationState =
            serde_json::from_str(&calibration_json).map_err(|_| Error::CatalogIntegrity)?;
        let epochs: Vec<TuningEpoch> =
            serde_json::from_str(&epochs_json).map_err(|_| Error::CatalogIntegrity)?;
        Ok(SignalArtifactView {
            id,
            receive_only: true,
            kind: SignalArtifactKind::parse(&kind_raw)?,
            sample_format: NumericSampleFormat::parse(&sample_format_raw)?,
            sample_rate_hz: opt_u64(sample_rate_raw)?,
            center_freq_hz: opt_u64(center_freq_raw)?,
            bandwidth_hz: opt_u64(bandwidth_raw)?,
            duration_ms: u64::try_from(duration_raw).map_err(|_| Error::CatalogIntegrity)?,
            dropped_samples: u64::try_from(dropped_raw).map_err(|_| Error::CatalogIntegrity)?,
            calibration,
            units_label,
            provenance_source,
            license,
            payload_sha256,
            byte_len: u64::try_from(byte_len_raw).map_err(|_| Error::CatalogIntegrity)?,
            metadata_complete: metadata_complete_raw != 0,
            epochs,
            created_ms,
        })
    })())
}

fn opt_u64(raw: Option<i64>) -> Result<Option<u64>> {
    raw.map(|v| u64::try_from(v).map_err(|_| Error::CatalogIntegrity))
        .transpose()
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;
    use crate::signals::{ReceiveMode, parse_receive_mode};

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn signal_artifact_registration_replay_conflict_and_rx_audit() -> TestResult {
        assert!(parse_receive_mode("transmit").is_err());
        let dir = tempdir()?;
        let mut store = Store::open(&dir.path().join("catalog.db"))?;
        let spec = SignalArtifactSpec {
            id: "seti-blc1".to_owned(),
            receive_mode: ReceiveMode::ReceiveOnly,
            kind: SignalArtifactKind::SpectrumFilterbank,
            sample_format: NumericSampleFormat::F32Power,
            sample_rate_hz: Some(2_929_687),
            center_freq_hz: Some(982_002_000),
            bandwidth_hz: Some(1_000_000),
            duration_ms: 1_800_000,
            dropped_samples: 0,
            calibration: CalibrationState::UncalibratedRelative,
            provenance_source: "Public archive filterbank sample".to_owned(),
            license: "CC-BY-4.0".to_owned(),
            payload_sha256: "b".repeat(64),
            byte_len: 16_384,
            epochs: Vec::new(),
        };
        let saved = store.register_signal_artifact(&spec, 5_000)?;
        assert!(saved.receive_only && saved.metadata_complete);
        assert_eq!(store.register_signal_artifact(&spec, 6_000)?, saved);

        let mut changed = spec;
        changed.byte_len = 32_768;
        assert!(matches!(
            store.register_signal_artifact(&changed, 7_000),
            Err(Error::IdempotencyConflict)
        ));
        Ok(())
    }
}
