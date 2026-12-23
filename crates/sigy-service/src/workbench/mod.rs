//! Stage 11 offline Morse, historical Enigma, and learning campaign workbench domain.
//!
//! All transforms run offline over self-generated or explicitly imported artifacts, grant zero
//! network/RF/paid authority, keep challenge solutions isolated from solver inputs, and keep
//! local jurisdiction guidance separate from legal permission.

pub mod challenge;
pub mod enigma;
pub mod lessons;
pub mod morse;

use serde::{Deserialize, Serialize};

/// Maximum characters encoded or decoded in one bounded Morse request.
pub const MAX_MORSE_TEXT: usize = 2_048;
/// Maximum timing events decoded in one bounded Morse timing trace.
pub const MAX_MORSE_EVENTS: usize = 16_384;
/// Maximum characters processed in one bounded Enigma transform request.
pub const MAX_ENIGMA_TEXT: usize = 2_048;
/// Maximum candidate rotor start windows inspected in one bounded classical crib search.
pub const MAX_CHALLENGE_CANDIDATES: u32 = 17_576;
/// Maximum characters allowed in one classical challenge message or crib.
pub const MAX_CHALLENGE_TEXT: usize = 512;

/// Key-down mark or silent gap interval in milliseconds with amplitude envelope cue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorseTimingEvent {
    pub mark: bool,
    pub duration_ms: u32,
}

/// Decoded Morse symbol token separating confident glyphs from ambiguous uncertainty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorseDecodedToken {
    pub code: String,
    pub symbol: String,
    pub uncertain: bool,
    pub reason: Option<String>,
}

/// Deterministic ITU-R M.1677-1 encode output (tone timings for receive-only practice).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorseEncodedOutput {
    pub wpm: u16,
    pub dot_ms: u32,
    pub alphabet: String,
    pub normalized_input: String,
    pub code_string: String,
    pub events: Vec<MorseTimingEvent>,
    pub uncertain_characters: usize,
}

/// Decoded Morse output preserving ambiguous marks/gaps explicitly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MorseDecodedOutput {
    pub wpm: u16,
    pub dot_ms: u32,
    pub alphabet: String,
    pub text: String,
    pub tokens: Vec<MorseDecodedToken>,
    pub uncertain_count: usize,
}

/// Explicitly dated historical Enigma variant governing allowed rotor/reflector pools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnigmaVariant {
    EnigmaI,
    EnigmaM3,
    EnigmaM4,
}

impl EnigmaVariant {
    /// Human-readable canonical label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EnigmaI => "enigma_i",
            Self::EnigmaM3 => "enigma_m3",
            Self::EnigmaM4 => "enigma_m4",
        }
    }
}

/// Named historical Enigma rotor wheel (service wheels `I..=VIII` and stationary `Beta`/`Gamma`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RotorId {
    I,
    Ii,
    Iii,
    Iv,
    V,
    Vi,
    Vii,
    Viii,
    Beta,
    Gamma,
}

impl RotorId {
    /// Canonical lowercase label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::I => "I",
            Self::Ii => "II",
            Self::Iii => "III",
            Self::Iv => "IV",
            Self::V => "V",
            Self::Vi => "VI",
            Self::Vii => "VII",
            Self::Viii => "VIII",
            Self::Beta => "Beta",
            Self::Gamma => "Gamma",
        }
    }

    /// Parse case-insensitive rotor token (`I`..`VIII`, `Beta`, `Gamma`).
    ///
    /// # Errors
    /// Fails closed on unknown rotor identifiers.
    pub fn parse(raw: &str) -> crate::Result<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "I" => Ok(Self::I),
            "II" => Ok(Self::Ii),
            "III" => Ok(Self::Iii),
            "IV" => Ok(Self::Iv),
            "V" => Ok(Self::V),
            "VI" => Ok(Self::Vi),
            "VII" => Ok(Self::Vii),
            "VIII" => Ok(Self::Viii),
            "BETA" => Ok(Self::Beta),
            "GAMMA" => Ok(Self::Gamma),
            _ => Err(crate::Error::InvalidInput("enigma rotor id")),
        }
    }
}

/// Named historical Enigma reflector (`UKW`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReflectorId {
    UkwA,
    UkwB,
    UkwC,
    UkwBThin,
    UkwCThin,
}

impl ReflectorId {
    /// Canonical reflector label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UkwA => "ukw_a",
            Self::UkwB => "ukw_b",
            Self::UkwC => "ukw_c",
            Self::UkwBThin => "ukw_b_thin",
            Self::UkwCThin => "ukw_c_thin",
        }
    }

    /// Parse case-insensitive reflector identifier.
    ///
    /// # Errors
    /// Fails closed on unsupported reflector identifiers.
    pub fn parse(raw: &str) -> crate::Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ukw_a" | "ukwa" | "a" => Ok(Self::UkwA),
            "ukw_b" | "ukwb" | "b" => Ok(Self::UkwB),
            "ukw_c" | "ukwc" | "c" => Ok(Self::UkwC),
            "ukw_b_thin" | "ukwbthin" | "b_thin" => Ok(Self::UkwBThin),
            "ukw_c_thin" | "ukwcthin" | "c_thin" => Ok(Self::UkwCThin),
            _ => Err(crate::Error::InvalidInput("enigma reflector id")),
        }
    }
}

