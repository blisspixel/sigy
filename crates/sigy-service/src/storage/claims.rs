//! Manual claim storage. Only these functions insert a claim row.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::{Store, validate_key};
use crate::{
    Error, Result,
    archive::{ArchiveHit, ArchiveQuery},
    claim::{
        CANDIDATE_FINDING_LIMIT, CLAIM_LIMIT, ClaimBasis, ClaimBasisReason, ClaimCandidate,
        ClaimCandidateFinding, ClaimCandidatePage, ClaimCarrier, ClaimEvidenceKind,
        ClaimEvidenceLink, ClaimRelation, ClaimSighting, ClaimStatus, ClaimTextRevision,
        ClaimTimeline, ClaimView, EVIDENCE_LIMIT, NOTE_CHARS, SIGHTING_LIMIT, STATUS_LIMIT,
        TEXT_CHARS, TEXT_REVISION_LIMIT,
    },
    monitor::FindingOriginal,
    news::dedup::{normalized_sha256, resolve_repetition_group, simhash64},
};

const ORIGIN: &str = "user";
const UNSPECIFIED: &str = "unspecified";
const UNKNOWN_SOURCE: &str = "unknown";

fn findings_for_hit(
    connection: &rusqlite::Connection,
    hit: &ArchiveHit,
    translation_revision: i64,
) -> Result<(Vec<ClaimCandidateFinding>, bool)> {
    let limit = CANDIDATE_FINDING_LIMIT.saturating_add(1);
    let sql = format!(
        "SELECT monitor_id, id, original_state FROM monitor_findings \
         WHERE transcript_id = ?1 AND transcript_revision = ?2 AND translation_revision = ?3 \
         AND cue_ordinal = ?4 AND recording_id = ?5 ORDER BY monitor_id, id LIMIT {limit}"
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map(
        params![
            hit.transcript_id,
            hit.transcript_revision,
            translation_revision,
            hit.cue_ordinal,
            hit.recording_id
        ],
        |row| {
            Ok(ClaimCandidateFinding {
                monitor_id: row.get(0)?,
                finding_id: row.get(1)?,
                original_state: row.get(2)?,
            })
        },
    )?;
    let mut findings = Vec::new();
    for row in rows {
        let finding = row?;
        if !matches!(
            finding.original_state.as_str(),
            "retained" | "missing" | "expired"
        ) {
            return Err(Error::CatalogIntegrity);
        }
        findings.push(finding);
    }
    let more_findings = findings.len() > CANDIDATE_FINDING_LIMIT;
    findings.truncate(CANDIDATE_FINDING_LIMIT);
    Ok((findings, more_findings))
}

fn retained_hit(
    connection: &rusqlite::Connection,
    hit: &ArchiveHit,
    translation_revision: i64,
) -> Result<bool> {
    let passage = match super::findings::require_retained_passage(
        connection,
        &hit.transcript_id,
        hit.transcript_revision,
        translation_revision,
        hit.cue_ordinal,
    ) {
        Ok(passage) => passage,
        Err(Error::InvalidInput(_) | Error::NotFound | Error::Analysis("finding-range")) => {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    let start = u64::try_from(passage.start_us).ok();
    let end = u64::try_from(passage.end_us).ok();
    Ok(passage.recording_id == hit.recording_id
        && start == Some(hit.start_us)
        && end == Some(hit.end_us))
}

/// Fields of one evidence link. The origin is always the user.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EvidenceRequest<'a> {
    pub claim: &'a str,
    pub evidence: &'a str,
    pub sighting: &'a str,
    pub kind: ClaimEvidenceKind,
    pub note: &'a str,
    pub relation: Option<ClaimRelation>,
}

/// One user status change. It cites an evidence link that is already stored.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StatusRequest<'a> {
    pub claim: &'a str,
    pub expected_revision: i64,
    pub status: ClaimStatus,
    pub evidence: &'a str,
}

/// One retained cue. This does not insert a finding.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PassageRequest<'a> {
    pub claim: &'a str,
    pub sighting: &'a str,
    pub transcript_id: &'a str,
    pub transcript_revision: i64,
    pub translation_revision: i64,
    pub cue_ordinal: u32,
}

impl Store {
    /// Store a new claim, or return it when the same first text is repeated.
    ///
    /// # Errors
    /// A different text for an existing id conflicts and writes nothing.
    /// Empty text, control characters, and a full library are refused.
    pub(crate) fn create_claim(&mut self, id: &str, text: &str, now: i64) -> Result<ClaimView> {
        let text = bounded_text(text, TEXT_CHARS, "claim text")?;
        validate_key(id, "claim ID")?;
        clock(now)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if load_created(&tx, id)?.is_some() {
            let page = load(&tx, id)?;
            if page.revisions.len() == 1 && page.text == text {
                tx.commit()?;
                return Ok(page);
            }
            return Err(Error::Analysis("claim-conflict"));
        }
        ensure_room(
            &tx,
            "SELECT count(*) FROM claims",
            CLAIM_LIMIT,
            "claim-limit",
        )?;
        tx.execute(
            "INSERT INTO claims(id, created_ms) VALUES (?1, ?2)",
            params![id, now],
        )
        .map_err(claim_error)?;
        tx.execute(
            "INSERT INTO claim_revisions(claim_id, revision, text, created_ms) VALUES (?1, 1, ?2, ?3)",
            params![id, text, now],
        )
        .map_err(claim_error)?;
        super::publication_log::append_in_tx(
            &tx,
            super::publication_log::PublicationKind::ClaimRevision,
            id,
            "text:1",
            "",
            super::publication_log::PublicationOrigin::User,
            super::publication_log::ms_to_us(now),
        )?;
        commit_page(tx, id)
    }

