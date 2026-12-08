//! Bounded local source validations and immutable candidate endpoint repairs (EX-04).

#[cfg(test)]
use rusqlite::Connection;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::{
    Store, now_ms,
    resources::{ResourceRequest, WorkloadClass, acquire_in, release_in},
    sources::{read_source, register_source_in},
    validate_key,
};
use crate::{
    Error, Result,
    discovery::{Station, validate_station_id},
    sources::{HttpHop, HttpSource, unsafe_display},
};

pub const MIN_VALIDATION_BYTES: u64 = 4 * 1024;
pub const MAX_VALIDATION_BYTES: u64 = 1024 * 1024;
pub const DEFAULT_VALIDATION_BYTES: u64 = 256 * 1024;
pub const MIN_VALIDATION_MS: u64 = 1_000;
pub const MAX_VALIDATION_MS: u64 = 15_000;
pub const DEFAULT_VALIDATION_MS: u64 = 8_000;
const MAX_SOURCE_VALIDATIONS: u32 = 4096;
const MAX_SOURCE_REPAIRS: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairSourceKind {
    DirectoryRefresh,
    ValidationRedirect,
    Explicit,
}

impl RepairSourceKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DirectoryRefresh => "directory_refresh",
            Self::ValidationRedirect => "validation_redirect",
            Self::Explicit => "explicit",
        }
    }
}

impl std::str::FromStr for RepairSourceKind {
    type Err = Error;
    fn from_str(value: &str) -> Result<Self> {
        match value {
            "directory_refresh" => Ok(Self::DirectoryRefresh),
            "validation_redirect" => Ok(Self::ValidationRedirect),
            "explicit" => Ok(Self::Explicit),
            _ => Err(Error::SourceIntegrity),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceValidationView {
    pub id: String,
    pub source_revision: String,
    pub state: String,
    pub started_ms: i64,
    pub completed_ms: Option<i64>,
    pub max_bytes: u64,
    pub max_ms: u64,
    pub decode_check: bool,
    pub final_origin: Option<String>,
    pub route: Vec<HttpHop>,
    pub declared_content_type: Option<String>,
    pub bytes_received: u64,
    pub decoded_microseconds: Option<u64>,
    pub format: Option<String>,
    pub failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRepairView {
    pub id: String,
    pub parent_revision: String,
    pub station_id: Option<String>,
    pub candidate_origin: String,
    pub candidate_source_kind: RepairSourceKind,
    pub validation_id: Option<String>,
    pub state: String,
    pub child_revision: Option<String>,
    pub proposed_ms: i64,
    pub decided_ms: Option<i64>,
    pub failure: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ValidationRequest {
    pub id: String,
    pub source_revision: String,
    pub max_bytes: u64,
    pub max_ms: u64,
    pub decode_check: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ValidationSuccess {
    pub final_origin: String,
    pub route: Vec<HttpHop>,
    pub declared_content_type: Option<String>,
    pub bytes_received: u64,
    pub decoded_microseconds: Option<u64>,
    pub format: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RepairProposal {
    pub id: String,
    pub parent_revision: String,
    pub station_id: Option<String>,
    pub candidate_endpoint: String,
    pub candidate_source_kind: RepairSourceKind,
    pub validation_id: Option<String>,
}

fn validate_maintenance_id(value: &str, field: &'static str) -> Result<()> {
    validate_key(value, field)?;
    if value.len() > 64 {
        return Err(Error::InvalidInput(field));
    }
    Ok(())
}

fn claim_owner(id: &str) -> String {
    format!("sv:{id}")
}

pub(in crate::storage) fn migrate_058(transaction: &rusqlite::Transaction<'_>) -> Result<()> {
    transaction.execute_batch(include_str!("058-places-and-source-maintenance.sql"))?;
    let mut statement = transaction.prepare(
        "SELECT id, metadata_json FROM directory_stations WHERE provider = 'radio_browser' ORDER BY id",
    )?;
    let mut rows = statement.query([])?;
    let mut count = 0u32;
    while let Some(row) = rows.next()? {
        count += 1;
        if count > crate::discovery::MAX_CACHED_STATIONS {
            return Err(Error::SourceIntegrity);
        }
        let id: String = row.get(0)?;
        let json: String = row.get(1)?;
        let station: Station = serde_json::from_str(&json)?;
        station.validate()?;
        if station.id != id {
            return Err(Error::SourceIntegrity);
        }
        transaction.execute(
            "UPDATE directory_stations SET latitude = ?1, longitude = ?2 WHERE provider = 'radio_browser' AND id = ?3",
            params![station.latitude, station.longitude, id],
        )?;
    }
    Ok(())
}

#[cfg(test)]
pub(in crate::storage) fn revert_058_for_tests(connection: &Connection) -> Result<()> {
    crate::storage::tasks::planner::revert_059_for_tests(connection)?;
    let has_lat: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('directory_stations') WHERE name = 'latitude')",
        [],
        |row| row.get(0),
    )?;
    let has_lon: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('directory_stations') WHERE name = 'longitude')",
        [],
        |row| row.get(0),
    )?;
    let has_pages: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('directory_refresh_policies') WHERE name = 'max_pages')",
        [],
        |row| row.get(0),
    )?;
    let has_validations: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'source_validations')",
        [],
        |row| row.get(0),
    )?;
    if !has_lat && !has_lon && !has_pages && !has_validations {
        return Ok(());
    }
    connection.execute_batch(
        "DROP TABLE IF EXISTS source_repairs;
         DROP TABLE IF EXISTS source_validations;
         DROP INDEX IF EXISTS directory_station_coords;",
    )?;
    if has_lat {
        connection.execute_batch("ALTER TABLE directory_stations DROP COLUMN latitude;")?;
    }
    if has_lon {
        connection.execute_batch("ALTER TABLE directory_stations DROP COLUMN longitude;")?;
    }
    if has_pages {
        connection
            .execute_batch("ALTER TABLE directory_refresh_policies DROP COLUMN max_pages;")?;
    }
    connection.execute_batch("PRAGMA user_version = 57;")?;
    Ok(())
}

