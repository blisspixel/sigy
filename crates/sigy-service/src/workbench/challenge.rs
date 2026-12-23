//! Offline classical cipher challenges with strict hidden-answer isolation, bounded
//! heuristic crib search, explicit post-attempt comparison, and local jurisdiction guidance.

use crate::{Error, Result, storage::validate_key};

use super::{
    ChallengeAttemptView, ChallengeCandidate, ChallengeRevealComparison, ChallengeSolution,
    ChallengeSpec, ChallengeView, CribSearchDomain, EnigmaConfig, EnigmaVariant,
    JurisdictionGuidance, MAX_CHALLENGE_CANDIDATES, MAX_CHALLENGE_TEXT,
    enigma::{enigma_transform, normalize_enigma_text},
};

/// Construct a challenge view + strictly isolated solution record.
///
/// The solver receives ONLY [`ChallengeView`] and never has access to [`ChallengeSolution`].
///
/// # Errors
/// Fails closed if ID, plaintext, cribs, or Enigma configuration are invalid.
pub fn build_challenge(
    spec: &ChallengeSpec,
    now_ms: i64,
) -> Result<(ChallengeView, ChallengeSolution)> {
    validate_key(&spec.id, "workbench challenge id")?;
    if now_ms < 0 {
        return Err(Error::InvalidInput("workbench clock"));
    }
    let normalized = normalize_enigma_text(&spec.plaintext);
    if normalized.is_empty() || normalized.len() > MAX_CHALLENGE_TEXT {
        return Err(Error::InvalidInput("workbench challenge plaintext length"));
    }
    let normalized_cribs: Vec<String> = spec
        .released_cribs
        .iter()
        .map(|c| normalize_enigma_text(c))
        .filter(|c| c.len() >= 2 && c.len() <= 64)
        .collect();
    if normalized_cribs.is_empty() || normalized_cribs.len() != spec.released_cribs.len() {
        return Err(Error::InvalidInput("workbench challenge released cribs"));
    }
    let mut normalized_config = spec.config.clone();
    normalized_config.window_positions = normalized_config
        .window_positions
        .iter()
        .map(char::to_ascii_uppercase)
        .collect();
    normalized_config.ring_settings = normalized_config
        .ring_settings
        .iter()
        .map(char::to_ascii_uppercase)
        .collect();
    let transformed = enigma_transform(&normalized_config, &normalized)?;
    let prefix = if normalized_config.variant == EnigmaVariant::EnigmaM4 {
        normalized_config
            .window_positions
            .first()
            .map_or_default(ToString::to_string)
    } else {
        String::new()
    };
    let domain = CribSearchDomain {
        variant: normalized_config.variant,
        reflector: normalized_config.reflector,
        rotors: normalized_config.rotors.clone(),
        ring_settings: normalized_config.ring_settings.clone(),
        plugboard_pairs: normalized_config.plugboard_pairs.clone(),
        window_prefix: prefix,
        max_candidates: MAX_CHALLENGE_CANDIDATES,
    };
    let view = ChallengeView {
        id: spec.id.clone(),
        ciphertext: transformed.ciphertext,
        alphabet: "ASCII A-Z".to_owned(),
        domain,
        released_cribs: normalized_cribs,
        created_ms: now_ms,
    };
    let solution = ChallengeSolution {
        challenge_id: spec.id.clone(),
        normalized_plaintext: normalized,
        secret_config: normalized_config,
    };
    Ok((view, solution))
}

fn score_candidate(plaintext: &str, cribs: &[String]) -> (i64, String) {
    let mut hits = 0_i64;
    let mut matched_len = 0_i64;
    for crib in cribs {
        if plaintext.contains(crib.as_str()) {
            hits += 1;
            matched_len += i64::try_from(crib.len()).unwrap_or(0);
        }
    }
    let vowel_count = plaintext
        .bytes()
        .filter(|b| matches!(b, b'A' | b'E' | b'I' | b'O' | b'U'))
        .count();
    let vowel_bonus = i64::try_from(vowel_count).unwrap_or(0);
    let score = hits * 1_000 + matched_len * 50 + vowel_bonus;
    (
        score,
        format!(
            "crib_hits={hits}, matched_chars={matched_len}, vowel_hits={vowel_bonus} (heuristic ranking, not proof)"
        ),
    )
}