    /// Append one text revision after the revision the user last saw.
    ///
    /// # Errors
    /// A missing claim is not found. The wrong expected revision conflicts and writes nothing.
    /// The same text changes nothing. Revision 65 is refused.
    pub(crate) fn revise_claim(
        &mut self,
        id: &str,
        expected_revision: i64,
        text: &str,
        now: i64,
    ) -> Result<ClaimView> {
        let text = bounded_text(text, TEXT_CHARS, "claim text")?;
        validate_key(id, "claim ID")?;
        clock(now)?;
        if !(1..=TEXT_REVISION_LIMIT).contains(&expected_revision) {
            return Err(Error::InvalidInput("claim revision"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(page) = load_optional(&tx, id)? else {
            return Err(Error::NotFound);
        };
        if page.text_revision != expected_revision {
            return Err(Error::Analysis("claim-conflict"));
        }
        if page.text == text {
            tx.commit()?;
            return Ok(page);
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM claim_revisions WHERE claim_id = ?1",
            [id],
            |row| row.get(0),
        )?;
        if count >= TEXT_REVISION_LIMIT {
            return Err(Error::Analysis("claim-revision-limit"));
        }
        let next = expected_revision + 1;
        tx.execute(
            "INSERT INTO claim_revisions(claim_id, revision, text, created_ms) VALUES (?1, ?2, ?3, ?4)",
            params![id, next, text, now],
        )
        .map_err(claim_error)?;
        super::publication_log::append_in_tx(
            &tx,
            super::publication_log::PublicationKind::ClaimRevision,
            id,
            &format!("text:{next}"),
            "",
            super::publication_log::PublicationOrigin::User,
            super::publication_log::ms_to_us(now),
        )?;
        commit_page(tx, id)
    }

    /// List claim ids in identifier order.
    ///
    /// # Errors
    /// Returns a catalog read error.
    pub(crate) fn claim_ids(&self) -> Result<Vec<String>> {
        let mut statement = self
            .connection
            .prepare("SELECT id FROM claims ORDER BY id")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Error::from)
    }

    /// Keep finding hits, and retained cues that have no finding. This writes nothing.
    ///
    /// # Errors
    /// Refuses an invalid query. A stored original state outside the finding check is
    /// a catalog integrity failure. A cue that is not retained is omitted.
    pub(crate) fn claim_candidates(&self, query: ArchiveQuery) -> Result<ClaimCandidatePage> {
        let searched = self.archive_search(query)?;
        let mut candidates = Vec::new();
        for hit in &searched.hits {
            let Some(translation_revision) = hit.translation_revision else {
                continue;
            };
            let (findings, more_findings) =
                findings_for_hit(&self.connection, hit, translation_revision)?;
            if findings.is_empty() && !retained_hit(&self.connection, hit, translation_revision)? {
                continue;
            }
            candidates.push(ClaimCandidate {
                source: hit.source.clone(),
                recording_id: hit.recording_id.clone(),
                transcript_id: hit.transcript_id.clone(),
                transcript_revision: hit.transcript_revision,
                translation_revision,
                translation_target: hit.translation_target.clone(),
                cue_ordinal: hit.cue_ordinal,
                start_us: hit.start_us,
                end_us: hit.end_us,
                original: hit.original.clone(),
                english: hit.english.clone(),
                stale_transcript: hit.stale_transcript,
                stale_translation: hit.stale_translation,
                findings,
                more_findings,
            });
        }
        Ok(ClaimCandidatePage {
            query: searched.query,
            hits_read: u32::try_from(searched.hits.len()).map_err(|_| Error::StorageIntegrity)?,
            candidates,
            stopped: searched.stopped,
        })
    }

    /// Read one claim. A newer transcript or translation is stale and is not rewritten.
    ///
    /// # Errors
    /// Returns not found when that claim was never stored.
    pub(crate) fn claim(&self, id: &str) -> Result<ClaimView> {
        validate_key(id, "claim ID")?;
        load(&self.connection, id)
    }

    /// Link one stored finding. The same finding for the same sighting id writes nothing.
    ///
    /// # Errors
    /// A missing claim or finding writes nothing. A cue that is not that finding is refused
    /// here. One retained cue uses [`Self::add_passage`]. The same sighting id with a
    /// different citation conflicts.
    pub(crate) fn add_sighting(
        &mut self,
        claim: &str,
        sighting: &str,
        monitor: &str,
        finding: &str,
        now: i64,
    ) -> Result<ClaimView> {
        validate_key(claim, "claim ID")?;
        validate_key(sighting, "sighting ID")?;
        validate_key(monitor, "monitor ID")?;
        validate_key(finding, "finding ID")?;
        clock(now)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if load_created(&tx, claim)?.is_none() {
            return Err(Error::NotFound);
        }
        if let Some(stored) = sighting_link(&tx, claim, sighting)? {
            if stored.monitor_id.as_deref() == Some(monitor)
                && stored.finding_id.as_deref() == Some(finding)
            {
                return commit_page(tx, claim);
            }
            return Err(Error::Analysis("claim-conflict"));
        }
        if !finding_exists(&tx, monitor, finding)? {
            return Err(Error::InvalidInput("claim sighting; link a stored finding"));
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM claim_sightings WHERE claim_id = ?1",
            [claim],
            |row| row.get(0),
        )?;
        if count >= SIGHTING_LIMIT {
            return Err(Error::Analysis("claim-sighting-limit"));
        }
        tx.execute(
            "INSERT INTO claim_sightings(claim_id, id, monitor_id, finding_id, created_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![claim, sighting, monitor, finding, now],
        )
        .map_err(claim_error)?;
        super::publication_log::append_in_tx(
            &tx,
            super::publication_log::PublicationKind::ClaimRevision,
            claim,
            &format!("sighting:{sighting}"),
            finding,
            super::publication_log::PublicationOrigin::User,
            super::publication_log::ms_to_us(now),
        )?;
        commit_page(tx, claim)
    }

    /// Link one retained cue. The same cue for the same sighting id writes nothing.
    ///
    /// # Errors
    /// A missing claim, transcript, cue, or translation writes nothing. A cue that is not
    /// retained writes nothing. The same sighting id with a different citation conflicts.
    pub(crate) fn add_passage(
        &mut self,
        request: PassageRequest<'_>,
        now: i64,
    ) -> Result<ClaimView> {
        validate_key(request.claim, "claim ID")?;
        validate_key(request.sighting, "sighting ID")?;
        clock(now)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if load_created(&tx, request.claim)?.is_none() {
            return Err(Error::NotFound);
        }
        if let Some(stored) = sighting_link(&tx, request.claim, request.sighting)? {
            if same_passage(&stored, &request) {
                return commit_page(tx, request.claim);
            }
            return Err(Error::Analysis("claim-conflict"));
        }
        let passage = super::findings::require_retained_passage(
            &tx,
            request.transcript_id,
            request.transcript_revision,
            request.translation_revision,
            request.cue_ordinal,
        )?;
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM claim_sightings WHERE claim_id = ?1",
            [request.claim],
            |row| row.get(0),
        )?;
        if count >= SIGHTING_LIMIT {
            return Err(Error::Analysis("claim-sighting-limit"));
        }
        tx.execute(
            "INSERT INTO claim_sightings(claim_id, id, monitor_id, finding_id, transcript_id, transcript_revision, translation_revision, cue_ordinal, recording_id, original_state, start_us, end_us, created_ms) VALUES (?1, ?2, NULL, NULL, ?3, ?4, ?5, ?6, ?7, 'retained', ?8, ?9, ?10)",
            params![
                request.claim,
                request.sighting,
                request.transcript_id,
                request.transcript_revision,
                request.translation_revision,
                request.cue_ordinal,
                passage.recording_id,
                passage.start_us,
                passage.end_us,
                now
            ],
        )
        .map_err(claim_error)?;
        super::publication_log::append_in_tx(
            &tx,
            super::publication_log::PublicationKind::ClaimRevision,
            request.claim,
            &format!("sighting:{}", request.sighting),
            request.transcript_id,
            super::publication_log::PublicationOrigin::User,
            super::publication_log::ms_to_us(now),
        )?;
        commit_page(tx, request.claim)
    }

    /// Store one evidence link. The same id and fields write nothing.
    ///
    /// # Errors
    /// The sighting must already belong to this claim. A different body for the same id conflicts.
    pub(crate) fn add_evidence(
        &mut self,
        request: EvidenceRequest<'_>,
        now: i64,
    ) -> Result<ClaimView> {
        let note = bounded_text(request.note, NOTE_CHARS, "claim note")?;
        validate_key(request.claim, "claim ID")?;
        validate_key(request.evidence, "evidence ID")?;
        validate_key(request.sighting, "sighting ID")?;
        clock(now)?;
        let relation = request.relation.map_or(UNSPECIFIED, ClaimRelation::as_str);
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if load_created(&tx, request.claim)?.is_none() {
            return Err(Error::NotFound);
        }
        if let Some(stored) = evidence_row(&tx, request.claim, request.evidence)? {
            if stored.sighting_id == request.sighting
                && stored.kind == request.kind
                && stored.note == note
                && stored.relation == relation
                && stored.origin == ORIGIN
            {
                return commit_page(tx, request.claim);
            }
            return Err(Error::Analysis("claim-conflict"));
        }
        if !sighting_exists(&tx, request.claim, request.sighting)? {
            return Err(Error::InvalidInput("claim evidence sighting"));
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM claim_evidence WHERE claim_id = ?1",
            [request.claim],
            |row| row.get(0),
        )?;
        if count >= EVIDENCE_LIMIT {
            return Err(Error::Analysis("claim-evidence-limit"));
        }
        tx.execute(
            "INSERT INTO claim_evidence(claim_id, id, sighting_id, kind, origin, note, relation, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                request.claim,
                request.evidence,
                request.sighting,
                request.kind.as_str(),
                ORIGIN,
                note,
                relation,
                now
            ],
        )
        .map_err(claim_error)?;
        super::publication_log::append_in_tx(
            &tx,
            super::publication_log::PublicationKind::ClaimRevision,
            request.claim,
            &format!("evidence:{}", request.evidence),
            request.sighting,
            super::publication_log::PublicationOrigin::User,
            super::publication_log::ms_to_us(now),
        )?;
        commit_page(tx, request.claim)
    }

