use super::*;

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[test]
fn remote_worker_leases_fence_generations_and_cancellations() -> TestResult {
    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite3");
    let mut store = Store::open(&catalog)?;

    let worker = store.register_worker(
        "gpu-node-1",
        ExecutorClass::RemoteMtls,
        "radeon-780m",
        &["turbo".to_owned(), "hy-mt2".to_owned()],
        2,
        100,
    )?;
    assert_eq!(worker.state, WorkerState::Active);
    assert_eq!(
        store.register_worker(
            "gpu-node-1",
            ExecutorClass::RemoteMtls,
            "radeon-780m",
            &["turbo".to_owned(), "hy-mt2".to_owned()],
            2,
            101,
        )?,
        worker
    );

    let spec_sha = "a".repeat(64);
    let lease1 = store.grant_worker_lease(&GrantLeaseRequest {
        lease_id: "lease-1",
        worker_id: "gpu-node-1",
        job_id: "asr-1",
        job_kind: "recognition",
        spec_sha256: &spec_sha,
        paid_attempt: false,
        reserved_micros: 0,
        lease_duration_ms: 500,
        now_ms: 200,
    })?;
    assert_eq!(lease1.attempt_generation, 1);
    assert_eq!(lease1.containment_kind, ContainmentKind::FencedRemote);

    // Concurrent second lease for same job refused while lease1 active.
    assert!(
        store
            .grant_worker_lease(&GrantLeaseRequest {
                lease_id: "lease-1b",
                worker_id: "gpu-node-1",
                job_id: "asr-1",
                job_kind: "recognition",
                spec_sha256: &spec_sha,
                paid_attempt: false,
                reserved_micros: 0,
                lease_duration_ms: 500,
                now_ms: 250,
            })
            .is_err()
    );

    let hb = store.heartbeat_worker_lease("lease-1", "gpu-node-1", 1, 500, 300)?;
    assert!(!hb.cancelling);
    assert_eq!(hb.expires_ms, 800);
    assert!(
        store
            .heartbeat_worker_lease("lease-1", "gpu-node-1", 2, 500, 350)
            .is_err()
    );

    let cancelled = store.cancel_worker_lease("lease-1")?;
    assert_eq!(cancelled.state, LeaseState::Cancelling);
    assert!(
        store
            .complete_worker_lease(&CompleteLeaseRequest {
                lease_id: "lease-1",
                worker_id: "gpu-node-1",
                attempt_generation: 1,
                succeeded: true,
                output_sha256: &"b".repeat(64),
                executor_device: "radeon",
                now_ms: 400,
            })
            .is_err()
    );

    let reaped = store.reap_expired_leases(900)?;
    assert_eq!(reaped.len(), 1);
    assert_eq!(reaped[0].state, LeaseState::Orphaned);

    let lease2 = store.grant_worker_lease(&GrantLeaseRequest {
        lease_id: "lease-2",
        worker_id: "gpu-node-1",
        job_id: "asr-1",
        job_kind: "recognition",
        spec_sha256: &spec_sha,
        paid_attempt: true,
        reserved_micros: 15_000,
        lease_duration_ms: 500,
        now_ms: 1_000,
    })?;
    assert_eq!(lease2.attempt_generation, 2);
    Ok(())
}

#[test]
fn paid_orphaned_worker_leases_hold_uncertain_liability_and_replay_completions() -> TestResult {
    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite3");
    let mut store = Store::open(&catalog)?;

    store.register_worker(
        "gpu-node-1",
        ExecutorClass::RemoteMtls,
        "radeon-780m",
        &["turbo".to_owned(), "hy-mt2".to_owned()],
        2,
        100,
    )?;

    let spec_sha = "a".repeat(64);
    let _paid = store.grant_worker_lease(&GrantLeaseRequest {
        lease_id: "lease-paid",
        worker_id: "gpu-node-1",
        job_id: "asr-paid",
        job_kind: "recognition",
        spec_sha256: &spec_sha,
        paid_attempt: true,
        reserved_micros: 15_000,
        lease_duration_ms: 500,
        now_ms: 1_000,
    })?;
    let reaped_paid = store.reap_expired_leases(2_000)?;
    assert_eq!(reaped_paid.len(), 1);
    assert!(reaped_paid[0].uncertain_liability);

    let _lease3 = store.grant_worker_lease(&GrantLeaseRequest {
        lease_id: "lease-3",
        worker_id: "gpu-node-1",
        job_id: "tr-1",
        job_kind: "translation",
        spec_sha256: &spec_sha,
        paid_attempt: false,
        reserved_micros: 0,
        lease_duration_ms: 500,
        now_ms: 2_100,
    })?;
    let out_sha = "c".repeat(64);
    let req = CompleteLeaseRequest {
        lease_id: "lease-3",
        worker_id: "gpu-node-1",
        attempt_generation: 1,
        succeeded: true,
        output_sha256: &out_sha,
        executor_device: "radeon-780m",
        now_ms: 2_200,
    };
    let done = store.complete_worker_lease(&req)?;
    assert!(done.accepted && !done.replayed);
    let replay = store.complete_worker_lease(&CompleteLeaseRequest {
        now_ms: 2_205,
        ..req
    })?;
    assert!(replay.accepted && replay.replayed);
    assert!(
        store
            .complete_worker_lease(&CompleteLeaseRequest {
                lease_id: "lease-3",
                worker_id: "gpu-node-1",
                attempt_generation: 1,
                succeeded: true,
                output_sha256: &"d".repeat(64),
                executor_device: "radeon-780m",
                now_ms: 2_210,
            })
            .is_err()
    );

    let summary = store.worker_status_summary()?;
    assert_eq!(summary.workers.len(), 1);
    assert_eq!(summary.orphaned_paid_count, 1);
    Ok(())
}
