//! Stage 11 offline Morse, historical Enigma, challenge, and learning workbench CLI.

use std::io::{self, Write};

use clap::{Args, Subcommand};
use sigy_service::{
    control::{Operation, WorkbenchOperation},
    workbench::{
        ChallengeSpec, EnigmaConfig, EnigmaVariant, MorseTimingEvent, ReflectorId, RotorId,
        WorkbenchSnapshot,
    },
};

use crate::explorer::text::sanitize;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Args)]
pub struct EnigmaFlags {
    /// Variant: `enigma_i`, `enigma_m3`, or `enigma_m4`.
    #[arg(long, default_value = "enigma_i", value_parser = ["enigma_i", "enigma_m3", "enigma_m4"])]
    pub variant: String,
    /// Reflector: `ukw_a`, `ukw_b`, `ukw_c`, `ukw_b_thin`, or `ukw_c_thin`.
    #[arg(long, default_value = "ukw_b")]
    pub reflector: String,
    /// Comma-separated left-to-right rotors (`I,II,III` or `Beta,I,II,III`).
    #[arg(long, default_value = "I,II,III")]
    pub rotors: String,
    /// Ring settings as letters (`AAA`) or comma-separated `1..=26` integers (`01,01,01`).
    #[arg(long, default_value = "AAA")]
    pub rings: String,
    /// Initial window positions as uppercase letters (`AAA` or `AAAA`).
    #[arg(long, default_value = "AAA")]
    pub window: String,
    /// Comma-separated plugboard letter pairs (`AM,FI,NV`).
    #[arg(long)]
    pub plugs: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum WorkbenchCommand {
    /// Encode text cleanly into ITU-R M.1677-1 Morse dots/dashes and mark/gap timings.
    MorseEncode {
        /// Plaintext message to encode.
        text: String,
        /// Speed in words per minute (`5..=60`).
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(5..=60))]
        wpm: u16,
    },
    /// Decode mark/gap timing pairs (`m:60,g:60,m:180`), surfacing ambiguous pulses as `?`.
    MorseDecode {
        /// Comma-separated `m:<ms>` / `g:<ms>` timing pairs.
        #[arg(long)]
        events: String,
        /// Reference speed in words per minute (`5..=60`).
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u16).range(5..=60))]
        wpm: u16,
    },
    /// Trace a documented Enigma I/M3/M4 transformation step by step.
    EnigmaTrace {
        /// Plaintext or ciphertext string (`ASCII` letters).
        text: String,
        #[command(flatten)]
        enigma: EnigmaFlags,
    },
    /// Generate an isolated offline classical challenge keeping answers separate from solver reads.
    ChallengeCreate {
        /// Unique challenge identifier.
        id: String,
        /// Withheld plaintext message (`ASCII` letters).
        plaintext: String,
        /// Explicit released crib words (repeatable).
        #[arg(long = "crib", required = true)]
        cribs: Vec<String>,
        #[command(flatten)]
        enigma: EnigmaFlags,
    },
    /// List public offline challenge views without accessing withheld solution records.
    Challenges {
        /// Maximum challenges to return (`1..=128`).
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u32).range(1..=128))]
        limit: u32,
    },
    /// Execute one bounded unknown-key crib search against the solver-isolated public challenge.
    Attempt {
        /// Target challenge ID.
        challenge_id: String,
        /// Unique attempt ID.
        attempt_id: String,
        /// Bounded candidate start-window count (`1..=17576`).
        #[arg(long, default_value_t = 128, value_parser = clap::value_parser!(u32).range(1..=17576))]
        budget: u32,
    },
    /// Reveal the withheld challenge answer after a finished attempt and compare outcomes.
    Reveal {
        /// Challenge ID.
        challenge_id: String,
        /// Completed attempt ID to compare.
        attempt_id: String,
    },
    /// List offline learning campaign lessons backed by real workbench components.
    Lessons,
    /// Show local editable setup guidance (default US, never inferred from IP/GPS).
    Guidance,
    /// Store editable country/region setup guidance locally (grants zero legal/radio authority).
    SetGuidance {
        /// Two-letter `ISO` country code (`US`, `DE`, `GB`, etc.).
        country_code: String,
        /// Optional state or province label.
        #[arg(long)]
        region: Option<String>,
    },
}