    /// Append a status the user set. Unverified is the absence of a row and is not written here.
    ///
    /// # Errors
    /// The expected revision is the current count of status rows. A mismatch conflicts.
    /// A missing evidence link writes nothing. No status is chosen by this function.
    pub(crate) fn set_claim_status(
        &mut self,
        request: StatusRequest<'_>,
        now: i64,
    ) -> Result<ClaimView> {
        validate_key(request.claim, "claim ID")?;
        validate_key(request.evidence, "evidence ID")?;
        clock(now)?;
        if !(0..=STATUS_LIMIT).contains(&request.expected_revision) {
            return Err(Error::InvalidInput("claim revision"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if load_created(&tx, request.claim)?.is_none() {
            return Err(Error::NotFound);
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM claim_status WHERE claim_id = ?1",
            [request.claim],
            |row| row.get(0),
        )?;
        if count != request.expected_revision {
            return Err(Error::Analysis("claim-conflict"));
        }
        if count >= STATUS_LIMIT {
            return Err(Error::Analysis("claim-status-limit"));
        }
        let evidence_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM claim_evidence WHERE claim_id = ?1 AND id = ?2)",
            params![request.claim, request.evidence],
            |row| row.get(0),
        )?;
        if !evidence_exists {
            return Err(Error::InvalidInput("claim status evidence"));
        }
        tx.execute(
            "INSERT INTO claim_status(claim_id, revision, status, evidence_id, setter, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                request.claim,
                count + 1,
                request.status.as_str(),
                request.evidence,
                ORIGIN,
                now
            ],
        )
        .map_err(claim_error)?;
        super::publication_log::append_in_tx(
            &tx,
            super::publication_log::PublicationKind::ClaimRevision,
            request.claim,
            &format!("status:{}", count + 1),
            request.evidence,
            super::publication_log::PublicationOrigin::User,
            super::publication_log::ms_to_us(now),
        )?;
        commit_page(tx, request.claim)
    }

