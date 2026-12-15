# Decision 0137: Cross-platform native containment, OS worker network sandboxing, RFC 10024 hybrid TLS, and PQ-agile signed release packaging

Date: 2026-12-15
Status: Accepted (Wave 11, Stage 7 platform and distribution gates, Issue #61)

## Context

Wave 10 landed the Stage 7 release foundation (Operations 38 through 41, Decisions 0134 through 0136) and updated the post-quantum cryptography baseline in [Research 52](../../research/52-post-quantum-and-modern-encryption-2026.md). Four platform and distribution gates remained open for Wave 11:

1. Outbound HTTPS acquisition in `sigy-service::sources::http::HttpAcquirer` relied on `reqwest`'s implicit default `rustls` TLS configuration without explicitly pinning `aws-lc-rs`, verifying that RFC 10024 `X25519MLKEM768` (`0x11EC`) leads key exchange, or testing both hybrid PQ and classical `X25519` loopback handshakes.
2. Verified release updates (`sigy update --release`, Issue #61, Decision 0136) checked `SHA256SUMS` digests only, without cryptographic signature verification over `SHA256SUMS`, without post-quantum signature agility, without hardened `.zip`/`.tar.gz` binary extraction, and without a reproducible release packaging workflow.
3. macOS had neither native worker containment nor bounded CoreAudio output helper parity (`cpal` was gated to Windows only, and `processkit::ProcessGroup::with_options` failed closed whenever resource limits were requested on macOS).
4. Local analysis workers (`whisper.cpp`, `llama.cpp`), media decoders (`FFmpeg`), and client-local audio helpers lacked a unified OS-level network sandboxing seam and an honest `sigy doctor` report separating active kernel network isolation from hosts where only resource bounds exist.

## Decisions

### 1. Explicit RFC 10024 `X25519MLKEM768` hybrid TLS 1.3 on `HttpAcquirer`

- `sigy-service::sources::http::tls` constructs the shared `rustls::ClientConfig` explicitly using `rustls::crypto::aws_lc_rs::default_provider()` with the workspace `rustls` feature `prefer-post-quantum` enabled.
- Construction fails closed if `NamedGroup::X25519MLKEM768` is not the first offered key-exchange group.
- Offline trust anchors come strictly from `webpki-root-certs` (no platform AIA or OCSP fetches), ALPN is fixed to `http/1.1`, and classical `X25519` remains enabled for interoperability with classical-only broadcasters.
- `crates/sigy-service/tests/http_acquisition.rs` proves both `NamedGroup::X25519MLKEM768` negotiation and classical `NamedGroup::X25519` fallback over live loopback TLS 1.3 connections, wired into Windows, Ubuntu 26.04, and macOS CI.

### 2. PQ-agile release manifest signatures (`sigy-release-sig-v1`), hardened archive extraction, and release packaging

- `sigy update --release` requires a detached `SHA256SUMS.sig.json` asset alongside `SHA256SUMS` and the platform archive (`sigy-<version>-<triple>.{zip,tar.gz}`). Releases missing `SHA256SUMS.sig.json` or carrying a `-dev` / `-dev.*` tag classify as source-only checkpoints.
- `crates/sigy/src/update/release/signature.rs` verifies the canonical domain-separated payload `"sigy-release-sig-v1\n<release_tag>\n<manifest_sha256>\n"` using:
  - classical `ed25519` (`aws-lc-rs`), paired with
  - NIST post-quantum signatures: FIPS 204 `ml-dsa-65` and `ml-dsa-87` (`aws-lc-rs`) and conservative hash-based FIPS 205 `slh-dsa-sha2-128s` (pure-Rust `slh-dsa`).
- `ReleaseTrustPolicy` enforces hybrid verification (at least one valid trusted classical signature AND at least one valid trusted post-quantum signature from distinct non-revoked keys), rejecting duplicate `key_id` entries, algorithm mismatches, forged signatures on trusted keys, revoked keys, classical-only downgrades, mismatched tags, and tampered `SHA256SUMS`.
- `ReleaseTrustPolicy::production()` ships with an empty enrolled key list until Stage 7 exits and offline signing keys are enrolled, failing closed before fetching any binary asset.
- `crates/sigy/src/update/release/archive.rs` extracts the single `sigy` / `sigy.exe` binary from verified `.tar.gz` or `.zip` archives with zero `unsafe`, rejecting compressed archives over 64 MiB, extracted binaries over 128 MiB, more than 16 entries, path traversal (`..`, absolute paths, backslashes, control characters), symlinks, hardlinks, device nodes, encrypted or ZIP64 entries, streaming data descriptors, duplicate target binaries, and CRC-32 / gzip trailer mismatches.
- `.github/workflows/release.yml` builds reproducible Windows `.zip`, Linux `.tar.gz`, and macOS `.tar.gz` staging archives plus self-checked `SHA256SUMS` for offline hybrid signing, and explicitly refuses binary packaging for source-only `v*-dev*` checkpoints.

### 3. macOS native Seatbelt + process-group containment and CoreAudio bounded output helper parity

- `sigy-service::native_macos` builds strict Darwin Seatbelt Profile Language (SBPL) policies unconditionally asserting `(deny network*)`, `(deny file-write*)` outside `/dev/null` and an explicitly canonicalized task scratch directory, and `(deny process-fork)` for single-process workers, launched without a shell via `/usr/bin/sandbox-exec -p <sbpl> -- <program> <args...>`.
- On macOS, `execution::local::contained` preflight-verifies `/usr/bin/sandbox-exec` (fail-closed if unavailable) and pairs it with `processkit::ProcessGroup::with_options(ProcessGroupOptions::default())` (`killpg` teardown and Darwin `proc_pidinfo` start-time identity verification against PID reuse).
- `worker_observations` continues to record `mechanism = "process_group"` with `NULL` `peak_memory_bytes` and `cpu_time_us` on macOS (preserving schema v59 compatibility and honest reporting: whole-tree kernel RSS and CPU accounting remain Windows Job Object and delegated Linux cgroup v2 capabilities).
- `crates/sigy` enables `cpal` on macOS alongside Windows (`#[cfg(any(windows, target_os = "macos"))]`), running the bounded `--internal-audio-output-v1` helper inside `NativeAudioGroup` and macOS Seatbelt `(deny network*)` + `(deny file-write*)`. Physical macOS speaker audibility remains unverified (`audibility_proven: false`) until measured on real audio hardware.

### 4. Unified OS-level worker network sandboxing seam and `sigy doctor` reporting

- `sigy-service::execution::sandbox` wraps every local analysis worker (`asr`, `translate`, `plan`), media decoder (`recordings::decoder`, `decoder::pcm`), and bounded audio output helper (`audio::play::start_output`):
  - **macOS:** Darwin Seatbelt `(deny network*)` + restricted `(deny file-write*)` via `/usr/bin/sandbox-exec` (`macos_seatbelt`).
  - **Linux:** runtime-probed unprivileged user+network namespace via `/usr/bin/unshare --user --net --map-current-user` (falling back to `--map-root-user`) when host kernel/AppArmor policy allows it (`linux_user_netns`), and truthful `Unavailable` reporting when host policy blocks unprivileged user namespaces.
  - **Windows:** truthful `Unavailable` reporting because Windows Job Objects bound memory, CPU, and process count without a kernel network sandbox under `unsafe_code = "forbid"`.
- Setting `SIGY_REQUIRE_NETWORK_SANDBOX=1` fails closed whenever kernel network isolation is unavailable.
- `sigy doctor` adds a read-only `worker_network_sandbox` check (labeled `Network sandbox` in human output), reporting `Ok` only when kernel zero-egress is actively proven (`macos_seatbelt` or `linux_user_netns`) and `Attention` (never falsely `Ok`) when unavailable.

## Remaining explicit limits

- Whole-tree kernel RSS and CPU accounting on macOS remain unavailable in `processkit 3.3.4`; macOS `decoder_containment` states this explicitly.
- Windows and AppArmor-restricted Linux hosts (`kernel.apparmor_restrict_unprivileged_userns = 1`) still rely on offline worker flags (`--offline`, `-protocol_whitelist`) plus resource containment rather than kernel network namespaces unless run inside an isolated container/VM; `worker_network_sandbox` reports this honestly as `Attention`.
- Production release signing keys are not yet enrolled in `ReleaseTrustPolicy::production()`; no binary release is distributed until Stage 7 exits.
- Language quality (`fr-CA`, `nv`, `tlh`, broadcast, holdout) and physical power-loss / hardware audibility qualification remain separate gates.
