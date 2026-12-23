//! Versioned rebuildable multilingual lexical projection (Wave 16B, AR-02).
//!
//! Indexes lowercase Unicode scalar 3-grams of original transcript cues and translations into
//! generation-scoped projection tables driven incrementally by `publication_log` watermarks.
//! Archive search uses this projection strictly as an accelerator when caught up on 3+ char queries
//! and falls back transparently to exact canonical scanning otherwise, preserving [`crate::monitor::term_matches`]
//! semantics identically across all scripts.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::Store;
use crate::{
    Error, Result,
    archive::{ArchiveCursor, ArchiveQuery},
};

#[cfg(test)]
mod tests;

pub const LEXICAL_TOKENIZER: &str = "unicode-trigram-lower-v1";
const MAX_DOC_BYTES: usize = 512 * 1024;
const MAX_SYNC_DOCS: u32 = 1_024;
const MAX_CANDIDATE_DOCS: usize = 4_096;

/// Observable status and watermark lag of the versioned lexical projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LexicalProjectionStatus {
    pub generation: u64,
    pub tokenizer: String,
    pub log_epoch: String,
    pub watermark_seq: u64,
    pub latest_log_seq: u64,
    pub lag_entries: u64,
    pub backfill_complete: bool,
    pub indexed_docs: u64,
    pub posting_count: u64,
}

#[derive(Debug, Clone)]
struct MetaRow {
    generation: u64,
    tokenizer: String,
    log_epoch: String,
    watermark_seq: u64,
    backfill_transcript_id: String,
    backfill_revision: i64,
    backfill_complete: bool,
}

/// Extract unique lowercase Unicode scalar 3-grams cleanly across Latin, accented, Cyrillic,
/// Arabic, Devanagari, and CJK scripts without external tokenizer crates.
#[must_use]
pub fn extract_trigrams(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    if chars.len() < 3 {
        return Vec::new();
    }
    let mut set = BTreeSet::new();
    for window in chars.windows(3) {
        let mut gram = String::with_capacity(12);
        gram.push(window[0]);
        gram.push(window[1]);
        gram.push(window[2]);
        set.insert(gram);
    }
    set.into_iter().collect()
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

fn read_meta(connection: &Connection) -> Result<MetaRow> {
    let (generation, tokenizer, log_epoch, watermark, tid, rev, complete): (
        i64,
        String,
        String,
        i64,
        String,
        i64,
        i64,
    ) = connection.query_row(
        "SELECT generation, tokenizer, log_epoch, watermark_seq, backfill_transcript_id, backfill_revision, backfill_complete
         FROM lexical_projection_meta WHERE id = 1",
        [],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        },
    )?;
    Ok(MetaRow {
        generation: u64::try_from(generation).map_err(|_| Error::CatalogIntegrity)?,
        tokenizer,
        log_epoch,
        watermark_seq: u64::try_from(watermark).map_err(|_| Error::CatalogIntegrity)?,
        backfill_transcript_id: tid,
        backfill_revision: rev,
        backfill_complete: complete != 0,
    })
}

