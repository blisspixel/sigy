//! Pure safe Rust DER inspection for X.509 certificates and OID classification.
//!
//! Separates certificate signature and public-key algorithm inspection from TLS
//! key exchange negotiation without adding new crate dependencies.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use tokio_rustls::rustls::pki_types::CertificateDer;

const MAX_CERT_DER_BYTES: usize = 64 * 1024;
const MAX_OID_BYTES: usize = 64;
const MAX_SERIAL_BYTES: usize = 20;

const TAG_INTEGER: u8 = 0x02;
const TAG_BIT_STRING: u8 = 0x03;
const TAG_OID: u8 = 0x06;
const TAG_UTC_TIME: u8 = 0x17;
const TAG_GENERALIZED_TIME: u8 = 0x18;
const TAG_SEQUENCE: u8 = 0x30;
const TAG_CONTEXT_EXPLICIT_0: u8 = 0xA0;

/// Minimum raw component byte sizes for RFC 10073 ML-DSA composite checks.
const ML_DSA_44_PK_BYTES: usize = 1312;
const ML_DSA_44_SIG_BYTES: usize = 2420;
const ML_DSA_65_PK_BYTES: usize = 1952;
const ML_DSA_65_SIG_BYTES: usize = 3309;
const ML_DSA_87_PK_BYTES: usize = 2592;
const ML_DSA_87_SIG_BYTES: usize = 4627;

/// Classified signature or public-key algorithm family extracted from X.509 DER.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CertSignatureFamily {
    ClassicalEcdsaSha256,
    ClassicalEcdsaSha384,
    ClassicalEcdsaSha512,
    ClassicalEcPublicKey,
    ClassicalRsaPkcs1Sha256,
    ClassicalRsaPkcs1Sha384,
    ClassicalRsaPkcs1Sha512,
    ClassicalRsaPss,
    ClassicalRsaPublicKey,
    ClassicalEd25519,
    MlDsa44,
    MlDsa65,
    MlDsa87,
    Rfc10073Composite,
    SlhDsa,
    Unknown,
}

impl CertSignatureFamily {
    /// Returns true if the family is a classical (non-PQ) signature or public key algorithm.
    #[must_use]
    pub const fn is_classical(self) -> bool {
        matches!(
            self,
            Self::ClassicalEcdsaSha256
                | Self::ClassicalEcdsaSha384
                | Self::ClassicalEcdsaSha512
                | Self::ClassicalEcPublicKey
                | Self::ClassicalRsaPkcs1Sha256
                | Self::ClassicalRsaPkcs1Sha384
                | Self::ClassicalRsaPkcs1Sha512
                | Self::ClassicalRsaPss
                | Self::ClassicalRsaPublicKey
                | Self::ClassicalEd25519
        )
    }

    /// Returns true if the family is a FIPS 204 ML-DSA algorithm.
    #[must_use]
    pub const fn is_ml_dsa(self) -> bool {
        matches!(self, Self::MlDsa44 | Self::MlDsa65 | Self::MlDsa87)
    }

    /// Returns true if the family meets the high-assurance FIPS 204 ML-DSA floor (ML-DSA-65 or ML-DSA-87).
    #[must_use]
    pub const fn is_high_assurance_ml_dsa(self) -> bool {
        matches!(self, Self::MlDsa65 | Self::MlDsa87)
    }
}

/// High-level peer certificate authentication posture, separate from TLS key exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerAuthPosture {
    ClassicalOnly,
    PostQuantumMlDsa,
    Rfc10073Composite,
    MixedChain,
    UnsupportedOrUnknown,
}

/// Extracted metadata for a single X.509 certificate inspected from DER bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InspectedCertificate {
    pub serial_hex: String,
    pub signature_oid: String,
    pub signature_family: CertSignatureFamily,
    pub spki_oid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spki_curve_oid: Option<String>,
    pub spki_family: CertSignatureFamily,
    pub spki_key_bytes: usize,
    pub signature_bytes: usize,
    pub not_before_unix: i64,
    pub not_after_unix: i64,
}

