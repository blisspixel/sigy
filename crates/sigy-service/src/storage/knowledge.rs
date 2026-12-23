//! Canonical temporal memory projection, cutoff reconstruction, and frozen task context (KM-01..KM-03).

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::{
    Store, now_ms,
    query_work::{Limits, QueryWork},
    validate_key,
};
use crate::{
    Error, Result,
    knowledge::{
        ContextEnvelopeLimits, ContextPassage, FROZEN_CONTEXT_FORMAT, FrozenContextEnvelope,
        KnowledgeCutoff, TimeSemantics, TopicEdge, TopicEdgeKind, TopicProjectionView,
        TopicTimelineItem, envelope_digest, repetition_key,
    },
};

#[cfg(test)]
mod tests;

const DEFAULT_MAX_TOPIC_ITEMS: u32 = 64;
const MAX_TOPIC_ITEMS: u32 = 128;

/// Apply schema v62 migration inside the store migration transaction.
///
/// # Errors
/// Fails closed if SQL migration execution or foreign-key checks fail.
pub(super) fn migrate_062(transaction: &Transaction<'_>) -> Result<()> {
    transaction.execute_batch(include_str!("062-knowledge-memory.sql"))?;
    transaction.execute(
        "UPDATE topic_projection_meta
         SET log_epoch = (SELECT log_epoch FROM publication_log_meta WHERE id = 1)
         WHERE id = 1",
        [],
    )?;
    let violations: i64 =
        transaction.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Idempotent v62 -> v61 downgrade for migration/rollback tests.
#[cfg(test)]
pub(crate) fn revert_062_for_tests(connection: &Connection) -> Result<()> {
    crate::storage::worker_leases::revert_063_for_tests(connection)?;
    let tables = [
        "topic_projection_meta",
        "topic_projection_edges",
        "task_context_envelopes",
    ];
    let mut exists = false;
    for table in tables {
        let found: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
            [table],
            |row| row.get(0),
        )?;
        if found {
            exists = true;
            break;
        }
    }
    if !exists {
        return Ok(());
    }
    connection.execute_batch(
        "DROP TRIGGER IF EXISTS task_context_envelope_no_delete;
         DROP TRIGGER IF EXISTS task_context_envelope_no_update;
         DROP TRIGGER IF EXISTS task_context_envelope_version_order;
         DROP TABLE IF EXISTS task_context_envelopes;
         DROP INDEX IF EXISTS idx_topic_edges_monitor;
         DROP TABLE IF EXISTS topic_projection_edges;
         DROP TABLE IF EXISTS topic_projection_meta;
         PRAGMA user_version = 61;",
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
struct ProjectionMeta {
    generation: u64,
    log_epoch: String,
    watermark_seq: u64,
    stale_after_restore: bool,
}

fn read_pub_log_head(connection: &Connection) -> Result<(String, u64, u64)> {
    let (epoch, earliest, next_seq): (String, i64, i64) = connection.query_row(
        "SELECT log_epoch, earliest_retained_seq, next_seq FROM publication_log_meta WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let earliest_u64 = u64::try_from(earliest).map_err(|_| Error::CatalogIntegrity)?;
    let next_u64 = u64::try_from(next_seq).map_err(|_| Error::CatalogIntegrity)?;
    Ok((epoch, earliest_u64, next_u64.saturating_sub(1)))
}

fn read_projection_meta(connection: &Connection) -> Result<ProjectionMeta> {
    let (gen_i64, log_epoch, watermark_i64, stale_i64): (i64, String, i64, i64) = connection
        .query_row(
            "SELECT generation, log_epoch, watermark_seq, stale_after_restore
             FROM topic_projection_meta WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
    if gen_i64 < 1 || watermark_i64 < 0 || !(0..=1).contains(&stale_i64) {
        return Err(Error::CatalogIntegrity);
    }
    Ok(ProjectionMeta {
        generation: u64::try_from(gen_i64).map_err(|_| Error::CatalogIntegrity)?,
        log_epoch,
        watermark_seq: u64::try_from(watermark_i64).map_err(|_| Error::CatalogIntegrity)?,
        stale_after_restore: stale_i64 != 0,
    })
}

fn resolve_cutoff(connection: &Connection, requested: Option<u64>) -> Result<(String, u64, u64)> {
    let (epoch, earliest_retained_seq, latest_seq) = read_pub_log_head(connection)?;
    let effective = match requested {
        None => latest_seq,
        Some(cutoff) => {
            if cutoff > latest_seq {
                return Err(Error::InvalidInput("cutoff sequence exceeds latest log"));
            }
            if earliest_retained_seq > 1 && cutoff < earliest_retained_seq.saturating_sub(1) {
                return Err(Error::CursorExpired);
            }
            cutoff
        }
    };
    Ok((epoch, latest_seq, effective))
}

#[derive(Debug, Clone)]
struct FindingFact {
    monitor_id: String,
    finding_id: String,
    recording_id: String,
    source_revision: String,
    original_state: String,
    transcript_id: String,
    transcript_revision: i64,
    translation_revision: i64,
    cue_ordinal: u32,
    original_script: String,
    translated: Option<String>,
    translation_target: String,
    transcript_kind: String,
    parent_revision: Option<i64>,
    transcript_profile: String,
    transcript_profile_sha256: Option<String>,
    translation_profile: String,
    translation_profile_sha256: String,
    capture_start_ms: Option<i64>,
    catalog_ms: i64,
    derivation_ms: i64,
    stale_transcript: bool,
    stale_translation: bool,
    committed_seq: Option<u64>,
}

const FINDINGS_AT_CUTOFF_SQL: &str = "SELECT
    f.monitor_id,
    f.id,
    f.recording_id,
    cj.source_revision,
    f.original_state,
    f.transcript_id,
    f.transcript_revision,
    f.translation_revision,
    f.cue_ordinal,
    tc_orig.script,
    tc_tr.english,
    tr.target,
    t.kind,
    t.parent_revision,
    t.profile,
    t.profile_sha256,
    tr.profile,
    tr.profile_sha256,
    cj.starts_ms,
    f.created_ms,
    tr.created_ms,
    EXISTS(
        SELECT 1 FROM transcripts t2
        WHERE t2.id = f.transcript_id
          AND t2.revision > f.transcript_revision
          AND NOT EXISTS (
              SELECT 1 FROM publication_log p2
              WHERE p2.kind = 'transcript_correction'
                AND p2.entity_id = t2.id
                AND p2.revision = CAST(t2.revision AS TEXT)
                AND p2.seq > ?2
          )
    ) AS stale_tr,
    EXISTS(
        SELECT 1 FROM translations tr2
        WHERE tr2.transcript_id = f.transcript_id
          AND tr2.transcript_revision = f.transcript_revision
          AND tr2.target = tr.target
          AND tr2.revision > f.translation_revision
          AND NOT EXISTS (
              SELECT 1 FROM publication_log p3
              WHERE p3.kind = 'translation_revision'
                AND p3.entity_id = tr2.transcript_id
                AND p3.revision = (tr2.transcript_revision || ':' || tr2.revision || ':' || tr2.target)
                AND p3.seq > ?2
          )
    ) AS stale_trans,
    (
        SELECT min(p.seq) FROM publication_log p
        WHERE p.kind = 'finding' AND p.parent_id = f.monitor_id AND p.entity_id = f.id
    ) AS committed_seq
 FROM monitor_findings f
 JOIN capture_jobs cj ON cj.id = f.recording_id
 JOIN transcripts t ON t.id = f.transcript_id AND t.revision = f.transcript_revision
 JOIN transcript_cues tc_orig
   ON tc_orig.transcript_id = f.transcript_id
  AND tc_orig.revision = f.transcript_revision
  AND tc_orig.ordinal = f.cue_ordinal
 JOIN translations tr
   ON tr.transcript_id = f.transcript_id
  AND tr.transcript_revision = f.transcript_revision
  AND tr.revision = f.translation_revision
 JOIN translation_cues tc_tr
   ON tc_tr.transcript_id = f.transcript_id
  AND tc_tr.transcript_revision = f.transcript_revision
  AND tc_tr.revision = f.translation_revision
  AND tc_tr.ordinal = f.cue_ordinal
 WHERE f.monitor_id = ?1
   AND NOT EXISTS (
       SELECT 1 FROM publication_log p
       WHERE p.kind = 'finding'
         AND p.parent_id = f.monitor_id
         AND p.entity_id = f.id
         AND p.seq > ?2
   )
 ORDER BY cj.starts_ms ASC, f.created_ms ASC, f.id ASC";

fn load_findings_at_cutoff(
    connection: &Connection,
    monitor_id: &str,
    cutoff_seq: u64,
    work: &QueryWork<'_>,
) -> Result<Vec<FindingFact>> {
    let cutoff_i64 = i64::try_from(cutoff_seq).map_err(|_| Error::InvalidInput("cutoff range"))?;
    let mut stmt = connection.prepare(FINDINGS_AT_CUTOFF_SQL)?;
    let rows = stmt
        .query_map(params![monitor_id, cutoff_i64], |row| {
            let ordinal_i64: i64 = row.get(8)?;
            let stale_tr_i64: i64 = row.get(21)?;
            let stale_trans_i64: i64 = row.get(22)?;
            let seq_opt: Option<i64> = row.get(23)?;
            Ok(FindingFact {
                monitor_id: row.get(0)?,
                finding_id: row.get(1)?,
                recording_id: row.get(2)?,
                source_revision: row.get(3)?,
                original_state: row.get(4)?,
                transcript_id: row.get(5)?,
                transcript_revision: row.get(6)?,
                translation_revision: row.get(7)?,
                cue_ordinal: u32::try_from(ordinal_i64).unwrap_or(0),
                original_script: row.get(9)?,
                translated: row.get(10)?,
                translation_target: row.get(11)?,
                transcript_kind: row.get(12)?,
                parent_revision: row.get(13)?,
                transcript_profile: row.get(14)?,
                transcript_profile_sha256: row.get(15)?,
                translation_profile: row.get(16)?,
                translation_profile_sha256: row.get(17)?,
                capture_start_ms: Some(row.get(18)?),
                catalog_ms: row.get(19)?,
                derivation_ms: row.get(20)?,
                stale_transcript: stale_tr_i64 != 0,
                stale_translation: stale_trans_i64 != 0,
                committed_seq: seq_opt.and_then(|value| u64::try_from(value).ok()),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    work.check()?;
    Ok(rows)
}

fn load_briefing_edges(
    connection: &Connection,
    monitor_id: &str,
    cutoff_seq: u64,
    visible_findings: &BTreeSet<String>,
) -> Result<Vec<TopicEdge>> {
    let cutoff_i64 = i64::try_from(cutoff_seq).map_err(|_| Error::InvalidInput("cutoff range"))?;
    let mut stmt = connection.prepare(
        "SELECT m.finding_id, m.briefing_id, m.group_ordinal, b.generation
         FROM monitor_briefing_members m
         JOIN monitor_briefings b
           ON b.monitor_id = m.monitor_id AND b.id = m.briefing_id
         WHERE m.monitor_id = ?1
           AND NOT EXISTS (
               SELECT 1 FROM publication_log p
               WHERE p.kind = 'briefing'
                 AND p.parent_id = b.monitor_id
                 AND p.entity_id = b.id
                 AND p.seq > ?2
           )
         ORDER BY b.generation ASC, m.briefing_id ASC, m.finding_id ASC",
    )?;
    let rows = stmt
        .query_map(params![monitor_id, cutoff_i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for (finding_id, briefing_id, group_ordinal, generation) in rows {
        if !visible_findings.contains(&finding_id) {
            continue;
        }
        out.push(TopicEdge {
            kind: TopicEdgeKind::FindingBriefing,
            from_node: format!("finding:{finding_id}"),
            to_node: format!("briefing:{briefing_id}"),
            detail: format!("group={group_ordinal} gen={generation}"),
            seq_hint: None,
            unresolved: false,
        });
    }
    Ok(out)
}

fn load_claim_edges(
    connection: &Connection,
    monitor_id: &str,
    cutoff_seq: u64,
    visible_findings: &BTreeSet<String>,
) -> Result<(Vec<TopicEdge>, Vec<String>)> {
    let cutoff_i64 = i64::try_from(cutoff_seq).map_err(|_| Error::InvalidInput("cutoff range"))?;
    let mut stmt = connection.prepare(
        "SELECT cs.finding_id, cs.claim_id,
                (SELECT status FROM claim_status st
                 WHERE st.claim_id = cs.claim_id
                   AND NOT EXISTS (
                       SELECT 1 FROM publication_log ps
                       WHERE ps.kind = 'claim_revision'
                         AND ps.entity_id = st.claim_id
                         AND ps.revision = ('status:' || st.revision)
                         AND ps.seq > ?2
                   )
                 ORDER BY st.revision DESC LIMIT 1) AS latest_status
         FROM claim_sightings cs
         WHERE cs.monitor_id = ?1 AND cs.finding_id IS NOT NULL
           AND NOT EXISTS (
               SELECT 1 FROM publication_log p
               WHERE p.kind = 'claim_revision'
                 AND p.entity_id = cs.claim_id
                 AND p.revision = ('sighting:' || cs.id)
                 AND p.seq > ?2
           )
         ORDER BY cs.claim_id ASC, cs.finding_id ASC",
    )?;
    let rows = stmt
        .query_map(params![monitor_id, cutoff_i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut edges = Vec::new();
    let mut claims = BTreeSet::new();
    for (finding_id, claim_id, latest_status) in rows {
        if !visible_findings.contains(&finding_id) {
            continue;
        }
        let status_label = latest_status.as_deref().unwrap_or("unreviewed");
        let unresolved = status_label != "corroborated";
        claims.insert(claim_id.clone());
        edges.push(TopicEdge {
            kind: TopicEdgeKind::ClaimSighting,
            from_node: format!("finding:{finding_id}"),
            to_node: format!("claim:{claim_id}"),
            detail: format!("status={status_label}"),
            seq_hint: None,
            unresolved,
        });
    }
    Ok((edges, claims.into_iter().collect()))
}

fn build_edges_for_findings(
    connection: &Connection,
    monitor_id: &str,
    cutoff_seq: u64,
    facts: &[FindingFact],
) -> Result<(Vec<TopicEdge>, Vec<String>)> {
    let mut edges = Vec::new();
    let mut visible = BTreeSet::new();
    let mut rep_groups: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut seen_corrections = BTreeSet::new();
    let mut seen_translations = BTreeSet::new();

    for fact in facts {
        visible.insert(fact.finding_id.clone());
        edges.push(TopicEdge {
            kind: TopicEdgeKind::MonitorFinding,
            from_node: format!("monitor:{monitor_id}"),
            to_node: format!("finding:{}", fact.finding_id),
            detail: format!(
                "transcript={}@r{} tr={} cue={}",
                fact.transcript_id,
                fact.transcript_revision,
                fact.translation_revision,
                fact.cue_ordinal
            ),
            seq_hint: fact.committed_seq,
            unresolved: fact.stale_transcript || fact.stale_translation,
        });

        let tr_node = format!(
            "transcript:{}@r{}",
            fact.transcript_id, fact.transcript_revision
        );
        if fact.transcript_kind == "correction"
            && let Some(parent_rev) = fact.parent_revision
            && seen_corrections.insert((fact.transcript_id.clone(), fact.transcript_revision))
        {
            edges.push(TopicEdge {
                kind: TopicEdgeKind::SupersedesCorrection,
                from_node: tr_node.clone(),
                to_node: format!("transcript:{}@r{}", fact.transcript_id, parent_rev),
                detail: format!("supersedes revision {parent_rev}"),
                seq_hint: fact.committed_seq,
                unresolved: false,
            });
        }

        if seen_translations.insert((
            fact.transcript_id.clone(),
            fact.transcript_revision,
            fact.translation_revision,
        )) {
            edges.push(TopicEdge {
                kind: TopicEdgeKind::TranslationDerivation,
                from_node: tr_node,
                to_node: format!(
                    "translation:{}@r{}#{}",
                    fact.transcript_id, fact.transcript_revision, fact.translation_revision
                ),
                detail: format!(
                    "target={} profile={}",
                    fact.translation_target, fact.translation_profile
                ),
                seq_hint: fact.committed_seq,
                unresolved: false,
            });
        }

        let key = repetition_key(&fact.original_script);
        if !key.is_empty() {
            rep_groups.entry(key).or_default().push(&fact.finding_id);
        }
    }

    for group in rep_groups.values() {
        if group.len() < 2 {
            continue;
        }
        let anchor = group[0];
        for duplicate in &group[1..] {
            edges.push(TopicEdge {
                kind: TopicEdgeKind::MechanicalRepetition,
                from_node: format!("finding:{anchor}"),
                to_node: format!("finding:{duplicate}"),
                detail: "identical normalized script (syndication/rebroadcast unresolved)"
                    .to_owned(),
                seq_hint: None,
                unresolved: true,
            });
        }
    }

    edges.extend(load_briefing_edges(
        connection, monitor_id, cutoff_seq, &visible,
    )?);
    let (claim_edges, claims) = load_claim_edges(connection, monitor_id, cutoff_seq, &visible)?;
    edges.extend(claim_edges);
    Ok((edges, claims))
}

fn fact_to_timeline_item(fact: &FindingFact) -> TopicTimelineItem {
    TopicTimelineItem {
        item_kind: "finding".to_owned(),
        item_id: fact.finding_id.clone(),
        monitor_id: fact.monitor_id.clone(),
        source_revision: Some(fact.source_revision.clone()),
        recording_id: Some(fact.recording_id.clone()),
        transcript_id: Some(fact.transcript_id.clone()),
        transcript_revision: Some(fact.transcript_revision),
        translation_revision: Some(fact.translation_revision),
        cue_ordinal: Some(fact.cue_ordinal),
        original_state: Some(fact.original_state.clone()),
        time: TimeSemantics {
            capture_start_ms: fact.capture_start_ms,
            asserted_time: None,
            catalog_committed_ms: fact.catalog_ms,
            derivation_ms: Some(fact.derivation_ms),
            validity_interval: None,
        },
        original_script: Some(fact.original_script.clone()),
        translated_text: fact.translated.clone(),
        translation_target: Some(fact.translation_target.clone()),
        stale_transcript: fact.stale_transcript,
        stale_translation: fact.stale_translation,
        unresolved: fact.stale_transcript || fact.stale_translation,
    }
}

fn count_unique_nodes(edges: &[TopicEdge], timeline: &[TopicTimelineItem]) -> u32 {
    let mut nodes = BTreeSet::new();
    for edge in edges {
        nodes.insert(edge.from_node.as_str());
        nodes.insert(edge.to_node.as_str());
    }
    for item in timeline {
        nodes.insert(item.item_id.as_str());
    }
    u32::try_from(nodes.len()).unwrap_or(u32::MAX)
}

fn monitor_exists(connection: &Connection, monitor_id: &str) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM monitors WHERE id = ?1)",
        [monitor_id],
        |row| row.get(0),
    )?)
}

impl Store {
    /// Inspect read-only topic projection edges and chronological timeline for a monitor (KM-02).
    ///
    /// When `cutoff_seq` is supplied, commits after that committed `publication_log` sequence
    /// are excluded deterministically regardless of wall-clock or capture timestamps.
    ///
    /// # Errors
    /// Rejects invalid monitor IDs, excessive item limits, out-of-range/expired cutoffs,
    /// missing monitors, or cooperative SQL budget exhaustion.
    pub fn topic_projection(
        &self,
        monitor_id: &str,
        max_items: Option<u32>,
        cutoff_seq: Option<u64>,
    ) -> Result<TopicProjectionView> {
        validate_key(monitor_id, "monitor ID")?;
        let cap = max_items.unwrap_or(DEFAULT_MAX_TOPIC_ITEMS);
        if cap == 0 || cap > MAX_TOPIC_ITEMS {
            return Err(Error::InvalidInput("topic max_items out of bounds"));
        }
        if !monitor_exists(&self.connection, monitor_id)? {
            return Err(Error::NotFound);
        }
        let work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
        let result = self.build_topic_projection(monitor_id, cap, cutoff_seq, &work);
        work.finish()?;
        result
    }

    fn build_topic_projection(
        &self,
        monitor_id: &str,
        cap: u32,
        cutoff_seq: Option<u64>,
        work: &QueryWork<'_>,
    ) -> Result<TopicProjectionView> {
        let meta = read_projection_meta(&self.connection)?;
        let (epoch, latest_seq, effective_cutoff) = resolve_cutoff(&self.connection, cutoff_seq)?;
        let all_facts =
            load_findings_at_cutoff(&self.connection, monitor_id, effective_cutoff, work)?;
        let cap_usize = usize::try_from(cap).map_err(|_| Error::InvalidInput("cap overflow"))?;
        let truncated = all_facts.len() > cap_usize;
        let selected: Vec<FindingFact> = all_facts.into_iter().take(cap_usize).collect();
        let (edges, _) =
            build_edges_for_findings(&self.connection, monitor_id, effective_cutoff, &selected)?;
        let timeline: Vec<TopicTimelineItem> = selected.iter().map(fact_to_timeline_item).collect();
        let lag_entries = if meta.log_epoch == epoch {
            latest_seq.saturating_sub(meta.watermark_seq)
        } else {
            latest_seq
        };
        let nodes_count = count_unique_nodes(&edges, &timeline);
        Ok(TopicProjectionView {
            monitor_id: Some(monitor_id.to_owned()),
            generation: meta.generation,
            log_epoch: epoch,
            watermark_seq: meta.watermark_seq,
            latest_log_seq: latest_seq,
            lag_entries,
            cutoff_seq: Some(effective_cutoff),
            stale_after_restore: meta.stale_after_restore,
            truncated,
            nodes_count,
            edges,
            timeline,
        })
    }

    /// Deterministically rebuild or catch up the topic edge projection table from canonical state (KM-02).
    ///
    /// # Errors
    /// Rejects negative clocks, invalid monitor IDs, missing monitors, or catalog write errors.
    pub fn sync_topic_projection(
        &mut self,
        monitor_id: Option<&str>,
        now_ms_val: i64,
    ) -> Result<TopicProjectionView> {
        if now_ms_val < 0 {
            return Err(Error::InvalidInput("topic sync clock"));
        }
        if let Some(id) = monitor_id {
            validate_key(id, "monitor ID")?;
        }
        let prepared = {
            let work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
            let prep = prepare_topic_projection_sync(&self.connection, monitor_id, &work);
            work.finish()?;
            prep?
        };
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (gen_i64, epoch, watermark_i64) = (
            i64::try_from(prepared.active_gen).map_err(|_| Error::StorageIntegrity)?,
            prepared.epoch,
            i64::try_from(prepared.latest_seq).map_err(|_| Error::StorageIntegrity)?,
        );
        if prepared.needs_reset {
            tx.execute("DELETE FROM topic_projection_edges", [])?;
        }
        for (mid, edges) in prepared.edges_by_monitor {
            tx.execute(
                "DELETE FROM topic_projection_edges WHERE generation = ?1 AND monitor_id = ?2",
                params![gen_i64, mid],
            )?;
            for edge in edges {
                let seq_i64 = edge
                    .seq_hint
                    .map(|seq| i64::try_from(seq).map_err(|_| Error::StorageIntegrity))
                    .transpose()?;
                tx.execute(
                    "INSERT INTO topic_projection_edges(
                        generation, monitor_id, kind, from_node, to_node, detail, seq_hint, unresolved
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        gen_i64,
                        mid,
                        edge.kind.as_str(),
                        edge.from_node,
                        edge.to_node,
                        edge.detail,
                        seq_i64,
                        i64::from(edge.unresolved),
                    ],
                )?;
            }
        }
        tx.execute(
            "UPDATE topic_projection_meta
             SET generation = ?1, log_epoch = ?2, watermark_seq = ?3, stale_after_restore = 0, updated_ms = ?4
             WHERE id = 1",
            params![gen_i64, epoch, watermark_i64, now_ms_val],
        )?;
        tx.commit()?;

        match monitor_id {
            Some(id) => self.topic_projection(id, None, None),
            None => self.global_projection_summary(),
        }
    }

    fn global_projection_summary(&self) -> Result<TopicProjectionView> {
        let meta = read_projection_meta(&self.connection)?;
        let (epoch, _, latest_seq) = read_pub_log_head(&self.connection)?;
        let gen_i64 = i64::try_from(meta.generation).map_err(|_| Error::CatalogIntegrity)?;
        let mut stmt = self.connection.prepare(
            "SELECT kind, from_node, to_node, detail, seq_hint, unresolved
             FROM topic_projection_edges
             WHERE generation = ?1
             ORDER BY monitor_id ASC, kind ASC, from_node ASC, to_node ASC
             LIMIT 128",
        )?;
        let edges = stmt
            .query_map([gen_i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(
                |(kind_raw, from_node, to_node, detail, seq_opt, unresolved)| {
                    Ok(TopicEdge {
                        kind: TopicEdgeKind::parse(&kind_raw)?,
                        from_node,
                        to_node,
                        detail,
                        seq_hint: seq_opt.and_then(|v| u64::try_from(v).ok()),
                        unresolved: unresolved != 0,
                    })
                },
            )
            .collect::<Result<Vec<_>>>()?;
        let lag_entries = if meta.log_epoch == epoch {
            latest_seq.saturating_sub(meta.watermark_seq)
        } else {
            latest_seq
        };
        let nodes_count = count_unique_nodes(&edges, &[]);
        Ok(TopicProjectionView {
            monitor_id: None,
            generation: meta.generation,
            log_epoch: epoch,
            watermark_seq: meta.watermark_seq,
            latest_log_seq: latest_seq,
            lag_entries,
            cutoff_seq: Some(latest_seq),
            stale_after_restore: meta.stale_after_restore,
            truncated: false,
            nodes_count,
            edges,
            timeline: Vec::new(),
        })
    }

    /// Freeze an immutable versioned working-context envelope bound to an admitted task (KM-03).
    ///
    /// Replays with the exact same `(task_id, request_id)` and matching bounds return the
    /// already stored envelope without creating a new version; a conflicting parameter set
    /// for an existing `request_id` fails closed.
    ///
    /// # Errors
    /// Rejects invalid IDs/bounds, missing task, expired/invalid cutoff, over-capacity bytes,
    /// or duplicate `request_id` conflicts.
    pub fn freeze_task_context(
        &mut self,
        task_id: &str,
        request_id: &str,
        limits: ContextEnvelopeLimits,
        cutoff_seq: Option<u64>,
        snapshot_label: Option<&str>,
        now_ms_val: Option<i64>,
    ) -> Result<FrozenContextEnvelope> {
        validate_key(task_id, "task ID")?;
        validate_key(request_id, "request ID")?;
        let limits = limits.validate()?;
        let label = snapshot_label
            .map(|raw| {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control)
                {
                    return Err(Error::InvalidInput("snapshot label"));
                }
                Ok(trimmed.to_owned())
            })
            .transpose()?;
        let created_ms = match now_ms_val {
            Some(ts) if ts >= 0 => ts,
            Some(_) => return Err(Error::InvalidInput("context clock")),
            None => now_ms()?,
        };
        let prepared = {
            let req = FreezeContextRequest {
                task_id,
                request_id,
                limits,
                cutoff_seq,
                snapshot_label: label,
                created_ms,
            };
            let work = QueryWork::start(&self.connection, Limits::TASK_EVIDENCE)?;
            let prep = prepare_frozen_context(&self.connection, req, &work);
            work.finish()?;
            prep?
        };
        match prepared {
            PreparedContext::Replay(existing) => Ok(existing),
            PreparedContext::New {
                envelope,
                serialized,
            } => {
                let tx = self
                    .connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)?;
                tx.execute(
                    "INSERT INTO task_context_envelopes(
                        task_id, version, request_id, monitor_id, scope_sha256, log_epoch, cutoff_seq,
                        projection_generation, truncated, omitted_count, stale_support_count,
                        missing_support_count, unresolved_count, envelope_json, envelope_sha256, created_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                    params![
                        envelope.task_id,
                        i64::from(envelope.version),
                        envelope.request_id,
                        envelope.monitor_id,
                        envelope.scope_sha256,
                        envelope.cutoff.log_epoch,
                        i64::try_from(envelope.cutoff.cutoff_seq).map_err(|_| Error::StorageIntegrity)?,
                        i64::try_from(envelope.projection_generation).map_err(|_| Error::StorageIntegrity)?,
                        i64::from(envelope.truncated),
                        i64::from(envelope.omitted_count),
                        i64::from(envelope.stale_support_count),
                        i64::from(envelope.missing_support_count),
                        i64::from(envelope.unresolved_count),
                        serialized,
                        envelope.envelope_sha256,
                        created_ms,
                    ],
                )?;
                tx.commit()?;
                Ok(envelope)
            }
        }
    }

    /// Inspect the latest (or a specific versioned) frozen working-context envelope for a task (KM-03).
    ///
    /// # Errors
    /// Rejects invalid IDs/versions or returns `NotFound` when none is stored.
    pub fn task_context(
        &self,
        task_id: &str,
        version: Option<u32>,
    ) -> Result<FrozenContextEnvelope> {
        validate_key(task_id, "task ID")?;
        let json: Option<String> = match version {
            Some(ver) => {
                if ver == 0 {
                    return Err(Error::InvalidInput("context version"));
                }
                self.connection
                    .query_row(
                        "SELECT envelope_json FROM task_context_envelopes
                         WHERE task_id = ?1 AND version = ?2",
                        params![task_id, i64::from(ver)],
                        |row| row.get(0),
                    )
                    .optional()?
            }
            None => self
                .connection
                .query_row(
                    "SELECT envelope_json FROM task_context_envelopes
                     WHERE task_id = ?1 ORDER BY version DESC LIMIT 1",
                    [task_id],
                    |row| row.get(0),
                )
                .optional()?,
        };
        let raw = json.ok_or(Error::NotFound)?;
        let mut parsed: FrozenContextEnvelope =
            serde_json::from_str(&raw).map_err(|_| Error::CatalogIntegrity)?;
        parsed.envelope_bytes = u64::try_from(raw.len()).map_err(|_| Error::CatalogIntegrity)?;
        Ok(parsed)
    }

    /// Invalidate and reset rebuildable topic projection edges when restoring a backup.
    ///
    /// # Errors
    /// Fails closed on negative timestamps or catalog update errors.
    pub(crate) fn reset_topic_projection_on_restore(&mut self, now_ms_val: i64) -> Result<()> {
        if now_ms_val < 0 {
            return Err(Error::InvalidInput("restore clock"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (epoch, _, _): (String, i64, i64) = tx.query_row(
            "SELECT log_epoch, earliest_retained_seq, next_seq FROM publication_log_meta WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let current_gen: i64 = tx.query_row(
            "SELECT generation FROM topic_projection_meta WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let next_gen = current_gen.checked_add(1).ok_or(Error::StorageIntegrity)?;
        tx.execute("DELETE FROM topic_projection_edges", [])?;
        tx.execute(
            "UPDATE topic_projection_meta
             SET generation = ?1, log_epoch = ?2, watermark_seq = 0, stale_after_restore = 1, updated_ms = ?3
             WHERE id = 1",
            params![next_gen, epoch, now_ms_val],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Audit knowledge memory metadata and immutable context envelope digests at `Store::open`.
    ///
    /// # Errors
    /// Fails closed if metadata invariants or stored context envelope SHA-256 digests are corrupted.
    pub(crate) fn audit_knowledge_memory(&self) -> Result<()> {
        let count: i64 =
            self.connection
                .query_row("SELECT count(*) FROM topic_projection_meta", [], |row| {
                    row.get(0)
                })?;
        if count != 1 {
            return Err(Error::CatalogIntegrity);
        }
        let _ = read_projection_meta(&self.connection)?;
        let mut stmt = self
            .connection
            .prepare("SELECT envelope_json, envelope_sha256 FROM task_context_envelopes")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (raw, stored_sha) in rows {
            let mut env: FrozenContextEnvelope =
                serde_json::from_str(&raw).map_err(|_| Error::CatalogIntegrity)?;
            let original_sha = env.envelope_sha256.clone();
            env.envelope_bytes = 0;
            env.envelope_sha256.clear();
            let check_json = serde_json::to_string(&env).map_err(|_| Error::CatalogIntegrity)?;
            let computed = envelope_digest(&check_json);
            if original_sha != stored_sha || computed != stored_sha {
                return Err(Error::CatalogIntegrity);
            }
        }
        Ok(())
    }
}

struct PreparedTopicSync {
    active_gen: u64,
    epoch: String,
    latest_seq: u64,
    needs_reset: bool,
    edges_by_monitor: Vec<(String, Vec<TopicEdge>)>,
}

fn prepare_topic_projection_sync(
    connection: &Connection,
    monitor_id: Option<&str>,
    work: &QueryWork<'_>,
) -> Result<PreparedTopicSync> {
    if let Some(id) = monitor_id
        && !monitor_exists(connection, id)?
    {
        return Err(Error::NotFound);
    }
    let meta = read_projection_meta(connection)?;
    let (epoch, _, latest_seq) = read_pub_log_head(connection)?;
    let epoch_or_cursor_reset = meta.log_epoch != epoch || meta.watermark_seq > latest_seq;
    let needs_reset = meta.stale_after_restore || epoch_or_cursor_reset;
    let active_gen = if epoch_or_cursor_reset {
        meta.generation
            .checked_add(1)
            .ok_or(Error::StorageIntegrity)?
    } else {
        meta.generation
    };

    let monitor_ids: Vec<String> = {
        let mut stmt = connection.prepare("SELECT id FROM monitors ORDER BY id ASC")?;
        stmt.query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut edges_by_monitor = Vec::with_capacity(monitor_ids.len());
    for mid in monitor_ids {
        let facts = load_findings_at_cutoff(connection, &mid, latest_seq, work)?;
        let (edges, _) = build_edges_for_findings(connection, &mid, latest_seq, &facts)?;
        edges_by_monitor.push((mid, edges));
    }
    Ok(PreparedTopicSync {
        active_gen,
        epoch,
        latest_seq,
        needs_reset,
        edges_by_monitor,
    })
}

enum PreparedContext {
    Replay(FrozenContextEnvelope),
    New {
        envelope: FrozenContextEnvelope,
        serialized: String,
    },
}

fn prepare_frozen_context(
    connection: &Connection,
    req: FreezeContextRequest<'_>,
    work: &QueryWork<'_>,
) -> Result<PreparedContext> {
    if let Some(existing) = load_envelope_by_request(connection, req.task_id, req.request_id)? {
        if existing.limits == req.limits
            && req
                .cutoff_seq
                .is_none_or(|seq| seq == existing.cutoff.cutoff_seq)
            && existing.cutoff.snapshot_label == req.snapshot_label
        {
            return Ok(PreparedContext::Replay(existing));
        }
        return Err(Error::InvalidInput("context request conflict"));
    }

    let (monitor_id, scope_sha256): (String, String) = connection
        .query_row(
            "SELECT monitor_id, scope_sha256 FROM tasks WHERE id = ?1",
            [req.task_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    let meta = read_projection_meta(connection)?;
    let (log_epoch, _, effective_cutoff) = resolve_cutoff(connection, req.cutoff_seq)?;
    let all_facts = load_findings_at_cutoff(connection, &monitor_id, effective_cutoff, work)?;

    let next_version_i64: i64 = connection.query_row(
        "SELECT coalesce(max(version), 0) + 1 FROM task_context_envelopes WHERE task_id = ?1",
        [req.task_id],
        |row| row.get(0),
    )?;
    let version = u32::try_from(next_version_i64)
        .map_err(|_| Error::InvalidInput("context version limit"))?;
    if version > 128 {
        return Err(Error::InvalidInput("context version limit"));
    }

    let total_candidates = all_facts.len();
    let max_p = usize::try_from(req.limits.max_passages).map_err(|_| Error::InvalidInput("cap"))?;
    let mut selected: Vec<FindingFact> = all_facts.into_iter().take(max_p).collect();
    let omitted = total_candidates.saturating_sub(selected.len());
    let mut truncated = omitted > 0;

    let (mut all_edges, mut claims) =
        build_edges_for_findings(connection, &monitor_id, effective_cutoff, &selected)?;
    let max_e = usize::try_from(req.limits.max_edges).map_err(|_| Error::InvalidInput("cap"))?;
    if all_edges.len() > max_e {
        all_edges.truncate(max_e);
        truncated = true;
    }
    let cutoff = KnowledgeCutoff {
        log_epoch,
        cutoff_seq: effective_cutoff,
        generation: meta.generation,
        snapshot_label: req.snapshot_label,
    };
    let envelope = fit_envelope_budget(&mut EnvelopeBuildInput {
        task_id: req.task_id.to_owned(),
        version,
        request_id: req.request_id.to_owned(),
        monitor_id,
        scope_sha256,
        cutoff,
        projection_generation: meta.generation,
        limits: req.limits,
        truncated,
        omitted,
        created_ms: req.created_ms,
        selected: &mut selected,
        edges: &mut all_edges,
        claims: &mut claims,
    })?;
    let serialized = serde_json::to_string(&envelope)?;
    Ok(PreparedContext::New {
        envelope,
        serialized,
    })
}

struct FreezeContextRequest<'a> {
    task_id: &'a str,
    request_id: &'a str,
    limits: ContextEnvelopeLimits,
    cutoff_seq: Option<u64>,
    snapshot_label: Option<String>,
    created_ms: i64,
}

struct EnvelopeBuildInput<'a> {
    task_id: String,
    version: u32,
    request_id: String,
    monitor_id: String,
    scope_sha256: String,
    cutoff: KnowledgeCutoff,
    projection_generation: u64,
    limits: ContextEnvelopeLimits,
    truncated: bool,
    omitted: usize,
    created_ms: i64,
    selected: &'a mut Vec<FindingFact>,
    edges: &'a mut Vec<TopicEdge>,
    claims: &'a mut Vec<String>,
}

fn fit_envelope_budget(input: &mut EnvelopeBuildInput<'_>) -> Result<FrozenContextEnvelope> {
    let mut truncated = input.truncated;
    let mut omitted = input.omitted;
    loop {
        let passages: Vec<ContextPassage> = input.selected.iter().map(fact_to_passage).collect();
        let stale_support_count = u32::try_from(
            passages
                .iter()
                .filter(|p| p.stale_transcript || p.stale_translation)
                .count(),
        )
        .unwrap_or(u32::MAX);
        let missing_support_count = u32::try_from(
            passages
                .iter()
                .filter(|p| p.original_state != "retained")
                .count(),
        )
        .unwrap_or(u32::MAX);
        let unresolved_count =
            u32::try_from(input.edges.iter().filter(|e| e.unresolved).count()).unwrap_or(u32::MAX);
        let mut envelope = FrozenContextEnvelope {
            format: FROZEN_CONTEXT_FORMAT.to_owned(),
            task_id: input.task_id.clone(),
            version: input.version,
            request_id: input.request_id.clone(),
            monitor_id: input.monitor_id.clone(),
            scope_sha256: input.scope_sha256.clone(),
            cutoff: input.cutoff.clone(),
            projection_generation: input.projection_generation,
            limits: input.limits,
            truncated,
            omitted_count: u32::try_from(omitted).unwrap_or(u32::MAX),
            stale_support_count,
            missing_support_count,
            unresolved_count,
            envelope_bytes: 0,
            envelope_sha256: String::new(),
            created_ms: input.created_ms,
            passages,
            edges: input.edges.clone(),
            claims: input.claims.clone(),
        };
        let canonical = serde_json::to_string(&envelope)?;
        envelope.envelope_sha256 = envelope_digest(&canonical);
        let len1 = serde_json::to_string(&envelope)?.len();
        envelope.envelope_bytes = u64::try_from(len1).map_err(|_| Error::StorageIntegrity)?;
        let len2 = serde_json::to_string(&envelope)?.len();
        envelope.envelope_bytes = u64::try_from(len2).map_err(|_| Error::StorageIntegrity)?;
        let final_len = serde_json::to_string(&envelope)?.len();
        envelope.envelope_bytes = u64::try_from(final_len).map_err(|_| Error::StorageIntegrity)?;
        if final_len <= input.limits.max_bytes {
            return Ok(envelope);
        }
        if !input.selected.is_empty() {
            input.selected.pop();
            omitted = omitted.saturating_add(1);
            truncated = true;
            continue;
        }
        if !input.edges.is_empty() {
            input.edges.pop();
            truncated = true;
            continue;
        }
        return Err(Error::InvalidInput(
            "context max_bytes cannot fit envelope metadata",
        ));
    }
}

fn fact_to_passage(fact: &FindingFact) -> ContextPassage {
    ContextPassage {
        finding_id: fact.finding_id.clone(),
        recording_id: fact.recording_id.clone(),
        source_revision: fact.source_revision.clone(),
        original_state: fact.original_state.clone(),
        transcript_id: fact.transcript_id.clone(),
        transcript_revision: fact.transcript_revision,
        translation_revision: fact.translation_revision,
        translation_target: fact.translation_target.clone(),
        cue_ordinal: fact.cue_ordinal,
        original_script: fact.original_script.clone(),
        translated: fact.translated.clone(),
        transcript_profile: fact.transcript_profile.clone(),
        transcript_profile_sha256: fact.transcript_profile_sha256.clone(),
        translation_profile: fact.translation_profile.clone(),
        translation_profile_sha256: fact.translation_profile_sha256.clone(),
        time: TimeSemantics {
            capture_start_ms: fact.capture_start_ms,
            asserted_time: None,
            catalog_committed_ms: fact.catalog_ms,
            derivation_ms: Some(fact.derivation_ms),
            validity_interval: None,
        },
        stale_transcript: fact.stale_transcript,
        stale_translation: fact.stale_translation,
        omitted_reason: None,
    }
}

fn load_envelope_by_request(
    connection: &Connection,
    task_id: &str,
    request_id: &str,
) -> Result<Option<FrozenContextEnvelope>> {
    let raw: Option<String> = connection
        .query_row(
            "SELECT envelope_json FROM task_context_envelopes
             WHERE task_id = ?1 AND request_id = ?2",
            params![task_id, request_id],
            |row| row.get(0),
        )
        .optional()?;
    raw.map(|text| {
        let mut parsed: FrozenContextEnvelope =
            serde_json::from_str(&text).map_err(|_| Error::CatalogIntegrity)?;
        parsed.envelope_bytes = u64::try_from(text.len()).map_err(|_| Error::CatalogIntegrity)?;
        Ok(parsed)
    })
    .transpose()
}
