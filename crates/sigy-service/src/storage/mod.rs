//! The single transactional catalog implementation for application state.

use std::{path::Path, time::Duration};

use rusqlite::{Connection, TransactionBehavior};

use crate::{Error, Result};

pub mod captures;
mod clicks;
pub mod discovery;
pub mod dvr;
pub mod languages;
pub mod ledger;
mod listens;
mod playlists;
pub(crate) mod podcast_feeds;
pub(crate) mod podcast_text;
pub mod podcasts;
pub mod recognition;
pub(crate) mod retained_readers;
pub use clicks::ClickStatus;
pub(crate) mod analysis;
pub(crate) mod analysis_jobs;
pub mod anomaly;
mod archive;
pub mod backend_conformance;
pub(crate) mod backup;
pub(crate) mod briefings;
pub(crate) mod claims;
pub(crate) mod completion_hold;
pub(crate) mod corrections;
pub mod crypto;
mod cue_media;
mod deadline;
pub(crate) mod directory_policy;
#[cfg(test)]
mod durability_tests;
pub(crate) mod findings;
pub(crate) mod interests;
pub(crate) mod job_pool;
pub mod knowledge;
pub mod lexical_projection;
pub mod media_store;
pub mod memo;
pub(crate) mod monitors;
pub mod music;
pub mod news_items;
#[cfg(test)]
mod news_links_tests;
pub(crate) mod providers;
pub mod publication_log;
pub(crate) mod query_work;
pub mod resources;
pub mod revisions;
pub(crate) mod schedules;
pub mod signals;
pub mod source_maintenance;
pub mod sources;
pub(crate) mod tasks;
pub(crate) mod transcripts;
pub(crate) mod translations;
mod widen;
#[cfg(test)]
mod widen_tests;
pub(crate) mod withdrawals;
pub mod workbench;
pub mod worker_leases;

pub const SCHEMA_VERSION: u32 = 69;
const APPLICATION_ID: i64 = 1_397_311_321;

#[derive(Debug)]
pub struct Store {
    connection: query_work::QueryConnection,
}

impl Store {
    /// Opens a catalog and applies known migrations atomically.
    /// # Errors
    /// Fails on inaccessible storage, newer schemas, or inconsistent accounting.
    pub fn open(path: &Path) -> Result<Self> {
        if path.try_exists()? && path.metadata()?.len() < 100 {
            // An existing truncated catalog is damage, not a fresh library.
            return Err(Error::CatalogIntegrity);
        }
        let mut connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.pragma_update(None, "trusted_schema", false)?;
        let application_id: i64 =
            connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if application_id != APPLICATION_ID && (application_id != 0 || version != 0) {
            return Err(Error::ForeignCatalog);
        }
        if application_id == 0 {
            let tables: i64 = connection.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )?;
            if tables != 0 {
                return Err(Error::ForeignCatalog);
            }
        }
        if version > i64::from(SCHEMA_VERSION) {
            return Err(Error::FutureSchema {
                found: version,
                supported: i64::from(SCHEMA_VERSION),
            });
        }
        let integrity: String =
            connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if integrity != "ok" {
            return Err(Error::CatalogIntegrity);
        }
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "FULL")?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 =
            transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
        migrate(&transaction, version)?;
        transaction.commit()?;
        let store = Self {
            connection: query_work::QueryConnection::new(connection)?,
        };
        let foreign_key_errors: i64 = store.connection.query_row(
            "SELECT count(*) FROM pragma_foreign_key_check",
            [],
            |row| row.get(0),
        )?;
        if foreign_key_errors != 0 {
            return Err(Error::CatalogIntegrity);
        }
        store.audit_ledger()?;
        store.audit_captures()?;
        store.audit_sources()?;
        store.audit_dvr()?;
        store.audit_discovery()?;
        store.audit_playlists()?;
        store.audit_clicks()?;
        store.audit_listens()?;
        store.audit_retained_readers()?;
        store.audit_podcasts()?;
        store.audit_schedules()?;
        store.audit_monitor_capture()?;
        store.audit_transcripts()?;
        store.audit_findings()?;
        store.audit_claims()?;
        store.audit_completion_holds()?;
        store.audit_briefings()?;
        store.audit_language_evidence()?;
        store.audit_recognition_evidence_failures()?;
        store.audit_analysis_jobs()?;
        store.audit_providers()?;
        store.audit_tasks()?;
        store.audit_task_runs()?;
        store.audit_task_collections()?;
        store.audit_job_interests()?;
        store.audit_withdrawals()?;
        store.audit_task_processing()?;
        store.audit_task_evidence_snapshots()?;
        store.audit_host_resources()?;
        store.audit_translations()?;
        store.audit_source_maintenance()?;
        store.audit_task_plans()?;
        store.audit_publication_log()?;
        store.audit_media_stores()?;
        store.audit_lexical_projection()?;
        store.audit_knowledge_memory()?;
        store.audit_worker_leases_and_memo()?;
        store.audit_news_and_anomaly()?;
        store.audit_v65_extensions()?;
        store.audit_v66_extensions()?;
        store.audit_v67_extensions()?;
        Ok(store)
    }

    /// Parent directory of this catalog database, when backed by a file on disk.
    #[must_use]
    pub(crate) fn library_directory(&self) -> Option<std::path::PathBuf> {
        self.connection
            .path()
            .filter(|path| !path.is_empty())
            .and_then(|path| Path::new(path).parent().map(Path::to_path_buf))
    }

    /// # Errors
    /// Returns catalog read errors.
    pub(crate) fn catalog_quick_check(&self) -> Result<bool> {
        let mut statement = self.connection.prepare("PRAGMA quick_check")?;
        let messages = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(messages.as_slice() == ["ok"])
    }

    /// # Errors
    /// Returns catalog read errors.
    pub fn sqlite_version(&self) -> Result<String> {
        Ok(self
            .connection
            .query_row("SELECT sqlite_version()", [], |row| row.get(0))?)
    }
}

