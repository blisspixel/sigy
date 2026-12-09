//! Control IPC for finite local diagnostics inspection and cleanup (Operation 47).

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{Operation, Snapshot};
use crate::{
    Result,
    diagnostics::{DiagnosticsStatus, DiagnosticsTail, MAX_TAIL_EVENTS},
    storage::Store,
};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum DiagnosticsOperation {
    Status {},
    Tail {
        #[serde(default)]
        limit: Option<u32>,
    },
    Clear {},
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiagnosticsPage {
    pub status: DiagnosticsStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<crate::diagnostics::DiagnosticEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared_files: Option<u64>,
}

pub(super) fn apply(
    store: &Store,
    library_dir: Option<&Path>,
    command: DiagnosticsOperation,
    runtime_dropped: u64,
    runtime_fault: Option<&'static str>,
) -> Result<Snapshot> {
    let mut view = super::snapshot(store)?;
    let Some(dir) = library_dir else {
        view.diagnostics = Some(Box::new(DiagnosticsPage {
            status: DiagnosticsStatus {
                files: 0,
                bytes: 0,
                max_bytes: crate::diagnostics::MAX_TOTAL_BYTES,
                events_readable: 0,
                corrupt_lines: 0,
                dropped_events: runtime_dropped,
                fault: runtime_fault.map(str::to_owned),
            },
            events: Vec::new(),
            cleared_files: None,
        }));
        return Ok(view);
    };
    let page = match command {
        DiagnosticsOperation::Status {} => DiagnosticsPage {
            status: crate::diagnostics::inspect_status(dir, runtime_dropped, runtime_fault),
            events: Vec::new(),
            cleared_files: None,
        },
        DiagnosticsOperation::Tail { limit } => {
            let cap = limit
                .and_then(|value| usize::try_from(value).ok())
                .unwrap_or(MAX_TAIL_EVENTS)
                .min(MAX_TAIL_EVENTS);
            let DiagnosticsTail { status, events } =
                crate::diagnostics::read_tail(dir, cap, runtime_dropped, runtime_fault);
            DiagnosticsPage {
                status,
                events,
                cleared_files: None,
            }
        }
        DiagnosticsOperation::Clear {} => {
            let removed = crate::diagnostics::clear(dir)?;
            DiagnosticsPage {
                status: crate::diagnostics::inspect_status(dir, runtime_dropped, runtime_fault),
                events: Vec::new(),
                cleared_files: Some(removed),
            }
        }
    };
    view.diagnostics = Some(Box::new(page));
    Ok(view)
}

impl From<DiagnosticsOperation> for Operation {
    fn from(command: DiagnosticsOperation) -> Self {
        Self::Diagnostics { command }
    }
}
