//! Borrow and size-check cue values before allocating literal comparison strings.

use crate::{
    Error, Result,
    monitor::{MonitorTerm, searches_translation, term_matches},
    task::{TaskCitation, evidence::TaskEvidenceEntry, snapshot::TaskEvidenceSnapshot},
    translation::DEFAULT_TARGET,
};
use rusqlite::{Connection, OptionalExtension, Row, params, types::ValueRef};

fn text<'a>(row: &'a Row<'_>, column: usize, nullable: bool) -> rusqlite::Result<Option<&'a str>> {
    match row.get_ref(column)? {
        ValueRef::Null if nullable => Ok(None),
        ValueRef::Text(bytes) if !bytes.is_empty() && bytes.len() <= 4096 => {
            std::str::from_utf8(bytes)
                .map(Some)
                .map_err(|_| rusqlite::Error::InvalidQuery)
        }
        _ => Err(rusqlite::Error::InvalidQuery),
    }
}

pub(super) fn validate(
    connection: &Connection,
    snapshot: &TaskEvidenceSnapshot,
    terms: &[MonitorTerm],
    citation: &TaskCitation,
) -> Result<()> {
    let valid = connection.prepare(
        "SELECT c.source_revision,c.starts_ms,cue.start_us,cue.end_us,cue.script,e.english,tr.target FROM transcripts t JOIN capture_jobs c ON c.id=t.recording_id JOIN transcript_cues cue ON cue.transcript_id=t.id AND cue.revision=t.revision LEFT JOIN translations tr ON tr.transcript_id=t.id AND tr.transcript_revision=t.revision AND tr.revision=?4 LEFT JOIN translation_cues e ON e.transcript_id=t.id AND e.transcript_revision=t.revision AND e.revision=?4 AND e.ordinal=cue.ordinal AND e.state='translated' WHERE t.id=?1 AND t.revision=?2 AND cue.ordinal=?3 AND t.recording_id=?5 AND t.kind='recognition' AND t.outcome='text'",
    )?.query_row(
        params![citation.transcript_id,citation.transcript_revision,citation.cue_ordinal,citation.translation_revision,citation.recording_id],
        |row| {
            let script=text(row,4,false)?.ok_or(rusqlite::Error::InvalidQuery)?;
            let english=text(row,5,true)?;
            let target=text(row,6,true)?.unwrap_or(DEFAULT_TARGET);
            let source=row.get_ref(0)?.as_str()?;
            let capture:i64=row.get(1)?;
            let start:i64=row.get(2)?;
            let end:i64=row.get(3)?;
            Ok(source==citation.source && capture>=snapshot.scope.from_ms && capture<snapshot.scope.to_ms
                && u64::try_from(start).ok()==Some(citation.start_us) && u64::try_from(end).ok()==Some(citation.end_us) && end>start
                && terms.iter().any(|term|term_matches(&term.text,script)||(searches_translation(&term.language,target)&&english.is_some_and(|value|term_matches(&term.text,value)))))
        },
    ).optional()?.unwrap_or(false);
    if !valid {
        return Err(Error::StorageIntegrity);
    }
    Ok(())
}