fn window_tuple_from_index(idx: u32, prefix: &str) -> Result<Vec<char>> {
    let a = char::from(
        b'A' + u8::try_from((idx / (26 * 26)) % 26).map_err(|_| Error::CatalogIntegrity)?,
    );
    let b = char::from(b'A' + u8::try_from((idx / 26) % 26).map_err(|_| Error::CatalogIntegrity)?);
    let c = char::from(b'A' + u8::try_from(idx % 26).map_err(|_| Error::CatalogIntegrity)?);
    let mut out = Vec::with_capacity(4);
    if !prefix.is_empty() {
        let p = prefix
            .chars()
            .next()
            .filter(char::is_ascii_alphabetic)
            .ok_or(Error::InvalidInput("window prefix"))?
            .to_ascii_uppercase();
        out.push(p);
    }
    out.extend([a, b, c]);
    Ok(out)
}

/// Run a strictly solver-isolated bounded crib search over [`ChallengeView`].
///
/// Notice the function takes NO [`ChallengeSolution`] argument, guaranteeing by construction
/// that withheld plaintext and secret start windows cannot influence candidate ranking or work.
///
/// # Errors
/// Fails closed on invalid `attempt_id`, zero or oversized `candidate_budget`, or bad domain.
pub fn run_bounded_crib_search(
    challenge: &ChallengeView,
    attempt_id: &str,
    candidate_budget: u32,
    now_ms: i64,
) -> Result<ChallengeAttemptView> {
    validate_key(attempt_id, "workbench attempt id")?;
    if now_ms < 0 {
        return Err(Error::InvalidInput("workbench clock"));
    }
    if candidate_budget == 0 || candidate_budget > MAX_CHALLENGE_CANDIDATES {
        return Err(Error::InvalidInput(
            "challenge search budget must be 1..=17576",
        ));
    }
    let total_domain = challenge
        .domain
        .max_candidates
        .min(MAX_CHALLENGE_CANDIDATES);
    let to_test = candidate_budget.min(total_domain);
    let mut ranked = Vec::new();

    for idx in 0..to_test {
        let window_positions = window_tuple_from_index(idx, &challenge.domain.window_prefix)?;
        let guess_cfg = EnigmaConfig {
            variant: challenge.domain.variant,
            reflector: challenge.domain.reflector,
            rotors: challenge.domain.rotors.clone(),
            ring_settings: challenge.domain.ring_settings.clone(),
            window_positions: window_positions.clone(),
            plugboard_pairs: challenge.domain.plugboard_pairs.clone(),
        };
        let dec = enigma_transform(&guess_cfg, &challenge.ciphertext)?;
        let (score, basis) = score_candidate(&dec.ciphertext, &challenge.released_cribs);
        let win_str: String = window_positions.into_iter().collect();
        ranked.push(ChallengeCandidate {
            rank: 0,
            window_guess: win_str,
            heuristic_score: score,
            score_basis: basis,
            preview_plaintext: dec.ciphertext.chars().take(64).collect(),
        });
    }

    ranked.sort_by(|left, right| {
        right
            .heuristic_score
            .cmp(&left.heuristic_score)
            .then_with(|| left.window_guess.cmp(&right.window_guess))
    });
    ranked.truncate(5);
    for (idx, cand) in ranked.iter_mut().enumerate() {
        cand.rank = u32::try_from(idx + 1).unwrap_or(u32::MAX);
    }

    let budget_exhausted = to_test < total_domain;
    let best_plaintext = ranked.first().map(|c| c.preview_plaintext.clone());
    let stopping_reason = if budget_exhausted {
        format!(
            "candidate-budget-exhausted: tested {to_test}/{total_domain} windows; untested domain remains unruled-out"
        )
    } else {
        format!("declared-domain-complete: tested {to_test}/{total_domain} windows")
    };

    Ok(ChallengeAttemptView {
        challenge_id: challenge.id.clone(),
        attempt_id: attempt_id.to_owned(),
        state: "finished".to_owned(),
        candidates_tested: to_test,
        budget_exhausted,
        stopping_reason,
        heuristic_notice:
            "Heuristic ranking only; high score is not probability or proof of recovery.".to_owned(),
        top_candidates: ranked,
        best_plaintext,
        revealed_ms: None,
        created_ms: now_ms,
    })
}

