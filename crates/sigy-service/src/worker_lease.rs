//! Fenced remote worker leases, HMAC-SHA256 blob capabilities, container/K8s specs, and memo views (Wave 17).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Error, Result, storage::validate_key};

const MAX_CAPABILITY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_DECLARATION_PROFILES: usize = 32;
const MAX_PATH_BYTES: usize = 1024;

/// Supported execution isolation backends for local and remote workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorClass {
    LocalProcess,
    RemoteMtls,
    RootlessContainer,
    K8sJob,
}

impl ExecutorClass {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LocalProcess => "local_process",
            Self::RemoteMtls => "remote_mtls",
            Self::RootlessContainer => "rootless_container",
            Self::K8sJob => "k8s_job",
        }
    }

    /// Parse canonical SQL or CLI token.
    ///
    /// # Errors
    /// Fails closed on unknown executor classes.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "local_process" => Ok(Self::LocalProcess),
            "remote_mtls" => Ok(Self::RemoteMtls),
            "rootless_container" => Ok(Self::RootlessContainer),
            "k8s_job" => Ok(Self::K8sJob),
            _ => Err(Error::InvalidInput("executor class")),
        }
    }
}

/// Separation between drained local groups and fenced remote publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainmentKind {
    DrainedLocal,
    FencedRemote,
}

impl ContainmentKind {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DrainedLocal => "drained_local",
            Self::FencedRemote => "fenced_remote",
        }
    }

    /// Parse canonical SQL token.
    ///
    /// # Errors
    /// Fails closed on unknown containment kinds.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "drained_local" => Ok(Self::DrainedLocal),
            "fenced_remote" => Ok(Self::FencedRemote),
            _ => Err(Error::CatalogIntegrity),
        }
    }
}

/// Administrative lifecycle state of one registered worker host/process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerState {
    Active,
    Draining,
    Revoked,
}

impl WorkerState {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Draining => "draining",
            Self::Revoked => "revoked",
        }
    }

    /// Parse canonical SQL or CLI token.
    ///
    /// # Errors
    /// Fails closed on unknown worker states.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "draining" => Ok(Self::Draining),
            "revoked" => Ok(Self::Revoked),
            _ => Err(Error::InvalidInput("worker state")),
        }
    }
}

/// Lifecycle state of a generation-fenced worker attempt lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseState {
    Leased,
    Cancelling,
    Completed,
    Failed,
    Orphaned,
    Revoked,
}

impl LeaseState {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Leased => "leased",
            Self::Cancelling => "cancelling",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Orphaned => "orphaned",
            Self::Revoked => "revoked",
        }
    }

    /// Parse canonical SQL token.
    ///
    /// # Errors
    /// Fails closed on unknown lease states.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "leased" => Ok(Self::Leased),
            "cancelling" => Ok(Self::Cancelling),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "orphaned" => Ok(Self::Orphaned),
            "revoked" => Ok(Self::Revoked),
            _ => Err(Error::CatalogIntegrity),
        }
    }

    /// Whether this lease state is terminal and refuses further heartbeats or results.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Orphaned | Self::Revoked
        )
    }
}

/// Registered execution worker metadata owned by the coordinating service catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerRegistration {
    pub id: String,
    pub executor_class: ExecutorClass,
    pub device_label: String,
    pub declared_profiles: Vec<String>,
    pub state: WorkerState,
    pub max_concurrent_leases: u32,
    pub created_ms: i64,
    pub updated_ms: i64,
}

/// Generation-fenced lease record binding one worker attempt to one content-addressed job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerLeaseView {
    pub lease_id: String,
    pub worker_id: String,
    pub job_id: String,
    pub job_kind: String,
    pub attempt_generation: u32,
    pub spec_sha256: String,
    pub state: LeaseState,
    pub containment_kind: ContainmentKind,
    pub paid_attempt: bool,
    pub reserved_micros: i64,
    pub granted_ms: i64,
    pub heartbeat_ms: i64,
    pub expires_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_device: Option<String>,
    pub uncertain_liability: bool,
}

