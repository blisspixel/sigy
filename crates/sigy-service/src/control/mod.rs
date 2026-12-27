//! Versioned, bounded local control. The catalog actor owns all durable mutations.

mod actor;
mod analysis;
mod claim;
mod diagnostics;
mod discovery;
pub(crate) mod doctor;
mod dvr;
mod endpoint;
mod events;
mod frame;
mod listen;
mod monitor;
mod playback;
mod playlist;
mod podcast;
mod provider;
pub mod remote;
mod retained;
mod schedule;
mod server;
mod source_maintenance;
mod task;
mod workbench_crypto;

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    domain::money::Usd,
    sources::{HttpSource, NetworkScope, RedirectPolicy},
    storage::{
        Store,
        lexical_projection::LexicalProjectionStatus,
        media_store::{MediaStoreKind, MediaStoreState, PlacementInventory},
        sources::SourceRevision,
    },
};

pub use crate::providers::{PriceSpec, RateSpec, RouteSpec};
pub use crate::storage::analysis_jobs::AnalysisJob;
pub use analysis::{
    AnalysisDecisionView, AnalysisDisposition, AnalysisGapView, AnalysisIntervalView,
    AnalysisOperation, AnalysisPage, AnalysisView, LanguageOperation, ProfileOperation,
    RecognitionView, TranscriptCueView, TranscriptView, TranslationProfileOperation,
};
pub use claim::{ClaimOperation, ClaimPage};
pub use diagnostics::{DiagnosticsOperation, DiagnosticsPage};
pub use discovery::{
    DirectoryCatalog, DirectoryOperation, DirectoryPolicyPage, LinkedRecording, LinkedSource,
    LinkedStationContext, OrderedStationPage, PolicyDisposition, StationPage,
};
pub use doctor::{DoctorCheck, DoctorReport, DoctorState};
pub use dvr::{DvrOperation, RecordingOperation, RecordingPage, apply_library};
pub use events::{
    EVENT_RING_CAPACITY, EventBatch, MAX_EVENT_BATCH, MAX_EVENT_WAIT_MS, ServiceEvent,
    ServiceEventKind,
};
pub use listen::{ListenOperation, ListenView};
pub use monitor::{MonitorOperation, MonitorPage};
pub use playback::{PlaybackOperation, PlaybackView, validate_client_id};
pub use playlist::{PlaylistOperation, PlaylistView};
pub use podcast::{
    PodcastEpisodeView, PodcastFeedView, PodcastIdentityKind, PodcastOperation, PodcastPage,
    PodcastView, PublisherTextView,
};
pub use provider::{
    LanguagePairView, PriceSnapshotView, ProviderOperation, ProviderPage, ProviderRouteView,
    RateView,
};
pub use retained::{
    RetainedCitation, RetainedExcerpt, RetainedOperation, RetainedPage, RetainedReadSpec,
    RetainedReadView,
};
pub use schedule::{ScheduleOccurrenceView, ScheduleOperation, SchedulePage, ScheduleRuleView};
pub use server::{request, run, run_with_remote};
pub use source_maintenance::{SourceMaintenanceOperation, SourceMaintenancePage};
pub use task::{TaskOperation, TaskPage};

pub const PROTOCOL_VERSION: u32 = 74;
pub const MAX_CLIENTS: usize = 32;
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;
pub const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub operation: Operation,
}

impl Request {
    #[must_use]
    pub const fn new(operation: Operation) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            operation,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Radio {
        command: DirectoryOperation,
    },
    Dvr {
        command: DvrOperation,
    },
    Record {
        command: RecordingOperation,
    },
    Status {},
    SetBudget {
        scope: String,
        limit_usd: String,
    },
    Stop {},
    RegisterSource {
        revision_id: String,
        name: String,
        url: String,
        network: NetworkScope,
        #[serde(default)]
        redirects: RedirectPolicy,
    },
    ListSources {
        after: Option<String>,
        limit: u32,
    },
    ShowSource {
        revision_id: String,
    },
    Playlist {
        command: PlaylistOperation,
    },
    Listen {
        command: ListenOperation,
    },
    Retained {
        command: RetainedOperation,
    },
    Playback {
        command: PlaybackOperation,
    },
    Podcast {
        command: PodcastOperation,
    },
    /// One station rule. An analysis profile is rejected.
    Schedule {
        command: ScheduleOperation,
    },
    /// Pin one published recording. The worker input has no source URL.
    Analysis {
        command: AnalysisOperation,
    },
    /// Read-only preflight. It does not refresh, delete, or contact a network.
    Doctor {},
    /// Store or read provider routes and price snapshots. Nothing is sent.
    Provider {
        command: ProviderOperation,
    },
    /// Topic monitor versions and proposals. Nothing is captured or sent.
    Monitor {
        command: MonitorOperation,
    },
    /// Store an inspected finite scope or service-observed progress. Grants no authority.
    Task {
        command: TaskOperation,
    },
    /// A manual claim over a stored finding. Nothing is fetched and no score is assigned.
    Claim {
        command: ClaimOperation,
    },
    /// Bounded local source validation and immutable candidate endpoint repair (EX-04).
    SourceMaintenance {
        command: SourceMaintenanceOperation,
    },
    /// Finite private local diagnostics ring status, tail, and clear (Operation 47).
    Diagnostics {
        command: DiagnosticsOperation,
    },
    /// Read bounded live service change events since a monotonic cursor (IPC v64).
    Events {
        since_cursor: u64,
        #[serde(default)]
        expected_epoch: Option<u64>,
        #[serde(default)]
        max_events: Option<u16>,
        #[serde(default)]
        wait_ms: Option<u16>,
    },
    /// Read bounded durable identity-only publication changes across restarts (schema v60, #88).
    Changes {
        #[serde(default)]
        since: Option<String>,
        limit: u32,
        #[serde(default)]
        allow_truncated: bool,
    },
    /// Read or configure owned media stores and rebuildable lexical projections (schema v61, Wave 16B).
    Storage {
        command: StorageOperation,
    },
    /// Inspect temporal topic projections, sync projection edges, or freeze task context envelopes (schema v62, Wave 16C).
    Knowledge {
        command: KnowledgeOperation,
    },
    /// Inspect or manage registered workers, lease reaping, and bounded translation memoization (schema v63, Wave 17).
    Worker {
        command: WorkerOperation,
    },
    /// Register, poll, and inspect bounded news outlet sources and revisions (schema v64, Wave 18A).
    News {
        command: NewsOperation,
    },
    /// Configure and query the isolated opt-in anomaly lens (OFF by default, schema v64, Wave 18A).
    Anomaly {
        command: AnomalyOperation,
    },
    /// Stage 8 receive-only music intelligence observations and weekly airplay reports (schema v65, Wave 18B).
    Music {
        command: MusicOperation,
    },
    /// Stage 10 strictly receive-only typed signal artifacts and workbench tools (schema v65, Wave 18B).
    Signal {
        command: SignalOperation,
    },
    /// Stage 11 offline Morse, historical Enigma, challenges, guidance, and learning lessons (schema v66, Wave 18C).
    Workbench {
        command: WorkbenchOperation,
    },
    /// Stage 12 modern AEAD and post-quantum cryptography demonstrations (schema v66, Wave 18C).
    Crypto {
        command: CryptoOperation,
    },
}