impl Store {
    /// Admit one bounded local stream validation inside non-capture host headroom.
    /// Returns `Ok(true)` if newly admitted, `Ok(false)` on exact idempotent replay.
    /// # Errors
    /// Rejects invalid parameters, unknown revisions, conflicting replay, or exhausted headroom.
    pub(crate) fn begin_source_validation(&mut self, request: &ValidationRequest) -> Result<bool> {
        validate_maintenance_id(&request.id, "validation ID")?;
        validate_key(&request.source_revision, "source revision ID")?;
        if !(MIN_VALIDATION_BYTES..=MAX_VALIDATION_BYTES).contains(&request.max_bytes) {
            return Err(Error::InvalidInput(
                "validation max bytes must be 4 KiB to 1 MiB",
            ));
        }
        if !(MIN_VALIDATION_MS..=MAX_VALIDATION_MS).contains(&request.max_ms) {
            return Err(Error::InvalidInput(
                "validation max duration must be 1 to 15 seconds",
            ));
        }
        let now = now_ms()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if read_source(&tx, &request.source_revision)?.is_none() {
            return Err(Error::NotFound);
        }
        let existing: Option<(String, i64, i64, bool)> = tx
            .query_row(
                "SELECT source_revision, max_bytes, max_ms, decode_check FROM source_validations WHERE id = ?1",
                [&request.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        if let Some((revision, max_bytes, max_ms, decode_check)) = existing {
            if revision != request.source_revision
                || max_bytes
                    != i64::try_from(request.max_bytes).map_err(|_| Error::SourceIntegrity)?
                || max_ms != i64::try_from(request.max_ms).map_err(|_| Error::SourceIntegrity)?
                || decode_check != request.decode_check
            {
                return Err(Error::IdempotencyConflict);
            }
            return Ok(false);
        }
        let (count, active): (u32, u32) = tx.query_row(
            "SELECT count(*), coalesce(sum(state = 'running'), 0) FROM source_validations",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if count >= MAX_SOURCE_VALIDATIONS || active != 0 {
            return Err(Error::InvalidInput("source validation capacity reached"));
        }
        let claim = ResourceRequest::verification(&claim_owner(&request.id), 1);
        acquire_in(&tx, &claim, now)?;
        tx.execute(
            "INSERT INTO source_validations(id, source_revision, state, started_ms, max_bytes, max_ms, decode_check) VALUES (?1, ?2, 'running', ?3, ?4, ?5, ?6)",
            params![
                request.id,
                request.source_revision,
                now,
                i64::try_from(request.max_bytes).map_err(|_| Error::SourceIntegrity)?,
                i64::try_from(request.max_ms).map_err(|_| Error::SourceIntegrity)?,
                request.decode_check,
            ],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn finish_source_validation(
        &mut self,
        id: &str,
        result: &ValidationSuccess,
    ) -> Result<()> {
        validate_maintenance_id(id, "validation ID")?;
        if result.final_origin.is_empty()
            || result.final_origin.len() > 2048
            || result.final_origin.chars().any(unsafe_display)
        {
            return Err(Error::InvalidInput("validation final origin"));
        }
        if let Some(format) = &result.format
            && !crate::storage::dvr::retained_format(format)
        {
            return Err(Error::InvalidInput("validation decoded format"));
        }
        let route_json = serde_json::to_string(&result.route)?;
        if route_json.len() > 16_384 {
            return Err(Error::InvalidInput("validation route size"));
        }
        let now = now_ms()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let source_revision: String = tx
            .query_row(
                "SELECT source_revision FROM source_validations WHERE id = ?1 AND state = 'running'",
                [id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(Error::RequestState)?;
        let source = read_source(&tx, &source_revision)?.ok_or(Error::SourceIntegrity)?;
        source.source.validate_route(&result.route)?;
        let updated = tx.execute(
            "UPDATE source_validations SET state = 'completed', completed_ms = ?2, final_origin = ?3, http_route_json = ?4, declared_content_type = ?5, bytes_received = ?6, decoded_microseconds = ?7, format = ?8 WHERE id = ?1 AND state = 'running'",
            params![
                id,
                now,
                result.final_origin,
                route_json,
                result.declared_content_type,
                i64::try_from(result.bytes_received).map_err(|_| Error::SourceIntegrity)?,
                result
                    .decoded_microseconds
                    .map(|us| i64::try_from(us).map_err(|_| Error::SourceIntegrity))
                    .transpose()?,
                result.format,
            ],
        )?;
        if updated != 1 {
            return Err(Error::RequestState);
        }
        release_in(
            &tx,
            WorkloadClass::Verification,
            &claim_owner(id),
            now,
            "completed",
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn fail_source_validation(&mut self, id: &str, reason: &str) -> Result<()> {
        validate_maintenance_id(id, "validation ID")?;
        let detail = sanitize_failure(reason);
        let now = now_ms()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE source_validations SET state = 'failed', completed_ms = ?2, failure = ?3 WHERE id = ?1 AND state = 'running'",
            params![id, now, detail],
        )?;
        if updated != 1 {
            return Err(Error::RequestState);
        }
        release_in(
            &tx,
            WorkloadClass::Verification,
            &claim_owner(id),
            now,
            "failed",
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn recover_source_validations(&mut self) -> Result<()> {
        let now = now_ms()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let running: Vec<String> = {
            let mut stmt =
                tx.prepare("SELECT id FROM source_validations WHERE state = 'running'")?;
            stmt.query_map([], |row| row.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        };
        for id in running {
            tx.execute(
                "UPDATE source_validations SET state = 'interrupted', completed_ms = ?2, failure = 'service stopped before validation completed' WHERE id = ?1 AND state = 'running'",
                params![id, now],
            )?;
            let _ = release_in(
                &tx,
                WorkloadClass::Verification,
                &claim_owner(&id),
                now,
                "interrupted",
            );
        }
        tx.commit()?;
        Ok(())
    }

    /// # Errors
    /// Rejects malformed IDs, missing records, or corrupted validation rows.
    pub fn source_validation(&self, id: &str) -> Result<SourceValidationView> {
        validate_maintenance_id(id, "validation ID")?;
        self.connection
            .query_row(
                "SELECT id, source_revision, state, started_ms, completed_ms, max_bytes, max_ms, decode_check, final_origin, http_route_json, declared_content_type, bytes_received, decoded_microseconds, format, failure FROM source_validations WHERE id = ?1",
                [id],
                read_validation_row,
            )
            .optional()?
            .ok_or(Error::NotFound)?
    }

    /// Latest recorded local validation for one source revision, if any.
    /// # Errors
    /// Rejects malformed IDs or corrupt rows.
    pub fn latest_source_validation(
        &self,
        source_revision: &str,
    ) -> Result<Option<SourceValidationView>> {
        validate_key(source_revision, "source revision ID")?;
        self.connection
            .query_row(
                "SELECT id, source_revision, state, started_ms, completed_ms, max_bytes, max_ms, decode_check, final_origin, http_route_json, declared_content_type, bytes_received, decoded_microseconds, format, failure FROM source_validations WHERE source_revision = ?1 ORDER BY started_ms DESC, id DESC LIMIT 1",
                [source_revision],
                read_validation_row,
            )
            .optional()?
            .transpose()
    }

    /// Propose an immutable candidate endpoint repair for an existing source revision.
    /// Performs no network I/O. Enforces the parent revision's network scope and redirect policy.
    /// # Errors
    /// Rejects missing parents, policy violations, conflicting replay, or capacity exhaustion.
    pub fn propose_source_repair(&mut self, proposal: &RepairProposal) -> Result<SourceRepairView> {
        validate_maintenance_id(&proposal.id, "repair ID")?;
        validate_key(&proposal.parent_revision, "source revision ID")?;
        if let Some(station_id) = &proposal.station_id {
            validate_station_id(station_id)?;
        }
        if let Some(validation_id) = &proposal.validation_id {
            validate_maintenance_id(validation_id, "validation ID")?;
        }
        let now = now_ms()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let parent = read_source(&tx, &proposal.parent_revision)?.ok_or(Error::NotFound)?;
        let candidate = HttpSource::new(
            parent.source.name(),
            &proposal.candidate_endpoint,
            parent.source.network(),
        )?;
        let candidate_origin = candidate.origin();
        if candidate.endpoint() == parent.source.endpoint() {
            return Err(Error::InvalidInput(
                "repair candidate endpoint matches the current revision",
            ));
        }
        if proposal.candidate_source_kind == RepairSourceKind::ValidationRedirect {
            parent
                .source
                .redirect_target(&proposal.candidate_endpoint)?;
        }
        validate_repair_references(&tx, proposal, &candidate)?;
        let existing = find_existing_repair(&tx, &proposal.id)?;
        if let Some(existing) = existing {
            if !existing.matches(proposal, candidate.endpoint()) {
                return Err(Error::IdempotencyConflict);
            }
            drop(tx);
            return self.source_repair(&proposal.id);
        }
        let count: u32 = tx.query_row("SELECT count(*) FROM source_repairs", [], |r| r.get(0))?;
        if count >= MAX_SOURCE_REPAIRS {
            return Err(Error::InvalidInput("source repair capacity reached"));
        }
        tx.execute(
            "INSERT INTO source_repairs(id, parent_revision, station_id, candidate_endpoint, candidate_origin, candidate_source_kind, validation_id, state, proposed_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'proposed', ?8)",
            params![
                proposal.id,
                proposal.parent_revision,
                proposal.station_id,
                candidate.endpoint(),
                candidate_origin,
                proposal.candidate_source_kind.as_str(),
                proposal.validation_id,
                now,
            ],
        )?;
        tx.commit()?;
        self.source_repair(&proposal.id)
    }

    /// Accept a proposed repair by registering a brand-new immutable source revision.
    /// Leaves the parent revision, recordings, captures, and favorites untouched.
    /// Performs no network I/O.
    /// # Errors
    /// Rejects unknown repairs, conflicting replay, or invalid linked station metadata.
    pub fn accept_source_repair(
        &mut self,
        id: &str,
        child_revision: &str,
    ) -> Result<SourceRepairView> {
        validate_maintenance_id(id, "repair ID")?;
        validate_key(child_revision, "child source revision ID")?;
        let now = now_ms()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (parent_revision, station_id, candidate_endpoint, state, existing_child): (
            String,
            Option<String>,
            String,
            String,
            Option<String>,
        ) = tx
            .query_row(
                "SELECT parent_revision, station_id, candidate_endpoint, state, child_revision FROM source_repairs WHERE id = ?1",
                [id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if state == "accepted" {
            if existing_child.as_deref() == Some(child_revision) {
                drop(tx);
                return self.source_repair(id);
            }
            return Err(Error::IdempotencyConflict);
        }
        if state != "proposed" {
            return Err(Error::RequestState);
        }
        let parent = read_source(&tx, &parent_revision)?.ok_or(Error::SourceIntegrity)?;
        let candidate = HttpSource::new(
            parent.source.name(),
            &candidate_endpoint,
            parent.source.network(),
        )?
        .with_redirects(parent.source.redirects())?;
        let admission = register_source_in(&tx, child_revision, &candidate)?;
        if !admission.newly_created {
            return Err(Error::IdempotencyConflict);
        }
        if let Some(station_id) = &station_id {
            let station_row: Option<(String, String)> = tx
                .query_row(
                    "SELECT metadata_json, endpoint FROM directory_stations WHERE provider = 'radio_browser' AND id = ?1",
                    [station_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((json, endpoint)) = station_row {
                let mut station: Station = serde_json::from_str(&json)?;
                station.validate()?;
                if endpoint == candidate.endpoint() && station.stream_origin == candidate.origin() {
                    tx.execute(
                        "INSERT INTO source_directory_links(source_revision, provider, station_id, metadata_json) VALUES (?1, ?2, ?3, ?4)",
                        params![child_revision, station.provider, station_id, json],
                    )?;
                } else {
                    // Candidate came from a redirect or explicit override: update the recorded
                    // stream_origin snapshot so source_directory_links audit stays consistent.
                    station.stream_origin = candidate.origin();
                    let updated_json = serde_json::to_string(&station)?;
                    tx.execute(
                        "INSERT INTO source_directory_links(source_revision, provider, station_id, metadata_json) VALUES (?1, ?2, ?3, ?4)",
                        params![child_revision, station.provider, station_id, updated_json],
                    )?;
                }
            }
        }
        tx.execute(
            "UPDATE source_repairs SET state = 'accepted', child_revision = ?2, decided_ms = ?3 WHERE id = ?1 AND state = 'proposed'",
            params![id, child_revision, now],
        )?;
        tx.commit()?;
        self.source_repair(id)
    }

    /// Reject a proposed repair without creating a source revision.
    /// # Errors
    /// Rejects missing or already-decided repairs.
    pub fn reject_source_repair(&mut self, id: &str, reason: &str) -> Result<SourceRepairView> {
        validate_maintenance_id(id, "repair ID")?;
        let detail = sanitize_failure(reason);
        let now = now_ms()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (state, existing_reason): (String, Option<String>) = tx
            .query_row(
                "SELECT state, failure FROM source_repairs WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if state == "rejected" {
            if existing_reason.as_deref() == Some(detail.as_str()) {
                drop(tx);
                return self.source_repair(id);
            }
            return Err(Error::IdempotencyConflict);
        }
        if state != "proposed" {
            return Err(Error::RequestState);
        }
        tx.execute(
            "UPDATE source_repairs SET state = 'rejected', decided_ms = ?2, failure = ?3 WHERE id = ?1 AND state = 'proposed'",
            params![id, now, detail],
        )?;
        tx.commit()?;
        self.source_repair(id)
    }

    /// # Errors
    /// Rejects malformed IDs, missing records, or corrupt rows.
    pub fn source_repair(&self, id: &str) -> Result<SourceRepairView> {
        validate_maintenance_id(id, "repair ID")?;
        self.connection
            .query_row(
                "SELECT id, parent_revision, station_id, candidate_origin, candidate_source_kind, validation_id, state, child_revision, proposed_ms, decided_ms, failure FROM source_repairs WHERE id = ?1",
                [id],
                read_repair_row,
            )
            .optional()?
            .ok_or(Error::NotFound)?
    }

    pub(crate) fn audit_source_maintenance(&self) -> Result<()> {
        let mut validations = self.connection.prepare(
            "SELECT id, source_revision, state, started_ms, completed_ms, max_bytes, max_ms, decode_check, final_origin, http_route_json, declared_content_type, bytes_received, decoded_microseconds, format, failure FROM source_validations",
        )?;
        for row in validations.query_map([], read_validation_row)? {
            let item = row??;
            if let Some(format) = &item.format
                && !crate::storage::dvr::retained_format(format)
            {
                return Err(Error::SourceIntegrity);
            }
            if item.state == "completed" {
                let source = read_source(&self.connection, &item.source_revision)?
                    .ok_or(Error::SourceIntegrity)?;
                source.source.validate_route(&item.route)?;
            }
        }
        let mut repairs = self.connection.prepare(
            "SELECT id, parent_revision, station_id, candidate_endpoint, candidate_origin, candidate_source_kind, validation_id, state, child_revision, proposed_ms, decided_ms, failure FROM source_repairs",
        )?;
        let mut rows = repairs.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let parent_revision: String = row.get(1)?;
            let station_id: Option<String> = row.get(2)?;
            let endpoint: String = row.get(3)?;
            let origin: String = row.get(4)?;
            let kind: String = row.get(5)?;
            let _validation_id: Option<String> = row.get(6)?;
            let state: String = row.get(7)?;
            let child_revision: Option<String> = row.get(8)?;
            validate_maintenance_id(&id, "repair ID")?;
            if let Some(station_id) = &station_id {
                validate_station_id(station_id)?;
            }
            let _ = kind.parse::<RepairSourceKind>()?;
            let parent =
                read_source(&self.connection, &parent_revision)?.ok_or(Error::SourceIntegrity)?;
            let candidate =
                HttpSource::new(parent.source.name(), &endpoint, parent.source.network())?;
            if candidate.origin() != origin {
                return Err(Error::SourceIntegrity);
            }
            if state == "accepted" {
                let child_id = child_revision.as_deref().ok_or(Error::SourceIntegrity)?;
                let child =
                    read_source(&self.connection, child_id)?.ok_or(Error::SourceIntegrity)?;
                if child.source.endpoint() != candidate.endpoint() {
                    return Err(Error::SourceIntegrity);
                }
            }
        }
        Ok(())
    }
}

fn sanitize_failure(reason: &str) -> String {
    let cleaned = reason
        .chars()
        .filter(|ch| !unsafe_display(*ch))
        .take(512)
        .collect::<String>();
    if cleaned.trim().is_empty() {
        "source maintenance failed".to_owned()
    } else {
        cleaned
    }
}

struct ExistingRepair {
    parent_revision: String,
    station_id: Option<String>,
    endpoint: String,
    kind: String,
    validation_id: Option<String>,
}

impl ExistingRepair {
    fn matches(&self, proposal: &RepairProposal, candidate_endpoint: &str) -> bool {
        self.parent_revision == proposal.parent_revision
            && self.station_id == proposal.station_id
            && self.endpoint == candidate_endpoint
            && self.kind == proposal.candidate_source_kind.as_str()
            && self.validation_id == proposal.validation_id
    }
}

fn validate_repair_references(
    tx: &rusqlite::Connection,
    proposal: &RepairProposal,
    candidate: &HttpSource,
) -> Result<()> {
    if let Some(validation_id) = &proposal.validation_id {
        let valid_parent: Option<String> = tx
            .query_row(
                "SELECT source_revision FROM source_validations WHERE id = ?1",
                [validation_id],
                |row| row.get(0),
            )
            .optional()?;
        if valid_parent.as_deref() != Some(proposal.parent_revision.as_str()) {
            return Err(Error::InvalidInput(
                "validation does not belong to parent revision",
            ));
        }
    }
    if let Some(station_id) = &proposal.station_id
        && proposal.candidate_source_kind == RepairSourceKind::DirectoryRefresh
    {
        let dir_endpoint: Option<String> = tx
            .query_row(
                "SELECT endpoint FROM directory_stations WHERE provider = 'radio_browser' AND id = ?1",
                [station_id],
                |row| row.get(0),
            )
            .optional()?;
        if dir_endpoint.as_deref() != Some(candidate.endpoint()) {
            return Err(Error::InvalidInput(
                "directory station endpoint does not match repair candidate",
            ));
        }
    }
    Ok(())
}

fn find_existing_repair(tx: &rusqlite::Connection, id: &str) -> Result<Option<ExistingRepair>> {
    Ok(tx
        .query_row(
            "SELECT parent_revision, station_id, candidate_endpoint, candidate_source_kind, validation_id FROM source_repairs WHERE id = ?1",
            [id],
            |row| {
                Ok(ExistingRepair {
                    parent_revision: row.get(0)?,
                    station_id: row.get(1)?,
                    endpoint: row.get(2)?,
                    kind: row.get(3)?,
                    validation_id: row.get(4)?,
                })
            },
        )
        .optional()?)
}

fn read_validation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<SourceValidationView>> {
    let id: String = row.get(0)?;
    let source_revision: String = row.get(1)?;
    let state: String = row.get(2)?;
    let started_ms: i64 = row.get(3)?;
    let completed_ms: Option<i64> = row.get(4)?;
    let max_bytes: i64 = row.get(5)?;
    let max_ms: i64 = row.get(6)?;
    let decode_check: bool = row.get(7)?;
    let final_origin: Option<String> = row.get(8)?;
    let route_json: String = row.get(9)?;
    let declared_content_type: Option<String> = row.get(10)?;
    let bytes_received: i64 = row.get(11)?;
    let decoded_microseconds: Option<i64> = row.get(12)?;
    let format: Option<String> = row.get(13)?;
    let failure: Option<String> = row.get(14)?;
    Ok((|| {
        let route: Vec<HttpHop> = serde_json::from_str(&route_json)?;
        Ok(SourceValidationView {
            id,
            source_revision,
            state,
            started_ms,
            completed_ms,
            max_bytes: u64::try_from(max_bytes).map_err(|_| Error::SourceIntegrity)?,
            max_ms: u64::try_from(max_ms).map_err(|_| Error::SourceIntegrity)?,
            decode_check,
            final_origin,
            route,
            declared_content_type,
            bytes_received: u64::try_from(bytes_received).map_err(|_| Error::SourceIntegrity)?,
            decoded_microseconds: decoded_microseconds
                .map(|us| u64::try_from(us).map_err(|_| Error::SourceIntegrity))
                .transpose()?,
            format,
            failure,
        })
    })())
}

fn read_repair_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<SourceRepairView>> {
    let id: String = row.get(0)?;
    let parent_revision: String = row.get(1)?;
    let station_id: Option<String> = row.get(2)?;
    let candidate_origin: String = row.get(3)?;
    let kind: String = row.get(4)?;
    let validation_id: Option<String> = row.get(5)?;
    let state: String = row.get(6)?;
    let child_revision: Option<String> = row.get(7)?;
    let proposed_ms: i64 = row.get(8)?;
    let decided_ms: Option<i64> = row.get(9)?;
    let failure: Option<String> = row.get(10)?;
    Ok((|| {
        Ok(SourceRepairView {
            id,
            parent_revision,
            station_id,
            candidate_origin,
            candidate_source_kind: kind.parse()?,
            validation_id,
            state,
            child_revision,
            proposed_ms,
            decided_ms,
            failure,
        })
    })())
}

#[cfg(test)]
mod tests;