/// Response returned when a worker renews an active lease heartbeat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerHeartbeatOutcome {
    pub lease_id: String,
    pub worker_id: String,
    pub attempt_generation: u32,
    pub state: LeaseState,
    pub cancelling: bool,
    pub expires_ms: i64,
}

/// Response returned when a worker submits a completed or failed execution envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerSubmissionOutcome {
    pub lease_id: String,
    pub worker_id: String,
    pub job_id: String,
    pub attempt_generation: u32,
    pub accepted: bool,
    pub replayed: bool,
    pub state: LeaseState,
    pub containment_kind: ContainmentKind,
    pub output_sha256: String,
}

/// Observable occupancy and hit counts for bounded exact translation memoization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoStats {
    pub entry_count: u64,
    pub capacity: u64,
    pub total_hits: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_created_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest_created_ms: Option<i64>,
}

/// Exact cached translation cue hit; `reused` is always explicitly `true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoHit {
    pub memo_key: String,
    pub output_json: String,
    pub output_sha256: String,
    pub hit_count: u64,
    pub reused: bool,
}

/// Unified IPC view returned by `Operation::Worker` queries and maintenance mutations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerSnapshot {
    pub workers: Vec<WorkerRegistration>,
    pub leases: Vec<WorkerLeaseView>,
    pub active_lease_count: u32,
    pub orphaned_paid_count: u32,
    pub memo: MemoStats,
}

/// Service-held secret signing scoped blob capabilities for remote worker leases.
#[derive(Clone)]
pub struct BlobCapabilitySecret {
    key: [u8; 32],
}

impl std::fmt::Debug for BlobCapabilitySecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlobCapabilitySecret")
            .field("key", &"[REDACTED]")
            .finish()
    }
}

impl BlobCapabilitySecret {
    /// Generate a fresh OS-random 256-bit HMAC capability key.
    ///
    /// # Errors
    /// Fails closed if OS randomness is unavailable.
    pub fn generate() -> Result<Self> {
        let mut key = [0_u8; 32];
        getrandom::fill(&mut key).map_err(|_| Error::Protocol("capability RNG unavailable"))?;
        Ok(Self { key })
    }

    /// Construct from an explicit 32-byte key (primarily for deterministic tests or sealed stores).
    #[must_use]
    pub const fn from_bytes(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// Mint one short-lived capability scoped strictly to a `(lease_id, worker_id, blob_sha256)` tuple.
    ///
    /// # Errors
    /// Rejects malformed IDs, invalid SHA-256 digests, zero/oversized byte ceilings, or negative clocks.
    pub fn mint(
        &self,
        lease_id: &str,
        worker_id: &str,
        blob_sha256: &str,
        max_bytes: u64,
        expires_ms: i64,
    ) -> Result<BlobCapabilityToken> {
        validate_capability_inputs(lease_id, worker_id, blob_sha256, max_bytes, expires_ms)?;
        let msg = capability_message(lease_id, worker_id, blob_sha256, max_bytes, expires_ms);
        let mac = hmac_sha256(&self.key, msg.as_bytes());
        Ok(BlobCapabilityToken {
            lease_id: lease_id.to_owned(),
            worker_id: worker_id.to_owned(),
            blob_sha256: blob_sha256.to_owned(),
            max_bytes,
            expires_ms,
            mac_hex: encode_hex(&mac),
        })
    }
}

/// Content-scoped capability token authorising a remote worker to read one hash-addressed blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobCapabilityToken {
    pub lease_id: String,
    pub worker_id: String,
    pub blob_sha256: String,
    pub max_bytes: u64,
    pub expires_ms: i64,
    pub mac_hex: String,
}