/// A complete zero-match result must be checked against all exact immutable cues.
pub(super) fn validate_membership(
    connection: &Connection,
    snapshot: &TaskEvidenceSnapshot,
    terms: &[MonitorTerm],
) -> Result<()> {
    if snapshot.evidence.more {
        return Ok(());
    }
    let mut scanned = Membership::default();
    let mut statement = connection.prepare(
        "SELECT t.id,c.ordinal,c.start_us,c.end_us,c.script,e.english,r.source_revision,r.starts_ms,tr.target FROM transcripts t JOIN capture_jobs r ON r.id=t.recording_id JOIN transcript_cues c ON c.transcript_id=t.id AND c.revision=t.revision LEFT JOIN translations tr ON tr.transcript_id=t.id AND tr.transcript_revision=t.revision AND tr.revision=?2 LEFT JOIN translation_cues e ON e.transcript_id=t.id AND e.transcript_revision=t.revision AND e.revision=?2 AND e.ordinal=c.ordinal AND e.state='translated' WHERE t.job_id=?1 AND t.revision=?3 AND t.recording_id=?4 AND t.kind='recognition' AND t.outcome='text' ORDER BY c.ordinal",
    )?;
    for entry in &snapshot.evidence.entries {
        if entry.transcript_outcome.as_deref() != Some("text") {
            continue;
        }
        let job = snapshot
            .jobs
            .iter()
            .find(|j| j.ordinal == entry.ordinal && j.stage == "recognition")
            .ok_or(Error::StorageIntegrity)?;
        let mut rows = statement.query(params![
            job.job_id,
            entry.translation_revision,
            entry.transcript_revision,
            entry.recording_id
        ])?;
        scanned.transcript_headers = 0;
        while let Some(row) = rows.next()? {
            check_member(row, snapshot, terms, entry, &mut scanned)?;
        }
    }
    if scanned.matched != snapshot.evidence.citations.len() {
        return Err(Error::StorageIntegrity);
    }
    Ok(())
}

#[derive(Default)]
struct Membership {
    matched: usize,
    headers: usize,
    transcript_headers: usize,
    examined: usize,
}

fn check_member(
    row: &Row<'_>,
    snapshot: &TaskEvidenceSnapshot,
    terms: &[MonitorTerm],
    entry: &TaskEvidenceEntry,
    scanned: &mut Membership,
) -> Result<()> {
    scanned.headers += 1;
    scanned.transcript_headers += 1;
    if scanned.headers > 512 || scanned.transcript_headers > 256 {
        return Err(Error::StorageIntegrity);
    }
    let script = text(row, 4, false)?.ok_or(Error::StorageIntegrity)?;
    let english = text(row, 5, true)?;
    let source = row
        .get_ref(6)?
        .as_str()
        .map_err(|_| Error::StorageIntegrity)?;
    let capture: i64 = row.get(7)?;
    let start: i64 = row.get(2)?;
    let end: i64 = row.get(3)?;
    if source != entry.source_revision
        || capture < snapshot.scope.from_ms
        || capture >= snapshot.scope.to_ms
        || start < 0
        || end <= start
    {
        return Err(Error::StorageIntegrity);
    }
    scanned.examined = scanned
        .examined
        .checked_add(script.len() + english.map_or(0, str::len))
        .ok_or(Error::StorageIntegrity)?;
    if scanned.examined > 4 * 1024 * 1024 {
        return Err(Error::StorageIntegrity);
    }
    let target = text(row, 8, true)?.unwrap_or(DEFAULT_TARGET);
    if !terms.iter().any(|term| {
        term_matches(&term.text, script)
            || (searches_translation(&term.language, target)
                && english.is_some_and(|value| term_matches(&term.text, value)))
    }) {
        return Ok(());
    }
    let citation = snapshot
        .evidence
        .citations
        .get(scanned.matched)
        .ok_or(Error::StorageIntegrity)?;
    let transcript = row
        .get_ref(0)?
        .as_str()
        .map_err(|_| Error::StorageIntegrity)?;
    let ordinal: u32 = row.get(1)?;
    if citation.transcript_id != transcript
        || citation.cue_ordinal != ordinal
        || u64::try_from(start).ok() != Some(citation.start_us)
        || u64::try_from(end).ok() != Some(citation.end_us)
        || citation.source != entry.source_revision
        || Some(&citation.recording_id) != entry.recording_id.as_ref()
        || Some(citation.transcript_revision) != entry.transcript_revision
        || citation.translation_revision != entry.translation_revision
    {
        return Err(Error::StorageIntegrity);
    }
    scanned.matched += 1;
    Ok(())
}
