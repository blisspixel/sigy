//! Bounded local source validation and immutable candidate endpoint repair IPC (EX-04).

use serde::{Deserialize, Serialize};

use super::{Operation, Snapshot, SourcePage};
use crate::{
    Error, Result,
    storage::{
        Store,
        source_maintenance::{
            RepairProposal, RepairSourceKind, SourceRepairView, SourceValidationView,
        },
    },
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceMaintenanceOperation {
    /// Validate one source revision under finite byte/time limits (requires live service).
    Validate {
        id: String,
        revision_id: String,
        #[serde(default)]
        max_bytes: Option<u64>,
        #[serde(default)]
        max_ms: Option<u64>,
        #[serde(default)]
        decode_check: bool,
    },
    ValidationStatus {
        id: String,
    },
    /// Propose a candidate endpoint repair without network I/O.
    ProposeRepair {
        id: String,
        parent_revision: String,
        #[serde(default)]
        station_id: Option<String>,
        candidate_endpoint: String,
        candidate_source_kind: RepairSourceKind,
        #[serde(default)]
        validation_id: Option<String>,
    },
    /// Accept a proposed repair by registering a new immutable child source revision.
    AcceptRepair {
        id: String,
        child_revision: String,
    },
    /// Reject a proposed repair without creating a source revision.
    RejectRepair {
        id: String,
        reason: String,
    },
    RepairStatus {
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceMaintenancePage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<SourceValidationView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair: Option<SourceRepairView>,
}

pub(super) fn apply(store: &mut Store, command: SourceMaintenanceOperation) -> Result<Snapshot> {
    let mut view = super::snapshot(store)?;
    match command {
        SourceMaintenanceOperation::Validate { .. } => return Err(Error::ServiceRequired),
        SourceMaintenanceOperation::ValidationStatus { id } => {
            view.source_maintenance = Some(Box::new(SourceMaintenancePage {
                validation: Some(store.source_validation(&id)?),
                repair: None,
            }));
        }
        SourceMaintenanceOperation::ProposeRepair {
            id,
            parent_revision,
            station_id,
            candidate_endpoint,
            candidate_source_kind,
            validation_id,
        } => {
            let repair = store.propose_source_repair(&RepairProposal {
                id,
                parent_revision,
                station_id,
                candidate_endpoint,
                candidate_source_kind,
                validation_id,
            })?;
            view.source_maintenance = Some(Box::new(SourceMaintenancePage {
                validation: None,
                repair: Some(repair),
            }));
        }
        SourceMaintenanceOperation::AcceptRepair { id, child_revision } => {
            let repair = store.accept_source_repair(&id, &child_revision)?;
            let revision = store
                .source(&child_revision)?
                .ok_or(Error::SourceIntegrity)?;
            view.source_page = Some(SourcePage {
                entries: vec![revision.into()],
                next_after: None,
                newly_created: Some(true),
            });
            view.source_maintenance = Some(Box::new(SourceMaintenancePage {
                validation: None,
                repair: Some(repair),
            }));
        }
        SourceMaintenanceOperation::RejectRepair { id, reason } => {
            let repair = store.reject_source_repair(&id, &reason)?;
            view.source_maintenance = Some(Box::new(SourceMaintenancePage {
                validation: None,
                repair: Some(repair),
            }));
        }
        SourceMaintenanceOperation::RepairStatus { id } => {
            view.source_maintenance = Some(Box::new(SourceMaintenancePage {
                validation: None,
                repair: Some(store.source_repair(&id)?),
            }));
        }
    }
    Ok(view)
}

impl From<SourceMaintenanceOperation> for Operation {
    fn from(command: SourceMaintenanceOperation) -> Self {
        Self::SourceMaintenance { command }
    }
}
