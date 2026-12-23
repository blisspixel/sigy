//! Stage 8 receive-only music intelligence domain types, Unicode track normalization,
//! per-source play deduplication, and unknown-airtime weekly airplay analysis.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Error, Result, podcast::document_sha256, storage::validate_key};

/// Maximum duration accepted for a single observed music segment (4 hours).
pub const MAX_MUSIC_DURATION_SECS: u32 = 14_400;
/// Maximum raw text length for track titles, artist names, and category labels.
pub const MAX_MUSIC_LABEL_CHARS: usize = 256;
/// Cooldown window within which repeated detections of the same track on the same source
/// count as one deduplicated airplay spin (180 seconds).
pub const DEDUP_WINDOW_MS: i64 = 180_000;
/// Maximum sampled window entries returned in one weekly airplay ranking.
pub const MAX_WEEKLY_RANKINGS: usize = 100;

/// Origin of a recorded music observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MusicProvenance {
    MetadataIcy,
    FingerprintMatch,
    Manual,
}

impl MusicProvenance {
    /// Canonical SQL and IPC string name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MetadataIcy => "metadata_icy",
            Self::FingerprintMatch => "fingerprint_match",
            Self::Manual => "manual",
        }
    }

    /// Parse canonical provenance string.
    ///
    /// # Errors
    /// Rejects unrecognized provenance labels.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "metadata_icy" => Ok(Self::MetadataIcy),
            "fingerprint_match" => Ok(Self::FingerprintMatch),
            "manual" => Ok(Self::Manual),
            _ => Err(Error::InvalidInput("music provenance")),
        }
    }
}

/// Caller input for recording a music observation against an optional recording/source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MusicObservationInput {
    pub id: String,
    pub recording_id: Option<String>,
    pub source_revision: Option<String>,
    pub start_ms: i64,
    pub duration_seconds: u32,
    pub title: String,
    pub artist: String,
    pub script_language: Option<String>,
    pub fingerprint_sha256: Option<String>,
    pub provenance: MusicProvenance,
    pub category: Option<String>,
    pub confidence_milli: Option<u32>,
}

impl MusicObservationInput {
    /// Validate observation identifiers, durations, hex fingerprint format, and labels.
    ///
    /// # Errors
    /// Fails closed on empty or oversized labels, negative clocks, or malformed fingerprints.
    pub fn validate(&self) -> Result<()> {
        validate_key(&self.id, "music observation ID")?;
        if let Some(rec) = self.recording_id.as_deref() {
            validate_key(rec, "music recording ID")?;
        }
        if let Some(src) = self.source_revision.as_deref() {
            validate_key(src, "music source revision")?;
        }
        if self.start_ms < 0 {
            return Err(Error::InvalidInput("music start clock"));
        }
        if self.duration_seconds == 0 || self.duration_seconds > MAX_MUSIC_DURATION_SECS {
            return Err(Error::InvalidInput("music duration"));
        }
        validate_text_label(&self.title, "music title")?;
        validate_text_label(&self.artist, "music artist")?;
        if let Some(lang) = self.script_language.as_deref()
            && (lang.trim().is_empty() || lang.len() > 35)
        {
            return Err(Error::InvalidInput("music script language"));
        }
        if let Some(fp) = self.fingerprint_sha256.as_deref()
            && (fp.len() != 64 || !fp.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        {
            return Err(Error::InvalidInput("music fingerprint sha256"));
        }
        if let Some(cat) = self.category.as_deref()
            && (cat.trim().is_empty() || cat.chars().count() > 64)
        {
            return Err(Error::InvalidInput("music category"));
        }
        if let Some(conf) = self.confidence_milli
            && conf > 1000
        {
            return Err(Error::InvalidInput("music confidence"));
        }
        Ok(())
    }
}

/// Stored observation with normalized Unicode/fingerprint track identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MusicObservationView {
    pub id: String,
    pub recording_id: Option<String>,
    pub source_revision: Option<String>,
    pub start_ms: i64,
    pub duration_seconds: u32,
    pub canonical_track_key: String,
    pub title: String,
    pub artist: String,
    pub script_language: Option<String>,
    pub fingerprint_sha256: Option<String>,
    pub provenance: MusicProvenance,
    pub category: Option<String>,
    pub confidence_milli: Option<u32>,
    pub created_ms: i64,
}

