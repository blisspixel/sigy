//! Shared UI-independent client SDK for Sigy CLI, TUI, and native desktop applications.
//!
//! `sigy-client` owns typed IPC v69 exchanges (both local socket IPC and opt-in
//! PQ-hybrid mTLS remote control), per-client playback session isolation,
//! generation-fenced bounded concurrency lanes, cursor-based event subscription with
//! gap-safe resynchronization, and Operation 37 metered PCM activity channels.
//! It never opens a SQLite catalog or library lock directly; all durable authority stays
//! in `sigy-service`.

mod client;
mod events;
mod identity;
mod workspace;

pub use client::{RemoteEndpoint, SigyClient};
pub use events::{EventStream, EventUpdate};
pub use identity::{ClientId, ClientRole};
pub use sigy_service::{
    Error, Result,
    archive::{
        ArchiveField, ArchiveFields, ArchiveHit, ArchiveMedia, ArchivePage, ArchiveQuery,
        ArchiveRevisions, ArchiveStop,
    },
    claim::{
        ClaimBasis, ClaimBasisReason, ClaimCandidatePage, ClaimEvidenceKind, ClaimEvidenceLink,
        ClaimRelation, ClaimSighting, ClaimStatus, ClaimTextRevision, ClaimTimeline, ClaimView,
    },
    control::{
        AnalysisOperation, AnomalyOperation, BudgetView, CaptureStatus, ClaimPage, CryptoOperation,
        DiagnosticsPage, DoctorReport, DoctorState, EVENT_RING_CAPACITY, EventBatch,
        KnowledgeOperation, ListenView, MAX_EVENT_BATCH, MAX_EVENT_WAIT_MS, MonitorPage,
        MusicOperation, NewsOperation, OrderedStationPage, PROTOCOL_VERSION, PlaybackView,
        RecognitionView, RecordingPage, ScheduleOccurrenceView, SchedulePage, ScheduleRuleView,
        ServiceEvent, ServiceEventKind, ServiceView, SignalOperation, Snapshot, SourcePage,
        StorageOperation, TaskPage, WorkbenchOperation, WorkerOperation,
    },
    crypto::{
        CryptoEnvelopeView, CryptoErrorKind, CryptoKeyView, CryptoOpenResult, CryptoOperationKind,
        CryptoProfileStatus, CryptoProfileView, CryptoSignResult, CryptoSnapshot,
        CryptoVerifyResult, KeyScope,
    },
    diagnostics::{DiagnosticComponent, DiagnosticEvent, DiagnosticsStatus},
    discovery::{RefreshRequest, StationFilter},
    knowledge::{
        ContextEnvelopeLimits, ContextPassage, FROZEN_CONTEXT_FORMAT, FrozenContextEnvelope,
        KnowledgeCutoff, MemoryRole, TimeSemantics, TopicEdge, TopicEdgeKind, TopicProjectionView,
        TopicTimelineItem,
    },
    knowledge_export::{
        KNOWLEDGE_EXPORT_FORMAT, KnowledgeExportFile, KnowledgeExportManifest,
        KnowledgeExportScope, OKF_SPEC_COMMIT, VerifiedKnowledgeExport,
    },
    lifecycle::{HostDeploymentProfile, RenderedServiceUnit, ServicePlatform, ServiceUnitSpec},
    monitor::{
        BriefingExport, BriefingMember, BriefingPage, FindingOriginal, FindingPage,
        MonitorCoverage, MonitorMatches, MonitorView, PassageMatch, SourceCoverage,
    },
    music::{
        MusicAirplayWindowSpec, MusicObservationInput, MusicObservationView, MusicProvenance,
        MusicRankingEntry, MusicSnapshot, MusicWeeklyReport,
    },
    news::{
        AudioCorroborationRef, CrossSourceCorroborationReport, NewsCorroborationRef,
        NewsCoverageArea, NewsExtractionHealth, NewsExtractionState, NewsFindingSpec,
        NewsFindingView, NewsGeoInferenceView, NewsGeoOrigin, NewsItemIdentityKind,
        NewsItemTranslationView, NewsItemView, NewsMode, NewsScrapePolicy, NewsSnapshot,
        NewsSourceSpec, NewsSourceView,
    },
    recognition::{RecognitionCue, TranscriptCuePage, TranscriptSummary},
    recordings::audio::{
        DEFAULT_WINDOW_MS, FULL_SCALE_MILLI, MeterChannel, MeterFrame, MeterPublisher,
        MeterSubscriber, PcmMeter,
    },
    remote_tls::{NegotiatedTlsInfo, REMOTE_CONTROL_ALPN, RemoteTlsClientConfig},
    report_bundle::{BundleKind, ReportBundleManifest, VerifiedReportBundle},
    signals::{
        BandPlanView, BandProfile, CalibrationState, LoraFrameSummary, NumericSampleFormat,
        ReceiveMode, RfiCheckResult, RfiVerdict, SignalArtifactKind, SignalArtifactSpec,
        SignalArtifactView, SignalCadenceSample, SignalSnapshot, TuningEpoch, WaterfallView,
    },
    sources::{NetworkScope, RedirectPolicy},
    storage::{
        anomaly::{AnomalyLensStatus, AnomalySignalView, AnomalySnapshot},
        discovery::RefreshStatus,
        dvr::{DvrStatus, Retention},
        lexical_projection::LexicalProjectionStatus,
        media_store::{
            MediaMoveReceipt, MediaMoveState, MediaStoreKind, MediaStoreState, MediaStoreView,
            PlacementInventory,
        },
        publication_log::{ChangesPage, PublicationEntry, PublicationKind, PublicationOrigin},
        revisions::{
            CueDiff, CueDiffKind, DependentBriefing, DependentClaim, DependentFinding,
            DependentTranslation, RevisionComparison, RevisionDependencies, RevisionMeta,
        },
    },
    task::{
        TaskCheckpoint, TaskSpec, TaskView,
        evidence::TaskEvidenceView,
        planner::{PlanStepView, PlannerProfileView, TaskPlanView},
    },
    translation::{TranslationPage, TranslationPairView},
    workbench::{
        ChallengeAttemptView, ChallengeCandidate, ChallengeRevealComparison, ChallengeSpec,
        ChallengeView, CribSearchDomain, EnigmaConfig, EnigmaOutput, EnigmaStepTrace,
        EnigmaVariant, JurisdictionGuidance, LearningLesson, MorseDecodedOutput, MorseDecodedToken,
        MorseEncodedOutput, MorseTimingEvent, ReflectorId, RotorId, WorkbenchSnapshot,
    },
    worker_lease::{
        ContainmentKind, ExecutorClass, LeaseState, MemoHit, MemoStats, WorkerHeartbeatOutcome,
        WorkerLeaseView, WorkerRegistration, WorkerSnapshot, WorkerState, WorkerSubmissionOutcome,
    },
};
pub use workspace::WorkspaceSummary;
