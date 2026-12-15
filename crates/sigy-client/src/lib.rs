//! Shared UI-independent client SDK for Sigy CLI, TUI, and native desktop applications.
//!
//! `sigy-client` owns typed IPC v63 exchanges, per-client playback session isolation,
//! generation-fenced bounded concurrency lanes, cursor-based event subscription with
//! gap-safe resynchronization, and Operation 37 metered PCM activity channels.
//! It never opens a SQLite catalog or library lock directly; all durable authority stays
//! in `sigy-service`.

mod client;
mod events;
mod identity;
mod workspace;

pub use client::SigyClient;
pub use events::{EventStream, EventUpdate};
pub use identity::{ClientId, ClientRole};
pub use sigy_service::{
    Error, Result,
    control::{
        BudgetView, CaptureStatus, ClaimPage, DiagnosticsPage, DoctorReport, DoctorState,
        EVENT_RING_CAPACITY, EventBatch, MAX_EVENT_BATCH, MAX_EVENT_WAIT_MS, MonitorPage,
        OrderedStationPage, PROTOCOL_VERSION, PlaybackView, RecordingPage, SchedulePage,
        ServiceEvent, ServiceEventKind, ServiceView, Snapshot, SourcePage, TaskPage,
    },
    discovery::StationFilter,
    recordings::audio::{
        DEFAULT_WINDOW_MS, FULL_SCALE_MILLI, MeterChannel, MeterFrame, MeterPublisher,
        MeterSubscriber, PcmMeter,
    },
    sources::{NetworkScope, RedirectPolicy},
    storage::dvr::DvrStatus,
};
pub use workspace::WorkspaceSummary;
