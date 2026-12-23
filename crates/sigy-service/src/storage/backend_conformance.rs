//! Shared backend conformance contract and suite covering SQLite and `SKIP LOCKED` reference backends (Wave 17).

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Store,
    worker_leases::{CompleteLeaseRequest, GrantLeaseRequest},
};
use crate::{
    Error, Result,
    worker_lease::{
        ContainmentKind, ExecutorClass, LeaseState, WorkerHeartbeatOutcome, WorkerLeaseView,
        WorkerSubmissionOutcome,
    },
};

/// Transactional job-queue and fenced-lease contract shared across storage backends.
pub trait LeaseJobBackend {
    /// Register an execution worker idempotently with a finite concurrent-lease ceiling.
    ///
    /// # Errors
    /// Rejects invalid IDs or conflicting worker declarations.
    fn register_worker(&mut self, worker_id: &str, max_concurrent: u32, now_ms: i64) -> Result<()>;

    /// Enqueue a content-addressed job idempotently (refusing changed spec digests under the same ID).
    ///
    /// # Errors
    /// Rejects conflicting enqueue requests.
    fn enqueue_job(
        &mut self,
        job_id: &str,
        job_kind: &str,
        spec_sha256: &str,
        paid_attempt: bool,
        reserved_micros: i64,
        now_ms: i64,
    ) -> Result<()>;

    /// Atomically claim the next unclaimed queued job for `worker_id` under a monotonic generation fence.
    ///
    /// # Errors
    /// Fails closed on unknown worker or storage failures.
    fn claim_job(
        &mut self,
        worker_id: &str,
        lease_id: &str,
        lease_duration_ms: i64,
        now_ms: i64,
    ) -> Result<Option<WorkerLeaseView>>;

    /// Renew an active lease and observe pending cancellation signals.
    ///
    /// # Errors
    /// Fails closed with `stale-lease` on mismatched generation/worker or expired lease.
    fn heartbeat(
        &mut self,
        lease_id: &str,
        worker_id: &str,
        generation: u32,
        extend_ms: i64,
        now_ms: i64,
    ) -> Result<WorkerHeartbeatOutcome>;

    /// Fence an active lease so late submissions are refused.
    ///
    /// # Errors
    /// Returns `NotFound` when the lease does not exist.
    fn cancel(&mut self, lease_id: &str) -> Result<WorkerLeaseView>;

    /// Commit one completed or failed attempt fenced on `(lease_id, worker_id, generation)` and `output_sha256`.
    ///
    /// # Errors
    /// Replays matching idempotent completions; rejects stale/cancelled/orphaned attempts or output conflicts.
    fn complete(&mut self, request: &CompleteLeaseRequest<'_>) -> Result<WorkerSubmissionOutcome>;

    /// Reap expired active/cancelling leases into `orphaned`, requeuing only unpaid attempts while holding paid liability.
    ///
    /// # Errors
    /// Fails closed on negative clocks or storage faults.
    fn reap_expired(&mut self, now_ms: i64) -> Result<Vec<WorkerLeaseView>>;

    /// Count orphaned paid leases retaining uncertain liability for `job_id`.
    ///
    /// # Errors
    /// Fails closed on catalog read errors.
    fn job_orphaned_paid_count(&self, job_id: &str) -> Result<u32>;
}

#[derive(Debug, Clone)]
struct QueuedJob {
    job_id: String,
    job_kind: String,
    spec_sha256: String,
    paid_attempt: bool,
    reserved_micros: i64,
    enqueued_ms: i64,
    completed: bool,
    claimed: bool,
}

/// SQLite-backed implementation of [`LeaseJobBackend`] driving `Store::worker_leases`.
#[derive(Debug)]
pub struct SqliteConformanceBackend {
    store: Store,
    queue: BTreeMap<String, QueuedJob>,
}

impl SqliteConformanceBackend {
    /// Wrap an opened [`Store`] catalog as a [`LeaseJobBackend`].
    #[must_use]
    pub fn new(store: Store) -> Self {
        Self {
            store,
            queue: BTreeMap::new(),
        }
    }
}

impl LeaseJobBackend for SqliteConformanceBackend {
    fn register_worker(&mut self, worker_id: &str, max_concurrent: u32, now_ms: i64) -> Result<()> {
        let _ = self.store.register_worker(
            worker_id,
            ExecutorClass::RemoteMtls,
            "conformance-worker",
            &["turbo".to_owned()],
            max_concurrent,
            now_ms,
        )?;
        Ok(())
    }