/// Temporal topic projection and frozen task-context operations (IPC v66, Wave 16C).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum KnowledgeOperation {
    TopicProjection {
        monitor_id: String,
        #[serde(default)]
        max_items: Option<u32>,
        #[serde(default)]
        cutoff_seq: Option<u64>,
    },
    SyncProjection {
        #[serde(default)]
        monitor_id: Option<String>,
    },
    FreezeContext {
        task_id: String,
        request_id: String,
        #[serde(default)]
        limits: crate::knowledge::ContextEnvelopeLimits,
        #[serde(default)]
        cutoff_seq: Option<u64>,
        #[serde(default)]
        snapshot_label: Option<String>,
    },
    ShowContext {
        task_id: String,
        #[serde(default)]
        version: Option<u32>,
    },
}

/// Owned media store placement and versioned lexical projection operations (IPC v65, Wave 16B).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum StorageOperation {
    Placement {},
    RegisterStore {
        id: String,
        kind: MediaStoreKind,
        root_path: String,
        #[serde(default)]
        max_inflight_io: Option<u32>,
    },
    SetStoreState {
        id: String,
        state: MediaStoreState,
    },
    ProjectionStatus {},
    ProjectionSync {
        max_docs: u32,
    },
}

/// Fenced worker registration, lease reaping, and bounded translation memo operations (IPC v67, Wave 17).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerOperation {
    Status {},
    List {},
    Register {
        id: String,
        executor_class: crate::worker_lease::ExecutorClass,
        device_label: String,
        #[serde(default)]
        declared_profiles: Vec<String>,
        max_concurrent_leases: u32,
    },
    SetState {
        id: String,
        state: crate::worker_lease::WorkerState,
    },
    ReapExpired {},
    MemoStats {},
    MemoClear {},
}

/// Bounded news outlet management and local search operations (IPC v68, Wave 18A).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum NewsOperation {
    ListSources {},
    ShowSource {
        id: String,
    },
    AddSource {
        spec: Box<crate::news::NewsSourceSpec>,
    },
    Refresh {
        id: String,
        #[serde(default)]
        force: bool,
    },
    ListItems {
        #[serde(default)]
        source_id: Option<String>,
        limit: u32,
    },
    ShowItem {
        source_id: String,
        item_id: String,
        #[serde(default)]
        revision: Option<i64>,
    },
    MatchPassages {
        term: String,
        limit: u32,
    },
    TranslateItem {
        source_id: String,
        item_id: String,
        #[serde(default)]
        revision: Option<i64>,
        profile: String,
        target: String,
    },
    ListTranslations {
        source_id: String,
        item_id: String,
        #[serde(default)]
        revision: Option<i64>,
    },
    PublishFinding {
        spec: Box<crate::news::NewsFindingSpec>,
    },
    ShowFinding {
        monitor_id: String,
        finding_id: String,
    },
    ListFindings {
        #[serde(default)]
        monitor_id: Option<String>,
        limit: u32,
    },
    GeotagItem {
        source_id: String,
        item_id: String,
        #[serde(default)]
        revision: Option<i64>,
    },
    ListGeoInferences {
        source_id: String,
        item_id: String,
        #[serde(default)]
        revision: Option<i64>,
    },
    Corroborate {
        term: String,
        #[serde(default)]
        place_filter: Option<String>,
        #[serde(default)]
        country_filter: Option<String>,
        window_hours: u32,
    },
}

/// Stage 8 receive-only music intelligence operations (IPC v69, Wave 18B).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MusicOperation {
    RecordObservation {
        input: Box<crate::music::MusicObservationInput>,
    },
    ListObservations {
        #[serde(default)]
        recording_id: Option<String>,
        limit: u32,
    },
    WeeklyReport {
        spec: crate::music::MusicAirplayWindowSpec,
    },
}

