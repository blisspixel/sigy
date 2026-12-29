//! Sans-IO workstation state machine for Sigy Desktop.
//!
//! All user interactions, offline country/place lookups, DVR range math, workspace state,
//! ambient tray summaries, OS service lifecycle unit previews, and backend event ingestion
//! live here so they are 100% deterministic and unit-testable without a GPU or display server.

use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use sigy_client::{
    ArchiveFields, ArchivePage, ArchiveQuery, ArchiveRevisions, BriefingPage, ChangesPage,
    ClaimView, DiagnosticsPage, DoctorState, EventUpdate, FindingPage, MeterFrame, MonitorCoverage,
    MonitorMatches, MonitorView, OrderedStationPage, PROTOCOL_VERSION, PlannerProfileView,
    PlaybackView, RecordingPage, RefreshRequest, RefreshStatus, RenderedServiceUnit, Retention,
    RevisionComparison, RevisionDependencies, SchedulePage, ServiceEventKind, ServicePlatform,
    ServiceUnitSpec, StationFilter, TaskEvidenceView, TaskPlanView, TaskView, TranscriptCuePage,
    TranslationPage, VerifiedReportBundle, WorkspaceSummary,
};
use sigy_service::{
    discovery::{
        GeoRadiusFilter, Station,
        countries::{self, Country},
        places::{self, Place},
    },
    lifecycle::render_unit,
    sources::NetworkScope,
    storage::dvr::Recording,
};

use crate::{
    globe::{GlobeCamera, MapStationPin, PinSource, classify_freshness},
    theme::ThemeMode,
};

/// Top-level native desktop workstation sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceTab {
    #[default]
    Home,
    WorldDesk,
    RadioDvr,
    Reader,
    Watch,
    Tasks,
    SystemStatus,
}

impl WorkspaceTab {
    /// Ordered navigation list matching keyboard shortcuts `0` through `6`.
    pub const ALL: [Self; 7] = [
        Self::Home,
        Self::WorldDesk,
        Self::RadioDvr,
        Self::Reader,
        Self::Watch,
        Self::Tasks,
        Self::SystemStatus,
    ];

    /// Display title for top navigation tabs.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::WorldDesk => "World Desk",
            Self::RadioDvr => "Radio DVR",
            Self::Reader => "Reader & Diffs",
            Self::Watch => "Watch & Claims",
            Self::Tasks => "Tasks & Bundles",
            Self::SystemStatus => "System & Doctor",
        }
    }
}

/// Explicit user-confirmed actions covering Stories 1-3 (#83).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingAction {
    News(crate::signals::Change),
    InitLibrary,
    StartService,
    RefreshDirectory,
    PlayStation {
        station_id: String,
        station_name: String,
    },
    PlayFinding {
        monitor: String,
        finding: String,
        recording_id: String,
        start_us: u64,
        end_us: u64,
    },
    PlayExcerpt {
        recording_id: String,
        start_us: u64,
        end_us: u64,
    },
    StopListen {
        listen_id: String,
    },
    StartRecording {
        station_id: String,
        station_name: String,
        duration_seconds: u64,
        retention: Retention,
    },
    StopRecording {
        recording_id: String,
    },
}

impl PendingAction {
    /// Freeze the inspected citation before opening the confirmation dialog.
    #[must_use]
    pub fn replay_finding(cue: &FindingPage) -> Option<Self> {
        let (start_us, end_us) = (cue.start_us?, cue.end_us?);
        (cue.original == sigy_client::FindingOriginal::Retained && start_us < end_us).then(|| {
            Self::PlayFinding {
                monitor: cue.monitor_id.clone(),
                finding: cue.id.clone(),
                recording_id: cue.recording_id.clone(),
                start_us,
                end_us,
            }
        })
    }

    /// Plain-language confirmation sentence explaining the exact action before dispatch.
    #[must_use]
    pub fn summary(&self, data_dir: &str) -> String {
        match self {
            Self::News(change) => change.summary(),
            Self::InitLibrary => format!(
                "Initialize private Sigy library in {data_dir} via `sigy library init` (zero paid spending)."
            ),
            Self::StartService => {
                format!("Start the shared local `sigy-service` process for {data_dir}.")
            }
            Self::RefreshDirectory => {
                "Contact the public radio directory to fetch one bounded page of stations.".into()
            }
            Self::PlayStation { station_name, .. } => {
                format!(
                    "Open a network stream for {station_name} and play on the system audio device."
                )
            }
            Self::PlayFinding {
                monitor,
                finding,
                recording_id,
                start_us,
                end_us,
            } => format!(
                "Play finding {monitor} / {finding} on the system device? Check {recording_id} from {} to {} against the saved citation. Unavailable audio will not play.",
                crate::timeline::exact_timestamp(*start_us),
                crate::timeline::exact_timestamp(*end_us)
            ),
            Self::PlayExcerpt {
                recording_id,
                start_us,
                end_us,
            } => format!(
                "Play local audio from {recording_id} on the system device from {} to {}?",
                crate::timeline::exact_timestamp(*start_us),
                crate::timeline::exact_timestamp(*end_us)
            ),
            Self::StopListen { listen_id } => {
                format!("Stop active audio session {listen_id}. Recordings stay untouched.")
            }
            Self::StartRecording {
                station_name,
                duration_seconds,
                retention,
                ..
            } => format!(
                "Record {station_name} for {duration_seconds}s ({retention:?} retention, max 64 MiB)."
            ),
            Self::StopRecording { recording_id } => {
                format!("Stop active recording {recording_id}. Sealed audio stays readable.")
            }
        }
    }
}

/// Live connectivity state against the shared local `sigy-service` instance.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectionState {
    #[default]
    Connecting,
    Connected {
        event_cursor: u64,
        event_epoch: Option<u64>,
        service_pid: Option<u32>,
        uptime_seconds: Option<u64>,
    },
    Resyncing,
    ServiceStopping,
    Disconnected(String),
}

/// Asynchronous commands emitted by the UI and executed on the Tokio `SigyClient` bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopCommand {
    ReadFindings {
        generation: u64,
        selection: Option<(String, String)>,
    },
    CompareSources(crate::signals::compare::Query),
    LoadNews,
    ChangeNews(crate::signals::Change),
    RefreshAll {
        filter: StationFilter,
        favorites_only: bool,
        generation: u64,
    },
    SearchStations {
        filter: StationFilter,
        favorites_only: bool,
        after: Option<String>,
        generation: u64,
    },
    SetFavorite {
        id: String,
        favorite: bool,
    },
    RefreshRecordings,
    PlaybackAttach {
        session_id: String,
        recording_id: String,
    },
    PlaybackPause {
        session_id: String,
    },
    PlaybackSeek {
        session_id: String,
        seek_us: u64,
    },
    PlaybackLive {
        session_id: String,
    },
    PlaybackDetach {
        session_id: String,
    },
    RefreshPlaybackSessions,
    LoadTranscript {
        id: String,
        revision: Option<i64>,
        target: Option<String>,
    },
    SearchArchive {
        generation: u64,
        query: ArchiveQuery,
    },
    CompareRevisions {
        id: String,
        left_revision: i64,
        right_revision: i64,
        transcript_revision: Option<i64>,
        target: Option<String>,
    },
    LoadDependencies {
        id: String,
        transcript_revision: Option<i64>,
    },
    RefreshMonitorsAndClaims,
    InspectMonitor {
        id: String,
        from_ms: i64,
        to_ms: i64,
    },
    LoadFinding {
        monitor: String,
        finding: String,
    },
    LoadBriefing {
        monitor: String,
        briefing: String,
    },
    InspectClaim {
        id: String,
    },
    RefreshTasksAndSchedules,
    InspectTask {
        id: String,
    },
    InspectTaskPlan {
        plan_id: String,
    },
    VerifyReportBundle {
        path: String,
    },
    RefreshDiagnostics {
        limit: u32,
    },
    InitLocalLibrary,
    StartLocalService,
    RefreshDirectory {
        request: RefreshRequest,
    },
    PlayExcerpt {
        listen_id: String,
        recording_id: String,
        start_us: u64,
        end_us: u64,
    },
    PlayFinding {
        listen_id: String,
        monitor: String,
        finding: String,
    },
    StartStationListen {
        station_id: String,
        listen_id: String,
        source_revision: String,
    },
    StopListen {
        listen_id: String,
    },
    StartStationRecording {
        station_id: String,
        recording_id: String,
        source_revision: String,
        duration_seconds: u64,
        maximum_bytes: u64,
        retention: Retention,
    },
    StopRecording {
        recording_id: String,
    },
    RefreshChanges,
}

/// Asynchronous events returned by the Tokio `SigyClient` bridge to the UI thread.
#[derive(Debug, Clone)]
pub enum BackendEvent {
    Compared {
        generation: u64,
        result: std::result::Result<crate::signals::compare::Results, String>,
    },
    NewsLoaded(std::result::Result<crate::signals::Library, String>),
    CitationSaved(String),
    NewsChanged(bool),
    WorkspaceLoaded(Box<WorkspaceSummary>),
    ChangesLoaded(Box<ChangesPage>),
    ListenEnded {
        id: String,
        error: Option<String>,
    },
    DirectoryRefreshed(Box<RefreshStatus>),
    LocalLifecycleCompleted {
        library_exists: bool,
        notice: String,
    },
    StationsLoaded {
        page: Box<OrderedStationPage>,
        generation: u64,
    },
    StationsFailed {
        message: String,
        generation: u64,
    },
    RecordingsLoaded(Box<RecordingPage>),
    PlaybackUpdated(PlaybackView),
    PlaybackSessionsLoaded(Vec<PlaybackView>),
    TranscriptLoaded {
        transcript: Box<TranscriptCuePage>,
        translation: Option<Box<TranslationPage>>,
        dependencies: Option<Box<RevisionDependencies>>,
    },
    ArchiveSearchLoaded {
        generation: u64,
        result: std::result::Result<Box<ArchivePage>, String>,
    },
    RevisionComparisonLoaded(Box<RevisionComparison>),
    RevisionDependenciesLoaded(Box<RevisionDependencies>),
    MonitorListLoaded(Vec<String>),
    MonitorDetailLoaded {
        monitor: Box<MonitorView>,
        coverage: Option<Box<MonitorCoverage>>,
        matches: Option<Box<MonitorMatches>>,
    },
    FindingLoaded(Box<FindingPage>),
    BriefingLoaded(Box<BriefingPage>),
    ClaimListLoaded(Vec<String>),
    ClaimLoaded(Box<ClaimView>),
    TaskListLoaded(Vec<String>),
    TaskDetailLoaded {
        task: Box<TaskView>,
        evidence: Option<Box<TaskEvidenceView>>,
    },
    PlannerProfilesLoaded(Vec<PlannerProfileView>),
    TaskPlanLoaded(Box<TaskPlanView>),
    SchedulesLoaded(Box<SchedulePage>),
    ReportBundleVerified(std::result::Result<Box<VerifiedReportBundle>, String>),
    DiagnosticsLoaded(Box<DiagnosticsPage>),
    ServiceEvents(EventUpdate),
    MeterUpdated(MeterFrame),
    Notice(String),
    Error(String),
}