/// Weekly airplay window parameters declaring observed and unknown sampled airtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MusicAirplayWindowSpec {
    pub week_start_ms: i64,
    pub week_end_ms: i64,
    pub total_sampled_seconds: u64,
    pub observed_music_seconds: u64,
    pub unknown_airtime_seconds: u64,
    pub panel_source_count: u32,
    pub stable_panel: bool,
}

impl MusicAirplayWindowSpec {
    /// Validate sampled window denominator bounds.
    ///
    /// # Errors
    /// Refuses invalid intervals, zero total airtime, or airtime components exceeding total.
    pub fn validate(&self) -> Result<()> {
        if self.week_start_ms < 0 || self.week_end_ms <= self.week_start_ms {
            return Err(Error::InvalidInput("music weekly window bounds"));
        }
        if self.total_sampled_seconds == 0 {
            return Err(Error::InvalidInput("music total sampled seconds"));
        }
        let accounted = self
            .observed_music_seconds
            .checked_add(self.unknown_airtime_seconds)
            .ok_or(Error::InvalidInput("music airtime overflow"))?;
        if accounted > self.total_sampled_seconds {
            return Err(Error::InvalidInput("music airtime exceeds total sampled"));
        }
        if self.stable_panel && self.panel_source_count == 0 {
            return Err(Error::InvalidInput("music stable panel requires sources"));
        }
        Ok(())
    }
}

/// Reproducible track ranking entry scaled against `total_sampled_seconds` (basis points).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MusicRankingEntry {
    pub rank: u32,
    pub canonical_track_key: String,
    pub title: String,
    pub artist: String,
    pub script_language: Option<String>,
    pub deduplicated_plays: u32,
    pub distinct_sources: u32,
    pub total_seconds: u64,
    pub share_of_sampled_bps: u32,
}

/// Weekly airplay summary preserving unknown airtime in the denominator and panel status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MusicWeeklyReport {
    pub week_start_ms: i64,
    pub week_end_ms: i64,
    pub total_sampled_seconds: u64,
    pub observed_music_seconds: u64,
    pub unknown_airtime_seconds: u64,
    pub unknown_share_bps: u32,
    pub deduplicated_play_count: u32,
    pub raw_observation_count: u32,
    pub stable_panel: bool,
    pub panel_source_count: u32,
    pub rankings: Vec<MusicRankingEntry>,
}

/// Service snapshot payload for music intelligence commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MusicSnapshot {
    pub observations: Vec<MusicObservationView>,
    pub weekly_report: Option<MusicWeeklyReport>,
}

/// Compute a deterministic, Unicode-preserving canonical key (`fp:<hex>` or `trk:<hex>`).
#[must_use]
pub fn canonical_track_key(artist: &str, title: &str, fingerprint_sha256: Option<&str>) -> String {
    if let Some(fp) = fingerprint_sha256
        && fp.len() >= 16
    {
        return format!("fp:{}", &fp[..16]);
    }
    let norm_artist = normalize_unicode_phrase(artist);
    let norm_title = normalize_unicode_phrase(title);
    let mut hasher = Sha256::new();
    hasher.update(b"sigy-music-track-v1\0");
    hasher.update(norm_artist.as_bytes());
    hasher.update(b"\0");
    hasher.update(norm_title.as_bytes());
    let hex = document_sha256(&hasher.finalize());
    format!("trk:{}", &hex[..16])
}

/// Deduplicate raw music observations per `(source, canonical_track_key)` inside
/// [`DEDUP_WINDOW_MS`], returning the deduplicated plays in deterministic `(start_ms, id)` order.
#[must_use]
pub fn deduplicate_plays(observations: &[MusicObservationView]) -> Vec<&MusicObservationView> {
    let mut ordered: Vec<&MusicObservationView> = observations.iter().collect();
    ordered.sort_by(|a, b| a.start_ms.cmp(&b.start_ms).then_with(|| a.id.cmp(&b.id)));
    let mut last_seen: HashMap<(String, String), i64> = HashMap::new();
    let mut kept = Vec::with_capacity(ordered.len());
    for obs in ordered {
        let source_key = source_key_for(obs);
        let key = (source_key, obs.canonical_track_key.clone());
        let is_repeat = last_seen
            .get(&key)
            .is_some_and(|prev_ms| obs.start_ms.saturating_sub(*prev_ms) < DEDUP_WINDOW_MS);
        if !is_repeat {
            last_seen.insert(key, obs.start_ms);
            kept.push(obs);
        }
    }
    kept
}

