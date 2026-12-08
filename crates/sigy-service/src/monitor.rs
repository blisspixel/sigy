//! Topic monitors: user-authored versions and an append-only action log.
//!
//! Only the user creates a version. Anything else, including a rule, a schedule or model
//! output, can only propose an action. A proposal is checked against the current version
//! and is applied only when that version already permits it; otherwise it is refused and
//! kept with its reason. No action can raise a cap, add a source outside the version, or
//! enable paid processing. See `docs/design/topic-monitoring.md`.

use serde::{Deserialize, Serialize};

use crate::{Error, Result, storage::validate_key};

pub mod pipeline;

pub const MAX_TERMS: usize = 64;
pub const MAX_SOURCES: usize = 32;
pub const MAX_GOAL_CHARS: usize = 2_000;
pub const MAX_TERM_CHARS: usize = 200;
pub const MAX_DAILY_AUDIO_SECONDS: u32 = 86_400;
pub const MAX_TOTAL_AUDIO_SECONDS: u64 = 366 * 86_400;

/// One literal term in one language, as the user wrote it, in any script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorTerm {
    /// A primary language subtag such as `ar`, or `und` for any language.
    pub language: String,
    pub text: String,
}

/// The user's bounds for one monitor version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorSpec {
    pub name: String,
    pub goal: String,
    pub terms: Vec<MonitorTerm>,
    /// Source revisions the monitor follows now.
    pub sources: Vec<String>,
    /// Source revisions the user approved in advance for the monitor to add later.
    #[serde(default)]
    pub candidate_sources: Vec<String>,
    #[serde(default)]
    pub schedules: Vec<String>,
    pub daily_audio_seconds: u32,
    pub total_audio_seconds: u64,
    #[serde(default)]
    pub recognition_profile: Option<String>,
    #[serde(default)]
    pub translation_profile: Option<String>,
    /// Canonical BCP 47 target language tag for automatic translation.
    /// Absent means `en`, preserving the serialized identity of old versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_target: Option<String>,
    /// Explicit bounds for newly created monitor-owned recording schedules.
    /// Absent preserves the serialized identity and independent schedules of old versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<MonitorCaptureBounds>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorCaptureBounds {
    pub daily_seconds: u32,
    pub total_seconds: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorCaptureUsage {
    pub used_today_seconds: u64,
    pub used_total_seconds: u64,
    pub reserved_total_bytes: u64,
    pub admissions: u32,
    pub refusals: Vec<(String, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorScheduleOwner {
    pub monitor_id: String,
    pub version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorCaptureAdmission {
    pub occurrence_id: String,
    pub monitor_id: String,
    pub policy_version: u32,
    pub policy_sha256: String,
    pub rule_revision: i64,
    pub source_revision: String,
    pub planned_seconds: u64,
    pub maximum_bytes: u64,
    pub admitted_ms: i64,
    pub action_ordinal: u32,
}

fn text_ok(value: &str, limit: usize) -> bool {
    let count = value.chars().count();
    count > 0 && count <= limit && !value.chars().any(char::is_control) && value.trim() == value
}

fn language_ok(value: &str) -> bool {
    (2..=3).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_lowercase())
}

fn unique(values: &[String]) -> bool {
    let mut sorted: Vec<&String> = values.iter().collect();
    sorted.sort();
    sorted.windows(2).all(|pair| pair[0] != pair[1])
}

impl MonitorSpec {
    /// Check bounds that do not need the catalog. References are checked by storage.
    /// # Errors
    /// Refuses empty or oversized text, invalid languages, duplicate or invalid references,
    /// and caps outside their bounds.
    pub fn validate(&self) -> Result<()> {
        let invalid = Error::InvalidInput("monitor specification");
        if let Some(bounds) = &self.capture
            && (!(1..=MAX_DAILY_AUDIO_SECONDS).contains(&bounds.daily_seconds)
                || !(1..=MAX_TOTAL_AUDIO_SECONDS).contains(&bounds.total_seconds)
                || bounds.total_seconds < u64::from(bounds.daily_seconds)
                || bounds.total_bytes == 0
                || bounds.total_bytes > i64::MAX.cast_unsigned())
        {
            return Err(Error::InvalidInput("monitor capture bounds"));
        }
        if !text_ok(&self.name, 120)
            || !text_ok(&self.goal, MAX_GOAL_CHARS)
            || self.terms.is_empty()
            || self.terms.len() > MAX_TERMS
            || self.sources.is_empty()
            || self.sources.len() > MAX_SOURCES
            || self.candidate_sources.len() > MAX_SOURCES
            || self.schedules.len() > MAX_SOURCES
            || !(1..=MAX_DAILY_AUDIO_SECONDS).contains(&self.daily_audio_seconds)
            || !(1..=MAX_TOTAL_AUDIO_SECONDS).contains(&self.total_audio_seconds)
            || u64::from(self.daily_audio_seconds) > self.total_audio_seconds
            || !unique(&self.sources)
            || !unique(&self.candidate_sources)
            || !unique(&self.schedules)
            || self
                .candidate_sources
                .iter()
                .any(|candidate| self.sources.contains(candidate))
        {
            return Err(invalid);
        }
        for term in &self.terms {
            if !(language_ok(&term.language)) || !text_ok(&term.text, MAX_TERM_CHARS) {
                return Err(Error::InvalidInput("monitor term"));
            }
        }
        for reference in self
            .sources
            .iter()
            .chain(&self.candidate_sources)
            .chain(&self.schedules)
        {
            validate_key(reference, "monitor reference")?;
        }
        for profile in self
            .recognition_profile
            .iter()
            .chain(&self.translation_profile)
        {
            validate_key(profile, "monitor profile")?;
        }
        if let Some(target) = &self.translation_target {
            if self.translation_profile.is_none() {
                return Err(Error::InvalidInput(
                    "monitor translation target requires a translation profile",
                ));
            }
            if !crate::translation::target_valid(target) {
                return Err(Error::InvalidInput("monitor translation target"));
            }
        }
        Ok(())
    }

    /// Effective translation target for this monitor version, defaulting to `en`.
    #[must_use]
    pub fn effective_translation_target(&self) -> &str {
        self.translation_target
            .as_deref()
            .unwrap_or(crate::translation::DEFAULT_TARGET)
    }

    /// The version identity: a hash of the canonical specification.
    /// # Errors
    /// Fails only if serialization fails.
    pub fn digest(&self) -> Result<String> {
        Ok(crate::recognition::sha256_hex(&serde_json::to_vec(&(
            "sigy-monitor-spec-v1",
            self,
        ))?))
    }
}

/// Who asked for an action. Only `user` may pause or resume without a policy check; no
/// origin can change a version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOrigin {
    User,
    Schedule,
    Rule,
    Model,
}

impl ActionOrigin {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Schedule => "schedule",
            Self::Rule => "rule",
            Self::Model => "model",
        }
    }
}