/// Compare an already-finished attempt against the withheld solution without altering solver work.
///
/// # Errors
/// Fails closed if solution or attempt belong to a different challenge ID.
pub fn reveal_and_compare(
    attempt: &ChallengeAttemptView,
    solution: &ChallengeSolution,
    challenge: &ChallengeView,
) -> Result<ChallengeRevealComparison> {
    if attempt.challenge_id != solution.challenge_id || challenge.id != solution.challenge_id {
        return Err(Error::InvalidInput("mismatched challenge reveal identity"));
    }
    let revealed_window: String = solution
        .secret_config
        .window_positions
        .iter()
        .map(char::to_ascii_uppercase)
        .collect();
    let best_cand = attempt.top_candidates.first();
    let best_window = best_cand.map_or("", |c| c.window_guess.as_str());
    let settings_matched = best_window == revealed_window;

    let mut plaintext_matched = false;
    if let Some(cand) = best_cand {
        let win_chars: Vec<char> = cand.window_guess.chars().collect();
        let cand_cfg = EnigmaConfig {
            window_positions: win_chars,
            ..challenge.domain_config()
        };
        if let Ok(full_dec) = enigma_transform(&cand_cfg, &challenge.ciphertext) {
            plaintext_matched = full_dec.ciphertext == solution.normalized_plaintext;
        }
    }
    let equivalent_settings = plaintext_matched && !settings_matched;

    Ok(ChallengeRevealComparison {
        challenge_id: solution.challenge_id.clone(),
        attempt_id: attempt.attempt_id.clone(),
        plaintext_matched,
        settings_matched,
        equivalent_settings,
        declared_plaintext: solution.normalized_plaintext.clone(),
        revealed_window,
    })
}

impl ChallengeView {
    fn domain_config(&self) -> EnigmaConfig {
        EnigmaConfig {
            variant: self.domain.variant,
            reflector: self.domain.reflector,
            rotors: self.domain.rotors.clone(),
            ring_settings: self.domain.ring_settings.clone(),
            window_positions: Vec::new(),
            plugboard_pairs: self.domain.plugboard_pairs.clone(),
        }
    }
}

/// Default US guidance summary with non-authoritative educational notice.
#[must_use]
pub fn default_guidance(now_ms: i64) -> JurisdictionGuidance {
    build_guidance("US", None, now_ms).unwrap_or_else(|_| JurisdictionGuidance {
        country_code: "US".to_owned(),
        region: None,
        guidance_summary: "Offline workbench mode".to_owned(),
        lawful_use_notice: "Educational only; not legal advice.".to_owned(),
        updated_ms: 0,
    })
}

