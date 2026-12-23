//! Typed async IPC client with generation-fenced bounded lanes and per-client playback isolation.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use sigy_service::{
    Error, Result,
    archive::{ArchivePage, ArchiveQuery},
    claim::ClaimView,
    control::{
        self, AnalysisOperation, AnomalyOperation, ClaimOperation, ClaimPage, DiagnosticsOperation,
        DiagnosticsPage, DirectoryOperation, DoctorReport, DvrOperation, EventBatch,
        ListenOperation, ListenView, MonitorOperation, MonitorPage, NewsOperation, Operation,
        OrderedStationPage, PlaybackOperation, PlaybackView, RecognitionView, RecordingOperation,
        RecordingPage, ScheduleOperation, SchedulePage, Snapshot, SourcePage, TaskOperation,
        TaskPage, WorkerOperation,
    },
    discovery::{RefreshRequest, StationFilter},
    monitor::{BriefingPage, FindingPage, MonitorCoverage, MonitorMatches},
    news::{NewsSnapshot, NewsSourceSpec},
    recognition::TranscriptCuePage,
    remote_tls::RemoteTlsClientConfig,
    sources::{NetworkScope, RedirectPolicy},
    storage::{
        anomaly::AnomalySnapshot,
        discovery::RefreshStatus,
        dvr::{DvrStatus, Retention},
        revisions::{RevisionComparison, RevisionDependencies},
    },
    task::{
        TaskView,
        evidence::TaskEvidenceView,
        planner::{PlannerProfileView, TaskPlanView},
    },
    translation::TranslationPage,
    worker_lease::{ExecutorClass, MemoStats, WorkerRegistration, WorkerSnapshot},
};
use tokio::sync::Semaphore;

use crate::{ClientId, ClientRole, EventStream, WorkspaceSummary};

const CONTROL_LANE_PERMITS: usize = 4;
const METADATA_LANE_PERMITS: usize = 4;

/// Opt-in PQ-hybrid mTLS target for controlling a remote `sigy-service` instance.
#[derive(Debug, Clone)]
pub struct RemoteEndpoint {
    pub addr: SocketAddr,
    pub server_name: String,
    pub tls: RemoteTlsClientConfig,
}

/// Bounded multi-client IPC handle targeting one `sigy-service` data directory or remote mTLS host.
///
/// Separate semaphores fence control/playback mutations from metadata queries so a
/// slow read cannot starve playback stop or client disconnect. Every connection loads
/// the current local endpoint descriptor freshly, allowing transparent reconnect across
/// service restarts.
#[derive(Debug, Clone)]
pub struct SigyClient {
    data_dir: PathBuf,
    remote: Option<RemoteEndpoint>,
    client_id: ClientId,
    control_lane: Arc<Semaphore>,
    metadata_lane: Arc<Semaphore>,
    generation: Arc<AtomicU64>,
}