impl WorkbenchCommand {
    /// Convert CLI arguments into a typed [`Operation::Workbench`].
    ///
    /// # Errors
    /// Fails closed on malformed timings, Enigma rotors, or empty inputs.
    pub fn operation(&self) -> Result<Operation> {
        let command = match self {
            Self::MorseEncode { text, wpm } => WorkbenchOperation::MorseEncode {
                text: text.clone(),
                wpm: *wpm,
            },
            Self::MorseDecode { events, wpm } => WorkbenchOperation::MorseDecode {
                events: parse_morse_events(events)?,
                wpm: *wpm,
            },
            Self::EnigmaTrace { text, enigma } => WorkbenchOperation::EnigmaTrace {
                config: parse_enigma_flags(enigma)?,
                plaintext: text.clone(),
            },
            Self::ChallengeCreate {
                id,
                plaintext,
                cribs,
                enigma,
            } => WorkbenchOperation::CreateChallenge {
                spec: Box::new(ChallengeSpec {
                    id: id.clone(),
                    config: parse_enigma_flags(enigma)?,
                    plaintext: plaintext.clone(),
                    released_cribs: cribs.clone(),
                }),
            },
            Self::Challenges { limit } => WorkbenchOperation::ListChallenges { limit: *limit },
            Self::Attempt {
                challenge_id,
                attempt_id,
                budget,
            } => WorkbenchOperation::AttemptChallenge {
                challenge_id: challenge_id.clone(),
                attempt_id: attempt_id.clone(),
                budget: *budget,
            },
            Self::Reveal {
                challenge_id,
                attempt_id,
            } => WorkbenchOperation::RevealChallenge {
                challenge_id: challenge_id.clone(),
                attempt_id: attempt_id.clone(),
            },
            Self::Lessons => WorkbenchOperation::ListLessons {},
            Self::Guidance => WorkbenchOperation::GetGuidance {},
            Self::SetGuidance {
                country_code,
                region,
            } => WorkbenchOperation::SetGuidance {
                country_code: country_code.clone(),
                region: region.clone(),
            },
        };
        Ok(Operation::Workbench { command })
    }
}

fn parse_morse_events(raw: &str) -> Result<Vec<MorseTimingEvent>> {
    let mut events = Vec::new();
    for item in raw.split(',') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (kind, dur_raw) = trimmed
            .split_once(':')
            .ok_or("morse timing must use m:<ms> or g:<ms>")?;
        let mark = match kind.trim().to_ascii_lowercase().as_str() {
            "m" | "mark" => true,
            "g" | "gap" => false,
            _ => return Err("morse timing kind must be m/mark or g/gap".into()),
        };
        let duration_ms: u32 = dur_raw.trim().parse()?;
        events.push(MorseTimingEvent { mark, duration_ms });
    }
    Ok(events)
}

fn parse_rings(raw: &str) -> Result<Vec<char>> {
    let trimmed = raw.trim();
    if trimmed.contains(',') {
        let mut out = Vec::new();
        for tok in trimmed.split(',') {
            let n: u8 = tok.trim().parse()?;
            if !(1..=26).contains(&n) {
                return Err("numeric Enigma ring must be 1..=26".into());
            }
            out.push(char::from(b'A' + (n - 1)));
        }
        return Ok(out);
    }
    Ok(trimmed.chars().collect())
}

