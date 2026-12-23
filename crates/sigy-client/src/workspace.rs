//! UI-independent workspace summary shared by CLI, TUI, and native desktop clients.

use serde::{Deserialize, Serialize};
use sigy_service::{
    control::{
        BudgetView, CaptureStatus, DoctorReport, PROTOCOL_VERSION, PlaybackView, ServiceView,
        Snapshot,
    },
    storage::dvr::DvrStatus,
};

/// Shared read-only workspace snapshot consumed by CLI, TUI, and native desktop shells.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSummary {
    pub protocol_version: u32,
    pub schema_version: u32,
    pub sqlite_version: String,
    pub client_id: String,
    pub event_cursor: u64,
    pub event_epoch: Option<u64>,
    pub service: Option<ServiceView>,
    pub captures: CaptureStatus,
    pub dvr: DvrStatus,
    pub budgets: Vec<BudgetView>,
    pub my_playback_sessions: Vec<PlaybackView>,
    pub doctor: DoctorReport,
}

impl WorkspaceSummary {
    pub(crate) fn from_parts(
        client_id: String,
        status: Snapshot,
        dvr: DvrStatus,
        my_playback_sessions: Vec<PlaybackView>,
        doctor: DoctorReport,
    ) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            schema_version: status.schema_version,
            sqlite_version: status.sqlite_version,
            client_id,
            event_cursor: status.event_cursor.unwrap_or(0),
            event_epoch: status.event_epoch,
            service: status.service,
            captures: status.captures,
            dvr,
            budgets: status.budgets,
            my_playback_sessions,
            doctor,
        }
    }
}
