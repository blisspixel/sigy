//! Durable aggregate host resource admission and reserved capture headroom (S-06).
//!
//! Captures, direct listens, retained readers, verification, recognition, and
//! translation acquire immutable-identity claims inside the same catalog transaction
//! that admits or claims their work. Non-capture workloads are bounded by the total
//! envelope minus reserved capture headroom so active backlog never starves capture.

use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::{Store, validate_key};
use crate::{Error, Result};

/// Minimum and maximum configurable host memory envelope (512 MiB to 1 TiB).
pub const MIN_HOST_MEMORY_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_HOST_MEMORY_BYTES: u64 = 1024 * 1024 * 1024 * 1024;
/// Minimum and maximum configurable host CPU budget in milli-cores (1 to 256 cores).
pub const MIN_HOST_CPU_MILLI: u64 = 1_000;
pub const MAX_HOST_CPU_MILLI: u64 = 256_000;
/// Minimum and maximum aggregate worker slots.
pub const MIN_HOST_WORKER_SLOTS: u32 = 2;
pub const MAX_HOST_WORKER_SLOTS: u32 = 64;
/// Maximum configurable optional exclusive device slots.
pub const MAX_HOST_DEVICE_SLOTS: u32 = 16;

/// Canonical per-workload footprints matching native decoder/worker caps.
pub const CAPTURE_MEMORY_BYTES: u64 = 768 * 1024 * 1024;
pub const CAPTURE_CPU_MILLI: u64 = 750;
pub const LISTEN_MEMORY_BYTES: u64 = 256 * 1024 * 1024;
pub const LISTEN_CPU_MILLI: u64 = 250;
pub const RETAINED_READER_MEMORY_BYTES: u64 = 128 * 1024 * 1024;
pub const RETAINED_READER_CPU_MILLI: u64 = 250;
pub const VERIFICATION_MEMORY_BYTES: u64 = 128 * 1024 * 1024;
pub const VERIFICATION_CPU_MILLI: u64 = 500;

/// Workload classes participating in the shared aggregate host envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadClass {
    Capture,
    Listen,
    RetainedReader,
    Verification,
    Recognition,
    Translation,
    Planning,
}

impl WorkloadClass {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Capture => "capture",
            Self::Listen => "listen",
            Self::RetainedReader => "retained_reader",
            Self::Verification => "verification",
            Self::Recognition => "recognition",
            Self::Translation => "translation",
            Self::Planning => "planning",
        }
    }

    #[must_use]
    pub const fn is_capture(self) -> bool {
        matches!(self, Self::Capture)
    }
}

/// Service-owned aggregate host resource bounds and reserved capture headroom.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostResourcePolicy {
    pub max_memory_bytes: u64,
    pub max_cpu_milli: u64,
    pub max_worker_slots: u32,
    pub max_device_slots: u32,
    pub capture_headroom_memory_bytes: u64,
    pub capture_headroom_cpu_milli: u64,
    pub capture_headroom_worker_slots: u32,
}

impl Default for HostResourcePolicy {
    fn default() -> Self {
        Self {
            max_memory_bytes: 8 * 1024 * 1024 * 1024,
            max_cpu_milli: 8_000,
            max_worker_slots: 8,
            max_device_slots: 1,
            capture_headroom_memory_bytes: 2 * CAPTURE_MEMORY_BYTES,
            capture_headroom_cpu_milli: 2 * CAPTURE_CPU_MILLI,
            capture_headroom_worker_slots: 2,
        }
    }
}

impl HostResourcePolicy {
    /// Validate exact integer bounds and headroom consistency.
    /// # Errors
    /// Rejects out-of-range bounds or headroom exceeding total capacity.
    pub fn validate(&self) -> Result<()> {
        if !(MIN_HOST_MEMORY_BYTES..=MAX_HOST_MEMORY_BYTES).contains(&self.max_memory_bytes)
            || !(MIN_HOST_CPU_MILLI..=MAX_HOST_CPU_MILLI).contains(&self.max_cpu_milli)
            || !(MIN_HOST_WORKER_SLOTS..=MAX_HOST_WORKER_SLOTS).contains(&self.max_worker_slots)
            || self.max_device_slots > MAX_HOST_DEVICE_SLOTS
            || self.capture_headroom_memory_bytes > self.max_memory_bytes
            || self.capture_headroom_cpu_milli > self.max_cpu_milli
            || self.capture_headroom_worker_slots > self.max_worker_slots
        {
            return Err(Error::InvalidInput("host resource policy bounds"));
        }
        Ok(())
    }

