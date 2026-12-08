use std::{
    io::{self, Write},
    net::IpAddr,
};

use crate::explorer::text::sanitize;
use clap::Subcommand;
use sigy_service::{
    control::{
        Operation, PlaylistOperation, PlaylistView, SourceMaintenanceOperation,
        SourceMaintenancePage, SourcePage,
    },
    sources::{CandidateKind, NetworkScope, RedirectPolicy},
    storage::{
        source_maintenance::{MAX_VALIDATION_BYTES, MIN_VALIDATION_BYTES, RepairSourceKind},
        sources::MAX_SOURCE_PAGE,
    },
};

#[derive(Subcommand)]
pub enum SourceCommand {
    /// Store an immutable HTTP audio configuration. Does not connect or record.
    Add {
        /// Unique revision key, for example station:v1. Reuse cannot change it.
        revision_id: String,
        /// Display name for this revision.
        #[arg(long)]
        name: String,
        /// HTTP or HTTPS audio address. Do not put access credentials in it.
        #[arg(long)]
        url: String,
        /// Explicitly pin this revision to one public, private or loopback IP.
        #[arg(long)]
        pin_address: Option<IpAddr>,
        /// Redirect scope: deny, same-origin, or public (at most three hops).
        #[arg(long, default_value = "deny")]
        redirects: RedirectPolicy,
    },
    /// List a bounded page of registered revisions, with URL paths omitted.
    List {
        /// Continue after this revision key, as printed at the end of the previous page.
        #[arg(long)]
        after: Option<String>,
        /// Revisions per page, 1 to 32.
        #[arg(long, default_value_t = 16, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_SOURCE_PAGE)))]
        limit: u32,
    },
    /// Inspect a revision's origin and network grant. URL paths are omitted.
    Show {
        /// Source revision key.
        revision_id: String,
    },
    /// Resolve one playlist document or accept one stored entry.
    Playlist {
        #[command(subcommand)]
        command: PlaylistCommand,
    },
    /// Run a bounded local stream validation on one source revision (requires live service).
    Validate {
        /// Unique validation ID. Replay returns the stored observation without reconnecting.
        id: String,
        /// Registered source revision key.
        #[arg(long)]
        revision: String,
        /// Byte ceiling in KiB (4 to 1024, default 256).
        #[arg(long, value_parser = clap::value_parser!(u64).range(MIN_VALIDATION_BYTES / 1024..=MAX_VALIDATION_BYTES / 1024))]
        max_kib: Option<u64>,
        /// Wall-clock deadline in seconds (1 to 15, default 8).
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=15))]
        seconds: Option<u64>,
        /// Decode already-fetched bytes with the configured local `FFmpeg` decoder (never passes URL).
        #[arg(long)]
        decode: bool,
    },
    /// Inspect a recorded local stream validation. Full URLs stay redacted to origins.
    ValidationStatus {
        /// Validation ID.
        id: String,
    },
    /// Propose, accept, reject, or inspect immutable candidate endpoint repairs.
    Repair {
        #[command(subcommand)]
        command: RepairCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum RepairCommand {
    /// Record a candidate endpoint repair for an existing revision. Performs no network I/O.
    Propose {
        /// Unique repair ID.
        id: String,
        /// Existing parent source revision key.
        #[arg(long)]
        parent: String,
        /// Candidate stream URL. Stored privately; ordinary output prints its origin only.
        #[arg(long)]
        url: String,
        /// Candidate provenance: directory-refresh, validation-redirect, or explicit.
        #[arg(long, value_parser = parse_repair_kind, default_value = "explicit")]
        kind: RepairSourceKind,
        /// Optional Radio Browser station UUID when derived from directory refresh.
        #[arg(long)]
        station: Option<String>,
        /// Optional validation ID supporting this repair.
        #[arg(long)]
        validation: Option<String>,
    },
    /// Accept a proposed repair by registering a brand-new immutable child revision.
    Accept {
        /// Repair ID.
        id: String,
        /// New immutable child source revision key.
        #[arg(long)]
        revision: String,
    },
    /// Reject a proposed repair without creating a child revision.
    Reject {
        /// Repair ID.
        id: String,
        /// Short refusal note.
        #[arg(long, default_value = "rejected")]
        reason: String,
    },
    /// Inspect one repair proposal or decision.
    Status {
        /// Repair ID.
        id: String,
    },
}

fn parse_repair_kind(value: &str) -> Result<RepairSourceKind, String> {
    match value {
        "directory-refresh" | "directory_refresh" => Ok(RepairSourceKind::DirectoryRefresh),
        "validation-redirect" | "validation_redirect" => Ok(RepairSourceKind::ValidationRedirect),
        "explicit" => Ok(RepairSourceKind::Explicit),
        _ => Err("use directory-refresh, validation-redirect, or explicit".into()),
    }
}

#[derive(Debug, Subcommand)]
pub enum PlaylistCommand {
    /// Read one playlist through the service. Does not open entry URLs or play audio.
    /// An HLS master playlist lists its variants. No variant is fetched or chosen.
    Resolve {
        /// Unique request ID. Exact replay never fetches again.
        id: String,
        /// Parent source revision that names the playlist document.
        #[arg(long)]
        revision: String,
    },
    /// Inspect a playlist request. Paths and queries are omitted.
    Status {
        /// The ID given to playlist resolve.
        id: String,
    },
    /// Register one resolved entry as an audio revision. Performs no network I/O.
    Accept {
        /// The ID given to playlist resolve.
        id: String,
        /// Zero-based index in the resolved list.
        #[arg(long)]
        index: u32,
        /// New immutable source revision key.
        #[arg(long)]
        revision: String,
        /// Display name for the new revision. Playlist titles are not copied.
        #[arg(long)]
        name: String,
    },
}

impl std::fmt::Debug for SourceCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.operation(), f)
    }
}

