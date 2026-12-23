//! Generation-fenced remote worker registrations and leases (Wave 17).

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::{
    Store,
    query_work::{Limits, QueryWork},
    validate_key,
};
use crate::{
    Error, Result,
    worker_lease::{
        ContainmentKind, ExecutorClass, LeaseState, WorkerHeartbeatOutcome, WorkerLeaseView,
        WorkerRegistration, WorkerSnapshot, WorkerState, WorkerSubmissionOutcome, is_sha256,
        validate_profile_list,
    },
};

#[cfg(test)]
mod tests;

const MAX_WORKERS: i64 = 64;

/// Parameters required to grant a new generation-fenced worker attempt lease.
#[derive(Debug, Clone)]
pub struct GrantLeaseRequest<'a> {
    pub lease_id: &'a str,
    pub worker_id: &'a str,
    pub job_id: &'a str,
    pub job_kind: &'a str,
    pub spec_sha256: &'a str,
    pub paid_attempt: bool,
    pub reserved_micros: i64,
    pub lease_duration_ms: i64,
    pub now_ms: i64,
}

/// Parameters required to finalize one active worker attempt lease.
#[derive(Debug, Clone)]
pub struct CompleteLeaseRequest<'a> {
    pub lease_id: &'a str,
    pub worker_id: &'a str,
    pub attempt_generation: u32,
    pub succeeded: bool,
    pub output_sha256: &'a str,
    pub executor_device: &'a str,
    pub now_ms: i64,
}

