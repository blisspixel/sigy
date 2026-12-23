//! Bounded identity-only publication change feed CLI (`sigy changes`, #88).

use std::io::{self, Write};

use clap::Args;
use sigy_service::storage::publication_log::ChangesPage;

use crate::explorer::text::sanitize;

/// Arguments for `sigy changes`.
#[derive(Debug, Args)]
pub struct ChangesArgs {
    /// Exclusive cursor returned by an earlier `sigy changes` response (`EPOCH:SEQ`).
    #[arg(long)]
    pub since: Option<String>,
    /// Maximum number of publication entries to return (1..=64).
    #[arg(long, default_value_t = 32, value_parser = clap::value_parser!(u32).range(1..=64))]
    pub limit: u32,
    /// Restart from the earliest retained cursor instead of failing on expiry or epoch change.
    #[arg(long)]
    pub allow_truncated: bool,
}

/// Render a bounded publication change page without emitting unrequested transcript text.
///
/// # Errors
/// Returns standard stream write errors.
pub fn render(stdout: &mut impl Write, page: &ChangesPage) -> io::Result<()> {
    writeln!(
        stdout,
        "Publication changes (epoch {}, earliest {}, next {}, latest {}, truncated={}).",
        sanitize(&page.log_epoch, 64),
        sanitize(&page.earliest_cursor, 96),
        sanitize(&page.next_cursor, 96),
        sanitize(&page.latest_cursor, 96),
        page.truncated,
    )?;
    if page.truncated {
        writeln!(
            stdout,
            "Notice: earlier entries were pruned or belonged to another epoch; restart from {}.",
            sanitize(&page.earliest_cursor, 96)
        )?;
    }
    if page.entries.is_empty() {
        writeln!(stdout, "No publication changes on this view.")?;
        return Ok(());
    }
    let summary = page
        .counts_by_kind
        .iter()
        .map(|(kind, count)| format!("{}={count}", sanitize(kind, 64)))
        .collect::<Vec<_>>()
        .join(", ");
    if !summary.is_empty() {
        writeln!(stdout, "Counts: {summary}.")?;
    }
    for entry in &page.entries {
        let rev = if entry.revision.is_empty() {
            String::new()
        } else {
            format!(" rev={}", sanitize(&entry.revision, 64))
        };
        let parent = if entry.parent_id.is_empty() {
            String::new()
        } else {
            format!(" parent={}", sanitize(&entry.parent_id, 64))
        };
        writeln!(
            stdout,
            "  #{} {} {}{}{} origin={} cursor={}",
            entry.seq,
            entry.kind.as_str(),
            sanitize(&entry.entity_id, 128),
            rev,
            parent,
            entry.origin.as_str(),
            sanitize(&entry.cursor, 96),
        )?;
    }
    Ok(())
}
