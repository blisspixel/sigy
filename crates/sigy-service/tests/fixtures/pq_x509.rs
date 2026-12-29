//! Pure safe Rust synthetic X.509 v3 certificate and v2 CRL builder for offline and
//! loopback mTLS qualification tests (zero external tools or crate dependencies).

use aws_lc_rs::{
    rand::SystemRandom,
    signature::{
        ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair, ML_DSA_44_SIGNING,
        ML_DSA_87_SIGNING, PqdsaKeyPair,
    },
};
use tokio_rustls::rustls::pki_types::{CertificateDer, CertificateRevocationListDer};

pub const OID_ML_DSA_44: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x11];
pub const OID_ML_DSA_87: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x13];
pub const OID_EC_PUBLIC_KEY: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
pub const OID_PRIME256V1: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
pub const OID_ECDSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02];
pub const OID_RFC10073_MLDSA87_ECDSA_P384: &[u8] =
    &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x06, 0x31];
pub const OID_SLH_DSA_SHA2_128S: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x14];

const OID_COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x0F];
const OID_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1D, 0x11];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x13];
const OID_CRL_NUMBER: &[u8] = &[0x55, 0x1D, 0x14];
const OID_EXT_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x25];
const OID_EKU_SERVER_AUTH: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const OID_EKU_CLIENT_AUTH: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02];

pub enum TestKey {
    MlDsa87(PqdsaKeyPair),
    MlDsa44(PqdsaKeyPair),
    EcdsaP256 { pair: EcdsaKeyPair, pkcs8: Vec<u8> },
}

impl TestKey {
    pub fn generate_ml_dsa_87() -> Result<Self, Box<dyn std::error::Error>> {
        let pair = PqdsaKeyPair::generate(&ML_DSA_87_SIGNING)
            .map_err(|_| "failed to generate ML-DSA-87 key")?;
        Ok(Self::MlDsa87(pair))
    }

    pub fn generate_ml_dsa_44() -> Result<Self, Box<dyn std::error::Error>> {
        let pair = PqdsaKeyPair::generate(&ML_DSA_44_SIGNING)
            .map_err(|_| "failed to generate ML-DSA-44 key")?;
        Ok(Self::MlDsa44(pair))
    }

