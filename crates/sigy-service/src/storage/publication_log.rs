//! Durable, bounded, identity-only publication log (schema v60, #88).
//!
//! Records exact entity identities and commit order inside the single-writer catalog
//! transaction for transcripts, translations, corrections, findings, briefings, claims,
//! task publications/withdrawals, and terminal failed/interrupted jobs. Stores zero text
//! payloads and never records high-frequency segment seals.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    storage::{
        Store,
        query_work::{Limits, QueryWork},
    },
};

#[cfg(test)]
mod tests;

/// Maximum entries returned by a single `sigy changes` or `Operation::Changes` call.
pub const MAX_CHANGES_PAGE: u32 = 64;
const MAX_FIELD_BYTES: usize = 128;

/// Closed enumeration of durable catalog publication kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationKind {
    TranscriptRevision,
    TranslationRevision,
    TranscriptCorrection,
    Finding,
    Briefing,
    ClaimRevision,
    TaskPublication,
    TaskWithdrawal,
    JobFailed,
    JobInterrupted,
}

impl PublicationKind {
    /// Canonical SQL and wire string identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TranscriptRevision => "transcript_revision",
            Self::TranslationRevision => "translation_revision",
            Self::TranscriptCorrection => "transcript_correction",
            Self::Finding => "finding",
            Self::Briefing => "briefing",
            Self::ClaimRevision => "claim_revision",
            Self::TaskPublication => "task_publication",
            Self::TaskWithdrawal => "task_withdrawal",
            Self::JobFailed => "job_failed",
            Self::JobInterrupted => "job_interrupted",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "transcript_revision" => Ok(Self::TranscriptRevision),
            "translation_revision" => Ok(Self::TranslationRevision),
            "transcript_correction" => Ok(Self::TranscriptCorrection),
            "finding" => Ok(Self::Finding),
            "briefing" => Ok(Self::Briefing),
            "claim_revision" => Ok(Self::ClaimRevision),
            "task_publication" => Ok(Self::TaskPublication),
            "task_withdrawal" => Ok(Self::TaskWithdrawal),
            "job_failed" => Ok(Self::JobFailed),
            "job_interrupted" => Ok(Self::JobInterrupted),
            _ => Err(Error::CatalogIntegrity),
        }
    }
}

/// Authority origin of a committed publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationOrigin {
    User,
    Monitor,
    Task,
    System,
}

impl PublicationOrigin {
    /// Canonical SQL and wire string identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Monitor => "monitor",
            Self::Task => "task",
            Self::System => "system",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "user" => Ok(Self::User),
            "monitor" => Ok(Self::Monitor),
            "task" => Ok(Self::Task),
            "system" => Ok(Self::System),
            _ => Err(Error::CatalogIntegrity),
        }
    }
}

/// One identity-only committed publication entry (zero transcript or feed text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationEntry {
    pub seq: u64,
    pub cursor: String,
    pub committed_at_us: i64,
    pub kind: PublicationKind,
    pub entity_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub revision: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent_id: String,
    pub origin: PublicationOrigin,
}

/// Bounded read-only page of durable publications since a cursor or retention floor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangesPage {
    pub log_epoch: String,
    pub entries: Vec<PublicationEntry>,
    pub next_cursor: String,
    pub earliest_cursor: String,
    pub latest_cursor: String,
    pub truncated: bool,
    pub counts_by_kind: BTreeMap<String, u64>,
}