    #[must_use]
    pub const fn non_capture_memory_ceiling(self) -> u64 {
        self.max_memory_bytes
            .saturating_sub(self.capture_headroom_memory_bytes)
    }

    #[must_use]
    pub const fn non_capture_cpu_ceiling(self) -> u64 {
        self.max_cpu_milli
            .saturating_sub(self.capture_headroom_cpu_milli)
    }

    #[must_use]
    pub const fn non_capture_slot_ceiling(self) -> u32 {
        self.max_worker_slots
            .saturating_sub(self.capture_headroom_worker_slots)
    }
}

/// Exact integer footprint requested by one unit of work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceRequest {
    pub workload_class: WorkloadClass,
    pub owner_id: String,
    pub generation: u64,
    pub memory_bytes: u64,
    pub cpu_milli: u64,
    pub worker_slots: u32,
    pub device_slots: u32,
    pub device_id: Option<String>,
}

impl ResourceRequest {
    #[must_use]
    pub fn capture(owner_id: &str, generation: u64) -> Self {
        Self {
            workload_class: WorkloadClass::Capture,
            owner_id: owner_id.to_owned(),
            generation,
            memory_bytes: CAPTURE_MEMORY_BYTES,
            cpu_milli: CAPTURE_CPU_MILLI,
            worker_slots: 1,
            device_slots: 0,
            device_id: None,
        }
    }

    #[must_use]
    pub fn listen(owner_id: &str) -> Self {
        Self {
            workload_class: WorkloadClass::Listen,
            owner_id: owner_id.to_owned(),
            generation: 1,
            memory_bytes: LISTEN_MEMORY_BYTES,
            cpu_milli: LISTEN_CPU_MILLI,
            worker_slots: 1,
            device_slots: 0,
            device_id: None,
        }
    }

    #[must_use]
    pub fn retained_reader(owner_id: &str, generation: u64) -> Self {
        Self {
            workload_class: WorkloadClass::RetainedReader,
            owner_id: owner_id.to_owned(),
            generation,
            memory_bytes: RETAINED_READER_MEMORY_BYTES,
            cpu_milli: RETAINED_READER_CPU_MILLI,
            worker_slots: 1,
            device_slots: 0,
            device_id: None,
        }
    }

    #[must_use]
    pub fn verification(owner_id: &str, generation: u32) -> Self {
        Self {
            workload_class: WorkloadClass::Verification,
            owner_id: owner_id.to_owned(),
            generation: u64::from(generation),
            memory_bytes: VERIFICATION_MEMORY_BYTES,
            cpu_milli: VERIFICATION_CPU_MILLI,
            worker_slots: 1,
            device_slots: 0,
            device_id: None,
        }
    }

    #[must_use]
    pub fn recognition(
        owner_id: &str,
        generation: u32,
        memory_bytes: u64,
        threads: u32,
        device_id: Option<String>,
    ) -> Self {
        let device_slots = u32::from(device_id.is_some());
        Self {
            workload_class: WorkloadClass::Recognition,
            owner_id: owner_id.to_owned(),
            generation: u64::from(generation),
            memory_bytes,
            cpu_milli: u64::from(threads.max(1)).saturating_mul(1_000),
            worker_slots: 1,
            device_slots,
            device_id,
        }
    }

    #[must_use]
    pub fn translation(
        owner_id: &str,
        generation: u32,
        memory_bytes: u64,
        threads: u32,
        device_id: Option<String>,
    ) -> Self {
        let device_slots = u32::from(device_id.is_some());
        Self {
            workload_class: WorkloadClass::Translation,
            owner_id: owner_id.to_owned(),
            generation: u64::from(generation),
            memory_bytes,
            cpu_milli: u64::from(threads.max(1)).saturating_mul(1_000),
            worker_slots: 1,
            device_slots,
            device_id,
        }
    }