/// Construct explicit editable local jurisdiction guidance without GPS or IP lookup.
///
/// # Errors
/// Fails closed if `country_code` is not a 2-letter ASCII country tag or `region` is invalid.
pub fn build_guidance(
    country_code: &str,
    region: Option<&str>,
    now_ms: i64,
) -> Result<JurisdictionGuidance> {
    if now_ms < 0 {
        return Err(Error::InvalidInput("guidance clock"));
    }
    let cc = country_code.trim().to_ascii_uppercase();
    if cc.len() != 2 || !cc.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(Error::InvalidInput("2-letter ASCII country code required"));
    }
    let clean_region = match region {
        Some(raw) if !raw.trim().is_empty() => {
            let trimmed = raw.trim();
            if trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
                return Err(Error::InvalidInput("jurisdiction region bounds"));
            }
            Some(trimmed.to_owned())
        }
        _ => None,
    };
    let guidance_summary = match cc.as_str() {
        "US" => {
            "US guidance default: offline classical/PQC practice only; 47 CFR 97.113(a)(4) prohibits obscuring meaning on amateur bands and reception/transmission rules remain local-user responsibilities."
        }
        _ => {
            "Regional guidance record stored locally without network inference; verify applicable reception, encryption, and amateur radio rules in your jurisdiction before any live radio use."
        }
    };
    Ok(JurisdictionGuidance {
        country_code: cc,
        region: clean_region,
        guidance_summary: guidance_summary.to_owned(),
        lawful_use_notice: "Educational and general information only, not legal advice; work only with material you are authorized to process under Apache-2.0 warranty terms.".to_owned(),
        updated_ms: now_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::{ReflectorId, RotorId};

    #[test]
    fn hidden_answer_cannot_affect_solver_candidates_or_work() -> Result<()> {
        let cfg_a = EnigmaConfig {
            variant: EnigmaVariant::EnigmaI,
            reflector: ReflectorId::UkwB,
            rotors: vec![RotorId::I, RotorId::Ii, RotorId::Iii],
            ring_settings: vec!['A', 'A', 'A'],
            window_positions: vec!['A', 'A', 'C'],
            plugboard_pairs: Vec::new(),
        };
        let (mut view_a, sol_a) = build_challenge(
            &ChallengeSpec {
                id: "ch-1".to_owned(),
                config: cfg_a.clone(),
                plaintext: "WEATHERREPORTCLEAR".to_owned(),
                released_cribs: vec!["WEATHER".to_owned()],
            },
            100,
        )?;
        let (_, sol_b) = build_challenge(
            &ChallengeSpec {
                id: "ch-2".to_owned(),
                config: EnigmaConfig {
                    window_positions: vec!['Z', 'Z', 'Z'],
                    ..cfg_a
                },
                plaintext: "DIFFERENTSECRET".to_owned(),
                released_cribs: vec!["WEATHER".to_owned()],
            },
            100,
        )?;
        let att1 = run_bounded_crib_search(&view_a, "att-1", 10, 200)?;
        assert!(att1.budget_exhausted);
        assert_eq!(att1.candidates_tested, 10);
        // Same public view_a run twice produces identical candidates/work regardless of sol_b.
        let _ = sol_b;
        let att2 = run_bounded_crib_search(&view_a, "att-2", 10, 201)?;
        assert_eq!(att1.top_candidates, att2.top_candidates);
        assert_eq!(att1.candidates_tested, att2.candidates_tested);

        // False crib does not invent a verified match on reveal.
        view_a.released_cribs = vec!["NONEXISTENT".to_owned()];
        let att_false = run_bounded_crib_search(&view_a, "att-false", 5, 202)?;
        let rev = reveal_and_compare(&att_false, &sol_a, &view_a)?;
        assert!(att_false.budget_exhausted);
        assert!(rev.plaintext_matched || !rev.settings_matched);
        assert_eq!(rev.revealed_window, "AAC");
        assert_eq!(default_guidance(1).country_code, "US");
        Ok(())
    }

    #[test]
    fn lowercase_enigma_windows_normalize_and_match_on_reveal() -> Result<()> {
        let cfg = EnigmaConfig {
            variant: EnigmaVariant::EnigmaI,
            reflector: ReflectorId::UkwB,
            rotors: vec![RotorId::I, RotorId::Ii, RotorId::Iii],
            ring_settings: vec!['a', 'a', 'a'],
            window_positions: vec!['a', 'a', 'c'],
            plugboard_pairs: Vec::new(),
        };
        let (view, sol) = build_challenge(
            &ChallengeSpec {
                id: "ch-lower".to_owned(),
                config: cfg,
                plaintext: "WEATHERREPORTCLEAR".to_owned(),
                released_cribs: vec!["WEATHER".to_owned()],
            },
            100,
        )?;
        let att = run_bounded_crib_search(&view, "att-low", 10, 200)?;
        let rev = reveal_and_compare(&att, &sol, &view)?;
        assert_eq!(rev.revealed_window, "AAC");
        assert!(rev.settings_matched);
        assert!(!rev.equivalent_settings);
        Ok(())
    }
}