/// Multilingual original/target reader, archive search, and Operation 46 revision diffs state.
#[derive(Debug, Clone, Default)]
pub struct ReaderState {
    pub transcript_id_input: String,
    pub revision_input: String,
    pub target_input: String,
    pub transcript: Option<TranscriptCuePage>,
    pub translation: Option<TranslationPage>,
    pub archive_first: bool,
    pub archive_generation: u64,
    pub archive_term: String,
    pub archive_language: String,
    pub archive_target: String,
    pub archive_fields: ArchiveFields,
    pub archive_revisions: ArchiveRevisions,
    pub archive_page: Option<ArchivePage>,
    pub diff_left_input: String,
    pub diff_right_input: String,
    pub diff_transcript_rev_input: String,
    pub diff_target_input: String,
    pub comparison: Option<RevisionComparison>,
    pub dependencies: Option<RevisionDependencies>,
}

impl ReaderState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            target_input: "en".into(),
            diff_left_input: "1".into(),
            diff_right_input: "2".into(),
            ..Self::default()
        }
    }
}

/// Watch topics, coverage, matches, findings, briefings, and manual claims state.
#[derive(Debug, Clone)]
pub struct WatchState {
    pub monitor_ids: Vec<String>,
    pub selected_monitor_id: Option<String>,
    pub monitor: Option<MonitorView>,
    pub coverage: Option<MonitorCoverage>,
    pub matches: Option<MonitorMatches>,
    pub window_hours: u32,
    pub finding_id_input: String,
    pub finding: Option<FindingPage>,
    pub briefing_id_input: String,
    pub briefing: Option<BriefingPage>,
    pub claim_ids: Vec<String>,
    pub selected_claim_id: Option<String>,
    pub claim: Option<ClaimView>,
}

impl Default for WatchState {
    fn default() -> Self {
        Self {
            monitor_ids: Vec::new(),
            selected_monitor_id: None,
            monitor: None,
            coverage: None,
            matches: None,
            window_hours: 24,
            finding_id_input: String::new(),
            finding: None,
            briefing_id_input: String::new(),
            briefing: None,
            claim_ids: Vec::new(),
            selected_claim_id: None,
            claim: None,
        }
    }
}

/// Tasks, bounded local planner (S-08), schedules, and offline report bundle verification state.
#[derive(Debug, Clone, Default)]
pub struct TasksState {
    pub task_ids: Vec<String>,
    pub selected_task_id: Option<String>,
    pub task: Option<TaskView>,
    pub evidence: Option<TaskEvidenceView>,
    pub planner_profiles: Vec<PlannerProfileView>,
    pub plan_id_input: String,
    pub task_plan: Option<TaskPlanView>,
    pub schedules: Option<SchedulePage>,
    pub bundle_path_input: String,
    pub verified_bundle: Option<std::result::Result<VerifiedReportBundle, String>>,
}

/// Private diagnostics ring and cross-platform OS service lifecycle template state.
#[derive(Debug, Clone)]
pub struct SystemState {
    pub diagnostics: Option<DiagnosticsPage>,
    pub lifecycle_platform: ServicePlatform,
    pub lifecycle_executable: String,
    pub rendered_unit: Option<RenderedServiceUnit>,
}

impl SystemState {
    #[must_use]
    pub fn new(data_dir: &str) -> Self {
        let executable = std::env::current_exe().map_or_else(
            |_| default_service_executable(ServicePlatform::host()).to_owned(),
            |path| {
                let name = if cfg!(windows) { "sigy.exe" } else { "sigy" };
                path.parent().map_or_else(
                    || path.display().to_string(),
                    |parent| parent.join(name).display().to_string(),
                )
            },
        );
        let mut state = Self {
            diagnostics: None,
            lifecycle_platform: ServicePlatform::host(),
            lifecycle_executable: executable,
            rendered_unit: None,
        };
        state.refresh_unit(data_dir);
        state
    }

    /// Re-render the read-only OS service lifecycle definition for the current platform and paths.
    pub fn refresh_unit(&mut self, data_dir: &str) {
        let spec = ServiceUnitSpec {
            platform: self.lifecycle_platform,
            executable: self.lifecycle_executable.clone(),
            data_dir: data_dir.to_owned(),
            host_profile: None,
            media_store_root: None,
            scratch_dir: None,
            memory_max_mib: None,
        };
        self.rendered_unit = render_unit(&spec).ok();
    }
}

const fn default_service_executable(platform: ServicePlatform) -> &'static str {
    match platform {
        ServicePlatform::WindowsTaskScheduler => "C:\\Program Files\\Sigy\\sigy.exe",
        ServicePlatform::LinuxSystemdUser | ServicePlatform::MacosLaunchd => "/usr/local/bin/sigy",
    }
}

/// Whether the active tab was explicitly selected by the user or defaulted to Home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabSelection {
    #[default]
    Auto,
    Explicit,
}

/// Read-only filesystem check of whether `catalog.sqlite3` exists in the data directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryPresence {
    Missing,
    Present,
}

impl LibraryPresence {
    /// Returns `true` when `catalog.sqlite3` was observed on disk or connected via service.
    #[must_use]
    pub const fn is_present(self) -> bool {
        matches!(self, Self::Present)
    }
}

/// Complete UI-independent workstation state driven by `render_ui` and `DesktopBridge`.
#[derive(Debug, Clone)]
pub struct DesktopModel {
    pub display: crate::display::Display,
    pub client_id: String,
    pub data_dir_display: String,
    pub tab: WorkspaceTab,
    pub tab_selection: TabSelection,
    pub library_presence: LibraryPresence,
    pub theme_mode: ThemeMode,
    pub accent: crate::theme::Accent,
    pub(crate) save_appearance: Option<crate::preferences::Appearance>,
    pub custom_accent: Option<crate::theme::Accent>,
    pub connection: ConnectionState,
    pub utc_unix_seconds: i64,
    pub recent_changes: Option<ChangesPage>,
    pub seen_changes_cursor: Option<String>,
    pub active_listen: Option<(String, String)>,
    pub last_refresh: Option<RefreshStatus>,
    pub pending_confirmation: Option<PendingAction>,
    pub record_duration_seconds: u64,
    pub record_retention: Retention,

    // World Listening Desk
    pub camera: GlobeCamera,
    pub name_query: String,
    pub signals: crate::signals::Signals,
    pub country_query: String,
    pub country_matches: Vec<Country>,
    pub selected_country: Option<Country>,
    pub place_query: String,
    pub place_matches: Vec<Place>,
    pub selected_place: Option<Place>,
    pub radius_km: u32,
    pub language_query: String,
    pub tag_query: String,
    pub favorites_only: bool,
    pub healthy_only: bool,
    pub station_page: Option<OrderedStationPage>,
    pub station_after: Option<String>,
    pub station_cursor_history: Vec<Option<String>>,
    station_load_generation: u64,
    station_cursor_checkpoint: Option<(Option<String>, Vec<Option<String>>)>,
    pub selected_station_id: Option<String>,
    pub show_help: bool,

    // Radio DVR Workstation
    pub recordings: Vec<Recording>,
    pub selected_recording_id: Option<String>,
    pub playback_sessions: Vec<PlaybackView>,
    pub active_session_id: Option<String>,
    pub pending_seek_us: Option<(String, u64)>,
    pub range_start_us: Option<u64>,
    pub preview_seconds: u64,
    pub meter: MeterFrame,
    pub next_session_seq: u32,

    // Wave 15 Workspaces
    pub reader: ReaderState,
    pub watch: WatchState,
    pub tasks: TasksState,
    pub system: SystemState,

    // System & Doctor
    pub workspace: Option<WorkspaceSummary>,

    // User feedback banner
    pub status_banner: Option<String>,
    pub last_error: Option<String>,
    pub pending_commands: Vec<DesktopCommand>,
}

impl DesktopModel {
    pub(crate) const fn appearance(&self) -> crate::preferences::Appearance {
        crate::preferences::Appearance {
            mode: self.theme_mode,
            accent: self.accent,
        }
    }
    /// Initialize workstation state with offline country/place references and host service unit.
    #[must_use]
    pub fn new(client_id: String, data_dir_display: String, theme_mode: ThemeMode) -> Self {
        let library_presence = if Path::new(&data_dir_display)
            .join("catalog.sqlite3")
            .exists()
        {
            LibraryPresence::Present
        } else {
            LibraryPresence::Missing
        };
        let system = SystemState::new(&data_dir_display);
        let mut model = Self {
            display: crate::display::Display::default(),
            client_id,
            data_dir_display,
            tab: WorkspaceTab::Home,
            tab_selection: TabSelection::Auto,
            library_presence,
            theme_mode,
            accent: crate::theme::Accent::default(),
            save_appearance: None,
            custom_accent: None,
            connection: ConnectionState::Connecting,
            utc_unix_seconds: current_unix_seconds(),
            recent_changes: None,
            seen_changes_cursor: None,
            active_listen: None,
            last_refresh: None,
            pending_confirmation: None,
            record_duration_seconds: 600,
            record_retention: Retention::Temporary,
            camera: GlobeCamera::default(),
            name_query: String::new(),
            signals: crate::signals::Signals::default(),
            country_query: String::new(),
            country_matches: Vec::new(),
            selected_country: None,
            place_query: String::new(),
            place_matches: Vec::new(),
            selected_place: None,
            radius_km: 150,
            language_query: String::new(),
            tag_query: String::new(),
            favorites_only: false,
            healthy_only: false,
            station_page: None,
            station_after: None,
            station_cursor_history: Vec::new(),
            station_load_generation: 0,
            station_cursor_checkpoint: None,
            selected_station_id: None,
            show_help: false,
            recordings: Vec::new(),
            selected_recording_id: None,
            playback_sessions: Vec::new(),
            active_session_id: None,
            pending_seek_us: None,
            range_start_us: None,
            preview_seconds: 15,
            meter: MeterFrame::silent(0),
            next_session_seq: 1,
            reader: ReaderState::new(),
            watch: WatchState::default(),
            tasks: TasksState::default(),
            system,
            workspace: None,
            status_banner: None,
            last_error: None,
            pending_commands: Vec::new(),
        };
        model.refresh_offline_countries();
        model.refresh_offline_places();
        model
    }

