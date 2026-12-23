# Decision 0150: Stage 11 offline workbench and Stage 12 modern/PQC cryptography demonstrations

Date: 2026-12-23
Status: Accepted (implemented in Wave 18C)
Amends: [Decision 0002](0002-local-controller.md) (`MAX_REQUEST_BYTES`), [Decision 0149](0149-news-integration-music-and-receive-only-signals.md) catalog schema v65 and IPC v69
Builds on: [Decision 0021](0021-agent-plugin.md), [Decision 0137](0137-cross-platform-containment-sandboxing-and-pq-releases.md), [Learning experiences](../design/learning-experiences.md), [Signal extensions and workbench plan](../planning/08-signal-extensions-and-workbench.md), [Research 43](../research/43-historical-and-modern-learning.md), [Research 52](../research/52-post-quantum-and-modern-encryption-2026.md)

## Context

Completing Wave 18 requires Stage 11 (Morse timing, historical Enigma modeling, hidden-answer challenge isolation, editable local guidance, and offline lessons) and Stage 12 (modern AEAD and NIST post-quantum key encapsulation, hybrid KEM envelopes, and signatures) across `sigy-service`, `sigy-client`, `sigy`, and read-only MCP `2026-07-28` without adding new external dependencies (`Cargo.lock` adds only workspace-existing `aws-lc-rs = "1.20.0"` and `slh-dsa = "0.2.0"` to `sigy-service`), without opening arbitrary modern traffic decryption, and without widening paid, network, or RF authority.

During Stage 12 end-to-end IPC verification, pure-Rust `SLH-DSA-SHA2-128s` signing in unoptimized debug builds took ~13.5 seconds (> `5s` `REQUEST_TIMEOUT`), while fast-signing `SLH-DSA-SHA2-128f` signatures measure `17,088` bytes (`34,176` hex characters in `VerifyDemo`), exceeding the prior `16 KiB` `MAX_REQUEST_BYTES` frame cap from [Decision 0002](0002-local-controller.md).

## Decision

1. **Schema v66 (`066-workbench-and-crypto.sql`, `storage::{workbench, crypto}`) and IPC v70 (`control`, `sigy-client`).**
   - Advances `SCHEMA_VERSION` to `66` with six `STRICT` tables: `workbench_guidance` (US default row; locally editable without inferring IP/GPS location or granting legal authority), `workbench_challenges` (public ciphertext/domain/released cribs), `workbench_challenge_solutions` (isolated answer table excluded from public reads and bounded crib searches), `workbench_attempts` (bounded `1..=17576` candidate runs and explicit budget exhaustion/stopping reasons), `crypto_keys` (`demo_isolated` scope, public key hex and SHA-256 fingerprint, redacted `secret_blob` never returned by CLI, IPC, or MCP), `crypto_nonce_registry` (composite PK persisting every non-misuse-resistant nonce used per key across restarts), and append-only trigger-guarded `crypto_envelopes`.
   - Advances `PROTOCOL_VERSION` to `70`, adding `WorkbenchOperation` and `CryptoOperation` variants and boxed `Snapshot::{workbench, crypto}`, preserving zero mutation entries in `publication_log` on read-only operations, and extending `sigy-client` and read-only Explorer fences (`explorer::client`).
   - Amends [Decision 0002](0002-local-controller.md) by raising `MAX_REQUEST_BYTES` from `16 * 1024` (`16 KiB`) to `64 * 1024` (`64 KiB`) so `SLH-DSA-SHA2-128f` `VerifyDemo` hex requests pass inline over local IPC, while keeping `MAX_RESPONSE_BYTES = 256 * 1024`, `MAX_CLIENTS = 32`, and `REQUEST_TIMEOUT = 5s` unchanged.

2. **Stage 11 offline workbench (`sigy-service::workbench`, `sigy workbench`).**
   - Implements ITU-R M.1677-1 Morse encode and timing-pair decode (`5..=60` WPM), surfacing ambiguous marks/gaps explicitly as `?` with `uncertain_count`.
   - Implements Enigma `EnigmaI`, `EnigmaM3`, and `EnigmaM4` (including authentic middle-rotor double-stepping, dual-notch naval wheels `VI..=VIII`, stationary Greek wheels `Beta`/`Gamma` paired with `UkwBThin`/`UkwCThin`, and full forward/reflector/reverse/plugboard traces).
   - Separates withheld solutions from solver reads in `challenge-create`, `challenges`, bounded unknown-key crib `attempt` (`1..=17,576` windows), and explicit `reveal`, alongside six built-in offline learning lessons (`workbench lessons`).

3. **Stage 12 modern AEAD and post-quantum demonstration workbench (`sigy-service::crypto`, `sigy crypto`).**
   - Operational profiles backed by `aws-lc-rs 1.20.0` and `slh-dsa 0.2.0` (`operational_allowed = true`): `aes-256-gcm-siv` (RFC 8452, nonce-misuse resistant), `aes-256-gcm` (NIST SP 800-38D) and `chacha20-poly1305` (RFC 8439) with strict cross-restart nonce uniqueness enforced in SQLite, `ml-kem-768` and `ml-kem-1024` (NIST FIPS 203 with implicit rejection), `x25519-ml-kem-768-hkdf-sha256-aes-256-gcm-siv` (NIST SP 800-227 domain-separated hybrid KEM + HKDF-SHA256 + AES-256-GCM-SIV), `ed25519` (RFC 8032), `ml-dsa-65` and `ml-dsa-87` (NIST FIPS 204), `slh-dsa-sha2-128f` (NIST FIPS 205 fast interactive signing), and `slh-dsa-sha2-128s` (NIST FIPS 205 small signature matching `sigy-release-sig-v1`, noted as slower when signing in unoptimized builds).
   - Fail-closed `ResearchTrackerOnly` entries (`hqc-draft`, `fn-dsa-fips206-draft`, `nist-ir-8610-round3` noting the July 2026 `HAWK` withdrawal) remain listable in `crypto profiles` and refuse all keygen/seal/sign operations.
   - No CLI flag accepts raw secret key bytes (`--key` names a stored demonstration key handle), and envelope verification fails atomically before plaintext release on wrong AAD, tampered ciphertext/tag, or tampered KEM ciphertext.

4. **Read-only MCP exposure (`sigy mcp`).**
   - Adds only `workbench_lessons` and `crypto_algorithms` (`HINT_QUERY` read-only tools) in `crates/sigy/src/mcp/tools.rs`, keeping key generation, envelope sealing/opening, challenge answer revelation, guidance edits, signing, and raw secret material completely off MCP.

## Consequences

- Zero new packages in `Cargo.lock` and zero changes to all five standalone experiment lockfiles; external spend stays USD 0.
- `sigy workbench` and `sigy crypto` are strictly local demonstration and educational facilities: they accept no arbitrary intercepted traffic decryption keys, do not confer regulatory or radio authorization, and do not promote demonstration keys to production identity or backup encryption.