    pub(crate) fn audit_claims(&self) -> Result<()> {
        let invalid: bool =
            self.connection
                .query_row(include_str!("claims_audit.sql"), [], |row| row.get(0))?;
        if invalid {
            return Err(Error::CatalogIntegrity);
        }
        Ok(())
    }
}

const fn clock(now: i64) -> Result<()> {
    if now < 0 {
        return Err(Error::InvalidInput("claim clock"));
    }
    Ok(())
}

fn bounded_text(value: &str, max_chars: usize, field: &'static str) -> Result<String> {
    let text = value.trim();
    if text.is_empty()
        || text.len() > max_chars.saturating_mul(4)
        || text.chars().count() > max_chars
        || text.chars().any(char::is_control)
    {
        return Err(Error::InvalidInput(field));
    }
    Ok(text.to_owned())
}

fn ensure_room(
    connection: &rusqlite::Connection,
    sql: &str,
    limit: i64,
    code: &'static str,
) -> Result<()> {
    let count: i64 = connection.query_row(sql, [], |row| row.get(0))?;
    if count >= limit {
        return Err(Error::Analysis(code));
    }
    Ok(())
}

fn commit_page(tx: rusqlite::Transaction<'_>, id: &str) -> Result<ClaimView> {
    let page = load(&tx, id)?;
    tx.commit()?;
    Ok(page)
}

fn load_created(connection: &rusqlite::Connection, id: &str) -> Result<Option<i64>> {
    Ok(connection
        .query_row("SELECT created_ms FROM claims WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()?)
}

fn load_optional(connection: &rusqlite::Connection, id: &str) -> Result<Option<ClaimView>> {
    if load_created(connection, id)?.is_none() {
        return Ok(None);
    }
    Ok(Some(load(connection, id)?))
}

fn finding_exists(connection: &rusqlite::Connection, monitor: &str, finding: &str) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM monitor_findings WHERE monitor_id = ?1 AND id = ?2)",
        params![monitor, finding],
        |row| row.get(0),
    )?)
}

fn sighting_exists(connection: &rusqlite::Connection, claim: &str, sighting: &str) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM claim_sightings WHERE claim_id = ?1 AND id = ?2)",
        params![claim, sighting],
        |row| row.get(0),
    )?)
}

struct StoredLink {
    monitor_id: Option<String>,
    finding_id: Option<String>,
    transcript_id: Option<String>,
    transcript_revision: Option<i64>,
    translation_revision: Option<i64>,
    cue_ordinal: Option<i64>,
}

fn same_passage(stored: &StoredLink, request: &PassageRequest<'_>) -> bool {
    stored.monitor_id.is_none()
        && stored.finding_id.is_none()
        && stored.transcript_id.as_deref() == Some(request.transcript_id)
        && stored.transcript_revision == Some(request.transcript_revision)
        && stored.translation_revision == Some(request.translation_revision)
        && stored.cue_ordinal == Some(i64::from(request.cue_ordinal))
}

fn sighting_link(
    connection: &rusqlite::Connection,
    claim: &str,
    sighting: &str,
) -> Result<Option<StoredLink>> {
    Ok(connection
        .query_row(
            "SELECT monitor_id, finding_id, transcript_id, transcript_revision, translation_revision, cue_ordinal FROM claim_sightings WHERE claim_id = ?1 AND id = ?2",
            params![claim, sighting],
            |row| {
                Ok(StoredLink {
                    monitor_id: row.get(0)?,
                    finding_id: row.get(1)?,
                    transcript_id: row.get(2)?,
                    transcript_revision: row.get(3)?,
                    translation_revision: row.get(4)?,
                    cue_ordinal: row.get(5)?,
                })
            },
        )
        .optional()?)
}