    /// Deterministic one-line ambient status summary aligned with `sigy panel`.
    #[must_use]
    pub fn ambient_tray_summary(&self) -> String {
        let conn = match &self.connection {
            ConnectionState::Connecting => "connecting".to_owned(),
            ConnectionState::Connected { service_pid, .. } => service_pid.map_or_else(
                || format!("IPC v{PROTOCOL_VERSION}"),
                |pid| format!("IPC v{PROTOCOL_VERSION} pid:{pid}"),
            ),
            ConnectionState::Resyncing => "resyncing".to_owned(),
            ConnectionState::ServiceStopping => "stopping".to_owned(),
            ConnectionState::Disconnected(_) => "offline".to_owned(),
        };
        let (captures, doctor_state) = match &self.workspace {
            Some(ws) => {
                let doc = if ws
                    .doctor
                    .checks
                    .iter()
                    .any(|c| c.state == DoctorState::Blocked)
                {
                    "BLOCKED"
                } else if ws
                    .doctor
                    .checks
                    .iter()
                    .any(|c| c.state == DoctorState::Attention)
                {
                    "ATTENTION"
                } else {
                    "OK"
                };
                (ws.captures.active, doc)
            }
            None => (0, "PENDING"),
        };
        let playing = self
            .playback_sessions
            .iter()
            .filter(|s| s.state != "closed")
            .count();
        format!(
            "SIGY [{conn}] | captures:{captures} | playback:{playing} | doctor:{doctor_state} | paid:$0.00"
        )
    }

    /// Switch active workspace tab and record explicit user choice.
    pub const fn select_tab(&mut self, tab: WorkspaceTab) {
        self.tab = tab;
        self.tab_selection = TabSelection::Explicit;
    }

    /// Stage one explicit user-confirmed Story 1-3 action without dispatching anything yet.
    pub fn request_confirmation(&mut self, action: PendingAction) {
        self.last_error = None;
        self.pending_confirmation = Some(action);
    }

    /// Discard any staged confirmation without dispatching commands.
    pub fn cancel_confirmation(&mut self) {
        self.pending_confirmation = None;
    }

    fn queue_excerpt(&mut self, recording_id: String, start_us: u64, end_us: u64, seq: u32) {
        if self.active_listen.is_some() || start_us >= end_us {
            return;
        }
        let listen_id = format!("{}-clip-{seq}", self.client_id);
        self.active_listen = Some((
            listen_id.clone(),
            format!(
                "{recording_id}   /   {}",
                crate::timeline::timestamp(start_us)
            ),
        ));
        self.pending_commands.push(DesktopCommand::PlayExcerpt {
            listen_id,
            recording_id,
            start_us,
            end_us,
        });
    }

    /// Confirm and enqueue the staged action onto `pending_commands`.
    pub fn confirm_pending_action(&mut self) {
        let Some(action) = self.pending_confirmation.take() else {
            return;
        };
        let seq = self.next_session_seq;
        self.next_session_seq = self.next_session_seq.saturating_add(1);
        match action {
            PendingAction::News(change) => self
                .pending_commands
                .push(DesktopCommand::ChangeNews(change)),
            PendingAction::InitLibrary => {
                self.pending_commands.push(DesktopCommand::InitLocalLibrary);
            }
            PendingAction::StartService => {
                self.pending_commands
                    .push(DesktopCommand::StartLocalService);
            }
            PendingAction::RefreshDirectory => {
                let request = RefreshRequest {
                    filter: self.build_station_filter(),
                    limit: 32,
                    offset: 0,
                    mirror: None,
                    network: NetworkScope::PublicInternet {},
                };
                self.pending_commands
                    .push(DesktopCommand::RefreshDirectory { request });
            }
            PendingAction::PlayStation {
                station_id,
                station_name,
            } => {
                if self.active_listen.is_some() {
                    return;
                }
                let listen_id = format!("{}-live-{seq}", self.client_id);
                self.active_listen = Some((listen_id.clone(), station_name));
                self.pending_commands
                    .push(DesktopCommand::StartStationListen {
                        source_revision: format!("station-{station_id}:v1"),
                        listen_id,
                        station_id,
                    });
            }
            PendingAction::PlayFinding {
                monitor,
                finding,
                start_us,
                end_us,
                ..
            } => {
                if self.active_listen.is_some() || start_us >= end_us {
                    return;
                }
                let listen_id = format!("{}-cue-{seq}", self.client_id);
                self.active_listen = Some((listen_id.clone(), format!("{monitor} / {finding}")));
                self.pending_commands.push(DesktopCommand::PlayFinding {
                    listen_id,
                    monitor,
                    finding,
                });
            }
            PendingAction::PlayExcerpt {
                recording_id,
                start_us,
                end_us,
            } => self.queue_excerpt(recording_id, start_us, end_us, seq),
            PendingAction::StopListen { listen_id } => {
                self.pending_commands
                    .push(DesktopCommand::StopListen { listen_id });
            }
            PendingAction::StartRecording {
                station_id,
                duration_seconds,
                retention,
                ..
            } => {
                self.pending_commands
                    .push(DesktopCommand::StartStationRecording {
                        source_revision: format!("station-{station_id}:v1"),
                        recording_id: format!("desk-rec-{}-{seq}", self.utc_unix_seconds.max(0)),
                        station_id,
                        duration_seconds,
                        maximum_bytes: 64 * 1024 * 1024,
                        retention,
                    });
            }
            PendingAction::StopRecording { recording_id } => {
                self.pending_commands
                    .push(DesktopCommand::StopRecording { recording_id });
            }
        }
    }

    /// Count durable publications in the current page that occurred after `seen_changes_cursor`.
    #[must_use]
    pub fn unseen_changes_count(&self) -> usize {
        let Some(page) = &self.recent_changes else {
            return 0;
        };
        let Some(seen) = &self.seen_changes_cursor else {
            return page.entries.len();
        };
        let Some((seen_epoch, seen_seq_raw)) = seen.split_once(':') else {
            return page.entries.len();
        };
        if seen_epoch != page.log_epoch {
            return page.entries.len();
        }
        let Ok(seen_seq) = seen_seq_raw.parse::<u64>() else {
            return page.entries.len();
        };
        page.entries.iter().filter(|e| e.seq > seen_seq).count()
    }

    /// Mark all currently loaded publication changes as seen in this window session.
    pub fn mark_changes_seen(&mut self) {
        if let Some(page) = &self.recent_changes {
            self.seen_changes_cursor = Some(page.latest_cursor.clone());
        }
    }

    /// Build the exact validated [`StationFilter`] corresponding to current desk controls.
    #[must_use]
    pub fn build_station_filter(&self) -> StationFilter {
        let near = self.selected_place.as_ref().and_then(|place| {
            GeoRadiusFilter::from_degrees(
                place.latitude,
                place.longitude,
                self.radius_km.clamp(1, 20_000),
                Some(place.id.clone()),
                Some(places::VERSION.to_owned()),
            )
            .ok()
        });
        StationFilter {
            name: self.name_query.trim().to_owned(),
            country: self
                .selected_country
                .as_ref()
                .map_or_else(String::new, |country| country.code.clone()),
            language: self.language_query.trim().to_owned(),
            tag: self.tag_query.trim().to_owned(),
            healthy_only: self.healthy_only,
            near,
        }
    }

    /// Queue a full refresh of workspace summary, stations, recordings, monitors, claims,
    /// tasks, schedules, and redacted diagnostics.
    pub fn queue_refresh_all(&mut self) {
        let generation = self.start_station_request();
        self.station_after = None;
        self.station_cursor_history.clear();
        self.pending_commands.push(DesktopCommand::RefreshAll {
            filter: self.build_station_filter(),
            favorites_only: self.favorites_only,
            generation,
        });
    }

    /// Queue a cached station search from page 1 using the current filters (zero remote network fetch).
    ///
    /// Page 1 is required after a favorite write because that write advances the catalog revision
    /// and invalidates every cursor from the previous revision.
    pub fn queue_station_search(&mut self) {
        let generation = self.start_station_request();
        self.station_after = None;
        self.station_cursor_history.clear();
        self.pending_commands.push(DesktopCommand::SearchStations {
            filter: self.build_station_filter(),
            favorites_only: self.favorites_only,
            after: None,
            generation,
        });
    }

    /// Advance to the next cached station page if the current page reported a cursor.
    pub fn next_station_page(&mut self) {
        let Some(next) = self
            .station_page
            .as_ref()
            .and_then(|page| page.next_after.clone())
        else {
            return;
        };
        if self.station_after.as_deref() == Some(next.as_str()) {
            return;
        }
        let generation = self.start_station_request();
        let previous = self.station_after.replace(next.clone());
        self.station_cursor_history.push(previous);
        self.pending_commands.push(DesktopCommand::SearchStations {
            filter: self.build_station_filter(),
            favorites_only: self.favorites_only,
            after: Some(next),
            generation,
        });
    }

    /// Return to the previous cached station page in cursor history.
    pub fn prev_station_page(&mut self) {
        if self.station_cursor_history.is_empty() {
            return;
        }
        let generation = self.start_station_request();
        let Some(previous) = self.station_cursor_history.pop() else {
            return;
        };
        self.station_after.clone_from(&previous);
        self.pending_commands.push(DesktopCommand::SearchStations {
            filter: self.build_station_filter(),
            favorites_only: self.favorites_only,
            after: previous,
            generation,
        });
    }

    /// Toggle favorite status on the currently selected cached station.
    pub fn toggle_selected_favorite(&mut self) {
        let Some(id) = self.selected_station_id.clone() else {
            self.last_error = Some("Select a cached station first.".into());
            return;
        };
        let currently_favorite = self
            .station_page
            .as_ref()
            .is_some_and(|page| page.favorite_ids.contains(&id));
        self.last_error = None;
        self.pending_commands.push(DesktopCommand::SetFavorite {
            id,
            favorite: !currently_favorite,
        });
        self.queue_station_search();
    }

    /// Record that the background queue did not accept `command`.
    pub fn note_unsent_command(&mut self, command: &DesktopCommand) {
        if matches!(
            command,
            DesktopCommand::PlayExcerpt { .. }
                | DesktopCommand::PlayFinding { .. }
                | DesktopCommand::StartStationListen { .. }
        ) {
            self.active_listen = None;
        }
        match command {
            DesktopCommand::ReadFindings { generation, .. }
            | DesktopCommand::CompareSources(crate::signals::compare::Query {
                generation, ..
            }) => self
                .signals
                .comparison
                .finish(*generation, Err("Queue busy. Retry the comparison.".into())),
            DesktopCommand::RefreshAll { generation, .. }
            | DesktopCommand::SearchStations { generation, .. } => {
                self.fail_station_load(
                    "The desktop command queue is full. Retry the station search.".into(),
                    *generation,
                );
            }
            _ => {
                self.last_error =
                    Some("The desktop command queue is full. Retry the action.".into());
            }
        }
    }