    fn enqueue_job(
        &mut self,
        job_id: &str,
        job_kind: &str,
        spec_sha256: &str,
        paid_attempt: bool,
        reserved_micros: i64,
        now_ms: i64,
    ) -> Result<()> {
        if let Some(existing) = self.queue.get(job_id) {
            if existing.spec_sha256 == spec_sha256
                && existing.job_kind == job_kind
                && existing.paid_attempt == paid_attempt
                && existing.reserved_micros == reserved_micros
            {
                return Ok(());
            }
            return Err(Error::IdempotencyConflict);
        }
        self.queue.insert(
            job_id.to_owned(),
            QueuedJob {
                job_id: job_id.to_owned(),
                job_kind: job_kind.to_owned(),
                spec_sha256: spec_sha256.to_owned(),
                paid_attempt,
                reserved_micros,
                enqueued_ms: now_ms,
                completed: false,
                claimed: false,
            },
        );
        Ok(())
    }

    fn claim_job(
        &mut self,
        worker_id: &str,
        lease_id: &str,
        lease_duration_ms: i64,
        now_ms: i64,
    ) -> Result<Option<WorkerLeaseView>> {
        let mut next: Vec<&QueuedJob> = self
            .queue
            .values()
            .filter(|j| !j.completed && !j.claimed)
            .collect();
        next.sort_by(|a, b| {
            a.enqueued_ms
                .cmp(&b.enqueued_ms)
                .then(a.job_id.cmp(&b.job_id))
        });
        let Some(candidate_id) = next.first().map(|j| j.job_id.clone()) else {
            return Ok(None);
        };
        let job = self
            .queue
            .get(&candidate_id)
            .ok_or(Error::StorageIntegrity)?;
        let leased = self.store.grant_worker_lease(&GrantLeaseRequest {
            lease_id,
            worker_id,
            job_id: &job.job_id,
            job_kind: &job.job_kind,
            spec_sha256: &job.spec_sha256,
            paid_attempt: job.paid_attempt,
            reserved_micros: job.reserved_micros,
            lease_duration_ms,
            now_ms,
        })?;
        if let Some(slot) = self.queue.get_mut(&candidate_id) {
            slot.claimed = true;
        }
        Ok(Some(leased))
    }

    fn heartbeat(
        &mut self,
        lease_id: &str,
        worker_id: &str,
        generation: u32,
        extend_ms: i64,
        now_ms: i64,
    ) -> Result<WorkerHeartbeatOutcome> {
        self.store
            .heartbeat_worker_lease(lease_id, worker_id, generation, extend_ms, now_ms)
    }

    fn cancel(&mut self, lease_id: &str) -> Result<WorkerLeaseView> {
        self.store.cancel_worker_lease(lease_id)
    }

    fn complete(&mut self, request: &CompleteLeaseRequest<'_>) -> Result<WorkerSubmissionOutcome> {
        let out = self.store.complete_worker_lease(request)?;
        if let Some(slot) = self.queue.get_mut(&out.job_id) {
            slot.completed = out.state == LeaseState::Completed || out.state == LeaseState::Failed;
            slot.claimed = false;
        }
        Ok(out)
    }

    fn reap_expired(&mut self, now_ms: i64) -> Result<Vec<WorkerLeaseView>> {
        let reaped = self.store.reap_expired_leases(now_ms)?;
        for lease in &reaped {
            if !lease.paid_attempt
                && let Some(slot) = self.queue.get_mut(&lease.job_id)
            {
                slot.claimed = false;
            }
        }
        Ok(reaped)
    }