/// Stage 10 strictly receive-only RF/SDR/`LoRa` operations (IPC v69, Wave 18B).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SignalOperation {
    RegisterArtifact {
        spec: Box<crate::signals::SignalArtifactSpec>,
    },
    ListArtifacts {
        limit: u32,
    },
    ShowArtifact {
        id: String,
    },
    ListBands {},
    InspectLoraFrame {
        frame_hex: String,
    },
    RenderWaterfall {
        min_hz: u64,
        max_hz: u64,
        calibration: crate::signals::CalibrationState,
        matrix: Vec<Vec<i32>>,
    },
    RfiCheck {
        on_source: crate::signals::SignalCadenceSample,
        off_source: crate::signals::SignalCadenceSample,
    },
}

/// Stage 11 offline Morse, Enigma, challenges, guidance, and learning operations (IPC v70, Wave 18C).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkbenchOperation {
    MorseEncode {
        text: String,
        wpm: u16,
    },
    MorseDecode {
        events: Vec<crate::workbench::MorseTimingEvent>,
        wpm: u16,
    },
    EnigmaTrace {
        config: crate::workbench::EnigmaConfig,
        plaintext: String,
    },
    CreateChallenge {
        spec: Box<crate::workbench::ChallengeSpec>,
    },
    ListChallenges {
        limit: u32,
    },
    AttemptChallenge {
        challenge_id: String,
        attempt_id: String,
        budget: u32,
    },
    RevealChallenge {
        challenge_id: String,
        attempt_id: String,
    },
    ListLessons {},
    GetGuidance {},
    SetGuidance {
        country_code: String,
        #[serde(default)]
        region: Option<String>,
    },
}

/// Stage 12 modern AEAD and post-quantum demonstration operations (IPC v70, Wave 18C).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CryptoOperation {
    ListProfiles {},
    DemoKeygen {
        key_id: String,
        algorithm: String,
    },
    ListKeys {
        limit: u32,
    },
    AeadSeal {
        envelope_id: String,
        key_id: String,
        #[serde(default)]
        nonce_hex: Option<String>,
        aad_hex: String,
        plaintext_hex: String,
    },
    KemSeal {
        envelope_id: String,
        key_id: String,
        aad_hex: String,
        plaintext_hex: String,
    },
    OpenEnvelope {
        envelope_id: String,
        #[serde(default)]
        aad_hex: Option<String>,
    },
    SignDemo {
        key_id: String,
        message_hex: String,
    },
    VerifyDemo {
        key_id: String,
        message_hex: String,
        signature_hex: String,
    },
}

/// Isolated opt-in anomaly lens operations (OFF by default, never coupled to claims; IPC v68..v71).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnomalyOperation {
    Status {},
    Enable {},
    Disable {},
    List {
        limit: u32,
    },
    Evaluate {
        keywords: Vec<String>,
    },
    EvaluatePlace {
        place: String,
        keywords: Vec<String>,
        min_count: u64,
    },
}