/// Compute a reproducible weekly airplay report whose share denominators use
/// `total_sampled_seconds` (including `unknown_airtime_seconds`).
///
/// # Errors
/// Fails closed if `spec` bounds are invalid or integer conversion overflows.
pub fn compute_weekly_report(
    spec: &MusicAirplayWindowSpec,
    observations: &[MusicObservationView],
) -> Result<MusicWeeklyReport> {
    spec.validate()?;
    let in_window: Vec<MusicObservationView> = observations
        .iter()
        .filter(|obs| obs.start_ms >= spec.week_start_ms && obs.start_ms < spec.week_end_ms)
        .cloned()
        .collect();
    let raw_observation_count =
        u32::try_from(in_window.len()).map_err(|_| Error::InvalidInput("music raw count"))?;
    let deduped = deduplicate_plays(&in_window);
    let deduplicated_play_count =
        u32::try_from(deduped.len()).map_err(|_| Error::InvalidInput("music dedup count"))?;

    let mut groups: BTreeMap<String, TrackAccum> = BTreeMap::new();
    for obs in deduped {
        let entry = groups
            .entry(obs.canonical_track_key.clone())
            .or_insert_with(|| TrackAccum {
                title: obs.title.clone(),
                artist: obs.artist.clone(),
                script_language: obs.script_language.clone(),
                plays: 0,
                sources: BTreeSet::new(),
                seconds: 0,
            });
        entry.plays = entry.plays.saturating_add(1);
        entry.sources.insert(source_key_for(obs));
        entry.seconds = entry
            .seconds
            .saturating_add(u64::from(obs.duration_seconds));
    }

    let mut rows: Vec<(String, TrackAccum)> = groups.into_iter().collect();
    rows.sort_by(|(ka, a), (kb, b)| {
        b.plays
            .cmp(&a.plays)
            .then_with(|| b.sources.len().cmp(&a.sources.len()))
            .then_with(|| ka.cmp(kb))
    });
    rows.truncate(MAX_WEEKLY_RANKINGS);

    let mut rankings = Vec::with_capacity(rows.len());
    for (idx, (key, acc)) in rows.into_iter().enumerate() {
        let rank = u32::try_from(idx + 1).map_err(|_| Error::CatalogIntegrity)?;
        let distinct_sources =
            u32::try_from(acc.sources.len()).map_err(|_| Error::CatalogIntegrity)?;
        let share_of_sampled_bps = basis_points(acc.seconds, spec.total_sampled_seconds)?;
        rankings.push(MusicRankingEntry {
            rank,
            canonical_track_key: key,
            title: acc.title,
            artist: acc.artist,
            script_language: acc.script_language,
            deduplicated_plays: acc.plays,
            distinct_sources,
            total_seconds: acc.seconds,
            share_of_sampled_bps,
        });
    }

    let unknown_share_bps = basis_points(spec.unknown_airtime_seconds, spec.total_sampled_seconds)?;
    Ok(MusicWeeklyReport {
        week_start_ms: spec.week_start_ms,
        week_end_ms: spec.week_end_ms,
        total_sampled_seconds: spec.total_sampled_seconds,
        observed_music_seconds: spec.observed_music_seconds,
        unknown_airtime_seconds: spec.unknown_airtime_seconds,
        unknown_share_bps,
        deduplicated_play_count,
        raw_observation_count,
        stable_panel: spec.stable_panel,
        panel_source_count: spec.panel_source_count,
        rankings,
    })
}

struct TrackAccum {
    title: String,
    artist: String,
    script_language: Option<String>,
    plays: u32,
    sources: BTreeSet<String>,
    seconds: u64,
}

fn source_key_for(obs: &MusicObservationView) -> String {
    obs.source_revision
        .clone()
        .or_else(|| obs.recording_id.clone())
        .unwrap_or_else(|| "manual".to_owned())
}

