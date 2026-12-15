# Decision 0136: Verified release-update architecture and Stage 7 binary-distribution gate (Issue #61)

Date: 2026-12-15
Status: Accepted (Wave 10; Operation 41, Issue #61 foundation)

## Context

`sigy update` originally supported only source-checkout updates (`git fetch main` + frozen local clone + `cargo install --path crates/sigy --locked --force`; [Decision 0086](0086-source-update-publication.md)). Preparing for Stage 7 release distribution (Issue #61) requires a verifiable release-update foundation that:

1. Detects how `sigy` was installed (`source_checkout`, `packaged_binary`, or `package_manager`) so package-manager installations are never mutated in place and source checkouts stay honest about their build origin.
2. Parses GitHub Releases metadata and compares the latest qualified release against the installed version while strictly separating source-only development checkpoints (`v0.1.0-dev.*` or releases without platform binary + `SHA256SUMS` assets) from qualified binary releases.
3. Fetches release metadata, checksum manifests, and release assets strictly on user invocation, with zero telemetry, zero automatic background polling, and direct-connection-only HTTP (`no_proxy()`, per [Decision 0135](0135-direct-connection-network-routing.md)).
4. Verifies SHA-256 digests against `SHA256SUMS` before staging or modifying any installed file, displays the release notes URL, and requires explicit user confirmation (or `--yes`) so refusal or verification failure leaves the existing installation untouched.

## Decision

1. **Preserve existing source-checkout `sigy update` and add explicit `--release` mode.**
   - `sigy update`, `sigy update --check`, and `sigy update --status` keep their exact [Decision 0086](0086-source-update-publication.md) source-checkout contract unchanged.
   - `sigy update --release` inspects the GitHub Releases API (`https://api.github.com/repos/blisspixel/sigy/releases/latest`) on explicit user command only.
   - `sigy update --release --check` checks release status without downloading binary payloads or modifying the install.
   - `sigy update --release --yes` skips the interactive confirmation prompt for scripted/CI usage (conflicts with `--check` and `--status`).
   - `--status` conflicts with `--check`, `--release`, and `--yes`.
2. **Install-mode detection (`InstallMode`).**
   - `PackageManager`: detected when the running executable lives under package-manager-managed prefixes (such as `/Cellar/`, `/homebrew/`, `/usr/bin`, `/usr/sbin`, `/nix/store/`, `/snap/`, `\winget\`, `\scoop\`, or `\chocolatey\`). `sigy update --release` refuses in-place replacement and directs the user to upgrade through their package manager.
   - `SourceCheckout`: detected when the binary carries an embedded `SIGY_GIT_COMMIT` build stamp, resides in a Cargo `target/` build tree inside a repository checkout, or resides in `<CARGO_HOME>/bin` alongside a recorded `installed-commit` marker.
   - `PackagedBinary`: standalone executable outside package-manager prefixes and source-checkout indicators.
3. **Stage 7 binary-distribution gate and source-only checkpoint handling.**
   - Development checkpoint tags (`v0.1.0-dev.*`) and any GitHub release marked `prerelease: true` without both a matching platform target asset and a `SHA256SUMS` manifest are classified as `SourceOnlyCheckpoint`.
   - When the latest release is a `SourceOnlyCheckpoint`, `sigy update --release` never attempts to download or synthesize a binary. Under `--check` it reports an honest `source_only_checkpoint` status with the release-notes URL and notes that source builds use `sigy update`; without `--check` it refuses installation and leaves the install untouched.
   - Production binary archives will be attached to GitHub Releases only after Stage 7 release qualification exits on each declared platform profile.
4. **Shared direct-connection HTTP transport (`HttpAcquirer::fetch_bounded`).**
   - All HTTP requests in `crates/sigy/src/update/release.rs` execute through `sigy-service::sources::http::HttpAcquirer::fetch_bounded`, reusing the single workspace HTTP boundary:
     - `reqwest::Client::builder().no_proxy()` (inherited `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, and lowercase variants stay ignored per [Decision 0135](0135-direct-connection-network-routing.md)),
     - offline WebPKI roots (`webpki-root-certs`),
     - checked DNS resolution (`CheckedResolver`),
     - explicit byte and deadline caps (512 KiB / 15 s for release JSON, 64 KiB / 15 s for `SHA256SUMS`, 64 MiB / 60 s for release asset bytes),
     - `identity` transfer encoding (no decompression bombs),
     - no retries, no cookies, no telemetry headers, and no authentication forwarding across redirects.
5. **SHA-256 verification and confirmation before any file mutation.**
   - `parse_sha256sums` enforces strict `<64-hex>  <filename>` / `<64-hex> *<filename>` parsing, rejects path separators or `..` traversal in filenames, rejects duplicate conflicting entries, and rejects empty manifests.
   - `verify_asset_sha256` hashes downloaded bytes in memory and compares against the manifest digest before writing anything to the install destination. Any mismatch fails closed immediately and leaves the target installation untouched.
   - Interactive installs display the installed version, latest release tag, release-notes URL, and asset filename and require explicit `y`/`yes` input unless `--yes` is supplied. Declining, empty input, or non-interactive EOF cancels cleanly with the install untouched.
   - Verified installs write through a unique sibling temporary file with `sync_all()`, verify the written file's SHA-256 digest, and atomically publish into place (with Unix parent-directory sync via `File::open(parent)?.sync_all()`).

## Consequences and limits

- Zero new Cargo dependencies are introduced; `crates/sigy/src/update/release.rs` reuses workspace `sha2`, `serde_json`, `tokio`, and `sigy-service::sources::http::HttpAcquirer`.
- Offline and loopback HTTP unit tests prove already-current, update-available, check-only, source-only-checkpoint status/refusal, checksum-mismatch refusal (sentinel install untouched), user-cancel refusal (sentinel install untouched), inherited-proxy isolation, and all three install-mode classifications.
- Cryptographic signature verification (for example Sigstore/cosign or minisign over `SHA256SUMS`) and archive extraction of platform bundles remain Stage 7 distribution prerequisites before qualified binary releases are published.
