//! Bounded exact-key translation derivation memoization (Wave 17).
//!
//! Keys strictly bind `(engine, template, profile_sha256, source_language, target, input_cue_sha256)`
//! so different engines, targets, profiles, or source languages never collide, and every cache
//! hit is explicitly marked `reused: true`.

use rusqlite::{OptionalExtension, TransactionBehavior, params};

use super::Store;
use crate::{
    Error, Result,
    recognition::sha256_hex,
    worker_lease::{MemoHit, MemoStats, is_sha256},
};

#[cfg(test)]
mod tests;

/// Maximum retained memo entries before oldest-accessed entries evict.
pub const MAX_MEMO_ENTRIES: u64 = 16_384;
const MAX_MEMO_OUTPUT_BYTES: usize = 16_384;

/// Inputs identifying one exact translation derivation cache key.
#[derive(Debug, Clone, Copy)]
pub struct MemoKeyParts<'a> {
    pub engine: &'a str,
    pub template: &'a str,
    pub profile_sha256: &'a str,
    pub source_language: &'a str,
    pub target: &'a str,
    pub input_cue_sha256: &'a str,
}

/// Derive a deterministic canonical SHA-256 memoization key across exact derivation inputs.
///
/// # Errors
/// Refuses invalid SHA-256 hashes or empty/control-bearing parameters.
pub fn memo_key(parts: MemoKeyParts<'_>) -> Result<String> {
    if !is_sha256(parts.profile_sha256) || !is_sha256(parts.input_cue_sha256) {
        return Err(Error::InvalidInput("memo digest identity"));
    }
    for (val, max_len) in [
        (parts.engine, 128_usize),
        (parts.template, 128),
        (parts.source_language, 35),
        (parts.target, 35),
    ] {
        if val.is_empty() || val.len() > max_len || val.chars().any(char::is_control) {
            return Err(Error::InvalidInput("memo key component"));
        }
    }
    let payload = serde_json::to_string(&(
        "sigy-translation-memo-v1",
        parts.engine,
        parts.template,
        parts.profile_sha256,
        parts.source_language,
        parts.target,
        parts.input_cue_sha256,
    ))?;
    Ok(sha256_hex(payload.as_bytes()))
}

impl Store {
    /// Store or refresh one exact translation output in `translation_memo_entries`, evicting LRU beyond cap.
    ///
    /// # Errors
    /// Rejects invalid key parts, non-JSON/oversized output, negative clocks, or catalog errors.
    pub fn store_translation_memo(
        &mut self,
        parts: MemoKeyParts<'_>,
        output_json: &str,
        now_ms_val: i64,
    ) -> Result<String> {
        let key = memo_key(parts)?;
        if now_ms_val < 0
            || output_json.len() < 2
            || output_json.len() > MAX_MEMO_OUTPUT_BYTES
            || serde_json::from_str::<serde_json::Value>(output_json).is_err()
        {
            return Err(Error::InvalidInput("memo output payload or clock"));
        }
        let output_sha256 = sha256_hex(output_json.as_bytes());
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM translation_memo_entries WHERE memo_key = ?1)",
            [&key],
            |row| row.get(0),
        )?;
        if exists {
            tx.execute(
                "UPDATE translation_memo_entries
                 SET output_json = ?1, output_sha256 = ?2, last_hit_ms = ?3
                 WHERE memo_key = ?4",
                params![output_json, output_sha256, now_ms_val, key],
            )?;
        } else {
            let count: i64 =
                tx.query_row("SELECT count(*) FROM translation_memo_entries", [], |row| {
                    row.get(0)
                })?;
            let cap_i64 = i64::try_from(MAX_MEMO_ENTRIES).map_err(|_| Error::StorageIntegrity)?;
            if count >= cap_i64 {
                let to_drop = count - cap_i64 + 1;
                tx.execute(
                    "DELETE FROM translation_memo_entries
                     WHERE memo_key IN (
                         SELECT memo_key FROM translation_memo_entries
                         ORDER BY last_hit_ms ASC, memo_key ASC
                         LIMIT ?1
                     )",
                    [to_drop],
                )?;
            }
            tx.execute(
                "INSERT INTO translation_memo_entries(
                    memo_key, engine, template, profile_sha256, source_language, target,
                    input_cue_sha256, output_json, output_sha256, hit_count, created_ms, last_hit_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?10)",
                params![
                    key,
                    parts.engine,
                    parts.template,
                    parts.profile_sha256,
                    parts.source_language,
                    parts.target,
                    parts.input_cue_sha256,
                    output_json,
                    output_sha256,
                    now_ms_val,
                ],
            )?;
        }
        tx.commit()?;
        Ok(key)
    }

    /// Look up an exact translation memo entry, incrementing `hit_count` and tagging `reused: true`.
    ///
    /// # Errors
    /// Fails closed on invalid key inputs or negative clocks.
    pub fn lookup_translation_memo(
        &mut self,
        parts: MemoKeyParts<'_>,
        now_ms_val: i64,
    ) -> Result<Option<MemoHit>> {
        let key = memo_key(parts)?;
        if now_ms_val < 0 {
            return Err(Error::InvalidInput("memo lookup clock"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, String, i64, i64)> = tx
            .query_row(
                "SELECT output_json, output_sha256, hit_count, last_hit_ms
                 FROM translation_memo_entries WHERE memo_key = ?1",
                [&key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((output_json, output_sha256, prev_hits, prev_hit_ms)) = row else {
            tx.commit()?;
            return Ok(None);
        };
        let next_hits = prev_hits.saturating_add(1);
        let next_ms = now_ms_val.max(prev_hit_ms);
        tx.execute(
            "UPDATE translation_memo_entries SET hit_count = ?1, last_hit_ms = ?2 WHERE memo_key = ?3",
            params![next_hits, next_ms, key],
        )?;
        tx.commit()?;
        Ok(Some(MemoHit {
            memo_key: key,
            output_json,
            output_sha256,
            hit_count: u64::try_from(next_hits).unwrap_or(u64::MAX),
            reused: true,
        }))
    }

    /// Read bounded memo cache occupancy and hit statistics.
    ///
    /// # Errors
    /// Fails closed on catalog read errors.
    pub fn memo_stats(&self) -> Result<MemoStats> {
        let (entry_count, total_hits, oldest, newest): (
            i64,
            Option<i64>,
            Option<i64>,
            Option<i64>,
        ) = self.connection.query_row(
            "SELECT count(*), sum(hit_count), min(created_ms), max(created_ms)
                 FROM translation_memo_entries",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        Ok(MemoStats {
            entry_count: u64::try_from(entry_count).map_err(|_| Error::CatalogIntegrity)?,
            capacity: MAX_MEMO_ENTRIES,
            total_hits: u64::try_from(total_hits.unwrap_or(0))
                .map_err(|_| Error::CatalogIntegrity)?,
            oldest_created_ms: oldest,
            newest_created_ms: newest,
        })
    }

    /// Delete all cached memoization entries without mutating canonical transcript or translation history.
    ///
    /// # Errors
    /// Fails closed on catalog transaction errors.
    pub fn clear_translation_memo(&mut self) -> Result<u64> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let deleted = tx.execute("DELETE FROM translation_memo_entries", [])?;
        tx.commit()?;
        Ok(u64::try_from(deleted).unwrap_or(u64::MAX))
    }
}
