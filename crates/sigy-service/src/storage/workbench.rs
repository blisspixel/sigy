//! Schema v66 storage for Stage 11 offline challenges (strictly isolated from withheld
//! answers during attempts) and editable local jurisdiction guidance.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{Store, validate_key};
use crate::{
    Error, Result,
    workbench::{
        ChallengeAttemptView, ChallengeRevealComparison, ChallengeSolution, ChallengeSpec,
        ChallengeView, CribSearchDomain, EnigmaConfig, EnigmaVariant, JurisdictionGuidance,
        challenge::{build_challenge, build_guidance, reveal_and_compare, run_bounded_crib_search},
    },
};

const MAX_CHALLENGES_LIST: u32 = 128;

fn parse_variant(raw: &str) -> Result<EnigmaVariant> {
    match raw {
        "enigma_i" => Ok(EnigmaVariant::EnigmaI),
        "enigma_m3" => Ok(EnigmaVariant::EnigmaM3),
        "enigma_m4" => Ok(EnigmaVariant::EnigmaM4),
        _ => Err(Error::CatalogIntegrity),
    }
}

fn load_challenge_row(conn: &Connection, id: &str) -> Result<Option<ChallengeView>> {
    validate_key(id, "workbench challenge id")?;
    conn.query_row(
        "SELECT id, variant, ciphertext, domain_json, released_cribs_json, created_ms
         FROM workbench_challenges
         WHERE id = ?1",
        [id],
        |row| {
            let cid: String = row.get(0)?;
            let variant_raw: String = row.get(1)?;
            let ciphertext: String = row.get(2)?;
            let domain_json: String = row.get(3)?;
            let cribs_json: String = row.get(4)?;
            let created_ms: i64 = row.get(5)?;
            Ok((
                cid,
                variant_raw,
                ciphertext,
                domain_json,
                cribs_json,
                created_ms,
            ))
        },
    )
    .optional()?
    .map(
        |(cid, variant_raw, ciphertext, domain_json, cribs_json, created_ms)| {
            let _ = parse_variant(&variant_raw)?;
            let domain: CribSearchDomain = serde_json::from_str(&domain_json)?;
            let released_cribs: Vec<String> = serde_json::from_str(&cribs_json)?;
            Ok(ChallengeView {
                id: cid,
                ciphertext,
                alphabet: "ASCII A-Z".to_owned(),
                domain,
                released_cribs,
                created_ms,
            })
        },
    )
    .transpose()
}

fn load_attempt_row(
    conn: &Connection,
    challenge_id: &str,
    attempt_id: &str,
) -> Result<Option<ChallengeAttemptView>> {
    conn.query_row(
        "SELECT challenge_id, attempt_id, state, candidates_tested, budget_exhausted,
                stopping_reason, heuristic_notice, top_candidates_json, best_plaintext,
                revealed_ms, created_ms
         FROM workbench_attempts
         WHERE challenge_id = ?1 AND attempt_id = ?2",
        params![challenge_id, attempt_id],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, u32>(3)?,
                row.get::<_, i64>(4)? != 0,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<i64>>(9)?,
                row.get::<_, i64>(10)?,
            ))
        },
    )
    .optional()?
    .map(
        |(
            cid,
            aid,
            state,
            candidates_tested,
            budget_exhausted,
            stopping_reason,
            heuristic_notice,
            top_json,
            best_plaintext,
            revealed_ms,
            created_ms,
        )| {
            let top_candidates = serde_json::from_str(&top_json)?;
            Ok(ChallengeAttemptView {
                challenge_id: cid,
                attempt_id: aid,
                state,
                candidates_tested,
                budget_exhausted,
                stopping_reason,
                heuristic_notice,
                top_candidates,
                best_plaintext,
                revealed_ms,
                created_ms,
            })
        },
    )
    .transpose()
}

impl Store {
    /// Read local editable workbench guidance (default US, never inferred from network/GPS).
    ///
    /// # Errors
    /// Fails closed on catalog read or integrity errors.
    pub fn get_workbench_guidance(&self) -> Result<JurisdictionGuidance> {
        let (cc, region, updated_ms): (String, Option<String>, i64) = self.connection.query_row(
            "SELECT country_code, region, updated_ms FROM workbench_guidance WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        build_guidance(&cc, region.as_deref(), updated_ms)
    }

    /// Update local editable jurisdiction guidance without network or location inference.
    ///
    /// # Errors
    /// Fails closed on invalid 2-letter country code or region length.
    pub fn set_workbench_guidance(
        &mut self,
        country_code: &str,
        region: Option<&str>,
        now_ms: i64,
    ) -> Result<JurisdictionGuidance> {
        let guidance = build_guidance(country_code, region, now_ms)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE workbench_guidance
             SET country_code = ?1, region = ?2, updated_ms = ?3
             WHERE id = 1",
            params![guidance.country_code, guidance.region, guidance.updated_ms],
        )?;
        tx.commit()?;
        Ok(guidance)
    }

