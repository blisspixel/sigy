//! Stage 12 modern AEAD and NIST post-quantum demonstration CLI.
//!
//! Secret key material stays inside service storage and is never accepted as CLI flags or emitted.

use std::io::{self, Write};

use clap::{Args, Subcommand};
use sigy_service::{
    control::{CryptoOperation, Operation},
    crypto::{CryptoSnapshot, encode_hex},
};

use crate::explorer::text::sanitize;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Args)]
pub struct PayloadFlags {
    /// Stored demonstration key ID handle (never raw key bytes).
    #[arg(long)]
    pub key: String,
    /// Optional associated data as UTF-8 text.
    #[arg(long, conflicts_with = "aad_hex")]
    pub aad: Option<String>,
    /// Optional associated data as lowercase hex.
    #[arg(long, conflicts_with = "aad")]
    pub aad_hex: Option<String>,
    /// Payload plaintext as UTF-8 text.
    #[arg(long, conflicts_with = "hex")]
    pub text: Option<String>,
    /// Payload plaintext as even-length hex bytes.
    #[arg(long, conflicts_with = "text")]
    pub hex: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum CryptoCommand {
    /// List finalized AEAD/PQC profiles separately from fail-closed research trackers.
    Profiles,
    /// Generate a demonstration keypair or AEAD key inside the catalog (hides secrets).
    Keygen {
        /// Unique key ID handle.
        id: String,
        /// Operational profile ID (`aes-256-gcm-siv`, `ml-dsa-65`, `slh-dsa-sha2-128s`, etc.).
        #[arg(long)]
        profile: String,
    },
    /// List public metadata and SHA-256 fingerprints of stored demonstration keys.
    Keys {
        /// Maximum keys to list (`1..=128`).
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u32).range(1..=128))]
        limit: u32,
    },
    /// Seal a payload using a stored demonstration AEAD key (`aes-256-gcm-siv`, `aes-256-gcm`, etc.).
    Seal {
        /// Unique envelope ID.
        envelope_id: String,
        /// Optional explicit 24-hex-char 96-bit nonce (non-SIV profiles refuse nonce reuse).
        #[arg(long)]
        nonce_hex: Option<String>,
        #[command(flatten)]
        payload: PayloadFlags,
    },
    /// Seal a payload using hybrid `X25519 + ML-KEM-768` -> `HKDF-SHA256` -> `AES-256-GCM-SIV`.
    KemSeal {
        /// Unique envelope ID.
        envelope_id: String,
        #[command(flatten)]
        payload: PayloadFlags,
    },
    /// Atomically verify and open a stored AEAD or hybrid PQ KEM envelope (fails closed on tamper).
    Open {
        /// Envelope ID to open.
        envelope_id: String,
        /// Optional verification AAD override as UTF-8 text.
        #[arg(long, conflicts_with = "aad_hex")]
        aad: Option<String>,
        /// Optional verification AAD override as hex.
        #[arg(long, conflicts_with = "aad")]
        aad_hex: Option<String>,
    },
    /// Sign a message using a stored demonstration signature key (`ed25519`, `ml-dsa-*`, `slh-dsa-*`).
    Sign {
        /// Stored demonstration signing key ID.
        key_id: String,
        /// Payload as UTF-8 text.
        #[arg(long, conflicts_with = "hex")]
        text: Option<String>,
        /// Payload as hex bytes.
        #[arg(long, conflicts_with = "text")]
        hex: Option<String>,
    },
    /// Independently verify a demonstration signature against the stored public key.
    Verify {
        /// Stored demonstration key ID.
        key_id: String,
        /// Signature as lowercase hex.
        #[arg(long)]
        sig_hex: String,
        /// Payload as UTF-8 text.
        #[arg(long, conflicts_with = "hex")]
        text: Option<String>,
        /// Payload as hex bytes.
        #[arg(long, conflicts_with = "text")]
        hex: Option<String>,
    },
}