struct StoredEvidence {
    sighting_id: String,
    kind: ClaimEvidenceKind,
    origin: String,
    note: String,
    relation: String,
}

fn evidence_row(
    connection: &rusqlite::Connection,
    claim: &str,
    evidence: &str,
) -> Result<Option<StoredEvidence>> {
    connection
        .query_row(
            "SELECT sighting_id, kind, origin, note, relation FROM claim_evidence WHERE claim_id = ?1 AND id = ?2",
            params![claim, evidence],
            |row| {
                let kind: String = row.get(1)?;
                Ok(StoredEvidence {
                    sighting_id: row.get(0)?,
                    kind: kind_from(&kind).ok_or(rusqlite::Error::InvalidQuery)?,
                    origin: row.get(2)?,
                    note: row.get(3)?,
                    relation: row.get(4)?,
                })
            },
        )
        .optional()
        .map_err(Error::from)
}

fn load(connection: &rusqlite::Connection, id: &str) -> Result<ClaimView> {
    let created_ms = load_created(connection, id)?.ok_or(Error::NotFound)?;
    let revisions = load_revisions(connection, id)?;
    let current = revisions.last().ok_or(Error::CatalogIntegrity)?;
    let sightings = load_sightings(connection, id)?;
    let evidence = load_evidence(connection, id)?;
    let current_status = load_status(connection, id)?;
    let timeline = ClaimTimeline {
        searched: ClaimTimeline::SEARCHED.to_owned(),
        library_search: false,
        languages: ClaimTimeline::LANGUAGES.to_owned(),
        window: window_of(&sightings),
        gaps: ClaimTimeline::GAPS.to_owned(),
    };
    let carriers = carriers_of(connection, id, &sightings)?;
    let basis = basis_of(connection, id, current_status.evidence.as_deref())?;
    Ok(ClaimView {
        id: id.to_owned(),
        created_ms,
        text_revision: current.revision,
        text: current.text.clone(),
        revisions,
        timeline,
        sightings,
        evidence,
        status: current_status.token,
        status_label: current_status.label,
        status_revision: current_status.revision,
        status_setter: current_status.setter,
        status_evidence: current_status.evidence,
        basis,
        carriers,
    })
}

const BASIS_SQL: &str = "SELECT e.sighting_id, s.finding_id, COALESCE(f.original_state, s.original_state), CASE WHEN s.finding_id IS NOT NULL THEN EXISTS (SELECT 1 FROM transcripts AS n WHERE n.id = f.transcript_id AND n.revision > f.transcript_revision AND n.kind = 'correction' AND n.outcome = 'text') ELSE EXISTS (SELECT 1 FROM transcripts AS n WHERE n.id = s.transcript_id AND n.revision > s.transcript_revision AND n.kind = 'correction' AND n.outcome = 'text') END, CASE WHEN s.finding_id IS NOT NULL THEN EXISTS (SELECT 1 FROM transcripts AS n WHERE n.id = f.transcript_id AND n.revision > f.transcript_revision AND n.kind = 'recognition' AND n.outcome = 'text') ELSE EXISTS (SELECT 1 FROM transcripts AS n WHERE n.id = s.transcript_id AND n.revision > s.transcript_revision AND n.kind = 'recognition' AND n.outcome = 'text') END, CASE WHEN cur.target IS NOT NULL THEN EXISTS (SELECT 1 FROM translations AS tr WHERE tr.transcript_id = cur.transcript_id AND tr.transcript_revision = cur.transcript_revision AND tr.target = cur.target AND tr.revision > cur.revision) ELSE 0 END FROM claim_evidence AS e JOIN claim_sightings AS s ON s.claim_id = e.claim_id AND s.id = e.sighting_id LEFT JOIN monitor_findings AS f ON f.monitor_id = s.monitor_id AND f.id = s.finding_id LEFT JOIN translations AS cur ON cur.transcript_id = COALESCE(f.transcript_id, s.transcript_id) AND cur.transcript_revision = COALESCE(f.transcript_revision, s.transcript_revision) AND cur.revision = COALESCE(f.translation_revision, s.translation_revision) WHERE e.claim_id = ?1 AND e.id = ?2";

struct BasisFacts {
    sighting_id: String,
    finding_id: Option<String>,
    original_state: String,
    correction: bool,
    recognition: bool,
    translation: bool,
}

fn basis_of(
    connection: &rusqlite::Connection,
    claim: &str,
    cited: Option<&str>,
) -> Result<ClaimBasis> {
    let Some(cited) = cited else {
        return Ok(ClaimBasis::unverified());
    };
    let found = connection
        .query_row(BASIS_SQL, params![claim, cited], read_basis)
        .optional()?;
    let Some(found) = found else {
        return Err(Error::CatalogIntegrity);
    };
    let reasons = basis_reasons(&found)?;
    let state = if reasons.is_empty() {
        "current"
    } else {
        "review"
    };
    Ok(ClaimBasis {
        state: state.to_owned(),
        evidence_id: Some(cited.to_owned()),
        sighting_id: Some(found.sighting_id),
        finding_id: found.finding_id,
        reasons,
    })
}

fn read_basis(row: &rusqlite::Row<'_>) -> rusqlite::Result<BasisFacts> {
    Ok(BasisFacts {
        sighting_id: row.get(0)?,
        finding_id: row.get(1)?,
        original_state: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
        correction: row.get(3)?,
        recognition: row.get(4)?,
        translation: row.get(5)?,
    })
}

