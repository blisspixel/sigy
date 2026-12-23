//! Historical Enigma simulator with explicit variant pools, Ringstellung offset wiring,
//! pre-contact mechanical double-stepping, stationary M4 Greek wheels, and per-key tracing.

use crate::{Error, Result};

use super::{
    EnigmaConfig, EnigmaOutput, EnigmaStepTrace, EnigmaVariant, MAX_ENIGMA_TEXT, ReflectorId,
    RotorId,
};

struct RotorSpec {
    wiring: &'static str,
    notches: &'static [u8],
    greek: bool,
}

fn rotor_spec(id: RotorId) -> RotorSpec {
    match id {
        RotorId::I => RotorSpec {
            wiring: "EKMFLGDQVZNTOWYHXUSPAIBRCJ",
            notches: b"Q",
            greek: false,
        },
        RotorId::Ii => RotorSpec {
            wiring: "AJDKSIRUXBLHWTMCQGZNPYFVOE",
            notches: b"E",
            greek: false,
        },
        RotorId::Iii => RotorSpec {
            wiring: "BDFHJLCPRTXVZNYEIWGAKMUSQO",
            notches: b"V",
            greek: false,
        },
        RotorId::Iv => RotorSpec {
            wiring: "ESOVPZJAYQUIRHXLNFTGKDCMWB",
            notches: b"J",
            greek: false,
        },
        RotorId::V => RotorSpec {
            wiring: "VZBRGITYUPSDNHLXAWMJQOFECK",
            notches: b"Z",
            greek: false,
        },
        RotorId::Vi => RotorSpec {
            wiring: "JPGVOUMFYQBENHZRDKASXLICTW",
            notches: b"ZM",
            greek: false,
        },
        RotorId::Vii => RotorSpec {
            wiring: "NZJHGRCXMYSWBOUFAIVLPEKQDT",
            notches: b"ZM",
            greek: false,
        },
        RotorId::Viii => RotorSpec {
            wiring: "FKQHTLXOCBJSPDZRAMEWNIUYGV",
            notches: b"ZM",
            greek: false,
        },
        RotorId::Beta => RotorSpec {
            wiring: "LEYJVCNIXWPBQMDRTAKZGFUHOS",
            notches: b"",
            greek: true,
        },
        RotorId::Gamma => RotorSpec {
            wiring: "FSOKANUERHMBTIYCWLQPZXVGJD",
            notches: b"",
            greek: true,
        },
    }
}

fn reflector_wiring(id: ReflectorId) -> &'static str {
    match id {
        ReflectorId::UkwA => "EJMZALYXVBWFCRQUONTSPIKHGD",
        ReflectorId::UkwB => "YRUHQSLDPXNGOKMIEBFZCWVJAT",
        ReflectorId::UkwC => "FVPJIAOYEDRZXWGCTKUQSBNMHL",
        ReflectorId::UkwBThin => "ENKQAUYWJICOPBLMDXZVFTHRGS",
        ReflectorId::UkwCThin => "RDOBJNTKVEHMLFCWZAXGYIPSUQ",
    }
}

#[derive(Clone)]
struct RotorWheel {
    fwd: [u8; 26],
    rev: [u8; 26],
    notches: Vec<u8>,
    ring: u8,
    window: u8,
}

impl RotorWheel {
    fn from_spec(id: RotorId, ring_ch: char, window_ch: char) -> Result<Self> {
        let spec = rotor_spec(id);
        let fwd = parse_permutation(spec.wiring)?;
        let mut rev = [0_u8; 26];
        for (i, &out) in fwd.iter().enumerate() {
            rev[usize::from(out)] = u8::try_from(i).map_err(|_| Error::CatalogIntegrity)?;
        }
        let ring = char_index(ring_ch)?;
        let window = char_index(window_ch)?;
        let notches = spec.notches.iter().map(|b| b - b'A').collect();
        Ok(Self {
            fwd,
            rev,
            notches,
            ring,
            window,
        })
    }

    fn at_notch(&self) -> bool {
        self.notches.contains(&self.window)
    }

    fn step(&mut self) {
        self.window = (self.window + 1) % 26;
    }