impl InspectedCertificate {
    /// Returns true when an RFC 10073 composite certificate lacks enough key or
    /// signature payload bytes to carry both the ML-DSA and classical components.
    #[must_use]
    pub fn has_missing_composite_component(&self) -> bool {
        if self.signature_family != CertSignatureFamily::Rfc10073Composite
            && self.spki_family != CertSignatureFamily::Rfc10073Composite
        {
            return false;
        }
        let oid = if self.signature_family == CertSignatureFamily::Rfc10073Composite {
            self.signature_oid.as_str()
        } else {
            self.spki_oid.as_str()
        };
        let Some((min_pk, min_sig)) = rfc10073_component_floors(oid) else {
            return true;
        };
        self.spki_key_bytes <= min_pk || self.signature_bytes <= min_sig
    }
}

/// Summary of peer certificate authentication posture separated from TLS key exchange.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerAuthSummary {
    pub posture: PeerAuthPosture,
    pub leaf_signature_oid: String,
    pub leaf_signature_family: CertSignatureFamily,
    pub leaf_spki_oid: String,
    pub leaf_serial_hex: String,
    pub chain_len: usize,
    pub chain_signature_families: Vec<CertSignatureFamily>,
    pub proof_of_possession_verified: bool,
}

/// Parse error produced while inspecting DER-encoded X.509 certificates.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DerInspectError {
    #[error("certificate DER is empty or exceeds {MAX_CERT_DER_BYTES} bytes")]
    SizeOutOfBounds,
    #[error("unexpected end of DER input")]
    UnexpectedEof,
    #[error("expected DER tag 0x{expected:02x}, found 0x{actual:02x}")]
    UnexpectedTag { expected: u8, actual: u8 },
    #[error("invalid DER length encoding")]
    InvalidLength,
    #[error("trailing bytes after DER element")]
    TrailingBytes,
    #[error("invalid DER object identifier encoding")]
    InvalidOid,
    #[error("invalid DER serial number")]
    InvalidSerial,
    #[error("invalid X.509 validity timestamp")]
    InvalidTime,
    #[error("invalid DER BIT STRING padding")]
    InvalidBitString,
    #[error(
        "TBSCertificate signature OID ({tbs}) does not match outer signatureAlgorithm OID ({outer})"
    )]
    SignatureAlgorithmMismatch { tbs: String, outer: String },
}

/// Inspect a DER-encoded X.509 certificate without relying on external ASN.1 crates.
///
/// # Errors
/// Returns [`DerInspectError`] if the DER structure, OIDs, serial number, validity
/// timestamps, BIT STRINGs, or inner/outer signature algorithm identifiers are invalid.
pub fn inspect_certificate_der(der: &[u8]) -> Result<InspectedCertificate, DerInspectError> {
    let (inspected, _) = inspect_certificate_der_with_public_key(der)?;
    Ok(inspected)
}

pub(super) fn inspect_certificate_der_with_public_key(
    der: &[u8],
) -> Result<(InspectedCertificate, Vec<u8>), DerInspectError> {
    if der.is_empty() || der.len() > MAX_CERT_DER_BYTES {
        return Err(DerInspectError::SizeOutOfBounds);
    }
    let mut root = DerReader::new(der);
    let cert_body = root.read_tlv(TAG_SEQUENCE)?;
    if !root.is_empty() {
        return Err(DerInspectError::TrailingBytes);
    }

    let mut cert = DerReader::new(cert_body);
    let tbs_bytes = cert.read_tlv(TAG_SEQUENCE)?;
    let (outer_sig_oid, _) = parse_algorithm_identifier(&mut cert)?;
    let outer_sig_bits = parse_bit_string_payload(&mut cert)?;
    if !cert.is_empty() {
        return Err(DerInspectError::TrailingBytes);
    }

    let tbs = parse_tbs_certificate(tbs_bytes)?;
    if tbs.signature_oid != outer_sig_oid {
        return Err(DerInspectError::SignatureAlgorithmMismatch {
            tbs: tbs.signature_oid,
            outer: outer_sig_oid,
        });
    }

    let signature_family = classify_oid(&outer_sig_oid);
    let spki_family = classify_oid(&tbs.spki_oid);
    let spki_key_bytes = tbs.spki_key_raw.len();

    Ok((
        InspectedCertificate {
            serial_hex: tbs.serial_hex,
            signature_oid: outer_sig_oid,
            signature_family,
            spki_oid: tbs.spki_oid,
            spki_curve_oid: tbs.spki_curve_oid,
            spki_family,
            spki_key_bytes,
            signature_bytes: outer_sig_bits.len(),
            not_before_unix: tbs.not_before_unix,
            not_after_unix: tbs.not_after_unix,
        },
        tbs.spki_key_raw.to_vec(),
    ))
}

