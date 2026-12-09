//! Durable application operations. Presentation and model output are not authority.

pub use sigy_core as domain;

pub mod archive;
pub mod backup;
pub mod claim;
pub mod control;
pub mod diagnostics;
pub mod discovery;
mod error;
mod execution;
mod fairness;
pub mod guidance;
pub mod languages;
pub mod layout;
pub mod library;
mod local_stream;
pub mod monitor;
#[cfg(target_os = "linux")]
pub mod native;
mod podcast;
pub(crate) mod processing;
mod providers;
pub mod recognition;
pub mod recognizer;
pub mod recordings;
pub mod report_bundle;
mod schedule;
pub mod sources;
pub mod storage;
pub mod task;
pub mod translation;

pub use error::{Error, Result};
// Unify the acquisition client's rustls features with our key exchange preference.
use rustls as _;