/// Migration 060: create the transactional `publication_log` and metadata tables.
///
/// # Errors
/// Fails closed if schema invariants or foreign key checks fail.
pub(in crate::storage) fn migrate_060(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(include_str!("060-publication-log.sql"))?;
    let epoch = generate_epoch_hex()?;
    tx.execute(
        "UPDATE publication_log_meta SET log_epoch = ?1 WHERE id = 1",
        [&epoch],
    )?;
    let violations: i64 =
        tx.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Idempotent v60 -> v59 downgrade for migration/rollback tests.
#[cfg(test)]
pub(crate) fn revert_060_for_tests(connection: &Connection) -> Result<()> {
    crate::storage::revert_061_for_tests(connection)?;
    let has_meta: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'publication_log_meta')",
        [],
        |row| row.get(0),
    )?;
    let has_log: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'publication_log')",
        [],
        |row| row.get(0),
    )?;
    if !has_meta && !has_log {
        return Ok(());
    }
    connection.execute_batch(
        "DROP TRIGGER IF EXISTS publication_log_no_update;
         DROP INDEX IF EXISTS idx_publication_log_committed;
         DROP TABLE IF EXISTS publication_log;
         DROP TABLE IF EXISTS publication_log_meta;
         PRAGMA user_version = 59;",
    )?;
    Ok(())
}

fn generate_epoch_hex() -> Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::CatalogIntegrity)?;
    let mut out = String::with_capacity(32);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

fn bounded_ascii_field(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= MAX_FIELD_BYTES {
        return trimmed.to_owned();
    }
    let mut end = MAX_FIELD_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_owned()
}

/// Convert a millisecond timestamp safely into microseconds for `publication_log`.
#[must_use]
pub(in crate::storage) const fn ms_to_us(now_ms: i64) -> i64 {
    if now_ms <= 0 {
        0
    } else {
        now_ms.saturating_mul(1_000)
    }
}

/// Look up the earliest recorded interest authority for a recognition or translation job.
pub(in crate::storage) fn job_origin(
    connection: &Connection,
    family: &str,
    job_id: &str,
) -> Result<PublicationOrigin> {
    let authority: Option<String> = connection
        .query_row(
            "SELECT authority FROM job_interests WHERE family = ?1 AND job_id = ?2 ORDER BY created_ms ASC, rowid ASC LIMIT 1",
            params![family, job_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match authority.as_deref() {
        Some("task") => PublicationOrigin::Task,
        Some("monitor") => PublicationOrigin::Monitor,
        Some("direct") => PublicationOrigin::User,
        _ => PublicationOrigin::System,
    })
}

/// Append one identity-only publication inside the caller's active catalog transaction.
/// Prunes entries past retention in the same transaction so `earliest_retained_seq` stays exact.
pub(in crate::storage) fn append_in_tx(
    tx: &Connection,
    kind: PublicationKind,
    entity_id: &str,
    revision: &str,
    parent_id: &str,
    origin: PublicationOrigin,
    committed_at_us: i64,
) -> Result<u64> {
    let entity = bounded_ascii_field(entity_id);
    if entity.is_empty() {
        return Err(Error::InvalidInput("publication entity ID"));
    }
    let rev = bounded_ascii_field(revision);
    let parent = bounded_ascii_field(parent_id);
    let committed_at_us = committed_at_us.max(0);

    let (max_rows, max_age_ms, earliest_seq, next_seq): (i64, i64, i64, i64) = tx.query_row(
        "SELECT retention_max_rows, retention_max_age_ms, earliest_retained_seq, next_seq
         FROM publication_log_meta WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;

    tx.execute(
        "INSERT INTO publication_log(seq, committed_at_us, kind, entity_id, revision, parent_id, origin)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            next_seq,
            committed_at_us,
            kind.as_str(),
            entity,
            rev,
            parent,
            origin.as_str(),
        ],
    )?;

    let new_next_seq = next_seq.checked_add(1).ok_or(Error::StorageIntegrity)?;
    let count_cutoff_seq = new_next_seq.saturating_sub(max_rows).max(1);
    let age_cutoff_us = committed_at_us.saturating_sub(max_age_ms.saturating_mul(1_000));

    // Delete entries pruned by row count OR age cutoff. Note: `age_cutoff_us == 0` never
    // deletes rows since `committed_at_us >= 0`, preserving deterministic fake-clock tests.
    let mut new_earliest = earliest_seq.max(count_cutoff_seq);
    if age_cutoff_us > 0
        && let Some(max_expired_seq) = tx.query_row(
            "SELECT max(seq) FROM publication_log WHERE committed_at_us < ?1",
            [age_cutoff_us],
            |row| row.get::<_, Option<i64>>(0),
        )?
        && max_expired_seq >= new_earliest
    {
        new_earliest = max_expired_seq.saturating_add(1);
    }
    if new_earliest > earliest_seq {
        tx.execute("DELETE FROM publication_log WHERE seq < ?1", [new_earliest])?;
    }

    tx.execute(
        "UPDATE publication_log_meta
         SET earliest_retained_seq = ?1, next_seq = ?2
         WHERE id = 1",
        params![new_earliest, new_next_seq],
    )?;

    u64::try_from(next_seq).map_err(|_| Error::StorageIntegrity)
}

fn format_cursor(epoch: &str, seq: u64) -> String {
    format!("{epoch}:{seq}")
}

fn parse_cursor(raw: &str) -> Result<(&str, u64)> {
    let trimmed = raw.trim();
    let Some((epoch, seq_raw)) = trimmed.split_once(':') else {
        return Err(Error::InvalidInput(
            "change cursor format (expected EPOCH:SEQ)",
        ));
    };
    if epoch.len() < 16
        || epoch.len() > 64
        || !epoch
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(Error::InvalidInput("change cursor epoch"));
    }
    let seq = seq_raw
        .parse::<u64>()
        .map_err(|_| Error::InvalidInput("change cursor sequence"))?;
    Ok((epoch, seq))
}

