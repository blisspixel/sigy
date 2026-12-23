//! Control handlers for Stage 11 offline workbench and Stage 12 modern/PQC crypto demos.

use crate::{
    Result,
    control::{CryptoOperation, Snapshot, WorkbenchOperation, snapshot},
    crypto::{CryptoSnapshot, builtin_profiles, decode_hex},
    storage::{Store, crypto::SealAeadSpec},
    workbench::{
        WorkbenchSnapshot,
        challenge::default_guidance,
        enigma::enigma_transform,
        lessons::builtin_lessons,
        morse::{decode_morse_timings, encode_morse},
    },
};

/// Execute a Stage 11 workbench IPC operation cleanly on the owned [`Store`].
pub(super) fn apply_workbench(store: &mut Store, command: WorkbenchOperation) -> Result<Snapshot> {
    let mut wb = WorkbenchSnapshot::default();
    match command {
        WorkbenchOperation::MorseEncode { text, wpm } => {
            wb.morse_encoded = Some(encode_morse(&text, wpm)?);
        }
        WorkbenchOperation::MorseDecode { events, wpm } => {
            wb.morse_decoded = Some(decode_morse_timings(&events, wpm)?);
        }
        WorkbenchOperation::EnigmaTrace { config, plaintext } => {
            wb.enigma_trace = Some(enigma_transform(&config, &plaintext)?);
        }
        WorkbenchOperation::CreateChallenge { spec } => {
            let view = store.create_workbench_challenge(&spec, Store::clock_ms()?)?;
            wb.selected_challenge = Some(view.clone());
            wb.challenges = vec![view];
        }
        WorkbenchOperation::ListChallenges { limit } => {
            wb.challenges = store.list_workbench_challenges(limit)?;
        }
        WorkbenchOperation::AttemptChallenge {
            challenge_id,
            attempt_id,
            budget,
        } => {
            wb.attempt = Some(store.attempt_workbench_challenge(
                &challenge_id,
                &attempt_id,
                budget,
                Store::clock_ms()?,
            )?);
        }
        WorkbenchOperation::RevealChallenge {
            challenge_id,
            attempt_id,
        } => {
            wb.reveal = Some(store.reveal_workbench_attempt(
                &challenge_id,
                &attempt_id,
                Store::clock_ms()?,
            )?);
        }
        WorkbenchOperation::ListLessons {} => {
            wb.lessons = builtin_lessons();
        }
        WorkbenchOperation::GetGuidance {} => {
            let g = store
                .get_workbench_guidance()
                .unwrap_or_else(|_| default_guidance(0));
            wb.guidance = Some(g);
        }
        WorkbenchOperation::SetGuidance {
            country_code,
            region,
        } => {
            wb.guidance = Some(store.set_workbench_guidance(
                &country_code,
                region.as_deref(),
                Store::clock_ms()?,
            )?);
        }
    }
    let mut view = snapshot(store)?;
    view.workbench = Some(Box::new(wb));
    Ok(view)
}

/// Execute a Stage 12 modern/PQC demonstration crypto operation without returning secret keys.
pub(super) fn apply_crypto(store: &mut Store, command: CryptoOperation) -> Result<Snapshot> {
    let mut cr = CryptoSnapshot::default();
    match command {
        CryptoOperation::ListProfiles {} => {
            cr.profiles = builtin_profiles();
        }
        CryptoOperation::DemoKeygen { key_id, algorithm } => {
            let key = store.generate_demo_key(&key_id, &algorithm, Store::clock_ms()?)?;
            cr.selected_key = Some(key.clone());
            cr.keys = vec![key];
        }
        CryptoOperation::ListKeys { limit } => {
            cr.keys = store.list_demo_keys(limit)?;
        }
        CryptoOperation::AeadSeal {
            envelope_id,
            key_id,
            nonce_hex,
            aad_hex,
            plaintext_hex,
        } => {
            let aad = decode_optional_hex(&aad_hex)?;
            let plaintext = decode_hex(&plaintext_hex)?;
            let view = store.seal_aead_envelope(&SealAeadSpec {
                envelope_id: &envelope_id,
                key_id: &key_id,
                nonce_hex: nonce_hex.as_deref(),
                aad: &aad,
                plaintext: &plaintext,
                now_ms: Store::clock_ms()?,
            })?;
            cr.sealed = Some(view);
        }
        CryptoOperation::KemSeal {
            envelope_id,
            key_id,
            aad_hex,
            plaintext_hex,
        } => {
            let aad = decode_optional_hex(&aad_hex)?;
            let plaintext = decode_hex(&plaintext_hex)?;
            let view = store.seal_hybrid_envelope(
                &envelope_id,
                &key_id,
                &aad,
                &plaintext,
                Store::clock_ms()?,
            )?;
            cr.sealed = Some(view);
        }
        CryptoOperation::OpenEnvelope {
            envelope_id,
            aad_hex,
        } => {
            let aad_override = aad_hex.as_deref().map(decode_optional_hex).transpose()?;
            cr.opened = Some(store.open_crypto_envelope(&envelope_id, aad_override.as_deref())?);
        }
        CryptoOperation::SignDemo {
            key_id,
            message_hex,
        } => {
            let msg = decode_hex(&message_hex)?;
            cr.signed = Some(store.sign_demo_with_key(&key_id, &msg)?);
        }
        CryptoOperation::VerifyDemo {
            key_id,
            message_hex,
            signature_hex,
        } => {
            let msg = decode_hex(&message_hex)?;
            cr.verified = Some(store.verify_demo_with_key(&key_id, &msg, &signature_hex)?);
        }
    }
    let mut view = snapshot(store)?;
    view.crypto = Some(Box::new(cr));
    Ok(view)
}

fn decode_optional_hex(raw: &str) -> Result<Vec<u8>> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    decode_hex(raw)
}