impl SigyClient {
    /// Construct a client targeting `data_dir` with an explicit validated [`ClientId`].
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>, client_id: ClientId) -> Self {
        Self {
            data_dir: data_dir.into(),
            remote: None,
            client_id,
            control_lane: Arc::new(Semaphore::new(CONTROL_LANE_PERMITS)),
            metadata_lane: Arc::new(Semaphore::new(METADATA_LANE_PERMITS)),
            generation: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Construct a client targeting an authenticated remote PQ-hybrid mTLS `sigy-service`.
    #[must_use]
    pub fn connect_remote(remote: RemoteEndpoint, client_id: ClientId) -> Self {
        Self {
            data_dir: PathBuf::new(),
            remote: Some(remote),
            client_id,
            control_lane: Arc::new(Semaphore::new(CONTROL_LANE_PERMITS)),
            metadata_lane: Arc::new(Semaphore::new(METADATA_LANE_PERMITS)),
            generation: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Construct a client with a freshly generated role-tagged [`ClientId`].
    ///
    /// # Errors
    /// Fails closed if OS randomness is unavailable.
    pub fn for_role(data_dir: impl Into<PathBuf>, role: ClientRole) -> Result<Self> {
        Ok(Self::new(data_dir, ClientId::generated(role)?))
    }

    /// Construct a remote mTLS client with a freshly generated role-tagged [`ClientId`].
    ///
    /// # Errors
    /// Fails closed if OS randomness is unavailable.
    pub fn remote_for_role(remote: RemoteEndpoint, role: ClientRole) -> Result<Self> {
        Ok(Self::connect_remote(remote, ClientId::generated(role)?))
    }

    /// Whether this client connects over authenticated remote mTLS rather than local IPC.
    #[must_use]
    pub const fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// Remote endpoint details when configured via [`SigyClient::connect_remote`].
    #[must_use]
    pub const fn remote_endpoint(&self) -> Option<&RemoteEndpoint> {
        self.remote.as_ref()
    }

    /// Data directory hosting the target `sigy-service` local IPC endpoint.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Stable ownership token sent on playback and disconnect operations.
    #[must_use]
    pub const fn client_id(&self) -> &ClientId {
        &self.client_id
    }

    /// Current UI generation fence counter for discarding stale async responses.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Advance the UI generation fence and return the new generation number.
    #[must_use]
    pub fn bump_generation(&self) -> u64 {
        self.generation
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1)
    }

    async fn request_transport(&self, operation: Operation) -> Result<Snapshot> {
        if let Some(remote) = &self.remote {
            Box::pin(control::remote::request_remote_snapshot(
                remote.addr,
                &remote.server_name,
                &remote.tls,
                operation,
            ))
            .await
        } else {
            Box::pin(control::request(&self.data_dir, operation)).await
        }
    }

    /// Execute one operation on the control/mutation lane.
    ///
    /// # Errors
    /// Returns IPC, protocol, timeout, or application errors from `sigy-service`.
    pub async fn control_request(&self, operation: Operation) -> Result<Snapshot> {
        let _permit = self
            .control_lane
            .acquire()
            .await
            .map_err(|_| Error::ServiceStopped)?;
        self.request_transport(operation).await
    }

    /// Execute one read-only operation on the bounded metadata lane.
    ///
    /// # Errors
    /// Returns IPC, protocol, timeout, or application errors from `sigy-service`.
    pub async fn metadata_request(&self, operation: Operation) -> Result<Snapshot> {
        let _permit = self
            .metadata_lane
            .acquire()
            .await
            .map_err(|_| Error::ServiceStopped)?;
        self.request_transport(operation).await
    }

    /// Fetch the current live service status snapshot.
    ///
    /// # Errors
    /// Returns IPC or service errors.
    pub async fn status(&self) -> Result<Snapshot> {
        self.metadata_request(Operation::Status {}).await
    }

    /// Run read-only preflight doctor checks against the running service.
    ///
    /// # Errors
    /// Returns IPC errors or protocol errors if `doctor` is missing.
    pub async fn doctor(&self) -> Result<DoctorReport> {
        let snapshot = self.metadata_request(Operation::Doctor {}).await?;
        snapshot
            .doctor
            .ok_or(Error::Protocol("doctor report missing from response"))
    }

    /// Fetch current DVR quota, retention, and decoder status.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn dvr_status(&self) -> Result<DvrStatus> {
        let snapshot = self
            .metadata_request(Operation::Dvr {
                command: DvrOperation::Status {},
            })
            .await?;
        snapshot
            .dvr
            .ok_or(Error::Protocol("dvr status missing from response"))
    }

    /// Register one immutable HTTP source revision.
    ///
    /// # Errors
    /// Returns validation, conflict, capacity, or IPC errors.
    pub async fn register_source(
        &self,
        revision_id: impl Into<String>,
        name: impl Into<String>,
        url: impl Into<String>,
        network: NetworkScope,
        redirects: RedirectPolicy,
    ) -> Result<SourcePage> {
        let snapshot = self
            .control_request(Operation::RegisterSource {
                revision_id: revision_id.into(),
                name: name.into(),
                url: url.into(),
                network,
                redirects,
            })
            .await?;
        snapshot
            .source_page
            .ok_or(Error::Protocol("source page missing from response"))
    }

    /// List registered sources with cursor pagination.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn list_sources(&self, after: Option<String>, limit: u32) -> Result<SourcePage> {
        let snapshot = self
            .metadata_request(Operation::ListSources { after, limit })
            .await?;
        snapshot
            .source_page
            .ok_or(Error::Protocol("source page missing from response"))
    }

    /// Search cached directory stations ordered by station name.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn search_stations(
        &self,
        filter: StationFilter,
        favorites_only: bool,
        after: Option<String>,
        limit: u32,
    ) -> Result<OrderedStationPage> {
        let snapshot = self
            .metadata_request(Operation::Radio {
                command: DirectoryOperation::SearchOrdered {
                    filter,
                    favorites_only,
                    after,
                    limit,
                },
            })
            .await?;
        snapshot.ordered_station_page.ok_or(Error::Protocol(
            "ordered station page missing from response",
        ))
    }

    /// Mark or clear a cached directory station as a favorite.
    ///
    /// # Errors
    /// Returns not-found, validation, or IPC errors.
    pub async fn set_favorite(&self, id: impl Into<String>, favorite: bool) -> Result<()> {
        let _ = self
            .control_request(Operation::Radio {
                command: DirectoryOperation::SetFavorite {
                    id: id.into(),
                    favorite,
                },
            })
            .await?;
        Ok(())
    }

    /// Start one explicit directory refresh request (`radio refresh`).
    ///
    /// # Errors
    /// Returns rate-limit, network, service, or protocol errors.
    pub async fn refresh_directory(
        &self,
        id: impl Into<String>,
        request: RefreshRequest,
    ) -> Result<RefreshStatus> {
        let snapshot = self
            .control_request(Operation::Radio {
                command: DirectoryOperation::Refresh {
                    id: id.into(),
                    request,
                },
            })
            .await?;
        snapshot
            .directory_refresh
            .ok_or(Error::Protocol("directory refresh status missing"))
    }

    /// Poll status of an active or completed directory refresh job.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn refresh_directory_status(&self, id: impl Into<String>) -> Result<RefreshStatus> {
        let snapshot = self
            .metadata_request(Operation::Radio {
                command: DirectoryOperation::RefreshStatus { id: id.into() },
            })
            .await?;
        snapshot
            .directory_refresh
            .ok_or(Error::Protocol("directory refresh status missing"))
    }

    /// Register or reuse an immutable source revision for one cached directory station.
    ///
    /// # Errors
    /// Returns not-found, destination/redirect policy, or IPC errors.
    pub async fn register_station_source(
        &self,
        station_id: impl Into<String>,
        revision_id: impl Into<String>,
        redirects: RedirectPolicy,
    ) -> Result<SourcePage> {
        let snapshot = self
            .control_request(Operation::Radio {
                command: DirectoryOperation::Add {
                    id: station_id.into(),
                    revision_id: revision_id.into(),
                    redirects,
                },
            })
            .await?;
        snapshot
            .source_page
            .ok_or(Error::Protocol("source page missing from response"))
    }

    /// Start one explicit service-side live listen (`listen source`).
    ///
    /// # Errors
    /// Returns service-required, acquisition, or IPC errors.
    pub async fn start_listen(
        &self,
        id: impl Into<String>,
        revision_id: impl Into<String>,
    ) -> Result<ListenView> {
        let snapshot = self
            .control_request(Operation::Listen {
                command: ListenOperation::Start {
                    id: id.into(),
                    revision_id: revision_id.into(),
                },
            })
            .await?;
        snapshot
            .listen
            .ok_or(Error::Protocol("listen view missing from response"))
    }

    /// Stop one active service-side live listen session.
    ///
    /// # Errors
    /// Returns service-required, not-found, or IPC errors.
    pub async fn stop_listen(&self, id: impl Into<String>) -> Result<ListenView> {
        let snapshot = self
            .control_request(Operation::Listen {
                command: ListenOperation::Stop { id: id.into() },
            })
            .await?;
        snapshot
            .listen
            .ok_or(Error::Protocol("listen view missing from response"))
    }

    /// Inspect status of one service-side live listen session.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn listen_status(&self, id: impl Into<String>) -> Result<ListenView> {
        let snapshot = self
            .metadata_request(Operation::Listen {
                command: ListenOperation::Status { id: id.into() },
            })
            .await?;
        snapshot
            .listen
            .ok_or(Error::Protocol("listen view missing from response"))
    }

    /// Start one bounded local recording against a registered `source_revision`.
    ///
    /// # Errors
    /// Returns service-required, storage-quota, capacity, or IPC errors.
    pub async fn start_recording(
        &self,
        id: impl Into<String>,
        source_revision: impl Into<String>,
        seconds: u64,
        maximum_bytes: u64,
        retention: Retention,
        icy: bool,
    ) -> Result<RecordingPage> {
        let snapshot = self
            .control_request(Operation::Record {
                command: RecordingOperation::Start {
                    id: id.into(),
                    source_revision: source_revision.into(),
                    seconds,
                    maximum_bytes,
                    retention,
                    icy,
                },
            })
            .await?;
        snapshot
            .recording_page
            .ok_or(Error::Protocol("recording page missing from response"))
    }

    /// Stop one active recording cleanly; sealed segments stay readable.
    ///
    /// # Errors
    /// Returns not-found, stale capture, or IPC errors.
    pub async fn stop_recording(&self, id: impl Into<String>) -> Result<RecordingPage> {
        let snapshot = self
            .control_request(Operation::Record {
                command: RecordingOperation::Stop { id: id.into() },
            })
            .await?;
        snapshot
            .recording_page
            .ok_or(Error::Protocol("recording page missing from response"))
    }

    /// List recordings with cursor pagination.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn list_recordings(
        &self,
        after: Option<String>,
        limit: u32,
    ) -> Result<RecordingPage> {
        let snapshot = self
            .metadata_request(Operation::Record {
                command: RecordingOperation::List { after, limit },
            })
            .await?;
        snapshot
            .recording_page
            .ok_or(Error::Protocol("recording page missing from response"))
    }

    /// Inspect one recording by identifier.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn show_recording(&self, id: impl Into<String>) -> Result<RecordingPage> {
        let snapshot = self
            .metadata_request(Operation::Record {
                command: RecordingOperation::Show { id: id.into() },
            })
            .await?;
        snapshot
            .recording_page
            .ok_or(Error::Protocol("recording page missing from response"))
    }

    /// List configured watch monitors.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn list_monitors(&self) -> Result<MonitorPage> {
        let snapshot = self
            .metadata_request(Operation::Monitor {
                command: MonitorOperation::List {},
            })
            .await?;
        snapshot
            .monitor
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("monitor page missing from response"))
    }

    /// List stored manual claims.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn list_claims(&self) -> Result<ClaimPage> {
        let snapshot = self
            .metadata_request(Operation::Claim {
                command: ClaimOperation::List {},
            })
            .await?;
        snapshot
            .claim
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("claim page missing from response"))
    }

    /// List tasks with cursor pagination.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn list_tasks(&self, after: Option<String>, limit: u32) -> Result<TaskPage> {
        let snapshot = self
            .metadata_request(Operation::Task {
                command: TaskOperation::List { after, limit },
            })
            .await?;
        snapshot
            .task
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("task page missing from response"))
    }

    /// List recording schedules with cursor pagination.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn list_schedules(&self, after: Option<String>, limit: u32) -> Result<SchedulePage> {
        let snapshot = self
            .metadata_request(Operation::Schedule {
                command: ScheduleOperation::List { after, limit },
            })
            .await?;
        snapshot
            .schedule
            .ok_or(Error::Protocol("schedule page missing from response"))
    }

    /// Read local diagnostics ring status.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn diagnostics_status(&self) -> Result<DiagnosticsPage> {
        let snapshot = self
            .metadata_request(Operation::Diagnostics {
                command: DiagnosticsOperation::Status {},
            })
            .await?;
        snapshot
            .diagnostics
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("diagnostics page missing from response"))
    }

    /// Read redacted allow-listed diagnostic events from the finite local ring.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn diagnostics_tail(&self, limit: Option<u32>) -> Result<DiagnosticsPage> {
        let snapshot = self
            .metadata_request(Operation::Diagnostics {
                command: DiagnosticsOperation::Tail { limit },
            })
            .await?;
        snapshot
            .diagnostics
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("diagnostics page missing from response"))
    }

    /// Read original-script transcript cues for one analysis pin.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn transcript_cues(
        &self,
        id: impl Into<String>,
        revision: Option<i64>,
        after: Option<u32>,
    ) -> Result<TranscriptCuePage> {
        let snapshot = self
            .metadata_request(Operation::Analysis {
                command: AnalysisOperation::Transcript {
                    id: id.into(),
                    revision,
                    after,
                },
            })
            .await?;
        match snapshot.recognition.map(|boxed| *boxed) {
            Some(RecognitionView::Transcript { page }) => Ok(page),
            Some(RecognitionView::Empty { .. }) => Err(Error::NotFound),
            _ => Err(Error::Protocol("transcript page missing from response")),
        }
    }

    /// Read aligned original-script and chosen-target translation pairs for one transcript.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn translation_cues(
        &self,
        id: impl Into<String>,
        transcript_revision: Option<i64>,
        revision: Option<i64>,
        target: Option<String>,
        after: Option<u32>,
    ) -> Result<TranslationPage> {
        let snapshot = self
            .metadata_request(Operation::Analysis {
                command: AnalysisOperation::Translation {
                    id: id.into(),
                    transcript_revision,
                    revision,
                    target,
                    after,
                },
            })
            .await?;
        match snapshot.recognition.map(|boxed| *boxed) {
            Some(RecognitionView::Translation { page }) => Ok(page),
            Some(RecognitionView::Empty { .. }) => Err(Error::NotFound),
            _ => Err(Error::Protocol("translation page missing from response")),
        }
    }

    /// Run a bounded literal archive search over original scripts and translations.
    ///
    /// # Errors
    /// Returns validation, IPC, or protocol errors.
    pub async fn archive_search(&self, query: ArchiveQuery) -> Result<ArchivePage> {
        let snapshot = self
            .metadata_request(Operation::Analysis {
                command: AnalysisOperation::Search { query },
            })
            .await?;
        match snapshot.recognition.map(|boxed| *boxed) {
            Some(RecognitionView::Search { page }) => Ok(*page),
            _ => Err(Error::Protocol("archive search page missing from response")),
        }
    }

    /// Compare two stored transcript revisions or two translation revisions (Operation 46).
    ///
    /// # Errors
    /// Returns validation, not-found, IPC, or protocol errors.
    pub async fn compare_revisions(
        &self,
        id: impl Into<String>,
        left_revision: i64,
        right_revision: i64,
        transcript_revision: Option<i64>,
        target: Option<String>,
    ) -> Result<RevisionComparison> {
        let snapshot = self
            .metadata_request(Operation::Analysis {
                command: AnalysisOperation::CompareRevisions {
                    id: id.into(),
                    left_revision,
                    right_revision,
                    transcript_revision,
                    target,
                },
            })
            .await?;
        snapshot
            .revision_comparison
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("revision comparison missing from response"))
    }

    /// Inspect dependent translations, findings, briefings, and claims citing a transcript revision.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn revision_dependencies(
        &self,
        id: impl Into<String>,
        transcript_revision: Option<i64>,
    ) -> Result<RevisionDependencies> {
        let snapshot = self
            .metadata_request(Operation::Analysis {
                command: AnalysisOperation::Dependencies {
                    id: id.into(),
                    transcript_revision,
                },
            })
            .await?;
        snapshot
            .revision_dependencies
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol(
                "revision dependencies missing from response",
            ))
    }

    /// Inspect one watch monitor (latest derived view or an explicit historical version).
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn show_monitor(
        &self,
        id: impl Into<String>,
        version: Option<u32>,
    ) -> Result<MonitorPage> {
        let snapshot = self
            .metadata_request(Operation::Monitor {
                command: MonitorOperation::Show {
                    id: id.into(),
                    version,
                },
            })
            .await?;
        snapshot
            .monitor
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("monitor page missing from response"))
    }

    /// Read stage-by-stage capture and processing coverage for a watch monitor window.
    ///
    /// # Errors
    /// Returns validation, not-found, IPC, or protocol errors.
    pub async fn monitor_coverage(
        &self,
        id: impl Into<String>,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<MonitorCoverage> {
        let snapshot = self
            .metadata_request(Operation::Monitor {
                command: MonitorOperation::Coverage {
                    id: id.into(),
                    from_ms,
                    to_ms,
                },
            })
            .await?;
        match snapshot.monitor.map(|boxed| *boxed) {
            Some(MonitorPage::Coverage { coverage }) => Ok(*coverage),
            _ => Err(Error::Protocol("monitor coverage missing from response")),
        }
    }

    /// Read literal passage matches for a watch monitor over `[from_ms, to_ms)`.
    ///
    /// # Errors
    /// Returns validation, not-found, IPC, or protocol errors.
    pub async fn monitor_matches(
        &self,
        id: impl Into<String>,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<MonitorMatches> {
        let snapshot = self
            .metadata_request(Operation::Monitor {
                command: MonitorOperation::Matches {
                    id: id.into(),
                    from_ms,
                    to_ms,
                },
            })
            .await?;
        match snapshot.monitor.map(|boxed| *boxed) {
            Some(MonitorPage::Matches { matches }) => Ok(*matches),
            _ => Err(Error::Protocol("monitor matches missing from response")),
        }
    }

    /// Inspect one stored finding citation for a monitor.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn show_finding(
        &self,
        monitor: impl Into<String>,
        finding: impl Into<String>,
    ) -> Result<FindingPage> {
        let snapshot = self
            .metadata_request(Operation::Monitor {
                command: MonitorOperation::ShowFinding {
                    monitor: monitor.into(),
                    finding: finding.into(),
                },
            })
            .await?;
        match snapshot.monitor.map(|boxed| *boxed) {
            Some(MonitorPage::Finding { finding }) => Ok(finding),
            _ => Err(Error::Protocol("finding page missing from response")),
        }
    }

    /// Inspect one frozen coverage-first briefing generation.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn show_briefing(
        &self,
        monitor: impl Into<String>,
        briefing: impl Into<String>,
    ) -> Result<BriefingPage> {
        let snapshot = self
            .metadata_request(Operation::Monitor {
                command: MonitorOperation::ShowBriefing {
                    monitor: monitor.into(),
                    briefing: briefing.into(),
                },
            })
            .await?;
        match snapshot.monitor.map(|boxed| *boxed) {
            Some(MonitorPage::Briefing { briefing }) => Ok(*briefing),
            _ => Err(Error::Protocol("briefing page missing from response")),
        }
    }

    /// Inspect one manual claim, including timeline, sightings, evidence links, and stale basis.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn show_claim(&self, id: impl Into<String>) -> Result<ClaimView> {
        let snapshot = self
            .metadata_request(Operation::Claim {
                command: ClaimOperation::Show { id: id.into() },
            })
            .await?;
        match snapshot.claim.map(|boxed| *boxed) {
            Some(ClaimPage::Claim { claim }) => Ok(*claim),
            _ => Err(Error::Protocol("claim view missing from response")),
        }
    }

    /// Inspect one finite task scope and latest checkpoint.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn show_task(&self, id: impl Into<String>) -> Result<TaskView> {
        let snapshot = self
            .metadata_request(Operation::Task {
                command: TaskOperation::Show { id: id.into() },
            })
            .await?;
        match snapshot.task.map(|boxed| *boxed) {
            Some(TaskPage::Task { task, .. }) => Ok(*task),
            _ => Err(Error::Protocol("task view missing from response")),
        }
    }

    /// Read exact reconciled task-owned evidence without admitting any job.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn task_evidence(&self, id: impl Into<String>) -> Result<Option<TaskEvidenceView>> {
        let snapshot = self
            .metadata_request(Operation::Task {
                command: TaskOperation::Evidence { id: id.into() },
            })
            .await?;
        match snapshot.task.map(|boxed| *boxed) {
            Some(TaskPage::Evidence { evidence }) => Ok(evidence.map(|boxed| *boxed)),
            _ => Err(Error::Protocol("task evidence missing from response")),
        }
    }

    /// Inspect one bounded local task plan and its append-only step log (S-08).
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn task_plan_status(&self, id: impl Into<String>) -> Result<TaskPlanView> {
        let snapshot = self
            .metadata_request(Operation::Task {
                command: TaskOperation::PlanStatus { id: id.into() },
            })
            .await?;
        match snapshot.task.map(|boxed| *boxed) {
            Some(TaskPage::Plan { plan }) => Ok(*plan),
            _ => Err(Error::Protocol("task plan view missing from response")),
        }
    }

    /// List redacted local planner profiles without exposing filesystem paths (S-08).
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn list_planner_profiles(&self) -> Result<Vec<PlannerProfileView>> {
        let snapshot = self
            .metadata_request(Operation::Task {
                command: TaskOperation::ListPlannerProfiles {},
            })
            .await?;
        match snapshot.task.map(|boxed| *boxed) {
            Some(TaskPage::PlannerProfiles { profiles }) => Ok(profiles),
            _ => Err(Error::Protocol("planner profiles missing from response")),
        }
    }

    /// Update an explicit budget scope limit.
    ///
    /// # Errors
    /// Returns money-validation or IPC errors.
    pub async fn set_budget(
        &self,
        scope: impl Into<String>,
        limit_usd: impl Into<String>,
    ) -> Result<Snapshot> {
        self.control_request(Operation::SetBudget {
            scope: scope.into(),
            limit_usd: limit_usd.into(),
        })
        .await
    }

    /// Request graceful service stop.
    ///
    /// # Errors
    /// Returns IPC or service errors.
    pub async fn stop_service(&self) -> Result<Snapshot> {
        self.control_request(Operation::Stop {}).await
    }

    /// Attach an isolated playback session owned by this client to a recording.
    ///
    /// # Errors
    /// Returns validation, capacity, conflict, or IPC errors.
    pub async fn playback_attach(
        &self,
        session_id: impl Into<String>,
        recording_id: impl Into<String>,
    ) -> Result<PlaybackView> {
        self.playback_single(PlaybackOperation::Attach {
            id: session_id.into(),
            recording_id: recording_id.into(),
            client_id: Some(self.client_id.as_str().to_owned()),
        })
        .await
    }

    /// Pause a playback session owned by this client without signalling capture.
    ///
    /// # Errors
    /// Returns ownership-refusal (`RequestState`), not-found, or IPC errors.
    pub async fn playback_pause(&self, session_id: impl Into<String>) -> Result<PlaybackView> {
        self.playback_single(PlaybackOperation::Pause {
            id: session_id.into(),
            client_id: Some(self.client_id.as_str().to_owned()),
        })
        .await
    }

    /// Seek a playback session owned by this client inside sealed retained intervals.
    ///
    /// # Errors
    /// Returns ownership-refusal, gap/open-tail refusal, or IPC errors.
    pub async fn playback_seek(
        &self,
        session_id: impl Into<String>,
        seek_us: u64,
    ) -> Result<PlaybackView> {
        self.playback_single(PlaybackOperation::Seek {
            id: session_id.into(),
            seek_us,
            client_id: Some(self.client_id.as_str().to_owned()),
        })
        .await
    }

    /// Park a playback session owned by this client on the live sealed edge.
    ///
    /// # Errors
    /// Returns ownership-refusal, state, or IPC errors.
    pub async fn playback_live(&self, session_id: impl Into<String>) -> Result<PlaybackView> {
        self.playback_single(PlaybackOperation::Live {
            id: session_id.into(),
            client_id: Some(self.client_id.as_str().to_owned()),
        })
        .await
    }

    /// Inspect any active playback session by identifier.
    ///
    /// # Errors
    /// Returns not-found or IPC errors.
    pub async fn playback_show(&self, session_id: impl Into<String>) -> Result<PlaybackView> {
        let snapshot = self
            .metadata_request(Operation::Playback {
                command: PlaybackOperation::Show {
                    id: session_id.into(),
                },
            })
            .await?;
        snapshot
            .playback
            .ok_or(Error::Protocol("playback view missing from response"))
    }

    /// Detach one playback session owned by this client.
    ///
    /// # Errors
    /// Returns ownership-refusal, not-found, or IPC errors.
    pub async fn playback_detach(&self, session_id: impl Into<String>) -> Result<PlaybackView> {
        self.playback_single(PlaybackOperation::Detach {
            id: session_id.into(),
            client_id: Some(self.client_id.as_str().to_owned()),
        })
        .await
    }

    /// List active playback sessions owned by this client.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn playback_list_mine(&self) -> Result<Vec<PlaybackView>> {
        let snapshot = self
            .metadata_request(Operation::Playback {
                command: PlaybackOperation::List {
                    client_id: Some(self.client_id.as_str().to_owned()),
                },
            })
            .await?;
        snapshot.playback_sessions.ok_or(Error::Protocol(
            "playback session list missing from response",
        ))
    }

    /// List all active playback sessions across all connected clients.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn playback_list_all(&self) -> Result<Vec<PlaybackView>> {
        let snapshot = self
            .metadata_request(Operation::Playback {
                command: PlaybackOperation::List { client_id: None },
            })
            .await?;
        snapshot.playback_sessions.ok_or(Error::Protocol(
            "playback session list missing from response",
        ))
    }

    /// Cleanly detach every playback session owned by this client without affecting
    /// other connected clients or running service captures.
    ///
    /// # Errors
    /// Returns IPC or service errors.
    pub async fn disconnect(&self) -> Result<()> {
        let _ = self
            .control_request(Operation::Playback {
                command: PlaybackOperation::DetachClient {
                    client_id: self.client_id.as_str().to_owned(),
                },
            })
            .await?;
        Ok(())
    }

    /// Poll bounded live service change events since `since_cursor`.
    ///
    /// # Errors
    /// Returns IPC, protocol, or service errors.
    pub async fn poll_events(
        &self,
        since_cursor: u64,
        max_events: u16,
        wait_ms: u16,
    ) -> Result<EventBatch> {
        self.poll_events_with_epoch(since_cursor, None, max_events, wait_ms)
            .await
    }

    /// Poll bounded live service change events since `since_cursor`, verifying `expected_epoch`.
    ///
    /// # Errors
    /// Returns IPC, protocol, or service errors.
    pub async fn poll_events_with_epoch(
        &self,
        since_cursor: u64,
        expected_epoch: Option<u64>,
        max_events: u16,
        wait_ms: u16,
    ) -> Result<EventBatch> {
        let snapshot = control::request(
            &self.data_dir,
            Operation::Events {
                since_cursor,
                expected_epoch,
                max_events: Some(max_events),
                wait_ms: Some(wait_ms),
            },
        )
        .await?;
        snapshot
            .events
            .ok_or(Error::Protocol("event batch missing from response"))
    }

    /// Create a stateful bounded event stream starting after `initial_cursor`.
    #[must_use]
    pub fn event_stream(&self, initial_cursor: u64) -> EventStream {
        EventStream::new(self.clone(), initial_cursor)
    }

    /// Create a stateful bounded event stream starting at `(initial_cursor, initial_epoch)`.
    #[must_use]
    pub fn event_stream_with_epoch(
        &self,
        initial_cursor: u64,
        initial_epoch: Option<u64>,
    ) -> EventStream {
        EventStream::new(self.clone(), initial_cursor).with_epoch(initial_epoch)
    }

    /// Read durable identity-only publication changes across restarts (`#88`).
    ///
    /// # Errors
    /// Returns cursor expiry/epoch errors (`Error::CursorExpired`, `Error::CursorOtherEpoch`),
    /// remote errors, or IPC/storage failures.
    pub async fn read_changes(
        &self,
        since: Option<&str>,
        limit: u32,
        allow_truncated: bool,
    ) -> Result<sigy_service::storage::publication_log::ChangesPage> {
        let snapshot = self
            .control_request(Operation::Changes {
                since: since.map(str::to_owned),
                limit,
                allow_truncated,
            })
            .await?;
        snapshot
            .changes
            .ok_or(Error::Protocol("changes page missing from response"))
    }

    /// Fetch the read-only catalog storage placement inventory and registered store health.
    ///
    /// # Errors
    /// Returns IPC or protocol errors if `placement` is missing.
    pub async fn placement_inventory(
        &self,
    ) -> Result<sigy_service::storage::media_store::PlacementInventory> {
        let snapshot = self
            .metadata_request(Operation::Storage {
                command: sigy_service::control::StorageOperation::Placement {},
            })
            .await?;
        snapshot
            .placement
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("placement inventory missing from response"))
    }

    /// Fetch the read-only versioned lexical projection status and publication watermark lag.
    ///
    /// # Errors
    /// Returns IPC or protocol errors if `projection` is missing.
    pub async fn projection_status(
        &self,
    ) -> Result<sigy_service::storage::lexical_projection::LexicalProjectionStatus> {
        let snapshot = self
            .metadata_request(Operation::Storage {
                command: sigy_service::control::StorageOperation::ProjectionStatus {},
            })
            .await?;
        snapshot
            .projection
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("projection status missing from response"))
    }

    /// Inspect read-only topic projection edges and chronological timeline for a monitor (KM-02).
    ///
    /// # Errors
    /// Returns IPC or protocol errors if `topic_projection` is missing.
    pub async fn topic_projection(
        &self,
        monitor_id: &str,
        max_items: Option<u32>,
        cutoff_seq: Option<u64>,
    ) -> Result<sigy_service::knowledge::TopicProjectionView> {
        let snapshot = self
            .metadata_request(Operation::Knowledge {
                command: sigy_service::control::KnowledgeOperation::TopicProjection {
                    monitor_id: monitor_id.to_owned(),
                    max_items,
                    cutoff_seq,
                },
            })
            .await?;
        snapshot
            .topic_projection
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("topic projection missing from response"))
    }

    /// Inspect the latest (or specific versioned) frozen working-context envelope for a task (KM-03).
    ///
    /// # Errors
    /// Returns IPC, protocol, or not-found errors if missing.
    pub async fn task_context(
        &self,
        task_id: &str,
        version: Option<u32>,
    ) -> Result<sigy_service::knowledge::FrozenContextEnvelope> {
        let snapshot = self
            .metadata_request(Operation::Knowledge {
                command: sigy_service::control::KnowledgeOperation::ShowContext {
                    task_id: task_id.to_owned(),
                    version,
                },
            })
            .await?;
        snapshot
            .context_envelope
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("context envelope missing from response"))
    }

    /// Inspect worker registrations, lease occupancy, and bounded memo status (Wave 17).
    ///
    /// # Errors
    /// Returns IPC, remote mTLS, or protocol errors if `worker` is missing.
    pub async fn worker_status(&self) -> Result<WorkerSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Worker {
                command: WorkerOperation::Status {},
            })
            .await?;
        snapshot
            .worker
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("worker snapshot missing from response"))
    }

    /// List registered local and remote execution workers (Wave 17).
    ///
    /// # Errors
    /// Returns IPC, remote mTLS, or protocol errors if `worker` is missing.
    pub async fn worker_list(&self) -> Result<Vec<WorkerRegistration>> {
        let snapshot = self
            .metadata_request(Operation::Worker {
                command: WorkerOperation::List {},
            })
            .await?;
        snapshot
            .worker
            .map(|boxed| boxed.workers)
            .ok_or(Error::Protocol("worker snapshot missing from response"))
    }

    /// Register or deterministically replay one execution worker identity (Wave 17).
    ///
    /// # Errors
    /// Returns validation, idempotency conflict, IPC, or mTLS errors.
    pub async fn worker_register(
        &self,
        id: impl Into<String>,
        executor_class: ExecutorClass,
        device_label: impl Into<String>,
        declared_profiles: Vec<String>,
        max_concurrent_leases: u32,
    ) -> Result<WorkerSnapshot> {
        let snapshot = self
            .control_request(Operation::Worker {
                command: WorkerOperation::Register {
                    id: id.into(),
                    executor_class,
                    device_label: device_label.into(),
                    declared_profiles,
                    max_concurrent_leases,
                },
            })
            .await?;
        snapshot
            .worker
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("worker snapshot missing from response"))
    }

    /// Read bounded exact translation memoization statistics (Wave 17).
    ///
    /// # Errors
    /// Returns IPC, remote mTLS, or protocol errors if `worker` is missing.
    pub async fn worker_memo_stats(&self) -> Result<MemoStats> {
        let snapshot = self
            .metadata_request(Operation::Worker {
                command: WorkerOperation::MemoStats {},
            })
            .await?;
        snapshot
            .worker
            .map(|boxed| boxed.memo)
            .ok_or(Error::Protocol("worker snapshot missing from response"))
    }

    /// Load a unified UI-independent workspace summary over the bounded metadata lane.
    ///
    /// # Errors
    /// Returns IPC or protocol errors if the service is unreachable.
    pub async fn load_workspace_summary(&self) -> Result<WorkspaceSummary> {
        let (status, dvr, sessions, doctor) = tokio::try_join!(
            self.status(),
            self.dvr_status(),
            self.playback_list_mine(),
            self.doctor(),
        )?;
        Ok(WorkspaceSummary::from_parts(
            self.client_id.as_str().to_owned(),
            status,
            dvr,
            sessions,
            doctor,
        ))
    }

    /// List registered bounded news outlet sources without issuing network requests.
    ///
    /// # Errors
    /// Returns IPC, remote mTLS, or protocol errors if `news` is missing.
    pub async fn news_list_sources(&self) -> Result<NewsSnapshot> {
        let snapshot = self
            .metadata_request(Operation::News {
                command: NewsOperation::ListSources {},
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Inspect one registered bounded news source and extraction health counters.
    ///
    /// # Errors
    /// Returns IPC, not-found, or protocol errors if `news` is missing.
    pub async fn news_show_source(&self, id: &str) -> Result<NewsSnapshot> {
        let snapshot = self
            .metadata_request(Operation::News {
                command: NewsOperation::ShowSource { id: id.to_owned() },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Register or deterministically replay one immutable news outlet source.
    ///
    /// # Errors
    /// Returns validation, idempotency conflict, IPC, or mTLS errors.
    pub async fn news_add_source(&self, spec: NewsSourceSpec) -> Result<NewsSnapshot> {
        let snapshot = self
            .control_request(Operation::News {
                command: NewsOperation::AddSource {
                    spec: Box::new(spec),
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Trigger a polite news source refresh obeying `robots.txt` and conditional GET validators.
    ///
    /// # Errors
    /// Returns politeness cooldown, IPC, or protocol errors if `news` is missing.
    pub async fn news_refresh(&self, id: &str, force: bool) -> Result<NewsSnapshot> {
        let snapshot = self
            .control_request(Operation::News {
                command: NewsOperation::Refresh {
                    id: id.to_owned(),
                    force,
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// List latest revisions of stored news items, optionally scoped to one outlet.
    ///
    /// # Errors
    /// Returns IPC, not-found, or protocol errors if `news` is missing.
    pub async fn news_list_items(
        &self,
        source_id: Option<&str>,
        limit: u32,
    ) -> Result<NewsSnapshot> {
        let snapshot = self
            .metadata_request(Operation::News {
                command: NewsOperation::ListItems {
                    source_id: source_id.map(str::to_owned),
                    limit,
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Inspect one stored news item at latest or explicit immutable revision.
    ///
    /// # Errors
    /// Returns IPC, not-found, or protocol errors if `news` is missing.
    pub async fn news_show_item(
        &self,
        source_id: &str,
        item_id: &str,
        revision: Option<i64>,
    ) -> Result<NewsSnapshot> {
        let snapshot = self
            .metadata_request(Operation::News {
                command: NewsOperation::ShowItem {
                    source_id: source_id.to_owned(),
                    item_id: item_id.to_owned(),
                    revision,
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Match a literal monitor term against stored news items without creating findings.
    ///
    /// # Errors
    /// Returns validation, IPC, or protocol errors if `news` is missing.
    pub async fn news_match_passages(&self, term: &str, limit: u32) -> Result<NewsSnapshot> {
        let snapshot = self
            .metadata_request(Operation::News {
                command: NewsOperation::MatchPassages {
                    term: term.to_owned(),
                    limit,
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Translate one stored news item revision asynchronously using a local translation profile.
    ///
    /// # Errors
    /// Returns validation, target-declaration refusal, IPC, or protocol errors.
    pub async fn news_translate_item(
        &self,
        source_id: &str,
        item_id: &str,
        revision: Option<i64>,
        profile: &str,
        target: &str,
    ) -> Result<NewsSnapshot> {
        let snapshot = self
            .control_request(Operation::News {
                command: NewsOperation::TranslateItem {
                    source_id: source_id.to_owned(),
                    item_id: item_id.to_owned(),
                    revision,
                    profile: profile.to_owned(),
                    target: target.to_owned(),
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// List append-only translations stored for one news item revision.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors if `news` is missing.
    pub async fn news_list_translations(
        &self,
        source_id: &str,
        item_id: &str,
        revision: Option<i64>,
    ) -> Result<NewsSnapshot> {
        let snapshot = self
            .metadata_request(Operation::News {
                command: NewsOperation::ListTranslations {
                    source_id: source_id.to_owned(),
                    item_id: item_id.to_owned(),
                    revision,
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Publish an immutable cross-source monitor finding bound to a news item revision.
    ///
    /// # Errors
    /// Returns literal-match refusal, conflict, IPC, or protocol errors.
    pub async fn news_publish_finding(
        &self,
        spec: sigy_service::news::NewsFindingSpec,
    ) -> Result<NewsSnapshot> {
        let snapshot = self
            .control_request(Operation::News {
                command: NewsOperation::PublishFinding {
                    spec: Box::new(spec),
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Show one stored cross-source monitor news finding with live staleness flags.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn news_show_finding(
        &self,
        monitor_id: &str,
        finding_id: &str,
    ) -> Result<NewsSnapshot> {
        let snapshot = self
            .metadata_request(Operation::News {
                command: NewsOperation::ShowFinding {
                    monitor_id: monitor_id.to_owned(),
                    finding_id: finding_id.to_owned(),
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// List stored cross-source monitor news findings.
    ///
    /// # Errors
    /// Returns validation, IPC, or protocol errors.
    pub async fn news_list_findings(
        &self,
        monitor_id: Option<&str>,
        limit: u32,
    ) -> Result<NewsSnapshot> {
        let snapshot = self
            .metadata_request(Operation::News {
                command: NewsOperation::ListFindings {
                    monitor_id: monitor_id.map(str::to_owned),
                    limit,
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Infer offline multi-script `text_inferred` place tags for an existing news item revision.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn news_geotag_item(
        &self,
        source_id: &str,
        item_id: &str,
        revision: Option<i64>,
    ) -> Result<NewsSnapshot> {
        let snapshot = self
            .control_request(Operation::News {
                command: NewsOperation::GeotagItem {
                    source_id: source_id.to_owned(),
                    item_id: item_id.to_owned(),
                    revision,
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// List stored `text_inferred` place tags for a news item revision read-only.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn news_list_geo_inferences(
        &self,
        source_id: &str,
        item_id: &str,
        revision: Option<i64>,
    ) -> Result<NewsSnapshot> {
        let snapshot = self
            .metadata_request(Operation::News {
                command: NewsOperation::ListGeoInferences {
                    source_id: source_id.to_owned(),
                    item_id: item_id.to_owned(),
                    revision,
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Propose unresolved cross-source corroboration across news and radio/podcast passages.
    ///
    /// # Errors
    /// Returns validation, IPC, or protocol errors.
    pub async fn news_corroborate(
        &self,
        term: &str,
        place_filter: Option<&str>,
        country_filter: Option<&str>,
        window_hours: u32,
    ) -> Result<NewsSnapshot> {
        let snapshot = self
            .metadata_request(Operation::News {
                command: NewsOperation::Corroborate {
                    term: term.to_owned(),
                    place_filter: place_filter.map(str::to_owned),
                    country_filter: country_filter.map(str::to_owned),
                    window_hours,
                },
            })
            .await?;
        snapshot
            .news
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("news snapshot missing from response"))
    }

    /// Record or deterministically replay one immutable receive-only music observation.
    ///
    /// # Errors
    /// Returns validation, conflict, IPC, or protocol errors.
    pub async fn music_record_observation(
        &self,
        input: sigy_service::music::MusicObservationInput,
    ) -> Result<sigy_service::music::MusicSnapshot> {
        let snapshot = self
            .control_request(Operation::Music {
                command: sigy_service::control::MusicOperation::RecordObservation {
                    input: Box::new(input),
                },
            })
            .await?;
        snapshot
            .music
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("music snapshot missing from response"))
    }

    /// List recorded music observations ordered newest-first.
    ///
    /// # Errors
    /// Returns validation, IPC, or protocol errors.
    pub async fn music_list_observations(
        &self,
        recording_id: Option<&str>,
        limit: u32,
    ) -> Result<sigy_service::music::MusicSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Music {
                command: sigy_service::control::MusicOperation::ListObservations {
                    recording_id: recording_id.map(str::to_owned),
                    limit,
                },
            })
            .await?;
        snapshot
            .music
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("music snapshot missing from response"))
    }

    /// Compute a weekly deduplicated airplay ranking preserving unknown airtime denominators.
    ///
    /// # Errors
    /// Returns validation, IPC, or protocol errors.
    pub async fn music_weekly_report(
        &self,
        spec: sigy_service::music::MusicAirplayWindowSpec,
    ) -> Result<sigy_service::music::MusicSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Music {
                command: sigy_service::control::MusicOperation::WeeklyReport { spec },
            })
            .await?;
        snapshot
            .music
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("music snapshot missing from response"))
    }

    /// Register or deterministically replay one strictly receive-only signal artifact.
    ///
    /// # Errors
    /// Returns validation, conflict, IPC, or protocol errors.
    pub async fn signal_register_artifact(
        &self,
        spec: sigy_service::signals::SignalArtifactSpec,
    ) -> Result<sigy_service::signals::SignalSnapshot> {
        let snapshot = self
            .control_request(Operation::Signal {
                command: sigy_service::control::SignalOperation::RegisterArtifact {
                    spec: Box::new(spec),
                },
            })
            .await?;
        snapshot
            .signal
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("signal snapshot missing from response"))
    }

    /// List registered receive-only signal artifacts.
    ///
    /// # Errors
    /// Returns validation, IPC, or protocol errors.
    pub async fn signal_list_artifacts(
        &self,
        limit: u32,
    ) -> Result<sigy_service::signals::SignalSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Signal {
                command: sigy_service::control::SignalOperation::ListArtifacts { limit },
            })
            .await?;
        snapshot
            .signal
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("signal snapshot missing from response"))
    }

    /// Inspect one registered receive-only signal artifact by ID.
    ///
    /// # Errors
    /// Returns not-found, IPC, or protocol errors.
    pub async fn signal_show_artifact(
        &self,
        id: &str,
    ) -> Result<sigy_service::signals::SignalSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Signal {
                command: sigy_service::control::SignalOperation::ShowArtifact { id: id.to_owned() },
            })
            .await?;
        snapshot
            .signal
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("signal snapshot missing from response"))
    }

    /// List supported receive-only radio/ISM band plans with explicit regulatory notices.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn signal_list_bands(&self) -> Result<sigy_service::signals::SignalSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Signal {
                command: sigy_service::control::SignalOperation::ListBands {},
            })
            .await?;
        snapshot
            .signal
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("signal snapshot missing from response"))
    }

    /// Inspect a bounded receive-only `LoRa` hex frame (`<= 256` bytes).
    ///
    /// # Errors
    /// Returns validation, IPC, or protocol errors.
    pub async fn signal_inspect_lora_frame(
        &self,
        frame_hex: &str,
    ) -> Result<sigy_service::signals::SignalSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Signal {
                command: sigy_service::control::SignalOperation::InspectLoraFrame {
                    frame_hex: frame_hex.to_owned(),
                },
            })
            .await?;
        snapshot
            .signal
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("signal snapshot missing from response"))
    }

    /// Render a deterministic ASCII waterfall view with explicit units.
    ///
    /// # Errors
    /// Returns validation, IPC, or protocol errors.
    pub async fn signal_render_waterfall(
        &self,
        min_hz: u64,
        max_hz: u64,
        calibration: sigy_service::signals::CalibrationState,
        matrix: Vec<Vec<i32>>,
    ) -> Result<sigy_service::signals::SignalSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Signal {
                command: sigy_service::control::SignalOperation::RenderWaterfall {
                    min_hz,
                    max_hz,
                    calibration,
                    matrix,
                },
            })
            .await?;
        snapshot
            .signal
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("signal snapshot missing from response"))
    }

    /// Run a BLC1-style ON/OFF RFI cadence check.
    ///
    /// # Errors
    /// Returns validation, IPC, or protocol errors.
    pub async fn signal_rfi_check(
        &self,
        on_source: sigy_service::signals::SignalCadenceSample,
        off_source: sigy_service::signals::SignalCadenceSample,
    ) -> Result<sigy_service::signals::SignalSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Signal {
                command: sigy_service::control::SignalOperation::RfiCheck {
                    on_source,
                    off_source,
                },
            })
            .await?;
        snapshot
            .signal
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("signal snapshot missing from response"))
    }

    /// Inspect the opt-in anomaly lens switch and recorded signals.
    ///
    /// # Errors
    /// Returns IPC, remote mTLS, or protocol errors if `anomaly` is missing.
    pub async fn anomaly_status(&self) -> Result<AnomalySnapshot> {
        let snapshot = self
            .metadata_request(Operation::Anomaly {
                command: AnomalyOperation::Status {},
            })
            .await?;
        snapshot
            .anomaly
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("anomaly snapshot missing from response"))
    }

    /// Explicitly enable or disable the isolated opt-in anomaly lens.
    ///
    /// # Errors
    /// Returns IPC or protocol errors if `anomaly` is missing.
    pub async fn anomaly_set_enabled(&self, enabled: bool) -> Result<AnomalySnapshot> {
        let command = if enabled {
            AnomalyOperation::Enable {}
        } else {
            AnomalyOperation::Disable {}
        };
        let snapshot = self.control_request(Operation::Anomaly { command }).await?;
        snapshot
            .anomaly
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("anomaly snapshot missing from response"))
    }

    /// Evaluate keyword + trailing 28-day baseline outliers when the opt-in lens is ON.
    ///
    /// # Errors
    /// Fails closed if the lens is OFF or keywords exceed bounds.
    pub async fn anomaly_evaluate(&self, keywords: Vec<String>) -> Result<AnomalySnapshot> {
        let snapshot = self
            .control_request(Operation::Anomaly {
                command: AnomalyOperation::Evaluate { keywords },
            })
            .await?;
        snapshot
            .anomaly
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("anomaly snapshot missing from response"))
    }

    /// Evaluate place-scoped 28-day baseline outliers with explicit `min_count` guard (lens ON).
    ///
    /// # Errors
    /// Refuses evaluation when disabled, `min_count < 2`, or on invalid inputs.
    pub async fn anomaly_evaluate_place(
        &self,
        place: &str,
        keywords: Vec<String>,
        min_count: u64,
    ) -> Result<AnomalySnapshot> {
        let snapshot = self
            .control_request(Operation::Anomaly {
                command: AnomalyOperation::EvaluatePlace {
                    place: place.to_owned(),
                    keywords,
                    min_count,
                },
            })
            .await?;
        snapshot
            .anomaly
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("anomaly snapshot missing from response"))
    }

    /// Run any Stage 11 offline workbench operation through typed IPC v70.
    ///
    /// # Errors
    /// Returns validation, isolation, IPC, or protocol errors.
    pub async fn workbench_request(
        &self,
        command: sigy_service::control::WorkbenchOperation,
    ) -> Result<sigy_service::workbench::WorkbenchSnapshot> {
        let snapshot = self
            .control_request(Operation::Workbench { command })
            .await?;
        snapshot
            .workbench
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("workbench snapshot missing from response"))
    }

    /// List built-in offline Stage 11 learning lessons without side effects.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn workbench_lessons(&self) -> Result<sigy_service::workbench::WorkbenchSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Workbench {
                command: sigy_service::control::WorkbenchOperation::ListLessons {},
            })
            .await?;
        snapshot
            .workbench
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("workbench snapshot missing from response"))
    }

    /// Run any Stage 12 modern/PQC demonstration crypto operation (zero secret material returned).
    ///
    /// # Errors
    /// Returns cryptographic, nonce-reuse, validation, IPC, or protocol errors.
    pub async fn crypto_request(
        &self,
        command: sigy_service::control::CryptoOperation,
    ) -> Result<sigy_service::crypto::CryptoSnapshot> {
        let snapshot = self.control_request(Operation::Crypto { command }).await?;
        snapshot
            .crypto
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("crypto snapshot missing from response"))
    }

    /// List finalized AEAD/PQC profiles alongside fail-closed research trackers.
    ///
    /// # Errors
    /// Returns IPC or protocol errors.
    pub async fn crypto_profiles(&self) -> Result<sigy_service::crypto::CryptoSnapshot> {
        let snapshot = self
            .metadata_request(Operation::Crypto {
                command: sigy_service::control::CryptoOperation::ListProfiles {},
            })
            .await?;
        snapshot
            .crypto
            .map(|boxed| *boxed)
            .ok_or(Error::Protocol("crypto snapshot missing from response"))
    }

    async fn playback_single(&self, command: PlaybackOperation) -> Result<PlaybackView> {
        let snapshot = self
            .control_request(Operation::Playback { command })
            .await?;
        snapshot
            .playback
            .ok_or(Error::Protocol("playback view missing from response"))
    }
}