fn migrate(transaction: &rusqlite::Transaction<'_>, version: i64) -> Result<()> {
    if version == 0 {
        transaction.execute_batch(include_str!("001-foundation.sql"))?;
    }
    if (0..=1).contains(&version) {
        transaction.execute_batch(include_str!("002-captures.sql"))?;
    }
    if (0..=2).contains(&version) {
        transaction.execute_batch(include_str!("003-sources.sql"))?;
    }
    if (0..=3).contains(&version) {
        transaction.execute_batch(include_str!("004-dvr.sql"))?;
    }
    if (0..=4).contains(&version) {
        transaction.execute_batch(include_str!("005-discovery.sql"))?;
    }
    if (0..=5).contains(&version) {
        transaction.execute_batch(include_str!("006-redirects.sql"))?;
    }
    if (0..=6).contains(&version) {
        transaction.execute_batch(include_str!("007-favorites.sql"))?;
    }
    if (0..=7).contains(&version) {
        transaction.execute_batch(include_str!("008-playlists.sql"))?;
    }
    if (0..=8).contains(&version) {
        transaction.execute_batch(include_str!("009-clicks.sql"))?;
    }
    if (0..=9).contains(&version) {
        transaction.execute_batch(include_str!("010-listens.sql"))?;
    }
    if (0..=10).contains(&version) {
        transaction.execute_batch(include_str!("011-icy.sql"))?;
    }
    if (0..=11).contains(&version) {
        transaction.execute_batch(include_str!("012-podcasts.sql"))?;
    }
    if (0..=12).contains(&version) {
        transaction.execute_batch(include_str!("013-podcast-feeds.sql"))?;
    }
    if (0..=13).contains(&version) {
        transaction.execute_batch(include_str!("014-enclosures.sql"))?;
    }
    if (0..=14).contains(&version) {
        transaction.execute_batch(include_str!("015-publisher-text.sql"))?;
    }
    if (0..=15).contains(&version) {
        transaction.execute_batch(include_str!("016-recording-intervals.sql"))?;
    }
    if (0..=16).contains(&version) {
        transaction.execute_batch(include_str!("017-segment-seals.sql"))?;
    }
    if (0..=17).contains(&version) {
        transaction.execute_batch(include_str!("018-recording-gaps.sql"))?;
    }
    if (0..=18).contains(&version) {
        transaction.execute_batch(include_str!("019-segment-retention.sql"))?;
    }
    if (0..=19).contains(&version) {
        transaction.execute_batch(include_str!("020-schedules.sql"))?;
    }
    if (0..=20).contains(&version) {
        transaction.execute_batch(include_str!("021-directory-policy.sql"))?;
    }
    if (0..=21).contains(&version) {
        transaction.execute_batch(include_str!("022-analysis-inputs.sql"))?;
    }
    if (0..=22).contains(&version) {
        transaction.execute_batch(include_str!("023-transcripts.sql"))?;
    }
    if (0..=23).contains(&version) {
        transaction.execute_batch(include_str!("024-language-evidence.sql"))?;
    }
    if (0..=24).contains(&version) {
        transaction.execute_batch(include_str!("025-analysis-jobs.sql"))?;
    }
    migrate_from_25(transaction, version)
}