/// A proposed change. Changing caps, terms or profiles, or enabling paid processing, is not a
/// proposal kind: those need a new user version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Proposal {
    Pause,
    Resume,
    AddSource {
        source: String,
    },
    RemoveSource {
        source: String,
    },
    /// Anything else a proposer asked for, kept verbatim (bounded) so the refusal is visible.
    Other {
        request: String,
    },
}

impl Proposal {
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::AddSource { .. } => "add_source",
            Self::RemoveSource { .. } => "remove_source",
            Self::Other { .. } => "other",
        }
    }
}

/// The policy decision for one proposal against one version. Pure and deterministic.
#[must_use]
pub fn decide(
    spec: &MonitorSpec,
    active_sources: &[String],
    proposal: &Proposal,
) -> (bool, &'static str) {
    match proposal {
        Proposal::Pause | Proposal::Resume => (true, "within-policy"),
        Proposal::AddSource { source } if active_sources.contains(source) => {
            (false, "already-followed")
        }
        Proposal::AddSource { source }
            if spec.sources.contains(source) || spec.candidate_sources.contains(source) =>
        {
            if active_sources.len() >= MAX_SOURCES {
                (false, "source-limit")
            } else {
                (true, "approved-candidate")
            }
        }
        Proposal::AddSource { .. } => (false, "outside-approved-sources"),
        Proposal::RemoveSource { source } if active_sources.contains(source) => {
            if active_sources.len() == 1 {
                (false, "last-source")
            } else {
                (true, "within-policy")
            }
        }
        Proposal::RemoveSource { .. } => (false, "not-followed"),
        Proposal::Other { .. } => (false, "requires-user-version"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorVersion {
    pub monitor_id: String,
    pub version: u32,
    pub spec: MonitorSpec,
    pub spec_sha256: String,
    pub created_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorAction {
    pub monitor_id: String,
    pub ordinal: u32,
    /// The version this proposal was checked against.
    pub policy_version: u32,
    pub origin: ActionOrigin,
    pub proposal: Proposal,
    /// `applied` or `refused`.
    pub decision: String,
    pub reason: String,
    /// Always zero: no monitor action reserves or spends money in this release.
    pub amount_usd: String,
    pub created_ms: i64,
}

/// Automatic processing of one monitor so far, for `monitor show`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorProcessing {
    pub used_today_us: u64,
    pub used_total_us: u64,
    pub recognition_queued: u32,
    pub translation_queued: u32,
    /// Skipped steps by stage and reason, sorted.
    pub skipped: Vec<(String, String, u32)>,
}

/// Current state derived from the latest version and applied actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorView {
    pub id: String,
    pub version: MonitorVersion,
    pub paused: bool,
    pub active_sources: Vec<String>,
    pub actions: u32,
    pub processing: MonitorProcessing,
    #[serde(default)]
    pub capture_usage: MonitorCaptureUsage,
}

/// Longest window a coverage or match request may cover.
pub const MAX_WINDOW_MS: i64 = 31 * 86_400_000;
/// Most captures read per source for one request.
pub const MAX_WINDOW_CAPTURES: usize = 1_024;
/// Most passage matches returned by one request.
pub const MATCH_PAGE: usize = 64;
/// Most transcripts inspected by one bounded passage-match request.
pub(crate) const MAX_SCANNED_TRANSCRIPTS: u32 = 512;

/// A half-open wall-clock window on capture start times.
/// # Errors
/// Refuses a reversed, empty or overlong window.
pub fn check_window(from_ms: i64, to_ms: i64) -> Result<()> {
    if from_ms < 0 || to_ms <= from_ms || to_ms - from_ms > MAX_WINDOW_MS {
        return Err(Error::InvalidInput("monitor window"));
    }
    Ok(())
}

/// Case-insensitive literal containment. No normalization, stemming or diacritic folding:
/// a term matches only text that contains it as written, ignoring letter case.
#[must_use]
pub fn term_matches(term: &str, text: &str) -> bool {
    text.to_lowercase().contains(&term.to_lowercase())
}

/// Which stored text a term is compared with. English terms are compared with the English
/// translation and the original; other terms only with the original script; `und` with both.
#[must_use]
pub fn searches_english(language: &str) -> bool {
    searches_translation(language, crate::translation::DEFAULT_TARGET)
}

/// Whether a monitor term in `term_language` should also match translated text in `target`.
/// `und` matches any target; otherwise the term's language must accept `target` (e.g. `fr`
/// matches `fr` and `fr-CA`, `en` matches `en`).
#[must_use]
pub fn searches_translation(term_language: &str, target: &str) -> bool {
    term_language == "und" || crate::archive::ArchiveQuery::language_accepts(term_language, target)
}

/// Stage counts for one followed source in one window. Each stage is counted on its own;
/// no stage implies another and nothing is combined into a single percentage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceCoverage {
    pub source: String,
    /// Capture jobs that started in the window.
    pub captures: u32,
    /// Captures with a published, decoded file.
    pub published: u32,
    /// Decoded audio in published files.
    pub recorded_us: u64,
    /// Recorded gaps inside those captures.
    pub gaps: u32,
    pub gap_us: u64,
    /// Published captures with a published analysis pin.
    pub pinned: u32,
    /// Pins whose latest recognition revision has text, and the audio that revision covers.
    pub transcribed: u32,
    pub transcribed_us: u64,
    /// Pins whose latest recognition revision found no text.
    pub no_text: u32,
    pub no_text_us: u64,
    /// Cues in the latest translation of those transcripts, by state.
    pub translated_cues: u32,
    pub untranslated_cues: u32,
    /// Cues with text whose transcript has no translation at all.
    pub cues_without_translation: u32,
    /// Untranslated cue reasons with counts, sorted by reason.
    pub untranslated_reasons: Vec<(String, u32)>,
    /// More captures existed than one request reads.
    pub truncated: bool,
}

/// Occurrences of one saved schedule in the window, by state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleCoverage {
    pub schedule: String,
    pub admitted: u32,
    pub missed_elapsed: u32,
    pub missed_spring_forward: u32,
    pub waiting: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorCoverage {
    pub id: String,
    pub version: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    pub daily_audio_seconds: u32,
    pub sources: Vec<SourceCoverage>,
    pub schedules: Vec<ScheduleCoverage>,
}

/// One term found in one published cue, with everything needed to go back to the audio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PassageMatch {
    pub source: String,
    pub recording_id: String,
    pub capture_start_ms: i64,
    pub transcript_id: String,
    pub transcript_revision: i64,
    pub cue_ordinal: u32,
    /// Media clock of the cue in the pinned recording, half-open.
    pub start_us: u64,
    pub end_us: u64,
    pub term_language: String,
    pub term: String,
    /// `original` or `english`.
    pub field: String,
    pub original: String,
    pub translation_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_target: Option<String>,
    pub english: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorMatches {
    pub id: String,
    pub version: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    pub transcripts_scanned: u32,
    pub matches: Vec<PassageMatch>,
    /// More matches, or more captures, existed than one request returns.
    pub more: bool,
}

/// What the finding says about the cue's audio. Times are stored only for [`FindingOriginal::Retained`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingOriginal {
    /// The cue lies inside one published interval of the retained recording.
    Retained,
    /// The recording is deleting or deleted. No interval is stored.
    Expired,
    /// The cue is uncovered or overlaps a gap. No interval is stored.
    Missing,
}