    /// Queue loading one transcript revision, optional translation target, and revision dependencies.
    pub fn queue_load_transcript(&mut self) {
        let id = self.reader.transcript_id_input.trim().to_owned();
        if id.is_empty() {
            self.last_error = Some("Enter a transcript/analysis ID to open.".into());
            return;
        }
        let rev_raw = self.reader.revision_input.trim();
        let revision = if rev_raw.is_empty() {
            None
        } else if let Ok(parsed) = rev_raw.parse::<i64>() {
            Some(parsed)
        } else {
            self.last_error = Some("Transcript revision must be a positive integer.".into());
            return;
        };
        let target_trimmed = self.reader.target_input.trim();
        let target = (!target_trimmed.is_empty()).then(|| target_trimmed.to_owned());
        self.last_error = None;
        self.reader.archive_first = false;
        self.pending_commands.push(DesktopCommand::LoadTranscript {
            id,
            revision,
            target,
        });
    }

    /// Queue dependent translations, findings, briefings, and claims for the Reader revision field.
    pub fn queue_load_dependencies(&mut self) {
        let id = self.reader.transcript_id_input.trim().to_owned();
        if id.is_empty() {
            self.last_error = Some("Enter a transcript/analysis ID to open.".into());
            return;
        }
        let rev_raw = self.reader.revision_input.trim();
        let transcript_revision = if rev_raw.is_empty() {
            None
        } else if let Ok(parsed) = rev_raw.parse::<i64>() {
            Some(parsed)
        } else {
            self.last_error = Some("Transcript revision must be a positive integer.".into());
            return;
        };
        self.last_error = None;
        self.pending_commands
            .push(DesktopCommand::LoadDependencies {
                id,
                transcript_revision,
            });
    }

    /// Queue a bounded literal archive search using the Reader search fields.
    pub fn queue_archive_search(&mut self) {
        self.reader.archive_generation = self.reader.archive_generation.wrapping_add(1);
        self.reader.archive_page = None;
        let term = self.reader.archive_term.trim();
        if term.is_empty() {
            self.last_error = Some("Enter a literal search term for archive search.".into());
            return;
        }
        let mut query = ArchiveQuery::new(term);
        query.fields = self.reader.archive_fields;
        query.revisions = self.reader.archive_revisions;
        let lang = self.reader.archive_language.trim();
        if !lang.is_empty() {
            query.language = Some(lang.to_owned());
        }
        let target = self.reader.archive_target.trim();
        if !target.is_empty() {
            query.target = Some(target.to_owned());
        }
        match query.validate() {
            Ok(valid) => {
                self.last_error = None;
                self.reader.archive_first = true;
                self.pending_commands.push(DesktopCommand::SearchArchive {
                    generation: self.reader.archive_generation,
                    query: valid,
                });
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
    }

    /// Queue Operation 46 cue-level comparison between two transcript or translation revisions.
    pub fn queue_compare_revisions(&mut self) {
        let id = self.reader.transcript_id_input.trim().to_owned();
        if id.is_empty() {
            self.last_error = Some("Enter a transcript/analysis ID to compare revisions.".into());
            return;
        }
        let Ok(left_revision) = self.reader.diff_left_input.trim().parse::<i64>() else {
            self.last_error = Some("Left revision must be a positive integer.".into());
            return;
        };
        let Ok(right_revision) = self.reader.diff_right_input.trim().parse::<i64>() else {
            self.last_error = Some("Right revision must be a positive integer.".into());
            return;
        };
        let transcript_revision = if self.reader.diff_transcript_rev_input.trim().is_empty() {
            None
        } else if let Ok(rev) = self.reader.diff_transcript_rev_input.trim().parse::<i64>() {
            Some(rev)
        } else {
            self.last_error = Some("Translation base transcript revision must be numeric.".into());
            return;
        };
        let target_raw = self.reader.diff_target_input.trim();
        let target = (!target_raw.is_empty()).then(|| target_raw.to_owned());
        self.last_error = None;
        self.pending_commands
            .push(DesktopCommand::CompareRevisions {
                id,
                left_revision,
                right_revision,
                transcript_revision,
                target,
            });
    }

    /// Queue inspecting one watch monitor together with its recent coverage and literal matches.
    pub fn queue_inspect_monitor(&mut self, id: String) {
        self.watch.selected_monitor_id = Some(id.clone());
        let to_ms = self.utc_unix_seconds.saturating_mul(1_000).max(3_600_000);
        let span_ms = i64::from(self.watch.window_hours.clamp(1, 24 * 31)) * 3_600_000;
        let from_ms = to_ms.saturating_sub(span_ms).max(0);
        self.pending_commands
            .push(DesktopCommand::InspectMonitor { id, from_ms, to_ms });
    }

    /// Queue inspecting one stored finding on the currently selected monitor.
    pub fn queue_load_finding(&mut self) {
        let Some(monitor) = self.watch.selected_monitor_id.clone() else {
            self.last_error = Some("Select a watch monitor first.".into());
            return;
        };
        let finding = self.watch.finding_id_input.trim().to_owned();
        if finding.is_empty() {
            self.last_error = Some("Enter a finding ID to inspect.".into());
            return;
        }
        self.last_error = None;
        self.pending_commands
            .push(DesktopCommand::LoadFinding { monitor, finding });
    }

    /// Queue inspecting one frozen coverage-first briefing on the currently selected monitor.
    pub fn queue_load_briefing(&mut self) {
        let Some(monitor) = self.watch.selected_monitor_id.clone() else {
            self.last_error = Some("Select a watch monitor first.".into());
            return;
        };
        let briefing = self.watch.briefing_id_input.trim().to_owned();
        if briefing.is_empty() {
            self.last_error = Some("Enter a briefing ID to inspect.".into());
            return;
        }
        self.last_error = None;
        self.pending_commands
            .push(DesktopCommand::LoadBriefing { monitor, briefing });
    }

    /// Queue offline verification of a redacted provenance report bundle directory.
    pub fn queue_verify_report_bundle(&mut self) {
        let path = self.tasks.bundle_path_input.trim().to_owned();
        if path.is_empty() {
            self.last_error = Some("Enter a local report bundle directory path to verify.".into());
            return;
        }
        self.last_error = None;
        self.pending_commands
            .push(DesktopCommand::VerifyReportBundle { path });
    }

    /// Jump directly from a transcript cue, archive hit, monitor match, finding, or claim
    /// sighting into the Radio DVR workstation at the exact cited `start_us`.
    pub fn jump_to_dvr_citation(&mut self, recording_id: &str, start_us: u64) {
        self.tab = WorkspaceTab::RadioDvr;
        self.select_recording(Some(recording_id.to_owned()));
        self.range_start_us = Some(start_us);
        if let Some(existing) = self
            .playback_sessions
            .iter()
            .find(|s| s.recording_id == recording_id && s.state != "closed")
            .map(|s| s.id.clone())
        {
            self.active_session_id = Some(existing.clone());
            self.pending_commands.push(DesktopCommand::PlaybackSeek {
                session_id: existing,
                seek_us: start_us,
            });
            self.status_banner = Some(format!(
                "Seeking isolated desktop playback on {recording_id} to {:.1}s.",
                crate::timeline::micros_to_secs(start_us)
            ));
        } else {
            self.attach_selected_recording();
            self.status_banner = Some(format!(
                "Attaching desktop playback on {recording_id} to jump to {:.1}s.",
                crate::timeline::micros_to_secs(start_us)
            ));
        }
    }

    /// Refresh offline 257-territory country lookup matches from bundled CLDR reference data.
    pub fn refresh_offline_countries(&mut self) {
        if let Ok(page) = countries::page(&self.country_query, "en", None) {
            self.country_matches = page.entries;
        }
    }

    /// Refresh offline 2,639-place `GeoNames` lookup matches bounded by optional selected country.
    pub fn refresh_offline_places(&mut self) {
        let country_code = self
            .selected_country
            .as_ref()
            .map_or("", |country| country.code.as_str());
        if let Ok(page) = places::page(&self.place_query, country_code, "en", None) {
            self.place_matches = page.entries;
        }
    }

    /// Select an offline country filter and update dependent offline place matches.
    pub fn select_country(&mut self, country: Option<Country>) {
        self.signals.comparison.reset();
        self.signals.region = None;
        self.signals.outlet = None;
        self.selected_country = country;
        self.selected_place = None;
        self.refresh_offline_places();
        self.queue_station_search();
    }

    /// Select an offline `GeoNames` place, focus the globe there, and apply radius search.
    pub fn select_place(&mut self, place: Option<Place>) {
        if let Some(chosen) = &place {
            self.camera.focus(chosen.longitude, chosen.latitude);
        }
        self.signals.comparison.reset();
        self.signals.region = None;
        self.signals.outlet = None;
        self.selected_place = place;
        self.queue_station_search();
    }

    /// Build [`MapStationPin`] markers for all cached stations that carry directory coordinates.
    #[must_use]
    pub fn map_pins(&self) -> Vec<MapStationPin> {
        let Some(page) = &self.station_page else {
            return Vec::new();
        };
        page.entries
            .iter()
            .filter_map(|station| {
                let lat = station.latitude?;
                let lon = station.longitude?;
                Some(MapStationPin {
                    id: station.id.clone(),
                    name: station.name.clone(),
                    lon,
                    lat,
                    selected: self.selected_station_id.as_deref() == Some(station.id.as_str()),
                    favorite: page.favorite_ids.contains(&station.id),
                    source: PinSource::RadioDirectory,
                    freshness: classify_freshness(
                        (station.observed_ms > 0).then_some(station.observed_ms),
                        self.utc_unix_seconds,
                    ),
                })
            })
            .collect()
    }

    /// Currently inspected station from the cached search page.
    #[must_use]
    pub fn selected_station(&self) -> Option<&Station> {
        let id = self.selected_station_id.as_deref()?;
        self.station_page
            .as_ref()?
            .entries
            .iter()
            .find(|station| station.id == id)
    }

    /// Currently selected recording in the Radio DVR workstation.
    #[must_use]
    pub fn selected_recording(&self) -> Option<&Recording> {
        let id = self.selected_recording_id.as_deref()?;
        self.recordings.iter().find(|rec| rec.id == id)
    }

    /// Currently active desktop-owned playback session (if attached to the selected recording).
    #[must_use]
    pub fn active_playback(&self) -> Option<&PlaybackView> {
        let selected_rec = self.selected_recording_id.as_deref();
        if let Some(active_id) = self.active_session_id.as_deref()
            && let Some(found) = self.playback_sessions.iter().find(|session| {
                session.id == active_id
                    && session.state != "closed"
                    && selected_rec.is_none_or(|rec_id| session.recording_id == rec_id)
            })
        {
            return Some(found);
        }
        let rec_id = selected_rec?;
        self.playback_sessions
            .iter()
            .find(|session| session.recording_id == rec_id && session.state != "closed")
    }

    /// Allocate a unique client-scoped playback session ID and queue `PlaybackAttach`.
    pub fn attach_selected_recording(&mut self) {
        let Some(recording_id) = self.selected_recording_id.clone() else {
            self.last_error = Some("Select a published recording first.".into());
            return;
        };
        let seq = self.next_session_seq;
        self.next_session_seq = self.next_session_seq.saturating_add(1);
        let session_id = format!("{}-s{seq}", self.client_id);
        self.pending_seek_us = self.range_start_us.map(|start| (session_id.clone(), start));
        self.pending_commands.push(DesktopCommand::PlaybackAttach {
            session_id,
            recording_id,
        });
    }

    /// Queue pause on the active client-owned playback session.
    pub fn pause_active_playback(&mut self) {
        if let Some(session_id) = self.active_playback().map(|view| view.id.clone()) {
            self.pending_commands
                .push(DesktopCommand::PlaybackPause { session_id });
        }
    }

    /// Queue seek on the active client-owned playback session.
    pub fn seek_active_playback(&mut self, seek_us: u64) {
        if let Some(session_id) = self.active_playback().map(|view| view.id.clone()) {
            self.pending_commands.push(DesktopCommand::PlaybackSeek {
                session_id,
                seek_us,
            });
        }
    }

    /// Queue relative delta seek (`+/- 10s`) on the active client-owned playback session.
    pub fn seek_relative_us(&mut self, delta_us: i64) {
        let Some(play) = self.active_playback() else {
            return;
        };
        let next_us = if delta_us < 0 {
            play.playhead_us.saturating_sub(delta_us.unsigned_abs())
        } else {
            play.playhead_us.saturating_add(delta_us.unsigned_abs())
        };
        self.seek_active_playback(next_us);
    }

    /// Queue parking on the live sealed edge of the active playback session.
    pub fn park_live_active_playback(&mut self) {
        if let Some(session_id) = self.active_playback().map(|view| view.id.clone()) {
            self.pending_commands
                .push(DesktopCommand::PlaybackLive { session_id });
        }
    }

    /// Queue detaching only this desktop client's active playback session.
    pub fn detach_active_playback(&mut self) {
        if let Some(session_id) = self.active_playback().map(|view| view.id.clone()) {
            self.pending_commands
                .push(DesktopCommand::PlaybackDetach { session_id });
        }
    }

    /// Drain queued commands to dispatch over the async bridge.
    pub fn take_commands(&mut self) -> Vec<DesktopCommand> {
        std::mem::take(&mut self.pending_commands)
    }

    /// Apply one asynchronous [`BackendEvent`] to the desktop model cleanly.
    pub fn apply_event(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::Compared { generation, result } => {
                self.signals.comparison.finish(generation, result);
            }
            BackendEvent::NewsLoaded(result) => match result {
                Ok(library) => {
                    self.signals.library = library;
                    self.signals.error = None;
                }
                Err(message) => self.signals.error = Some(message),
            },
            BackendEvent::CitationSaved(id) => {
                self.status_banner = Some(format!(
                    "Saved {id}. Open Saved findings in Compare to review."
                ));
            }
            BackendEvent::NewsChanged(added) => self.news_changed(added),
            BackendEvent::WorkspaceLoaded(summary) => self.apply_workspace_loaded(*summary),
            BackendEvent::ChangesLoaded(page) => {
                self.recent_changes = Some(*page);
            }
            BackendEvent::ListenEnded { id, error } => {
                if self
                    .active_listen
                    .as_ref()
                    .is_some_and(|(current, _)| *current == id)
                {
                    self.active_listen = None;
                    if let Some(message) = error {
                        self.last_error = Some(message);
                    }
                }
            }
            BackendEvent::DirectoryRefreshed(status) => {
                self.last_refresh = Some(*status);
                self.queue_station_search();
            }
            BackendEvent::LocalLifecycleCompleted {
                library_exists,
                notice,
            } => {
                self.library_presence = if library_exists {
                    LibraryPresence::Present
                } else {
                    LibraryPresence::Missing
                };
                self.status_banner = Some(notice);
                self.last_error = None;
                if library_exists {
                    self.queue_refresh_all();
                }
            }
            BackendEvent::StationsLoaded { page, generation } => {
                self.apply_stations_loaded(*page, generation);
            }
            BackendEvent::StationsFailed {
                message,
                generation,
            } => {
                self.fail_station_load(message, generation);
            }
            BackendEvent::RecordingsLoaded(page) => self.apply_recordings_loaded(*page),
            BackendEvent::PlaybackUpdated(view) => self.apply_playback_updated(&view),
            BackendEvent::PlaybackSessionsLoaded(sessions) => {
                self.playback_sessions = sessions;
            }
            BackendEvent::TranscriptLoaded { .. }
            | BackendEvent::ArchiveSearchLoaded { .. }
            | BackendEvent::RevisionComparisonLoaded(_)
            | BackendEvent::RevisionDependenciesLoaded(_) => self.apply_reader_event(event),
            BackendEvent::MonitorListLoaded(_)
            | BackendEvent::MonitorDetailLoaded { .. }
            | BackendEvent::FindingLoaded(_)
            | BackendEvent::BriefingLoaded(_)
            | BackendEvent::ClaimListLoaded(_)
            | BackendEvent::ClaimLoaded(_) => self.apply_watch_event(event),
            BackendEvent::TaskListLoaded(_)
            | BackendEvent::TaskDetailLoaded { .. }
            | BackendEvent::PlannerProfilesLoaded(_)
            | BackendEvent::TaskPlanLoaded(_)
            | BackendEvent::SchedulesLoaded(_)
            | BackendEvent::ReportBundleVerified(_) => self.apply_tasks_event(event),
            BackendEvent::DiagnosticsLoaded(page) => {
                self.system.diagnostics = Some(*page);
            }
            BackendEvent::ServiceEvents(update) => self.apply_service_event_update(update),
            BackendEvent::MeterUpdated(frame) => {
                self.meter = frame;
            }
            BackendEvent::Notice(message) => {
                self.status_banner = Some(message);
            }
            BackendEvent::Error(message) => {
                self.last_error = Some(message);
            }
        }
    }

    fn news_changed(&mut self, added: bool) {
        self.status_banner = Some(
            if added {
                "Outlet saved. Use Fetch news to contact it."
            } else {
                "Refresh requested. Reload the library after the service finishes."
            }
            .into(),
        );
    }

    fn apply_reader_event(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::TranscriptLoaded {
                transcript,
                translation,
                dependencies,
            } => {
                self.reader
                    .transcript_id_input
                    .clone_from(&transcript.transcript.id);
                self.reader.transcript = Some(*transcript);
                self.reader.translation = translation.map(|boxed| *boxed);
                self.reader.dependencies = dependencies.map(|boxed| *boxed);
                self.last_error = None;
            }
            BackendEvent::ArchiveSearchLoaded { generation, result }
                if generation == self.reader.archive_generation =>
            {
                match result {
                    Ok(page) => {
                        self.reader.archive_page = Some(*page);
                        self.last_error = None;
                    }
                    Err(message) => self.last_error = Some(message),
                }
            }
            BackendEvent::RevisionComparisonLoaded(diff) => {
                self.reader.comparison = Some(*diff);
                self.last_error = None;
            }
            BackendEvent::RevisionDependenciesLoaded(deps) => {
                self.reader.dependencies = Some(*deps);
                self.last_error = None;
            }
            _ => {}
        }
    }