fn parse_enigma_flags(flags: &EnigmaFlags) -> Result<EnigmaConfig> {
    let variant = match flags.variant.as_str() {
        "enigma_i" => EnigmaVariant::EnigmaI,
        "enigma_m3" => EnigmaVariant::EnigmaM3,
        "enigma_m4" => EnigmaVariant::EnigmaM4,
        _ => return Err("unsupported Enigma variant".into()),
    };
    let reflector = ReflectorId::parse(&flags.reflector)?;
    let rotors = flags
        .rotors
        .split(',')
        .map(RotorId::parse)
        .collect::<sigy_service::Result<Vec<_>>>()?;
    let ring_settings = parse_rings(&flags.rings)?;
    let window_positions: Vec<char> = flags.window.trim().chars().collect();
    let plugboard_pairs = match flags.plugs.as_deref() {
        Some(raw) => raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect(),
        None => Vec::new(),
    };
    Ok(EnigmaConfig {
        variant,
        reflector,
        rotors,
        ring_settings,
        window_positions,
        plugboard_pairs,
    })
}

/// Render human-readable workbench output without trusting stored text.
///
/// # Errors
/// Propagates underlying output write errors.
pub fn render(stdout: &mut impl Write, snapshot: &WorkbenchSnapshot) -> io::Result<()> {
    if let Some(morse) = &snapshot.morse_encoded {
        writeln!(
            stdout,
            "Morse encode ({}, {} WPM, dot={}ms): {}",
            sanitize(&morse.alphabet, 32),
            morse.wpm,
            morse.dot_ms,
            sanitize(&morse.code_string, 256)
        )?;
    }
    if let Some(decoded) = &snapshot.morse_decoded {
        writeln!(
            stdout,
            "Morse decode ({} WPM, uncertain={}): {}",
            decoded.wpm,
            decoded.uncertain_count,
            sanitize(&decoded.text, 256)
        )?;
    }
    if let Some(enigma) = &snapshot.enigma_trace {
        writeln!(
            stdout,
            "Enigma {} ({} -> {}): {} => {}",
            enigma.variant.as_str(),
            sanitize(&enigma.initial_window, 16),
            sanitize(&enigma.final_window, 16),
            sanitize(&enigma.normalized_input, 128),
            sanitize(&enigma.ciphertext, 128)
        )?;
    }
    if let Some(attempt) = &snapshot.attempt {
        writeln!(
            stdout,
            "Attempt {} on {}: state={} tested={} budget_exhausted={} best={:?}",
            sanitize(&attempt.attempt_id, 64),
            sanitize(&attempt.challenge_id, 64),
            sanitize(&attempt.state, 32),
            attempt.candidates_tested,
            attempt.budget_exhausted,
            attempt.top_candidates.first().map(|c| &c.window_guess)
        )?;
    }
    if let Some(rev) = &snapshot.reveal {
        writeln!(
            stdout,
            "Reveal {} ({}): plaintext_matched={} settings_matched={} window={}",
            sanitize(&rev.challenge_id, 64),
            sanitize(&rev.attempt_id, 64),
            rev.plaintext_matched,
            rev.settings_matched,
            sanitize(&rev.revealed_window, 16)
        )?;
    }
    if !snapshot.lessons.is_empty() {
        writeln!(stdout, "Learning lessons: {}", snapshot.lessons.len())?;
        for lesson in &snapshot.lessons {
            writeln!(
                stdout,
                "  {} [{}] {}: {}",
                sanitize(&lesson.id, 48),
                sanitize(&lesson.track, 32),
                sanitize(&lesson.title, 96),
                sanitize(&lesson.recommended_action, 128)
            )?;
        }
    }
    if let Some(guidance) = &snapshot.guidance {
        writeln!(
            stdout,
            "Guidance [{}{}]: {}",
            sanitize(&guidance.country_code, 8),
            guidance
                .region
                .as_deref()
                .map_or_default(|r| format!("/{}", sanitize(r, 32))),
            sanitize(&guidance.guidance_summary, 256)
        )?;
    }
    if !snapshot.challenges.is_empty() && snapshot.attempt.is_none() {
        writeln!(stdout, "Challenges: {}", snapshot.challenges.len())?;
        for ch in &snapshot.challenges {
            writeln!(
                stdout,
                "  {} [{}] ct={} cribs={}",
                sanitize(&ch.id, 48),
                ch.domain.variant.as_str(),
                sanitize(&ch.ciphertext, 48),
                ch.released_cribs.len()
            )?;
        }
    }
    Ok(())
}
