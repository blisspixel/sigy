//! Deterministic ITU-R M.1677-1 Morse encode and receive-only timing decoder.

use crate::{Error, Result};

use super::{
    MAX_MORSE_EVENTS, MAX_MORSE_TEXT, MorseDecodedOutput, MorseDecodedToken, MorseEncodedOutput,
    MorseTimingEvent,
};

const ITU_TABLE: &[(&str, &str)] = &[
    ("A", ".-"),
    ("B", "-..."),
    ("C", "-.-."),
    ("D", "-.."),
    ("E", "."),
    ("F", "..-."),
    ("G", "--."),
    ("H", "...."),
    ("I", ".."),
    ("J", ".---"),
    ("K", "-.-"),
    ("L", ".-.."),
    ("M", "--"),
    ("N", "-."),
    ("O", "---"),
    ("P", ".--."),
    ("Q", "--.-"),
    ("R", ".-."),
    ("S", "..."),
    ("T", "-"),
    ("U", "..-"),
    ("V", "...-"),
    ("W", ".--"),
    ("X", "-..-"),
    ("Y", "-.--"),
    ("Z", "--.."),
    ("0", "-----"),
    ("1", ".----"),
    ("2", "..---"),
    ("3", "...--"),
    ("4", "....-"),
    ("5", "....."),
    ("6", "-...."),
    ("7", "--..."),
    ("8", "---.."),
    ("9", "----."),
    (".", ".-.-.-"),
    (",", "--..--"),
    ("?", "..--.."),
    ("/", "-..-."),
    ("-", "-....-"),
    ("=", "-...-"),
    ("+", ".-.-."),
    ("AR", ".-.-."),
    ("AS", ".-..."),
    ("BT", "-...-"),
    ("KN", "-.--."),
    ("SK", "...-.-"),
    ("SOS", "...---..."),
];

const PROSIGN_LABELS: &[(&str, &str)] = &[
    (".-.-.", "<AR>"),
    ("-...-", "<BT>"),
    ("-.--.", "<KN>"),
    ("...-.-", "<SK>"),
    ("...---...", "<SOS>"),
];

fn lookup_encode(ch: char) -> Option<&'static str> {
    let upper = ch.to_ascii_uppercase();
    let mut buf = [0_u8; 4];
    let key = upper.encode_utf8(&mut buf);
    ITU_TABLE
        .iter()
        .find(|(sym, _)| *sym == key)
        .map(|(_, code)| *code)
}

fn lookup_decode(code: &str) -> Option<&'static str> {
    if let Some((_, prosign)) = PROSIGN_LABELS.iter().find(|(pat, _)| *pat == code) {
        return Some(*prosign);
    }
    ITU_TABLE
        .iter()
        .filter(|(sym, _)| sym.len() == 1)
        .find(|(_, pat)| *pat == code)
        .map(|(sym, _)| *sym)
}

fn validate_wpm(wpm: u16) -> Result<u32> {
    if !(5..=60).contains(&wpm) {
        return Err(Error::InvalidInput("morse speed WPM must be 5..=60"));
    }
    Ok(1_200_u32 / u32::from(wpm))
}

fn push_symbol_events(code: &str, dot_ms: u32, events: &mut Vec<MorseTimingEvent>) {
    let mut chars = code.chars().peekable();
    while let Some(elem) = chars.next() {
        let mark_ms = if elem == '-' { dot_ms * 3 } else { dot_ms };
        events.push(MorseTimingEvent {
            mark: true,
            duration_ms: mark_ms,
        });
        if chars.peek().is_some() {
            events.push(MorseTimingEvent {
                mark: false,
                duration_ms: dot_ms,
            });
        }
    }
}

/// Encode text using the explicit ITU-R M.1677-1 table without starting any transmission.
///
/// # Errors
/// Fails closed if `text` is empty, exceeds [`MAX_MORSE_TEXT`], or `wpm` is outside `5..=60`.
pub fn encode_morse(text: &str, wpm: u16) -> Result<MorseEncodedOutput> {
    if text.trim().is_empty() || text.len() > MAX_MORSE_TEXT {
        return Err(Error::InvalidInput("morse input length"));
    }
    let dot_ms = validate_wpm(wpm)?;
    let mut events = Vec::new();
    let mut code_parts = Vec::new();
    let mut normalized = String::new();
    let mut uncertain = 0_usize;
    let mut prev_was_space = true;
    let mut need_char_gap = false;

    for raw in text.chars() {
        if raw.is_whitespace() {
            if !prev_was_space {
                events.push(MorseTimingEvent {
                    mark: false,
                    duration_ms: dot_ms * 7,
                });
                code_parts.push("/".to_owned());
                normalized.push(' ');
                prev_was_space = true;
                need_char_gap = false;
            }
            continue;
        }
        prev_was_space = false;
        let upper = raw.to_ascii_uppercase();
        if let Some(code) = lookup_encode(upper) {
            if need_char_gap {
                events.push(MorseTimingEvent {
                    mark: false,
                    duration_ms: dot_ms * 3,
                });
            }
            push_symbol_events(code, dot_ms, &mut events);
            code_parts.push(code.to_owned());
            normalized.push(upper);
            need_char_gap = true;
        } else {
            normalized.push('?');
            code_parts.push("?".to_owned());
            uncertain += 1;
        }
    }

    Ok(MorseEncodedOutput {
        wpm,
        dot_ms,
        alphabet: "ITU-R M.1677-1".to_owned(),
        normalized_input: normalized.trim().to_owned(),
        code_string: code_parts.join(" "),
        events,
        uncertain_characters: uncertain,
    })
}