/// Summarize an inspected peer certificate chain into a [`PeerAuthSummary`].
#[must_use]
pub fn summarize_chain(
    certs: &[InspectedCertificate],
    proof_of_possession_verified: bool,
) -> Option<PeerAuthSummary> {
    let leaf = certs.first()?;
    let families: Vec<CertSignatureFamily> = certs.iter().map(|c| c.signature_family).collect();
    let posture = classify_chain_posture(certs);
    Some(PeerAuthSummary {
        posture,
        leaf_signature_oid: leaf.signature_oid.clone(),
        leaf_signature_family: leaf.signature_family,
        leaf_spki_oid: leaf.spki_oid.clone(),
        leaf_serial_hex: leaf.serial_hex.clone(),
        chain_len: certs.len(),
        chain_signature_families: families,
        proof_of_possession_verified,
    })
}

/// Inspect a raw `rustls` peer certificate slice and return a [`PeerAuthSummary`] if valid.
#[must_use]
pub fn inspect_peer_chain_summary(
    chain: &[CertificateDer<'_>],
    proof_of_possession_verified: bool,
) -> Option<PeerAuthSummary> {
    if chain.is_empty() {
        return None;
    }
    let mut inspected = Vec::with_capacity(chain.len());
    for cert in chain {
        inspected.push(inspect_certificate_der(cert.as_ref()).ok()?);
    }
    summarize_chain(&inspected, proof_of_possession_verified)
}

/// Normalize a hex certificate serial string (stripping colons, spaces, `0x`, and
/// leading zero pairs while preserving a single `"00"` for zero) into canonical uppercase hex.
///
/// # Errors
/// Returns an error string if the serial contains non-hex characters or has odd length.
pub fn normalize_serial_hex(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    let cleaned: String = stripped
        .chars()
        .filter(|ch| *ch != ':' && *ch != '-' && !ch.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty()
        || !cleaned.len().is_multiple_of(2)
        || !cleaned.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("certificate serial must be non-empty even-length hexadecimal");
    }
    let upper = cleaned.to_ascii_uppercase();
    let mut slice = upper.as_str();
    while slice.len() > 2 && slice.starts_with("00") {
        slice = &slice[2..];
    }
    Ok(slice.to_owned())
}

/// Classify a dotted OID string into a [`CertSignatureFamily`].
#[must_use]
pub fn classify_oid(oid: &str) -> CertSignatureFamily {
    match oid {
        "1.2.840.10045.4.3.2" => CertSignatureFamily::ClassicalEcdsaSha256,
        "1.2.840.10045.4.3.3" => CertSignatureFamily::ClassicalEcdsaSha384,
        "1.2.840.10045.4.3.4" => CertSignatureFamily::ClassicalEcdsaSha512,
        "1.2.840.10045.2.1" => CertSignatureFamily::ClassicalEcPublicKey,
        "1.2.840.113549.1.1.11" => CertSignatureFamily::ClassicalRsaPkcs1Sha256,
        "1.2.840.113549.1.1.12" => CertSignatureFamily::ClassicalRsaPkcs1Sha384,
        "1.2.840.113549.1.1.13" => CertSignatureFamily::ClassicalRsaPkcs1Sha512,
        "1.2.840.113549.1.1.10" => CertSignatureFamily::ClassicalRsaPss,
        "1.2.840.113549.1.1.1" => CertSignatureFamily::ClassicalRsaPublicKey,
        "1.3.101.112" => CertSignatureFamily::ClassicalEd25519,
        "2.16.840.1.101.3.4.3.17" => CertSignatureFamily::MlDsa44,
        "2.16.840.1.101.3.4.3.18" => CertSignatureFamily::MlDsa65,
        "2.16.840.1.101.3.4.3.19" => CertSignatureFamily::MlDsa87,
        _ if is_rfc10073_composite_oid(oid) => CertSignatureFamily::Rfc10073Composite,
        _ if is_slh_dsa_oid(oid) => CertSignatureFamily::SlhDsa,
        _ => CertSignatureFamily::Unknown,
    }
}

fn classify_chain_posture(certs: &[InspectedCertificate]) -> PeerAuthPosture {
    let all_classical = certs
        .iter()
        .all(|c| c.signature_family.is_classical() && c.spki_family.is_classical());
    if all_classical {
        return PeerAuthPosture::ClassicalOnly;
    }
    let all_ml_dsa = certs
        .iter()
        .all(|c| c.signature_family.is_ml_dsa() && c.spki_family.is_ml_dsa());
    if all_ml_dsa {
        return PeerAuthPosture::PostQuantumMlDsa;
    }
    let all_composite = certs.iter().all(|c| {
        c.signature_family == CertSignatureFamily::Rfc10073Composite
            && c.spki_family == CertSignatureFamily::Rfc10073Composite
    });
    if all_composite {
        return PeerAuthPosture::Rfc10073Composite;
    }
    let has_classical = certs
        .iter()
        .any(|c| c.signature_family.is_classical() || c.spki_family.is_classical());
    let has_pq = certs.iter().any(|c| {
        c.signature_family.is_ml_dsa()
            || c.spki_family.is_ml_dsa()
            || c.signature_family == CertSignatureFamily::Rfc10073Composite
            || c.spki_family == CertSignatureFamily::Rfc10073Composite
    });
    if has_classical && has_pq {
        return PeerAuthPosture::MixedChain;
    }
    PeerAuthPosture::UnsupportedOrUnknown
}

fn is_rfc10073_composite_oid(oid: &str) -> bool {
    oid.strip_prefix("1.3.6.1.5.5.7.6.")
        .and_then(|arc| arc.parse::<u32>().ok())
        .is_some_and(|n| (37..=55).contains(&n))
}

fn rfc10073_component_floors(oid: &str) -> Option<(usize, usize)> {
    let arc = oid.strip_prefix("1.3.6.1.5.5.7.6.")?.parse::<u32>().ok()?;
    match arc {
        37..=40 => Some((ML_DSA_44_PK_BYTES, ML_DSA_44_SIG_BYTES)),
        41..=48 => Some((ML_DSA_65_PK_BYTES, ML_DSA_65_SIG_BYTES)),
        49..=55 => Some((ML_DSA_87_PK_BYTES, ML_DSA_87_SIG_BYTES)),
        _ => None,
    }
}

fn is_slh_dsa_oid(oid: &str) -> bool {
    oid.strip_prefix("2.16.840.1.101.3.4.3.")
        .and_then(|arc| arc.parse::<u32>().ok())
        .is_some_and(|n| (20..=31).contains(&n))
}

struct ParsedTbs<'a> {
    serial_hex: String,
    signature_oid: String,
    not_before_unix: i64,
    not_after_unix: i64,
    spki_oid: String,
    spki_curve_oid: Option<String>,
    spki_key_raw: &'a [u8],
}