    /// Store an offline historical cipher challenge and strictly isolated solution record.
    ///
    /// # Errors
    /// Fails closed on invalid challenge parameters or changed replay for an existing ID.
    pub fn create_workbench_challenge(
        &mut self,
        spec: &ChallengeSpec,
        now_ms: i64,
    ) -> Result<ChallengeView> {
        let (view, solution) = build_challenge(spec, now_ms)?;
        let domain_json = serde_json::to_string(&view.domain)?;
        let cribs_json = serde_json::to_string(&view.released_cribs)?;
        let sol_cfg_json = serde_json::to_string(&solution.secret_config)?;

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = load_challenge_row(&tx, &view.id)? {
            let existing_sol: Option<(String, String)> = tx
                .query_row(
                    "SELECT normalized_plaintext, secret_config_json
                     FROM workbench_challenge_solutions WHERE challenge_id = ?1",
                    [&view.id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let same = existing.ciphertext == view.ciphertext
                && existing.domain == view.domain
                && existing.released_cribs == view.released_cribs
                && existing_sol.as_ref().is_some_and(|(pt, cfg)| {
                    pt == &solution.normalized_plaintext && cfg == &sol_cfg_json
                });
            return if same {
                tx.commit()?;
                Ok(existing)
            } else {
                Err(Error::IdempotencyConflict)
            };
        }

        tx.execute(
            "INSERT INTO workbench_challenges(
                id, variant, ciphertext, domain_json, released_cribs_json, created_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                view.id,
                view.domain.variant.as_str(),
                view.ciphertext,
                domain_json,
                cribs_json,
                view.created_ms,
            ],
        )?;
        tx.execute(
            "INSERT INTO workbench_challenge_solutions(
                challenge_id, normalized_plaintext, secret_config_json
             ) VALUES (?1, ?2, ?3)",
            params![view.id, solution.normalized_plaintext, sol_cfg_json],
        )?;
        tx.commit()?;
        Ok(view)
    }