    fn claim_id(&self) -> Result<String> {
        validate_key(&self.owner_id, "resource claim owner ID")?;
        if let Some(device) = &self.device_id {
            if device.is_empty()
                || device.len() > 64
                || !device
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
            {
                return Err(Error::InvalidInput("resource device ID"));
            }
            if self.device_slots == 0 || self.device_slots > MAX_HOST_DEVICE_SLOTS {
                return Err(Error::InvalidInput("resource device slots"));
            }
        } else if self.device_slots != 0 {
            return Err(Error::InvalidInput("resource device slots without device"));
        }
        let id = format!(
            "{}:{}:g{}",
            self.workload_class.as_str(),
            self.owner_id,
            self.generation
        );
        if id.len() > 160 {
            return Err(Error::InvalidInput("resource claim ID"));
        }
        Ok(id)
    }
}

/// Exact integer sum of active plus recovery-held claims.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceUsage {
    pub memory_bytes: u64,
    pub cpu_milli: u64,
    pub worker_slots: u32,
    pub device_slots: u32,
}

/// Current host envelope configuration and active/recovery-held accounting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResourceSummary {
    pub policy: HostResourcePolicy,
    pub total_active: ResourceUsage,
    pub capture_active: ResourceUsage,
    pub non_capture_active: ResourceUsage,
    pub active_claims: u64,
    pub recovery_held_claims: u64,
    pub active_devices: Vec<String>,
}

/// Result of attempting to acquire an aggregate host resource claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquireOutcome {
    Acquired,
    Exhausted(&'static str),
}

impl Store {
    /// Read the configured host resource envelope and active claim totals.
    /// # Errors
    /// Returns catalog read or integrity failures.
    pub fn host_resource_summary(&self) -> Result<HostResourceSummary> {
        summary_in(&self.connection)
    }

    /// Update the configured host resource policy atomically.
    /// Already-active claims stay held; future admissions follow the new bounds.
    /// # Errors
    /// Rejects invalid bounds or catalog write errors.
    pub fn configure_host_resources(
        &mut self,
        policy: &HostResourcePolicy,
    ) -> Result<HostResourceSummary> {
        policy.validate()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE host_resource_policy
             SET max_memory_bytes = ?1,
                 max_cpu_milli = ?2,
                 max_worker_slots = ?3,
                 max_device_slots = ?4,
                 capture_headroom_memory_bytes = ?5,
                 capture_headroom_cpu_milli = ?6,
                 capture_headroom_worker_slots = ?7
             WHERE id = 1",
            params![
                sql_u64(policy.max_memory_bytes)?,
                sql_u64(policy.max_cpu_milli)?,
                i64::from(policy.max_worker_slots),
                i64::from(policy.max_device_slots),
                sql_u64(policy.capture_headroom_memory_bytes)?,
                sql_u64(policy.capture_headroom_cpu_milli)?,
                i64::from(policy.capture_headroom_worker_slots),
            ],
        )?;
        if changed != 1 {
            return Err(Error::CatalogIntegrity);
        }
        let summary = summary_in(&tx)?;
        tx.commit()?;
        Ok(summary)
    }

    /// Explicitly acquire a standalone claim in tests or future device-bound flows.
    #[cfg(test)]
    pub(crate) fn acquire_resource_claim(
        &mut self,
        request: &ResourceRequest,
        now_ms: i64,
    ) -> Result<AcquireOutcome> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let outcome = acquire_in(&tx, request, now_ms)?;
        tx.commit()?;
        Ok(outcome)
    }

    #[cfg(test)]
    pub(crate) fn release_resource_claim(
        &mut self,
        class: WorkloadClass,
        owner_id: &str,
        now_ms: i64,
        reason: &str,
    ) -> Result<bool> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = release_in(&tx, class, owner_id, now_ms, reason)?;
        tx.commit()?;
        Ok(changed)
    }

    pub(crate) fn audit_host_resources(&self) -> Result<()> {
        let policy_count: i64 =
            self.connection
                .query_row("SELECT count(*) FROM host_resource_policy", [], |row| {
                    row.get(0)
                })?;
        if policy_count != 1 {
            return Err(Error::CatalogIntegrity);
        }
        let policy = read_policy(&self.connection)?;
        policy.validate().map_err(|_| Error::CatalogIntegrity)?;
        let summary = summary_in(&self.connection)?;
        let expected_mem = summary
            .capture_active
            .memory_bytes
            .checked_add(summary.non_capture_active.memory_bytes)
            .ok_or(Error::CatalogIntegrity)?;
        let expected_cpu = summary
            .capture_active
            .cpu_milli
            .checked_add(summary.non_capture_active.cpu_milli)
            .ok_or(Error::CatalogIntegrity)?;
        let expected_slots = summary
            .capture_active
            .worker_slots
            .checked_add(summary.non_capture_active.worker_slots)
            .ok_or(Error::CatalogIntegrity)?;
        if expected_mem != summary.total_active.memory_bytes
            || expected_cpu != summary.total_active.cpu_milli
            || expected_slots != summary.total_active.worker_slots
        {
            return Err(Error::CatalogIntegrity);
        }
        Ok(())
    }
}