/// Full Enigma setup parameters in left-to-right physical slot order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnigmaConfig {
    pub variant: EnigmaVariant,
    pub reflector: ReflectorId,
    /// Left-to-right wheel slots: 3 wheels (`I..=V`/`VIII`) or M4 4 wheels (`[Beta/Gamma, w1, w2, w3]`).
    pub rotors: Vec<RotorId>,
    /// Left-to-right ring settings as uppercase `'A'..='Z'` (`'A'` == ring `01`).
    pub ring_settings: Vec<char>,
    /// Left-to-right initial window letters (`'A'..='Z'`).
    pub window_positions: Vec<char>,
    /// Up to 13 pairwise uppercase plugboard pairs (`"AM"` swaps `A` and `M`).
    pub plugboard_pairs: Vec<String>,
}

/// Exact mechanical stepping and electrical path trace for one keypress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnigmaStepTrace {
    pub index: usize,
    pub window_before: String,
    pub window_after: String,
    pub double_stepped: bool,
    pub input_char: char,
    pub plugboard_in: char,
    pub forward_path: Vec<char>,
    pub reflector_out: char,
    pub reverse_path: Vec<char>,
    pub plugboard_out: char,
    pub output_char: char,
}

/// Deterministic historical Enigma transformation output with full trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnigmaOutput {
    pub variant: EnigmaVariant,
    pub initial_window: String,
    pub final_window: String,
    pub normalized_input: String,
    pub ciphertext: String,
    pub steps: Vec<EnigmaStepTrace>,
}

/// Public search domain bounds passed to the bounded classical solver (never carries answers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CribSearchDomain {
    pub variant: EnigmaVariant,
    pub reflector: ReflectorId,
    pub rotors: Vec<RotorId>,
    pub ring_settings: Vec<char>,
    pub plugboard_pairs: Vec<String>,
    /// Optional fixed left-most prefix for M4 Greek window or narrowed search (`""` searches all 3-wheel starts).
    pub window_prefix: String,
    pub max_candidates: u32,
}

/// Specification to generate an isolated historical challenge + withheld solution record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeSpec {
    pub id: String,
    pub config: EnigmaConfig,
    pub plaintext: String,
    pub released_cribs: Vec<String>,
}

/// Solver-visible challenge record (excludes plaintext, answer window, and secret seeds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeView {
    pub id: String,
    pub ciphertext: String,
    pub alphabet: String,
    pub domain: CribSearchDomain,
    pub released_cribs: Vec<String>,
    pub created_ms: i64,
}

/// Secret solution stored strictly separately from solver inputs until explicit reveal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeSolution {
    pub challenge_id: String,
    pub normalized_plaintext: String,
    pub secret_config: EnigmaConfig,
}

/// Single ranked heuristic candidate from a bounded classical crib search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeCandidate {
    pub rank: u32,
    pub window_guess: String,
    pub heuristic_score: i64,
    pub score_basis: String,
    pub preview_plaintext: String,
}

/// Recorded bounded unknown-key challenge attempt (explicitly distinguishes budget exhaustion).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeAttemptView {
    pub challenge_id: String,
    pub attempt_id: String,
    pub state: String,
    pub candidates_tested: u32,
    pub budget_exhausted: bool,
    pub stopping_reason: String,
    pub heuristic_notice: String,
    pub top_candidates: Vec<ChallengeCandidate>,
    pub best_plaintext: Option<String>,
    pub revealed_ms: Option<i64>,
    pub created_ms: i64,
}

/// Comparison produced after the attempt is fixed and the solution is revealed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRevealComparison {
    pub challenge_id: String,
    pub attempt_id: String,
    pub plaintext_matched: bool,
    pub settings_matched: bool,
    pub equivalent_settings: bool,
    pub declared_plaintext: String,
    pub revealed_window: String,
}

/// Local editable setup guidance (default US, never inferred from IP/GPS, not legal advice).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JurisdictionGuidance {
    pub country_code: String,
    pub region: Option<String>,
    pub guidance_summary: String,
    pub lawful_use_notice: String,
    pub updated_ms: i64,
}

/// Built-in offline learning route lesson metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LearningLesson {
    pub id: String,
    pub track: String,
    pub title: String,
    pub reconstructed: bool,
    pub summary: String,
    pub provenance_note: String,
    pub recommended_action: String,
}

/// Aggregate snapshot returned by `workbench` IPC and CLI commands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkbenchSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub morse_encoded: Option<MorseEncodedOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub morse_decoded: Option<MorseDecodedOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enigma_trace: Option<EnigmaOutput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub challenges: Vec<ChallengeView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_challenge: Option<ChallengeView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<ChallengeAttemptView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reveal: Option<ChallengeRevealComparison>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lessons: Vec<LearningLesson>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guidance: Option<JurisdictionGuidance>,
}