impl CryptoCommand {
    /// Convert CLI subcommand into typed IPC [`Operation::Crypto`].
    ///
    /// # Errors
    /// Fails closed if payload text/hex is missing or malformed.
    pub fn operation(&self) -> Result<Operation> {
        let command = match self {
            Self::Profiles => CryptoOperation::ListProfiles {},
            Self::Keygen { id, profile } => CryptoOperation::DemoKeygen {
                key_id: id.clone(),
                algorithm: profile.clone(),
            },
            Self::Keys { limit } => CryptoOperation::ListKeys { limit: *limit },
            Self::Seal {
                envelope_id,
                nonce_hex,
                payload,
            } => CryptoOperation::AeadSeal {
                envelope_id: envelope_id.clone(),
                key_id: payload.key.clone(),
                nonce_hex: nonce_hex.clone(),
                aad_hex: encode_aad(payload.aad.as_deref(), payload.aad_hex.as_deref()),
                plaintext_hex: encode_payload(payload.text.as_deref(), payload.hex.as_deref())?,
            },
            Self::KemSeal {
                envelope_id,
                payload,
            } => CryptoOperation::KemSeal {
                envelope_id: envelope_id.clone(),
                key_id: payload.key.clone(),
                aad_hex: encode_aad(payload.aad.as_deref(), payload.aad_hex.as_deref()),
                plaintext_hex: encode_payload(payload.text.as_deref(), payload.hex.as_deref())?,
            },
            Self::Open {
                envelope_id,
                aad,
                aad_hex,
            } => CryptoOperation::OpenEnvelope {
                envelope_id: envelope_id.clone(),
                aad_hex: match (aad.as_deref(), aad_hex.as_deref()) {
                    (Some(txt), None) => Some(encode_hex(txt.as_bytes())),
                    (None, Some(hex)) => Some(hex.to_owned()),
                    (None, None) => None,
                    _ => return Err("conflicting AAD flags".into()),
                },
            },
            Self::Sign { key_id, text, hex } => CryptoOperation::SignDemo {
                key_id: key_id.clone(),
                message_hex: encode_payload(text.as_deref(), hex.as_deref())?,
            },
            Self::Verify {
                key_id,
                sig_hex,
                text,
                hex,
            } => CryptoOperation::VerifyDemo {
                key_id: key_id.clone(),
                message_hex: encode_payload(text.as_deref(), hex.as_deref())?,
                signature_hex: sig_hex.clone(),
            },
        };
        Ok(Operation::Crypto { command })
    }
}

fn encode_aad(text: Option<&str>, hex: Option<&str>) -> String {
    match (text, hex) {
        (Some(t), None) => encode_hex(t.as_bytes()),
        (None, Some(h)) => h.trim().to_owned(),
        _ => String::new(),
    }
}

fn encode_payload(text: Option<&str>, hex: Option<&str>) -> Result<String> {
    match (text, hex) {
        (Some(t), None) => Ok(encode_hex(t.as_bytes())),
        (None, Some(h)) => Ok(h.trim().to_owned()),
        (None, None) => Err("either --text or --hex payload is required".into()),
        (Some(_), Some(_)) => Err("pass only one of --text or --hex".into()),
    }
}

/// Render human-readable crypto workbench status while preserving secret redaction.
///
/// # Errors
/// Propagates underlying output write errors.
pub fn render(stdout: &mut impl Write, snapshot: &CryptoSnapshot) -> io::Result<()> {
    for prof in &snapshot.profiles {
        let tag = if prof.operational_allowed {
            "operational"
        } else {
            "research-refused"
        };
        writeln!(
            stdout,
            "  {} [{} / {}]: {}",
            sanitize(&prof.id, 64),
            tag,
            sanitize(&prof.standard, 48),
            sanitize(&prof.summary, 140)
        )?;
    }
    for key in &snapshot.keys {
        writeln!(
            stdout,
            "Key {} [{}] scope=demonstration fp={}",
            sanitize(&key.id, 48),
            sanitize(&key.algorithm, 48),
            sanitize(&key.public_fingerprint_sha256, 64)
        )?;
    }
    if let Some(env) = &snapshot.sealed {
        writeln!(
            stdout,
            "Sealed envelope {} [{}] key={} status={}",
            sanitize(&env.id, 48),
            sanitize(&env.profile_id, 48),
            sanitize(&env.key_id, 48),
            sanitize(&env.verification_status, 32)
        )?;
    }
    if let Some(opened) = &snapshot.opened {
        writeln!(
            stdout,
            "Opened envelope {} [{}] status={} plaintext={}",
            sanitize(&opened.envelope_id, 48),
            sanitize(&opened.profile_id, 48),
            sanitize(&opened.verification_status, 32),
            sanitize(
                opened
                    .plaintext_utf8
                    .as_deref()
                    .unwrap_or(&opened.plaintext_hex),
                128
            )
        )?;
    }
    if let Some(sig) = &snapshot.signed {
        writeln!(
            stdout,
            "Signed with {} [{}] fp={} sig_len={} hex_chars",
            sanitize(&sig.key_id, 48),
            sanitize(&sig.algorithm, 48),
            sanitize(&sig.public_fingerprint_sha256, 64),
            sig.signature_hex.len()
        )?;
    }
    if let Some(ver) = &snapshot.verified {
        writeln!(
            stdout,
            "Verified {} [{}] valid={} status={}",
            sanitize(&ver.key_id, 48),
            sanitize(&ver.algorithm, 48),
            ver.valid,
            sanitize(&ver.status, 32)
        )?;
    }
    Ok(())
}