    fn apply_watch_event(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::MonitorListLoaded(ids) => {
                self.watch.monitor_ids = ids;
                if self.watch.selected_monitor_id.is_none()
                    && let Some(first) = self.watch.monitor_ids.first().cloned()
                {
                    self.queue_inspect_monitor(first);
                }
            }
            BackendEvent::MonitorDetailLoaded {
                monitor,
                coverage,
                matches,
            } => {
                self.watch.selected_monitor_id = Some(monitor.id.clone());
                self.watch.monitor = Some(*monitor);
                self.watch.coverage = coverage.map(|boxed| *boxed);
                self.watch.matches = matches.map(|boxed| *boxed);
                self.last_error = None;
            }
            BackendEvent::FindingLoaded(finding) => {
                self.watch.finding = Some(*finding);
                self.last_error = None;
            }
            BackendEvent::BriefingLoaded(briefing) => {
                self.watch.briefing = Some(*briefing);
                self.last_error = None;
            }
            BackendEvent::ClaimListLoaded(ids) => {
                self.watch.claim_ids = ids;
                if self.watch.selected_claim_id.is_none()
                    && let Some(first) = self.watch.claim_ids.first().cloned()
                {
                    self.watch.selected_claim_id = Some(first.clone());
                    self.pending_commands
                        .push(DesktopCommand::InspectClaim { id: first });
                }
            }
            BackendEvent::ClaimLoaded(claim) => {
                self.watch.selected_claim_id = Some(claim.id.clone());
                self.watch.claim = Some(*claim);
                self.last_error = None;
            }
            _ => {}
        }
    }

    fn apply_tasks_event(&mut self, event: BackendEvent) {
        match event {
            BackendEvent::TaskListLoaded(ids) => {
                self.tasks.task_ids = ids;
                if self.tasks.selected_task_id.is_none()
                    && let Some(first) = self.tasks.task_ids.first().cloned()
                {
                    self.tasks.selected_task_id = Some(first.clone());
                    self.pending_commands
                        .push(DesktopCommand::InspectTask { id: first });
                }
            }
            BackendEvent::TaskDetailLoaded { task, evidence } => {
                self.tasks.selected_task_id = Some(task.id.clone());
                self.tasks.task = Some(*task);
                self.tasks.evidence = evidence.map(|boxed| *boxed);
                self.last_error = None;
            }
            BackendEvent::PlannerProfilesLoaded(profiles) => {
                self.tasks.planner_profiles = profiles;
            }
            BackendEvent::TaskPlanLoaded(plan) => {
                self.tasks.task_plan = Some(*plan);
                self.last_error = None;
            }
            BackendEvent::SchedulesLoaded(page) => {
                self.tasks.schedules = Some(*page);
            }
            BackendEvent::ReportBundleVerified(result) => {
                self.tasks.verified_bundle = Some(result.map(|boxed| *boxed));
            }
            _ => {}
        }
    }

    fn apply_workspace_loaded(&mut self, summary: WorkspaceSummary) {
        self.library_presence = LibraryPresence::Present;
        self.connection = ConnectionState::Connected {
            event_cursor: summary.event_cursor,
            event_epoch: summary.event_epoch,
            service_pid: summary.service.as_ref().map(|svc| svc.process_id),
            uptime_seconds: summary.service.as_ref().map(|svc| svc.uptime_seconds),
        };
        self.playback_sessions
            .clone_from(&summary.my_playback_sessions);
        if self.active_session_id.is_none() {
            self.active_session_id = summary
                .my_playback_sessions
                .first()
                .map(|view| view.id.clone());
        }
        self.workspace = Some(summary);
        self.last_error = None;
        self.status_banner = None;
    }

    /// Move within the visible directory page without opening a stream or fetching data.
    pub(crate) fn step_station(&mut self, forward: bool) {
        let Some(page) = &self.station_page else {
            return;
        };
        let last = page.entries.len().saturating_sub(1);
        let current = page
            .entries
            .iter()
            .position(|station| Some(station.id.as_str()) == self.selected_station_id.as_deref());
        let index = match (current, forward) {
            (Some(index), true) => index.saturating_add(1).min(last),
            (Some(index), false) => index.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        if let Some(station) = page.entries.get(index) {
            self.selected_station_id = Some(station.id.clone());
            if let (Some(lon), Some(lat)) = (station.longitude, station.latitude) {
                self.camera.focus(lon, lat);
            }
        }
    }

    fn apply_stations_loaded(&mut self, page: OrderedStationPage, generation: u64) {
        if !self.accept_station_generation(generation) {
            return;
        }
        self.station_cursor_checkpoint = None;
        self.last_error = None;
        if self
            .selected_station_id
            .as_deref()
            .is_some_and(|id| !page.entries.iter().any(|station| station.id == id))
        {
            self.selected_station_id = None;
        }
        if self.selected_station_id.is_none() {
            self.selected_station_id = page.entries.first().map(|s| s.id.clone());
        }
        if self.tab_selection == TabSelection::Auto
            && self.tab == WorkspaceTab::Home
            && !page.entries.is_empty()
        {
            self.tab = WorkspaceTab::WorldDesk;
        }
        self.station_page = Some(page);
    }

    fn fail_station_load(&mut self, message: String, generation: u64) {
        if !self.accept_station_generation(generation) {
            return;
        }
        if let Some((after, history)) = self.station_cursor_checkpoint.take() {
            self.station_after = after;
            self.station_cursor_history = history;
        }
        self.last_error = Some(message);
    }

    /// Reset every directory filter in one local search, preserving the camera.
    pub fn clear_station_filters(&mut self) {
        self.name_query.clear();
        self.language_query.clear();
        self.tag_query.clear();
        self.country_query.clear();
        self.place_query.clear();
        self.favorites_only = false;
        self.healthy_only = false;
        self.refresh_offline_countries();
        self.select_country(None);
    }
    fn start_station_request(&mut self) -> u64 {
        if self.station_cursor_checkpoint.is_none() {
            self.station_cursor_checkpoint = Some((
                self.station_after.clone(),
                self.station_cursor_history.clone(),
            ));
        }
        self.station_load_generation = self.station_load_generation.wrapping_add(1);
        self.station_load_generation
    }

    /// Whether a cached station page request is still in flight.
    ///
    /// The cursor checkpoint exists only until the newest request settles, so the
    /// sidebar can avoid presenting the previous page as the page just requested.
    #[must_use]
    pub const fn stations_loading(&self) -> bool {
        self.station_cursor_checkpoint.is_some()
    }

    const fn accept_station_generation(&self, generation: u64) -> bool {
        generation == self.station_load_generation
    }

    pub fn select_recording(&mut self, id: Option<String>) {
        self.active_session_id = self
            .playback_sessions
            .iter()
            .find(|s| Some(&s.recording_id) == id.as_ref() && s.state != "closed")
            .map(|s| s.id.clone());
        self.selected_recording_id = id;
        self.range_start_us = None;
        self.pending_seek_us = None;
    }

    pub fn select_offset(&mut self, start: u64) {
        self.range_start_us = Some(start);
        if let Some((_, time)) = &mut self.pending_seek_us {
            *time = start;
        }
        if self.active_playback().is_some() {
            self.seek_active_playback(start);
        }
    }

    fn apply_recordings_loaded(&mut self, page: RecordingPage) {
        self.recordings = page.entries;
        if self
            .selected_recording_id
            .as_deref()
            .is_some_and(|id| !self.recordings.iter().any(|rec| rec.id == id))
        {
            self.selected_recording_id = None;
        }
        if self.selected_recording_id.is_none() {
            self.select_recording(self.recordings.first().map(|rec| rec.id.clone()));
        }
    }

    fn apply_playback_updated(&mut self, view: &PlaybackView) {
        if view.state == "closed" {
            self.playback_sessions.retain(|s| s.id != view.id);
            if self.active_session_id.as_deref() == Some(view.id.as_str()) {
                self.active_session_id = None;
            }
            self.status_banner = Some(format!("Detached playback session {}.", view.id));
        } else {
            if let Some(existing) = self.playback_sessions.iter_mut().find(|s| s.id == view.id) {
                existing.clone_from(view);
            } else {
                self.playback_sessions.push(view.clone());
            }
            if self
                .selected_recording_id
                .as_ref()
                .is_none_or(|id| id == &view.recording_id)
            {
                self.active_session_id = Some(view.id.clone());
            }
            if let Some((target_session, seek_us)) = self.pending_seek_us.clone()
                && target_session == view.id
                && self.selected_recording_id.as_ref() == Some(&view.recording_id)
            {
                self.pending_seek_us = None;
                self.pending_commands.push(DesktopCommand::PlaybackSeek {
                    session_id: view.id.clone(),
                    seek_us,
                });
            }
            self.status_banner = Some(format!(
                "Playback {} ({}) at {:.1}s.",
                view.id,
                view.state,
                crate::timeline::micros_to_secs(view.playhead_us)
            ));
        }
        self.last_error = None;
    }

    /// Refresh the live UTC clock used for the day/night terminator and monitor windows.
    pub fn tick_clock(&mut self) {
        self.utc_unix_seconds = current_unix_seconds();
    }

    fn ensure_connected_cursor(&mut self, latest_cursor: u64) {
        if let ConnectionState::Connected { event_cursor, .. } = &mut self.connection {
            *event_cursor = latest_cursor;
            return;
        }
        if matches!(self.connection, ConnectionState::Resyncing) {
            return;
        }
        self.connection = ConnectionState::Connected {
            event_cursor: latest_cursor,
            event_epoch: None,
            service_pid: None,
            uptime_seconds: None,
        };
        self.last_error = None;
        self.status_banner = None;
        self.queue_refresh_all();
    }

    fn apply_service_event_update(&mut self, update: EventUpdate) {
        match update {
            EventUpdate::Events {
                events,
                latest_cursor,
            } => {
                self.ensure_connected_cursor(latest_cursor);
                let mut refresh_recordings = false;
                let mut refresh_stations = false;
                let mut refresh_playback = false;
                let mut refresh_watch = false;
                let mut refresh_tasks = false;
                for event in events {
                    self.display.receive(event.kind, self.utc_unix_seconds);
                    match event.kind {
                        ServiceEventKind::CaptureChanged | ServiceEventKind::SegmentSealed => {
                            refresh_recordings = true;
                        }
                        ServiceEventKind::DirectoryChanged | ServiceEventKind::SourceChanged => {
                            refresh_stations = true;
                        }
                        ServiceEventKind::PlaybackChanged => {
                            refresh_playback = true;
                        }
                        ServiceEventKind::MonitorChanged | ServiceEventKind::ClaimChanged => {
                            refresh_watch = true;
                        }
                        ServiceEventKind::TaskChanged | ServiceEventKind::ScheduleChanged => {
                            refresh_tasks = true;
                        }
                        ServiceEventKind::AnalysisChanged => {
                            self.pending_commands.push(DesktopCommand::RefreshChanges);
                        }
                        ServiceEventKind::ServiceStopping => {
                            self.connection = ConnectionState::ServiceStopping;
                        }
                        _ => {}
                    }
                }
                if refresh_watch || refresh_tasks {
                    self.pending_commands.push(DesktopCommand::RefreshChanges);
                }
                if refresh_recordings {
                    self.pending_commands
                        .push(DesktopCommand::RefreshRecordings);
                }
                if refresh_stations {
                    self.queue_station_search();
                }
                if refresh_playback {
                    self.pending_commands
                        .push(DesktopCommand::RefreshPlaybackSessions);
                }
                if refresh_watch {
                    self.pending_commands
                        .push(DesktopCommand::RefreshMonitorsAndClaims);
                }
                if refresh_tasks {
                    self.pending_commands
                        .push(DesktopCommand::RefreshTasksAndSchedules);
                }
            }
            EventUpdate::ResyncRequired { .. } => {
                self.display.clear_events();
                self.connection = ConnectionState::Resyncing;
                self.status_banner = Some(
                    "Event cursor gap or service restart detected; resyncing snapshot.".into(),
                );
                self.queue_refresh_all();
            }
            EventUpdate::Idle { latest_cursor } => {
                self.ensure_connected_cursor(latest_cursor);
            }
            EventUpdate::ServiceStopping => {
                self.connection = ConnectionState::ServiceStopping;
                self.status_banner =
                    Some("sigy-service is stopping; playback meter reset to silent.".into());
                self.meter = MeterFrame::silent(self.meter.sequence.saturating_add(1));
            }
            EventUpdate::Disconnected(reason) => {
                self.connection = ConnectionState::Disconnected(reason);
                self.meter = MeterFrame::silent(self.meter.sequence.saturating_add(1));
            }
        }
    }
}