impl SourceCommand {
    pub fn operation(&self) -> Operation {
        match self {
            Self::Add {
                revision_id,
                name,
                url,
                pin_address,
                redirects,
            } => Operation::RegisterSource {
                revision_id: revision_id.clone(),
                name: name.clone(),
                url: url.clone(),
                network: pin_address.map_or(NetworkScope::PublicInternet {}, |address| {
                    NetworkScope::PinnedAddress { address }
                }),
                redirects: *redirects,
            },
            Self::List { after, limit } => Operation::ListSources {
                after: after.clone(),
                limit: *limit,
            },
            Self::Show { revision_id } => Operation::ShowSource {
                revision_id: revision_id.clone(),
            },
            Self::Playlist { command } => command.operation(),
            Self::Validate {
                id,
                revision,
                max_kib,
                seconds,
                decode,
            } => SourceMaintenanceOperation::Validate {
                id: id.clone(),
                revision_id: revision.clone(),
                max_bytes: max_kib.map(|kib| kib * 1024),
                max_ms: seconds.map(|secs| secs * 1000),
                decode_check: *decode,
            }
            .into(),
            Self::ValidationStatus { id } => {
                SourceMaintenanceOperation::ValidationStatus { id: id.clone() }.into()
            }
            Self::Repair { command } => command.operation(),
        }
    }
}

impl RepairCommand {
    fn operation(&self) -> Operation {
        match self {
            Self::Propose {
                id,
                parent,
                url,
                kind,
                station,
                validation,
            } => SourceMaintenanceOperation::ProposeRepair {
                id: id.clone(),
                parent_revision: parent.clone(),
                station_id: station.clone(),
                candidate_endpoint: url.clone(),
                candidate_source_kind: *kind,
                validation_id: validation.clone(),
            }
            .into(),
            Self::Accept { id, revision } => SourceMaintenanceOperation::AcceptRepair {
                id: id.clone(),
                child_revision: revision.clone(),
            }
            .into(),
            Self::Reject { id, reason } => SourceMaintenanceOperation::RejectRepair {
                id: id.clone(),
                reason: reason.clone(),
            }
            .into(),
            Self::Status { id } => {
                SourceMaintenanceOperation::RepairStatus { id: id.clone() }.into()
            }
        }
    }
}

impl PlaylistCommand {
    fn operation(&self) -> Operation {
        match self {
            Self::Resolve { id, revision } => PlaylistOperation::Resolve {
                id: id.clone(),
                revision_id: revision.clone(),
            }
            .into(),
            Self::Status { id } => PlaylistOperation::Status { id: id.clone() }.into(),
            Self::Accept {
                id,
                index,
                revision,
                name,
            } => PlaylistOperation::Accept {
                id: id.clone(),
                index: *index,
                revision_id: revision.clone(),
                name: name.clone(),
            }
            .into(),
        }
    }
}

pub fn render(writer: &mut impl Write, page: &SourcePage) -> io::Result<()> {
    if let Some(created) = page.newly_created {
        writeln!(
            writer,
            "{} No connection or recording started.",
            if created {
                "Source revision registered."
            } else {
                "Source revision already registered."
            }
        )?;
    }
    for entry in &page.entries {
        let policy = match entry.network {
            NetworkScope::PublicInternet {} => "public internet".into(),
            NetworkScope::PinnedAddress { address } => format!("pinned address {address}"),
        };
        writeln!(
            writer,
            "{}: {} | {} | {} | redirects: {}",
            sanitize(&entry.revision_id, 128),
            sanitize(&entry.name, 512),
            sanitize(&entry.origin, 2048),
            policy,
            entry.redirects
        )?;
    }
    if page.entries.is_empty() {
        writeln!(writer, "No source revisions on this page.")?;
    }
    if let Some(after) = &page.next_after {
        writeln!(
            writer,
            "Continue with source list --after {}",
            sanitize(after, 128)
        )?;
    }
    Ok(())
}