/// The citation a user asks to store. The service copies the cue interval when it is retained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindingCite {
    pub transcript_id: String,
    pub transcript_revision: i64,
    pub translation_revision: i64,
    pub cue_ordinal: u32,
    pub original: FindingOriginal,
}

/// One stored citation. Absent stale fields mean the cited revisions are still current.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindingPage {
    pub monitor_id: String,
    pub id: String,
    pub transcript_id: String,
    pub transcript_revision: i64,
    pub translation_revision: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_target: Option<String>,
    pub cue_ordinal: u32,
    pub original: FindingOriginal,
    pub recording_id: String,
    pub start_us: Option<u64>,
    pub end_us: Option<u64>,
    pub original_script: String,
    pub english: Option<String>,
    pub untranslated_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_transcript: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_translation: Option<bool>,
}

/// One finding inside a frozen briefing generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BriefingMember {
    pub finding_id: String,
    pub group_ordinal: u32,
    pub original_script: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_target: Option<String>,
    pub english: Option<String>,
    pub untranslated_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_transcript: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_translation: Option<bool>,
}

/// A coverage-first briefing. Finding membership and coverage are frozen at publish.
/// Classification stays off, so support and contradiction are not assigned by a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BriefingPage {
    pub monitor_id: String,
    pub id: String,
    pub generation: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    /// Monitor version current when the generation was stored.
    pub monitor_version: u32,
    /// Always `off` for this operation.
    pub classification: String,
    /// Repetition groups, counting each group once.
    pub corroboration: u32,
    pub coverage: MonitorCoverage,
    pub members: Vec<BriefingMember>,
}