fn schema_predates_host_resources(connection: &Connection) -> Result<bool> {
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(version < 56)
}

/// Attempt to acquire a durable host resource claim inside an active transaction.
pub(in crate::storage) fn acquire_in(
    connection: &Connection,
    request: &ResourceRequest,
    now_ms: i64,
) -> Result<AcquireOutcome> {
    if schema_predates_host_resources(connection)? {
        return Ok(AcquireOutcome::Acquired);
    }
    let claim_id = request.claim_id()?;
    let summary = summary_in(connection)?;
    let policy = summary.policy;
    if let Some(device) = &request.device_id {
        let busy: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM resource_claims WHERE device_id = ?1 AND state IN ('active', 'recovery_held'))",
            [device],
            |row| row.get(0),
        )?;
        if busy {
            return Ok(AcquireOutcome::Exhausted("host-device-busy"));
        }
    }
    if let Some(reason) = check_fit(&policy, &summary, request) {
        return Ok(AcquireOutcome::Exhausted(reason));
    }
    let admitted = now_ms.max(0);
    connection.execute(
        "INSERT INTO resource_claims(
            claim_id, workload_class, owner_id, generation, state,
            memory_bytes, cpu_milli, worker_slots, device_slots, device_id,
            admitted_ms, released_ms, release_reason
         ) VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?6, ?7, ?8, ?9, ?10, NULL, NULL)",
        params![
            claim_id,
            request.workload_class.as_str(),
            request.owner_id,
            sql_u64(request.generation)?,
            sql_u64(request.memory_bytes)?,
            sql_u64(request.cpu_milli)?,
            i64::from(request.worker_slots),
            i64::from(request.device_slots),
            request.device_id,
            admitted,
        ],
    )?;
    Ok(AcquireOutcome::Acquired)
}

/// Transition an active or recovery-held claim for `(class, owner_id)` to `released`.
pub(in crate::storage) fn release_in(
    connection: &Connection,
    class: WorkloadClass,
    owner_id: &str,
    now_ms: i64,
    reason: &str,
) -> Result<bool> {
    if schema_predates_host_resources(connection)? {
        return Ok(false);
    }
    let clean_reason = sanitize_reason(reason);
    let changed = connection.execute(
        "UPDATE resource_claims
         SET state = 'released',
             released_ms = max(admitted_ms, ?3),
             release_reason = ?4
         WHERE workload_class = ?1
           AND owner_id = ?2
           AND state IN ('active', 'recovery_held')",
        params![class.as_str(), owner_id, now_ms.max(0), clean_reason],
    )?;
    Ok(changed > 0)
}