fn index_doc_in_tx(
    tx: &Transaction<'_>,
    generation: u64,
    transcript_id: &str,
    transcript_revision: i64,
) -> Result<()> {
    let gen_i64 = i64::try_from(generation).map_err(|_| Error::CatalogIntegrity)?;
    let exists: bool = tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM transcripts
            WHERE id = ?1 AND revision = ?2 AND role = 'original' AND outcome = 'text'
              AND kind IN ('recognition', 'correction')
        )",
        params![transcript_id, transcript_revision],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(());
    }

    tx.execute(
        "DELETE FROM lexical_projection_trigrams
         WHERE generation = ?1 AND transcript_id = ?2 AND transcript_revision = ?3",
        params![gen_i64, transcript_id, transcript_revision],
    )?;

    let mut total_bytes = 0_usize;
    let mut trigrams = BTreeSet::new();
    {
        let mut orig_stmt = tx.prepare(
            "SELECT script FROM transcript_cues WHERE transcript_id = ?1 AND revision = ?2",
        )?;
        let rows = orig_stmt.query_map(params![transcript_id, transcript_revision], |row| {
            row.get::<_, String>(0)
        })?;
        for script in rows {
            let script = script?;
            total_bytes = total_bytes.saturating_add(script.len());
            if total_bytes > MAX_DOC_BYTES {
                return Err(Error::CatalogIntegrity);
            }
            for gram in extract_trigrams(&script) {
                trigrams.insert(gram);
            }
        }
    }
    {
        let mut tr_stmt = tx.prepare(
            "SELECT english FROM translation_cues
             WHERE transcript_id = ?1 AND transcript_revision = ?2 AND english IS NOT NULL",
        )?;
        let rows = tr_stmt.query_map(params![transcript_id, transcript_revision], |row| {
            row.get::<_, String>(0)
        })?;
        for text in rows {
            let text = text?;
            total_bytes = total_bytes.saturating_add(text.len());
            if total_bytes > MAX_DOC_BYTES {
                return Err(Error::CatalogIntegrity);
            }
            for gram in extract_trigrams(&text) {
                trigrams.insert(gram);
            }
        }
    }

    tx.execute(
        "INSERT OR IGNORE INTO lexical_projection_docs (generation, transcript_id, transcript_revision)
         VALUES (?1, ?2, ?3)",
        params![gen_i64, transcript_id, transcript_revision],
    )?;
    let mut insert = tx.prepare(
        "INSERT OR IGNORE INTO lexical_projection_trigrams (generation, trigram, transcript_id, transcript_revision)
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for gram in trigrams {
        insert.execute(params![gen_i64, gram, transcript_id, transcript_revision])?;
    }
    Ok(())
}

fn reset_generation_in_tx(
    tx: &Transaction<'_>,
    new_generation: u64,
    epoch: &str,
    now_ms: i64,
) -> Result<()> {
    let gen_i64 = i64::try_from(new_generation).map_err(|_| Error::CatalogIntegrity)?;
    tx.execute("DELETE FROM lexical_projection_trigrams", [])?;
    tx.execute("DELETE FROM lexical_projection_docs", [])?;
    tx.execute(
        "UPDATE lexical_projection_meta
         SET generation = ?1,
             tokenizer = ?2,
             log_epoch = ?3,
             watermark_seq = 0,
             backfill_transcript_id = '',
             backfill_revision = 0,
             backfill_complete = 0,
             updated_ms = ?4
         WHERE id = 1",
        params![gen_i64, LEXICAL_TOKENIZER, epoch, now_ms],
    )?;
    Ok(())
}

/// If the projection is completely caught up and `term` yields 3-char grams, return sorted
/// candidate `(transcript_id, transcript_revision)` pairs >= cursor; otherwise `None` so
/// archive search uses its exact canonical table scan.
pub(crate) fn candidate_docs_for_query(
    connection: &Connection,
    query: &ArchiveQuery,
    cursor: Option<&ArchiveCursor>,
) -> Result<Option<Vec<(String, i64)>>> {
    let grams = extract_trigrams(&query.term);
    if grams.is_empty() {
        return Ok(None);
    }
    let meta = read_meta(connection)?;
    let (pub_epoch, _, latest_seq) = read_pub_log_head(connection)?;
    if !meta.backfill_complete
        || meta.tokenizer != LEXICAL_TOKENIZER
        || meta.log_epoch != pub_epoch
        || meta.watermark_seq < latest_seq
    {
        return Ok(None);
    }
    let gen_i64 = i64::try_from(meta.generation).map_err(|_| Error::CatalogIntegrity)?;
    let (after_id, after_rev) = cursor.map_or(("", 0_i64), |c| {
        (c.transcript_id.as_str(), c.transcript_revision)
    });

    // Intersect posting lists starting with the first gram, aborting cleanly to canonical scan if
    // any intermediate set exceeds MAX_CANDIDATE_DOCS.
    let mut stmt = connection.prepare(
        "SELECT transcript_id, transcript_revision
         FROM lexical_projection_trigrams
         WHERE generation = ?1 AND trigram = ?2
           AND (transcript_id, transcript_revision) >= (?3, ?4)
         ORDER BY transcript_id, transcript_revision",
    )?;
    let mut iter = grams.into_iter();
    let Some(first) = iter.next() else {
        return Ok(None);
    };
    let mut candidates = stmt
        .query_map(params![gen_i64, first, after_id, after_rev], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if candidates.len() > MAX_CANDIDATE_DOCS {
        return Ok(None);
    }
    for gram in iter {
        if candidates.is_empty() {
            break;
        }
        let next = stmt
            .query_map(params![gen_i64, gram, after_id, after_rev], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        candidates = intersect_sorted(&candidates, &next);
    }
    Ok(Some(candidates))
}

fn intersect_sorted(a: &[(String, i64)], b: &[(String, i64)]) -> Vec<(String, i64)> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0_usize, 0_usize);
    while i < a.len() && j < b.len() {
        match (&a[i].0, a[i].1).cmp(&(&b[j].0, b[j].1)) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                out.push(a[i].clone());
                i += 1;
                j += 1;
            }
        }
    }
    out
}