/// Export document name. This file is not a catalog.
pub const BRIEFING_DOCUMENT: &str = "sigy.briefing";

/// The sentence carried by every briefing export.
pub const BRIEFING_EXPORT_NOTE: &str = "This snapshot is not the catalog. It grants no permission, spend, or retention. Wording remains uncertain. This is not human review.";

/// A redacted snapshot of one frozen generation. It grants no authority.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BriefingExport {
    pub document: String,
    pub document_version: u32,
    pub catalog: bool,
    pub authority: String,
    pub note: String,
    pub monitor_id: String,
    pub briefing_id: String,
    pub generation: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    pub monitor_version: u32,
    pub classification: String,
    pub corroboration: u32,
    pub coverage: MonitorCoverage,
    pub members: Vec<BriefingMember>,
}

/// Copy one stored generation into the redacted export document.
#[must_use]
pub fn briefing_export(page: &BriefingPage) -> BriefingExport {
    BriefingExport {
        document: BRIEFING_DOCUMENT.to_owned(),
        document_version: 1,
        catalog: false,
        authority: "none".to_owned(),
        note: BRIEFING_EXPORT_NOTE.to_owned(),
        monitor_id: page.monitor_id.clone(),
        briefing_id: page.id.clone(),
        generation: page.generation,
        from_ms: page.from_ms,
        to_ms: page.to_ms,
        monitor_version: page.monitor_version,
        classification: page.classification.clone(),
        corroboration: page.corroboration,
        coverage: page.coverage.clone(),
        members: page.members.clone(),
    }
}

#[cfg(test)]
mod tests;