    pub fn generate_ecdsa_p256() -> Result<Self, Box<dyn std::error::Error>> {
        let rng = SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .map_err(|_| "failed to generate ECDSA P-256 key")?;
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, doc.as_ref())
            .map_err(|_| "failed to parse ECDSA P-256 PKCS#8")?;
        Ok(Self::EcdsaP256 {
            pair,
            pkcs8: doc.as_ref().to_vec(),
        })
    }

    pub fn pkcs8_der(&self) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        match self {
            Self::MlDsa87(pair) | Self::MlDsa44(pair) => Ok(pair
                .to_pkcs8v1()
                .map_err(|_| "failed to encode ML-DSA PKCS#8")?
                .as_ref()
                .to_vec()),
            Self::EcdsaP256 { pkcs8, .. } => Ok(pkcs8.clone()),
        }
    }

    pub fn spki_der(&self) -> Vec<u8> {
        match self {
            Self::MlDsa87(pair) => {
                let alg = der_seq(&[&der_oid(OID_ML_DSA_87)]);
                let bits = der_bit_string(pair.public_key().as_ref());
                der_seq(&[&alg, &bits])
            }
            Self::MlDsa44(pair) => {
                let alg = der_seq(&[&der_oid(OID_ML_DSA_44)]);
                let bits = der_bit_string(pair.public_key().as_ref());
                der_seq(&[&alg, &bits])
            }
            Self::EcdsaP256 { pair, .. } => {
                let alg = der_seq(&[&der_oid(OID_EC_PUBLIC_KEY), &der_oid(OID_PRIME256V1)]);
                let bits = der_bit_string(pair.public_key().as_ref());
                der_seq(&[&alg, &bits])
            }
        }
    }

    pub fn sig_alg_der(&self) -> Vec<u8> {
        match self {
            Self::MlDsa87(_) => der_seq(&[&der_oid(OID_ML_DSA_87)]),
            Self::MlDsa44(_) => der_seq(&[&der_oid(OID_ML_DSA_44)]),
            Self::EcdsaP256 { .. } => der_seq(&[&der_oid(OID_ECDSA_SHA256)]),
        }
    }

    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        match self {
            Self::MlDsa87(pair) | Self::MlDsa44(pair) => {
                let mut sig = vec![0_u8; pair.algorithm().signature_len()];
                let written = pair
                    .sign(message, &mut sig)
                    .map_err(|_| "ML-DSA signing failed")?;
                sig.truncate(written);
                Ok(sig)
            }
            Self::EcdsaP256 { pair, .. } => {
                let rng = SystemRandom::new();
                let sig = pair
                    .sign(&rng, message)
                    .map_err(|_| "ECDSA signing failed")?;
                Ok(sig.as_ref().to_vec())
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum CertUsage<'a> {
    Ca,
    ServerLeaf { dns_name: &'a str },
    ClientLeaf { dns_name: &'a str },
}

pub struct CertSpec<'a> {
    pub serial: u64,
    pub subject_cn: &'a str,
    pub issuer_cn: &'a str,
    pub not_before_utc: &'a str,
    pub not_after_utc: &'a str,
    pub usage: CertUsage<'a>,
}

pub fn issue_cert(
    spec: &CertSpec<'_>,
    subject_key: &TestKey,
    issuer_key: &TestKey,
) -> Result<CertificateDer<'static>, Box<dyn std::error::Error>> {
    let version = der_explicit(0, &der_integer_u64(2));
    let serial = der_integer_u64(spec.serial);
    let sig_alg = issuer_key.sig_alg_der();
    let issuer = der_dn_cn(spec.issuer_cn);
    let validity = der_seq(&[
        &der_utc_time(spec.not_before_utc),
        &der_utc_time(spec.not_after_utc),
    ]);
    let subject = der_dn_cn(spec.subject_cn);
    let spki = subject_key.spki_der();
    let extensions = build_extensions(spec.usage);
    let tbs = der_seq(&[
        &version,
        &serial,
        &sig_alg,
        &issuer,
        &validity,
        &subject,
        &spki,
        &extensions,
    ]);
    let sig_bytes = issuer_key.sign(&tbs)?;
    let sig_bits = der_bit_string(&sig_bytes);
    let cert_der = der_seq(&[&tbs, &sig_alg, &sig_bits]);
    Ok(CertificateDer::from(cert_der))
}

pub fn issue_crl(
    issuer_cn: &str,
    this_update_utc: &str,
    next_update_utc: &str,
    revoked_serials: &[(u64, &str)],
    issuer_key: &TestKey,
) -> Result<CertificateRevocationListDer<'static>, Box<dyn std::error::Error>> {
    let version = der_integer_u64(1);
    let sig_alg = issuer_key.sig_alg_der();
    let issuer = der_dn_cn(issuer_cn);
    let this_update = der_utc_time(this_update_utc);
    let next_update = der_utc_time(next_update_utc);

    let mut tbs_parts: Vec<Vec<u8>> =
        vec![version, sig_alg.clone(), issuer, this_update, next_update];
    if !revoked_serials.is_empty() {
        let mut entries = Vec::with_capacity(revoked_serials.len());
        for &(serial, rev_time) in revoked_serials {
            entries.push(der_seq(&[
                &der_integer_u64(serial),
                &der_utc_time(rev_time),
            ]));
        }
        let refs: Vec<&[u8]> = entries.iter().map(Vec::as_slice).collect();
        tbs_parts.push(der_seq(&refs));
    }
    // RFC 5280 v2 CRL extensions ([0] EXPLICIT): include cRLNumber (2.5.29.20) for rustls-webpki.
    let crl_num_ext = der_extension(OID_CRL_NUMBER, false, &der_integer_u64(1));
    tbs_parts.push(der_explicit(0, &der_seq(&[&crl_num_ext])));
    let tbs_refs: Vec<&[u8]> = tbs_parts.iter().map(Vec::as_slice).collect();
    let tbs = der_seq(&tbs_refs);
    let sig_bytes = issuer_key.sign(&tbs)?;
    let sig_bits = der_bit_string(&sig_bytes);
    let crl_der = der_seq(&[&tbs, &sig_alg, &sig_bits]);
    Ok(CertificateRevocationListDer::from(crl_der))
}

/// Build a structurally valid DER certificate carrying an arbitrary OID (for testing
/// unsupported RFC 10073 composite, missing composite components, or FIPS 205 SLH-DSA).
pub fn build_synthetic_oid_cert(
    serial: u64,
    oid_raw: &[u8],
    spki_payload_len: usize,
    sig_payload_len: usize,
    not_before_utc: &str,
    not_after_utc: &str,
) -> CertificateDer<'static> {
    let version = der_explicit(0, &der_integer_u64(2));
    let serial_der = der_integer_u64(serial);
    let alg = der_seq(&[&der_oid(oid_raw)]);
    let dn = der_dn_cn("sigy-synthetic.invalid");
    let validity = der_seq(&[&der_utc_time(not_before_utc), &der_utc_time(not_after_utc)]);
    let spki_bits = der_bit_string(&vec![0xA5_u8; spki_payload_len]);
    let spki = der_seq(&[&alg, &spki_bits]);
    let tbs = der_seq(&[&version, &serial_der, &alg, &dn, &validity, &dn, &spki]);
    let sig_bits = der_bit_string(&vec![0x5A_u8; sig_payload_len]);
    CertificateDer::from(der_seq(&[&tbs, &alg, &sig_bits]))
}