    /// List public challenge views without touching the withheld solution table.
    ///
    /// # Errors
    /// Fails closed on catalog read or serialization errors.
    pub fn list_workbench_challenges(&self, limit: u32) -> Result<Vec<ChallengeView>> {
        let cap = limit.clamp(1, MAX_CHALLENGES_LIST);
        let mut stmt = self.connection.prepare(
            "SELECT id, variant, ciphertext, domain_json, released_cribs_json, created_ms
             FROM workbench_challenges
             ORDER BY created_ms DESC, id ASC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([cap], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(
                |(cid, var_raw, ciphertext, dom_json, cribs_json, created_ms)| {
                    let _ = parse_variant(&var_raw)?;
                    Ok(ChallengeView {
                        id: cid,
                        ciphertext,
                        alphabet: "ASCII A-Z".to_owned(),
                        domain: serde_json::from_str(&dom_json)?,
                        released_cribs: serde_json::from_str(&cribs_json)?,
                        created_ms,
                    })
                },
            )
            .collect()
    }

    /// Run and store a bounded unknown-key challenge attempt reading ONLY public challenge state.
    ///
    /// Never queries `workbench_challenge_solutions`.
    ///
    /// # Errors
    /// Fails closed on missing challenge, invalid budget, or changed replay under `attempt_id`.
    pub fn attempt_workbench_challenge(
        &mut self,
        challenge_id: &str,
        attempt_id: &str,
        candidate_budget: u32,
        now_ms: i64,
    ) -> Result<ChallengeAttemptView> {
        validate_key(challenge_id, "workbench challenge id")?;
        validate_key(attempt_id, "workbench attempt id")?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let challenge = load_challenge_row(&tx, challenge_id)?.ok_or(Error::NotFound)?;
        let other_use: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workbench_attempts WHERE attempt_id = ?1 AND challenge_id != ?2)",
            params![attempt_id, challenge_id],
            |row| row.get(0),
        )?;
        if other_use {
            return Err(Error::IdempotencyConflict);
        }
        if let Some(existing) = load_attempt_row(&tx, challenge_id, attempt_id)? {
            return if existing.candidates_tested == candidate_budget {
                tx.commit()?;
                Ok(existing)
            } else {
                Err(Error::IdempotencyConflict)
            };
        }

        let attempt = run_bounded_crib_search(&challenge, attempt_id, candidate_budget, now_ms)?;
        let top_json = serde_json::to_string(&attempt.top_candidates)?;
        tx.execute(
            "INSERT INTO workbench_attempts(
                challenge_id, attempt_id, state, candidates_tested, budget_exhausted,
                stopping_reason, heuristic_notice, top_candidates_json, best_plaintext,
                revealed_ms, created_ms
             ) VALUES (?1, ?2, 'finished', ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9)",
            params![
                attempt.challenge_id,
                attempt.attempt_id,
                attempt.candidates_tested,
                i64::from(attempt.budget_exhausted),
                attempt.stopping_reason,
                attempt.heuristic_notice,
                top_json,
                attempt.best_plaintext,
                attempt.created_ms,
            ],
        )?;
        tx.commit()?;
        Ok(attempt)
    }

    /// Reveal the withheld solution ONLY after a finished attempt exists and compare outcomes.
    ///
    /// # Errors
    /// Fails closed if challenge or finished attempt is missing.
    pub fn reveal_workbench_attempt(
        &mut self,
        challenge_id: &str,
        attempt_id: &str,
        now_ms: i64,
    ) -> Result<ChallengeRevealComparison> {
        validate_key(challenge_id, "workbench challenge id")?;
        validate_key(attempt_id, "workbench attempt id")?;
        if now_ms < 0 {
            return Err(Error::InvalidInput("workbench reveal clock"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let challenge = load_challenge_row(&tx, challenge_id)?.ok_or(Error::NotFound)?;
        let attempt = load_attempt_row(&tx, challenge_id, attempt_id)?.ok_or(Error::NotFound)?;
        let (pt, cfg_json): (String, String) = tx
            .query_row(
                "SELECT normalized_plaintext, secret_config_json
                 FROM workbench_challenge_solutions WHERE challenge_id = ?1",
                [challenge_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let secret_config: EnigmaConfig = serde_json::from_str(&cfg_json)?;
        let solution = ChallengeSolution {
            challenge_id: challenge_id.to_owned(),
            normalized_plaintext: pt,
            secret_config,
        };
        let comparison = reveal_and_compare(&attempt, &solution, &challenge)?;
        tx.execute(
            "UPDATE workbench_attempts
             SET revealed_ms = COALESCE(revealed_ms, ?1)
             WHERE challenge_id = ?2 AND attempt_id = ?3",
            params![now_ms, challenge_id, attempt_id],
        )?;
        tx.commit()?;
        Ok(comparison)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::{ReflectorId, RotorId};

    #[test]
    fn workbench_storage_isolates_solutions_and_persists_attempts_and_guidance() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(&dir.path().join("catalog.sqlite"))?;
        assert_eq!(store.get_workbench_guidance()?.country_code, "US");
        let updated = store.set_workbench_guidance("de", Some("Bavaria"), 500)?;
        assert_eq!(updated.country_code, "DE");

        let spec = ChallengeSpec {
            id: "ch-enigma-1".to_owned(),
            config: EnigmaConfig {
                variant: EnigmaVariant::EnigmaI,
                reflector: ReflectorId::UkwB,
                rotors: vec![RotorId::I, RotorId::Ii, RotorId::Iii],
                ring_settings: vec!['A', 'A', 'A'],
                window_positions: vec!['A', 'A', 'D'],
                plugboard_pairs: Vec::new(),
            },
            plaintext: "WETTERBERICHT".to_owned(),
            released_cribs: vec!["WETTER".to_owned()],
        };
        let view = store.create_workbench_challenge(&spec, 1_000)?;
        assert_eq!(
            store.create_workbench_challenge(&spec, 1_001)?.ciphertext,
            view.ciphertext
        );
        assert_eq!(store.list_workbench_challenges(10)?.len(), 1);

        let att = store.attempt_workbench_challenge("ch-enigma-1", "att-1", 8, 2_000)?;
        assert!(att.budget_exhausted);
        assert_eq!(att.candidates_tested, 8);
        assert_eq!(att.top_candidates[0].window_guess, "AAD");

        let cmp = store.reveal_workbench_attempt("ch-enigma-1", "att-1", 3_000)?;
        assert!(cmp.plaintext_matched);
        assert!(cmp.settings_matched);
        assert!(!cmp.equivalent_settings);
        Ok(())
    }
}
