//! Read-only revision comparison and dependent-artifact inspection (Operation 46).

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{
    Store,
    cue_media::{CueMedia, classify},
    query_work::{Limits, QueryWork},
    validate_key,
};
use crate::{Error, Result, archive::ArchiveMedia, translation::canonical_target};

const MAX_DIFF_CUES: usize = 256;
const MAX_DEPENDENTS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionMeta {
    pub revision: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_revision: Option<i64>,
    pub kind: String,
    pub profile: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_generation: Option<i64>,
    pub amount_micros: i64,
    pub created_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CueDiffKind {
    Added,
    Removed,
    Changed,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CueDiff {
    pub ordinal: u32,
    pub kind: CueDiffKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionComparison {
    pub input_id: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub left: RevisionMeta,
    pub right: RevisionMeta,
    pub changed_cues: u32,
    pub unchanged_cues: u32,
    pub diffs: Vec<CueDiff>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependentTranslation {
    pub revision: i64,
    pub target: String,
    pub profile: String,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependentFinding {
    pub monitor_id: String,
    pub finding_id: String,
    pub transcript_revision: i64,
    pub translation_revision: i64,
    pub cue_ordinal: u32,
    pub stale_transcript: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependentBriefing {
    pub monitor_id: String,
    pub briefing_id: String,
    pub finding_id: String,
    pub stale_transcript: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependentClaim {
    pub claim_id: String,
    pub sighting_id: String,
    pub transcript_revision: i64,
    pub stale_transcript: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionDependencies {
    pub input_id: String,
    pub transcript_revision: i64,
    pub latest_transcript_revision: i64,
    pub stale: bool,
    pub media: ArchiveMedia,
    pub translations: Vec<DependentTranslation>,
    pub findings: Vec<DependentFinding>,
    pub briefings: Vec<DependentBriefing>,
    pub claims: Vec<DependentClaim>,
    pub truncated: bool,
}

#[derive(Clone)]
struct CueEntry {
    start_us: Option<u64>,
    end_us: Option<u64>,
    text: Option<String>,
    reason: Option<String>,
}

impl Store {
    /// Compare two stored transcript revisions (when `target` is `None`) or two stored
    /// translation revisions for `transcript_revision` and `target`.
    /// # Errors
    /// Rejects invalid IDs/revisions, identical revisions, or missing stored revisions.
    pub fn compare_revisions(
        &self,
        id: &str,
        left_revision: i64,
        right_revision: i64,
        transcript_revision: Option<i64>,
        target: Option<&str>,
    ) -> Result<RevisionComparison> {
        validate_key(id, "analysis ID")?;
        if left_revision <= 0 || right_revision <= 0 || left_revision == right_revision {
            return Err(Error::InvalidInput("distinct positive revisions required"));
        }
        let _work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
        match target {
            None => compare_transcripts(&self.connection, id, left_revision, right_revision),
            Some(raw_target) => {
                let target = canonical_target(raw_target)?;
                let tr_rev = match transcript_revision {
                    Some(rev) if rev > 0 => rev,
                    Some(_) => return Err(Error::InvalidInput("transcript revision")),
                    None => {
                        latest_transcript_revision(&self.connection, id)?.ok_or(Error::NotFound)?
                    }
                };
                compare_translations(
                    &self.connection,
                    id,
                    tr_rev,
                    &target,
                    left_revision,
                    right_revision,
                )
            }
        }
    }

    /// Inspect every dependent translation, finding, briefing, and claim referencing one
    /// transcript revision without mutating any state or scheduling recomputation.
    /// # Errors
    /// Returns `NotFound` when the transcript revision does not exist.
    pub fn revision_dependencies(
        &self,
        id: &str,
        transcript_revision: Option<i64>,
    ) -> Result<RevisionDependencies> {
        validate_key(id, "analysis ID")?;
        let _work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
        let latest = latest_transcript_revision(&self.connection, id)?.ok_or(Error::NotFound)?;
        let rev = match transcript_revision {
            Some(value) if value > 0 => value,
            Some(_) => return Err(Error::InvalidInput("transcript revision")),
            None => latest,
        };
        let (recording_id, media_sha256): (String, String) = self
            .connection
            .query_row(
                "SELECT recording_id, media_sha256 FROM transcripts WHERE id = ?1 AND revision = ?2",
                params![id, rev],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let stale = rev < latest;
        let media = media_state(&self.connection, &recording_id, &media_sha256)?;
        let mut truncated = false;
        let translations = load_dep_translations(&self.connection, id, rev, &mut truncated)?;
        let findings = load_dep_findings(&self.connection, id, rev, latest, &mut truncated)?;
        let briefings = load_dep_briefings(&self.connection, id, rev, latest, &mut truncated)?;
        let claims = load_dep_claims(&self.connection, id, rev, latest, &mut truncated)?;
        Ok(RevisionDependencies {
            input_id: id.to_owned(),
            transcript_revision: rev,
            latest_transcript_revision: latest,
            stale,
            media,
            translations,
            findings,
            briefings,
            claims,
            truncated,
        })
    }
}

fn latest_transcript_revision(connection: &Connection, id: &str) -> Result<Option<i64>> {
    connection
        .query_row(
            "SELECT max(revision) FROM transcripts WHERE id = ?1",
            [id],
            |row| row.get(0),
        )
        .map_err(Into::into)
}

fn compare_transcripts(
    connection: &Connection,
    id: &str,
    left_rev: i64,
    right_rev: i64,
) -> Result<RevisionComparison> {
    let left = load_transcript_meta(connection, id, left_rev)?.ok_or(Error::NotFound)?;
    let right = load_transcript_meta(connection, id, right_rev)?.ok_or(Error::NotFound)?;
    let left_cues = load_transcript_cues(connection, id, left_rev)?;
    let right_cues = load_transcript_cues(connection, id, right_rev)?;
    let (diffs, changed, unchanged, truncated) = diff_cue_maps(&left_cues, &right_cues);
    Ok(RevisionComparison {
        input_id: id.to_owned(),
        scope: "transcript".into(),
        transcript_revision: None,
        target: None,
        left,
        right,
        changed_cues: changed,
        unchanged_cues: unchanged,
        diffs,
        truncated,
    })
}

fn compare_translations(
    connection: &Connection,
    id: &str,
    transcript_revision: i64,
    target: &str,
    left_rev: i64,
    right_rev: i64,
) -> Result<RevisionComparison> {
    let left = load_translation_meta(connection, id, transcript_revision, left_rev)?
        .ok_or(Error::NotFound)?;
    let right = load_translation_meta(connection, id, transcript_revision, right_rev)?
        .ok_or(Error::NotFound)?;
    if left.target.as_deref() != Some(target) || right.target.as_deref() != Some(target) {
        return Err(Error::InvalidInput("translation target mismatch"));
    }
    let left_cues = load_translation_cues(connection, id, transcript_revision, left_rev)?;
    let right_cues = load_translation_cues(connection, id, transcript_revision, right_rev)?;
    let (diffs, changed, unchanged, truncated) = diff_cue_maps(&left_cues, &right_cues);
    Ok(RevisionComparison {
        input_id: id.to_owned(),
        scope: "translation".into(),
        transcript_revision: Some(transcript_revision),
        target: Some(target.to_owned()),
        left,
        right,
        changed_cues: changed,
        unchanged_cues: unchanged,
        diffs,
        truncated,
    })
}

fn load_transcript_meta(
    connection: &Connection,
    id: &str,
    revision: i64,
) -> Result<Option<RevisionMeta>> {
    connection
        .query_row(
            "SELECT t.revision, t.parent_revision, t.kind, t.profile, t.profile_sha256, t.job_id, t.job_generation, coalesce(d.amount_micros, 0), t.created_ms
             FROM transcripts t
             LEFT JOIN analysis_decisions d ON d.transcript_id = t.id AND d.transcript_revision = t.revision
             WHERE t.id = ?1 AND t.revision = ?2",
            params![id, revision],
            |row| {
                Ok(RevisionMeta {
                    revision: row.get(0)?,
                    parent_revision: row.get(1)?,
                    kind: row.get(2)?,
                    profile: row.get(3)?,
                    profile_sha256: row.get(4)?,
                    target: None,
                    job_id: row.get(5)?,
                    job_generation: row.get(6)?,
                    amount_micros: row.get(7)?,
                    created_ms: row.get(8)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
}

fn load_translation_meta(
    connection: &Connection,
    id: &str,
    transcript_revision: i64,
    revision: i64,
) -> Result<Option<RevisionMeta>> {
    connection
        .query_row(
            "SELECT revision, profile, profile_sha256, target, job_id, job_generation, amount_micros, created_ms
             FROM translations
             WHERE transcript_id = ?1 AND transcript_revision = ?2 AND revision = ?3",
            params![id, transcript_revision, revision],
            |row| {
                Ok(RevisionMeta {
                    revision: row.get(0)?,
                    parent_revision: None,
                    kind: "translation".into(),
                    profile: row.get(1)?,
                    profile_sha256: Some(row.get(2)?),
                    target: Some(row.get(3)?),
                    job_id: Some(row.get(4)?),
                    job_generation: Some(row.get(5)?),
                    amount_micros: row.get(6)?,
                    created_ms: row.get(7)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
}

fn load_transcript_cues(
    connection: &Connection,
    id: &str,
    revision: i64,
) -> Result<BTreeMap<u32, CueEntry>> {
    let mut statement = connection.prepare(
        "SELECT ordinal, start_us, end_us, script FROM transcript_cues WHERE transcript_id = ?1 AND revision = ?2 ORDER BY ordinal",
    )?;
    let mut rows = statement.query(params![id, revision])?;
    let mut map = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let ordinal: u32 = row.get(0)?;
        let start_us = u64::try_from(row.get::<_, i64>(1)?).ok();
        let end_us = u64::try_from(row.get::<_, i64>(2)?).ok();
        let script: String = row.get(3)?;
        map.insert(
            ordinal,
            CueEntry {
                start_us,
                end_us,
                text: Some(script),
                reason: None,
            },
        );
    }
    Ok(map)
}

fn load_translation_cues(
    connection: &Connection,
    id: &str,
    transcript_revision: i64,
    revision: i64,
) -> Result<BTreeMap<u32, CueEntry>> {
    let mut statement = connection.prepare(
        "SELECT tc.ordinal, c.start_us, c.end_us, tc.english, tc.reason
         FROM translation_cues tc
         JOIN transcript_cues c ON c.transcript_id = tc.transcript_id AND c.revision = tc.transcript_revision AND c.ordinal = tc.ordinal
         WHERE tc.transcript_id = ?1 AND tc.transcript_revision = ?2 AND tc.revision = ?3
         ORDER BY tc.ordinal",
    )?;
    let mut rows = statement.query(params![id, transcript_revision, revision])?;
    let mut map = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let ordinal: u32 = row.get(0)?;
        let start_us = u64::try_from(row.get::<_, i64>(1)?).ok();
        let end_us = u64::try_from(row.get::<_, i64>(2)?).ok();
        map.insert(
            ordinal,
            CueEntry {
                start_us,
                end_us,
                text: row.get(3)?,
                reason: row.get(4)?,
            },
        );
    }
    Ok(map)
}

fn diff_cue_maps(
    left: &BTreeMap<u32, CueEntry>,
    right: &BTreeMap<u32, CueEntry>,
) -> (Vec<CueDiff>, u32, u32, bool) {
    let mut ordinals: Vec<u32> = left.keys().chain(right.keys()).copied().collect();
    ordinals.sort_unstable();
    ordinals.dedup();
    let mut diffs = Vec::new();
    let mut changed = 0_u32;
    let mut unchanged = 0_u32;
    let mut truncated = false;
    for ordinal in ordinals {
        let l = left.get(&ordinal);
        let r = right.get(&ordinal);
        let kind = match (l, r) {
            (None, Some(_)) => CueDiffKind::Added,
            (Some(_), None) => CueDiffKind::Removed,
            (Some(a), Some(b))
                if a.text == b.text
                    && a.reason == b.reason
                    && a.start_us == b.start_us
                    && a.end_us == b.end_us =>
            {
                CueDiffKind::Unchanged
            }
            _ => CueDiffKind::Changed,
        };
        if kind == CueDiffKind::Unchanged {
            unchanged = unchanged.saturating_add(1);
            continue;
        }
        changed = changed.saturating_add(1);
        if diffs.len() >= MAX_DIFF_CUES {
            truncated = true;
            continue;
        }
        diffs.push(CueDiff {
            ordinal,
            kind,
            start_us: r
                .and_then(|e| e.start_us)
                .or_else(|| l.and_then(|e| e.start_us)),
            end_us: r
                .and_then(|e| e.end_us)
                .or_else(|| l.and_then(|e| e.end_us)),
            left_text: l.and_then(|e| e.text.clone()),
            right_text: r.and_then(|e| e.text.clone()),
            left_reason: l.and_then(|e| e.reason.clone()),
            right_reason: r.and_then(|e| e.reason.clone()),
        });
    }
    (diffs, changed, unchanged, truncated)
}

fn media_state(
    connection: &Connection,
    recording_id: &str,
    media_sha256: &str,
) -> Result<ArchiveMedia> {
    let row: Option<(String, Option<String>)> = connection
        .query_row(
            "SELECT storage_state, sha256 FROM recordings WHERE id = ?1",
            [recording_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((storage_state, recording_sha256)) = row else {
        return Ok(ArchiveMedia::Missing);
    };
    let single_match = recording_sha256.as_deref() == Some(media_sha256);
    if single_match {
        return Ok(match storage_state.as_str() {
            "retained" | "reserved" => ArchiveMedia::Retained,
            "expired" => ArchiveMedia::Expired,
            _ => ArchiveMedia::Missing,
        });
    }
    let cue = classify(connection, recording_id, media_sha256, 0, i64::MAX)?;
    Ok(match cue {
        CueMedia::Retained => ArchiveMedia::Retained,
        CueMedia::Expired | CueMedia::Released => ArchiveMedia::Expired,
        CueMedia::Missing | CueMedia::Unavailable => ArchiveMedia::Missing,
    })
}

fn load_dep_translations(
    connection: &Connection,
    id: &str,
    transcript_revision: i64,
    truncated: &mut bool,
) -> Result<Vec<DependentTranslation>> {
    let mut statement = connection.prepare(
        "SELECT t.revision, t.target, t.profile,
                EXISTS (SELECT 1 FROM translations n
                        WHERE n.transcript_id = t.transcript_id
                          AND n.transcript_revision = t.transcript_revision
                          AND n.target = t.target AND n.revision > t.revision)
         FROM translations t
         WHERE t.transcript_id = ?1 AND t.transcript_revision = ?2
         ORDER BY t.target, t.revision",
    )?;
    let mut rows = statement.query(params![id, transcript_revision])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        if items.len() >= MAX_DEPENDENTS {
            *truncated = true;
            break;
        }
        items.push(DependentTranslation {
            revision: row.get(0)?,
            target: row.get(1)?,
            profile: row.get(2)?,
            stale: row.get(3)?,
        });
    }
    Ok(items)
}

fn load_dep_findings(
    connection: &Connection,
    id: &str,
    transcript_revision: i64,
    latest: i64,
    truncated: &mut bool,
) -> Result<Vec<DependentFinding>> {
    let mut statement = connection.prepare(
        "SELECT monitor_id, id, transcript_revision, translation_revision, cue_ordinal
         FROM monitor_findings
         WHERE transcript_id = ?1 AND transcript_revision <= ?2
         ORDER BY monitor_id, id",
    )?;
    let mut rows = statement.query(params![id, transcript_revision])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        if items.len() >= MAX_DEPENDENTS {
            *truncated = true;
            break;
        }
        let rev: i64 = row.get(2)?;
        items.push(DependentFinding {
            monitor_id: row.get(0)?,
            finding_id: row.get(1)?,
            transcript_revision: rev,
            translation_revision: row.get(3)?,
            cue_ordinal: row.get(4)?,
            stale_transcript: rev < latest,
        });
    }
    Ok(items)
}

fn load_dep_briefings(
    connection: &Connection,
    id: &str,
    transcript_revision: i64,
    latest: i64,
    truncated: &mut bool,
) -> Result<Vec<DependentBriefing>> {
    let mut statement = connection.prepare(
        "SELECT m.monitor_id, m.briefing_id, m.finding_id, f.transcript_revision
         FROM monitor_briefing_members m
         JOIN monitor_findings f ON f.monitor_id = m.monitor_id AND f.id = m.finding_id
         WHERE f.transcript_id = ?1 AND f.transcript_revision <= ?2
         ORDER BY m.monitor_id, m.briefing_id, m.finding_id",
    )?;
    let mut rows = statement.query(params![id, transcript_revision])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        if items.len() >= MAX_DEPENDENTS {
            *truncated = true;
            break;
        }
        let rev: i64 = row.get(3)?;
        items.push(DependentBriefing {
            monitor_id: row.get(0)?,
            briefing_id: row.get(1)?,
            finding_id: row.get(2)?,
            stale_transcript: rev < latest,
        });
    }
    Ok(items)
}

fn load_dep_claims(
    connection: &Connection,
    id: &str,
    transcript_revision: i64,
    latest: i64,
    truncated: &mut bool,
) -> Result<Vec<DependentClaim>> {
    let mut statement = connection.prepare(
        "SELECT cs.claim_id, cs.id, coalesce(cs.transcript_revision, f.transcript_revision)
         FROM claim_sightings cs
         LEFT JOIN monitor_findings f ON f.monitor_id = cs.monitor_id AND f.id = cs.finding_id
         WHERE coalesce(cs.transcript_id, f.transcript_id) = ?1
           AND coalesce(cs.transcript_revision, f.transcript_revision) <= ?2
         ORDER BY cs.claim_id, cs.id",
    )?;
    let mut rows = statement.query(params![id, transcript_revision])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        if items.len() >= MAX_DEPENDENTS {
            *truncated = true;
            break;
        }
        let rev: i64 = row.get(2)?;
        items.push(DependentClaim {
            claim_id: row.get(0)?,
            sighting_id: row.get(1)?,
            transcript_revision: rev,
            stale_transcript: rev < latest,
        });
    }
    Ok(items)
}

impl Store {
    pub(crate) fn bundle_transcript_row(
        &self,
        id: &str,
        revision: i64,
    ) -> Result<crate::report_bundle::BundleTranscript> {
        let _work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
        self.connection
            .query_row(
                "SELECT t.id, t.revision, t.analysis_revision, t.recording_id, t.media_sha256,
                        t.kind, t.outcome, t.parent_revision, t.profile, t.profile_sha256,
                        t.job_id, t.job_generation,
                        EXISTS (SELECT 1 FROM transcripts n WHERE n.id = t.id AND n.revision > t.revision AND n.kind IN ('recognition', 'correction') AND n.outcome = 'text'),
                        coalesce(d.amount_micros, 0), t.created_ms
                 FROM transcripts t
                 LEFT JOIN analysis_decisions d ON d.transcript_id = t.id AND d.transcript_revision = t.revision
                 WHERE t.id = ?1 AND t.revision = ?2",
                params![id, revision],
                |row| {
                    Ok(crate::report_bundle::BundleTranscript {
                        id: row.get(0)?,
                        revision: row.get(1)?,
                        analysis_revision: row.get(2)?,
                        recording_id: row.get(3)?,
                        media_sha256: row.get(4)?,
                        kind: row.get(5)?,
                        outcome: row.get(6)?,
                        parent_revision: row.get(7)?,
                        profile: row.get(8)?,
                        profile_sha256: row.get(9)?,
                        job_id: row.get(10)?,
                        job_generation: row.get(11)?,
                        stale: row.get(12)?,
                        amount_micros: row.get(13)?,
                        created_ms: row.get(14)?,
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound)
    }

    pub(crate) fn bundle_translation_row(
        &self,
        transcript_id: &str,
        transcript_revision: i64,
        revision: i64,
    ) -> Result<crate::report_bundle::BundleTranslation> {
        let _work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
        self.connection
            .query_row(
                "SELECT t.transcript_id, t.transcript_revision, t.revision, t.target, t.profile,
                        t.profile_sha256, t.job_id, t.job_generation,
                        EXISTS (SELECT 1 FROM translations n WHERE n.transcript_id = t.transcript_id AND n.transcript_revision = t.transcript_revision AND n.target = t.target AND n.revision > t.revision),
                        t.amount_micros, t.created_ms
                 FROM translations t
                 WHERE t.transcript_id = ?1 AND t.transcript_revision = ?2 AND t.revision = ?3",
                params![transcript_id, transcript_revision, revision],
                |row| {
                    Ok(crate::report_bundle::BundleTranslation {
                        transcript_id: row.get(0)?,
                        transcript_revision: row.get(1)?,
                        revision: row.get(2)?,
                        target: row.get(3)?,
                        profile: row.get(4)?,
                        profile_sha256: row.get(5)?,
                        job_id: row.get(6)?,
                        job_generation: row.get(7)?,
                        stale: row.get(8)?,
                        amount_micros: row.get(9)?,
                        created_ms: row.get(10)?,
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound)
    }

    pub(crate) fn bundle_language_evidence_rows(
        &self,
        transcript_id: &str,
        transcript_revision: i64,
    ) -> Result<Vec<serde_json::Value>> {
        let _work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
        let mut statement = self.connection.prepare(
            "SELECT payload_json FROM language_evidence
             WHERE transcript_id = ?1 AND transcript_revision = ?2
             ORDER BY id, revision",
        )?;
        let mut rows = statement.query(params![transcript_id, transcript_revision])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            let text: String = row.get(0)?;
            items.push(serde_json::from_str(&text)?);
        }
        Ok(items)
    }
}