    fn job_orphaned_paid_count(&self, job_id: &str) -> Result<u32> {
        let summary = self.store.worker_status_summary()?;
        let count = summary
            .leases
            .iter()
            .filter(|l| l.job_id == job_id && l.state == LeaseState::Orphaned && l.paid_attempt)
            .count();
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }
}

/// Reference in-memory backend modeling PostgreSQL `FOR UPDATE SKIP LOCKED` + generation fencing.
#[derive(Debug, Default)]
pub struct SkipLockedReferenceBackend {
    workers: BTreeMap<String, u32>,
    queue: BTreeMap<String, QueuedJob>,
    leases: BTreeMap<String, WorkerLeaseView>,
    generations: BTreeMap<String, u32>,
    locked_jobs: BTreeSet<String>,
}

impl LeaseJobBackend for SkipLockedReferenceBackend {
    fn register_worker(
        &mut self,
        worker_id: &str,
        max_concurrent: u32,
        _now_ms: i64,
    ) -> Result<()> {
        if let Some(prev) = self.workers.get(worker_id) {
            return if *prev == max_concurrent {
                Ok(())
            } else {
                Err(Error::IdempotencyConflict)
            };
        }
        self.workers.insert(worker_id.to_owned(), max_concurrent);
        Ok(())
    }

    fn enqueue_job(
        &mut self,
        job_id: &str,
        job_kind: &str,
        spec_sha256: &str,
        paid_attempt: bool,
        reserved_micros: i64,
        now_ms: i64,
    ) -> Result<()> {
        if let Some(existing) = self.queue.get(job_id) {
            if existing.spec_sha256 == spec_sha256
                && existing.job_kind == job_kind
                && existing.paid_attempt == paid_attempt
                && existing.reserved_micros == reserved_micros
            {
                return Ok(());
            }
            return Err(Error::IdempotencyConflict);
        }
        self.queue.insert(
            job_id.to_owned(),
            QueuedJob {
                job_id: job_id.to_owned(),
                job_kind: job_kind.to_owned(),
                spec_sha256: spec_sha256.to_owned(),
                paid_attempt,
                reserved_micros,
                enqueued_ms: now_ms,
                completed: false,
                claimed: false,
            },
        );
        Ok(())
    }

    fn claim_job(
        &mut self,
        worker_id: &str,
        lease_id: &str,
        lease_duration_ms: i64,
        now_ms: i64,
    ) -> Result<Option<WorkerLeaseView>> {
        let cap = *self.workers.get(worker_id).ok_or(Error::NotFound)?;
        let active = u32::try_from(
            self.leases
                .values()
                .filter(|l| l.worker_id == worker_id && !l.state.is_terminal())
                .count(),
        )
        .unwrap_or(u32::MAX);
        if active >= cap {
            return Err(Error::Analysis("worker-lease-capacity"));
        }
        let mut next: Vec<&QueuedJob> = self
            .queue
            .values()
            .filter(|j| !j.completed && !j.claimed && !self.locked_jobs.contains(&j.job_id))
            .collect();
        next.sort_by(|a, b| {
            a.enqueued_ms
                .cmp(&b.enqueued_ms)
                .then(a.job_id.cmp(&b.job_id))
        });
        let Some(job_id) = next.first().map(|j| j.job_id.clone()) else {
            return Ok(None);
        };
        self.locked_jobs.insert(job_id.clone());
        let job = self.queue.get_mut(&job_id).ok_or(Error::StorageIntegrity)?;
        job.claimed = true;
        let generation = self.generations.get(&job_id).copied().unwrap_or(0) + 1;
        self.generations.insert(job_id.clone(), generation);
        let view = WorkerLeaseView {
            lease_id: lease_id.to_owned(),
            worker_id: worker_id.to_owned(),
            job_id: job.job_id.clone(),
            job_kind: job.job_kind.clone(),
            attempt_generation: generation,
            spec_sha256: job.spec_sha256.clone(),
            state: LeaseState::Leased,
            containment_kind: ContainmentKind::FencedRemote,
            paid_attempt: job.paid_attempt,
            reserved_micros: job.reserved_micros,
            granted_ms: now_ms,
            heartbeat_ms: now_ms,
            expires_ms: now_ms + lease_duration_ms,
            completed_ms: None,
            output_sha256: None,
            executor_device: None,
            uncertain_liability: false,
        };
        self.leases.insert(lease_id.to_owned(), view.clone());
        self.locked_jobs.remove(&job_id);
        Ok(Some(view))
    }