/// Transition all active claims of one class to `released` during proven recovery.
pub(in crate::storage) fn release_all_active_in(
    connection: &Connection,
    class: WorkloadClass,
    now_ms: i64,
    reason: &str,
) -> Result<usize> {
    if schema_predates_host_resources(connection)? {
        return Ok(0);
    }
    let clean_reason = sanitize_reason(reason);
    let changed = connection.execute(
        "UPDATE resource_claims
         SET state = 'released',
             released_ms = max(admitted_ms, ?2),
             release_reason = ?3
         WHERE workload_class = ?1
           AND state = 'active'",
        params![class.as_str(), now_ms.max(0), clean_reason],
    )?;
    Ok(changed)
}

/// Transition an active claim for `(class, owner_id)` to `recovery_held`.
pub(in crate::storage) fn hold_for_recovery_in(
    connection: &Connection,
    class: WorkloadClass,
    owner_id: &str,
) -> Result<usize> {
    if schema_predates_host_resources(connection)? {
        return Ok(0);
    }
    let changed = connection.execute(
        "UPDATE resource_claims
         SET state = 'recovery_held'
         WHERE workload_class = ?1
           AND owner_id = ?2
           AND state = 'active'",
        params![class.as_str(), owner_id],
    )?;
    Ok(changed)
}

/// Transition every active claim of one class to `recovery_held` on unproven restart.
pub(in crate::storage) fn hold_all_for_recovery_in(
    connection: &Connection,
    class: WorkloadClass,
) -> Result<usize> {
    if schema_predates_host_resources(connection)? {
        return Ok(0);
    }
    let changed = connection.execute(
        "UPDATE resource_claims
         SET state = 'recovery_held'
         WHERE workload_class = ?1
           AND state = 'active'",
        [class.as_str()],
    )?;
    Ok(changed)
}

fn check_fit(
    policy: &HostResourcePolicy,
    summary: &HostResourceSummary,
    request: &ResourceRequest,
) -> Option<&'static str> {
    let total = summary.total_active;
    if !fits_u64(
        total.memory_bytes,
        request.memory_bytes,
        policy.max_memory_bytes,
    ) {
        return Some("host-memory-envelope");
    }
    if !fits_u64(total.cpu_milli, request.cpu_milli, policy.max_cpu_milli) {
        return Some("host-cpu-envelope");
    }
    if !fits_u32(
        total.worker_slots,
        request.worker_slots,
        policy.max_worker_slots,
    ) {
        return Some("host-worker-slot-envelope");
    }
    if !fits_u32(
        total.device_slots,
        request.device_slots,
        policy.max_device_slots,
    ) {
        return Some("host-device-slot-envelope");
    }
    if !request.workload_class.is_capture() {
        let non_cap = summary.non_capture_active;
        if !fits_u64(
            non_cap.memory_bytes,
            request.memory_bytes,
            policy.non_capture_memory_ceiling(),
        ) {
            return Some("host-capture-headroom-memory");
        }
        if !fits_u64(
            non_cap.cpu_milli,
            request.cpu_milli,
            policy.non_capture_cpu_ceiling(),
        ) {
            return Some("host-capture-headroom-cpu");
        }
        if !fits_u32(
            non_cap.worker_slots,
            request.worker_slots,
            policy.non_capture_slot_ceiling(),
        ) {
            return Some("host-capture-headroom-slots");
        }
    }
    None
}

fn fits_u64(current: u64, requested: u64, limit: u64) -> bool {
    current
        .checked_add(requested)
        .is_some_and(|next| next <= limit)
}

fn fits_u32(current: u32, requested: u32, limit: u32) -> bool {
    current
        .checked_add(requested)
        .is_some_and(|next| next <= limit)
}

fn read_policy(connection: &Connection) -> Result<HostResourcePolicy> {
    connection
        .query_row(
            "SELECT max_memory_bytes, max_cpu_milli, max_worker_slots, max_device_slots,
                    capture_headroom_memory_bytes, capture_headroom_cpu_milli, capture_headroom_worker_slots
             FROM host_resource_policy WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                ))
            },
        )
        .map_err(Error::from)
        .and_then(
            |(mem, cpu, slots, devs, cap_mem, cap_cpu, cap_slots)| {
                Ok(HostResourcePolicy {
                    max_memory_bytes: unsign_u64(mem)?,
                    max_cpu_milli: unsign_u64(cpu)?,
                    max_worker_slots: unsign_u32(slots)?,
                    max_device_slots: unsign_u32(devs)?,
                    capture_headroom_memory_bytes: unsign_u64(cap_mem)?,
                    capture_headroom_cpu_milli: unsign_u64(cap_cpu)?,
                    capture_headroom_worker_slots: unsign_u32(cap_slots)?,
                })
            },
        )
}

