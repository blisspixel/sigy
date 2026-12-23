use std::io::{self, Write};

use clap::Subcommand;
use sigy_service::control::{AnomalyOperation, Operation};
use sigy_service::storage::anomaly::AnomalySnapshot;

use crate::explorer::text::sanitize;

#[derive(Debug, Subcommand)]
pub enum AnomalyCommand {
    /// Inspect whether the opt-in anomaly lens is enabled (OFF by default).
    Status,
    /// Explicitly enable the isolated opt-in anomaly lens over stored news streams.
    Enable,
    /// Disable the isolated anomaly lens. Recorded signals stay retained.
    Disable,
    /// List recorded unverified statistical outlier signals.
    List {
        /// Maximum signals to return (1..=100).
        #[arg(long, default_value_t = 32, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
    },
    /// Evaluate keyword and 28-day baseline outliers over stored news items (requires lens ON).
    Evaluate {
        /// Literal keyword(s) to evaluate over the 28-day trailing baseline vs last 24h.
        #[arg(long = "keyword", required = true)]
        keywords: Vec<String>,
    },
    /// Evaluate place-scoped 28-day baseline outliers with minimum count guard (`>= 2`, lens ON).
    EvaluatePlace {
        /// 2-letter CLDR country code, city name, or `geonames:<id>` place filter.
        #[arg(long)]
        place: String,
        /// Literal keyword(s) to evaluate within the filtered place baseline.
        #[arg(long = "keyword", required = true)]
        keywords: Vec<String>,
        /// Minimum 24h count before emitting a baseline outlier signal (`2..=100`).
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u64).range(2..=100))]
        min_count: u64,
    },
}

impl AnomalyCommand {
    /// Convert `sigy anomaly` subcommand into typed IPC [`Operation`].
    pub fn operation(&self) -> Operation {
        let command = match self {
            Self::Status => AnomalyOperation::Status {},
            Self::Enable => AnomalyOperation::Enable {},
            Self::Disable => AnomalyOperation::Disable {},
            Self::List { limit } => AnomalyOperation::List { limit: *limit },
            Self::Evaluate { keywords } => AnomalyOperation::Evaluate {
                keywords: keywords.clone(),
            },
            Self::EvaluatePlace {
                place,
                keywords,
                min_count,
            } => AnomalyOperation::EvaluatePlace {
                place: place.clone(),
                keywords: keywords.clone(),
                min_count: *min_count,
            },
        };
        Operation::Anomaly { command }
    }
}

/// Render human-readable isolated anomaly lens status and signals safely.
///
/// # Errors
/// Propagates underlying output write errors.
pub fn render(stdout: &mut impl Write, snapshot: &AnomalySnapshot) -> io::Result<()> {
    let state = if snapshot.status.enabled {
        "enabled (opt-in)"
    } else {
        "disabled (default off)"
    };
    writeln!(
        stdout,
        "Anomaly lens: {}, {} signal(s) shown (strictly isolated from claims).",
        state,
        snapshot.signals.len()
    )?;
    for sig in &snapshot.signals {
        writeln!(
            stdout,
            "  {} [{}] {}: recent={} baseline={}/{}d score_milli={} signals=[{}] ({})",
            sanitize(&sig.id, 64),
            sanitize(&sig.status, 24),
            sanitize(&sig.subject_id, 128),
            sig.observed_count,
            sig.baseline_count,
            sig.baseline_days,
            sig.outlier_score_milli,
            sig.signals_fired
                .iter()
                .map(|s| sanitize(s, 48))
                .collect::<Vec<_>>()
                .join(", "),
            sanitize(&sig.provenance, 256)
        )?;
    }
    Ok(())
}