struct MetaRow {
    epoch: String,
    earliest_retained_seq: u64,
    latest_seq: u64,
}

fn read_meta(connection: &Connection) -> Result<MetaRow> {
    let (epoch, earliest_i64, next_i64): (String, i64, i64) = connection.query_row(
        "SELECT log_epoch, earliest_retained_seq, next_seq FROM publication_log_meta WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    if earliest_i64 < 1 || next_i64 < earliest_i64 {
        return Err(Error::CatalogIntegrity);
    }
    let earliest_retained_seq = u64::try_from(earliest_i64).map_err(|_| Error::CatalogIntegrity)?;
    let next_seq = u64::try_from(next_i64).map_err(|_| Error::CatalogIntegrity)?;
    Ok(MetaRow {
        epoch,
        earliest_retained_seq,
        latest_seq: next_seq.saturating_sub(1),
    })
}

impl Store {
    /// Rotate the library-scoped publication log epoch (called during backup restore so
    /// cursors from an earlier library or restore lineage deterministically yield `cursor_other_epoch`).
    /// # Errors
    /// Fails if the metadata row is missing or the catalog cannot commit.
    pub(crate) fn rotate_publication_log_epoch(&mut self) -> Result<String> {
        let epoch = generate_epoch_hex()?;
        let changed = self.connection.execute(
            "UPDATE publication_log_meta SET log_epoch = ?1 WHERE id = 1",
            [&epoch],
        )?;
        if changed != 1 {
            return Err(Error::CatalogIntegrity);
        }
        Ok(epoch)
    }

    /// Read durable publications after `since` (or from earliest retained when omitted).
    ///
    /// When `allow_truncated` is false (default for `sigy changes --since CURSOR`), an expired
    /// or cross-epoch cursor returns `Error::CursorExpired` or `Error::CursorOtherEpoch`.
    /// When `allow_truncated` is true (used by MCP `events/poll` and client resync summaries),
    /// an expired or cross-epoch cursor starts from the earliest retained entry with `truncated = true`.
    ///
    /// # Errors
    /// Refuses invalid limits (`1..=64`), malformed cursors, cross-epoch/expired cursors when
    /// `allow_truncated` is false, or cooperative SQL budget exhaustion.
    pub fn read_changes(
        &self,
        since: Option<&str>,
        limit: u32,
        allow_truncated: bool,
    ) -> Result<ChangesPage> {
        if !(1..=MAX_CHANGES_PAGE).contains(&limit) {
            return Err(Error::InvalidInput("changes page limit must be 1 to 64"));
        }
        let work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
        let result = self.read_changes_in_work(since, limit, allow_truncated, &work);
        work.finish()?;
        result
    }