impl Store {
    /// Inspect generation, watermark sequence, and lag for the lexical projection (AR-02).
    ///
    /// # Errors
    /// Fails closed on catalog read or projection invariant violations.
    pub fn projection_status(&self) -> Result<LexicalProjectionStatus> {
        let meta = read_meta(&self.connection)?;
        let (pub_epoch, _, latest_log_seq) = read_pub_log_head(&self.connection)?;
        let gen_i64 = i64::try_from(meta.generation).map_err(|_| Error::CatalogIntegrity)?;
        let (indexed_docs, posting_count): (i64, i64) = self.connection.query_row(
            "SELECT (SELECT count(*) FROM lexical_projection_docs WHERE generation = ?1),
                    (SELECT count(*) FROM lexical_projection_trigrams WHERE generation = ?1)",
            [gen_i64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let lag_entries = if meta.log_epoch == pub_epoch {
            latest_log_seq.saturating_sub(meta.watermark_seq)
        } else {
            latest_log_seq
        };
        Ok(LexicalProjectionStatus {
            generation: meta.generation,
            tokenizer: meta.tokenizer,
            log_epoch: meta.log_epoch,
            watermark_seq: meta.watermark_seq,
            latest_log_seq,
            lag_entries,
            backfill_complete: meta.backfill_complete,
            indexed_docs: u64::try_from(indexed_docs).map_err(|_| Error::CatalogIntegrity)?,
            posting_count: u64::try_from(posting_count).map_err(|_| Error::CatalogIntegrity)?,
        })
    }

    /// Incrementally build or catch up the versioned lexical projection, bounding work to `max_docs`.
    ///
    /// Automatically rotates generation and resets on `publication_log` epoch change or truncated
    /// watermark gaps. Indexes both original scripts and translation cues cleanly.
    ///
    /// # Errors
    /// Rejects invalid `max_docs` (1..=1024), negative timestamps, or catalog errors.
    pub fn sync_lexical_projection(
        &mut self,
        max_docs: u32,
        now_ms: i64,
    ) -> Result<LexicalProjectionStatus> {
        if !(1..=MAX_SYNC_DOCS).contains(&max_docs) {
            return Err(Error::InvalidInput("projection sync max_docs (1..=1024)"));
        }
        if now_ms < 0 {
            return Err(Error::InvalidInput("projection timestamp"));
        }

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (pub_epoch, earliest_seq, latest_seq) = read_pub_log_head(&tx)?;
        let mut meta = read_meta(&tx)?;
        let truncated_behind =
            meta.backfill_complete && meta.watermark_seq < earliest_seq.saturating_sub(1);
        if meta.log_epoch != pub_epoch || truncated_behind {
            let next_gen = meta.generation.saturating_add(1);
            reset_generation_in_tx(&tx, next_gen, &pub_epoch, now_ms)?;
            meta = read_meta(&tx)?;
        }

        if !meta.backfill_complete {
            sync_backfill_step(&tx, &meta, latest_seq, max_docs, now_ms)?;
        } else if meta.watermark_seq < latest_seq {
            sync_incremental_step(&tx, &meta, max_docs, now_ms)?;
        }

        tx.commit()?;
        self.projection_status()
    }

    /// Reset lexical projection cleanly onto a new epoch when restoring a catalog backup.
    pub(crate) fn invalidate_lexical_projection_on_restore(&mut self, now_ms: i64) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (pub_epoch, _, _) = read_pub_log_head(&tx)?;
        let meta = read_meta(&tx)?;
        reset_generation_in_tx(&tx, meta.generation.saturating_add(1), &pub_epoch, now_ms)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn audit_lexical_projection(&self) -> Result<()> {
        let count: i64 = self.connection.query_row(
            "SELECT count(*) FROM lexical_projection_meta",
            [],
            |row| row.get(0),
        )?;
        if count != 1 {
            return Err(Error::CatalogIntegrity);
        }
        let _ = self.projection_status()?;
        let stray: Option<i64> = self
            .connection
            .query_row(
                "SELECT generation FROM lexical_projection_docs
                 WHERE generation != (SELECT generation FROM lexical_projection_meta WHERE id = 1)
                 LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if stray.is_some() {
            return Err(Error::CatalogIntegrity);
        }
        Ok(())
    }
}

fn sync_backfill_step(
    tx: &Transaction<'_>,
    meta: &MetaRow,
    latest_seq: u64,
    max_docs: u32,
    now_ms: i64,
) -> Result<()> {
    let mut stmt = tx.prepare(
        "SELECT id, revision FROM transcripts
         WHERE role = 'original' AND outcome = 'text' AND kind IN ('recognition', 'correction')
           AND (id, revision) > (?1, ?2)
         ORDER BY id, revision LIMIT ?3",
    )?;
    let docs = stmt
        .query_map(
            params![
                &meta.backfill_transcript_id,
                meta.backfill_revision,
                max_docs
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);

    for (tid, rev) in &docs {
        index_doc_in_tx(tx, meta.generation, tid, *rev)?;
    }

    let finished = docs.len() < usize::try_from(max_docs).unwrap_or(usize::MAX);
    let (next_id, next_rev, watermark_i64, complete_flag) = if finished {
        (
            meta.backfill_transcript_id.as_str(),
            meta.backfill_revision,
            i64::try_from(latest_seq).map_err(|_| Error::CatalogIntegrity)?,
            1_i64,
        )
    } else if let Some((last_id, last_rev)) = docs.last() {
        (last_id.as_str(), *last_rev, 0_i64, 0_i64)
    } else {
        (
            meta.backfill_transcript_id.as_str(),
            meta.backfill_revision,
            i64::try_from(latest_seq).map_err(|_| Error::CatalogIntegrity)?,
            1_i64,
        )
    };
    tx.execute(
        "UPDATE lexical_projection_meta
         SET watermark_seq = ?1,
             backfill_transcript_id = ?2,
             backfill_revision = ?3,
             backfill_complete = ?4,
             updated_ms = ?5
         WHERE id = 1",
        params![watermark_i64, next_id, next_rev, complete_flag, now_ms],
    )?;
    Ok(())
}

fn sync_incremental_step(
    tx: &Transaction<'_>,
    meta: &MetaRow,
    max_docs: u32,
    now_ms: i64,
) -> Result<()> {
    let watermark_i64 = i64::try_from(meta.watermark_seq).map_err(|_| Error::CatalogIntegrity)?;
    let log_limit = max_docs.saturating_mul(4).clamp(1, 2_048);
    let mut stmt = tx.prepare(
        "SELECT seq, kind, entity_id, revision
         FROM publication_log
         WHERE seq > ?1
         ORDER BY seq ASC
         LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![watermark_i64, log_limit], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);

    let mut last_seq = watermark_i64;
    let mut indexed_count = 0_u32;
    for (seq, kind, entity_id, rev_str) in rows {
        let target_doc = match kind.as_str() {
            "transcript_revision" | "transcript_correction" => {
                rev_str.parse::<i64>().ok().map(|rev| (entity_id, rev))
            }
            "translation_revision" => rev_str
                .split(':')
                .next()
                .and_then(|part| part.parse::<i64>().ok())
                .map(|rev| (entity_id, rev)),
            _ => None,
        };
        if let Some((tid, rev)) = target_doc {
            if indexed_count >= max_docs {
                break;
            }
            index_doc_in_tx(tx, meta.generation, &tid, rev)?;
            indexed_count = indexed_count.saturating_add(1);
        }
        last_seq = seq;
    }

    tx.execute(
        "UPDATE lexical_projection_meta SET watermark_seq = ?1, updated_ms = ?2 WHERE id = 1",
        params![last_seq, now_ms],
    )?;
    Ok(())
}