    fn pass_forward(&self, signal: u8) -> u8 {
        let offset = (26 + self.window - self.ring) % 26;
        let idx = usize::from((signal + offset) % 26);
        (26 + self.fwd[idx] - offset) % 26
    }

    fn pass_reverse(&self, signal: u8) -> u8 {
        let offset = (26 + self.window - self.ring) % 26;
        let idx = usize::from((signal + offset) % 26);
        (26 + self.rev[idx] - offset) % 26
    }
}

fn char_index(ch: char) -> Result<u8> {
    if !ch.is_ascii_alphabetic() {
        return Err(Error::InvalidInput("enigma letter must be ASCII A-Z"));
    }
    Ok(ch.to_ascii_uppercase() as u8 - b'A')
}

fn index_char(idx: u8) -> char {
    char::from(b'A' + (idx % 26))
}

fn parse_permutation(wiring: &str) -> Result<[u8; 26]> {
    let bytes = wiring.as_bytes();
    if bytes.len() != 26 {
        return Err(Error::CatalogIntegrity);
    }
    let mut table = [0_u8; 26];
    let mut seen = [false; 26];
    for (i, &b) in bytes.iter().enumerate() {
        if !b.is_ascii_uppercase() {
            return Err(Error::CatalogIntegrity);
        }
        let target = usize::from(b - b'A');
        if seen[target] {
            return Err(Error::CatalogIntegrity);
        }
        seen[target] = true;
        table[i] = u8::try_from(target).map_err(|_| Error::CatalogIntegrity)?;
    }
    Ok(table)
}

fn parse_plugboard(pairs: &[String]) -> Result<[u8; 26]> {
    if pairs.len() > 13 {
        return Err(Error::InvalidInput("enigma plugboard exceeds 13 pairs"));
    }
    let mut map: [u8; 26] = core::array::from_fn(|i| u8::try_from(i).unwrap_or(0));
    let mut used = [false; 26];
    for pair in pairs {
        let chars: Vec<char> = pair.trim().chars().collect();
        if chars.len() != 2 {
            return Err(Error::InvalidInput(
                "enigma plugboard pair must be 2 letters",
            ));
        }
        let a = usize::from(char_index(chars[0])?);
        let b = usize::from(char_index(chars[1])?);
        if a == b || used[a] || used[b] {
            return Err(Error::InvalidInput("conflicting enigma plugboard pair"));
        }
        used[a] = true;
        used[b] = true;
        map[a] = u8::try_from(b).map_err(|_| Error::InvalidInput("plugboard"))?;
        map[b] = u8::try_from(a).map_err(|_| Error::InvalidInput("plugboard"))?;
    }
    Ok(map)
}