impl std::fmt::Debug for Operation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self {
            Self::Radio { .. } => "radio",
            Self::Dvr { .. } => "dvr",
            Self::Record { .. } => "record",
            Self::Status {} => "status",
            Self::SetBudget { .. } => "set_budget",
            Self::Stop {} => "stop",
            Self::RegisterSource { .. } => "register_source",
            Self::ListSources { .. } => "list_sources",
            Self::ShowSource { .. } => "show_source",
            Self::Playlist { .. } => "playlist",
            Self::Listen { .. } => "listen",
            Self::Retained { .. } => "retained",
            Self::Playback { .. } => "playback",
            Self::Podcast { .. } => "podcast",
            Self::Schedule { .. } => "schedule",
            Self::Analysis { .. } => "analysis",
            Self::Doctor {} => "doctor",
            Self::Provider { .. } => "provider",
            Self::Monitor { .. } => "monitor",
            Self::Task { .. } => "task",
            Self::Claim { .. } => "claim",
            Self::SourceMaintenance { .. } => "source_maintenance",
            Self::Diagnostics { .. } => "diagnostics",
            Self::Events { .. } => "events",
            Self::Changes { .. } => "changes",
            Self::Storage { .. } => "storage",
            Self::Knowledge { .. } => "knowledge",
            Self::Worker { .. } => "worker",
            Self::News { .. } => "news",
            Self::Anomaly { .. } => "anomaly",
            Self::Music { .. } => "music",
            Self::Signal { .. } => "signal",
            Self::Workbench { .. } => "workbench",
            Self::Crypto { .. } => "crypto",
        };
        f.debug_struct("Operation")
            .field("kind", &kind)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub version: u32,
    pub result: std::result::Result<Snapshot, Failure>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetView {
    pub scope: String,
    pub limit_usd: String,
    pub settled_usd: String,
    pub reserved_usd: String,
    pub available_usd: String,
    pub frozen: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceView {
    pub process_id: u32,
    pub uptime_seconds: u64,
    pub stopping: bool,
    pub maximum_clients: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub directory: Option<crate::storage::discovery::DirectoryStatus>,
    pub directory_refresh: Option<crate::storage::discovery::RefreshStatus>,
    pub station_page: Option<StationPage>,
    pub ordered_station_page: Option<OrderedStationPage>,
    #[serde(default)]
    pub random_station: Option<Box<discovery::RandomStation>>,
    pub directory_catalog: Option<DirectoryCatalog>,
    #[serde(default)]
    pub linked_station_context: Option<crate::discovery::linked::LinkedStationContext>,
    pub schema_version: u32,
    pub sqlite_version: String,
    pub provider_dispatch_available: bool,
    pub budgets: Vec<BudgetView>,
    pub service: Option<ServiceView>,
    pub captures: CaptureStatus,
    pub source_page: Option<SourcePage>,
    pub recording_page: Option<RecordingPage>,
    pub dvr: Option<crate::storage::dvr::DvrStatus>,
    pub recording_metadata: Option<crate::recordings::metadata::RecordingEnvelope>,
    pub playlist: Option<PlaylistView>,
    pub directory_click: Option<crate::storage::ClickStatus>,
    pub listen: Option<ListenView>,
    #[serde(default)]
    pub retained: Option<Box<RetainedPage>>,
    #[serde(default)]
    pub playback: Option<PlaybackView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playback_sessions: Option<Vec<PlaybackView>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<EventBatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<crate::storage::publication_log::ChangesPage>,
    pub podcast_page: Option<PodcastPage>,
    pub podcast_feed: Option<PodcastFeedView>,
    #[serde(default)]
    pub publisher_text: Option<PublisherTextView>,
    #[serde(default)]
    pub doctor: Option<DoctorReport>,
    #[serde(default)]
    pub schedule: Option<SchedulePage>,
    #[serde(default)]
    pub directory_policy: Option<DirectoryPolicyPage>,
    #[serde(default)]
    pub analysis: Option<AnalysisPage>,
    #[serde(default)]
    pub analysis_job: Option<AnalysisJob>,
    #[serde(default)]
    pub recognition: Option<Box<RecognitionView>>,
    #[serde(default)]
    pub provider: Option<ProviderPage>,
    #[serde(default)]
    pub monitor: Option<Box<MonitorPage>>,
    /// A redacted briefing snapshot. Present only for `monitor briefing export`.
    #[serde(default)]
    pub briefing_export: Option<Box<crate::monitor::BriefingExport>>,
    #[serde(default)]
    pub task: Option<Box<TaskPage>>,
    /// A manual claim page. Absent fields are not a score.
    #[serde(default)]
    pub claim: Option<Box<ClaimPage>>,
    /// Bounded local source validation or candidate endpoint repair receipt (EX-04).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_maintenance: Option<Box<SourceMaintenancePage>>,
    /// Redacted local diagnostics status or bounded event tail (Operation 47).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Box<DiagnosticsPage>>,
    /// Read-only cue-level revision comparison (Operation 46).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_comparison: Option<Box<crate::storage::revisions::RevisionComparison>>,
    /// Read-only dependent-artifact summary for one transcript revision (Operation 46).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision_dependencies: Option<Box<crate::storage::revisions::RevisionDependencies>>,
    /// Owned storage placement and registered store inventory (ST-01..ST-04, IPC v65).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<Box<PlacementInventory>>,
    /// Rebuildable multilingual lexical projection watermark and generation status (AR-02, IPC v65).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<Box<LexicalProjectionStatus>>,
    /// Read-only temporal topic graph and timeline projection (KM-02, IPC v66).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic_projection: Option<Box<crate::knowledge::TopicProjectionView>>,
    /// Immutable versioned frozen task context envelope (KM-03, IPC v66).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_envelope: Option<Box<crate::knowledge::FrozenContextEnvelope>>,
    /// Worker registry, lease occupancy, and bounded translation memo view (Wave 17, IPC v67).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<Box<crate::worker_lease::WorkerSnapshot>>,
    /// Bounded news outlet sources, items, and extraction health (Wave 18A, IPC v68).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub news: Option<Box<crate::news::NewsSnapshot>>,
    /// Opt-in isolated anomaly lens status and unverified signals (Wave 18A, IPC v68).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anomaly: Option<Box<crate::storage::anomaly::AnomalySnapshot>>,
    /// Stage 8 music intelligence observations and weekly airplay reports (Wave 18B, IPC v69).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<Box<crate::music::MusicSnapshot>>,
    /// Stage 10 strictly receive-only signal artifacts and workbench checks (Wave 18B, IPC v69).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<Box<crate::signals::SignalSnapshot>>,
    /// Stage 11 offline Morse, Enigma, challenges, guidance, and learning snapshot (Wave 18C, IPC v70).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workbench: Option<Box<crate::workbench::WorkbenchSnapshot>>,
    /// Stage 12 modern AEAD and PQC cryptography snapshot without secrets (Wave 18C, IPC v70).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crypto: Option<Box<crate::crypto::CryptoSnapshot>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceView {
    pub revision_id: String,
    pub kind: String,
    pub name: String,
    pub origin: String,
    pub network: NetworkScope,
    pub redirects: RedirectPolicy,
    pub created_ms: i64,
}

impl From<SourceRevision> for SourceView {
    fn from(revision: SourceRevision) -> Self {
        Self {
            revision_id: revision.id,
            kind: "http_audio".into(),
            name: revision.source.name().into(),
            origin: revision.source.origin(),
            network: revision.source.network(),
            redirects: revision.source.redirects(),
            created_ms: revision.created_ms,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcePage {
    pub entries: Vec<SourceView>,
    pub next_after: Option<String>,
    pub newly_created: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureDispatchReason {
    DecoderNotFile,
    ContainmentBlocked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureStatus {
    pub dispatch_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_unavailable_reason: Option<CaptureDispatchReason>,
    pub scheduled: u64,
    pub active: u64,
    pub interrupted: u64,
    pub terminal: u64,
}

pub(crate) fn capture_dispatch_status(
    service_running: bool,
    decoder: Option<&str>,
    containment_ok: bool,
) -> (bool, Option<CaptureDispatchReason>) {
    if !containment_ok {
        return (false, Some(CaptureDispatchReason::ContainmentBlocked));
    }
    if !service_running {
        return (false, None);
    }
    match decoder {
        None => (false, None),
        Some(path) if !doctor::decoder_is_file(path) => {
            (false, Some(CaptureDispatchReason::DecoderNotFile))
        }
        Some(_) => (true, None),
    }
}

/// The same application operation is used by maintenance and the live controller.
/// # Errors
/// Returns validation, accounting, or catalog errors. No provider work is dispatched.
pub fn apply(store: &mut Store, operation: Operation) -> Result<Snapshot> {
    let mut recording_page = None;
    let mut dvr_status = None;
    let mut recording_metadata = None;
    let source_page = match operation {
        Operation::Doctor {} => return doctor::apply(store),
        Operation::Radio { command } => return discovery::apply(store, command),
        Operation::Playlist { command } => return playlist::apply(store, command),
        Operation::Listen { command } => return listen::apply(store, command),
        Operation::Retained { command } => return retained::apply(store, command),
        Operation::Playback { .. } | Operation::Events { .. } => {
            return Err(Error::ServiceRequired);
        }
        Operation::Changes {
            since,
            limit,
            allow_truncated,
        } => {
            let page = store.read_changes(since.as_deref(), limit, allow_truncated)?;
            let mut view = snapshot(store)?;
            view.changes = Some(page);
            return Ok(view);
        }
        Operation::Storage { command } => return apply_storage(store, command),
        Operation::Knowledge { command } => return apply_knowledge(store, command),
        Operation::Worker { command } => return apply_worker(store, command),
        Operation::News { command } => return apply_news(store, command),
        Operation::Anomaly { command } => return apply_anomaly(store, command),
        Operation::Music { command } => return apply_music(store, command),
        Operation::Signal { command } => return apply_signal(store, command),
        Operation::Workbench { command } => {
            return workbench_crypto::apply_workbench(store, command);
        }
        Operation::Crypto { command } => return workbench_crypto::apply_crypto(store, command),
        Operation::Podcast { command } => return podcast::apply(store, command),
        Operation::Schedule { command } => return schedule::apply(store, command),
        Operation::Analysis { command } => return analysis::apply(store, command),
        Operation::Provider { command } => return provider::apply(store, command),
        Operation::Monitor { command } => return monitor::apply(store, command),
        Operation::Task { command } => return task::apply(store, command),
        Operation::Claim { command } => return claim::apply(store, command),
        Operation::SourceMaintenance { command } => {
            return source_maintenance::apply(store, command);
        }
        Operation::Diagnostics { command } => {
            let dir = store.library_directory();
            return diagnostics::apply(store, dir.as_deref(), command, 0, None);
        }
        Operation::Record { command } => {
            if let RecordingOperation::Metadata { id } = &command {
                recording_metadata = Some(crate::recordings::metadata::export(
                    store,
                    &store.recording(id)?,
                )?);
            }
            recording_page = Some(dvr::apply(store, command)?);
            None
        }
        Operation::Dvr { command } => {
            dvr_status = Some(apply_dvr(store, command)?);
            None
        }
        Operation::SetBudget { scope, limit_usd } => {
            let amount: Usd = limit_usd.parse()?;
            store.set_budget_limit(&scope, amount)?;
            None
        }
        Operation::RegisterSource {
            revision_id,
            name,
            url,
            network,
            redirects,
        } => Some(apply_register_source(
            store,
            &revision_id,
            &name,
            &url,
            network,
            redirects,
        )?),
        Operation::ShowSource { revision_id } => Some(apply_show_source(store, &revision_id)?),
        Operation::ListSources { after, limit } => {
            Some(apply_list_sources(store, after.as_deref(), limit)?)
        }
        Operation::Status {} | Operation::Stop {} => None,
    };
    let mut view = snapshot(store)?;
    view.source_page = source_page;
    view.recording_page = recording_page;
    view.dvr = dvr_status;
    view.recording_metadata = recording_metadata;
    Ok(view)
}

fn apply_dvr(store: &mut Store, command: DvrOperation) -> Result<crate::storage::dvr::DvrStatus> {
    match command {
        DvrOperation::Status {} => (),
        DvrOperation::SetDecoder { decoder } => store.set_dvr_decoder(&decoder)?,
        DvrOperation::Configure {
            quota_bytes,
            minimum_free_bytes,
            retention_days,
            decoder,
        } => store.configure_dvr(quota_bytes, minimum_free_bytes, retention_days, &decoder)?,
        DvrOperation::Prune {} => {
            return Err(Error::InvalidInput("pruning requires library ownership"));
        }
    }
    store.dvr_status()
}

fn apply_storage(store: &mut Store, command: StorageOperation) -> Result<Snapshot> {
    match command {
        StorageOperation::Placement {} => {
            let mut view = snapshot(store)?;
            view.placement = Some(Box::new(store.placement_inventory()?));
            Ok(view)
        }
        StorageOperation::RegisterStore {
            id,
            kind,
            root_path,
            max_inflight_io,
        } => {
            store.register_media_store(
                &id,
                kind,
                &root_path,
                max_inflight_io,
                Store::clock_ms()?,
            )?;
            let mut view = snapshot(store)?;
            view.placement = Some(Box::new(store.placement_inventory()?));
            Ok(view)
        }
        StorageOperation::SetStoreState { id, state } => {
            store.set_media_store_state(&id, state, Store::clock_ms()?)?;
            let mut view = snapshot(store)?;
            view.placement = Some(Box::new(store.placement_inventory()?));
            Ok(view)
        }
        StorageOperation::ProjectionStatus {} => {
            let mut view = snapshot(store)?;
            view.projection = Some(Box::new(store.projection_status()?));
            Ok(view)
        }
        StorageOperation::ProjectionSync { max_docs } => {
            let status = store.sync_lexical_projection(max_docs, Store::clock_ms()?)?;
            let mut view = snapshot(store)?;
            view.projection = Some(Box::new(status));
            Ok(view)
        }
    }
}

fn apply_knowledge(store: &mut Store, command: KnowledgeOperation) -> Result<Snapshot> {
    match command {
        KnowledgeOperation::TopicProjection {
            monitor_id,
            max_items,
            cutoff_seq,
        } => {
            let topic = store.topic_projection(&monitor_id, max_items, cutoff_seq)?;
            let mut view = snapshot(store)?;
            view.topic_projection = Some(Box::new(topic));
            Ok(view)
        }
        KnowledgeOperation::SyncProjection { monitor_id } => {
            let topic = store.sync_topic_projection(monitor_id.as_deref(), Store::clock_ms()?)?;
            let mut view = snapshot(store)?;
            view.topic_projection = Some(Box::new(topic));
            Ok(view)
        }
        KnowledgeOperation::FreezeContext {
            task_id,
            request_id,
            limits,
            cutoff_seq,
            snapshot_label,
        } => {
            let envelope = store.freeze_task_context(
                &task_id,
                &request_id,
                limits,
                cutoff_seq,
                snapshot_label.as_deref(),
                Some(Store::clock_ms()?),
            )?;
            let mut view = snapshot(store)?;
            view.context_envelope = Some(Box::new(envelope));
            Ok(view)
        }
        KnowledgeOperation::ShowContext { task_id, version } => {
            let envelope = store.task_context(&task_id, version)?;
            let mut view = snapshot(store)?;
            view.context_envelope = Some(Box::new(envelope));
            Ok(view)
        }
    }
}

fn apply_worker(store: &mut Store, command: WorkerOperation) -> Result<Snapshot> {
    match command {
        WorkerOperation::Status {} | WorkerOperation::List {} | WorkerOperation::MemoStats {} => {}
        WorkerOperation::Register {
            id,
            executor_class,
            device_label,
            declared_profiles,
            max_concurrent_leases,
        } => {
            let _ = store.register_worker(
                &id,
                executor_class,
                &device_label,
                &declared_profiles,
                max_concurrent_leases,
                Store::clock_ms()?,
            )?;
        }
        WorkerOperation::SetState { id, state } => {
            let _ = store.set_worker_state(&id, state, Store::clock_ms()?)?;
        }
        WorkerOperation::ReapExpired {} => {
            let _ = store.reap_expired_leases(Store::clock_ms()?)?;
        }
        WorkerOperation::MemoClear {} => {
            let _ = store.clear_translation_memo()?;
        }
    }
    let summary = store.worker_status_summary()?;
    let mut view = snapshot(store)?;
    view.worker = Some(Box::new(summary));
    Ok(view)
}

fn apply_news(store: &mut Store, command: NewsOperation) -> Result<Snapshot> {
    let mut news_snap = crate::news::NewsSnapshot::default();
    match command {
        NewsOperation::ListSources {} => {
            news_snap.sources = store.list_news_sources()?;
        }
        NewsOperation::ShowSource { id } => {
            news_snap.selected_source = Some(store.show_news_source(&id)?);
        }
        NewsOperation::AddSource { spec } => {
            let selected = store.register_news_source(&spec, Store::clock_ms()?)?;
            news_snap.sources = store.list_news_sources()?;
            news_snap.selected_source = Some(selected);
        }
        NewsOperation::Refresh { .. } | NewsOperation::TranslateItem { .. } => {
            return Err(Error::ServiceRequired);
        }
        NewsOperation::ListItems { source_id, limit } => {
            news_snap.items = store.list_news_items(source_id.as_deref(), limit)?;
        }
        NewsOperation::ShowItem {
            source_id,
            item_id,
            revision,
        } => {
            news_snap.selected_item = Some(store.show_news_item(&source_id, &item_id, revision)?);
        }
        NewsOperation::MatchPassages { term, limit } => {
            news_snap.items = store.match_news_passages(&term, limit)?;
        }
        NewsOperation::ListTranslations {
            source_id,
            item_id,
            revision,
        } => {
            news_snap.translations =
                store.list_news_translations(&source_id, &item_id, revision)?;
        }
        NewsOperation::PublishFinding { spec } => {
            let finding = store.publish_news_finding(&spec, Store::clock_ms()?)?;
            news_snap.finding = Some(finding);
        }
        NewsOperation::ShowFinding {
            monitor_id,
            finding_id,
        } => {
            news_snap.finding = Some(store.news_finding(&monitor_id, &finding_id)?);
        }
        NewsOperation::ListFindings { monitor_id, limit } => {
            news_snap.findings = store.list_news_findings(monitor_id.as_deref(), limit)?;
        }
        NewsOperation::GeotagItem {
            source_id,
            item_id,
            revision,
        } => {
            news_snap.geo_inferences =
                store.geotag_news_item(&source_id, &item_id, revision, Store::clock_ms()?)?;
        }
        NewsOperation::ListGeoInferences {
            source_id,
            item_id,
            revision,
        } => {
            news_snap.geo_inferences =
                store.list_news_geo_inferences(&source_id, &item_id, revision)?;
        }
        NewsOperation::Corroborate {
            term,
            place_filter,
            country_filter,
            window_hours,
        } => {
            news_snap.corroboration = Some(store.corroborate_cross_source(
                &term,
                place_filter.as_deref(),
                country_filter.as_deref(),
                window_hours,
                Store::clock_ms()?,
            )?);
        }
    }
    let mut view = snapshot(store)?;
    view.news = Some(Box::new(news_snap));
    Ok(view)
}

fn apply_music(store: &mut Store, command: MusicOperation) -> Result<Snapshot> {
    let mut music_snap = crate::music::MusicSnapshot {
        observations: Vec::new(),
        weekly_report: None,
    };
    match command {
        MusicOperation::RecordObservation { input } => {
            let saved = store.record_music_observation(&input, Store::clock_ms()?)?;
            music_snap.observations = vec![saved];
        }
        MusicOperation::ListObservations {
            recording_id,
            limit,
        } => {
            music_snap.observations =
                store.list_music_observations(recording_id.as_deref(), limit)?;
        }
        MusicOperation::WeeklyReport { spec } => {
            music_snap.weekly_report = Some(store.music_weekly_report(&spec)?);
        }
    }
    let mut view = snapshot(store)?;
    view.music = Some(Box::new(music_snap));
    Ok(view)
}

fn apply_signal(store: &mut Store, command: SignalOperation) -> Result<Snapshot> {
    let mut signal_snap = crate::signals::SignalSnapshot {
        artifacts: Vec::new(),
        band_profiles: Vec::new(),
        waterfall: None,
        lora_frame: None,
        rfi_check: None,
    };
    match command {
        SignalOperation::RegisterArtifact { spec } => {
            let saved = store.register_signal_artifact(&spec, Store::clock_ms()?)?;
            signal_snap.artifacts = vec![saved];
        }
        SignalOperation::ListArtifacts { limit } => {
            signal_snap.artifacts = store.list_signal_artifacts(limit)?;
        }
        SignalOperation::ShowArtifact { id } => {
            signal_snap.artifacts = vec![store.show_signal_artifact(&id)?];
        }
        SignalOperation::ListBands {} => {
            signal_snap.band_profiles = crate::signals::default_band_plans();
        }
        SignalOperation::InspectLoraFrame { frame_hex } => {
            let bytes = decode_signal_hex(&frame_hex)?;
            signal_snap.lora_frame = Some(crate::signals::analysis::inspect_lora_frame(&bytes)?);
        }
        SignalOperation::RenderWaterfall {
            min_hz,
            max_hz,
            calibration,
            matrix,
        } => {
            signal_snap.waterfall = Some(crate::signals::analysis::render_ascii_waterfall(
                min_hz,
                max_hz,
                &calibration,
                &matrix,
            )?);
        }
        SignalOperation::RfiCheck {
            on_source,
            off_source,
        } => {
            signal_snap.rfi_check = Some(crate::signals::analysis::rfi_cadence_check(
                &on_source,
                &off_source,
            )?);
        }
    }
    let mut view = snapshot(store)?;
    view.signal = Some(Box::new(signal_snap));
    Ok(view)
}

fn decode_signal_hex(raw: &str) -> Result<Vec<u8>> {
    let cleaned = raw.trim();
    if cleaned.is_empty()
        || !cleaned.len().is_multiple_of(2)
        || cleaned.len() > crate::signals::MAX_LORA_FRAME_BYTES * 2
    {
        return Err(Error::InvalidInput("signal frame hex length"));
    }
    let (chunks, rem) = cleaned.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return Err(Error::InvalidInput("signal frame hex length"));
    }
    let mut bytes = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let pair =
            std::str::from_utf8(chunk).map_err(|_| Error::InvalidInput("signal frame hex"))?;
        let byte =
            u8::from_str_radix(pair, 16).map_err(|_| Error::InvalidInput("signal frame hex"))?;
        bytes.push(byte);
    }
    Ok(bytes)
}

fn apply_anomaly(store: &mut Store, command: AnomalyOperation) -> Result<Snapshot> {
    let anomaly_snap = match command {
        AnomalyOperation::Status {} => crate::storage::anomaly::AnomalySnapshot {
            status: store.anomaly_status()?,
            signals: Vec::new(),
        },
        AnomalyOperation::Enable {} => {
            let _ = store.set_anomaly_enabled(true, Store::clock_ms()?)?;
            store.list_anomaly_signals(32)?
        }
        AnomalyOperation::Disable {} => {
            let _ = store.set_anomaly_enabled(false, Store::clock_ms()?)?;
            store.list_anomaly_signals(32)?
        }
        AnomalyOperation::List { limit } => store.list_anomaly_signals(limit)?,
        AnomalyOperation::Evaluate { keywords } => {
            store.evaluate_news_anomalies(&keywords, Store::clock_ms()?)?
        }
        AnomalyOperation::EvaluatePlace {
            place,
            keywords,
            min_count,
        } => store.evaluate_place_anomalies(&place, &keywords, min_count, Store::clock_ms()?)?,
    };
    let mut view = snapshot(store)?;
    view.anomaly = Some(Box::new(anomaly_snap));
    Ok(view)
}

fn apply_register_source(
    store: &mut Store,
    revision_id: &str,
    name: &str,
    url: &str,
    network: NetworkScope,
    redirects: RedirectPolicy,
) -> Result<SourcePage> {
    let source = HttpSource::new(name, url, network)?.with_redirects(redirects)?;
    let admission = store.register_source(revision_id, &source)?;
    Ok(SourcePage {
        entries: vec![admission.revision.into()],
        next_after: None,
        newly_created: Some(admission.newly_created),
    })
}

fn apply_show_source(store: &Store, revision_id: &str) -> Result<SourcePage> {
    let revision = store.source(revision_id)?.ok_or(Error::NotFound)?;
    Ok(SourcePage {
        entries: vec![revision.into()],
        next_after: None,
        newly_created: None,
    })
}

fn apply_list_sources(store: &Store, after: Option<&str>, limit: u32) -> Result<SourcePage> {
    let entries = store.sources(after, limit)?;
    let next_after = if let Some(last) = entries.last()
        && !store.sources(Some(&last.id), 1)?.is_empty()
    {
        Some(last.id.clone())
    } else {
        None
    };
    Ok(SourcePage {
        entries: entries.into_iter().map(Into::into).collect(),
        next_after,
        newly_created: None,
    })
}

fn snapshot(store: &Store) -> Result<Snapshot> {
    store.audit_ledger()?;
    let budgets = store
        .budgets()?
        .into_iter()
        .map(|(scope, balance)| BudgetView {
            scope,
            limit_usd: balance.limit().to_string(),
            settled_usd: balance.settled().to_string(),
            reserved_usd: balance.reserved().to_string(),
            available_usd: balance.available().to_string(),
            frozen: balance.frozen(),
        })
        .collect();
    let captures = store.capture_counts()?;
    // Offline maintenance runs outside Linux's delegated service unit (`sigy-control`),
    // so only the live service process can evaluate delegated Linux cgroup admission.
    let containment_ok = if cfg!(target_os = "linux") {
        true
    } else {
        crate::recordings::audio::NativeAudioGroup::for_decoder().is_ok()
    };
    let (dispatch_available, dispatch_unavailable_reason) =
        capture_dispatch_status(false, None, containment_ok);
    Ok(Snapshot {
        directory: None,
        directory_refresh: None,
        station_page: None,
        ordered_station_page: None,
        random_station: None,
        directory_catalog: Some(store.directory_catalog()?),
        linked_station_context: None,
        schema_version: crate::storage::SCHEMA_VERSION,
        sqlite_version: store.sqlite_version()?,
        provider_dispatch_available: false,
        budgets,
        service: None,
        source_page: None,
        recording_page: None,
        dvr: None,
        recording_metadata: None,
        playlist: None,
        directory_click: None,
        listen: None,
        retained: None,
        playback: None,
        playback_sessions: None,
        event_cursor: None,
        event_epoch: None,
        events: None,
        changes: None,
        podcast_page: None,
        podcast_feed: None,
        publisher_text: None,
        doctor: None,
        schedule: None,
        directory_policy: None,
        analysis: None,
        analysis_job: None,
        recognition: None,
        provider: None,
        monitor: None,
        briefing_export: None,
        task: None,
        claim: None,
        source_maintenance: None,
        diagnostics: None,
        revision_comparison: None,
        revision_dependencies: None,
        placement: None,
        projection: None,
        topic_projection: None,
        context_envelope: None,
        worker: None,
        news: None,
        anomaly: None,
        music: None,
        signal: None,
        workbench: None,
        crypto: None,
        captures: CaptureStatus {
            dispatch_available,
            dispatch_unavailable_reason,
            scheduled: captures.scheduled,
            active: captures.active,
            interrupted: captures.interrupted,
            terminal: captures.terminal,
        },
    })
}

#[cfg(test)]
mod dispatch_tests {
    use super::{CaptureDispatchReason, capture_dispatch_status};

    #[test]
    fn capture_dispatch_reports_containment_block_even_with_decoder_configured()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let exe = std::env::current_exe()?;
        let exe = exe.to_str().ok_or("non-utf8 test executable path")?;
        assert_eq!(
            capture_dispatch_status(true, Some(exe), false),
            (false, Some(CaptureDispatchReason::ContainmentBlocked))
        );
        assert_eq!(
            capture_dispatch_status(true, None, false),
            (false, Some(CaptureDispatchReason::ContainmentBlocked))
        );
        assert_eq!(
            capture_dispatch_status(false, Some(exe), false),
            (false, Some(CaptureDispatchReason::ContainmentBlocked))
        );
        Ok(())
    }

    #[test]
    fn capture_dispatch_preserves_decoder_and_service_reasons_when_containment_is_available()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let exe = std::env::current_exe()?;
        let exe = exe.to_str().ok_or("non-utf8 test executable path")?;
        assert_eq!(capture_dispatch_status(true, None, true), (false, None));
        assert_eq!(
            capture_dispatch_status(true, Some("/nonexistent/sigy-decoder-fixture"), true),
            (false, Some(CaptureDispatchReason::DecoderNotFile))
        );
        assert_eq!(
            capture_dispatch_status(false, Some(exe), true),
            (false, None)
        );
        assert_eq!(capture_dispatch_status(true, Some(exe), true), (true, None));
        Ok(())
    }
}