pub fn render_playlist(writer: &mut impl Write, playlist: &PlaylistView) -> io::Result<()> {
    writeln!(
        writer,
        "Playlist {}: {} | parent {} | {} entries",
        sanitize(&playlist.id, 128),
        playlist.state,
        playlist.parent_revision,
        playlist.entries.len()
    )?;
    writeln!(writer, "Started at {} ms", playlist.started_ms)?;
    if let Some(completed) = playlist.completed_ms {
        writeln!(writer, "Completed at {completed} ms")?;
    }
    if let Some(origin) = &playlist.final_origin {
        writeln!(writer, "Document origin: {}", sanitize(origin, 2048))?;
    }
    if let Some(hash) = &playlist.document_sha256 {
        writeln!(writer, "Document hash: {}", sanitize(hash, 64))?;
    }
    if let Some(failure) = &playlist.failure {
        writeln!(writer, "Reason: {}", sanitize(failure, 512))?;
    }
    for entry in &playlist.entries {
        match entry.kind {
            CandidateKind::Entry => writeln!(
                writer,
                "  {}: {}",
                entry.index,
                sanitize(&entry.origin, 2048)
            )?,
            CandidateKind::HlsVariant | CandidateKind::HlsAudio => {
                let bandwidth = entry.bandwidth.map_or_else(
                    || "bandwidth not declared".to_owned(),
                    |bits| format!("{bits} bit/s declared"),
                );
                let codecs = entry.codecs.as_deref().unwrap_or("codecs not declared");
                let content = match entry.audio_only {
                    Some(true) => "audio only",
                    Some(false) => "includes video",
                    None => "content not declared",
                };
                let kind = if entry.kind == CandidateKind::HlsAudio {
                    "HLS audio rendition"
                } else {
                    "HLS variant"
                };
                writeln!(
                    writer,
                    "  {}: {} | {kind} | {bandwidth} | {} | {content}",
                    entry.index,
                    sanitize(&entry.origin, 2048),
                    sanitize(codecs, 128)
                )?;
            }
        }
    }
    for acceptance in &playlist.acceptances {
        writeln!(
            writer,
            "Accepted index {} as {}",
            acceptance.index,
            sanitize(&acceptance.child_revision, 128)
        )?;
    }
    Ok(())
}

pub fn render_maintenance(writer: &mut impl Write, page: &SourceMaintenancePage) -> io::Result<()> {
    if let Some(validation) = &page.validation {
        writeln!(
            writer,
            "Source validation {} (revision {}): {}",
            sanitize(&validation.id, 64),
            sanitize(&validation.source_revision, 128),
            sanitize(&validation.state, 32)
        )?;
        writeln!(
            writer,
            "  Bounds: max {} bytes, {} ms | received {} bytes | decode check: {}",
            validation.max_bytes,
            validation.max_ms,
            validation.bytes_received,
            if validation.decode_check { "yes" } else { "no" }
        )?;
        if let Some(origin) = &validation.final_origin {
            writeln!(writer, "  Final origin: {}", sanitize(origin, 2048))?;
        }
        if let Some(content_type) = &validation.declared_content_type {
            writeln!(
                writer,
                "  Declared type: {} (format: {})",
                sanitize(content_type, 256),
                validation.format.as_deref().unwrap_or("unknown")
            )?;
        }
        if let Some(decoded_us) = validation.decoded_microseconds {
            writeln!(writer, "  Decoded audio: {decoded_us} us")?;
        }
        if !validation.route.is_empty() {
            writeln!(writer, "  HTTP hops ({}):", validation.route.len())?;
            for hop in &validation.route {
                writeln!(
                    writer,
                    "    {} {} ({})",
                    hop.status,
                    sanitize(&hop.origin, 2048),
                    hop.peer
                )?;
            }
        }
        if let Some(failure) = &validation.failure {
            writeln!(writer, "  Failure: {}", sanitize(failure, 512))?;
        }
    }
    if let Some(repair) = &page.repair {
        writeln!(
            writer,
            "Source repair {} (parent {}): {}",
            sanitize(&repair.id, 64),
            sanitize(&repair.parent_revision, 128),
            sanitize(&repair.state, 32)
        )?;
        writeln!(
            writer,
            "  Candidate origin: {} (source: {})",
            sanitize(&repair.candidate_origin, 2048),
            repair.candidate_source_kind.as_str()
        )?;
        if let Some(child) = &repair.child_revision {
            writeln!(writer, "  Child revision: {}", sanitize(child, 128))?;
        }
        if let Some(failure) = &repair.failure {
            writeln!(writer, "  Reason: {}", sanitize(failure, 512))?;
        }
    }
    Ok(())
}