fn validate_config(cfg: &EnigmaConfig) -> Result<()> {
    let expected_slots = match cfg.variant {
        EnigmaVariant::EnigmaI | EnigmaVariant::EnigmaM3 => 3,
        EnigmaVariant::EnigmaM4 => 4,
    };
    if cfg.rotors.len() != expected_slots
        || cfg.ring_settings.len() != expected_slots
        || cfg.window_positions.len() != expected_slots
    {
        return Err(Error::InvalidInput("enigma rotor slot count mismatch"));
    }
    validate_reflector_for_variant(cfg.variant, cfg.reflector)?;
    let mut seen = std::collections::BTreeSet::new();
    for (idx, &rotor) in cfg.rotors.iter().enumerate() {
        if !seen.insert(rotor) {
            return Err(Error::InvalidInput("duplicate enigma rotor"));
        }
        let spec = rotor_spec(rotor);
        match cfg.variant {
            EnigmaVariant::EnigmaI => {
                if !matches!(
                    rotor,
                    RotorId::I | RotorId::Ii | RotorId::Iii | RotorId::Iv | RotorId::V
                ) {
                    return Err(Error::InvalidInput("Enigma I allows only rotors I..=V"));
                }
            }
            EnigmaVariant::EnigmaM3 => {
                if spec.greek {
                    return Err(Error::InvalidInput(
                        "Enigma M3 forbids stationary Greek wheels",
                    ));
                }
            }
            EnigmaVariant::EnigmaM4 => {
                if (idx == 0 && !spec.greek) || (idx > 0 && spec.greek) {
                    return Err(Error::InvalidInput(
                        "Enigma M4 requires stationary Beta/Gamma in slot 0",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_reflector_for_variant(variant: EnigmaVariant, reflector: ReflectorId) -> Result<()> {
    let valid = match variant {
        EnigmaVariant::EnigmaI => matches!(
            reflector,
            ReflectorId::UkwA | ReflectorId::UkwB | ReflectorId::UkwC
        ),
        EnigmaVariant::EnigmaM3 => matches!(reflector, ReflectorId::UkwB | ReflectorId::UkwC),
        EnigmaVariant::EnigmaM4 => {
            matches!(reflector, ReflectorId::UkwBThin | ReflectorId::UkwCThin)
        }
    };
    if !valid {
        return Err(Error::InvalidInput(
            "incompatible enigma reflector for variant",
        ));
    }
    Ok(())
}

/// Normalize arbitrary user input into strict A-Z uppercase Enigma alphabet characters.
#[must_use]
pub fn normalize_enigma_text(raw: &str) -> String {
    raw.chars()
        .filter(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn format_windows(wheels: &[RotorWheel]) -> String {
    wheels.iter().map(|w| index_char(w.window)).collect()
}

/// Step the 3 rightmost moving rotors using authentic double-stepping rules before contact.
fn advance_wheels(wheels: &mut [RotorWheel]) -> bool {
    let n = wheels.len();
    let fast_idx = n - 1;
    let mid_idx = n - 2;
    let slow_idx = n - 3;
    let fast_notch = wheels[fast_idx].at_notch();
    let mid_notch = wheels[mid_idx].at_notch();
    let double_stepped = mid_notch;

    if mid_notch {
        wheels[slow_idx].step();
        wheels[mid_idx].step();
    } else if fast_notch {
        wheels[mid_idx].step();
    }
    wheels[fast_idx].step();
    double_stepped
}

fn step_character(
    step_idx: usize,
    ch: char,
    wheels: &mut [RotorWheel],
    reflector: &[u8; 26],
    plugboard: &[u8; 26],
) -> Result<EnigmaStepTrace> {
    let window_before = format_windows(wheels);
    let double_stepped = advance_wheels(wheels);
    let window_after = format_windows(wheels);

    let in_idx = char_index(ch)?;
    let mut sig = plugboard[usize::from(in_idx)];
    let plugboard_in = index_char(sig);

    let mut forward_path = Vec::with_capacity(wheels.len());
    for wheel in wheels.iter().rev() {
        sig = wheel.pass_forward(sig);
        forward_path.push(index_char(sig));
    }

    sig = reflector[usize::from(sig)];
    let reflector_out = index_char(sig);

    let mut reverse_path = Vec::with_capacity(wheels.len());
    for wheel in wheels.iter() {
        sig = wheel.pass_reverse(sig);
        reverse_path.push(index_char(sig));
    }

    sig = plugboard[usize::from(sig)];
    let output_char = index_char(sig);

    Ok(EnigmaStepTrace {
        index: step_idx,
        window_before,
        window_after,
        double_stepped,
        input_char: ch,
        plugboard_in,
        forward_path,
        reflector_out,
        reverse_path,
        plugboard_out: output_char,
        output_char,
    })
}

/// Transform normalized text with full per-keypress mechanical stepping and signal traces.
///
/// # Errors
/// Fails closed on invalid rotor pools, reflectors, plugboards, or empty/oversize input.
pub fn enigma_transform(cfg: &EnigmaConfig, plaintext: &str) -> Result<EnigmaOutput> {
    validate_config(cfg)?;
    let normalized = normalize_enigma_text(plaintext);
    if normalized.is_empty() || normalized.len() > MAX_ENIGMA_TEXT {
        return Err(Error::InvalidInput("normalized enigma text length"));
    }
    let reflector = parse_permutation(reflector_wiring(cfg.reflector))?;
    let plugboard = parse_plugboard(&cfg.plugboard_pairs)?;
    let mut wheels: Vec<RotorWheel> = cfg
        .rotors
        .iter()
        .zip(cfg.ring_settings.iter())
        .zip(cfg.window_positions.iter())
        .map(|((&r, &ring), &win)| RotorWheel::from_spec(r, ring, win))
        .collect::<Result<Vec<_>>>()?;

    let initial_window = format_windows(&wheels);
    let mut ciphertext = String::with_capacity(normalized.len());
    let mut steps = Vec::with_capacity(normalized.len());
    for (idx, ch) in normalized.chars().enumerate() {
        let trace = step_character(idx, ch, &mut wheels, &reflector, &plugboard)?;
        ciphertext.push(trace.output_char);
        steps.push(trace);
    }

    Ok(EnigmaOutput {
        variant: cfg.variant,
        initial_window,
        final_window: format_windows(&wheels),
        normalized_input: normalized,
        ciphertext,
        steps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(raw: &[&str]) -> Vec<String> {
        raw.iter().map(|s| (*s).to_owned()).collect()
    }

    fn one_based_ring(n: u8) -> char {
        char::from(b'A' + (n - 1))
    }

    #[test]
    fn hamer_double_stepping_and_naval_double_notch_traces() -> Result<()> {
        let cfg = EnigmaConfig {
            variant: EnigmaVariant::EnigmaI,
            reflector: ReflectorId::UkwB,
            rotors: vec![RotorId::Iii, RotorId::Ii, RotorId::I],
            ring_settings: vec!['A', 'A', 'A'],
            window_positions: vec!['A', 'D', 'O'],
            plugboard_pairs: Vec::new(),
        };
        let out = enigma_transform(&cfg, "AAAAAA")?;
        let windows: Vec<&str> = out.steps.iter().map(|s| s.window_after.as_str()).collect();
        assert_eq!(windows, ["ADP", "ADQ", "AER", "BFS", "BFT", "BFU"]);
        assert!(out.steps[3].double_stepped);

        // Naval rotor VI has dual notches at Z and M.
        let m3 = EnigmaConfig {
            variant: EnigmaVariant::EnigmaM3,
            reflector: ReflectorId::UkwB,
            rotors: vec![RotorId::I, RotorId::Ii, RotorId::Vi],
            ring_settings: vec!['A', 'A', 'A'],
            window_positions: vec!['A', 'A', 'M'],
            plugboard_pairs: Vec::new(),
        };
        let m3_out = enigma_transform(&m3, "AA")?;
        assert_eq!(m3_out.steps[0].window_after, "ABN");
        Ok(())
    }

    #[test]
    fn hw25_9_instructional_1930_witness_full_90_letters() -> Result<()> {
        // Primary witness (research/43): UKW-A, II-I-III, rings 24/13/22, daily FOL, plugs AM FI NV PS TU WZ.
        let daily_cfg = EnigmaConfig {
            variant: EnigmaVariant::EnigmaI,
            reflector: ReflectorId::UkwA,
            rotors: vec![RotorId::Ii, RotorId::I, RotorId::Iii],
            ring_settings: vec![one_based_ring(24), one_based_ring(13), one_based_ring(22)],
            window_positions: vec![one_based_ring(6), one_based_ring(15), one_based_ring(12)],
            plugboard_pairs: pairs(&["AM", "FI", "NV", "PS", "TU", "WZ"]),
        };
        let msg_key = enigma_transform(&daily_cfg, "PKPJXI")?;
        assert_eq!(msg_key.ciphertext, "ABLABL");

        let body_cfg = EnigmaConfig {
            window_positions: vec!['A', 'B', 'L'],
            ..daily_cfg
        };
        let ct = "GCDSEAHUGWTQGRKVLFGXUCALXVYMIGMMNMFDXTGNVHVRMMEVOUYFZSLRHDRRXFJWCFHUHMUNZEFRDISIKBGPMYVXUZ";
        let pt = "FEINDLIQEINFANTERIEKOLONNEBEOBAQTETXANFANGSUEDAUSGANGBAERWALDEXENDEDREIKMOSTWAERTSNEUSTADT";
        assert_eq!(enigma_transform(&body_cfg, ct)?.ciphertext, pt);
        Ok(())
    }

    #[test]
    fn barbarossa_1941_witness_and_m4_greek_identity() -> Result<()> {
        let cfg = EnigmaConfig {
            variant: EnigmaVariant::EnigmaI,
            reflector: ReflectorId::UkwB,
            rotors: vec![RotorId::Ii, RotorId::Iv, RotorId::V],
            ring_settings: vec![one_based_ring(2), one_based_ring(21), one_based_ring(12)],
            window_positions: vec!['B', 'L', 'A'],
            plugboard_pairs: pairs(&["AV", "BS", "CG", "DL", "FU", "HZ", "IN", "KM", "OW", "RX"]),
        };
        let decoded = enigma_transform(&cfg, "EDPUDNRGYSZRCXN")?;
        assert_eq!(decoded.ciphertext, "AUFKLXABTEILUNG");

        // M4 Beta@A/A + UKW-B Thin == M3 UKW-B across arbitrary message and stepping.
        let m3_cfg = EnigmaConfig {
            variant: EnigmaVariant::EnigmaM3,
            reflector: ReflectorId::UkwB,
            rotors: vec![RotorId::Iii, RotorId::Vi, RotorId::Viii],
            ring_settings: vec!['C', 'K', 'P'],
            window_positions: vec!['R', 'M', 'Z'],
            plugboard_pairs: pairs(&["AE", "BF"]),
        };
        let m4_cfg = EnigmaConfig {
            variant: EnigmaVariant::EnigmaM4,
            reflector: ReflectorId::UkwBThin,
            rotors: vec![RotorId::Beta, RotorId::Iii, RotorId::Vi, RotorId::Viii],
            ring_settings: vec!['A', 'C', 'K', 'P'],
            window_positions: vec!['A', 'R', 'M', 'Z'],
            plugboard_pairs: pairs(&["AE", "BF"]),
        };
        let m3_res = enigma_transform(&m3_cfg, "NAVALTESTWITNESSDOUBLE")?;
        let m4_res = enigma_transform(&m4_cfg, "NAVALTESTWITNESSDOUBLE")?;
        assert_eq!(m3_res.ciphertext, m4_res.ciphertext);
        assert!(m4_res.final_window.starts_with('A'));
        Ok(())
    }

    #[test]
    fn involution_no_fixed_points_and_pool_validation() -> Result<()> {
        let mut cfg = EnigmaConfig {
            variant: EnigmaVariant::EnigmaI,
            reflector: ReflectorId::UkwB,
            rotors: vec![RotorId::I, RotorId::Ii, RotorId::Iii],
            ring_settings: vec!['D', 'E', 'F'],
            window_positions: vec!['G', 'H', 'I'],
            plugboard_pairs: pairs(&["AT", "BL"]),
        };
        for c in 'A'..='Z' {
            let mut single = [0_u8; 4];
            let s: &str = c.encode_utf8(&mut single);
            let enc = enigma_transform(&cfg, s)?;
            let out_ch = enc
                .ciphertext
                .chars()
                .next()
                .ok_or(Error::CatalogIntegrity)?;
            assert_ne!(out_ch, c);
            let rev = enigma_transform(&cfg, &enc.ciphertext)?;
            assert_eq!(rev.ciphertext, s);
        }

        // Enigma I refuses naval wheel VI.
        cfg.rotors = vec![RotorId::I, RotorId::Ii, RotorId::Vi];
        assert!(enigma_transform(&cfg, "TEST").is_err());
        // Duplicate rotor fails closed.
        cfg.rotors = vec![RotorId::I, RotorId::I, RotorId::Iii];
        assert!(enigma_transform(&cfg, "TEST").is_err());
        // Overlapping plugboard fails closed.
        cfg.rotors = vec![RotorId::I, RotorId::Ii, RotorId::Iii];
        cfg.plugboard_pairs = pairs(&["AB", "AC"]);
        assert!(enigma_transform(&cfg, "TEST").is_err());
        Ok(())
    }
}