fn summary_in(connection: &Connection) -> Result<HostResourceSummary> {
    let policy = read_policy(connection)?;
    let mut statement = connection.prepare(
        "SELECT workload_class, state, memory_bytes, cpu_milli, worker_slots, device_slots, device_id
         FROM resource_claims
         WHERE state IN ('active', 'recovery_held')
         ORDER BY claim_id",
    )?;
    let mut rows = statement.query([])?;
    let mut total = ResourceUsage::default();
    let mut capture = ResourceUsage::default();
    let mut non_capture = ResourceUsage::default();
    let mut active_claims: u64 = 0;
    let mut recovery_held_claims: u64 = 0;
    let mut active_devices = Vec::new();
    while let Some(row) = rows.next()? {
        let class: String = row.get(0)?;
        let state: String = row.get(1)?;
        let mem = unsign_u64(row.get(2)?)?;
        let cpu = unsign_u64(row.get(3)?)?;
        let slots = unsign_u32(row.get(4)?)?;
        let devs = unsign_u32(row.get(5)?)?;
        let device: Option<String> = row.get(6)?;
        if state == "recovery_held" {
            recovery_held_claims = recovery_held_claims
                .checked_add(1)
                .ok_or(Error::CatalogIntegrity)?;
        } else {
            active_claims = active_claims
                .checked_add(1)
                .ok_or(Error::CatalogIntegrity)?;
        }
        add_usage(&mut total, mem, cpu, slots, devs)?;
        if class == "capture" {
            add_usage(&mut capture, mem, cpu, slots, devs)?;
        } else {
            add_usage(&mut non_capture, mem, cpu, slots, devs)?;
        }
        if let Some(device_id) = device {
            active_devices.push(device_id);
        }
    }
    Ok(HostResourceSummary {
        policy,
        total_active: total,
        capture_active: capture,
        non_capture_active: non_capture,
        active_claims,
        recovery_held_claims,
        active_devices,
    })
}

fn add_usage(target: &mut ResourceUsage, mem: u64, cpu: u64, slots: u32, devs: u32) -> Result<()> {
    target.memory_bytes = target
        .memory_bytes
        .checked_add(mem)
        .ok_or(Error::CatalogIntegrity)?;
    target.cpu_milli = target
        .cpu_milli
        .checked_add(cpu)
        .ok_or(Error::CatalogIntegrity)?;
    target.worker_slots = target
        .worker_slots
        .checked_add(slots)
        .ok_or(Error::CatalogIntegrity)?;
    target.device_slots = target
        .device_slots
        .checked_add(devs)
        .ok_or(Error::CatalogIntegrity)?;
    Ok(())
}

fn sanitize_reason(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || "_.:-".contains(ch) {
                ch
            } else {
                '-'
            }
        })
        .take(128)
        .collect();
    if filtered.is_empty() {
        "released".to_owned()
    } else {
        filtered
    }
}

fn sql_u64(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::StorageIntegrity)
}

fn unsign_u64(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::CatalogIntegrity)
}

fn unsign_u32(value: i64) -> Result<u32> {
    u32::try_from(value).map_err(|_| Error::CatalogIntegrity)
}

/// Drops v56 host resource tables so older migration fixtures can replay cleanly.
#[cfg(test)]
pub(crate) fn revert_056_for_tests(connection: &Connection) -> Result<()> {
    super::translations::revert_057_for_tests(connection)?;
    connection.execute_batch(
        "DROP TABLE IF EXISTS resource_claims;
         DROP TRIGGER IF EXISTS host_resource_policy_no_delete;
         DROP TABLE IF EXISTS host_resource_policy;",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