/// Migrations after v25, split from [`migrate`] to keep each function reviewable.
fn migrate_from_25(transaction: &rusqlite::Transaction<'_>, version: i64) -> Result<()> {
    if (0..=25).contains(&version) {
        transaction.execute_batch(include_str!("026-transcript-revisions.sql"))?;
        transaction.execute_batch(include_str!("026-transcript-invariants.sql"))?;
        transcripts::audit_single_interval(transaction)?;
        analysis_jobs::audit(transaction)?;
        let violations: i64 =
            transaction.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })?;
        if violations != 0 {
            return Err(Error::CatalogIntegrity);
        }
    }
    migrate_recent(transaction, version)
}

/// Migrations after the v26 transcript rebuild.
fn migrate_recent(transaction: &rusqlite::Transaction<'_>, version: i64) -> Result<()> {
    if (0..=26).contains(&version) {
        transaction.execute_batch(include_str!("027-recognition-profiles.sql"))?;
    }
    if (0..=27).contains(&version) {
        transaction.execute_batch(include_str!("028-provider-routes.sql"))?;
    }
    if (0..=28).contains(&version) {
        transaction.execute_batch(include_str!("029-translations.sql"))?;
    }
    if (0..=29).contains(&version) {
        widen::migrate_030(transaction)?;
        transaction.execute_batch(include_str!("030-live-hls.sql"))?;
    }
    if (0..=30).contains(&version) {
        job_pool::migrate_031(transaction)?;
    }
    if (0..=31).contains(&version) {
        transaction.execute_batch(include_str!("032-monitors.sql"))?;
    }
    if (0..=32).contains(&version) {
        transaction.execute_batch(include_str!("033-monitor-steps.sql"))?;
    }
    if (0..=33).contains(&version) {
        recognition::migrate_034(transaction)?;
    }
    if (0..=34).contains(&version) {
        transaction.execute_batch(include_str!("035-worker-observations.sql"))?;
    }
    if (0..=35).contains(&version) {
        corrections::migrate_036(transaction)?;
    }
    if (0..=36).contains(&version) {
        transaction.execute_batch(include_str!("037-findings.sql"))?;
    }
    if (0..=37).contains(&version) {
        transaction.execute_batch(include_str!("038-briefings.sql"))?;
    }
    if (0..=38).contains(&version) {
        briefings::migrate_039(transaction)?;
    }
    if (0..=39).contains(&version) {
        transaction.execute_batch(include_str!("040-monitor-capture.sql"))?;
    }
    if (0..=40).contains(&version) {
        transaction.execute_batch(include_str!("041-tasks.sql"))?;
    }
    if (0..=41).contains(&version) {
        transaction.execute_batch(include_str!("042-task-runs.sql"))?;
        transaction.execute_batch(include_str!("042-finding-retention.sql"))?;
    }
    if (0..=42).contains(&version) {
        transaction.execute_batch(include_str!("043-task-collection.sql"))?;
    }
    if (0..=43).contains(&version) {
        transaction.execute_batch(include_str!("044-task-processing.sql"))?;
    }
    if (0..=44).contains(&version) {
        transaction.execute_batch(include_str!("045-task-interest-withdrawal.sql"))?;
    }
    if (0..=45).contains(&version) {
        transaction.execute_batch(include_str!("046-task-evidence-snapshots.sql"))?;
    }
    if (0..=46).contains(&version) {
        tasks::run::migrate_047(transaction)?;
    }
    migrate_from_48(transaction, version)
}