fn basis_reasons(facts: &BasisFacts) -> Result<Vec<ClaimBasisReason>> {
    let mut reasons = Vec::new();
    if facts.correction {
        reasons.push(ClaimBasisReason::Correction);
    }
    if facts.recognition || facts.translation {
        reasons.push(ClaimBasisReason::Superseded);
    }
    match facts.original_state.as_str() {
        "retained" => {}
        "missing" => reasons.push(ClaimBasisReason::MissingMedia),
        "expired" => reasons.push(ClaimBasisReason::RetentionExpired),
        _ => return Err(Error::CatalogIntegrity),
    }
    Ok(reasons)
}

fn load_revisions(connection: &rusqlite::Connection, id: &str) -> Result<Vec<ClaimTextRevision>> {
    let mut statement = connection.prepare(
        "SELECT revision, text, created_ms FROM claim_revisions WHERE claim_id = ?1 ORDER BY revision",
    )?;
    let rows = statement.query_map([id], |row| {
        Ok(ClaimTextRevision {
            revision: row.get(0)?,
            text: row.get(1)?,
            created_ms: row.get(2)?,
        })
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Error::from)
}

fn load_sightings(connection: &rusqlite::Connection, id: &str) -> Result<Vec<ClaimSighting>> {
    let mut statement = connection.prepare(
        "SELECT s.id, s.monitor_id, s.finding_id, COALESCE(f.recording_id, s.recording_id), COALESCE(f.original_state, s.original_state), COALESCE(f.start_us, s.start_us), COALESCE(f.end_us, s.end_us), j.source_revision, src.name, CASE WHEN s.finding_id IS NOT NULL THEN EXISTS (SELECT 1 FROM transcripts AS n WHERE n.id = f.transcript_id AND n.revision > f.transcript_revision AND n.kind IN ('recognition', 'correction') AND n.outcome = 'text') ELSE EXISTS (SELECT 1 FROM transcripts AS n WHERE n.id = s.transcript_id AND n.revision > s.transcript_revision AND n.kind IN ('recognition', 'correction') AND n.outcome = 'text') END, CASE WHEN cur.target IS NOT NULL THEN EXISTS (SELECT 1 FROM translations AS tr WHERE tr.transcript_id = cur.transcript_id AND tr.transcript_revision = cur.transcript_revision AND tr.target = cur.target AND tr.revision > cur.revision) ELSE 0 END, s.transcript_id, s.transcript_revision, s.translation_revision, cur.target, s.cue_ordinal FROM claim_sightings AS s LEFT JOIN monitor_findings AS f ON f.monitor_id = s.monitor_id AND f.id = s.finding_id LEFT JOIN translations AS cur ON cur.transcript_id = COALESCE(f.transcript_id, s.transcript_id) AND cur.transcript_revision = COALESCE(f.transcript_revision, s.transcript_revision) AND cur.revision = COALESCE(f.translation_revision, s.translation_revision) LEFT JOIN capture_jobs AS j ON j.id = COALESCE(f.recording_id, s.recording_id) LEFT JOIN source_revisions AS src ON src.id = j.source_revision WHERE s.claim_id = ?1 ORDER BY s.created_ms, s.id",
    )?;
    let rows = statement.query_map([id], stored_sighting)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Error::from)
}

fn stored_sighting(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClaimSighting> {
    let original_state: String = row
        .get::<_, Option<String>>(4)?
        .ok_or(rusqlite::Error::InvalidQuery)?;
    let original = original_from(&original_state).ok_or(rusqlite::Error::InvalidQuery)?;
    let start: Option<i64> = row.get(5)?;
    let end: Option<i64> = row.get(6)?;
    let source: Option<String> = row.get(7)?;
    let stale_transcript: bool = row.get(9)?;
    let stale_translation: bool = row.get(10)?;
    let cue_ordinal = match row.get::<_, Option<i64>>(15)? {
        None => None,
        Some(value) => Some(u32::try_from(value).map_err(|_| rusqlite::Error::InvalidQuery)?),
    };
    Ok(ClaimSighting {
        id: row.get(0)?,
        monitor_id: row.get(1)?,
        finding_id: row.get(2)?,
        recording_id: row
            .get::<_, Option<String>>(3)?
            .ok_or(rusqlite::Error::InvalidQuery)?,
        source_revision: source.unwrap_or_else(|| UNKNOWN_SOURCE.to_owned()),
        source_name: row.get(8)?,
        original,
        start_us: micros(start).map_err(|_| rusqlite::Error::InvalidQuery)?,
        end_us: micros(end).map_err(|_| rusqlite::Error::InvalidQuery)?,
        time_basis: time_basis(original).to_owned(),
        stale_transcript: stale_transcript.then_some(true),
        stale_translation: stale_translation.then_some(true),
        transcript_id: row.get(11)?,
        transcript_revision: row.get(12)?,
        translation_revision: row.get(13)?,
        translation_target: row.get(14)?,
        cue_ordinal,
    })
}

fn load_evidence(connection: &rusqlite::Connection, id: &str) -> Result<Vec<ClaimEvidenceLink>> {
    let mut statement = connection.prepare(
        "SELECT id, sighting_id, kind, origin, note, relation FROM claim_evidence WHERE claim_id = ?1 ORDER BY created_ms, id",
    )?;
    let rows = statement.query_map([id], |row| {
        let kind: String = row.get(2)?;
        Ok(ClaimEvidenceLink {
            id: row.get(0)?,
            sighting_id: row.get(1)?,
            kind: kind_from(&kind).ok_or(rusqlite::Error::InvalidQuery)?,
            origin: row.get(3)?,
            note: row.get(4)?,
            relation: row.get(5)?,
        })
    })?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Error::from)
}