    fn heartbeat(
        &mut self,
        lease_id: &str,
        worker_id: &str,
        generation: u32,
        extend_ms: i64,
        now_ms: i64,
    ) -> Result<WorkerHeartbeatOutcome> {
        let lease = self.leases.get_mut(lease_id).ok_or(Error::NotFound)?;
        if lease.worker_id != worker_id
            || lease.attempt_generation != generation
            || lease.state.is_terminal()
            || now_ms > lease.expires_ms
        {
            return Err(Error::Analysis("stale-lease"));
        }
        lease.heartbeat_ms = now_ms.max(lease.heartbeat_ms);
        lease.expires_ms = (now_ms + extend_ms).max(lease.expires_ms);
        Ok(WorkerHeartbeatOutcome {
            lease_id: lease.lease_id.clone(),
            worker_id: lease.worker_id.clone(),
            attempt_generation: lease.attempt_generation,
            state: lease.state,
            cancelling: lease.state == LeaseState::Cancelling,
            expires_ms: lease.expires_ms,
        })
    }

    fn cancel(&mut self, lease_id: &str) -> Result<WorkerLeaseView> {
        let lease = self.leases.get_mut(lease_id).ok_or(Error::NotFound)?;
        if lease.state == LeaseState::Leased {
            lease.state = LeaseState::Cancelling;
        }
        Ok(lease.clone())
    }

