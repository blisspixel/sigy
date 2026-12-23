//! Durable application operations. Presentation and model output are not authority.

pub use sigy_core as domain;

pub mod archive;
pub mod backup;
pub mod claim;
pub mod control;
pub mod crypto;
pub mod diagnostics;
pub mod discovery;
mod error;
mod execution;
mod fairness;
pub mod guidance;
pub mod knowledge;
pub mod knowledge_export;
pub mod languages;
pub mod layout;
pub mod library;
pub mod lifecycle;
mod local_stream;
pub mod monitor;
pub mod music;
#[cfg(target_os = "linux")]
pub mod native;
pub mod native_macos;
pub mod news;
mod podcast;
pub(crate) mod processing;
mod providers;
pub mod recognition;
pub mod recognizer;
pub mod recordings;
pub mod remote_tls;
pub mod report_bundle;
mod schedule;
pub mod signals;
pub mod sources;
pub mod storage;
pub mod task;
pub mod translation;
pub mod workbench;
pub mod worker_lease;

pub use error::{Error, Result};
pub use execution::sandbox;
pub use execution::translate_batch;
