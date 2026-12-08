//! Private finite local diagnostics CLI (`sigy diagnostics ...`, Operation 47).

use std::{
    fmt::Write as _,
    io::{self, Write},
    path::{Path, PathBuf},
};

use clap::Subcommand;
use sigy_service::{
    Error,
    control::{DiagnosticsOperation, DiagnosticsPage, Operation},
    diagnostics::{self, SupportBundleManifest},
    library::Library,
};

use crate::explorer::text::sanitize;

#[derive(Debug, Subcommand)]
pub enum DiagnosticsCommand {
    /// Inspect local diagnostics ring usage, readable events, and any write fault.
    Status,
    /// Show recent redacted local diagnostic events without touching the catalog.
    Tail {
        /// Maximum number of recent events to show (up to 64).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=64))]
        limit: Option<u32>,
    },
    /// Remove local rotated diagnostic files. Leaves catalog, ledger, and media untouched.
    Clear,
    /// Export a redacted local support snapshot to a new directory. Makes zero network calls.
    Export {
        /// A new directory that does not exist yet.
        destination: PathBuf,
    },
}

impl DiagnosticsCommand {
    #[must_use]
    pub fn operation(&self) -> Option<Operation> {
        let command = match self {
            Self::Status => DiagnosticsOperation::Status {},
            Self::Tail { limit } => DiagnosticsOperation::Tail { limit: *limit },
            Self::Clear => DiagnosticsOperation::Clear {},
            Self::Export { .. } => return None,
        };
        Some(Operation::Diagnostics { command })
    }
}

/// Export a redacted local support snapshot directly from the library directory.
/// # Errors
/// Fails when the service holds the library lock, the destination exists, or the library is unreadable.
pub fn export_local(
    library_dir: &Path,
    destination: &Path,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let library = Library::open(library_dir, false).map_err(|error| match error {
        Error::LibraryBusy => {
            "the service holds this library; stop it with service stop, then export".into()
        }
        other => Box::<dyn std::error::Error>::from(other),
    })?;
    let manifest = diagnostics::export_support(library_dir, library.store(), destination, 0, None)?;
    let mut stdout = io::stdout().lock();
    render_support_manifest(&mut stdout, json, destination, &manifest)
}

pub fn render_support_manifest(
    stdout: &mut impl Write,
    json: bool,
    destination: &Path,
    manifest: &SupportBundleManifest,
) -> Result<(), Box<dyn std::error::Error>> {
    if json {
        serde_json::to_writer(&mut *stdout, manifest)?;
        writeln!(stdout)?;
        return Ok(());
    }
    writeln!(
        stdout,
        "Support export written: {}",
        sanitize(&destination.display().to_string(), 1024)
    )?;
    writeln!(
        stdout,
        "Format {} | schema v{} | redacted={} | network_egress={}",
        sanitize(&manifest.format, 64),
        manifest.schema_version,
        manifest.redacted,
        manifest.network_egress
    )?;
    for file in &manifest.files {
        writeln!(
            stdout,
            "  {} | {} bytes | sha256 {}",
            sanitize(&file.path, 256),
            file.bytes,
            sanitize(&file.sha256, 64)
        )?;
    }
    writeln!(stdout, "{}", sanitize(&manifest.note, 512))?;
    Ok(())
}

pub fn render(writer: &mut impl Write, page: &DiagnosticsPage) -> io::Result<()> {
    let status = &page.status;
    writeln!(
        writer,
        "Diagnostics ring: {} file(s), {} / {} bytes, {} readable event(s), {} corrupt line(s), {} dropped.",
        status.files,
        status.bytes,
        status.max_bytes,
        status.events_readable,
        status.corrupt_lines,
        status.dropped_events,
    )?;
    if let Some(fault) = &status.fault {
        writeln!(writer, "Fault: {}", sanitize(fault, 128))?;
    }
    if let Some(cleared) = page.cleared_files {
        writeln!(writer, "Cleared {cleared} diagnostic file(s).")?;
    }
    if page.events.is_empty() && page.cleared_files.is_none() {
        writeln!(writer, "No diagnostic events on this view.")?;
    }
    for event in &page.events {
        let mut line = format!(
            "#{} {} {:?} {} -> {}",
            event.seq,
            event.ts_ms,
            event.component,
            sanitize(&event.stage, 64),
            sanitize(&event.outcome, 64)
        );
        if let Some(class) = &event.error_class {
            line.push_str(" error=");
            line.push_str(&sanitize(class, 64));
        }
        if let Some(entity) = &event.entity_id {
            line.push_str(" entity=");
            line.push_str(&sanitize(entity, 128));
        }
        if let Some(ms) = event.duration_ms {
            let _ = write!(line, " duration_ms={ms}");
        }
        if let Some(count) = event.count {
            let _ = write!(line, " count={count}");
        }
        writeln!(writer, "{line}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Only {
        #[command(subcommand)]
        command: DiagnosticsCommand,
    }

    #[test]
    fn diagnostics_cli_parses_and_maps_operations() -> Result<(), Box<dyn std::error::Error>> {
        let status = Only::try_parse_from(["sigy", "status"])?.command;
        assert!(matches!(
            status.operation(),
            Some(Operation::Diagnostics {
                command: DiagnosticsOperation::Status {}
            })
        ));
        let tail = Only::try_parse_from(["sigy", "tail", "--limit", "12"])?.command;
        assert!(matches!(
            tail.operation(),
            Some(Operation::Diagnostics {
                command: DiagnosticsOperation::Tail { limit: Some(12) }
            })
        ));
        let clear = Only::try_parse_from(["sigy", "clear"])?.command;
        assert!(matches!(
            clear.operation(),
            Some(Operation::Diagnostics {
                command: DiagnosticsOperation::Clear {}
            })
        ));
        let export = Only::try_parse_from(["sigy", "export", "/tmp/out"])?.command;
        assert!(export.operation().is_none());
        Ok(())
    }

    #[test]
    fn diagnostics_export_local_writes_redacted_support_bundle()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let library_path = dir.path().join("lib");
        let lib = Library::open(&library_path, true)?;
        drop(lib);
        let export_dir = dir.path().join("support");
        export_local(&library_path, &export_dir, true)?;
        assert!(export_dir.join("manifest.json").is_file());
        assert!(export_dir.join("support.json").is_file());
        Ok(())
    }
}