/// Migrations after v47, split from [`migrate_recent`] to keep each function reviewable.
fn migrate_from_48(transaction: &rusqlite::Transaction<'_>, version: i64) -> Result<()> {
    if (0..=47).contains(&version) {
        discovery::ordered::migrate_048(transaction)?;
    }
    if (0..=48).contains(&version) {
        transaction.execute_batch(include_str!("049-retained-readers.sql"))?;
    }
    if (0..=49).contains(&version) {
        transaction.execute_batch(include_str!("050-linked-station-context.sql"))?;
    }
    if (0..=50).contains(&version) {
        transaction.execute_batch(include_str!("051-retained-excerpts.sql"))?;
    }
    if (0..=51).contains(&version) {
        transaction.execute_batch(include_str!("052-claims.sql"))?;
    }
    if (0..=52).contains(&version) {
        transaction.execute_batch(include_str!("053-completion-holds.sql"))?;
    }
    if (0..=53).contains(&version) {
        transaction.execute_batch(include_str!("054-claim-passages.sql"))?;
    }
    if (0..=54).contains(&version) {
        transaction.execute_batch(include_str!("055-recognition-evidence-failures.sql"))?;
    }
    if (0..=55).contains(&version) {
        transaction.execute_batch(include_str!("056-host-resources.sql"))?;
    }
    if (0..=56).contains(&version) {
        translations::migrate_057(transaction)?;
    }
    if (0..=57).contains(&version) {
        source_maintenance::migrate_058(transaction)?;
    }
    if (0..=58).contains(&version) {
        tasks::planner::migrate_059(transaction)?;
    }
    if (0..=59).contains(&version) {
        publication_log::migrate_060(transaction)?;
    }
    if (0..=60).contains(&version) {
        migrate_061(transaction)?;
    }
    if (0..=61).contains(&version) {
        knowledge::migrate_062(transaction)?;
    }
    if (0..=62).contains(&version) {
        worker_leases::migrate_063(transaction)?;
    }
    if (0..=63).contains(&version) {
        news_items::migrate_064(transaction)?;
    }
    if (0..=64).contains(&version) {
        signals::migrate_065(transaction)?;
    }
    if (0..=65).contains(&version) {
        crypto::migrate_066(transaction)?;
    }
    if (0..=66).contains(&version) {
        news_items::migrate_067(transaction)?;
    }
    if (0..=67).contains(&version) {
        transaction.execute_batch(include_str!("068-news-audio-links.sql"))?;
        let invalid: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
            [],
            |row| row.get(0),
        )?;
        if invalid {
            return Err(Error::CatalogIntegrity);
        }
    }
    if (0..=68).contains(&version) {
        news_items::migrate_069(transaction)?;
    } else if version != i64::from(SCHEMA_VERSION) {
        return Err(Error::FutureSchema {
            found: version,
            supported: i64::from(SCHEMA_VERSION),
        });
    }
    Ok(())
}

#[cfg(test)]
fn revert_068_for_tests(connection: &Connection) -> Result<()> {
    news_items::revert_069_for_tests(connection)?;
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema
         WHERE type = 'table' AND name = 'monitor_news_audio_links')",
        [],
        |row| row.get(0),
    )?;
    if exists {
        connection.execute_batch(
            "DROP TABLE monitor_news_audio_links;
             PRAGMA user_version = 67;",
        )?;
    }
    Ok(())
}

fn migrate_061(transaction: &rusqlite::Transaction<'_>) -> Result<()> {
    transaction.execute_batch(include_str!("061-media-stores-and-projections.sql"))?;
    transaction.execute(
        "UPDATE lexical_projection_meta
         SET log_epoch = (SELECT log_epoch FROM publication_log_meta WHERE id = 1)
         WHERE id = 1",
        [],
    )?;
    let violations: i64 =
        transaction.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Idempotent v61 -> v60 downgrade for migration/rollback tests.
#[cfg(test)]
pub(crate) fn revert_061_for_tests(connection: &Connection) -> Result<()> {
    knowledge::revert_062_for_tests(connection)?;
    let tables = [
        "media_stores",
        "media_object_locations",
        "media_move_receipts",
        "lexical_projection_meta",
        "lexical_projection_docs",
        "lexical_projection_trigrams",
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
        "DROP INDEX IF EXISTS idx_lexical_trigrams_lookup;
         DROP TABLE IF EXISTS lexical_projection_trigrams;
         DROP TABLE IF EXISTS lexical_projection_docs;
         DROP TABLE IF EXISTS lexical_projection_meta;
         DROP INDEX IF EXISTS idx_media_move_receipts_state;
         DROP TABLE IF EXISTS media_move_receipts;
         DROP TABLE IF EXISTS media_object_locations;
         DROP TABLE IF EXISTS media_stores;
         PRAGMA user_version = 60;",
    )?;
    Ok(())
}

pub(crate) fn validate_key(value: &str, field: &'static str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
    {
        return Err(Error::InvalidInput(field));
    }
    Ok(())
}

pub(crate) fn now_ms() -> Result<i64> {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis();
    i64::try_from(millis).map_err(|_| Error::InvalidInput("clock range"))
}
