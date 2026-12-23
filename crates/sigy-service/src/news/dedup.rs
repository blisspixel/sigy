//! Exact normalized SHA-256 + 64-bit 3-word shingle `SimHash` repetition grouping (#13 & #14).
//!
//! Groups identical or syndicated wire-service copies under one stable `rep:<16-hex>` ID
//! so syndicated repetition counts once without asserting independent corroboration.

use sha2::{Digest, Sha256};

use crate::podcast::document_sha256;

/// Canonical whitespace/case-folded SHA-256 hex digest of `text`.
#[must_use]
pub fn normalized_sha256(text: &str) -> String {
    let normalized = normalize_tokens(text).join(" ");
    let mut hasher = Sha256::new();
    hasher.update(b"sigy-normalized-text-v1\0");
    hasher.update(normalized.as_bytes());
    let digest = hasher.finalize();
    document_sha256(&digest)
}

/// Maximum 64-bit `SimHash` Hamming distance treated as syndicated near-duplicate copy.
pub const SIMHASH_MAX_DISTANCE: u32 = 12;

const MIN_SIMHASH_TOKENS: usize = 6;

/// Pure-Rust 64-bit `SimHash` over normalized unigrams (`weight = 2`) and overlapping
/// 3-word normalized shingles (`weight = 1`).
///
/// Returns `0` for very short texts (`< 6` tokens) so short headlines or phrases
/// group only on exact `normalized_sha256` equality rather than sparse shingles.
#[must_use]
pub fn simhash64(text: &str) -> u64 {
    let tokens = normalize_tokens(text);
    if tokens.len() < MIN_SIMHASH_TOKENS {
        return 0;
    }
    let mut accum = [0_i64; 64];
    for tok in &tokens {
        let feature = format!("u:{tok}");
        accumulate(&mut accum, &feature, 2);
    }
    for win in tokens.windows(3) {
        let feature = format!("s:{} {} {}", win[0], win[1], win[2]);
        accumulate(&mut accum, &feature, 1);
    }
    let mut fp = 0_u64;
    for (bit, &sum) in accum.iter().enumerate() {
        if sum > 0 {
            fp |= 1_u64 << bit;
        }
    }
    fp
}

/// Hamming distance between two 64-bit `SimHash` fingerprints.
#[must_use]
pub const fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

/// Match an exact normalized hash or near-duplicate `SimHash` (`<= SIMHASH_MAX_DISTANCE` bits)
/// against existing groups, returning an existing `rep:<16-hex>` group or minting a deterministic
/// new one.
#[must_use]
pub fn resolve_repetition_group(
    normalized_hash: &str,
    simhash: u64,
    existing: &[(&str, u64, &str)],
) -> String {
    for &(prev_hash, prev_simhash, prev_group) in existing {
        if prev_hash == normalized_hash
            || (simhash != 0
                && prev_simhash != 0
                && hamming_distance(simhash, prev_simhash) <= SIMHASH_MAX_DISTANCE)
        {
            return prev_group.to_owned();
        }
    }
    let prefix: String = normalized_hash.chars().take(16).collect();
    format!("rep:{prefix}")
}

fn normalize_tokens(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn accumulate(accum: &mut [i64; 64], feature: &str, weight: i64) {
    let digest = Sha256::digest(feature.as_bytes());
    let h = u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]);
    for (bit, slot) in accum.iter_mut().enumerate() {
        if ((h >> bit) & 1) == 1 {
            *slot += weight;
        } else {
            *slot -= weight;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_exact_and_syndicated_wire_copies_while_separating_distinct_reports() {
        let base_body = "Hydrology engineers reported that heavy alpine snowmelt filled the northern \
            valley reservoir throughout Thursday morning before spillway gates opened smoothly under \
            scheduled supervision from regional water authorities. Downstream gauging stations across \
            three rural townships recorded steady river levels with zero road closures or agricultural \
            damage reported by local emergency coordinators before midday.";
        let syndicated_copy = format!("{base_body} Read full bulletin at localwire.");
        let distinct = "Municipal transit commissioners voted unanimously Tuesday evening to expand \
            weekend bus corridors across eastern neighborhoods after public budget hearings concluded \
            with revised maintenance allocations and winter tire procurement guarantees.";

        let h_a = normalized_sha256(base_body);
        let s_a = simhash64(base_body);
        let g_a = resolve_repetition_group(&h_a, s_a, &[]);
        assert!(g_a.starts_with("rep:"));

        // Exact folded copy matches hash.
        let exact_folded = base_body.to_uppercase();
        assert_eq!(normalized_sha256(&exact_folded), h_a);

        // Near-duplicate syndicated copy stays within SimHash threshold.
        let h_b = normalized_sha256(&syndicated_copy);
        let s_b = simhash64(&syndicated_copy);
        assert!(
            hamming_distance(s_a, s_b) <= SIMHASH_MAX_DISTANCE,
            "expected <= {SIMHASH_MAX_DISTANCE}, got {}",
            hamming_distance(s_a, s_b)
        );
        let g_b = resolve_repetition_group(&h_b, s_b, &[(&h_a, s_a, &g_a)]);
        assert_eq!(g_a, g_b);

        // Unrelated story resolves to a distinct group.
        let h_c = normalized_sha256(distinct);
        let s_c = simhash64(distinct);
        assert!(hamming_distance(s_a, s_c) > SIMHASH_MAX_DISTANCE);
        let g_c = resolve_repetition_group(&h_c, s_c, &[(&h_a, s_a, &g_a)]);
        assert_ne!(g_a, g_c);

        // Very short utterances (< 6 tokens) skip SimHash and match only exact folded SHA-256.
        assert_eq!(simhash64("port closed today"), 0);
        let short_a = normalized_sha256("port closed today");
        let short_folded = normalized_sha256("Port Closed Today!");
        let short_other = normalized_sha256("harbor open tomorrow");
        let g_short = resolve_repetition_group(&short_a, 0, &[]);
        assert_eq!(
            resolve_repetition_group(&short_folded, 0, &[(&short_a, 0, &g_short)]),
            g_short
        );
        assert_ne!(
            resolve_repetition_group(&short_other, 0, &[(&short_a, 0, &g_short)]),
            g_short
        );
    }
}
