//! Per-model hotword filtering, sanitization, and digest compilation (#87).
//!
//! Because a single unencodable hotword can disable an entire hotword list in
//! transducer decoders such as `sherpa-onnx` Parakeet TDT v3, monitor terms must be
//! filtered per model before a candidate pass runs, with skipped terms explicitly
//! reported rather than silently dropped.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{TermBoostError, hex_prefix};

/// Maximum number of monitor terms allowed in one compiled hotword plan.
pub const MAX_HOTWORDS: usize = 512;
/// Maximum UTF-8 byte length of a single monitor term.
pub const MAX_HOTWORD_BYTES: usize = 256;
/// Minimum finite positive boost weight.
pub const MIN_HOTWORD_WEIGHT: f32 = 0.1;
/// Maximum finite positive boost weight.
pub const MAX_HOTWORD_WEIGHT: f32 = 10.0;
/// Default hotword boost weight.
pub const DEFAULT_HOTWORD_WEIGHT: f32 = 1.5;

/// Model-declared language and script capabilities for hotword boosting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelHotwordCapabilities {
    pub model_profile_id: String,
    pub supported_languages: BTreeSet<String>,
    /// Whether only Latin-script letters, ASCII digits, spaces, and basic punctuation are encodable.
    pub latin_script_only: bool,
}

impl ModelHotwordCapabilities {
    /// Declared 25-language European capability set matching Parakeet TDT 0.6B v3.
    #[must_use]
    pub fn parakeet_tdt_v3_european_25() -> Self {
        let langs = [
            "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hr", "hu", "it", "lt",
            "lv", "mt", "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "uk",
        ];
        Self {
            model_profile_id: "parakeet-tdt-0.6b-v3-int8".to_owned(),
            supported_languages: langs.into_iter().map(str::to_owned).collect(),
            latin_script_only: false,
        }
    }

    /// Latin-only subset for tests or Latin-vocabulary transducers.
    #[must_use]
    pub fn european_latin_only(model_profile_id: impl Into<String>) -> Self {
        let langs = ["en", "es", "fr", "pt", "de", "it", "nl", "pl", "ro", "sv"];
        Self {
            model_profile_id: model_profile_id.into(),
            supported_languages: langs.into_iter().map(str::to_owned).collect(),
            latin_script_only: true,
        }
    }

    /// Check whether a single character is encodable under this model's script bounds.
    #[must_use]
    pub fn char_encodable(&self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '-' | '\'' | '.' | '/' | '&') {
            return true;
        }
        if self.latin_script_only {
            return is_latin_letter(ch);
        }
        // European 25 includes Latin (with diacritics), Greek, and Cyrillic letters.
        is_latin_letter(ch) || is_greek_letter(ch) || is_cyrillic_letter(ch)
    }
}

fn is_latin_letter(ch: char) -> bool {
    let cp = ch as u32;
    (0x00C0..=0x024F).contains(&cp) || (0x1E00..=0x1EFF).contains(&cp)
}

fn is_greek_letter(ch: char) -> bool {
    let cp = ch as u32;
    (0x0370..=0x03FF).contains(&cp)
}

fn is_cyrillic_letter(ch: char) -> bool {
    let cp = ch as u32;
    (0x0400..=0x04FF).contains(&cp)
}

/// Input monitor term specification before per-model filtering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorTermSpec {
    pub id: String,
    pub language: String,
    pub term: String,
    pub weight: f32,
    #[serde(default)]
    pub negative_control: bool,
}

/// Reason a term was excluded from a model's hotword list rather than poisoning the whole run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotwordSkipReason {
    UnsupportedLanguage,
    UnencodableCharacter,
    DuplicateNormalizedTerm,
}

/// One validated, model-encodable hotword entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompiledHotword {
    pub id: String,
    pub language: String,
    pub term: String,
    pub weight: f32,
    pub negative_control: bool,
}

/// One term skipped during per-model filtering with its explicit reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkippedHotword {
    pub id: String,
    pub language: String,
    pub term: String,
    pub reason: HotwordSkipReason,
}

/// Deterministic compiled hotword list bound to one model profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompiledHotwordPlan {
    pub model_profile_id: String,
    pub boostable: Vec<CompiledHotword>,
    pub skipped: Vec<SkippedHotword>,
    /// Deterministic SHA-256 hex digest of the compiled boostable hotword table.
    pub hotword_list_sha256: String,
}

impl CompiledHotwordPlan {
    /// Render the `sherpa-onnx` `--hotwords-file` format (`<term> :<weight>`), one per line.
    #[must_use]
    pub fn render_hotwords_lines(&self) -> String {
        let mut out = String::new();
        for item in &self.boostable {
            use std::fmt::Write;
            let _ = writeln!(&mut out, "{} :{:.2}", item.term, item.weight);
        }
        out
    }
}