struct CurrentStatus {
    token: String,
    label: String,
    revision: i64,
    setter: Option<String>,
    evidence: Option<String>,
}

fn load_status(connection: &rusqlite::Connection, id: &str) -> Result<CurrentStatus> {
    let mut statement = connection.prepare(
        "SELECT revision, status, evidence_id, setter FROM claim_status WHERE claim_id = ?1 ORDER BY revision",
    )?;
    let rows = statement.query_map([id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let stored = rows.collect::<std::result::Result<Vec<_>, _>>()?;
    let Some((_, status, evidence, setter)) = stored.last() else {
        return Ok(CurrentStatus {
            token: "unverified".to_owned(),
            label: "unverified".to_owned(),
            revision: 0,
            setter: None,
            evidence: None,
        });
    };
    let parsed = status_from(status).ok_or(Error::CatalogIntegrity)?;
    let revision = i64::try_from(stored.len()).map_err(|_| Error::CatalogIntegrity)?;
    Ok(CurrentStatus {
        token: parsed.as_str().to_owned(),
        label: parsed.label().to_owned(),
        revision,
        setter: Some(setter.clone()),
        evidence: Some(evidence.clone()),
    })
}

fn window_of(sightings: &[ClaimSighting]) -> String {
    let mut earliest = None;
    let mut latest = None;
    for sighting in sightings {
        if let (Some(start), Some(end)) = (sighting.start_us, sighting.end_us) {
            earliest = Some(earliest.map_or(start, |value: u64| value.min(start)));
            latest = Some(latest.map_or(end, |value: u64| value.max(end)));
        }
    }
    match (earliest, latest) {
        (Some(start), Some(end)) => {
            format!("cited retained intervals from {start} us to {end} us")
        }
        _ => "none".to_owned(),
    }
}

fn carriers_of(
    connection: &rusqlite::Connection,
    claim_id: &str,
    sightings: &[ClaimSighting],
) -> Result<Vec<ClaimCarrier>> {
    let mut grouped: BTreeMap<&str, ClaimCarrier> = BTreeMap::new();
    for sighting in sightings {
        let carrier = grouped
            .entry(sighting.source_revision.as_str())
            .or_insert_with(|| ClaimCarrier {
                source_revision: sighting.source_revision.clone(),
                source_name: sighting.source_name.clone(),
                sighting_ids: Vec::new(),
                repetition_group: "unknown".to_owned(),
                independence: "unknown".to_owned(),
            });
        carrier.sighting_ids.push(sighting.id.clone());
    }
    let mut carriers: Vec<ClaimCarrier> = grouped.into_values().collect();
    if carriers.len() >= 2 {
        let texts = load_sighting_texts(connection, claim_id)?;
        assign_repetition_groups(&mut carriers, &texts);
    }
    Ok(carriers)
}

fn load_sighting_texts(
    connection: &rusqlite::Connection,
    claim_id: &str,
) -> Result<BTreeMap<String, String>> {
    let mut statement = connection.prepare(
        "SELECT s.id, COALESCE(NULLIF(trim(tc.english), ''), c.script)
         FROM claim_sightings AS s
         LEFT JOIN monitor_findings AS f
           ON f.monitor_id = s.monitor_id AND f.id = s.finding_id
         JOIN transcript_cues AS c
           ON c.transcript_id = COALESCE(f.transcript_id, s.transcript_id)
          AND c.revision = COALESCE(f.transcript_revision, s.transcript_revision)
          AND c.ordinal = COALESCE(f.cue_ordinal, s.cue_ordinal)
         JOIN translation_cues AS tc
           ON tc.transcript_id = COALESCE(f.transcript_id, s.transcript_id)
          AND tc.transcript_revision = COALESCE(f.transcript_revision, s.transcript_revision)
          AND tc.revision = COALESCE(f.translation_revision, s.translation_revision)
          AND tc.ordinal = COALESCE(f.cue_ordinal, s.cue_ordinal)
         WHERE s.claim_id = ?1",
    )?;
    let mut texts = BTreeMap::new();
    let rows = statement.query_map([claim_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (id, text) = row?;
        texts.insert(id, text);
    }
    Ok(texts)
}

fn assign_repetition_groups(carriers: &mut [ClaimCarrier], texts: &BTreeMap<String, String>) {
    let mut candidates: Vec<Option<String>> = vec![None; carriers.len()];
    let mut seen: Vec<(String, u64, String)> = Vec::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();

    for (idx, carrier) in carriers.iter().enumerate() {
        let combined = carrier
            .sighting_ids
            .iter()
            .filter_map(|id| texts.get(id).map(String::as_str))
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if combined.is_empty() {
            continue;
        }
        let norm = normalized_sha256(&combined);
        let sim = simhash64(&combined);
        let cand = {
            let refs: Vec<(&str, u64, &str)> = seen
                .iter()
                .map(|(h, s, g)| (h.as_str(), *s, g.as_str()))
                .collect();
            resolve_repetition_group(&norm, sim, &refs)
        };
        *counts.entry(cand.clone()).or_insert(0) += 1;
        seen.push((norm, sim, cand.clone()));
        candidates[idx] = Some(cand);
    }

    for (carrier, candidate) in carriers.iter_mut().zip(candidates) {
        if let Some(group) = candidate
            && counts.get(&group).copied().unwrap_or(0) >= 2
        {
            carrier.repetition_group = group;
        }
    }
}

const fn time_basis(original: FindingOriginal) -> &'static str {
    match original {
        FindingOriginal::Retained => "recording media clock",
        FindingOriginal::Expired | FindingOriginal::Missing => "no retained interval",
    }
}

fn micros(value: Option<i64>) -> Result<Option<u64>> {
    value
        .map(|raw| u64::try_from(raw).map_err(|_| Error::CatalogIntegrity))
        .transpose()
}

fn original_from(value: &str) -> Option<FindingOriginal> {
    match value {
        "retained" => Some(FindingOriginal::Retained),
        "expired" => Some(FindingOriginal::Expired),
        "missing" => Some(FindingOriginal::Missing),
        _ => None,
    }
}

fn kind_from(value: &str) -> Option<ClaimEvidenceKind> {
    match value {
        "supports" => Some(ClaimEvidenceKind::Supports),
        "disputes" => Some(ClaimEvidenceKind::Disputes),
        "context" => Some(ClaimEvidenceKind::Context),
        "unresolved" => Some(ClaimEvidenceKind::Unresolved),
        _ => None,
    }
}

fn status_from(value: &str) -> Option<ClaimStatus> {
    match value {
        "disputed" => Some(ClaimStatus::Disputed),
        "corroborated" => Some(ClaimStatus::Corroborated),
        "retracted" => Some(ClaimStatus::Retracted),
        _ => None,
    }
}

/// Removes claim tables that have no rows so a v51 fixture can replay this migration.
#[cfg(test)]
pub(crate) fn revert_052_for_tests(connection: &rusqlite::Connection) -> Result<()> {
    super::completion_hold::revert_053_for_tests(connection)?;
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='claims')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(());
    }
    let used: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM claims)
            OR EXISTS(SELECT 1 FROM claim_revisions)
            OR EXISTS(SELECT 1 FROM claim_sightings)
            OR EXISTS(SELECT 1 FROM claim_evidence)
            OR EXISTS(SELECT 1 FROM claim_status)",
        [],
        |row| row.get(0),
    )?;
    if used {
        return Err(Error::RequestState);
    }
    connection.execute_batch(
        "DROP TABLE IF EXISTS claim_status;
         DROP TABLE IF EXISTS claim_evidence;
         DROP TABLE IF EXISTS claim_sightings;
         DROP TABLE IF EXISTS claim_revisions;
         DROP TABLE IF EXISTS claims;",
    )?;
    Ok(())
}

