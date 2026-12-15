# Decision 0135: Direct-connection network routing for Stage 7 (Operation 40, D-34)

Date: 2026-12-15
Status: Accepted (Wave 10; Operation 40, resolves D-34 for Stage 7 / first complete release)

## Context

Roadmap Operation 40 (Decision D-34) requires resolving network routing in writing before first-release qualification: either qualify optional user-configured proxy profiles (`docs/design/network-routing.md`, acceptance R-58) with separate proxy and target grants, explicit DNS trust, truthful versioned peer provenance, and no-direct-fallback enforcement, or formally declare that the first complete release is direct-connection-only with proxy code disabled.

Currently:
- `sigy-service::sources::http::HttpAcquirer` explicitly disables inherited environment and system proxies via `reqwest::Client::builder().no_proxy()`, uses offline WebPKI roots (`webpki-root-certs`), checks every resolved DNS address and connected peer against the source's `NetworkScope` (`CheckedResolver`), disables implicit retries (`reqwest::retry::never()`), and enforces opt-in redirects (max 3 hops, original deadline, destination checked per hop, no HTTPS downgrade, no credential forwarding; [Decision 0007](0007-authorized-redirects.md)).
- No proxy profile schema, proxy credential storage, proxy CLI/TUI, or versioned proxy-peer observation type exists.
- The verified release-update foundation ([Decision 0136](0136-verified-release-update-architecture.md)) also routes HTTP metadata and release-asset fetches through `HttpAcquirer::fetch_bounded` so update checks share the exact same `no_proxy()` direct-connection boundary.

## Decision

1. **Stage 7 / first complete release is direct-connection-only.**
   - Sigy makes direct outbound connections only, through the single shared `sigy-service::sources::http::HttpAcquirer` boundary, across directory discovery, radio and HLS audio capture, playlist resolution, podcast feeds/enclosures/transcripts, bounded source validation, and verified release-update checks.
   - Inherited environment and system proxy settings (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, lowercase variants, `NO_PROXY`, PAC, and WPAD) remain ignored and disabled (`Client::builder().no_proxy()`). Setting any of those environment variables never redirects traffic or introduces an implicit intermediary.
   - Proxy configuration flags, proxy profile storage, and proxy fallback paths remain unimplemented and disabled for the first complete release.
2. **Optional user-configured proxy profiles (R-58) are deferred post-Stage-7.**
   - Any future optional proxy capability (HTTP/HTTPS CONNECT or SOCKS5) remains governed by `docs/design/network-routing.md` and requires a dedicated post-Stage-7 wave that satisfies every R-58 gate before exposure: separate proxy and target destination grants, explicit local vs. delegated DNS mode, protected credential references, versioned peer/route provenance distinguishing proxy peer from destination peer, and strict no-direct-fallback behavior on failure or restart.
3. **OS-level user-managed VPNs.**
   - Ordinary user-managed OS VPNs that route host sockets at the operating-system network layer are compatible in principle with Sigy's direct socket model.
   - Sigy does not install, configure, select exits for, monitor, or enforce a VPN firewall, and makes no anonymity, geolocation, or universal reachability claim when a user runs an external VPN.

## Evidence

- `crates/sigy-service/tests/http_acquisition.rs::environment_proxies_cannot_redirect_an_attempt` spawns a loopback listener advertised in all six proxy environment variables (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `http_proxy`, `https_proxy`, `all_proxy`) with empty `NO_PROXY`/`no_proxy` and verifies `HttpAcquirer` completes the direct transfer with zero connections to the proxy listener.
- `crates/sigy/src/update/release.rs` tests exercise the same inherited-proxy-ignored invariant for release metadata and checksum fetches through `HttpAcquirer::fetch_bounded`, and both tests run in Windows `cargo verify` and Unix CI (`ubuntu-26.04`, `macos-latest`).

## Consequences and limits

- D-34 is formally resolved for Stage 7: no proxy code ships in the first complete release, eliminating unverified DNS-leak, proxy-bypass, and proxy-credential surfaces.
- Environments that strictly require an explicit HTTP/SOCKS5 proxy to reach public internet hosts are unsupported by Sigy's direct HTTP client until the post-Stage-7 R-58 wave is implemented and qualified.
- Note on source-checkout `sigy update` (git mode): source builds invoke the user's `git` binary against the fixed repository URL (`https://github.com/blisspixel/sigy.git`) with sanitized Git config (`GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL=/dev/null` or `NUL`); `sigy update --release` uses `HttpAcquirer` with `no_proxy()` directly.