fn validate_term_spec(
    spec: &MonitorTermSpec,
    seen_ids: &mut BTreeSet<String>,
) -> Result<(String, String, String), TermBoostError> {
    let id = spec.id.trim();
    if id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
        return Err(TermBoostError::InvalidField {
            field: "term.id",
            detail: "must be 1..=128 non-control characters".to_owned(),
        });
    }
    if !seen_ids.insert(id.to_owned()) {
        return Err(TermBoostError::DuplicateIdentifier {
            field: "term.id",
            id: id.to_owned(),
        });
    }

    let lang = spec.language.trim().to_ascii_lowercase();
    if lang.len() < 2
        || lang.len() > 16
        || !lang.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        return Err(TermBoostError::InvalidField {
            field: "term.language",
            detail: format!("invalid language tag '{lang}'"),
        });
    }

    let term = spec.term.trim();
    if term.is_empty() || term.len() > MAX_HOTWORD_BYTES || term.chars().any(char::is_control) {
        return Err(TermBoostError::InvalidField {
            field: "term.term",
            detail: "must be non-empty, <= 256 bytes, and contain no control characters".to_owned(),
        });
    }

    if !spec.weight.is_finite() || !(MIN_HOTWORD_WEIGHT..=MAX_HOTWORD_WEIGHT).contains(&spec.weight)
    {
        return Err(TermBoostError::InvalidField {
            field: "term.weight",
            detail: format!("must be finite within [{MIN_HOTWORD_WEIGHT}, {MAX_HOTWORD_WEIGHT}]"),
        });
    }

    Ok((id.to_owned(), lang, term.to_owned()))
}

fn hotword_plan_digest(model_profile_id: &str, boostable: &[CompiledHotword]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sigy-hotword-plan-v1\0");
    hasher.update(model_profile_id.as_bytes());
    hasher.update(b"\0");
    for item in boostable {
        hasher.update(item.id.as_bytes());
        hasher.update(b"|");
        hasher.update(item.language.as_bytes());
        hasher.update(b"|");
        hasher.update(item.term.as_bytes());
        hasher.update(b"|");
        hasher.update(item.weight.to_bits().to_le_bytes());
        hasher.update(b"\n");
    }
    hex_prefix(&hasher.finalize(), 32)
}

/// Validate and filter monitor terms for one boosting model without letting any single
/// unencodable or out-of-scope term disable the remaining terms.
///
/// # Errors
/// Returns [`TermBoostError`] on empty input, capacity overflow, invalid/control-character IDs
/// or terms, duplicate IDs, or out-of-range/non-finite weights.
pub fn compile_hotwords(
    capabilities: &ModelHotwordCapabilities,
    terms: &[MonitorTermSpec],
) -> Result<CompiledHotwordPlan, TermBoostError> {
    if terms.is_empty() {
        return Err(TermBoostError::EmptyInput("terms"));
    }
    if terms.len() > MAX_HOTWORDS {
        return Err(TermBoostError::LimitExceeded {
            field: "terms",
            count: terms.len(),
            max: MAX_HOTWORDS,
        });
    }

    let mut seen_ids = BTreeSet::new();
    let mut seen_scoped_literals = BTreeSet::new();
    let mut boostable = Vec::new();
    let mut skipped = Vec::new();

    for spec in terms {
        let (id, lang, term) = validate_term_spec(spec, &mut seen_ids)?;

        let base_lang = lang.split('-').next().unwrap_or(lang.as_str());
        if !capabilities.supported_languages.contains(base_lang) {
            skipped.push(SkippedHotword {
                id,
                language: lang,
                term,
                reason: HotwordSkipReason::UnsupportedLanguage,
            });
            continue;
        }

        if !term.chars().all(|ch| capabilities.char_encodable(ch)) {
            skipped.push(SkippedHotword {
                id,
                language: lang,
                term,
                reason: HotwordSkipReason::UnencodableCharacter,
            });
            continue;
        }

        let dedup_key = (lang.clone(), term.to_lowercase());
        if !seen_scoped_literals.insert(dedup_key) {
            skipped.push(SkippedHotword {
                id,
                language: lang,
                term,
                reason: HotwordSkipReason::DuplicateNormalizedTerm,
            });
            continue;
        }

        boostable.push(CompiledHotword {
            id,
            language: lang,
            term,
            weight: spec.weight,
            negative_control: spec.negative_control,
        });
    }

    let hotword_list_sha256 = hotword_plan_digest(&capabilities.model_profile_id, &boostable);
    Ok(CompiledHotwordPlan {
        model_profile_id: capabilities.model_profile_id.clone(),
        boostable,
        skipped,
        hotword_list_sha256,
    })
}
