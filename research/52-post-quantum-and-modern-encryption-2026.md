# 52. Post-quantum cryptography and modern encryption landscape (December 2026)

Reviewed: 2026-12-15. Status: dated primary-source survey updating [12. Cryptography](12-cryptography.md) and informing [Roadmap Waves 11, 17, and 18](../ROADMAP.md#whats-next) plus Decision D-22. No cryptographic library, hybrid profile, or archive-encryption format is selected or qualified by this note alone.

## 1. Standards status as of December 2026

| Standard or process | Status (Dec 2026) | Scope and engineering implication for Sigy |
| --- | --- | --- |
| [NIST FIPS 203 (ML-KEM)](https://csrc.nist.gov/pubs/fips/203/final) | Final (Aug 2024; monitor NIST errata/update notices) | Module-lattice key-encapsulation mechanism (`ML-KEM-768` default general tier; `ML-KEM-1024` CNSA 2.0 tier). Primary PQC key-establishment primitive; must be paired with an approved KDF/combiner and AEAD. |
| [NIST FIPS 204 (ML-DSA)](https://csrc.nist.gov/pubs/fips/204/final) | Final (Aug 2024; monitor NIST errata/update notices) | Module-lattice digital signatures (`ML-DSA-65`, `ML-DSA-87`). Primary PQC general-purpose signing candidate for future software release manifests, bundles, and Stage 12 workflows. |
| [NIST FIPS 205 (SLH-DSA)](https://csrc.nist.gov/pubs/fips/205/final) | Final (Aug 2024) | Stateless hash-based digital signatures (SPHINCS+). Larger signatures and slower signing, but structurally independent of lattices; strong conservative backup for release signing and long-lived verification roots. |
| [NIST SP 800-227](https://csrc.nist.gov/pubs/sp/800/227/final) | Final (Sep 2025) | Operational KEM guidance, implicit-rejection handling, and approved PQ/traditional hybrid key-establishment combiners. Governs any future Sigy hybrid KEM profile (no ad-hoc combiners). |
| [NIST SP 800-232 (Ascon)](https://csrc.nist.gov/pubs/sp/800/232/final) | Final (Aug 2025) | Lightweight cryptography standard for constrained devices: `Ascon-AEAD128`, `Ascon-Hash256`, `Ascon-XOF128`, and `Ascon-CXOF128`. Relevant to tiny-host profiles and future constrained RF/packet/sensor work. |
| [NIST IR 8547](https://csrc.nist.gov/pubs/ir/8547/final) | Final (Oct 27, 2026) + Dec 3, 2026 acceleration notice | Official transition roadmap deprecating quantum-vulnerable classical public-key algorithms (RSA, ECDSA, EdDSA, DH, ECDH) after 2030 and disallowing them after 2035; on December 3, 2026, NIST advised organizations to aggressively accelerate migration ahead of revised timelines due to cryptanalytic and AI-assisted research progress. |
| [RFC 10024](https://www.rfc-editor.org/info/rfc10024) | IETF Standards Track (Aug 2026, over RFC 9954) | Standardizes PQ/traditional hybrid TLS 1.3 key agreement: `X25519MLKEM768` (`0x11EC`, IANA Recommended: Y), `SecP256r1MLKEM768` (`0x11EB`), and `SecP384r1MLKEM1024` (`0x11ED`), replacing pre-standard Kyber drafts. |
| HQC (Hamming Quasi-Cyclic) | Selected by NIST (Mar 2025); FIPS draft in progress | Code-based backup KEM structurally independent of lattices (backup to ML-KEM). Track draft progress; do not deploy as a production protection default before final FIPS publication and vetted crate support. |
| FIPS 206 (FN-DSA / Falcon) | Draft status through late 2026 | Compact NTRU-lattice signatures useful where signature bandwidth is tight, but floating-point signing complexity requires vetted constant-time implementations once finalized. |
| [NIST IR 8610](https://csrc.nist.gov/projects/post-quantum-cryptography) (Additional Signatures Round 3) | Published May 14, 2026; Round 3 active | Narrowed 14 Round 2 candidates to 9 (`FAEST`, `HAWK`, `MAYO`, `MQOM`, `QR-UOV`, `SDitH`, `SNOVA`, `SQIsign`, `UOV`; eliminating `CROSS`, `LESS`, `Mirath`, `PERK`, `RYDE`). **HAWK was withdrawn in July 2026** following a newly discovered mathematical vulnerability, leaving 8 active Round 3 candidates. Reinforces strict separation between finalized standards and research candidates. |
| CNSA 2.0 and [NIST SP 800-208](https://csrc.nist.gov/pubs/sp/800/208/final) | Active NSS timeline (2027 acquisitions, 2031 full mandate) | Specifies `ML-KEM-1024` + `AES-256`, `ML-DSA-87`, and stateful hash-based `LMS`/`XMSS` (SP 800-208) for software/firmware roots. Stateful signing requires strict monotonic state management and is unsuitable for casual distributed signing without dedicated HSM discipline. |

## 2. Notable 2025-2026 real-world encryption and PQC developments

1. **December 2, 2026 joint U.S. agency and industry PQC advisory:** Following late-November 2026 theoretical AI-assisted lattice cryptanalysis research (including an Anthropic disclosure exploring quantum algorithm ideas over structured lattices), NIST, UK NCSC, NSA, CISA, ONCD, and major cloud/platform vendors confirmed that **FIPS 203 (ML-KEM) and FIPS 204 (ML-DSA) remain unbroken and secure**, while urging accelerated migration timelines, cryptographic inventories, hybrid TLS rollout, and PQC software-signing readiness. Practical takeaway for Sigy: maintain **cryptographic agility** and pair lattice standards with non-lattice backups (`SLH-DSA`, and later `HQC` once finalized) rather than hardcoding a single mathematical family.
2. **Default hybrid PQ key exchange across TLS 1.3 and SSH:** Major browsers, cloud networks, and OpenSSH now negotiate hybrid post-quantum key exchange by default (`X25519MLKEM768` under RFC 10024 for TLS 1.3; `mlkem768x25519-sha256` for OpenSSH, with warnings on classical-only fallbacks) to counter harvest-now-decrypt-later collection without sacrificing classical security.
3. **Merkle Tree Certificates (MTCs) for Web PKI:** Full ML-DSA certificate chains add kilobytes to TLS handshakes. IETF Merkle Tree Certificates replace repeated CA signatures with compact Merkle inclusion proofs; Google's Chrome Quantum-resistant Root Program policy, Cloudflare, and Let's Encrypt targeted early-2027 production rollouts. Sigy's TLS client (`rustls` + `webpki-root-certs`) must stay current as Web PKI transitions to PQ/MTC roots.
4. **Application-layer hybrid encryption and ratcheting:**
   - **X-Wing (`draft-connolly-cfrg-xwing-kem`) and HPKE:** Provides a reviewed, domain-separated `X25519 + ML-KEM-768` hybrid KEM combiner suitable for file/message envelopes and HPKE without inventing ad-hoc combiners.
   - **Signal SPQR (Sparse Post-Quantum Ratchet) and Apple PQ3:** Extend post-quantum protection from initial handshake (PQXDH) into continuous ratcheted sessions for both forward secrecy and post-compromise security. Notably, Signal's SPQR implementation uses formally verified Rust (`libcrux` ML-KEM-768).
5. **Modern symmetric AEAD evolution:**
   - **AES-256-GCM** and **XChaCha20-Poly1305** remain workhorse AEADs when nonces are strictly unique.
   - **AES-GCM-SIV (RFC 8452)** provides nonce-misuse resistance via synthetic IVs (POLYVAL), eliminating catastrophic confidentiality loss on accidental nonce reuse (valuable for long-lived offline backups, exports, and multi-restart services).
   - **Ascon-AEAD128 (NIST SP 800-232)** covers ultra-constrained embedded/sensor/packet targets.
   - **AEGIS** offers extreme hardware-accelerated AES-round throughput for high-bandwidth bulk encryption where supported.

## 3. Rust ecosystem assessment and current Sigy baseline

As of this review, Sigy's root `Cargo.lock` already pins **`rustls 0.23.49`** and **`aws-lc-rs 1.20.0`** (`aws-lc-sys 0.48.0`) rather than `ring` (which lacks native PQC support).

| Rust candidate | Nature and maturity | Role for Sigy |
| --- | --- | --- |
| `rustls` + `aws-lc-rs` | Already in Sigy's workspace lockfile; `aws-lc-rs` wraps formally verified `mlkem-native` / `mldsa-native` components and supports RFC 10024 `X25519MLKEM768` in TLS 1.3 | Primary candidate for **transport PQC** (Wave 11 outbound `HttpAcquirer` verification; Wave 17 mTLS remote CLI/TUI/desktop and `sigy worker` channels). Explicit configuration and loopback/interop tests are still required before claiming PQC transport qualification. |
| `libcrux` (Cryspen / formally verified Rust) | Formally verified ML-KEM and ML-DSA implementations in Rust (used in production by Signal SPQR) | Strong high-assurance candidate for Wave 18 Stage 12 PQC operations and offline lessons. |
| `RustCrypto` (`ml-kem`, `ml-dsa`, `slh-dsa`, `aes-gcm-siv`, `ascon-aead128`) | Pure-Rust modular crates aligned with FIPS 203/204/205, RFC 8452, and SP 800-232 (replaces unmaintained `pqcrypto` / PQClean wrappers) | Strong pure-Rust candidate for zero-C-dependency Stage 12 profiles, SLH-DSA hash-based backup verification, AES-GCM-SIV, and Ascon-AEAD128, subject to version/audit/known-answer-vector gates. |
| `liboqs` / legacy `pqcrypto-*` | Explicitly prototyping-only (`liboqs`) or unmaintained (`pqcrypto`) | Excluded from production protection paths; never ship in release signing, remote mTLS, or user-data encryption. |

## 4. Concrete implications for Sigy's delivery waves

1. **Wave 11 (Completed in [Decision 0137](../docs/decisions/0137-cross-platform-containment-sandboxing-and-pq-releases.md)):**
   - Implemented and verified **RFC 10024 `X25519MLKEM768`** hybrid TLS 1.3 key exchange plus classical `X25519` fallback on `HttpAcquirer` (`rustls` + `aws-lc-rs`) with live loopback interop tests across Windows, Ubuntu, and macOS CI.
   - Implemented PQ-agile `sigy-release-sig-v1` manifest signature verification (`Ed25519` + **FIPS 204 `ML-DSA-65`/`ML-DSA-87`** via `aws-lc-rs` + **FIPS 205 `SLH-DSA-SHA2-128s`** via pure-Rust `slh-dsa`) and `.github/workflows/release.yml` staging (failing closed until Stage 7 exit enrolls production release keys).
2. **Wave 17 (Authenticated remote control and `sigy worker` scale-out):**
   - Require **TLS 1.3 with RFC 10024 `X25519MLKEM768` hybrid post-quantum key exchange** by default on all opt-in mTLS channels between remote CLI/TUI/native desktop clients, `sigy-service`, and `sigy worker` hosts.
   - Keep certificate/identity verification agile for future PQ/MTC certificate chains and never expose raw unauthenticated local IPC onto the network.
3. **Wave 18 (Stage 12 Modern Cryptography, PQC Workbench, and optional D-23 archive encryption):**
   - Separate finalized operational profiles (**ML-KEM + SP 800-227 / X-Wing hybrid KEM + AES-256-GCM-SIV / XChaCha20-Poly1305 / Ascon-AEAD128**, **ML-DSA**, **SLH-DSA**) from clearly labeled educational/research trackers (**HQC** backup KEM draft, **FIPS 206 FN-DSA**, NIST IR 8610 Round 3 candidates), citing the July 2026 `HAWK` withdrawal as explicit evidence against shipping unfinalized algorithms for real data protection.
   - Expose interactive inspection of KEM encapsulation/decapsulation, hybrid combiners, nonce-misuse-resistant AEAD, Merkle proof concepts, and signature tamper checks across CLI, TUI, and native desktop clients using independent official known-answer vectors.
   - Evaluate optional encrypted exports / backup bundles / whole-library encryption (D-23) using nonce-misuse-resistant AEAD (`AES-256-GCM-SIV`) + hybrid PQ key wrapping (`X25519 + ML-KEM-768`) with full key-recovery, unattended-restart, and streaming-chunk verification designs before implementation.
