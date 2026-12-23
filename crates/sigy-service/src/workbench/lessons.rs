//! Non-graphic offline learning campaign lessons backed by real workbench components.
//!
//! Opening a lesson grants zero network, capture, RF, or paid-provider authority.

use super::LearningLesson;

/// Built-in offline learning catalog covering Stage 11 and Stage 12 routes.
#[must_use]
pub fn builtin_lessons() -> Vec<LearningLesson> {
    vec![
        LearningLesson {
            id: "morse-itu-basics".to_owned(),
            track: "morse".to_owned(),
            title: "ITU-R M.1677-1 Timing and Ambiguity".to_owned(),
            reconstructed: true,
            summary:
                "Encode practice callsigns into dot/dash mark timings and observe how intermediate pulse widths emit explicit uncertain `?` symbols rather than guesses.".to_owned(),
            provenance_note:
                "Synthetic local tone timing envelope per ITU-R M.1677-1; grants zero transmission.".to_owned(),
            recommended_action: "sigy workbench morse-encode \"CQ DE SIGY\" --wpm 20".to_owned(),
        },
        LearningLesson {
            id: "enigma-1930-and-double-step".to_owned(),
            track: "historical_enigma".to_owned(),
            title: "1930 Enigma I and Pawl Double-Stepping".to_owned(),
            reconstructed: false,
            summary:
                "Trace Hamer's ADO->AER->BFU middle-pawl double-step and replay the 1930 HW25/9 instruction witness alongside forward, reflector, and reverse rotor wiring.".to_owned(),
            provenance_note:
                "Public Crypto Museum wiring tables, Hamer mechanical analysis, and HW25/9 educational reference.".to_owned(),
            recommended_action:
                "sigy workbench enigma-trace \"AAAAAA\" --variant enigma_i --reflector ukw_b --rotors III,II,I --rings AAA --window ADO".to_owned(),
        },
        LearningLesson {
            id: "enigma-m4-and-allied-collaboration".to_owned(),
            track: "historical_enigma".to_owned(),
            title: "Naval Enigma M4, Stationary Greek Wheels, and Polish-French-British Work".to_owned(),
            reconstructed: false,
            summary:
                "Inspect stationary Beta/Gamma compatibility with thin reflectors alongside the Polish Cipher Bureau, French intelligence, and Bletchley Park collaboration context.".to_owned(),
            provenance_note:
                "Grounded in research/43 primary sources (Rejewski/Rozycki/Zygalski, Schmidt/HW25/9, and M4 engineering specs).".to_owned(),
            recommended_action:
                "sigy workbench enigma-trace \"TEST\" --variant enigma_m4 --reflector ukw_b_thin --rotors Beta,I,II,III --rings AAAA --window AAAA".to_owned(),
        },
        LearningLesson {
            id: "code-talkers-documented-exhibit".to_owned(),
            track: "living_languages".to_owned(),
            title: "Documented Code-Talking Context (Navajo, Choctaw, Comanche, Cree)".to_owned(),
            reconstructed: true,
            summary:
                "Contrast living Indigenous languages with agreed military code vocabularies across Navajo, Choctaw, Comanche, and Cree accounts without merging varieties or claiming language qualification.".to_owned(),
            provenance_note:
                "Labeled educational exhibit per NMAI, US Navy 1945 dictionary notes, Choctaw Nation, and Veterans Affairs Canada accounts; zero invented pronunciations or bundled third-party audio.".to_owned(),
            recommended_action: "sigy workbench lessons".to_owned(),
        },
        LearningLesson {
            id: "modern-pqc-sealed-message".to_owned(),
            track: "modern_pqc".to_owned(),
            title: "ML-KEM + SP 800-227 Hybrid KEM and AES-256-GCM-SIV Sealing".to_owned(),
            reconstructed: true,
            summary:
                "Generate demonstration X25519+ML-KEM-768 keys, seal a message with HKDF-SHA256 + AES-256-GCM-SIV, and observe implicit rejection and atomic open failure on ciphertext tampering.".to_owned(),
            provenance_note:
                "Uses vetted aws-lc-rs FIPS 203 ML-KEM + RFC 8452 AES-256-GCM-SIV with demonstration-only keys; round trips do not prove module validation or quantum immunity.".to_owned(),
            recommended_action:
                "sigy crypto keygen demo-hybrid --profile x25519-ml-kem-768-hkdf-sha256-aes-256-gcm-siv".to_owned(),
        },
        LearningLesson {
            id: "hidden-in-noise-detection".to_owned(),
            track: "modern_signals".to_owned(),
            title: "SNR, BLC1 ON/OFF Cadence Checks, and Receive-Only Frames".to_owned(),
            reconstructed: true,
            summary:
                "Separate RF occupancy detection from decoded packet identity and inspect why ON/OFF cadence tests flag terrestrial RFI before statistical anomalies.".to_owned(),
            provenance_note:
                "Reuses Stage 10 strictly receive-only Signal workbench; never unlocks transmission or live RF hardware tuning.".to_owned(),
            recommended_action:
                "sigy signal lora-inspect --hex 4004030201000700aabbccdd".to_owned(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_lessons_stay_non_empty_and_distinct() {
        let lessons = builtin_lessons();
        assert_eq!(lessons.len(), 6);
        let ids: std::collections::BTreeSet<&str> = lessons.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids.len(), lessons.len());
    }
}