    fn complete(&mut self, request: &CompleteLeaseRequest<'_>) -> Result<WorkerSubmissionOutcome> {
        let lease = self
            .leases
            .get_mut(request.lease_id)
            .ok_or(Error::NotFound)?;
        if lease.worker_id != request.worker_id
            || lease.attempt_generation != request.attempt_generation
        {
            return Err(Error::Analysis("stale-lease"));
        }
        if lease.state == LeaseState::Completed {
            if lease.output_sha256.as_deref() == Some(request.output_sha256) {
                return Ok(WorkerSubmissionOutcome {
                    lease_id: lease.lease_id.clone(),
                    worker_id: lease.worker_id.clone(),
                    job_id: lease.job_id.clone(),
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
        lease.state = if request.succeeded {
            LeaseState::Completed
        } else {
            LeaseState::Failed
        };
        lease.completed_ms = Some(request.now_ms.max(lease.granted_ms));
        lease.output_sha256 = Some(request.output_sha256.to_owned());
        lease.executor_device = Some(request.executor_device.to_owned());
        lease.uncertain_liability = !request.succeeded && lease.paid_attempt;
        if let Some(job) = self.queue.get_mut(&lease.job_id) {
            job.completed = true;
            job.claimed = false;
        }
        Ok(WorkerSubmissionOutcome {
            lease_id: lease.lease_id.clone(),
            worker_id: lease.worker_id.clone(),
            job_id: lease.job_id.clone(),
            attempt_generation: lease.attempt_generation,
            accepted: true,
            replayed: false,
            state: lease.state,
            containment_kind: lease.containment_kind,
            output_sha256: request.output_sha256.to_owned(),
        })
    }

    fn reap_expired(&mut self, now_ms: i64) -> Result<Vec<WorkerLeaseView>> {
        let mut reaped = Vec::new();
        for lease in self.leases.values_mut() {
            if !lease.state.is_terminal() && lease.expires_ms < now_ms {
                lease.state = LeaseState::Orphaned;
                lease.completed_ms = Some(now_ms.max(lease.granted_ms));
                lease.uncertain_liability = lease.paid_attempt;
                if !lease.paid_attempt
                    && let Some(job) = self.queue.get_mut(&lease.job_id)
                {
                    job.claimed = false;
                }
                reaped.push(lease.clone());
            }
        }
        Ok(reaped)
    }

    fn job_orphaned_paid_count(&self, job_id: &str) -> Result<u32> {
        let count = self
            .leases
            .values()
            .filter(|l| l.job_id == job_id && l.state == LeaseState::Orphaned && l.paid_attempt)
            .count();
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    fn run_lease_backend_conformance<B: LeaseJobBackend>(backend: &mut B) -> TestResult {
        backend.register_worker("w1", 2, 10)?;
        backend.register_worker("w2", 2, 10)?;

        let spec_free = "a".repeat(64);
        let spec_paid = "b".repeat(64);
        backend.enqueue_job("job-free", "recognition", &spec_free, false, 0, 20)?;
        backend.enqueue_job("job-free", "recognition", &spec_free, false, 0, 21)?;
        assert!(
            backend
                .enqueue_job("job-free", "recognition", &"c".repeat(64), false, 0, 22)
                .is_err()
        );
        backend.enqueue_job("job-paid", "translation", &spec_paid, true, 5_000, 30)?;

        // Two workers claim non-overlapping jobs in FIFO order.
        let l1 = backend
            .claim_job("w1", "lease-free-1", 500, 100)?
            .ok_or("expected job-free")?;
        let l2 = backend
            .claim_job("w2", "lease-paid-1", 500, 105)?
            .ok_or("expected job-paid")?;
        assert_eq!(l1.job_id, "job-free");
        assert_eq!(l2.job_id, "job-paid");
        assert!(backend.claim_job("w1", "lease-none", 500, 110)?.is_none());

        // Cancel l1 and verify stale submission is refused cleanly.
        let cancelled = backend.cancel("lease-free-1")?;
        assert_eq!(cancelled.state, LeaseState::Cancelling);
        assert!(
            backend
                .heartbeat("lease-free-1", "w1", 1, 500, 200)?
                .cancelling
        );
        assert!(
            backend
                .complete(&CompleteLeaseRequest {
                    lease_id: "lease-free-1",
                    worker_id: "w1",
                    attempt_generation: 1,
                    succeeded: true,
                    output_sha256: &"d".repeat(64),
                    executor_device: "cpu",
                    now_ms: 210,
                })
                .is_err()
        );

        // Reap expired leases -> free job requeues for w2 (gen 2), paid job does NOT requeue and holds liability.
        let reaped = backend.reap_expired(750)?;
        assert_eq!(reaped.len(), 2);
        assert_eq!(backend.job_orphaned_paid_count("job-paid")?, 1);

        let l1_retry = backend
            .claim_job("w2", "lease-free-2", 500, 800)?
            .ok_or("expected free retry")?;
        assert_eq!(l1_retry.job_id, "job-free");
        assert_eq!(l1_retry.attempt_generation, 2);
        assert!(
            backend
                .claim_job("w1", "lease-paid-should-not-retry", 500, 810)?
                .is_none()
        );

        // Stale generation completion fails; matching generation commits and replays idempotently.
        assert!(
            backend
                .complete(&CompleteLeaseRequest {
                    lease_id: "lease-free-2",
                    worker_id: "w2",
                    attempt_generation: 1,
                    succeeded: true,
                    output_sha256: &"e".repeat(64),
                    executor_device: "gpu",
                    now_ms: 850,
                })
                .is_err()
        );
        let done_req = CompleteLeaseRequest {
            lease_id: "lease-free-2",
            worker_id: "w2",
            attempt_generation: 2,
            succeeded: true,
            output_sha256: &"e".repeat(64),
            executor_device: "gpu",
            now_ms: 850,
        };
        let done = backend.complete(&done_req)?;
        assert!(done.accepted && !done.replayed);
        let replay = backend.complete(&CompleteLeaseRequest {
            now_ms: 860,
            ..done_req
        })?;
        assert!(replay.accepted && replay.replayed);
        assert!(
            backend
                .complete(&CompleteLeaseRequest {
                    lease_id: "lease-free-2",
                    worker_id: "w2",
                    attempt_generation: 2,
                    succeeded: true,
                    output_sha256: &"f".repeat(64),
                    executor_device: "gpu",
                    now_ms: 870,
                })
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn sqlite_and_skip_locked_backends_pass_identical_conformance_suite() -> TestResult {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("catalog.sqlite3"))?;
        let mut sqlite = SqliteConformanceBackend::new(store);
        run_lease_backend_conformance(&mut sqlite)?;

        let mut pg_ref = SkipLockedReferenceBackend::default();
        run_lease_backend_conformance(&mut pg_ref)?;
        Ok(())
    }
}
