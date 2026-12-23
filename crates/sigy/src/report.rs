//! Self-contained redacted provenance report bundles and offline verifier (Operation 46).

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

use clap::Subcommand;
use sigy_service::{
    Error,
    knowledge_export::{self, KnowledgeExportManifest, VerifiedKnowledgeExport},
    library::Library,
    report_bundle::{self, ReportBundleManifest, VerifiedReportBundle},
};

use crate::explorer::text::sanitize;

#[derive(Debug, Subcommand)]
pub enum ReportCommand {
    /// Export a redacted self-contained provenance bundle for one monitor briefing.
    BundleBriefing {
        /// Monitor identifier.
        monitor: String,
        /// Briefing identifier.
        briefing: String,
        /// Fresh output directory that does not exist yet.
        #[arg(long)]
        out: PathBuf,
        /// Copy verified retained segment audio referenced by cited cues into the bundle.
        #[arg(long)]
        include_audio: bool,
    },
    /// Export a redacted self-contained provenance bundle for one task evidence briefing.
    BundleTask {
        /// Task identifier.
        task: String,
        /// Fresh output directory that does not exist yet.
        #[arg(long)]
        out: PathBuf,
        /// Copy verified retained segment audio referenced by cited cues into the bundle.
        #[arg(long)]
        include_audio: bool,
    },
    /// Export a redacted self-contained provenance bundle for one monitor finding.
    BundleFinding {
        /// Monitor identifier.
        monitor: String,
        /// Finding identifier.
        finding: String,
        /// Fresh output directory that does not exist yet.
        #[arg(long)]
        out: PathBuf,
        /// Copy verified retained segment audio referenced by cited cues into the bundle.
        #[arg(long)]
        include_audio: bool,
    },
    /// Verify a report bundle offline without opening a catalog or contacting any network.
    Verify {
        /// Path to an exported report bundle directory.
        bundle: PathBuf,
    },
    /// Export a redacted deterministic OKF v0.2 Markdown and provenance bundle for one monitor topic.
    ExportKnowledge {
        /// Monitor identifier.
        monitor: String,
        /// Fresh output directory that does not exist yet.
        #[arg(long)]
        out: PathBuf,
        /// Optional committed publication log sequence cutoff for knowledge-as-of export.
        #[arg(long)]
        cutoff_seq: Option<u64>,
    },
    /// Verify an exported OKF v0.2 knowledge bundle offline without opening a catalog.
    VerifyKnowledge {
        /// Path to an exported OKF v0.2 knowledge bundle directory.
        bundle: PathBuf,
    },
}

