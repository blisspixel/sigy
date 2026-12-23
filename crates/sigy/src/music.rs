use std::io::{self, Write};

use clap::{Args, Subcommand};
use sigy_service::{
    control::{MusicOperation, Operation},
    music::{MusicAirplayWindowSpec, MusicObservationInput, MusicProvenance, MusicSnapshot},
};

use crate::explorer::text::sanitize;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Args)]
pub struct RecordMusicArgs {
    /// Unique observation ID.
    pub id: String,
    /// Optional retained recording ID anchor.
    #[arg(long)]
    pub recording: Option<String>,
    /// Optional immutable source revision anchor.
    #[arg(long)]
    pub source: Option<String>,
    /// Track start offset in Unix milliseconds (`>= 0`).
    #[arg(long)]
    pub start_ms: i64,
    /// Track duration in seconds (`1..=14400`).
    #[arg(long)]
    pub duration: u32,
    /// Original track title preserving non-English Unicode scripts.
    #[arg(long)]
    pub title: String,
    /// Original artist name preserving non-English Unicode scripts.
    #[arg(long)]
    pub artist: String,
    /// Optional BCP 47 / ISO script/language label.
    #[arg(long)]
    pub language: Option<String>,
    /// Optional 64-char lowercase hex acoustic fingerprint SHA-256.
    #[arg(long)]
    pub fingerprint: Option<String>,
    /// Provenance: `metadata_icy`, `fingerprint_match`, or `manual`.
    #[arg(long, default_value = "manual", value_parser = ["metadata_icy", "fingerprint_match", "manual"])]
    pub provenance: String,
    /// Optional cultural/regional category tag.
    #[arg(long)]
    pub category: Option<String>,
    /// Optional matcher confidence in milli-units (`0..=1000`).
    #[arg(long)]
    pub confidence: Option<u32>,
}

#[derive(Debug, Args)]
pub struct WeeklyReportArgs {
    /// Inclusive window start in Unix milliseconds.
    #[arg(long)]
    pub week_start_ms: i64,
    /// Exclusive window end in Unix milliseconds.
    #[arg(long)]
    pub week_end_ms: i64,
    /// Total sampled airtime seconds denominator (includes unknown airtime).
    #[arg(long)]
    pub total_sampled_seconds: u64,
    /// Identified music airtime seconds inside the sampled window.
    #[arg(long)]
    pub observed_music_seconds: u64,
    /// Unidentified/spoken/unknown airtime seconds preserved in the denominator.
    #[arg(long)]
    pub unknown_airtime_seconds: u64,
    /// Number of panel stations included in this sampled week.
    #[arg(long, default_value_t = 1)]
    pub panel_sources: u32,
    /// Declare whether the station panel stayed stable over the comparison period.
    #[arg(long)]
    pub stable_panel: bool,
}

#[derive(Debug, Subcommand)]
pub enum MusicCommand {
    /// Record an immutable receive-only music observation with provenance and script intact.
    Record(Box<RecordMusicArgs>),
    /// List stored music observations ordered newest-first.
    List {
        /// Optional retained recording ID filter.
        #[arg(long)]
        recording: Option<String>,
        /// Maximum rows to return (`1..=256`).
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u32).range(1..=256))]
        limit: u32,
    },
    /// Compute a deduplicated weekly airplay ranking preserving unknown-airtime denominators.
    Report(WeeklyReportArgs),
}

impl MusicCommand {
    /// Convert `sigy music` subcommand into typed IPC [`Operation`].
    ///
    /// # Errors
    /// Refuses invalid observation fields or inconsistent airplay window denominators.
    pub fn operation(&self) -> Result<Operation> {
        let command = match self {
            Self::Record(args) => {
                let input = MusicObservationInput {
                    id: args.id.clone(),
                    recording_id: args.recording.clone(),
                    source_revision: args.source.clone(),
                    start_ms: args.start_ms,
                    duration_seconds: args.duration,
                    title: args.title.clone(),
                    artist: args.artist.clone(),
                    script_language: args.language.clone(),
                    fingerprint_sha256: args.fingerprint.clone(),
                    provenance: MusicProvenance::parse(&args.provenance)?,
                    category: args.category.clone(),
                    confidence_milli: args.confidence,
                };
                input.validate()?;
                MusicOperation::RecordObservation {
                    input: Box::new(input),
                }
            }
            Self::List { recording, limit } => MusicOperation::ListObservations {
                recording_id: recording.clone(),
                limit: *limit,
            },
            Self::Report(args) => {
                let spec = MusicAirplayWindowSpec {
                    week_start_ms: args.week_start_ms,
                    week_end_ms: args.week_end_ms,
                    total_sampled_seconds: args.total_sampled_seconds,
                    observed_music_seconds: args.observed_music_seconds,
                    unknown_airtime_seconds: args.unknown_airtime_seconds,
                    panel_source_count: args.panel_sources,
                    stable_panel: args.stable_panel,
                };
                spec.validate()?;
                MusicOperation::WeeklyReport { spec }
            }
        };
        Ok(Operation::Music { command })
    }
}

/// Render human-readable music intelligence observations and weekly airplay rankings.
///
/// # Errors
/// Propagates underlying output write errors.
pub fn render(stdout: &mut impl Write, snapshot: &MusicSnapshot) -> io::Result<()> {
    if let Some(report) = &snapshot.weekly_report {
        writeln!(
            stdout,
            "Weekly music airplay ({}..{} ms): {} dedup play(s) from {} observation(s) | sampled={}s unknown={}s ({} bps) stable_panel={} sources={}",
            report.week_start_ms,
            report.week_end_ms,
            report.deduplicated_play_count,
            report.raw_observation_count,
            report.total_sampled_seconds,
            report.unknown_airtime_seconds,
            report.unknown_share_bps,
            report.stable_panel,
            report.panel_source_count
        )?;
        for entry in &report.rankings {
            writeln!(
                stdout,
                "  #{} {} - {} [{}] key={} plays={} sources={} secs={} share_bps={}",
                entry.rank,
                sanitize(&entry.artist, 64),
                sanitize(&entry.title, 96),
                sanitize(entry.script_language.as_deref().unwrap_or("und"), 16),
                sanitize(&entry.canonical_track_key, 32),
                entry.deduplicated_plays,
                entry.distinct_sources,
                entry.total_seconds,
                entry.share_of_sampled_bps
            )?;
        }
    }
    if !snapshot.observations.is_empty() {
        writeln!(
            stdout,
            "Music observations: {} shown.",
            snapshot.observations.len()
        )?;
        for obs in &snapshot.observations {
            writeln!(
                stdout,
                "  {} key={} [{}] {} - {} ({}s)",
                sanitize(&obs.id, 64),
                sanitize(&obs.canonical_track_key, 32),
                obs.provenance.as_str(),
                sanitize(&obs.artist, 64),
                sanitize(&obs.title, 96),
                obs.duration_seconds
            )?;
        }
    } else if snapshot.weekly_report.is_none() {
        writeln!(stdout, "Music: 0 observations.")?;
    }
    Ok(())
}