fn validate_text_label(raw: &str, field: &'static str) -> Result<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_MUSIC_LABEL_CHARS {
        return Err(Error::InvalidInput(field));
    }
    Ok(())
}

fn normalize_unicode_phrase(raw: &str) -> String {
    raw.split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn basis_points(numerator: u64, denominator: u64) -> Result<u32> {
    if denominator == 0 {
        return Err(Error::InvalidInput("music basis point denominator"));
    }
    let scaled = (u128::from(numerator) * 10_000) / u128::from(denominator);
    let capped = scaled.min(10_000);
    u32::try_from(capped).map_err(|_| Error::CatalogIntegrity)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_obs(
        id: &str,
        source: Option<&str>,
        start_ms: i64,
        artist: &str,
        title: &str,
    ) -> MusicObservationView {
        MusicObservationView {
            id: id.to_owned(),
            recording_id: source.map(str::to_owned),
            source_revision: source.map(str::to_owned),
            start_ms,
            duration_seconds: 180,
            canonical_track_key: canonical_track_key(artist, title, None),
            title: title.to_owned(),
            artist: artist.to_owned(),
            script_language: None,
            fingerprint_sha256: None,
            provenance: MusicProvenance::MetadataIcy,
            category: Some("regional".to_owned()),
            confidence_milli: Some(850),
            created_ms: start_ms,
        }
    }

    #[test]
    fn unicode_scripts_preserve_distinct_keys_and_collapse_whitespace_and_case() {
        let fr_a = canonical_track_key("Celine  Dion", "D'eux", None);
        let fr_b = canonical_track_key("celine dion", "d'eux", None);
        assert_eq!(fr_a, fr_b);

        let ar = canonical_track_key("فيروز", "نسم علينا الهوى", None);
        let ja = canonical_track_key("坂本龍一", "Merry Christmas Mr. Lawrence", None);
        let sw = canonical_track_key("Sauti Sol", "Suzanna", None);
        assert!(ar.starts_with("trk:"));
        assert_ne!(ar, ja);
        assert_ne!(ja, sw);
    }

    #[test]
    fn deduplication_and_unknown_airtime_denominator_hold() -> Result<()> {
        let observations = vec![
            sample_obs("m1", Some("src-a"), 1_000, "Sauti Sol", "Suzanna"),
            // Repeat within 180s cooldown on the same source deduplicates.
            sample_obs("m2", Some("src-a"), 90_000, "Sauti Sol", "Suzanna"),
            // Different source or after cooldown counts cleanly.
            sample_obs("m3", Some("src-b"), 90_000, "Sauti Sol", "Suzanna"),
            sample_obs("m4", Some("src-a"), 400_000, "فيروز", "زهرة المدائن"),
        ];
        let spec = MusicAirplayWindowSpec {
            week_start_ms: 0,
            week_end_ms: 604_800_000,
            total_sampled_seconds: 1_800,
            observed_music_seconds: 540,
            unknown_airtime_seconds: 900,
            panel_source_count: 2,
            stable_panel: true,
        };
        let report = compute_weekly_report(&spec, &observations)?;
        assert_eq!(report.raw_observation_count, 4);
        assert_eq!(report.deduplicated_play_count, 3);
        assert_eq!(report.unknown_share_bps, 5_000);
        assert_eq!(report.rankings[0].deduplicated_plays, 2);
        assert_eq!(report.rankings[0].distinct_sources, 2);
        // 360s / 1800s (total sampled including unknown airtime) = 2000 bps, NOT 360/540.
        assert_eq!(report.rankings[0].share_of_sampled_bps, 2_000);
        Ok(())
    }

    #[test]
    fn weekly_report_refuses_airtime_exceeding_total_sampled() {
        let bad = MusicAirplayWindowSpec {
            week_start_ms: 0,
            week_end_ms: 1000,
            total_sampled_seconds: 500,
            observed_music_seconds: 300,
            unknown_airtime_seconds: 201,
            panel_source_count: 1,
            stable_panel: true,
        };
        assert!(matches!(
            compute_weekly_report(&bad, &[]),
            Err(Error::InvalidInput(_))
        ));
    }
}