impl BlobCapabilityToken {
    /// Verify authenticity, expiry, worker binding, blob identity, and byte cap in constant time.
    ///
    /// # Errors
    /// Fails closed on any expired, tampered, cross-worker, cross-blob, or over-budget read.
    pub fn verify(
        &self,
        secret: &BlobCapabilitySecret,
        worker_id: &str,
        blob_sha256: &str,
        requested_bytes: u64,
        now_ms: i64,
    ) -> Result<()> {
        validate_capability_inputs(
            &self.lease_id,
            &self.worker_id,
            &self.blob_sha256,
            self.max_bytes,
            self.expires_ms,
        )?;
        if now_ms < 0 || now_ms > self.expires_ms {
            return Err(Error::InvalidInput("blob capability expired"));
        }
        if self.worker_id != worker_id || self.blob_sha256 != blob_sha256 {
            return Err(Error::InvalidInput("blob capability scope mismatch"));
        }
        if requested_bytes == 0 || requested_bytes > self.max_bytes {
            return Err(Error::InvalidInput("blob capability byte ceiling exceeded"));
        }
        let provided = decode_hex32(&self.mac_hex)?;
        let msg = capability_message(
            &self.lease_id,
            &self.worker_id,
            &self.blob_sha256,
            self.max_bytes,
            self.expires_ms,
        );
        let expected = hmac_sha256(&secret.key, msg.as_bytes());
        if !constant_time_eq(&provided, &expected) {
            return Err(Error::InvalidInput("blob capability HMAC mismatch"));
        }
        Ok(())
    }
}

/// Validated parameters for rootless Podman or Kubernetes Job isolated templates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerJobSpecInput {
    pub image_ref: String,
    pub task_id: String,
    pub generation: u32,
    pub spec_sha256: String,
    pub memory_mib: u32,
    pub cpu_cores: u32,
    pub wall_seconds: u32,
    pub workspace_dir: String,
}

impl ContainerJobSpecInput {
    /// Validate digest pinning, finite bounds, and safe workspace/identifier tokens.
    ///
    /// # Errors
    /// Refuses unpinned images, invalid digests, out-of-range limits, or unsafe workspace paths.
    pub fn validate(&self) -> Result<()> {
        validate_key(&self.task_id, "container task ID")?;
        if self.generation == 0 || !is_sha256(&self.spec_sha256) {
            return Err(Error::InvalidInput("container spec identity"));
        }
        validate_pinned_image_ref(&self.image_ref)?;
        if !(128..=65_536).contains(&self.memory_mib)
            || !(1..=64).contains(&self.cpu_cores)
            || !(1..=3_600).contains(&self.wall_seconds)
        {
            return Err(Error::InvalidInput("container resource bounds"));
        }
        if self.workspace_dir.trim().is_empty()
            || self.workspace_dir.len() > MAX_PATH_BYTES
            || self
                .workspace_dir
                .chars()
                .any(|ch| ch.is_control() || matches!(ch, ':' | '\n' | '\r'))
        {
            return Err(Error::InvalidInput("container workspace dir"));
        }
        Ok(())
    }
}

/// Render an explicit argv list for a rootless network-disabled container run (zero shell).
///
/// # Errors
/// Fails closed if `input` violates digest pinning or resource bounds.
pub fn render_rootless_container_spec(input: &ContainerJobSpecInput) -> Result<Vec<String>> {
    input.validate()?;
    Ok(vec![
        "podman".to_owned(),
        "run".to_owned(),
        "--rm".to_owned(),
        "--network".to_owned(),
        "none".to_owned(),
        "--read-only".to_owned(),
        "--cap-drop=ALL".to_owned(),
        "--security-opt=no-new-privileges:true".to_owned(),
        "--pids-limit=32".to_owned(),
        format!("--memory={}m", input.memory_mib),
        format!("--cpus={}", input.cpu_cores),
        "--volume".to_owned(),
        format!("{}:/work:rw", input.workspace_dir),
        "--workdir".to_owned(),
        "/work".to_owned(),
        "--env".to_owned(),
        format!("SIGY_TASK_ID={}", input.task_id),
        "--env".to_owned(),
        format!("SIGY_GENERATION={}", input.generation),
        "--env".to_owned(),
        format!("SIGY_SPEC_SHA256={}", input.spec_sha256),
        input.image_ref.clone(),
    ])
}