fn flush_symbol(
    cur_code: &mut String,
    cur_uncertain: &mut bool,
    tokens: &mut Vec<MorseDecodedToken>,
    text: &mut String,
    uncertain_count: &mut usize,
) {
    if cur_code.is_empty() {
        return;
    }
    let code = std::mem::take(cur_code);
    let was_ambiguous = std::mem::replace(cur_uncertain, false);
    if was_ambiguous {
        *uncertain_count += 1;
        text.push('?');
        tokens.push(MorseDecodedToken {
            code,
            symbol: "?".to_owned(),
            uncertain: true,
            reason: Some("ambiguous-mark-duration".to_owned()),
        });
        return;
    }
    if let Some(sym) = lookup_decode(&code) {
        text.push_str(sym);
        tokens.push(MorseDecodedToken {
            code,
            symbol: sym.to_owned(),
            uncertain: false,
            reason: None,
        });
    } else {
        *uncertain_count += 1;
        text.push('?');
        tokens.push(MorseDecodedToken {
            code,
            symbol: "?".to_owned(),
            uncertain: true,
            reason: Some("unknown-morse-sequence".to_owned()),
        });
    }
}

/// Decode a sequence of mark/gap timing events using explicit ambiguity thresholds.
///
/// Marks falling strictly inside `(1.5 * dot_ms, 2.2 * dot_ms)` are preserved as uncertain `?`
/// tokens rather than fabricating a confident character.
///
/// # Errors
/// Fails closed if `events` is empty, exceeds [`MAX_MORSE_EVENTS`], or `wpm` is outside `5..=60`.
pub fn decode_morse_timings(events: &[MorseTimingEvent], wpm: u16) -> Result<MorseDecodedOutput> {
    if events.is_empty() || events.len() > MAX_MORSE_EVENTS {
        return Err(Error::InvalidInput("morse event list bounds"));
    }
    let dot_ms = validate_wpm(wpm)?;
    let dot_ceil = (dot_ms * 3) / 2;
    let dash_floor = (dot_ms * 11) / 5;
    let word_gap_floor = dot_ms * 5;
    let char_gap_floor = (dot_ms * 9) / 5;

    let mut cur_code = String::new();
    let mut cur_uncertain = false;
    let mut tokens = Vec::new();
    let mut text = String::new();
    let mut uncertain_count = 0_usize;

    for ev in events {
        if ev.duration_ms == 0 {
            return Err(Error::InvalidInput("morse event zero duration"));
        }
        if ev.mark {
            if ev.duration_ms <= dot_ceil {
                cur_code.push('.');
            } else if ev.duration_ms >= dash_floor {
                cur_code.push('-');
            } else {
                cur_code.push('?');
                cur_uncertain = true;
            }
        } else if ev.duration_ms >= word_gap_floor {
            flush_symbol(
                &mut cur_code,
                &mut cur_uncertain,
                &mut tokens,
                &mut text,
                &mut uncertain_count,
            );
            if !text.ends_with(' ') && !text.is_empty() {
                text.push(' ');
            }
        } else if ev.duration_ms >= char_gap_floor {
            flush_symbol(
                &mut cur_code,
                &mut cur_uncertain,
                &mut tokens,
                &mut text,
                &mut uncertain_count,
            );
        }
    }
    flush_symbol(
        &mut cur_code,
        &mut cur_uncertain,
        &mut tokens,
        &mut text,
        &mut uncertain_count,
    );

    Ok(MorseDecodedOutput {
        wpm,
        dot_ms,
        alphabet: "ITU-R M.1677-1".to_owned(),
        text: text.trim().to_owned(),
        tokens,
        uncertain_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn itu_morse_roundtrip_and_ambiguous_timing_uncertainty() -> Result<()> {
        let encoded = encode_morse("CQ DE SIGY", 20)?;
        assert_eq!(encoded.dot_ms, 60);
        assert_eq!(encoded.uncertain_characters, 0);
        let decoded = decode_morse_timings(&encoded.events, 20)?;
        assert_eq!(decoded.text, "CQ DE SIGY");
        assert_eq!(decoded.uncertain_count, 0);

        let ambiguous = vec![
            MorseTimingEvent {
                mark: true,
                duration_ms: 110,
            },
            MorseTimingEvent {
                mark: false,
                duration_ms: 200,
            },
            MorseTimingEvent {
                mark: true,
                duration_ms: 60,
            },
            MorseTimingEvent {
                mark: false,
                duration_ms: 60,
            },
            MorseTimingEvent {
                mark: true,
                duration_ms: 180,
            },
        ];
        let mixed = decode_morse_timings(&ambiguous, 20)?;
        assert_eq!(mixed.text, "?A");
        assert_eq!(mixed.uncertain_count, 1);
        assert!(mixed.tokens[0].uncertain);

        // Unknown symbol keeps inter-character gap so adjacent characters do not merge.
        let skipped = encode_morse("A@B", 20)?;
        assert_eq!(skipped.uncertain_characters, 1);
        assert_eq!(decode_morse_timings(&skipped.events, 20)?.text, "AB");
        Ok(())
    }
}