fn current_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigy_client::ServiceEvent;
    use sigy_service::discovery::ordered::DirectoryCatalog;

    #[test]
    fn offline_country_and_place_selection_builds_valid_radius_filter() {
        let mut model = DesktopModel::new(
            "desktop-test".into(),
            "/tmp/sigy-test".into(),
            ThemeMode::System,
        );
        assert_ne!(model.country_matches.len(), 0);
        assert_ne!(model.place_matches.len(), 0);
        assert!(model.system.rendered_unit.is_some());
        assert!(model.ambient_tray_summary().contains("paid:$0.00"));

        model.country_query = "Canada".into();
        model.refresh_offline_countries();
        let canada = model
            .country_matches
            .iter()
            .find(|c| c.code == "CA")
            .cloned();
        assert!(canada.is_some());
        model.select_country(canada);
        assert_eq!(model.build_station_filter().country, "CA");

        model.place_query = "Montreal".into();
        model.refresh_offline_places();
        let montreal = model.place_matches.first().cloned();
        assert!(montreal.is_some());
        model.select_place(montreal);
        let filter = model.build_station_filter();
        assert!(filter.near.is_some());
        assert!(filter.validate().is_ok());
        assert_ne!(model.take_commands().len(), 0);
    }

    #[test]
    fn clearing_filters_requests_one_unfiltered_first_page() {
        let mut model = DesktopModel::new("reset".into(), "/tmp/reset".into(), ThemeMode::System);
        model.name_query = "Radio".into();
        model.language_query = "en".into();
        model.tag_query = "talk".into();
        model.favorites_only = true;
        model.healthy_only = true;
        model.select_country(model.country_matches.first().cloned());
        model.select_place(model.place_matches.first().cloned());
        let _ = model.take_commands();
        model.clear_station_filters();
        assert_eq!(
            model.build_station_filter(),
            DesktopModel::new("new".into(), "/tmp/reset".into(), ThemeMode::System)
                .build_station_filter()
        );
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::SearchStations {
                favorites_only: false,
                after: None,
                ..
            }]
        ));
    }

    #[test]
    fn jump_to_dvr_citation_attaches_and_seeks_after_attach_update() {
        let mut model = DesktopModel::new(
            "desktop-jump".into(),
            "/tmp/sigy-jump".into(),
            ThemeMode::Dark,
        );
        model.jump_to_dvr_citation("rec-42", 12_500_000);
        assert_eq!(model.tab, WorkspaceTab::RadioDvr);
        assert_eq!(model.selected_recording_id.as_deref(), Some("rec-42"));
        let cmds = model.take_commands();
        assert!(matches!(
            cmds.as_slice(),
            [DesktopCommand::PlaybackAttach { recording_id, .. }] if recording_id == "rec-42"
        ));

        model.apply_event(BackendEvent::PlaybackUpdated(PlaybackView {
            id: "desktop-jump-s1".into(),
            client_id: Some("desktop-jump".into()),
            recording_id: "rec-42".into(),
            state: "paused".into(),
            playhead_us: 0,
            live_us: Some(30_000_000),
            earliest_us: Some(0),
            open_tail: false,
        }));
        assert_eq!(
            model.take_commands(),
            vec![DesktopCommand::PlaybackSeek {
                session_id: "desktop-jump-s1".into(),
                seek_us: 12_500_000,
            }]
        );
    }

    #[test]
    fn service_events_and_resync_trigger_targeted_refreshes_and_reset_meter_on_stop() {
        let mut model = DesktopModel::new(
            "desktop-test".into(),
            "/tmp/sigy-test".into(),
            ThemeMode::Dark,
        );
        model.connection = ConnectionState::Connected {
            event_cursor: 1,
            event_epoch: Some(1),
            service_pid: Some(42),
            uptime_seconds: Some(10),
        };
        model.meter = MeterFrame {
            sequence: 5,
            active: true,
            sample_rate_hz: 48_000,
            channels: 2,
            frames_measured: 2400,
            rms_milli: 400,
            peak_milli: 600,
            left_rms_milli: 400,
            right_rms_milli: 400,
            left_peak_milli: 600,
            right_peak_milli: 600,
            clipped_samples: 0,
        };

        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::Events {
            events: vec![
                ServiceEvent {
                    cursor: 2,
                    kind: ServiceEventKind::SegmentSealed,
                    entity_id: Some("rec-1".into()),
                    detail: None,
                },
                ServiceEvent {
                    cursor: 3,
                    kind: ServiceEventKind::MonitorChanged,
                    entity_id: Some("mon-1".into()),
                    detail: None,
                },
                ServiceEvent {
                    cursor: 4,
                    kind: ServiceEventKind::TaskChanged,
                    entity_id: Some("task-1".into()),
                    detail: None,
                },
            ],
            latest_cursor: 4,
        }));
        assert_eq!(
            model.take_commands(),
            vec![
                DesktopCommand::RefreshChanges,
                DesktopCommand::RefreshRecordings,
                DesktopCommand::RefreshMonitorsAndClaims,
                DesktopCommand::RefreshTasksAndSchedules,
            ]
        );

        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::ResyncRequired {
            earliest_cursor: 100,
            latest_cursor: 612,
            trailing_events: Vec::new(),
        }));
        assert_eq!(model.connection, ConnectionState::Resyncing);
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::RefreshAll { .. }]
        ));

        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::ServiceStopping));
        assert_eq!(model.connection, ConnectionState::ServiceStopping);
        assert!(!model.meter.active);
        assert_eq!(model.meter.rms_milli, 0);

        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::Idle {
            latest_cursor: 5,
        }));
        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::Disconnected(
            "closed".into(),
        )));
        assert!(model.ambient_tray_summary().contains("offline"));
        model.apply_event(BackendEvent::Notice("ok".into()));
        assert_eq!(model.status_banner.as_deref(), Some("ok"));
        model.apply_event(BackendEvent::Error("boom".into()));
        assert_eq!(model.last_error.as_deref(), Some("boom"));
    }

    #[test]
    fn command_builders_pagination_favorites_and_playback_controls_work() {
        let mut model = DesktopModel::new(
            "desktop-cov".into(),
            "/tmp/sigy-cov".into(),
            ThemeMode::Light,
        );
        // Validation errors fail closed with clear messages.
        model.queue_load_transcript();
        assert!(model.last_error.is_some());
        model.reader.transcript_id_input = "pin-1".into();
        model.reader.revision_input = "not-a-num".into();
        model.queue_load_transcript();
        assert!(model.last_error.is_some());
        model.reader.revision_input = "2".into();
        model.queue_load_transcript();
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::LoadTranscript { id, revision: Some(2), .. }] if id == "pin-1"
        ));
        model.reader.revision_input = "not-a-num".into();
        model.queue_load_dependencies();
        assert!(model.last_error.is_some());
        assert_eq!(model.take_commands(), Vec::new());
        model.reader.revision_input.clear();
        model.queue_load_dependencies();
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::LoadDependencies {
                transcript_revision: None,
                ..
            }]
        ));

        model.queue_archive_search();
        assert!(model.last_error.is_some());
        model.reader.archive_term = "jazz".into();
        model.reader.archive_language = "fr".into();
        model.reader.archive_target = "en".into();
        model.queue_archive_search();
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::SearchArchive { .. }]
        ));

        model.reader.diff_left_input = "bad".into();
        model.queue_compare_revisions();
        assert!(model.last_error.is_some());
        model.reader.diff_left_input = "1".into();
        model.reader.diff_right_input = "2".into();
        model.reader.diff_transcript_rev_input = "1".into();
        model.reader.diff_target_input = "en".into();
        model.queue_compare_revisions();
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::CompareRevisions {
                left_revision: 1,
                right_revision: 2,
                ..
            }]
        ));

        model.queue_load_finding();
        model.queue_load_briefing();
        model.queue_verify_report_bundle();
        model.watch.selected_monitor_id = Some("m1".into());
        model.watch.finding_id_input = "f1".into();
        model.watch.briefing_id_input = "b1".into();
        model.tasks.bundle_path_input = "/tmp/bundle".into();
        model.queue_load_finding();
        model.queue_load_briefing();
        model.queue_verify_report_bundle();
        assert_eq!(model.take_commands().len(), 3);
    }

    #[test]
    fn live_player_is_window_owned_and_rejects_stale_completion() {
        let mut model = DesktopModel::new("player".into(), "test".into(), ThemeMode::Dark);
        let play = PendingAction::PlayStation {
            station_id: "st".into(),
            station_name: "Radio".into(),
        };
        model.request_confirmation(play.clone());
        model.confirm_pending_action();
        let Some((id, name)) = model.active_listen.clone() else {
            panic!("missing player")
        };
        assert_eq!(name, "Radio");
        let commands = model.take_commands();
        model.select_tab(WorkspaceTab::Tasks);
        model.request_confirmation(play);
        model.confirm_pending_action();
        assert_eq!(model.take_commands(), Vec::new());
        model.apply_event(BackendEvent::ListenEnded {
            id: "stale".into(),
            error: Some("old".into()),
        });
        assert!(model.active_listen.is_some());
        assert!(model.last_error.is_none());
        model.request_confirmation(PendingAction::StopListen {
            listen_id: id.clone(),
        });
        model.confirm_pending_action();
        assert!(
            matches!(model.take_commands().as_slice(),[DesktopCommand::StopListen{listen_id}] if *listen_id==id)
        );
        model.apply_event(BackendEvent::ListenEnded {
            id,
            error: Some("decoder".into()),
        });
        assert!(model.active_listen.is_none());
        assert_eq!(model.last_error.as_deref(), Some("decoder"));
        model.note_unsent_command(&commands[0]);
        assert!(model.active_listen.is_none());
    }

    #[test]
    fn station_page_favorites_and_playback_controls_work() {
        let mut model = DesktopModel::new(
            "desktop-cov".into(),
            "/tmp/sigy-cov".into(),
            ThemeMode::Light,
        );
        model.toggle_selected_favorite();
        assert!(model.last_error.is_some());
        model.station_page = Some(OrderedStationPage {
            entries: vec![Station {
                provider: "radio_browser".into(),
                id: "st-1".into(),
                name: "Montreal FM".into(),
                country: "CA".into(),
                state: String::new(),
                languages: vec!["french".into()],
                language_codes: vec!["fr".into()],
                tags: vec!["jazz".into()],
                codec: "MP3".into(),
                bitrate_kbps: 128,
                hls: false,
                last_check_ok: Some(true),
                stream_origin: "https://example.com".into(),
                latitude: Some(45.5),
                longitude: Some(-73.5),
                observed_ms: 1_700_000_000_000,
                refresh_id: "refresh-1".into(),
            }],
            favorite_ids: Vec::new(),
            next_after: Some("cursor-2".into()),
            missing_coordinates_count: Some(0),
            catalog: DirectoryCatalog {
                namespace: "radio-browser".into(),
                revision: 1,
                comparison: "test".into(),
            },
        });
        if let Some(page) = &mut model.station_page {
            let mut second = page.entries[0].clone();
            second.id = "st-2".into();
            page.entries.push(second);
        }
        model.step_station(false);
        assert_eq!(model.selected_station_id.as_deref(), Some("st-2"));
        model.step_station(false);
        if let Some(page) = &mut model.station_page {
            page.entries.pop();
        }
        model.step_station(false);
        assert_eq!(model.selected_station_id.as_deref(), Some("st-1"));
        assert_eq!(model.camera.center_lat, 45.5);
        model.step_station(true);
        assert_eq!(model.take_commands(), Vec::new());
        assert_eq!(model.map_pins().len(), 1);
        model.toggle_selected_favorite();
        model.next_station_page();
        model.prev_station_page();
        let commands = model.take_commands();
        assert!(matches!(
            commands.first(),
            Some(DesktopCommand::SetFavorite { favorite: true, .. })
        ));
        assert!(matches!(
            commands.get(1),
            Some(DesktopCommand::SearchStations { after: None, .. })
        ));
        assert_eq!(commands.len(), 4);
        assert!(model.stations_loading());
        if let Some(page) = model.station_page.clone() {
            let generation = model.station_load_generation;
            model.apply_event(BackendEvent::StationsLoaded {
                page: Box::new(page),
                generation,
            });
        }
        assert!(!model.stations_loading());
        let saved_after = model.station_after.clone();
        model.queue_station_search();
        assert!(model.stations_loading());
        assert!(model.station_after.is_none());
        let generation = model.station_load_generation;
        model.apply_event(BackendEvent::StationsFailed {
            message: "ordered station cursor scope changed; restart search".into(),
            generation,
        });
        assert!(!model.stations_loading());
        assert_eq!(model.station_after, saved_after);
        let rejected = model.take_commands();
        assert_eq!(rejected.len(), 1);
        model.note_unsent_command(&rejected[0]);
        assert!(!model.stations_loading());
        assert!(model.last_error.is_some());
    }

    #[test]
    fn late_archive_errors_cannot_replace_a_new_place() {
        let mut m = DesktopModel::new("test".into(), "dir".into(), ThemeMode::Dark);
        m.reader.archive_term = "Nairobi".into();
        m.queue_archive_search();
        assert!(m.reader.archive_first);
        m.reader.archive_term = "Osaka".into();
        m.queue_archive_search();
        m.apply_event(BackendEvent::ArchiveSearchLoaded {
            generation: 1,
            result: Err("old".into()),
        });
        assert_eq!(m.last_error, None);
        m.apply_event(BackendEvent::ArchiveSearchLoaded {
            generation: 2,
            result: Err("current".into()),
        });
        assert_eq!(m.last_error.as_deref(), Some("current"));
        m.reader.transcript_id_input = "record".into();
        m.queue_load_transcript();
        assert!(!m.reader.archive_first);
    }
    #[test]
    fn preview_selection_and_confirmation_are_independent_of_playhead() {
        let mut model = DesktopModel::new("desktop".into(), "test".into(), ThemeMode::Light);
        model.select_recording(Some("rec".into()));
        model.select_offset(345);
        assert_eq!(model.range_start_us, Some(345));
        assert_eq!(model.take_commands(), Vec::<DesktopCommand>::new());
        model.attach_selected_recording();
        assert_eq!(model.pending_seek_us, Some(("desktop-s1".into(), 345)));
        model.select_offset(789);
        assert_eq!(model.pending_seek_us, Some(("desktop-s1".into(), 789)));
        model.select_recording(Some("other".into()));
        assert_eq!(model.pending_seek_us, None);
        assert_eq!(model.range_start_us, None);
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::PlaybackAttach { .. }]
        ));
        let action = PendingAction::PlayExcerpt {
            recording_id: "rec".into(),
            start_us: 123,
            end_us: 456,
        };
        assert!(
            action
                .summary("test")
                .contains("00:00.000123 to 00:00.000456")
        );
        model.request_confirmation(action.clone());
        model.cancel_confirmation();
        assert_eq!(model.take_commands(), Vec::<DesktopCommand>::new());
        model.request_confirmation(action.clone());
        model.confirm_pending_action();
        assert!(
            matches!(model.take_commands().as_slice(),[DesktopCommand::PlayExcerpt{recording_id,start_us:123,end_us:456,..}] if recording_id=="rec")
        );
        model.request_confirmation(action);
        model.confirm_pending_action();
        assert_eq!(model.take_commands(), Vec::<DesktopCommand>::new());
    }

    #[test]
    fn playback_controls_queue_seek_pause_and_detach() {
        let mut model = DesktopModel::new(
            "desktop-cov".into(),
            "/tmp/sigy-cov".into(),
            ThemeMode::Light,
        );
        model.apply_event(BackendEvent::PlaybackUpdated(PlaybackView {
            id: "s1".into(),
            client_id: Some("desktop-cov".into()),
            recording_id: "r1".into(),
            state: "paused".into(),
            playhead_us: 20_000_000,
            live_us: Some(60_000_000),
            earliest_us: Some(0),
            open_tail: false,
        }));
        model.pause_active_playback();
        model.seek_relative_us(-10_000_000);
        model.seek_relative_us(10_000_000);
        model.park_live_active_playback();
        model.detach_active_playback();
        assert_eq!(model.take_commands().len(), 5);
        model.apply_event(BackendEvent::PlaybackUpdated(PlaybackView {
            id: "s1".into(),
            client_id: Some("desktop-cov".into()),
            recording_id: "r1".into(),
            state: "closed".into(),
            playhead_us: 20_000_000,
            live_us: Some(60_000_000),
            earliest_us: Some(0),
            open_tail: false,
        }));
        assert_eq!(model.playback_sessions.len(), 0);
    }

    #[test]
    fn confirmation_gating_prevents_unconfirmed_dispatch_and_tracks_unseen_changes() {
        let mut model = DesktopModel::new(
            "desktop-gate".into(),
            "/tmp/sigy-nonexistent-gate".into(),
            ThemeMode::Light,
        );
        assert_eq!(model.tab, WorkspaceTab::Home);
        assert!(!model.library_presence.is_present());

        // Requesting actions stages confirmations without queueing commands.
        model.request_confirmation(PendingAction::InitLibrary);
        assert!(model.pending_confirmation.is_some());
        assert_eq!(model.take_commands(), Vec::new());

        model.cancel_confirmation();
        assert!(model.pending_confirmation.is_none());
        assert_eq!(model.take_commands(), Vec::new());

        model.request_confirmation(PendingAction::PlayStation {
            station_id: "st-9".into(),
            station_name: "Radio Nine".into(),
        });
        assert!(
            model
                .pending_confirmation
                .as_ref()
                .is_some_and(|p| p.summary("/tmp/sigy").contains("Radio Nine"))
        );
        model.confirm_pending_action();
        assert!(model.pending_confirmation.is_none());
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::StartStationListen { station_id, .. }] if station_id == "st-9"
        ));

        // Publication summary tracks unseen count across epochs cleanly.
        model.apply_event(BackendEvent::ChangesLoaded(Box::new(ChangesPage {
            log_epoch: "0123456789abcdef".into(),
            entries: vec![sigy_client::PublicationEntry {
                seq: 1,
                cursor: "0123456789abcdef:1".into(),
                committed_at_us: 1_000_000,
                kind: sigy_client::PublicationKind::Finding,
                entity_id: "find-1".into(),
                revision: "1:1".into(),
                parent_id: "mon-1".into(),
                origin: sigy_client::PublicationOrigin::Monitor,
            }],
            next_cursor: "0123456789abcdef:1".into(),
            earliest_cursor: "0123456789abcdef:0".into(),
            latest_cursor: "0123456789abcdef:1".into(),
            truncated: false,
            counts_by_kind: std::collections::BTreeMap::from([("finding".to_owned(), 1)]),
        })));
        assert_eq!(model.unseen_changes_count(), 1);
        model.mark_changes_seen();
        assert_eq!(model.unseen_changes_count(), 0);
    }

    #[test]
    fn lifecycle_refresh_disconnect_recovery_and_clock_tick() {
        let mut model = DesktopModel::new(
            "desktop-recover".into(),
            "/tmp/sigy-nonexistent-recover".into(),
            ThemeMode::Dark,
        );
        model.queue_refresh_all();
        assert_eq!(model.station_load_generation, 1);
        let _ = model.take_commands();

        model.apply_event(BackendEvent::LocalLifecycleCompleted {
            library_exists: true,
            notice: "Started service".into(),
        });
        assert_eq!(model.station_load_generation, 2);
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::RefreshAll { generation: 2, .. }]
        ));

        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::Disconnected(
            "service offline".into(),
        )));
        assert!(matches!(model.connection, ConnectionState::Disconnected(_)));

        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::Idle {
            latest_cursor: 7,
        }));
        assert!(matches!(
            model.connection,
            ConnectionState::Connected {
                event_cursor: 7,
                ..
            }
        ));
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::RefreshAll { generation: 3, .. }]
        ));

        model.utc_unix_seconds = 1;
        model.tick_clock();
        assert!(model.utc_unix_seconds > 1_000_000_000);
    }

    #[test]
    fn dvr_active_playback_respects_selected_recording_and_seek_does_not_mutate_playhead() {
        let mut model = DesktopModel::new(
            "desktop-dvr-guard".into(),
            "/tmp/sigy-nonexistent-dvr-guard".into(),
            ThemeMode::Dark,
        );
        model.selected_recording_id = Some("rec-a".into());
        model.apply_event(BackendEvent::PlaybackUpdated(PlaybackView {
            id: "s-a".into(),
            client_id: Some("desktop-dvr-guard".into()),
            recording_id: "rec-a".into(),
            state: "paused".into(),
            playhead_us: 20_000_000,
            live_us: Some(60_000_000),
            earliest_us: Some(0),
            open_tail: false,
        }));
        assert_eq!(
            model.active_playback().map(|view| view.id.as_str()),
            Some("s-a")
        );

        // Switching recordings must not keep pointing at rec-a's session.
        model.selected_recording_id = Some("rec-b".into());
        assert!(model.active_playback().is_none());

        // Switching back lets relative seek queue PlaybackSeek without optimistically mutating playhead.
        model.selected_recording_id = Some("rec-a".into());
        let _ = model.take_commands();
        model.seek_relative_us(-10_000_000);
        assert_eq!(
            model.active_playback().map(|view| view.playhead_us),
            Some(20_000_000)
        );
        assert!(matches!(
            model.take_commands().as_slice(),
            [DesktopCommand::PlaybackSeek {
                session_id,
                seek_us: 10_000_000
            }] if session_id == "s-a"
        ));
    }

    #[test]
    fn resync_and_inflight_pagination_do_not_queue_duplicates() {
        let mut model = DesktopModel::new(
            "desktop-resync".into(),
            "/tmp/sigy-nonexistent-resync".into(),
            ThemeMode::Dark,
        );
        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::ResyncRequired {
            earliest_cursor: 5,
            latest_cursor: 10,
            trailing_events: Vec::new(),
        }));
        assert!(matches!(model.connection, ConnectionState::Resyncing));
        assert_eq!(model.take_commands().len(), 1);

        // Idle arriving while Resyncing must not trigger a second RefreshAll storm.
        model.apply_event(BackendEvent::ServiceEvents(EventUpdate::Idle {
            latest_cursor: 10,
        }));
        assert!(matches!(model.connection, ConnectionState::Resyncing));
        assert_eq!(model.take_commands(), Vec::new());

        // Calling next_station_page twice before the next page arrives must not duplicate history.
        model.station_page = Some(OrderedStationPage {
            entries: Vec::new(),
            favorite_ids: Vec::new(),
            next_after: Some("cursor-2".into()),
            missing_coordinates_count: Some(0),
            catalog: DirectoryCatalog {
                namespace: "radio-browser".into(),
                revision: 1,
                comparison: "test".into(),
            },
        });
        model.next_station_page();
        model.next_station_page();
        assert_eq!(model.station_cursor_history.len(), 1);
        assert_eq!(model.station_after.as_deref(), Some("cursor-2"));
        assert_eq!(model.take_commands().len(), 1);
    }
}