fn parse_tbs_certificate(tbs_bytes: &[u8]) -> Result<ParsedTbs<'_>, DerInspectError> {
    let mut tbs = DerReader::new(tbs_bytes);
    if tbs.peek_tag() == Some(TAG_CONTEXT_EXPLICIT_0) {
        let _version = tbs.read_tlv(TAG_CONTEXT_EXPLICIT_0)?;
    }
    let serial_bytes = tbs.read_tlv(TAG_INTEGER)?;
    let serial_hex = format_serial_hex(serial_bytes)?;
    let (signature_oid, _) = parse_algorithm_identifier(&mut tbs)?;
    let _issuer = tbs.read_tlv(TAG_SEQUENCE)?;
    let (not_before_unix, not_after_unix) = parse_validity(&mut tbs)?;
    let _subject = tbs.read_tlv(TAG_SEQUENCE)?;
    let (spki_oid, spki_curve_oid, spki_key_raw) = parse_spki(&mut tbs)?;

    Ok(ParsedTbs {
        serial_hex,
        signature_oid,
        not_before_unix,
        not_after_unix,
        spki_oid,
        spki_curve_oid,
        spki_key_raw,
    })
}

fn format_serial_hex(bytes: &[u8]) -> Result<String, DerInspectError> {
    if bytes.is_empty() || bytes.len() > MAX_SERIAL_BYTES + 1 {
        return Err(DerInspectError::InvalidSerial);
    }
    let mut trimmed = bytes;
    while trimmed.len() > 1 && trimmed[0] == 0 {
        trimmed = &trimmed[1..];
    }
    let mut out = String::with_capacity(trimmed.len() * 2);
    for &byte in trimmed {
        let _ = write!(&mut out, "{byte:02X}");
    }
    Ok(out)
}