/// Render a deterministic Kubernetes Job YAML manifest with `backoffLimit: 0` and default-deny egress.
///
/// # Errors
/// Fails closed if `input` violates digest pinning or resource bounds.
pub fn render_k8s_job_spec(input: &ContainerJobSpecInput) -> Result<String> {
    input.validate()?;
    let job_name = format!(
        "sigy-job-{}-g{}",
        input.task_id.to_ascii_lowercase().replace(['_', ':'], "-"),
        input.generation
    );
    let quoted_image = serde_json::to_string(&input.image_ref)?;
    let quoted_task = serde_json::to_string(&input.task_id)?;
    let quoted_spec = serde_json::to_string(&input.spec_sha256)?;
    let quoted_name = serde_json::to_string(&job_name)?;
    Ok(format!(
        "apiVersion: batch/v1\n\
         kind: Job\n\
         metadata:\n\
           name: {quoted_name}\n\
           annotations:\n\
             sigy.dev/network-egress: \"deny-default\"\n\
         spec:\n\
           backoffLimit: 0\n\
           activeDeadlineSeconds: {}\n\
           template:\n\
             metadata:\n\
               annotations:\n\
                 sigy.dev/network-egress: \"deny-default\"\n\
             spec:\n\
               restartPolicy: Never\n\
               automountServiceAccountToken: false\n\
               containers:\n\
                 - name: sigy-worker\n\
                   image: {quoted_image}\n\
                   env:\n\
                     - name: SIGY_TASK_ID\n\
                       value: {quoted_task}\n\
                     - name: SIGY_GENERATION\n\
                       value: \"{}\"\n\
                     - name: SIGY_SPEC_SHA256\n\
                       value: {quoted_spec}\n\
                   resources:\n\
                     limits:\n\
                       memory: \"{}Mi\"\n\
                       cpu: \"{}\"\n\
                   securityContext:\n\
                     runAsNonRoot: true\n\
                     allowPrivilegeEscalation: false\n\
                     readOnlyRootFilesystem: true\n\
                     capabilities:\n\
                       drop: [\"ALL\"]\n",
        input.wall_seconds, input.generation, input.memory_mib, input.cpu_cores
    ))
}

pub(crate) fn validate_profile_list(profiles: &[String]) -> Result<String> {
    if profiles.len() > MAX_DECLARATION_PROFILES {
        return Err(Error::InvalidInput(
            "declared worker profile limit exceeded",
        ));
    }
    for profile in profiles {
        validate_key(profile, "declared worker profile")?;
    }
    Ok(serde_json::to_string(profiles)?)
}

pub(crate) fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_pinned_image_ref(image_ref: &str) -> Result<()> {
    if image_ref.trim().is_empty()
        || image_ref.len() > 512
        || image_ref
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(Error::InvalidInput("container image ref"));
    }
    let Some((_, digest)) = image_ref.rsplit_once("@sha256:") else {
        return Err(Error::InvalidInput(
            "container image must pin @sha256: digest",
        ));
    };
    if !is_sha256(digest) {
        return Err(Error::InvalidInput(
            "container image @sha256 digest malformed",
        ));
    }
    Ok(())
}

fn validate_capability_inputs(
    lease_id: &str,
    worker_id: &str,
    blob_sha256: &str,
    max_bytes: u64,
    expires_ms: i64,
) -> Result<()> {
    validate_key(lease_id, "lease ID")?;
    validate_key(worker_id, "worker ID")?;
    if !is_sha256(blob_sha256) {
        return Err(Error::InvalidInput("blob capability sha256"));
    }
    if max_bytes == 0 || max_bytes > MAX_CAPABILITY_BYTES || expires_ms < 0 {
        return Err(Error::InvalidInput("blob capability bounds"));
    }
    Ok(())
}

fn capability_message(
    lease_id: &str,
    worker_id: &str,
    blob_sha256: &str,
    max_bytes: u64,
    expires_ms: i64,
) -> String {
    format!("sigy-blob-cap-v1|{lease_id}|{worker_id}|{blob_sha256}|{max_bytes}|{expires_ms}")
}

/// Pure-Rust RFC 2104 HMAC-SHA256 over a 32-byte key (zero extra crates).
fn hmac_sha256(key: &[u8; 32], message: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36_u8; 64];
    let mut opad = [0x5c_u8; 64];
    for i in 0..32 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let outer_digest = outer.finalize();
    let mut out = [0_u8; 32];
    out.copy_from_slice(&outer_digest);
    out
}

fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0_u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn encode_hex(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn decode_hex32(hex: &str) -> Result<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(Error::InvalidInput("blob capability MAC malformed"));
    }
    let mut out = [0_u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let pair = &hex[i * 2..i * 2 + 2];
        *slot = u8::from_str_radix(pair, 16)
            .map_err(|_| Error::InvalidInput("blob capability MAC malformed"))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_blob_capability_enforces_exact_scope_expiry_bytes_and_constant_time_mac() -> Result<()>
    {
        let secret = BlobCapabilitySecret::from_bytes([0x42; 32]);
        assert!(format!("{secret:?}").contains("[REDACTED]"));

        let sha = "a".repeat(64);
        let token = secret.mint("lease-1", "worker-1", &sha, 4096, 1_000)?;
        token.verify(&secret, "worker-1", &sha, 1024, 999)?;
        token.verify(&secret, "worker-1", &sha, 4096, 1_000)?;

        assert!(token.verify(&secret, "worker-2", &sha, 1024, 999).is_err());
        assert!(
            token
                .verify(&secret, "worker-1", &"b".repeat(64), 1024, 999)
                .is_err()
        );
        assert!(token.verify(&secret, "worker-1", &sha, 0, 999).is_err());
        assert!(token.verify(&secret, "worker-1", &sha, 4097, 999).is_err());
        assert!(
            token
                .verify(&secret, "worker-1", &sha, 1024, 1_001)
                .is_err()
        );

        let mut tampered = token.clone();
        tampered.max_bytes = 8192;
        assert!(
            tampered
                .verify(&secret, "worker-1", &sha, 1024, 999)
                .is_err()
        );

        let other = BlobCapabilitySecret::generate()?;
        assert!(token.verify(&other, "worker-1", &sha, 1024, 999).is_err());
        Ok(())
    }

    #[test]
    fn container_and_k8s_renderers_enforce_pinned_digest_and_no_network() -> Result<()> {
        let spec = ContainerJobSpecInput {
            image_ref: format!("ghcr.io/sigy/worker@sha256:{}", "c".repeat(64)),
            task_id: "task_1".to_owned(),
            generation: 2,
            spec_sha256: "d".repeat(64),
            memory_mib: 1024,
            cpu_cores: 2,
            wall_seconds: 120,
            workspace_dir: "/tmp/sigy-work".to_owned(),
        };
        let argv = render_rootless_container_spec(&spec)?;
        assert_eq!(argv[0], "podman");
        assert!(argv.windows(2).any(|w| w == ["--network", "none"]));
        assert!(argv.contains(&"--cap-drop=ALL".to_owned()));

        let k8s = render_k8s_job_spec(&spec)?;
        assert!(k8s.contains("backoffLimit: 0"));
        assert!(k8s.contains("activeDeadlineSeconds: 120"));
        assert!(k8s.contains("deny-default"));
        assert!(k8s.contains(&spec.image_ref));

        let unpinned = ContainerJobSpecInput {
            image_ref: "ghcr.io/sigy/worker:latest".to_owned(),
            ..spec.clone()
        };
        assert!(render_rootless_container_spec(&unpinned).is_err());
        assert!(render_k8s_job_spec(&unpinned).is_err());
        Ok(())
    }

    #[test]
    fn executor_and_worker_enums_roundtrip() -> Result<()> {
        for cls in [
            ExecutorClass::LocalProcess,
            ExecutorClass::RemoteMtls,
            ExecutorClass::RootlessContainer,
            ExecutorClass::K8sJob,
        ] {
            assert_eq!(ExecutorClass::parse(cls.as_str())?, cls);
        }
        assert!(ExecutorClass::parse("ssh").is_err());
        for st in [
            WorkerState::Active,
            WorkerState::Draining,
            WorkerState::Revoked,
        ] {
            assert_eq!(WorkerState::parse(st.as_str())?, st);
        }
        assert!(WorkerState::parse("idle").is_err());
        Ok(())
    }
}