fn build_extensions(usage: CertUsage<'_>) -> Vec<u8> {
    let mut exts = Vec::new();
    match usage {
        CertUsage::Ca => {
            let bc = der_seq(&[&[0x01, 0x01, 0xFF]]);
            exts.push(der_extension(OID_BASIC_CONSTRAINTS, true, &bc));
            // keyCertSign (bit 5 = 0x04) | cRLSign (bit 6 = 0x02), 1 unused bit.
            let ku = vec![0x03, 0x02, 0x01, 0x06];
            exts.push(der_extension(OID_KEY_USAGE, true, &ku));
        }
        CertUsage::ServerLeaf { dns_name } => {
            let bc = der_seq(&[]);
            exts.push(der_extension(OID_BASIC_CONSTRAINTS, true, &bc));
            // digitalSignature (bit 0 = 0x80), 7 unused bits.
            let ku = vec![0x03, 0x02, 0x07, 0x80];
            exts.push(der_extension(OID_KEY_USAGE, true, &ku));
            let eku = der_seq(&[&der_oid(OID_EKU_SERVER_AUTH)]);
            exts.push(der_extension(OID_EXT_KEY_USAGE, false, &eku));
            let san = der_seq(&[&der_tlv(0x82, dns_name.as_bytes())]);
            exts.push(der_extension(OID_SUBJECT_ALT_NAME, false, &san));
        }
        CertUsage::ClientLeaf { dns_name } => {
            let bc = der_seq(&[]);
            exts.push(der_extension(OID_BASIC_CONSTRAINTS, true, &bc));
            let ku = vec![0x03, 0x02, 0x07, 0x80];
            exts.push(der_extension(OID_KEY_USAGE, true, &ku));
            let eku = der_seq(&[&der_oid(OID_EKU_CLIENT_AUTH)]);
            exts.push(der_extension(OID_EXT_KEY_USAGE, false, &eku));
            let san = der_seq(&[&der_tlv(0x82, dns_name.as_bytes())]);
            exts.push(der_extension(OID_SUBJECT_ALT_NAME, false, &san));
        }
    }
    let refs: Vec<&[u8]> = exts.iter().map(Vec::as_slice).collect();
    der_explicit(3, &der_seq(&refs))
}

fn der_extension(oid: &[u8], critical: bool, value_der: &[u8]) -> Vec<u8> {
    let oid_der = der_oid(oid);
    let val_octet = der_tlv(0x04, value_der);
    if critical {
        der_seq(&[&oid_der, &[0x01, 0x01, 0xFF], &val_octet])
    } else {
        der_seq(&[&oid_der, &val_octet])
    }
}

fn der_dn_cn(cn: &str) -> Vec<u8> {
    let atv = der_seq(&[&der_oid(OID_COMMON_NAME), &der_tlv(0x0C, cn.as_bytes())]);
    let rdn = der_tlv(0x31, &atv);
    der_seq(&[&rdn])
}

fn der_oid(raw: &[u8]) -> Vec<u8> {
    der_tlv(0x06, raw)
}

fn der_utc_time(text: &str) -> Vec<u8> {
    der_tlv(0x17, text.as_bytes())
}

fn der_bit_string(payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(1 + payload.len());
    body.push(0x00);
    body.extend_from_slice(payload);
    der_tlv(0x03, &body)
}

fn der_integer_u64(val: u64) -> Vec<u8> {
    let be = val.to_be_bytes();
    let first_nonzero = be.iter().position(|&b| b != 0).unwrap_or(be.len() - 1);
    let significant = &be[first_nonzero..];
    let mut body = Vec::with_capacity(significant.len() + 1);
    if significant[0] & 0x80 != 0 {
        body.push(0x00);
    }
    body.extend_from_slice(significant);
    der_tlv(0x02, &body)
}

fn der_explicit(tag_num: u8, inner: &[u8]) -> Vec<u8> {
    der_tlv(0xA0 | tag_num, inner)
}

fn der_seq(items: &[&[u8]]) -> Vec<u8> {
    let total: usize = items.iter().map(|s| s.len()).sum();
    let mut body = Vec::with_capacity(total);
    for item in items {
        body.extend_from_slice(item);
    }
    der_tlv(0x30, &body)
}

fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 4 + body.len());
    out.push(tag);
    let len = body.len();
    if len < 0x80 {
        out.push(u8::try_from(len).unwrap_or(0));
    } else if len <= 0xFF {
        out.push(0x81);
        out.push(u8::try_from(len).unwrap_or(0));
    } else if len <= 0xFFFF {
        out.push(0x82);
        let bytes = u16::try_from(len).unwrap_or(0).to_be_bytes();
        out.extend_from_slice(&bytes);
    } else {
        out.push(0x83);
        let bytes = u32::try_from(len).unwrap_or(0).to_be_bytes();
        out.extend_from_slice(&bytes[1..4]);
    }
    out.extend_from_slice(body);
    out
}

pub fn encode_pem(label: &str, blocks: &[&[u8]]) -> String {
    let mut out = String::new();
    for der in blocks {
        out.push_str("-----BEGIN ");
        out.push_str(label);
        out.push_str("-----\n");
        let b64 = encode_base64(der);
        for chunk in b64.as_bytes().chunks(64) {
            if let Ok(line) = std::str::from_utf8(chunk) {
                out.push_str(line);
                out.push('\n');
            }
        }
        out.push_str("-----END ");
        out.push_str(label);
        out.push_str("-----\n");
    }
    out
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((n >> 18) & 0x3F) as usize]));
        out.push(char::from(TABLE[((n >> 12) & 0x3F) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((n >> 6) & 0x3F) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(n & 0x3F) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}