fn parse_algorithm_identifier<'a>(
    reader: &mut DerReader<'a>,
) -> Result<(String, Option<&'a [u8]>), DerInspectError> {
    let seq = reader.read_tlv(TAG_SEQUENCE)?;
    let mut alg = DerReader::new(seq);
    let oid_bytes = alg.read_tlv(TAG_OID)?;
    let oid = decode_oid(oid_bytes)?;
    let params = if alg.is_empty() {
        None
    } else {
        Some(alg.remaining())
    };
    Ok((oid, params))
}

fn parse_spki<'a>(
    reader: &mut DerReader<'a>,
) -> Result<(String, Option<String>, &'a [u8]), DerInspectError> {
    let spki_seq = reader.read_tlv(TAG_SEQUENCE)?;
    let mut spki = DerReader::new(spki_seq);
    let (spki_oid, params) = parse_algorithm_identifier(&mut spki)?;
    let curve_oid = if spki_oid == "1.2.840.10045.2.1" {
        if let Some(param_bytes) = params {
            let mut param_reader = DerReader::new(param_bytes);
            if param_reader.peek_tag() == Some(TAG_OID) {
                let curve_bytes = param_reader.read_tlv(TAG_OID)?;
                Some(decode_oid(curve_bytes)?)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let key_bits = parse_bit_string_payload(&mut spki)?;
    if !spki.is_empty() {
        return Err(DerInspectError::TrailingBytes);
    }
    Ok((spki_oid, curve_oid, key_bits))
}

fn parse_bit_string_payload<'a>(reader: &mut DerReader<'a>) -> Result<&'a [u8], DerInspectError> {
    let raw = reader.read_tlv(TAG_BIT_STRING)?;
    let (&unused, payload) = raw.split_first().ok_or(DerInspectError::InvalidBitString)?;
    if unused != 0 {
        return Err(DerInspectError::InvalidBitString);
    }
    Ok(payload)
}

fn parse_validity(reader: &mut DerReader<'_>) -> Result<(i64, i64), DerInspectError> {
    let validity_seq = reader.read_tlv(TAG_SEQUENCE)?;
    let mut validity = DerReader::new(validity_seq);
    let (start_tag, start_bytes) = validity.read_any_tlv()?;
    let (end_tag, end_bytes) = validity.read_any_tlv()?;
    if !validity.is_empty() {
        return Err(DerInspectError::TrailingBytes);
    }
    let not_before = parse_x509_time(start_tag, start_bytes)?;
    let not_after = parse_x509_time(end_tag, end_bytes)?;
    Ok((not_before, not_after))
}

fn parse_x509_time(tag: u8, bytes: &[u8]) -> Result<i64, DerInspectError> {
    let (year, rest) = match tag {
        TAG_UTC_TIME => {
            if bytes.len() != 13 || bytes[12] != b'Z' {
                return Err(DerInspectError::InvalidTime);
            }
            let yy = parse_ascii_u32(&bytes[0..2])?;
            let full_year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            (full_year, &bytes[2..12])
        }
        TAG_GENERALIZED_TIME => {
            if bytes.len() != 15 || bytes[14] != b'Z' {
                return Err(DerInspectError::InvalidTime);
            }
            let yyyy = parse_ascii_u32(&bytes[0..4])?;
            (yyyy, &bytes[4..14])
        }
        _ => return Err(DerInspectError::InvalidTime),
    };
    let month = parse_ascii_u32(&rest[0..2])?;
    let day = parse_ascii_u32(&rest[2..4])?;
    let hour = parse_ascii_u32(&rest[4..6])?;
    let minute = parse_ascii_u32(&rest[6..8])?;
    let second = parse_ascii_u32(&rest[8..10])?;
    civil_utc_to_unix(year, month, day, hour, minute, second)
}

fn parse_ascii_u32(slice: &[u8]) -> Result<u32, DerInspectError> {
    let mut value = 0_u32;
    for &byte in slice {
        if !byte.is_ascii_digit() {
            return Err(DerInspectError::InvalidTime);
        }
        value = value
            .checked_mul(10)
            .and_then(|v| v.checked_add(u32::from(byte - b'0')))
            .ok_or(DerInspectError::InvalidTime)?;
    }
    Ok(value)
}

fn civil_utc_to_unix(
    year: u32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> Result<i64, DerInspectError> {
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return Err(DerInspectError::InvalidTime);
    }
    let max_day = days_in_month(year, month);
    if day == 0 || day > max_day {
        return Err(DerInspectError::InvalidTime);
    }
    // Howard Hinnant's exact civil-from-days inverse for proleptic Gregorian UTC.
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from(month) + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days_since_epoch = era * 146_097 + doe - 719_468;
    let secs = days_since_epoch
        .checked_mul(86_400)
        .and_then(|s| s.checked_add(i64::from(hour) * 3600))
        .and_then(|s| s.checked_add(i64::from(minute) * 60))
        .and_then(|s| s.checked_add(i64::from(second)))
        .ok_or(DerInspectError::InvalidTime)?;
    Ok(secs)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn decode_oid(bytes: &[u8]) -> Result<String, DerInspectError> {
    if bytes.is_empty() || bytes.len() > MAX_OID_BYTES {
        return Err(DerInspectError::InvalidOid);
    }
    let mut idx = 0_usize;
    let first_arc = read_oid_subidentifier(bytes, &mut idx)?;
    let (arc0, arc1) = if first_arc < 40 {
        (0_u64, first_arc)
    } else if first_arc < 80 {
        (1_u64, first_arc - 40)
    } else {
        (2_u64, first_arc - 80)
    };
    let mut out = format!("{arc0}.{arc1}");
    while idx < bytes.len() {
        let sub = read_oid_subidentifier(bytes, &mut idx)?;
        let _ = write!(&mut out, ".{sub}");
    }
    Ok(out)
}

fn read_oid_subidentifier(bytes: &[u8], idx: &mut usize) -> Result<u64, DerInspectError> {
    if *idx >= bytes.len() {
        return Err(DerInspectError::InvalidOid);
    }
    if bytes[*idx] == 0x80 {
        return Err(DerInspectError::InvalidOid);
    }
    let mut value = 0_u64;
    loop {
        let &byte = bytes.get(*idx).ok_or(DerInspectError::InvalidOid)?;
        *idx += 1;
        value = value
            .checked_shl(7)
            .and_then(|v| v.checked_add(u64::from(byte & 0x7F)))
            .ok_or(DerInspectError::InvalidOid)?;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
}

struct DerReader<'a> {
    input: &'a [u8],
}

impl<'a> DerReader<'a> {
    const fn new(input: &'a [u8]) -> Self {
        Self { input }
    }

    const fn is_empty(&self) -> bool {
        self.input.is_empty()
    }

    const fn remaining(&self) -> &'a [u8] {
        self.input
    }

    fn peek_tag(&self) -> Option<u8> {
        self.input.first().copied()
    }

    fn read_tlv(&mut self, expected_tag: u8) -> Result<&'a [u8], DerInspectError> {
        let (tag, body) = self.read_any_tlv()?;
        if tag != expected_tag {
            return Err(DerInspectError::UnexpectedTag {
                expected: expected_tag,
                actual: tag,
            });
        }
        Ok(body)
    }

    fn read_any_tlv(&mut self) -> Result<(u8, &'a [u8]), DerInspectError> {
        let (&tag, after_tag) = self
            .input
            .split_first()
            .ok_or(DerInspectError::UnexpectedEof)?;
        let (&len_byte, after_len_head) = after_tag
            .split_first()
            .ok_or(DerInspectError::UnexpectedEof)?;
        let (len, after_len) = if len_byte < 0x80 {
            (usize::from(len_byte), after_len_head)
        } else {
            let count = usize::from(len_byte & 0x7F);
            if count == 0 || count > 3 {
                return Err(DerInspectError::InvalidLength);
            }
            if after_len_head.len() < count {
                return Err(DerInspectError::UnexpectedEof);
            }
            let (len_bytes, rest) = after_len_head.split_at(count);
            if len_bytes[0] == 0 {
                return Err(DerInspectError::InvalidLength);
            }
            let mut decoded = 0_usize;
            for &b in len_bytes {
                decoded = (decoded << 8) | usize::from(b);
            }
            if decoded < 0x80 {
                return Err(DerInspectError::InvalidLength);
            }
            (decoded, rest)
        };
        if after_len.len() < len {
            return Err(DerInspectError::UnexpectedEof);
        }
        let (body, remaining) = after_len.split_at(len);
        self.input = remaining;
        Ok((tag, body))
    }
}