    fn read_changes_in_work(
        &self,
        since: Option<&str>,
        limit: u32,
        allow_truncated: bool,
        work: &QueryWork<'_>,
    ) -> Result<ChangesPage> {
        let meta = read_meta(&self.connection)?;
        let floor_cursor_seq = meta.earliest_retained_seq.saturating_sub(1);
        let earliest_cursor = format_cursor(&meta.epoch, floor_cursor_seq);
        let latest_cursor = format_cursor(&meta.epoch, meta.latest_seq);

        let (start_after_seq, truncated) = match since {
            None => (floor_cursor_seq, meta.earliest_retained_seq > 1),
            Some(raw) => {
                let (cursor_epoch, cursor_seq) = parse_cursor(raw)?;
                if cursor_epoch != meta.epoch {
                    if !allow_truncated {
                        return Err(Error::CursorOtherEpoch);
                    }
                    (floor_cursor_seq, true)
                } else if cursor_seq < floor_cursor_seq || cursor_seq > meta.latest_seq {
                    if !allow_truncated {
                        return Err(Error::CursorExpired);
                    }
                    (floor_cursor_seq, true)
                } else {
                    (cursor_seq, false)
                }
            }
        };

        let start_i64 = i64::try_from(start_after_seq).map_err(|_| Error::CatalogIntegrity)?;
        let mut stmt = self.connection.prepare(
            "SELECT seq, committed_at_us, kind, entity_id, revision, parent_id, origin
             FROM publication_log
             WHERE seq > ?1
             ORDER BY seq ASC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![start_i64, i64::from(limit)], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        work.check()?;

        let mut entries = Vec::with_capacity(rows.len());
        let mut counts_by_kind = BTreeMap::new();
        for (seq_i64, committed_at_us, kind_raw, entity_id, revision, parent_id, origin_raw) in rows
        {
            let seq = u64::try_from(seq_i64).map_err(|_| Error::CatalogIntegrity)?;
            let kind = PublicationKind::parse(&kind_raw)?;
            let origin = PublicationOrigin::parse(&origin_raw)?;
            *counts_by_kind
                .entry(kind.as_str().to_owned())
                .or_insert(0_u64) += 1;
            entries.push(PublicationEntry {
                seq,
                cursor: format_cursor(&meta.epoch, seq),
                committed_at_us,
                kind,
                entity_id,
                revision,
                parent_id,
                origin,
            });
        }

        let next_seq = entries.last().map_or(start_after_seq, |entry| entry.seq);
        let next_cursor = format_cursor(&meta.epoch, next_seq);

        Ok(ChangesPage {
            log_epoch: meta.epoch,
            entries,
            next_cursor,
            earliest_cursor,
            latest_cursor,
            truncated,
            counts_by_kind,
        })
    }

    /// Audit `publication_log` and `publication_log_meta` invariants at `Store::open`.
    /// # Errors
    /// Fails closed on missing/corrupt metadata or out-of-range sequences.
    pub(crate) fn audit_publication_log(&self) -> Result<()> {
        let meta_count: i64 =
            self.connection
                .query_row("SELECT count(*) FROM publication_log_meta", [], |row| {
                    row.get(0)
                })?;
        if meta_count != 1 {
            return Err(Error::CatalogIntegrity);
        }
        let meta = read_meta(&self.connection)?;
        if parse_cursor(&format_cursor(&meta.epoch, 0)).is_err() {
            return Err(Error::CatalogIntegrity);
        }
        let (min_seq, max_seq): (Option<i64>, Option<i64>) = self.connection.query_row(
            "SELECT min(seq), max(seq) FROM publication_log",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if let Some(min_seq) = min_seq {
            let min_u64 = u64::try_from(min_seq).map_err(|_| Error::CatalogIntegrity)?;
            if min_u64 < meta.earliest_retained_seq {
                return Err(Error::CatalogIntegrity);
            }
        }
        if let Some(max_seq) = max_seq {
            let max_u64 = u64::try_from(max_seq).map_err(|_| Error::CatalogIntegrity)?;
            if max_u64 > meta.latest_seq {
                return Err(Error::CatalogIntegrity);
            }
        }
        Ok(())
    }
}