/// Handle `sigy report verify` / `sigy report verify-knowledge` offline without requiring a library directory.
/// Returns `Ok(true)` if handled, `Ok(false)` if a library-backed export subcommand was requested.
/// # Errors
/// Fails when bundle verification detects tampering, missing files, or invalid hashes.
pub fn execute_offline(
    command: &ReportCommand,
    json: bool,
) -> Result<bool, Box<dyn std::error::Error>> {
    let mut stdout = io::stdout().lock();
    match command {
        ReportCommand::Verify { bundle } => {
            let verified = report_bundle::verify(bundle)?;
            render_verified(&mut stdout, json, bundle, &verified)?;
            Ok(true)
        }
        ReportCommand::VerifyKnowledge { bundle } => {
            let verified = knowledge_export::verify_knowledge_export(bundle)?;
            render_verified_knowledge(&mut stdout, json, bundle, &verified)?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Execute library-backed report bundle exports.
/// # Errors
/// Fails when the service holds the library lock, the artifact is missing, or the destination exists.
pub fn execute_library(
    library_dir: &Path,
    command: &ReportCommand,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let library = Library::open(library_dir, false).map_err(|error| match error {
        Error::LibraryBusy => {
            "the service holds this library; stop it with service stop, then export".into()
        }
        other => Box::<dyn std::error::Error>::from(other),
    })?;
    let (destination, manifest) = match command {
        ReportCommand::BundleBriefing {
            monitor,
            briefing,
            out,
            include_audio,
        } => (
            out.as_path(),
            report_bundle::export_monitor_briefing(
                &library,
                monitor,
                briefing,
                out,
                *include_audio,
            )?,
        ),
        ReportCommand::BundleTask {
            task,
            out,
            include_audio,
        } => (
            out.as_path(),
            report_bundle::export_task_briefing(&library, task, out, *include_audio)?,
        ),
        ReportCommand::BundleFinding {
            monitor,
            finding,
            out,
            include_audio,
        } => (
            out.as_path(),
            report_bundle::export_finding(&library, monitor, finding, out, *include_audio)?,
        ),
        ReportCommand::ExportKnowledge {
            monitor,
            out,
            cutoff_seq,
        } => {
            let manifest =
                knowledge_export::export_knowledge_bundle(&library, monitor, out, *cutoff_seq)?;
            let mut stdout = io::stdout().lock();
            return render_knowledge_manifest(&mut stdout, json, out, &manifest);
        }
        ReportCommand::Verify { .. } | ReportCommand::VerifyKnowledge { .. } => return Ok(()),
    };
    let mut stdout = io::stdout().lock();
    render_manifest(&mut stdout, json, destination, &manifest)
}

fn render_manifest(
    stdout: &mut impl Write,
    json: bool,
    destination: &Path,
    manifest: &ReportBundleManifest,
) -> Result<(), Box<dyn std::error::Error>> {
    if json {
        serde_json::to_writer(&mut *stdout, manifest)?;
        writeln!(stdout)?;
        return Ok(());
    }
    writeln!(
        stdout,
        "Report bundle written: {}",
        sanitize(&destination.display().to_string(), 1024)
    )?;
    writeln!(
        stdout,
        "Format {} | kind {:?} | schema v{} | include_audio={} | {} file(s).",
        sanitize(&manifest.format, 64),
        manifest.bundle_kind,
        manifest.schema_version,
        manifest.include_audio,
        manifest.files.len(),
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

fn render_verified(
    stdout: &mut impl Write,
    json: bool,
    bundle: &Path,
    verified: &VerifiedReportBundle,
) -> Result<(), Box<dyn std::error::Error>> {
    if json {
        serde_json::to_writer(&mut *stdout, verified)?;
        writeln!(stdout)?;
        return Ok(());
    }
    writeln!(
        stdout,
        "Report bundle verified: {}",
        sanitize(&bundle.display().to_string(), 1024)
    )?;
    writeln!(
        stdout,
        "Format {} | kind {:?} | {} file(s) | {} finding(s) | {} audio object(s) ({} bytes).",
        sanitize(&verified.manifest.format, 64),
        verified.manifest.bundle_kind,
        verified.verified_files,
        verified.verified_findings,
        verified.verified_audio_files,
        verified.verified_media_bytes,
    )?;
    writeln!(
        stdout,
        "All file SHA-256 digests and internal citation links match. Verified offline with no catalog."
    )?;
    Ok(())
}

fn render_knowledge_manifest(
    stdout: &mut impl Write,
    json: bool,
    destination: &Path,
    manifest: &KnowledgeExportManifest,
) -> Result<(), Box<dyn std::error::Error>> {
    if json {
        serde_json::to_writer(&mut *stdout, manifest)?;
        writeln!(stdout)?;
        return Ok(());
    }
    writeln!(
        stdout,
        "Knowledge export written: {}",
        sanitize(&destination.display().to_string(), 1024)
    )?;
    writeln!(
        stdout,
        "Format {} (OKF {} @ {}) | topic {} | cutoff {} | {} file(s).",
        sanitize(&manifest.format, 64),
        sanitize(&manifest.okf_spec_version, 16),
        sanitize(&manifest.okf_spec_commit, 64),
        sanitize(&manifest.scope.monitor_id, 128),
        manifest.scope.cutoff_seq,
        manifest.files.len(),
    )?;
    Ok(())
}

fn render_verified_knowledge(
    stdout: &mut impl Write,
    json: bool,
    bundle: &Path,
    verified: &VerifiedKnowledgeExport,
) -> Result<(), Box<dyn std::error::Error>> {
    if json {
        serde_json::to_writer(&mut *stdout, verified)?;
        writeln!(stdout)?;
        return Ok(());
    }
    writeln!(
        stdout,
        "Knowledge export verified: {}",
        sanitize(&bundle.display().to_string(), 1024)
    )?;
    writeln!(
        stdout,
        "Format {} (OKF {} @ {}) | {} file(s) | {} page(s) | {} source(s) ({} bytes).",
        sanitize(&verified.manifest.format, 64),
        sanitize(&verified.manifest.okf_spec_version, 16),
        sanitize(&verified.manifest.okf_spec_commit, 64),
        verified.verified_files,
        verified.verified_markdown_pages,
        verified.verified_sources,
        verified.total_bytes,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Only {
        #[command(subcommand)]
        command: ReportCommand,
    }

    #[test]
    fn report_cli_parses_all_subcommands() -> Result<(), Box<dyn std::error::Error>> {
        let _ = Only::try_parse_from([
            "sigy",
            "bundle-briefing",
            "weather",
            "brief-1",
            "--out",
            "/tmp/b1",
            "--include-audio",
        ])?;
        let _ = Only::try_parse_from(["sigy", "bundle-task", "task-1", "--out", "/tmp/t1"])?;
        let _ = Only::try_parse_from([
            "sigy",
            "bundle-finding",
            "weather",
            "find-1",
            "--out",
            "/tmp/f1",
        ])?;
        let verify = Only::try_parse_from(["sigy", "verify", "/tmp/nonexistent"])?.command;
        assert!(execute_offline(&verify, true).is_err());
        let _ = Only::try_parse_from([
            "sigy",
            "export-knowledge",
            "topic-1",
            "--out",
            "/tmp/k1",
            "--cutoff-seq",
            "4",
        ])?;
        let verify_k =
            Only::try_parse_from(["sigy", "verify-knowledge", "/tmp/nonexistent-k"])?.command;
        assert!(execute_offline(&verify_k, true).is_err());
        Ok(())
    }
}