fn claim_error(error: rusqlite::Error) -> Error {
    let message = error.to_string();
    if message.contains("claim revision limit") {
        Error::Analysis("claim-revision-limit")
    } else if message.contains("claim passage citation") {
        Error::StorageIntegrity
    } else if message.contains("claim sighting limit") {
        Error::Analysis("claim-sighting-limit")
    } else if message.contains("claim evidence limit") {
        Error::Analysis("claim-evidence-limit")
    } else if message.contains("claim status limit") {
        Error::Analysis("claim-status-limit")
    } else if message.contains("claim limit") {
        Error::Analysis("claim-limit")
    } else if message.contains("claim revision order") || message.contains("claim status order") {
        Error::Analysis("claim-conflict")
    } else {
        Error::Database(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn carrier(source_revision: &str, sighting_id: &str) -> ClaimCarrier {
        ClaimCarrier {
            source_revision: source_revision.to_owned(),
            source_name: Some(source_revision.to_owned()),
            sighting_ids: vec![sighting_id.to_owned()],
            repetition_group: "unknown".to_owned(),
            independence: "unknown".to_owned(),
        }
    }

    #[test]
    fn syndicated_carriers_group_together_while_single_and_distinct_stay_unknown() {
        let wire_text = "Hydrology engineers reported that heavy alpine snowmelt filled the \
            northern valley reservoir throughout Thursday morning before spillway gates opened \
            smoothly under scheduled supervision from regional water authorities. Downstream \
            gauging stations across three rural townships recorded steady river levels today.";
        let syndicated = format!("{wire_text} Read full bulletin at localwire.");
        let distinct = "Municipal transit commissioners voted unanimously Tuesday evening to \
            expand weekend bus corridors across eastern neighborhoods after budget hearings \
            concluded with revised maintenance allocations.";

        let mut single = vec![carrier("src:one", "s1")];
        let mut texts = BTreeMap::new();
        texts.insert("s1".to_owned(), wire_text.to_owned());
        assign_repetition_groups(&mut single, &texts);
        assert_eq!(single[0].repetition_group, "unknown");
        assert_eq!(single[0].independence, "unknown");

        let mut multi = vec![
            carrier("src:alpha", "sa"),
            carrier("src:beta", "sb"),
            carrier("src:gamma", "sc"),
        ];
        texts.insert("sa".to_owned(), wire_text.to_owned());
        texts.insert("sb".to_owned(), syndicated);
        texts.insert("sc".to_owned(), distinct.to_owned());
        assign_repetition_groups(&mut multi, &texts);

        assert!(multi[0].repetition_group.starts_with("rep:"));
        assert_eq!(multi[0].repetition_group, multi[1].repetition_group);
        assert_eq!(multi[2].repetition_group, "unknown");
        assert!(multi.iter().all(|c| c.independence == "unknown"));
    }
}