/// Apply schema v63 migration (`worker_registrations`, `worker_leases`, `translation_memo_entries`).
///
/// # Errors
/// Fails closed if SQL migration execution or foreign-key checks fail.
pub(super) fn migrate_063(transaction: &Transaction<'_>) -> Result<()> {
    transaction.execute_batch(include_str!("063-worker-leases-and-memo.sql"))?;
    let violations: i64 =
        transaction.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Idempotent v63 -> v62 downgrade for migration/rollback tests.
#[cfg(test)]
pub(crate) fn revert_063_for_tests(connection: &Connection) -> Result<()> {
    crate::storage::news_items::revert_064_for_tests(connection)?;
    let tables = [
        "worker_registrations",
        "worker_leases",
        "translation_memo_entries",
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
        "DROP INDEX IF EXISTS idx_translation_memo_lru;
         DROP TABLE IF EXISTS translation_memo_entries;
         DROP TRIGGER IF EXISTS worker_lease_no_reopen;
         DROP TRIGGER IF EXISTS worker_lease_no_delete;
         DROP INDEX IF EXISTS idx_worker_leases_state_expiry;
         DROP TABLE IF EXISTS worker_leases;
         DROP TABLE IF EXISTS worker_registrations;
         PRAGMA user_version = 62;",
    )?;
    Ok(())
}

impl Store {
    /// Register or deterministically replay a worker registration (idempotent on identical attributes).
    ///
    /// # Errors
    /// Rejects malformed IDs/labels/bounds, excessive worker count, or conflicting registrations.
    pub fn register_worker(
        &mut self,
        id: &str,
        executor_class: ExecutorClass,
        device_label: &str,
        declared_profiles: &[String],
        max_concurrent_leases: u32,
        now_ms_val: i64,
    ) -> Result<WorkerRegistration> {
        validate_key(id, "worker ID")?;
        validate_device_label(device_label)?;
        let profiles_json = validate_profile_list(declared_profiles)?;
        if !(1..=64).contains(&max_concurrent_leases) || now_ms_val < 0 {
            return Err(Error::InvalidInput("worker concurrency or clock"));
        }

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = load_worker(&tx, id)? {
            if existing.executor_class == executor_class
                && existing.device_label == device_label.trim()
                && existing.declared_profiles == declared_profiles
                && existing.max_concurrent_leases == max_concurrent_leases
            {
                tx.commit()?;
                return Ok(existing);
            }
            return Err(Error::IdempotencyConflict);
        }
        let count: i64 = tx.query_row("SELECT count(*) FROM worker_registrations", [], |row| {
            row.get(0)
        })?;
        if count >= MAX_WORKERS {
            return Err(Error::Analysis("worker-limit"));
        }
        tx.execute(
            "INSERT INTO worker_registrations(
                id, executor_class, device_label, declared_profiles_json, state,
                max_concurrent_leases, created_ms, updated_ms
             ) VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?6, ?6)",
            params![
                id,
                executor_class.as_str(),
                device_label.trim(),
                profiles_json,
                i64::from(max_concurrent_leases),
                now_ms_val,
            ],
        )?;
        let created = load_worker(&tx, id)?.ok_or(Error::StorageIntegrity)?;
        tx.commit()?;
        Ok(created)
    }

    /// Transition a worker between `active`, `draining`, and `revoked`, revoking leased work if `revoked`.
    ///
    /// # Errors
    /// Returns `NotFound` for missing worker or refuses reactivating a permanently `revoked` worker.
    pub fn set_worker_state(
        &mut self,
        id: &str,
        state: WorkerState,
        now_ms_val: i64,
    ) -> Result<WorkerRegistration> {
        validate_key(id, "worker ID")?;
        if now_ms_val < 0 {
            return Err(Error::InvalidInput("worker state clock"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = load_worker(&tx, id)?.ok_or(Error::NotFound)?;
        if current.state == WorkerState::Revoked && state != WorkerState::Revoked {
            return Err(Error::InvalidInput("revoked worker cannot reactivate"));
        }
        tx.execute(
            "UPDATE worker_registrations SET state = ?1, updated_ms = ?2 WHERE id = ?3",
            params![state.as_str(), now_ms_val, id],
        )?;
        if state == WorkerState::Revoked {
            tx.execute(
                "UPDATE worker_leases
                 SET state = 'revoked', completed_ms = ?1,
                     uncertain_liability = CASE WHEN paid_attempt = 1 THEN 1 ELSE 0 END
                 WHERE worker_id = ?2 AND state IN ('leased', 'cancelling')",
                params![now_ms_val, id],
            )?;
        }
        let updated = load_worker(&tx, id)?.ok_or(Error::StorageIntegrity)?;
        tx.commit()?;
        Ok(updated)
    }

    /// List all registered workers ordered by ID.
    ///
    /// # Errors
    /// Fails closed on catalog integrity or cooperative SQL budget errors.
    pub fn list_workers(&self) -> Result<Vec<WorkerRegistration>> {
        let work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
        let res = load_all_workers(&self.connection, &work);
        work.finish()?;
        res
    }

    /// Read unified snapshot of registered workers, recent leases, occupancy counts, and memo stats.
    ///
    /// # Errors
    /// Fails closed on catalog integrity errors.
    pub fn worker_status_summary(&self) -> Result<WorkerSnapshot> {
        let workers = self.list_workers()?;
        let work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
        let leases = load_recent_leases(&self.connection, 128, &work)?;
        work.finish()?;
        let active_i64: i64 = self.connection.query_row(
            "SELECT count(*) FROM worker_leases WHERE state IN ('leased', 'cancelling')",
            [],
            |row| row.get(0),
        )?;
        let orphaned_paid_i64: i64 = self.connection.query_row(
            "SELECT count(*) FROM worker_leases WHERE state = 'orphaned' AND paid_attempt = 1",
            [],
            |row| row.get(0),
        )?;
        let memo = self.memo_stats()?;
        Ok(WorkerSnapshot {
            workers,
            leases,
            active_lease_count: u32::try_from(active_i64).unwrap_or(u32::MAX),
            orphaned_paid_count: u32::try_from(orphaned_paid_i64).unwrap_or(u32::MAX),
            memo,
        })
    }

    /// Grant a new generation-fenced lease for `job_id` to an active worker.
    ///
    /// # Errors
    /// Fails closed if the worker is inactive/full, the job already holds an active lease,
    /// inputs are invalid, or `lease_id` already exists with different parameters.
    pub fn grant_worker_lease(&mut self, req: &GrantLeaseRequest<'_>) -> Result<WorkerLeaseView> {
        validate_grant_request(req)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = load_lease(&tx, req.lease_id)? {
            if existing.worker_id == req.worker_id
                && existing.job_id == req.job_id
                && existing.spec_sha256 == req.spec_sha256
            {
                tx.commit()?;
                return Ok(existing);
            }
            return Err(Error::IdempotencyConflict);
        }
        let worker = load_worker(&tx, req.worker_id)?.ok_or(Error::NotFound)?;
        if worker.state != WorkerState::Active {
            return Err(Error::InvalidInput("worker is not active"));
        }
        let worker_active: i64 = tx.query_row(
            "SELECT count(*) FROM worker_leases WHERE worker_id = ?1 AND state IN ('leased', 'cancelling')",
            [req.worker_id],
            |row| row.get(0),
        )?;
        if worker_active >= i64::from(worker.max_concurrent_leases) {
            return Err(Error::Analysis("worker-lease-capacity"));
        }
        let job_active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM worker_leases WHERE job_id = ?1 AND state IN ('leased', 'cancelling'))",
            [req.job_id],
            |row| row.get(0),
        )?;
        if job_active {
            return Err(Error::Analysis("job-already-leased"));
        }
        let next_gen: i64 = tx.query_row(
            "SELECT coalesce(max(attempt_generation), 0) + 1 FROM worker_leases WHERE job_id = ?1",
            [req.job_id],
            |row| row.get(0),
        )?;
        let containment = match worker.executor_class {
            ExecutorClass::LocalProcess => ContainmentKind::DrainedLocal,
            ExecutorClass::RemoteMtls
            | ExecutorClass::RootlessContainer
            | ExecutorClass::K8sJob => ContainmentKind::FencedRemote,
        };
        let expires_ms = req
            .now_ms
            .checked_add(req.lease_duration_ms)
            .ok_or(Error::InvalidInput("lease clock overflow"))?;
        tx.execute(
            "INSERT INTO worker_leases(
                lease_id, worker_id, job_id, job_kind, attempt_generation, spec_sha256,
                state, containment_kind, paid_attempt, reserved_micros, granted_ms, heartbeat_ms, expires_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'leased', ?7, ?8, ?9, ?10, ?10, ?11)",
            params![
                req.lease_id,
                req.worker_id,
                req.job_id,
                req.job_kind,
                next_gen,
                req.spec_sha256,
                containment.as_str(),
                i64::from(req.paid_attempt),
                req.reserved_micros,
                req.now_ms,
                expires_ms,
            ],
        )?;
        let granted = load_lease(&tx, req.lease_id)?.ok_or(Error::StorageIntegrity)?;
        tx.commit()?;
        Ok(granted)
    }

    /// Renew lease expiration if the generation matches and return any pending cancellation signal.
    ///
    /// # Errors
    /// Returns `NotFound` or `Error::Analysis("stale-lease")` on expired, terminal, or mismatched generation/worker.
    pub fn heartbeat_worker_lease(
        &mut self,
        lease_id: &str,
        worker_id: &str,
        attempt_generation: u32,
        extend_ms: i64,
        now_ms_val: i64,
    ) -> Result<WorkerHeartbeatOutcome> {
        validate_key(lease_id, "lease ID")?;
        validate_key(worker_id, "worker ID")?;
        if extend_ms <= 0 || extend_ms > 300_000 || now_ms_val < 0 {
            return Err(Error::InvalidInput("heartbeat bounds"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let lease = load_lease(&tx, lease_id)?.ok_or(Error::NotFound)?;
        if lease.worker_id != worker_id
            || lease.attempt_generation != attempt_generation
            || lease.state.is_terminal()
            || now_ms_val > lease.expires_ms
        {
            return Err(Error::Analysis("stale-lease"));
        }
        let new_expires = now_ms_val
            .checked_add(extend_ms)
            .ok_or(Error::InvalidInput("lease clock overflow"))?
            .max(lease.expires_ms);
        let new_heartbeat = now_ms_val.max(lease.heartbeat_ms);
        tx.execute(
            "UPDATE worker_leases SET heartbeat_ms = ?1, expires_ms = ?2 WHERE lease_id = ?3",
            params![new_heartbeat, new_expires, lease_id],
        )?;
        let cancelling = lease.state == LeaseState::Cancelling;
        tx.commit()?;
        Ok(WorkerHeartbeatOutcome {
            lease_id: lease.lease_id,
            worker_id: lease.worker_id,
            attempt_generation: lease.attempt_generation,
            state: lease.state,
            cancelling,
            expires_ms: new_expires,
        })
    }

    /// Fence an active lease so subsequent completion attempts fail cleanly and heartbeats observe cancellation.
    ///
    /// # Errors
    /// Returns `NotFound` if missing or refuses invalid keys.
    pub fn cancel_worker_lease(&mut self, lease_id: &str) -> Result<WorkerLeaseView> {
        validate_key(lease_id, "lease ID")?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let lease = load_lease(&tx, lease_id)?.ok_or(Error::NotFound)?;
        if lease.state == LeaseState::Leased {
            tx.execute(
                "UPDATE worker_leases SET state = 'cancelling' WHERE lease_id = ?1",
                [lease_id],
            )?;
        }
        let updated = load_lease(&tx, lease_id)?.ok_or(Error::StorageIntegrity)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Submit one worker completion or failure envelope fenced on exact `attempt_generation` and `output_sha256`.
    ///
    /// # Errors
    /// Replays matching idempotent completion; rejects changed duplicate, wrong worker/generation,
    /// cancelling/orphaned/revoked state, or expired lease with `Error::Analysis("stale-lease")`.
    pub fn complete_worker_lease(
        &mut self,
        request: &CompleteLeaseRequest<'_>,
    ) -> Result<WorkerSubmissionOutcome> {
        validate_key(request.lease_id, "lease ID")?;
        validate_key(request.worker_id, "worker ID")?;
        if !is_sha256(request.output_sha256) || request.now_ms < 0 {
            return Err(Error::InvalidInput("submission digest or clock"));
        }
        validate_device_label(request.executor_device)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let lease = load_lease(&tx, request.lease_id)?.ok_or(Error::NotFound)?;
        if lease.worker_id != request.worker_id
            || lease.attempt_generation != request.attempt_generation
        {
            return Err(Error::Analysis("stale-lease"));
        }
        if lease.state == LeaseState::Completed {
            if lease.output_sha256.as_deref() == Some(request.output_sha256) {
                tx.commit()?;
                return Ok(WorkerSubmissionOutcome {
                    lease_id: lease.lease_id,
                    worker_id: lease.worker_id,
                    job_id: lease.job_id,
                    attempt_generation: lease.attempt_generation,
                    accepted: true,
                    replayed: true,
                    state: lease.state,
                    containment_kind: lease.containment_kind,
                    output_sha256: request.output_sha256.to_owned(),
                });
            }
            return Err(Error::IdempotencyConflict);
        }
        if lease.state != LeaseState::Leased || request.now_ms > lease.expires_ms {
            return Err(Error::Analysis("stale-lease"));
        }
        let next_state = if request.succeeded {
            LeaseState::Completed
        } else {
            LeaseState::Failed
        };
        let uncertain = i64::from(!request.succeeded && lease.paid_attempt);
        let completed_at = request.now_ms.max(lease.granted_ms);
        tx.execute(
            "UPDATE worker_leases
             SET state = ?1, completed_ms = ?2, output_sha256 = ?3, executor_device = ?4, uncertain_liability = ?5
             WHERE lease_id = ?6",
            params![
                next_state.as_str(),
                completed_at,
                request.output_sha256,
                request.executor_device.trim(),
                uncertain,
                request.lease_id,
            ],
        )?;
        tx.commit()?;
        Ok(WorkerSubmissionOutcome {
            lease_id: lease.lease_id,
            worker_id: lease.worker_id,
            job_id: lease.job_id,
            attempt_generation: lease.attempt_generation,
            accepted: true,
            replayed: false,
            state: next_state,
            containment_kind: lease.containment_kind,
            output_sha256: request.output_sha256.to_owned(),
        })
    }

    /// Reap all active/cancelling leases past `now_ms_val` into `orphaned`, preserving paid uncertain liability.
    ///
    /// # Errors
    /// Rejects negative timestamps or catalog errors.
    pub fn reap_expired_leases(&mut self, now_ms_val: i64) -> Result<Vec<WorkerLeaseView>> {
        if now_ms_val < 0 {
            return Err(Error::InvalidInput("reap clock"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expired_ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT lease_id FROM worker_leases
                 WHERE state IN ('leased', 'cancelling') AND expires_ms < ?1
                 ORDER BY expires_ms ASC, lease_id ASC",
            )?;
            stmt.query_map([now_ms_val], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut reaped = Vec::with_capacity(expired_ids.len());
        for lid in &expired_ids {
            tx.execute(
                "UPDATE worker_leases
                 SET state = 'orphaned',
                     completed_ms = CASE WHEN ?1 >= granted_ms THEN ?1 ELSE granted_ms END,
                     uncertain_liability = CASE WHEN paid_attempt = 1 THEN 1 ELSE 0 END
                 WHERE lease_id = ?2",
                params![now_ms_val, lid],
            )?;
            if let Some(view) = load_lease(&tx, lid)? {
                reaped.push(view);
            }
        }
        tx.commit()?;
        Ok(reaped)
    }

    /// Audit worker lease and memo invariants on `Store::open`.
    ///
    /// # Errors
    /// Fails closed on corrupted enum/integer fields or multiple active leases for one job.
    pub(crate) fn audit_worker_leases_and_memo(&self) -> Result<()> {
        let duplicate_active: i64 = self.connection.query_row(
            "SELECT count(*) FROM (
                SELECT job_id FROM worker_leases
                WHERE state IN ('leased', 'cancelling')
                GROUP BY job_id HAVING count(*) > 1
             )",
            [],
            |row| row.get(0),
        )?;
        if duplicate_active != 0 {
            return Err(Error::CatalogIntegrity);
        }
        let _ = self.memo_stats()?;
        Ok(())
    }
}

fn validate_grant_request(req: &GrantLeaseRequest<'_>) -> Result<()> {
    validate_key(req.lease_id, "lease ID")?;
    validate_key(req.worker_id, "worker ID")?;
    validate_key(req.job_id, "job ID")?;
    if !matches!(req.job_kind, "recognition" | "translation" | "planning") {
        return Err(Error::InvalidInput("lease job kind"));
    }
    if !is_sha256(req.spec_sha256)
        || req.reserved_micros < 0
        || req.lease_duration_ms <= 0
        || req.lease_duration_ms > 3_600_000
        || req.now_ms < 0
    {
        return Err(Error::InvalidInput("lease bounds"));
    }
    Ok(())
}

fn validate_device_label(label: &str) -> Result<()> {
    let trimmed = label.trim();
    if trimmed.is_empty() || trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
        return Err(Error::InvalidInput("worker device label"));
    }
    Ok(())
}

fn row_to_worker(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(WorkerRegistration, String, String)> {
    Ok((
        WorkerRegistration {
            id: row.get(0)?,
            executor_class: ExecutorClass::LocalProcess,
            device_label: row.get(2)?,
            declared_profiles: serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or_default(),
            state: WorkerState::Active,
            max_concurrent_leases: row.get::<_, u32>(5)?,
            created_ms: row.get(6)?,
            updated_ms: row.get(7)?,
        },
        row.get(1)?,
        row.get(4)?,
    ))
}

fn load_worker(connection: &Connection, id: &str) -> Result<Option<WorkerRegistration>> {
    let opt = connection
        .query_row(
            "SELECT id, executor_class, device_label, declared_profiles_json, state, max_concurrent_leases, created_ms, updated_ms
             FROM worker_registrations WHERE id = ?1",
            [id],
            row_to_worker,
        )
        .optional()?;
    opt.map(|(mut w, cls_raw, st_raw)| {
        w.executor_class = ExecutorClass::parse(&cls_raw).map_err(|_| Error::CatalogIntegrity)?;
        w.state = WorkerState::parse(&st_raw).map_err(|_| Error::CatalogIntegrity)?;
        Ok(w)
    })
    .transpose()
}

fn load_all_workers(
    connection: &Connection,
    work: &QueryWork<'_>,
) -> Result<Vec<WorkerRegistration>> {
    let mut stmt = connection.prepare(
        "SELECT id, executor_class, device_label, declared_profiles_json, state, max_concurrent_leases, created_ms, updated_ms
         FROM worker_registrations ORDER BY id ASC",
    )?;
    let rows = stmt
        .query_map([], row_to_worker)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    work.check()?;
    rows.into_iter()
        .map(|(mut w, cls_raw, st_raw)| {
            w.executor_class =
                ExecutorClass::parse(&cls_raw).map_err(|_| Error::CatalogIntegrity)?;
            w.state = WorkerState::parse(&st_raw).map_err(|_| Error::CatalogIntegrity)?;
            Ok(w)
        })
        .collect()
}

fn row_to_lease(row: &rusqlite::Row<'_>) -> rusqlite::Result<(WorkerLeaseView, String, String)> {
    Ok((
        WorkerLeaseView {
            lease_id: row.get(0)?,
            worker_id: row.get(1)?,
            job_id: row.get(2)?,
            job_kind: row.get(3)?,
            attempt_generation: row.get::<_, u32>(4)?,
            spec_sha256: row.get(5)?,
            state: LeaseState::Leased,
            containment_kind: ContainmentKind::DrainedLocal,
            paid_attempt: row.get::<_, i64>(8)? != 0,
            reserved_micros: row.get(9)?,
            granted_ms: row.get(10)?,
            heartbeat_ms: row.get(11)?,
            expires_ms: row.get(12)?,
            completed_ms: row.get(13)?,
            output_sha256: row.get(14)?,
            executor_device: row.get(15)?,
            uncertain_liability: row.get::<_, i64>(16)? != 0,
        },
        row.get(6)?,
        row.get(7)?,
    ))
}

const LEASE_COLS: &str = "lease_id, worker_id, job_id, job_kind, attempt_generation, spec_sha256,
    state, containment_kind, paid_attempt, reserved_micros, granted_ms, heartbeat_ms, expires_ms,
    completed_ms, output_sha256, executor_device, uncertain_liability";

fn load_lease(connection: &Connection, lease_id: &str) -> Result<Option<WorkerLeaseView>> {
    let opt = connection
        .query_row(
            &format!("SELECT {LEASE_COLS} FROM worker_leases WHERE lease_id = ?1"),
            [lease_id],
            row_to_lease,
        )
        .optional()?;
    opt.map(|(mut l, st_raw, cont_raw)| {
        l.state = LeaseState::parse(&st_raw)?;
        l.containment_kind = ContainmentKind::parse(&cont_raw)?;
        Ok(l)
    })
    .transpose()
}

pub(crate) fn load_recent_leases(
    connection: &Connection,
    limit: usize,
    work: &QueryWork<'_>,
) -> Result<Vec<WorkerLeaseView>> {
    let mut stmt = connection.prepare(&format!(
        "SELECT {LEASE_COLS} FROM worker_leases ORDER BY granted_ms DESC, lease_id ASC LIMIT ?1"
    ))?;
    let rows = stmt
        .query_map([i64::try_from(limit).unwrap_or(128)], row_to_lease)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    work.check()?;
    rows.into_iter()
        .map(|(mut l, st_raw, cont_raw)| {
            l.state = LeaseState::parse(&st_raw)?;
            l.containment_kind = ContainmentKind::parse(&cont_raw)?;
            Ok(l)
        })
        .collect()
}
