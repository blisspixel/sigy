# Using Sigy

This is the command reference for the current checkout. Examples use `sigy` after [installation](install.md). From the repository without installing, put `cargo run --locked -p sigy --` in front of the same arguments. Planning documents describe later behavior. A command is current only when it appears here or in `sigy --help`.

Commands use a per-user library by default. Windows and macOS use `~/.sigy/library` (`%USERPROFILE%\.sigy\library` on Windows). A new Linux library uses `$XDG_DATA_HOME/sigy/library` when that value is absolute, otherwise `$HOME/.local/share/sigy/library`. An existing `$HOME/.sigy/library` on Linux stays until `sigy init --move-xdg`. `--data-dir PATH` selects another library and works before or after a subcommand. Use a private directory outside the checkout. MCP requires an explicit `--data-dir`; help, version, updates and backup verification or restore do not need a library. `--json` emits one structured response for automation. Every argument in `--help` states its meaning, unit or accepted range. Page sizes outside the service bounds are refused before any request, for example `radio search --limit` accepts 1 to 16. Common failures add the next command: a missing recording names `sigy record list`, `service status` without a running service says so, a service-only command says to run `sigy service start`, and an unresolved `--decoder` asks for an absolute ffmpeg path. Amounts in JSON are exact decimal USD strings. Displayed origins omit paths and queries. Full URLs stay in the private catalog in plaintext. Do not put access credentials in source URLs.

Catalog schema is v64 and local IPC is v68. Stop an older service with its existing binary before replacing that binary, then start it again. `service run` keeps the controller in the foreground. `service start` detaches it from the client. `service unit` renders read-only user-level OS service templates (`systemd --user`, `launchd`, or Windows Task Scheduler) without modifying OS service managers automatically. The service holds the library lock. CLI, `sigy tui`, and `sigy-desktop` all reconnect concurrently over `sigy-client` IPC v68 while it is running.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | the command completed |
| 1 | another failure |
| 2 | usage, including an unknown command |
| 3 | the background service is unavailable |
| 4 | the service refused the job |
| 5 | a partial result |
| 130 | the command was interrupted |

A failed, refused, or partial command does not exit 0. A broken pipe while writing output can still exit 0, because the reader went away. `--json` writes the failure to stderr as one object with `error`, `code`, and `next` when a next command is known. Human text uses that same message. `sigy --help` lists the codes after the getting-started guide. Long waits do not emit a terminal progress sequence.

## Quick start

`sigy explore --country Canada --language french` picks one random cached station with coordinates. Optional `--name`, `--tag`, `--healthy` and `--favorites` combine with these filters. `--json` returns `random_station` with the eligible count and cache identity; no cursor is implied. Empty matches require an explicit directory fetch. The command never contacts or plays a station.

```text
sigy init --radio
sigy tui
```

`init` creates or reopens the library, preserves existing configuration and starts or reconnects to its service. A new library has paid processing disabled. `--radio` explicitly fetches one page of at most 100 stations; it starts no station playback, recording or inference. Add `--country Canada --tag jazz` to seed that page. Setup waits up to 15 seconds, then reports the actual state and follow-up command. Repeating the same seed reuses its request without another fetch; different resolved seeds have separate stable IDs. Unfiltered setup preserves the original `sigy-init-radio-v1` request. Use `radio refresh --wait` when you want a new page.

`sigy init` omits the directory fetch. `sigy init --no-start` only prepares local storage and never starts a service; `--no-start` conflicts with `--radio`. Starting an existing library can resume its already authorized schedules, processing and refresh policies; setup does not reset them or their spending limits. Other commands never initialize a missing library implicitly. See [first use](install.md#first-use).

## Update

```text
sigy update --check
sigy update
sigy update --status
sigy update --release --check
sigy update --release
sigy update --release --yes
```

`sigy update` fetches `main` from <https://github.com/blisspixel/sigy> and prepares a separate checkout of that exact full commit for Cargo. When GitHub CLI is logged in, Git uses that login. `--check` fetches and checks out the managed source tree, then compares the binary's embedded commit, or a legacy installed marker, with that tip without installing. It refuses a dirty or different-origin managed checkout and exits with an error when no commit is recorded or a newer commit is available.

`sigy update --release` inspects the GitHub Releases API (`https://api.github.com/repos/blisspixel/sigy/releases/latest`) directly on explicit user request, with zero telemetry and inherited proxy environment variables ignored ([Decision 0135](decisions/0135-direct-connection-network-routing.md), [Decision 0136](decisions/0136-verified-release-update-architecture.md)). It detects whether the running executable is a source checkout, a standalone packaged binary, or managed by a package manager (refusing in-place replacement for package-manager installs). Source-only development checkpoints (`v0.1.0-dev.*` or releases without matching platform archive and `SHA256SUMS` assets) report an honest `source_only_checkpoint` status with the release notes URL and never download or fabricate unqualified binaries. For qualified binary releases, `--release --check` reports availability and does not verify signatures. `--release` checks the embedded roots before install, displays the release notes URL and expected SHA-256 digest, and asks for interactive confirmation (or accepts `--yes`) before verifying SHA-256 and staging publication. Any cancellation or SHA-256 mismatch leaves the existing installation untouched.

On Windows, a hidden helper builds into a private root after this process exits, revalidates source and replaces the executable under the shared installation lock. Scheduling is not installation success. `sigy update --status` inspects the last bounded local receipt; add `--json` for structured output. It performs no fetch or build, and pending/running records do not establish helper liveness. `--status` conflicts with `--check`, `--release`, and `--yes`. Non-Windows installation remains synchronous. Let active recordings finish, then stop the service with its existing binary before replacement. See [installation and updates](install.md#updating) for failure handling and custom paths, and the [publication contract](decisions/0086-source-update-publication.md) for exact boundaries. Updates do not select a library or run `cargo verify`.

## Doctor

```text
sigy --data-dir PATH_TO_LIBRARY doctor
sigy --data-dir PATH_TO_LIBRARY doctor --strict
sigy --data-dir PATH_TO_LIBRARY doctor --export-support NEW_SUPPORT_DIRECTORY
```

`doctor` reads the local library and does not refresh, delete, or contact a network. The report starts with how many checks are blocked and how many need attention, then whether the service is running. Each check uses a short label. The state is blocked, attention, ok, or grouped as idle. A full `sigy` command follows when one would help. When you passed `--data-dir`, that command includes it. JSON keeps the stored check names, byte counts, and money. Blocked means a configured check is unusable, and the process exits with an error. `--strict` also exits with an error when any check needs attention.

An empty station cache, a cached station older than 24 hours, or a cached station with no observation time is attention. Those stations stay searchable. Favorites stay. Doctor also runs SQLite `quick_check` and does not print the engine's own error text. A refresh merges one page and does not delete unseen stations. The report suggests `sigy radio search --fetch`. Sigy generates the fetch id. A running fetch is `sigy radio refresh-status` plus that id. Podcast snapshots older than 24 hours are attention and are not downloaded by that suggestion. A missing decoder is attention until recording is required. A configured decoder path that is not a file is blocked, and recording refuses to start. Doctor also reports the pace of completed recognition on this library, or that the pace is unmeasured. That check stays ok. It is the wall time of those jobs per second of retained audio. The same pace is the delay that keeps a monitored recognition job live after its last seal. The check also reports the wall time of queued recognition audio at that pace. That figure is the processing time of audio already waiting on this library. A running or stopping recognition job is counted on its own. The check does not admit work. It also reports recognition worker cost from the snapshot that proved each recognition group empty: the highest job-object peak committed memory and the CPU sum on this library, or that the cost is unmeasured. Groups without job-object accounting stay out of that figure. The figure is not a host budget. It also compares the retained audio of admitted recognition jobs with the busy time of completed recognition. The sentence says whether admissions brought more, the same, or less audio per wall millisecond, or that the comparison is unmeasured. It is not a clock time for an empty queue and it is not a host budget.

Doctor also probes an empty native decoder group without starting a child. `decoder_containment` is blocked when the requested process, memory and CPU limits cannot be enforced. The underlying platform reason remains visible. Linux requires the delegated systemd user-unit adapter; `service start` prepares its control/worker topology on an eligible user session. macOS uses Seatbelt (`/usr/bin/sandbox-exec`) plus process-group teardown ([Decision 0137](decisions/0137-cross-platform-containment-sandboxing-and-pq-releases.md)), while whole-tree RSS/CPU accounting stays Windows/Linux-only. `worker_network_sandbox` reports whether OS kernel network isolation (`macos_seatbelt` or `linux_user_netns`) is active (`ok`) or unavailable (`attention`; set `SIGY_REQUIRE_NETWORK_SANDBOX=1` to fail closed). New live-listen and recording admissions check containment before station contact or recording reservation. An accepted empty group proves limit admission only, not an audio device, decoder or platform qualification. See [platform limits](install.md#platform-limits).

Additional doctor checks cover recognizer language evidence settlement ([Decision 0127](decisions/0127-recognition-evidence-settlement.md), surfacing missing or failed recognizer evidence as `attention` on `recognition`), the durable aggregate host resource envelope (`host_resources`, reporting active and `recovery_held` claims per [Decision 0129](decisions/0129-aggregate-host-resource-envelope.md)), and the private local diagnostics ring (`diagnostics`, returning `ok` or `attention`, never `blocked`, per [Decision 0133](decisions/0133-local-task-planner-report-bundles-and-diagnostics.md)). `--export-support NEW_SUPPORT_DIRECTORY` writes a redacted local `sigy-support-bundle-v1` snapshot into a fresh directory with zero network egress (the same export as `sigy diagnostics export`); stop the service first because export opens the library lock.

## Library and budget

```text
sigy --data-dir PATH_TO_LIBRARY library init
sigy --data-dir PATH_TO_LIBRARY library status
sigy --data-dir PATH_TO_LIBRARY library storage-status
sigy --data-dir PATH_TO_LIBRARY library storage-add vol2 --kind local_volume --root PATH_TO_VOLUME
sigy --data-dir PATH_TO_LIBRARY library projection-status
sigy --data-dir PATH_TO_LIBRARY library projection-sync --max-docs 256
sigy --data-dir PATH_TO_LIBRARY budget show
```

`library init` creates the catalog with paid processing disabled. `library storage-status` reports catalog/media placement, registered stores, mount health, and temporary move reservations without walking media files. `library storage-add` registers an existing `local_volume` or `nas_profile` root directory with a `.sigy-media-store` ownership marker (missing directories are never auto-created). `library projection-status` and `projection-sync` inspect and incrementally advance the versioned multilingual lexical search projection (`unicode-trigram-lower-v1`) over `publication_log` watermarks. Offline `library move-media KEY --to STORE_ID` and `library reconcile-moves` relocate retained objects or settle interrupted moves while holding the exclusive library lock (stop the service first; [Decision 0145](decisions/0145-storage-placement-lexical-projections-and-term-recall.md)). `budget set` can store a finite limit. It does not configure or call a provider. Paid processing: unavailable.

### Backup and restore

```text
sigy --data-dir PATH_TO_LIBRARY service stop
sigy --data-dir PATH_TO_LIBRARY library backup NEW_BACKUP_DIRECTORY
sigy library verify-backup BACKUP_DIRECTORY
sigy library restore BACKUP_DIRECTORY --into NEW_LIBRARY_DIRECTORY
sigy --data-dir NEW_LIBRARY_DIRECTORY dvr status
sigy --data-dir NEW_LIBRARY_DIRECTORY dvr set-decoder ABSOLUTE_PATH_TO_FFMPEG
sigy --data-dir NEW_LIBRARY_DIRECTORY doctor
```

Restore clears the saved executable path because the destination may be a different machine. Inspect the restored policy, then choose a trusted local FFmpeg file with **set-decoder**. This changes only the executable path. The quota, retention period, free-space reserve and existing charges stay intact. The command checks for a file. It does not download or start FFmpeg. Use **configure** only when setting the whole policy, since omitted limits take their defaults.

A backup copies the catalog and every retained recording into a new directory with a manifest of sizes and SHA-256 hashes. Stop the service first; a backup refuses a library the service holds. `verify-backup` checks every file against the manifest. `restore` verifies the backup, builds the new library beside the destination, checks that every recording the catalog needs is present, and only then moves it into place, so a failed restore leaves nothing behind. On its next start, the service applies each job's recovery rules. Tracked native withdrawal without committed completion remains cancelling and holds its protected resources and new native claims; it is not treated as proven interrupted cleanup. Backups are not encrypted and hashes are not signatures; store them somewhere you trust. See [backup and restore](decisions/0045-library-backup-and-restore.md).

After starting the restored service, compare a saved finding with the original library. Use `sigy --data-dir NEW_LIBRARY_DIRECTORY listen finding MONITOR FINDING --request restore-check --destination null` to check decoding silently. A reused request ID returns its old receipt. Use a fresh ID for a new listen.

## Service

```text
sigy --data-dir PATH_TO_LIBRARY service start
sigy --data-dir PATH_TO_LIBRARY service status
sigy --data-dir PATH_TO_LIBRARY service stop
sigy --data-dir PATH_TO_LIBRARY service unit --platform linux --host-profile small_server_arm64 --media-store-root /mnt/media --scratch-dir /var/tmp/sigy --memory-max-mib 1024
sigy --data-dir PATH_TO_LIBRARY service unit --platform macos
sigy --data-dir PATH_TO_LIBRARY service unit --platform windows --json
```

The strict remote setting requires hybrid key agreement. Certificate authentication is a separate property, reported independently in `NegotiatedTlsInfo::peer_auth`. The default [loopback fixtures](../crates/sigy-service/tests/fixtures/mtls/README.md) use ECDSA P-256 with SHA-256 for the root and both leaf certificates, with no intermediate (`PeerAuthProfile::ClassicalVerified`). In [remote configuration](../crates/sigy-service/src/remote_tls.rs), `provider_capabilities()` reports the exact pinned provider posture (`rustls` + `rustls-webpki` + non-FIPS `aws-lc-rs`): TLS 1.3 hybrid key exchange supports both default strict `X25519MLKEM768` and opt-in `secp384r1MLKEM1024` (`KeyExchangePolicy`), and native X.509/TLS 1.3 signature verification supports FIPS 204 `ML-DSA-44`/`ML-DSA-65`/`ML-DSA-87` alongside classical algorithms, while RFC 10073 composite signatures and FIPS 205 `SLH-DSA` X.509 signatures are unsupported natively and fail closed. `PeerAuthProfile::PqAuthRequired` enforces fail-closed `ML-DSA-65`/`ML-DSA-87` leaf-and-chain signatures, TLS 1.3 proof of possession, validity windows, CRL checks, and serial deny-lists while refusing classical-only and mixed chains; `PeerAuthProfile::Rfc10073CompositeRequired` fails closed with an unsupported-provider error. Offline and loopback qualification cover these paths, while upstream RFC 10073 composite interoperability and operational remote PKI deployment remain open ([#101](https://github.com/blisspixel/sigy/issues/101)).

`service run` is the foreground form of the same controller (local IPC only by default with zero TCP listeners). Pass `--remote-bind IP:PORT --tls-cert PATH --tls-key PATH --tls-client-ca PATH` on `service run` to opt into authenticated TLS 1.3 + RFC 10024 `X25519MLKEM768` mTLS remote control for `sigy-client` (`--allow-classical-tls` allows classical `X25519` fallback explicitly; [Decision 0147](decisions/0147-pq-mtls-worker-leases-memo-and-conformance.md)). Shutdown lets admitted changes finish. Client exit does not stop the service. `service unit` renders a deterministic, shell-free user-level `systemd --user`, macOS `launchd` LaunchAgent, or Windows Task Scheduler XML definition with explicit `--data-dir` for manual operator installation; optional `--host-profile` (`desktop_local`, `small_server_arm64`, `dedicated_storage_host`), `--media-store-root`, `--scratch-dir`, and `--memory-max-mib` annotate bounded volumes and default memory ceilings without altering system service managers or establishing physical hardware endurance ([Decision 0141](decisions/0141-desktop-workspace-parity-and-service-lifecycle.md), [Decision 0146](decisions/0146-knowledge-memory-context-okf-and-host-profiles.md)).

## Workers

```text
sigy --data-dir PATH_TO_LIBRARY worker status
sigy --data-dir PATH_TO_LIBRARY worker list
sigy --data-dir PATH_TO_LIBRARY worker register gpu-node-1 --class remote_mtls --device radeon-780m --profile turbo --max-leases 2
sigy --data-dir PATH_TO_LIBRARY worker set-state gpu-node-1 draining
sigy --data-dir PATH_TO_LIBRARY worker reap-expired
sigy --data-dir PATH_TO_LIBRARY worker memo-stats
sigy --data-dir PATH_TO_LIBRARY worker memo-clear
sigy worker render-container --image ghcr.io/sigy/worker@sha256:DIGEST --task job-1 --spec-sha256 DIGEST --workspace /tmp/sigy-w1 --k8s
```

`worker` manages generation-fenced execution worker registrations (`local_process`, `remote_mtls`, `rootless_container`, `k8s_job`), lease expiration reaping (`orphaned` paid leases retain `uncertain_liability` without auto-requeue), and the bounded `16,384`-entry exact translation memo cache (`reused: true` on hits). `worker render-container` runs completely offline without opening a catalog and emits digest-pinned, network-disabled (`--network none`, `--cap-drop=ALL`, `backoffLimit: 0`, `sigy.dev/network-egress: "deny-default"`) rootless Podman argv or Kubernetes Job YAML specs. Workers never receive source URLs, secrets, or SQLite catalog handles, and real external PostgreSQL/S3 backends and `#86` model benchmarks remain separate gates ([Decision 0147](decisions/0147-pq-mtls-worker-leases-memo-and-conformance.md)).

## Native Desktop (`sigy-desktop`)

```text
cargo build --locked -p sigy
cargo run --locked -p sigy-desktop -- --data-dir PATH_TO_LIBRARY --theme system
```

`sigy-desktop` is a pure-Rust native macOS, Linux, and Windows GUI (`eframe` / `egui` 0.38.1, zero web or WebView wrappers) that reads its catalog through `sigy-client` IPC v73 with zero direct SQLite handles so it runs simultaneously alongside `sigy` CLI and `sigy tui` against one persistent `sigy-service` ([Decision 0140](decisions/0140-native-desktop-workstation-shell.md), [Decision 0141](decisions/0141-desktop-workspace-parity-and-service-lifecycle.md), [Decision 0144](decisions/0144-publication-log-and-design-pass.md)).

### Appearance

Use `--theme system|light|dark|hc-light|hc-dark` at launch. Open **Theme** or press `T` to cycle through System, Light, Dark, HC Light and HC Dark. System follows the OS hint and falls back to Dark when unavailable, including on Linux with the current window backend. The default Graphite palette uses warm white in light mode and charcoal in dark mode. The palette picker also offers Carmine, Sienna, Grove, Violet, Copper and Rose. The high contrast palettes keep their own colors.

For a custom accent, pass a light-mode RGB color followed by a dark-mode RGB color. Both must contrast at least 4.5 to 1 with the corresponding surfaces and button text. A custom pair stays in the Theme menu for the session. Launch flags set the initial choices each time.

```text
sigy-desktop --theme system --accent 5634bd,bba6ff
sigy-desktop --theme light --accent copper
```

The desktop remembers appearance changes in `desktop-appearance` in Sigy’s user state directory, separate from the library. Only the mode and accent pair are stored. Missing or invalid files fall back to System and Graphite. A launch flag temporarily overrides that setting. Changing the other setting in the window leaves the override temporary. Choose **Theme** then **Save current appearance** to remember both, including a custom pair supplied at launch. System saves the preference to follow future OS changes. A fixed high contrast mode preserves your regular colors for when you switch back.

### Color combinations

The desktop adapts three combinations from [Sanzo Wada’s color studies](https://en.seigensha.com/books/978-4-86152-772-2/) for screen contrast. The hues and brightness vary with the appearance mode. The previews show the same seven synthetic stations.

| Launch option | Color reference | Native preview |
| --- | --- | --- |
| `--accent carmine` | [I-122](https://www.haishokusokan.com/palettes/122), carmine, cream and green | [Light](images/desktop-carmine.png) |
| `--accent sienna` | [I-269](https://www.haishokusokan.com/palettes/269), sienna, red lake, violet and black | [Dark](images/desktop-sienna.png) |
| `--accent grove` | [I-005](https://www.haishokusokan.com/palettes/5), green and blue | [Dark](images/desktop-grove.png) |

### World display

Press **F10** or choose **Display** then **World display** to fill a monitor. Launch directly with `sigy-desktop --display`. The [news wall](images/desktop-outlets.png) follows World Desk. It tours mapped outlets in News or stations on the current radio page. It shows approximate coordinates and the three latest service event categories with their local receipt times in UTC. Service events have no geographic coordinates and do not imply activity at a highlighted station. The tour never selects a station in World Desk or starts playback. Existing audio and capture continue. Exit the display to control them.

Use **M** for the world map or [globe](images/desktop-orbit.png), **Space** to hold or resume the tour, the **Left** and **Right** arrows to step between mapped sources and **Esc** to leave. Stepping while on hold keeps the tour paused. The globe locator shows mapped sources on both sides of the world and tracks the center of the view. The sequence lists up to five stops in tour order. The UTC clock and service feed continue on hold. The wall uses a separate amber and black palette. Returning restores the workspace appearance.

Choose **Display** then **Relay simulation** in the app, or run `sigy-desktop --demo` for the [standalone simulation](images/desktop-display.png). The animation follows a fictional relay through twelve cities, drawing the active route in blue and recent paths in amber. No connection to the service, directory fetch or device playback is required. TX indicates a simulated transmission in progress. OK marks a completed simulated hop. The routes are illustrative and do not represent observed radio propagation.

### Explore a place

Start with the [Nairobi walkthrough](explore.md) to compare saved news, radio and transcript mentions. Choose **News** to add an outlet for the selected city or country. **Fetch news** requests a refresh after confirmation. **Reload library** reads the local collection. Saved outlets also load when the workspace connects. [Compare](explore.md#compare-mentions) searches news and recorded speech together.

### Find a station

Choose **World Desk** and **Radio**. Search the local directory by name or expand **Language and tags**. Type a place name and select a suggestion to set the radius. **Clear all** returns to the first page. **Fetch stations** asks before contacting the directory. Selecting a station or map pin only changes the inspection view.

Choose **Play station** and confirm to start the installed sibling `sigy listen source` player with system output. Live audio requires the matching CLI beside the desktop executable, configured FFmpeg and an available local audio device. The player receives an immutable revision ID. Closing the window or confirming **Stop session** closes its private input pipe and requests cancellation. You can change workspaces or stations without redirecting the player. To record, pick a duration and choose whether to keep the recording, then select **Record**. Check the station in the confirmation bar. **Source details** includes the stream origin and copy actions. Use **Radio DVR** to inspect recorded segments and gaps.

In [Radio DVR](images/desktop-dvr.png), click a sealed or held segment or its history timestamp. Pick 5, 15 or 30 seconds. The highlighted preview ends at the first segment boundary or gap. Check the times and confirm **Play excerpt**. Selection alone is silent. **Playhead controls** manage separate service positions, including the Space and bracket shortcuts. To stop speaker playback, use **Stop session**.

In [Reader](images/desktop-reader.png), a new archive search brings matching cues into view. Choose **Play original** on a retained hit for confirmed playback or **Open Reader** to open its revision. When a transcript and search results are available, switch between them above the reading pane. You can [copy original captions for optional external review](caption-review.md) or choose **Play original** beside a transcript or translation to hear the exact source cue. The player checks the recording again after confirmation. A cue that crosses a segment boundary or includes missing audio fails as a whole. Use **Jump to DVR** to inspect it. Both views share one player with World Desk and use the installed CLI and FFmpeg.

### Navigation

- **Workspaces (`0` to `6`):** `0` Home (guided local setup with confirmation-gated `library init`, `service start`, and directory fetch plus `Recent activity` publication card and `Mark seen`), `1` World Desk (interactive globe and flat day/night map with distinct pin shapes and legend symbols, offline 257-territory country and 2,639-place radius search), `2` Radio DVR (proportional `SEALED`/`HOLD`/`GAP`/`OPEN` spans with stripe/crosshatch/dashed non-color cues, isolated client playback transport, Operation 37 live PCM meter with `SILENT`/`OK`/`MID`/`CLIP` zone badges), `3` Reader & Diffs (side-by-side original script and chosen-target translation with cue-aligned DVR jumps, Archive literal search, Operation 46 cue diffs and dependent staleness), `4` Watch & Claims (coverage-first monitors, matches, findings, briefings, and timeline-first zero-score manual claims), `5` Tasks & Bundles (finite tasks, local planner step log, schedules, and offline `sigy-report-bundle-v1` verifier), and `6` System & Doctor (ambient tray summary, coexistence/DVR/doctor checks, Operation 47 private diagnostics tail, and read-only OS service unit generator).
- **Shortcuts:** `0`-`6` tabs (single-key shortcuts ignore input while a text box is focused), `T` cycle theme, `F` favorite or unfavorite the selected cached station, `J` and `K` select the next and previous station on this page, Page Up and Page Down move the station page, `M` toggle globe/flat map, `R` refresh all, arrow keys pan globe, `Space` pause playback, `[`/`]` seek +/-10s, `F1` toggle the keyboard help overlay, `Esc` cancel staged confirmation, close help, or dismiss the error banner. Station, library, service-start, directory-fetch, listen, and recording actions use the inline confirmation bar before touching disk, network, or audio. A favorite write restarts the station search at the first page, because the catalog revision changes and the old cursor is no longer valid. While a page is loading, the station list shows a loading sentence. A failed page change restores the cursor from before that request. A translation, dependency, coverage, match, or task-evidence failure stays on the error line instead of looking like an empty result. A non-integer revision is refused. Copy actions copy a station UUID, stream origin, recording ID, the ambient status line, or generated service-unit text, and that copy stays on this machine. Leaving `sigy-desktop` detaches only its own desktop playback sessions and leaves CLI, TUI, and service captures untouched. See [Decision 0142](decisions/0142-desktop-qol-installer-and-audit.md), [Decision 0143](decisions/0143-station-pages-installer-isolation-and-dependency-refresh.md), and [Decision 0144](decisions/0144-publication-log-and-design-pass.md).

## Sources

```text
sigy --data-dir PATH_TO_LIBRARY source add demo:v1 --name "Radio example" --url https://radio.example/audio
sigy --data-dir PATH_TO_LIBRARY source list
sigy --data-dir PATH_TO_LIBRARY source show demo:v1
sigy --data-dir PATH_TO_LIBRARY source validate check-001 --revision demo:v1 --max-kib 256 --seconds 8 --decode
sigy --data-dir PATH_TO_LIBRARY source validation-status check-001
sigy --data-dir PATH_TO_LIBRARY source repair propose repair-001 --parent demo:v1 --url https://radio.example/audio-v2 --kind validation-redirect --validation check-001
sigy --data-dir PATH_TO_LIBRARY source repair status repair-001
sigy --data-dir PATH_TO_LIBRARY source repair accept repair-001 --revision demo:v2
sigy --data-dir PATH_TO_LIBRARY source repair reject repair-001 --reason "declined"
```

Registration stores the configuration and does not contact the station. Reusing a revision key cannot change its URL, name, network permission, or redirect policy. Public-internet access is the default. `--pin-address` binds a revision to one supported IP, including a private or loopback address. Lists are paginated with `--limit` and `--after`.

`source validate` requires a running service and runs one bounded GET-only check over the shared HTTP acquirer (`--max-kib` 4 to 1024, default 256; `--seconds` 1 to 15, default 8) with zero DVR quota charge and `Verification` non-capture host headroom. Add `--decode` to verify already-fetched bytes with the configured local FFmpeg decoder over a private temporary file and pipe whitelist (FFmpeg never receives a source URL). Repeating a validation ID returns the stored observation without reconnecting. `source validation-status` inspects the recorded result, redacting full URLs to origins and HTTP hops.

`source repair` manages immutable candidate endpoint replacements without altering the parent revision, recordings, or favorites. `propose` performs no network I/O, records the candidate privately, and sets `--kind` to `directory-refresh`, `validation-redirect`, or `explicit` (default `explicit`), with optional `--station` and `--validation` provenance; `validation-redirect` checks that the candidate is permitted by the parent revision's redirect policy. `accept` registers a brand-new immutable child revision under `--revision`. `reject` closes a proposal with `--reason` without creating a child revision, and `status` inspects it. See [source authority and transport](decisions/0004-source-authority-and-http.md) and [source maintenance](decisions/0132-resolved-places-source-maintenance-and-dvr-range.md).

## Radio directory

Browse countries and territories offline before initializing a library or fetching stations:

```text
sigy radio countries
sigy radio countries Congo --locale fr
sigy --json radio countries Canada
sigy radio countries --licenses
```

The bundled CLDR 48.2.0 reference supplies 257 country/territory identities independently of cached stations. Display locales are `en`, `fr`, `es`, `ar`, `hi`, `zh`, `pt`, `sw`; other locales explicitly fall back to English, including regional tags such as `fr-CA`. Pages contain at most 16 codes, with a continuation bound to the query, requested/display locale and reference version/hash. Structured output includes reference and matched-alias provenance. Station availability remains unknown in this view; a reference entry does not imply directory coverage. `--licenses` prints the preserved legal notices.

Existing `--country` filters accept a unique reference name or a literal two-letter provider code, including an unlisted code. Names preserve accents and scripts and search aliases from all eight bundled locales. Ambiguity considers every matching identity before paging: `Congo` requires `CD` or `CG`, and a more general name can match several territories. Choose an explicit code from `radio countries` when ambiguous. See [offline country selection](decisions/0080-offline-country-reference.md).

Browse capitals and major cities offline before initializing a library or fetching stations:

```text
sigy radio places
sigy radio places Montreal --country CA --locale fr
sigy radio places --coverage
sigy radio places --licenses
sigy --data-dir PATH_TO_LIBRARY radio search --place "Montréal" --country CA --radius-km 50
sigy --data-dir PATH_TO_LIBRARY radio search --place geonames:6077243 --radius-km 100
sigy --data-dir PATH_TO_LIBRARY radio search --near 45.5017,-73.5673 --radius-km 50
```

`radio places` reads the bundled CC BY 4.0 GeoNames 2026-12-08 reference (2,639 capitals and major cities across 244 of 257 CLDR territories, matching across all eight explorer locales with pinned Unicode 17.0.0 case folding and English fallback). `--coverage` prints the per-territory coverage manifest across all 257 CLDR codes, including the 13 uncovered territories with no populated entries in `cities15000`. `--licenses` prints the unchanged CC BY 4.0 legal notice. On `radio search`, `--place` (a unique name or explicit `geonames:<id>`) or `--near LAT,LON` filters cached stations within `--radius-km` (1 to 20,000 km, default 50 km; `--radius-km` requires `--place` or `--near`, and `--place` conflicts with `--near`). Radius filtering reads the local cache only and conflicts with `--fetch`. Directory coordinates are approximate; cached stations without coordinates are excluded from radius matches and reported in `missing_coordinates_count`. See [resolved place discovery](decisions/0132-resolved-places-source-maintenance-and-dvr-range.md).

![Radio command help at the documented interface checkpoint](images/cli.png)

Start the service, then request one directory page:

```text
sigy --data-dir PATH_TO_LIBRARY radio refresh french-news-001 --language french --tag news --limit 100
sigy --data-dir PATH_TO_LIBRARY radio refresh-status french-news-001
sigy --data-dir PATH_TO_LIBRARY radio search --language french --tag news
sigy --data-dir PATH_TO_LIBRARY radio show STATION_UUID
sigy --data-dir PATH_TO_LIBRARY radio linked STATION_UUID
sigy --data-dir PATH_TO_LIBRARY radio add STATION_UUID --revision selected:v1 --redirects public
```

Wait until the refresh status is completed, then replace `STATION_UUID` with an id from search. Search supports `--name`, `--country`, `--language`, `--tag`, `--healthy`, and pagination. By default it reads only the partial local cache. A positional query, such as `radio search Québec`, means a station-name substring and conflicts with `--name`; use explicit `--tag jazz` or `--country Canada` for those fields. Language and tag match whole directory labels. Empty results print a command preserving the resolved filters and custom library path.

```text
sigy radio search Québec
sigy radio search --country Canada --tag jazz --fetch
sigy radio refresh --country CA --tag jazz --wait
```

`search --fetch` first reads the cache. When fewer than the requested 1 to 16 results exist, it explicitly requests one matching directory page of at most 100 stations and waits up to 15 seconds before rereading the cache. It conflicts with `--after` and `--favorites`. A slow refresh can still be running when the command returns; follow its printed status command. Failed/interrupted refreshes produce a nonzero exit while preserving the last usable cache. There is no fallback that silently changes a name query into a tag or country.

`radio refresh` accepts an optional request ID; omitting it generates a fresh ID. Add `--wait` to observe up to 15 seconds of progress. An explicit ID retains exact replay. New refreshes are limited to one every two seconds and one active request. Retry guidance preserves the original filter, page, mirror and pin. Inside one admitted request, transient directory transport/HTTP-server failures get at most three attempts per selected mirror, up to two discovered mirrors, with bounded jittered delays and a 25-second overall deadline. Explicit mirrors stay explicit. Content, size and policy refusals are not retried; failed receipts name the sanitized mirror origin, attempt count and failure class when a mirror was attempted. DNS discovery can fail before an attempt. Refresh and registration do not contact station streams, play audio, send a click or run analysis.

`radio search` preserves UUID order by default. Use `--order name` for the same stable name order as the terminal explorer. Names compare through pinned Unicode normalization and case folding, with UUID ties; originals retain their scripts and accents. This is deterministic ordering, not locale collation. Continue with the printed opaque `--after` cursor, the same order, filters and `--limit`. A successful refresh or actual favorite change invalidates old name cursors. Restart explicitly without `--after`; failed refresh and no-op favorite requests preserve the revision. [Ordered search](decisions/0081-ordered-station-search.md) describes the finite work and response bounds.

```text
sigy --data-dir PATH_TO_LIBRARY radio policy set french-news --language french --tag news --every-hours 24 --pages 2
sigy --data-dir PATH_TO_LIBRARY radio policy show french-news
sigy --data-dir PATH_TO_LIBRARY radio policy clear french-news
```

A saved policy fetches 1 to 4 sequential bounded pages (`--pages`, default 1) with deduplication and early stop per due slot, without pruning unseen stations or favorites. The interval is 1 to 168 hours, and the first fetch waits for that interval. The service admits the current slot. A missed slot is not backfilled. A completed, failed, or interrupted slot is not fetched again. One refresh runs at a time. Opening the command line or the list explorer does not fetch a page, probe a station stream, or send a click. A failed refresh leaves the last usable cache. Favorites stay. `sigy doctor` reports age and does not run the policy. See [directory refresh policy](decisions/0030-directory-refresh-policy.md) and [source maintenance](decisions/0132-resolved-places-source-maintenance-and-dvr-range.md).

Observation age and directory health are separate from stream compatibility. Directory languages are hints, not detected speech. No broadcast detector is implemented. See [broadcast analysis](design/broadcast-analysis.md) for the planned contract.

```text
sigy --data-dir PATH_TO_LIBRARY radio favorite STATION_UUID
sigy --data-dir PATH_TO_LIBRARY radio search --favorites --language french
sigy --data-dir PATH_TO_LIBRARY radio unfavorite STATION_UUID
```

Favorites work offline and survive catalog updates and service restarts. Removing a favorite preserves the station, registered sources, and recordings. See [favorites](decisions/0008-radio-favorites.md).

```text
sigy --data-dir PATH_TO_LIBRARY radio click heard-001 --station STATION_UUID
sigy --data-dir PATH_TO_LIBRARY radio click-status heard-001
```

A click does not play the station. The stream address in the provider response is discarded. Search, show, favorite, and refresh do not send this request. Reusing the click id does not send it again. See [directory clicks](decisions/0010-directory-clicks.md).

`radio add` stores a metadata snapshot and registers the chosen public stream as an immutable source. Use that revision with `record start --source`. `--redirects public` permits at most three redirects to checked public-internet destinations. Omit `--redirects` to deny them, or choose `same-origin` to stay within the original scheme, host, and port. HTTPS cannot downgrade to HTTP. Existing revisions keep their policy. Choose a new revision key to change it. See [directory behavior](decisions/0006-radio-discovery.md) and [redirect policy](decisions/0007-authorized-redirects.md).

`radio linked` reads up to four immutable source registrations for the exact station UUID and up to four recordings per revision. Real more markers disclose later results; this view has no pagination or total counts. Names and URLs never establish the relationship. Earlier registrations retain their own metadata after the listing changes, and current cache presence is reported separately. Each linked source also surfaces its latest local `source validate` observation separately from Radio Browser's directory check. Recording states, retention, sealed-media/release presence and gaps are catalog observations, not file-availability checks or playback grants. The command contacts no station, registers nothing and starts no audio. See [exact linked context](decisions/0085-exact-linked-station-context.md) and [source maintenance](decisions/0132-resolved-places-source-maintenance-and-dvr-range.md).

## Playlists

```text
sigy --data-dir PATH_TO_LIBRARY source playlist resolve playlist-001 --revision playlist:v1
sigy --data-dir PATH_TO_LIBRARY source playlist status playlist-001
sigy --data-dir PATH_TO_LIBRARY source playlist accept playlist-001 --index 0 --revision chosen:v1 --name "Chosen stream"
```

One request reads one playlist document, allows at most 32 entries, and does not open those entries. An HLS master playlist lists its variants and audio renditions with the declared bandwidth, codecs, and whether the declared codecs are audio only. Those are publisher claims. Nothing fetches a variant or picks one for you; prefer an audio-only variant for radio. An HLS media playlist fails the resolve and stores no candidates; record it with `record hls`. A directory HLS flag does not block a resolve. Accepting an index registers a new audio revision and does not connect. Reusing the request id does not fetch again. Reusing the same accept does not register again. Resolving or accepting a playlist does not play it. See [playlist resolution](decisions/0009-playlist-resolution.md).

## Podcasts

```text
sigy --data-dir PATH_TO_LIBRARY podcast subscribe show:v1 --url https://show.example/feed.xml
sigy --data-dir PATH_TO_LIBRARY podcast show show:v1
sigy --data-dir PATH_TO_LIBRARY podcast unsubscribe show:v1
```

The feed URL, network scope, address pin, and redirect policy are immutable. Reuse of the same id cannot change them. The default redirect policy is deny. Subscribe does not resolve DNS, download the document, register an audio source, or start a capture. Unsubscribe stops future polls and deletes nothing.

```text
sigy --data-dir PATH_TO_LIBRARY podcast refresh show:v1 --id feed:v1
sigy --data-dir PATH_TO_LIBRARY podcast refresh-status feed:v1
sigy --data-dir PATH_TO_LIBRARY podcast episodes show:v1
```

Refresh reads one RSS 2.0 or Atom document on the shared acquirer. A compressed body is at most 2 MiB, the decoded document is at most 8 MiB, and the expansion ratio is at most 16. At most 500 items are committed. Further items mark the snapshot truncated. A failed document leaves the last good snapshot. Omission from a later snapshot does not delete an episode. Transcript and chapter URLs are stored and are not fetched by refresh. A live item is counted and not opened. Episode titles are not identity. Listing episodes works offline.

```text
sigy --data-dir PATH_TO_LIBRARY podcast download show:v1 --episode EPISODE_ID --id episode:v1 --revision enc:v1
```

`EPISODE_ID` comes from `podcast episodes`. The service registers an immutable audio revision for that URL under the subscription grant, reserves 512 MiB and 30 minutes before connecting, and publishes a clean ended file. Radio attempts stay 15 minutes and 256 MiB. A declared length above 512 MiB is rejected before connect. Replay of the same recording id does not download again. Download does not fetch transcripts or chapters.

```text
sigy --data-dir PATH_TO_LIBRARY podcast text show:v1 --episode EPISODE_ID --kind transcript --index 0 --id text:v1
sigy --data-dir PATH_TO_LIBRARY podcast text-show text:v1
```

`podcast text` fetches one stored transcript or chapter document when asked. `--kind` is `transcript` or `chapters`. The result is unverified publisher text. Cue times are publisher times, not media time, and the text is not an automatic transcript. The bytes do not change the recording quota. Replay of the same id does not fetch again. HTML is rejected before connect. Nested chapter image and link URLs are not requested. Restart marks a running fetch interrupted and leaves the previous snapshot.

```text
sigy --data-dir PATH_TO_LIBRARY listen file episode:v1 --destination null
```

The episode has no live edge, so `listen source` on that revision fails before a request. Subscribe and refresh do not start playback. The tested recording stays temporary under the default 14-day and 50 GB policy, and playback does not change charged bytes.

See [subscriptions](decisions/0017-local-podcast-subscriptions.md), [RSS refresh](decisions/0018-rss-feed-refresh.md), [enclosure download](decisions/0019-episode-enclosure.md), [retained playback](decisions/0020-retained-episode-playback.md), and [publisher text](decisions/0022-publisher-text.md).

## Recording and retention

```text
sigy --data-dir PATH_TO_LIBRARY dvr configure --decoder ABSOLUTE_PATH_TO_FFMPEG --quota-gb 50 --retention-days 14
sigy --data-dir PATH_TO_LIBRARY service start
sigy --data-dir PATH_TO_LIBRARY record start morning-001 --source demo:v1 --seconds 60 --max-mib 64
sigy --data-dir PATH_TO_LIBRARY record show morning-001
sigy --data-dir PATH_TO_LIBRARY record path morning-001
sigy --data-dir PATH_TO_LIBRARY record metadata morning-001
sigy --data-dir PATH_TO_LIBRARY record keep morning-001
sigy --data-dir PATH_TO_LIBRARY dvr status
```

Pass the absolute path of the installed FFmpeg executable to `dvr configure --decoder`; `PATH` is not searched. Sigy does not download it. `dvr status` shows decimal sizes beside the exact byte counts. `record start` returns while the service continues. Poll `record show` until the attempt is completed or failed. `record path` prints a verified retained file's path. Add `--icy` only when interleaved stream titles should be stored as observations. The default is off, and those titles are not written into the audio file. See [ICY observations](decisions/0013-icy-observations.md).

```text
sigy --data-dir PATH_TO_LIBRARY record hls segment-001 --source media:v1 --seconds 60 --max-mib 64
```

`record hls` records one finite media playlist. The document must include `#EXT-X-ENDLIST`. At most 32 segments share that recording's time and byte ceiling. The service publishes one local file through the same decoder check, hash, and quota. A master playlist fails before a variant request; resolve it and accept one variant first. Encryption, a media map, a byte range, discontinuity, and partial segments are rejected. Segments may be MPEG transport streams served as `video/mp2t`, recorded with the format `mpegts`, or ADTS AAC served as `audio/aac`. The decoder receives the published file, not an `.m3u8` address. See [HLS media playlists](decisions/0012-hls-media-playlist.md).

```text
sigy --data-dir PATH_TO_LIBRARY source playlist resolve station-hls --revision station-master:v1
sigy --data-dir PATH_TO_LIBRARY source playlist status station-hls
sigy --data-dir PATH_TO_LIBRARY source playlist accept station-hls --index 1 --revision station-audio:v1 --name "Station audio"
sigy --data-dir PATH_TO_LIBRARY record hls live-001 --source station-audio:v1 --seconds 60 --max-mib 16 --live
```

`record hls --live` records a live media playlist. It starts three segments before the live edge, reloads the playlist about once per target duration and never sooner than once a second, fetches each new segment once, and appends segments in order until `--seconds`, `--max-mib`, or `record stop`. Only whole segments are published. The capture ends at the first skipped sequence, discontinuity, failed or stalled reload, failed segment, or media type change. The segments received before it are published with the end reason `stream_gap`, and the rest of the plan is a gap with that cause. The capture does not resume after a gap, and a failed reload is not retried. A live playlist without `--live` fails, and an ended playlist with `--live` fails. Live recording is tested on loopback fixtures only; no public station is qualified. See [live HLS](decisions/0042-live-hls.md).

A published finite file has a measured decoded duration and byte length. Its recording timeline can start after zero when a late start or gap precedes the audio; file-relative offsets start at that interval's origin. The requested window stays the plan. A recording that has not been published has no interval. See [measured intervals](decisions/0023-recording-intervals.md) and [protected readers](decisions/0083-protected-retained-readers.md).

```text
sigy --data-dir PATH_TO_LIBRARY record pause morning-001
```

`record pause` stops a running capture. The part of the plan with no published audio becomes a gap. A disconnect, service recovery, codec change, refused segment renewal, and a backward clock write a gap with that cause. A live HLS capture adds `sequence_skip`, `discontinuity`, and `reload_failure`. A gap is not a silence file. `listen file` refuses a seek inside a gap and plays one sealed segment, including while the capture is still running. The open tail is not readable. See [capture gaps](decisions/0026-capture-gaps.md), [segment playback](decisions/0027-segment-playback.md), and [segment retention](decisions/0028-segment-retention.md).

```text
sigy --data-dir PATH_TO_LIBRARY listen attach listener-a --recording morning-001
sigy --data-dir PATH_TO_LIBRARY listen pause listener-a
sigy --data-dir PATH_TO_LIBRARY listen seek listener-a --seek-us 200000
sigy --data-dir PATH_TO_LIBRARY listen live listener-a
sigy --data-dir PATH_TO_LIBRARY listen play listener-a --destination null
sigy --data-dir PATH_TO_LIBRARY listen detach listener-a
```

`listen pause` stores that playhead. It does not stop the capture and does not write a gap. `listen seek` moves it only inside one published segment, and only inside that segment's decoded duration. A gap and the open tail are refused. `listen live` parks at the end of the newest published segment and does not read the open tail. `listen play` plays that sealed file in this client and then drops the playhead. Leaving it does not stop the capture. `listen detach` drops a playhead that is still attached. A second attach is another playhead on the same recording. A paused position that falls before the earliest retained segment is expired until the listener seeks or returns to live.

Default retention is 14 days and 50 GB of managed media. A temporary recording may stay while it is processed. `record keep` and `record archive` keep it, and those bytes still count toward the quota. `record hold ID --start-us START --end-us END` protects every published segment that range intersects and records a gap inside that range. The open tail stays temporary. In Recordings, `K` then `y` records one hold for the selected sealed interval and starts no playback. A repeated confirmation records another hold. A range that includes a gap stays on this command. See [confirmed interval hold](decisions/0114-confirmed-interval-hold.md). Aged temporary segments lose their files. A processing receipt does not protect those files. Archive does not create a backup. New recordings fail when protected media fills the allowance. `record temporary` restores rolling retention. `record processed ID --receipt RECEIPT_ID` records that processing finished. It does not run analysis. The service sweep then deletes that temporary file. The same sweep deletes other temporary recordings older than the retention window. Quota pressure removes the oldest temporary recordings sooner. `dvr prune` runs that same reclaim. `record delete` deletes inactive media even when Keep or Archive is set and keeps the catalog history. An active or cancelling analysis reader blocks deletion and reclamation until it stops. A retained playback reader also blocks deletion and release of its selected segment until actual close proof commits; unresolved restart protection remains held.

Direct audio, explicitly permitted redirects, one finite or live HLS media playlist, and explicit ICY metadata on `record start --icy` are the current recording profile. A radio attempt is at most 15 minutes and 256 MiB, with up to two active attempts. On Windows, with FFmpeg 9.0.1, one local session decoded direct WAV, MP3, AAC served as `audio/aac`, FLAC, and Ogg Vorbis. The same session decoded WAV from one accepted playlist entry behind one same-origin redirect and played that revision to `--destination null`. The fixture contacted only 127.0.0.1. One session is not a support matrix. A later loopback fixture on the same host decoded live HLS AAC segments in MPEG transport streams and as ADTS, cut from a local tone by that FFmpeg. See [decoded formats](decisions/0014-decoded-formats.md) and [live HLS](decisions/0042-live-hls.md).

Playlist media types still fail on `record start`. A listen, an HLS recording, and `record start` without `--icy` still reject `icy-metaint` before writing audio. A body that hits a ceiling without a clean end is not playable. Continuous segmented recording is not qualified yet. Failed and partial bytes keep their reservation and are not offered as playable media. See [recording and retention](decisions/0005-recording-and-retention.md) and [recording metadata](design/recording-metadata.md).

## Schedules

```text
sigy --data-dir PATH_TO_LIBRARY schedule create morning --source local:v1 --zone America/New_York --daily 06:00:00 --seconds 900 --max-mib 64
sigy --data-dir PATH_TO_LIBRARY schedule create once-001 --source local:v1 --zone Etc/UTC --once 2026-09-23T06:00:00 --seconds 900
sigy --data-dir PATH_TO_LIBRARY schedule create weekly-001 --source local:v1 --zone Europe/Paris --weekly mon --at 18:30:00
sigy --data-dir PATH_TO_LIBRARY schedule show morning
```

A rule binds one source revision, one IANA time zone, and one civil clock. The recurrence is once, daily, or weekly. Duration and bytes stay inside the radio ceiling of 15 minutes and 256 MiB. Only the next occurrence is stored. The service admits that occurrence when its window is open and a decoder file is configured. A second admit does not create another job. A window that has already ended stays missed and is not backfilled. A civil time that does not exist, such as a spring-forward hour, is missed. A repeated fall-back hour uses the earlier offset once. Changing a rule does not rewrite an occurrence that was already admitted. A late admit records a prefix gap for the missed start and keeps the original plan bounds. No analysis profile can be attached. See [recording schedules](decisions/0029-recording-schedules.md).

For a monitor version with explicit capture limits, append `--monitor MONITOR --monitor-version VERSION` when creating a new rule. Its immutable owner requires the current inspected version and a source the monitor currently follows. An existing independent rule cannot be adopted. Every owned admission checks the current capture policy, reserves the full planned seconds and maximum bytes, and keeps its policy version and digest in `schedule show`. A changed policy can hold future admissions. Independent rules retain their authority. See [monitor-owned capture schedules](decisions/0065-monitor-owned-capture-schedules.md).

## Analysis

```text
sigy --data-dir PATH_TO_LIBRARY analysis admit pin-001 --recording RECORDING
sigy --data-dir PATH_TO_LIBRARY analysis show pin-001
sigy --data-dir PATH_TO_LIBRARY analysis publish pin-001 --revision 1
sigy --data-dir PATH_TO_LIBRARY analysis admit pin-001 --recording RECORDING --replace-worker
sigy --data-dir PATH_TO_LIBRARY analysis verify verify-001 --input pin-001 --revision 1
sigy --data-dir PATH_TO_LIBRARY analysis job verify-001
sigy --data-dir PATH_TO_LIBRARY analysis cancel verify-001 --generation 1
sigy --data-dir PATH_TO_LIBRARY analysis languages list pin-001 --revision 1
sigy --data-dir PATH_TO_LIBRARY analysis languages show EVIDENCE_ID --revision 1
```

`analysis admit` pins one completed recording. The pin stores the retained checksum and the media clock. Published intervals keep their bounds. A capture gap stays a gap, and planned time with no audio is an uncovered gap. The pin does not include a source URL. `record processed` records a cleanup receipt and does not create this pin. An unpublished recording, or a checksum that does not match the published interval, is refused. `--replace-worker` retires an unpublished revision. Publishing that older revision fails. `analysis admit` does not transcribe and does not reserve a paid budget. See [analysis inputs](decisions/0031-analysis-inputs.md).

`analysis verify` requires a running service and checks retained input in one supervised local job. It reads at most 512 MiB across 1024 files, with a 64 KiB buffer and cancellation/deadline checks between reads. A blocked filesystem read can delay the 60-second deadline; the recording remains protected until the reader actually stops. These commands perform no recognition, translation, or paid request. See [retained-input verification](decisions/0034-retained-input-verification.md).

Verification, recognition and translation jobs share one durable queue in the service. A new job is `queued` and starts when a slot of its kind is free (one verification, one recognition and one translation at a time) and no other job on the same pin or transcript is running. Waiting jobs rotate across sources. Every fourth claim takes the oldest waiting batch job, so one busy source cannot hold the slot. Jobs from one source still run oldest first. A recognition job is live when an unpaused monitor follows its source and the current time is still within the recording's last seal plus the retained audio at that profile's measured pace. Doctor reports that pace, and profiles it does not name still count. Doctor also reports the wall time of queued recognition audio at that pace, which is the processing time of audio already waiting on this library. A running or stopping job is a count, and verification and translation are omitted from that sentence. Verification, translation, an unmeasured profile, a paused monitor, and a passed deadline stay in arrival order. The deadline is not stored. A new recording still publishes while recognition is queued, including after the monitor that follows its source is paused. That recording stays out of the doctor sentence until a recognition job exists. A capture gap is not audio. `analysis job` reports queued, running, cancelling, the result state, cancelled, failed, or interrupted, with the generation and attempt. `analysis cancel` ends a queued job at once. A queued job does not protect its recording; if the input is gone or replaced when the job starts, the job fails as `input-no-longer-current`. Each job table admits at most 1024 queued, running or cancelling jobs: verification and recognition share one table, while translation uses another. In addition, the service enforces a durable aggregate host resource envelope (`host_resource_policy` and `resource_claims`) across captures, listens, retained readers, verification, recognition, translation, and local task planning, reserving explicit capture headroom so saturated non-capture backlogs defer cleanly without advancing the fair cursor and wake when capacity releases ([Decision 0129](decisions/0129-aggregate-host-resource-envelope.md)). This configured envelope is not a measured machine-capacity qualification. Finished history is kept without a count limit. Exact replay returns the stored job and does not run again. For untracked work, if the service stops while a job runs, the next start records that attempt and queues the job again under a new generation, up to three attempts; a job that was being cancelled becomes interrupted. A tracked task-withdrawal target without committed native completion retains cancelling state, generation and lease, holds scratch cleanup and blocks new native claims. On Linux, native recognition and translation are interrupted instead of requeued until process cleanup there is tested. When a recognition group is proven empty, the service stores that snapshot. On a Windows job object it keeps peak committed memory and total CPU time. Doctor reports the highest peak and the CPU sum. The figure is not a host budget. Doctor also compares the retained audio of admitted recognition jobs with the busy time of completed recognition. The sentence says whether admissions brought more, the same, or less audio per wall millisecond. One admission clock, or retained audio of zero, stays unmeasured. The comparison is not a clock time for an empty queue and it is not a host budget. See [task contract and job pool](decisions/0043-task-contract-and-job-pool.md), [fair claim order](decisions/0050-fair-claim-order.md), [live recognition deadline](decisions/0052-live-recognition-deadline.md), [queued recognition](decisions/0053-queued-recognition.md), [recognition worker cost](decisions/0054-recognition-worker-cost.md), and [recognition arrival](decisions/0055-recognition-arrival.md).

### Speech recognition

```text
sigy --data-dir PATH_TO_LIBRARY analysis profile add turbo-cpu --runtime-dir PATH_TO_WHISPER_CPP --model PATH_TO_GGML_MODEL --vad-model PATH_TO_SILERO_VAD --threads 4
sigy --data-dir PATH_TO_LIBRARY analysis profile list
sigy --data-dir PATH_TO_LIBRARY analysis transcribe asr-001 --input pin-001 --revision 1 --profile turbo-cpu
sigy --data-dir PATH_TO_LIBRARY analysis job asr-001
sigy --data-dir PATH_TO_LIBRARY analysis transcript pin-001
sigy --data-dir PATH_TO_LIBRARY analysis correct pin-001 --expect 1 --ordinal 0 --text "corrected script"
sigy --data-dir PATH_TO_LIBRARY analysis transcript pin-001 --revision 1
sigy --data-dir PATH_TO_LIBRARY analysis cancel asr-001 --generation 1
```

Sigy does not download a recognizer or model. `analysis profile add` hashes a local [whisper.cpp](https://github.com/ggml-org/whisper.cpp) runtime directory, a ggml model and a Silero speech-activity model into an immutable profile. The speech-activity model is required: without it the recognizer can write words for silence. The defaults are half the available processors (at most four), a 3 GiB memory ceiling and a 600-second deadline. The profile runs on the CPU on any supported machine; GPU use is off in this profile type.

`analysis transcribe` requires a running service. It re-hashes the profile files off the async control runtime, plans the retained timeline on a grid of at most 30 seconds, decodes each heard window to 16 kHz mono with the configured FFmpeg, and runs the recognizer once per window in a contained process group with process-count, memory, CPU and deadline limits. Each process hears at most 30 seconds. When a phrase ends within the measured 750 ms cut-boundary window before that edge and the segment continues, the phrase waits and the next window starts at the phrase, so the phrase is heard intact and stored once ([Decision 0130](decisions/0130-recognition-edge-tolerance-and-linux-cpu-calibration.md)). A phrase that already starts at the window cursor and runs to the edge has no earlier break, so it is stored through the window end and a word there can still be cut. One job publishes one transcript. Published coverages abut, each is at most 30 seconds, and together they tile each segment. A whole segment keeps the historical decoder arguments. Any other window seeks after the input pipe, and a late slice of a long file can miss the 60-second decoder deadline. The cue cap and the text cap are unchanged. `analysis transcript` shows machine-recognized text in the original script with its media time, and one line per published coverage. The text is unreviewed and can be wrong. A recording with no recognized speech shows `no_text`. Repeating a job ID returns the stored job and never runs again; use a new ID to transcribe again. A restart queues a running job again under a new generation and redoes every window. No paid request is made. The recognizer is not network-sandboxed by the operating system; use runtimes and models you trust. See [native recognition worker](decisions/0039-native-recognition-worker.md), [chunked recognition](decisions/0049-chunked-recognition.md), and [cut-boundary tolerance](decisions/0130-recognition-edge-tolerance-and-linux-cpu-calibration.md).

`analysis correct` appends one revision for one cue. `--expect` is the revision last read, and `--ordinal` selects the cue whose original script is replaced. Every other cue is copied, including its start and end. A second edit of that same expected revision conflicts and writes nothing. The previous revision stays readable with `--revision`. Wording remains uncertain. The command does not start recognition or translation, does not spend, and does not restore a recording that is no longer retained. A legacy placeholder or a revision with no text cannot be corrected. When the newest revision has no translation, `analysis transcript` says the translation of the older revision is stale. Language evidence bound to an older revision is reported the same way. See [transcript corrections](decisions/0056-transcript-corrections.md).

A published coverage that produced text stores the recognizer's language label for that coverage under bounded settlement retry and durable failure tracking ([Decision 0127](decisions/0127-recognition-evidence-settlement.md)); `analysis languages list PIN --revision N` shows each span as `recognizer` evidence with an `unevaluated` route, or a failed evidence record when persistence could not complete. A silent window, and a window whose phrase was deferred, add no span. This is not measured language identification.

### Local translation

```text
sigy --data-dir PATH_TO_LIBRARY analysis translation-profile add hymt2-cpu --runtime-dir PATH_TO_LLAMA_CPP --model PATH_TO_GGUF --languages ar,es,fr,hi,pt,zh
sigy --data-dir PATH_TO_LIBRARY analysis translation-profile add hymt2-directed --runtime-dir PATH_TO_LLAMA_CPP --model PATH_TO_GGUF --languages ar,es,fr,hi,pt,zh --targets en,fr-CA
sigy --data-dir PATH_TO_LIBRARY analysis translate mt-001 --input pin-001 --profile hymt2-cpu
sigy --data-dir PATH_TO_LIBRARY analysis translate mt-fr-001 --input pin-001 --profile hymt2-directed --target fr-CA
sigy --data-dir PATH_TO_LIBRARY analysis job mt-001
sigy --data-dir PATH_TO_LIBRARY analysis translation pin-001
sigy --data-dir PATH_TO_LIBRARY analysis translation pin-001 --target fr-CA
```

Sigy does not download a translator or model. `analysis translation-profile add` hashes a local [llama.cpp](https://github.com/ggml-org/llama.cpp) runtime directory with `llama-completion` and a GGUF model. `--languages` lists the source languages the model declares; a transcript whose recognized language is not listed stays untranslated with the reason `unsupported-language`. `--targets` lists the canonical BCP 47 target language tags the profile declares (default `en`, 1 to 32 unique tags such as `en,fr-CA`). An English-only profile keeps the historical `hy-mt2-plain-v1` template and digest; declaring any non-English target selects the `hy-mt2-directed-v1` template. Requesting an undeclared target fails closed before execution. When the detected source language matches the target, cues stay untranslated (`source-english` for `en`, `source-matches-target` otherwise). `analysis translate` requires a running service, defaults `--target` to `en`, translates each cue of one recognized transcript revision in its own bounded local process, and makes no paid request. `analysis translation` shows the original and translated text side by side (`--target` defaults to `en` when `--revision` is omitted). Different targets coexist without marking one another stale. Machine translation is unreviewed and can be wrong; the original is the evidence, and non-English directions remain unqualified pending measured evaluation. A translation that follows an older transcript revision stays readable and is labeled stale. `analysis correct` does not translate. An explicit `analysis translate` of the corrected revision is a separate local request and makes no paid request. See [local translation worker](decisions/0041-local-translation-worker.md) and [target-aware translation migration](decisions/0131-target-aware-translation-migration.md).

### Archive search

```text
sigy --data-dir PATH_TO_LIBRARY analysis search --term presa
sigy --data-dir PATH_TO_LIBRARY analysis search --term "سد" --in original --source radio:v1
sigy --data-dir PATH_TO_LIBRARY analysis search --term dam --in english --history --limit 32
sigy --data-dir PATH_TO_LIBRARY analysis search --term barrage --language fr --target fr-CA --from-ms 1790000000000 --to-ms 1790086400000
sigy --data-dir PATH_TO_LIBRARY analysis search --term presa --after pin-001/2/0/5
```

`analysis search` finds a literal term in stored original-script cues and translations across the whole library. It compares text the way `monitor matches` does: as written, ignoring letter case only, with no stemming, transliteration, accent folding or Unicode normalization. `--in` chooses `original`, `english` or `both`. `--target TAG` restricts translated hits to one canonical BCP 47 target tag (such as `en` or `fr-CA`); coexisting current targets are scanned without marking earlier targets stale, and `stale_translation` is scoped within the same target. By default it reads the newest text revision of each transcript, including your corrections, and that revision's newest translation per target; `--history` also reads older revisions and translations, and each hit says whether it is current or stale. `--source`, the capture-start window `--from-ms`/`--to-ms`, and `--language` narrow the search; a language filter uses stored language labels, which are unevaluated evidence, and `fr` also accepts `fr-CA`.

Each hit shows the recording, capture time, transcript and translation revisions, translation target, cue and media time, the original script with the translation below it, and whether the audio is retained, released, expired, missing or unavailable. That audio state comes from catalog metadata; the file is not opened. Text whose audio expired stays searchable. A hit is a place to check, not a finding, and the search starts no job, stores nothing and makes no network request.

A search returns at most `--limit` hits (1 to 64, default 16), reads at most `--scan-rows` catalog rows (2 to 200,000, default 20,000) and stops at `--deadline-ms` (10 to 2,000, default 1,000). Rows are read in transcript ID order, not time order. When a page stops early it says why and prints a cursor; repeat the same term and options with `--after` to continue. Pages are not a snapshot: changes between requests are visible. `--json` prints the exact page. `analysis_search` is the same read-only search through `sigy mcp`. See [archive passage search](decisions/0075-archive-passage-search.md) and [target-aware translation migration](decisions/0131-target-aware-translation-migration.md).

### Revision comparison and dependencies

```text
sigy --data-dir PATH_TO_LIBRARY analysis compare pin-001 --left 1 --right 2
sigy --data-dir PATH_TO_LIBRARY analysis compare pin-001 --transcript-revision 1 --left 1 --right 2 --target en
sigy --data-dir PATH_TO_LIBRARY analysis dependencies pin-001
sigy --data-dir PATH_TO_LIBRARY analysis dependencies pin-001 --revision 1
```

`analysis compare` compares two transcript revisions cue by cue without modifying history. Passing `--transcript-revision` compares two translation revisions of that transcript revision instead (`--target` defaults to `en`). `analysis dependencies` inspects all translations, monitor findings, briefings, claims (with explicit staleness flags), and retained media state depending on a transcript revision (defaulting to the latest). Both commands are strictly read-only under bounded cooperative query work. See [Decision 0133](decisions/0133-local-task-planner-report-bundles-and-diagnostics.md).

Older `local-unmeasured` rows stay readable as legacy placeholders with no recognized speech. See [local transcripts](decisions/0032-local-transcripts.md).

`analysis languages` inspects stored evidence without running detection. `list` returns up to 16 evidence tracks for the exact pin revision; continue with `--after EVIDENCE_ID` when shown. `show` returns up to 16 spans from the exact evidence revision; continue with `--after ORDINAL`. Observation, processing outcome, and route capability remain separate. Empty legacy transcripts have no language observations, and no production detector publishes evidence yet. There is no command to manufacture evidence. See [language evidence](decisions/0033-language-evidence.md).

## Monitors

```text
sigy --data-dir PATH_TO_LIBRARY monitor create dam --name "Nile dam" --goal "Follow reports about the dam." --term "ar:سد النهضة" --term "fr:barrage" --term "en:dam" --source news-a:v1 --candidate news-b:v1 --daily-minutes 360 --total-hours 42 --recognition-profile turbo --translation-profile hy-mt2 --translation-target en
sigy --data-dir PATH_TO_LIBRARY monitor show dam
sigy --data-dir PATH_TO_LIBRARY monitor revise dam --expected-version 1 ...
sigy --data-dir PATH_TO_LIBRARY monitor pause dam --action-id pause-001
sigy --data-dir PATH_TO_LIBRARY monitor actions dam
sigy --data-dir PATH_TO_LIBRARY monitor coverage dam --hours 24
sigy --data-dir PATH_TO_LIBRARY monitor matches dam --hours 24
sigy --data-dir PATH_TO_LIBRARY monitor finding dam world add --transcript pin-001 --transcript-revision 1 --translation-revision 1 --ordinal 0
sigy --data-dir PATH_TO_LIBRARY monitor finding dam world show
sigy --data-dir PATH_TO_LIBRARY monitor briefing dam week add --hours 24
sigy --data-dir PATH_TO_LIBRARY monitor briefing dam week show
sigy --data-dir PATH_TO_LIBRARY monitor briefing dam week export
sigy --data-dir PATH_TO_LIBRARY monitor sync-topics --id dam
sigy --data-dir PATH_TO_LIBRARY monitor topic dam --max-items 64 --cutoff-seq 12
sigy --data-dir PATH_TO_LIBRARY monitor freeze-context TASK_ID --request-id req-1 --max-passages 16
sigy --data-dir PATH_TO_LIBRARY monitor context TASK_ID --version 1
```

A monitor records what you want to follow and the limits you set. Each change you make is a new version; `revise` needs the version you last saw. Rules and models can only propose actions. A proposal is applied only if your current version already allows it, such as adding a source you approved with `--candidate`; anything else, including raising a limit or enabling paid processing, is refused and kept in `monitor actions` with its reason. Paid processing is off.

`monitor coverage` counts what actually happened for the sources the monitor follows: captures, published audio, gaps, pinned recordings, transcripts with and without text, and translated and untranslated cues with their reasons, plus missed schedule windows. Each stage is counted on its own. `monitor matches` shows where the terms appear in the latest text revision and its English translation, with the recording, transcript revision, cue and time to check. A user correction is that latest text. An older translation is no longer matched until the corrected revision is translated. Matching is literal and ignores letter case only, and recognized text can be wrong, so a match is a place to look, not a conclusion. While the service runs, a monitor with a recognition profile processes new recordings from the stations it follows on its own: it pins each completed recording, queues recognition, and then queues translation when the version names a translation profile. Recordings are taken oldest first and charged to the daily (UTC) and total audio caps when recognition is queued; when a cap is reached, the rest waits. Monitors that follow the same station with the same profile share one transcription. `monitor show` reports admitted audio today and in total, historical recognition and translation admissions, and skipped steps with reasons, such as a recording longer than the monitor daily cap. Job admission and the immutable monitor charge commit together before a worker is scheduled. Failed and cancelled jobs remain charged; admission counts include completed jobs and do not describe the live queue. Public JSON counter names are retained. See [atomic monitor processing](decisions/0068-atomic-monitor-processing.md). Recognition processes recordings longer than a minute in windows of at most 30 seconds; the recording byte bound is unchanged. `monitor pause` stops that monitor from queuing more recognition and translation. Capture still publishes, and jobs already queued stay queued. Owned capture schedules use separate explicit limits. See [monitor versions and actions](decisions/0046-monitor-versions-and-actions.md), [monitor coverage and matches](decisions/0047-monitor-coverage-and-matches.md), [monitor processing](decisions/0048-monitor-processing.md), [stored findings](decisions/0057-stored-findings.md), [briefings](decisions/0058-briefings.md), and [frozen briefing coverage](decisions/0059-frozen-briefing-coverage.md).

`monitor create` and `monitor revise` also accept optional `--translation-target TAG` (requires `--translation-profile`; defaults to `en`) to bind automatic translation, coverage, and literal matches to one declared canonical BCP 47 target while preserving historical English digests ([Decision 0131](decisions/0131-target-aware-translation-migration.md)).

To opt into capture, provide all three finite flags on `monitor create` or `monitor revise`: `--capture-daily-minutes 60 --capture-total-hours 24 --capture-total-mib 1024`. Then create a new schedule with `--monitor MONITOR --monitor-version VERSION`. Capture reserves the entire planned window, including a late prefix gap, and its maximum byte ceiling before connection. The daily duration is split at UTC midnight; lifetime seconds and byte reservations never refill or refund after short, failed or interrupted work. `monitor show` reports this usage separately from processing. A new user revision omitting all three capture flags disables future owned admissions. Processing pause still permits capture and leaves admitted work running. See [monitor-owned capture schedules](decisions/0065-monitor-owned-capture-schedules.md).

`monitor finding MONITOR FINDING add` stores one citation of one translation cue. `--transcript`, `--transcript-revision`, `--translation-revision`, and `--ordinal` name that cue. `--original` defaults to `retained`. Retained copies the cue's own start and end when the recording is still retained, the checksum matches, the cue sits inside one published interval, and no gap overlaps it. `expired` and `missing` store no interval, and only when that statement is true. Citing retained when the range is absent is rejected and writes nothing. Repeating the same citation changes nothing. A different citation for the same finding id conflicts and writes nothing. `show` reads the citation. A newer transcript revision, or a newer translation of the cited revision, is labeled stale, and the finding is not rewritten. Wording remains uncertain. This is not human review. The command does not start recognition or translation and does not spend. Transcript text and a passage match do not create a finding. `sigy mcp` has no tool that publishes one.

`monitor briefing MONITOR ID add` stores one generation for a coverage window. The default is the last 24 hours. `--from-ms` and `--to-ms` name an exact range of at most 31 days. The text states coverage first, then every finding stored on the monitor at that moment. A repeated original script, compared after lowercase and whitespace folding, counts once. A different script stays an unresolved conflict. Classification stays off. Support, contradiction, and independence stay unresolved. Repeating the same window changes nothing. A different window for that id conflicts and writes nothing. `show` reads the generation and the coverage frozen with it. `monitor coverage` stays a live read. `export` prints a redacted JSON snapshot. That document is not the catalog and grants no permission, spend, or retention. A finding added later stays out of the old generation. Wording remains uncertain. This is not human review. The command does not start recognition or translation and does not spend. Transcript text does not create a briefing. `sigy mcp` has no tool that publishes or exports one.

`monitor sync-topics` deterministically refreshes the rebuildable topic edge projection from canonical findings, briefings, corrections, translations, and claim sightings. `monitor topic` inspects a monitor's read-only graph edges and chronological timeline (supporting `--cutoff-seq` against committed `publication_log` sequence boundaries so late-arriving records stay isolated from earlier knowledge-as-of cutoffs). `monitor freeze-context` captures an immutable, SHA-256 verified, size-bounded `FrozenContextEnvelope` version bound to an admitted task (`--request-id` replays cleanly and conflicting bounds fail closed), while `monitor context` reads a stored version ([Decision 0146](decisions/0146-knowledge-memory-context-okf-and-host-profiles.md)).

## Claims

```text
sigy --data-dir PATH_TO_LIBRARY claim create dam --text "Several stations carried one bulletin."
sigy --data-dir PATH_TO_LIBRARY claim revise dam --expected-revision 1 --text "Several stations carried one bulletin about the dam."
sigy --data-dir PATH_TO_LIBRARY claim list
sigy --data-dir PATH_TO_LIBRARY claim show dam
sigy --data-dir PATH_TO_LIBRARY claim sighting dam first --monitor fair --finding world
sigy --data-dir PATH_TO_LIBRARY claim sighting dam cue --transcript pin --revision 1 --translation 1 --cue 0
sigy --data-dir PATH_TO_LIBRARY claim evidence dam note --sighting first --type disputes --relation correction --note "The user stored this correction."
sigy --data-dir PATH_TO_LIBRARY claim status dam --expected-revision 0 --status retracted --evidence note
sigy --data-dir PATH_TO_LIBRARY claim candidates --term feria
sigy --data-dir PATH_TO_LIBRARY claim candidates --term feria --history
```

`claim create` stores one claim in your words. Repeating that id with the same first text changes nothing. A different text for an existing id conflicts and writes nothing. `revise` appends a wording after the text revision you last saw. Earlier wording stays. Feed text, transcript text, and a model cannot create or change a claim.

`sighting` links one finding that is already stored, or one retained cue. Pass `--monitor` and `--finding`, or pass `--transcript`, `--revision`, `--translation`, and `--cue`. Passing both sets, or only part of one set, writes nothing. A missing cue, or a cue that is not retained, writes nothing. The same sighting id and the same citation change nothing. A different citation for that id conflicts. A newer transcript or translation is labeled stale on `show` and does not rewrite the link. The stored original state of a cue stays `retained` if the recording later expires. Expired and missing statements stay on findings. `evidence` records what you say that sighting does. `--type` is `supports`, `disputes`, `context`, or `unresolved`. `--relation` may be `quotation`, `negation`, `sarcasm`, `changed-date`, `translation`, `shared-press-release`, or `correction`. Omitting it stores `unspecified`. The origin is `user`. These labels are yours. They are not a classifier, and storing one does not set a status.

`candidates` uses the same arguments as `analysis search`, including `--term` and `--history`. It writes nothing. A hit is listed when a stored finding cites that transcript, that translation revision, that cue, and that recording. A hit with no finding is listed only when that cue is retained. The accept line is then `sigy claim sighting CLAIM SIGHTING --transcript ID --revision N --translation N --cue N`. A cue that is not retained is omitted. A current search uses the newest translation, so a finding that cites an older translation is not a finding on that hit. `--history` adds an older translation only when the term is absent from the original and present in that older English text, and that hit is labeled stale. Each hit names at most eight findings. A finding accept line stays `sigy claim sighting CLAIM SIGHTING --monitor MONITOR --finding FINDING`. `candidates` is not an MCP tool. See [claim candidates](decisions/0110-claim-candidates.md) and [retained cue candidates](decisions/0117-claim-passage-candidates.md).

Unverified means no status row exists. `status` requires an evidence link you already stored. `--expected-revision` is how many status rows you last saw, and zero means none. The setter is `user`. `retracted` is shown as "retracted or corrected by source". A later status appends. Nothing sets a status for you. `show` then prints whether that decision's basis is `none`, `current`, or `review`. Review names a later correction, a newer recognition or translation, missing media, or retention expiry for that citation. The stored status stays as you set it. See [claim status basis](decisions/0109-claim-status-basis.md).

`show` prints the timeline before any sighting. The timeline says this page searched linked findings and stored cues, did not search the library, did not assess languages outside the cited cues, and names the cited window or `none`. Gaps say material outside the linked findings and stored cues was not examined. Each sighting names its time basis. Carriers group sightings by source revision and collapse two or more exact or syndicated wire copies (`<= SIMHASH_MAX_DISTANCE`) into one shared `rep:<16-hex>` repetition group while leaving single/distinct carriers and all `independence` values as `unknown`. That grouping is not corroboration. The page has no truth or credibility score and keeps no anomaly fields or scores. `claim_list` and `claim_show` are the only MCP tools, and both only read. See [manual claims](decisions/0104-manual-claims.md) and [Decision 0148](decisions/0148-news-sources-and-claim-corroboration.md).

## News sources

Back up a stopped library before upgrading. Catalog v68 stores optional links to existing audio findings. Use matching IPC v73 builds of the service, CLI and desktop. Earlier clients cannot read the new protocol.

### Cite an article and a recording together

First [store a monitor finding](#monitors) on a specific cue with `monitor finding MONITOR AUDIO_ID add`. Use a monitor that follows the audio source and includes the term. Then supply the saved audio finding ID when citing the article. For example, if monitor `dam` has an audio finding called `world` and both passages include the monitor term `reservoir`, run

```text
sigy news find dam spillway alpine-wire STORY_ID --revision 1 --term reservoir --audio-finding world
sigy news finding dam spillway
sigy news findings --monitor dam
```

Replace the example IDs with your own. A list gives the link and monitor version. A detail read includes the original cue, translation, recording reference, retention state at citation and revision warnings. A link stays fixed when the monitor changes. To cite a different passage, choose a new finding ID. Omit `--audio-finding` for an article alone. See the [desktop walkthrough](explore.md#save-a-pair-for-review) and [storage contract](decisions/0153-linked-findings.md).

### Configure and inspect outlets

```text
sigy --data-dir PATH_TO_LIBRARY news add alpine-wire --name "Alpine Wire" --mode feed --feed-url https://alpine.invalid/rss.xml --origin https://alpine.invalid --country CH --city Zurich
sigy --data-dir PATH_TO_LIBRARY news list
sigy --data-dir PATH_TO_LIBRARY news show alpine-wire
sigy --data-dir PATH_TO_LIBRARY news refresh alpine-wire [--force]
sigy --data-dir PATH_TO_LIBRARY news items [--source alpine-wire] [--limit 25]
sigy --data-dir PATH_TO_LIBRARY news item alpine-wire STORY_ID [--revision 1]
sigy --data-dir PATH_TO_LIBRARY news match --term "alpine snowmelt" [--limit 25]
sigy --data-dir PATH_TO_LIBRARY news translate alpine-wire STORY_ID [--revision 1] --profile PROFILE_ID [--target en]
sigy --data-dir PATH_TO_LIBRARY news translations alpine-wire STORY_ID [--revision 1]
sigy --data-dir PATH_TO_LIBRARY news find MONITOR_ID FINDING_ID alpine-wire STORY_ID --revision 1 --term "reservoir" [--translation-target en --translation-revision 1] [--audio-finding AUDIO_ID]
sigy --data-dir PATH_TO_LIBRARY news finding MONITOR_ID FINDING_ID
sigy --data-dir PATH_TO_LIBRARY news findings [--monitor MONITOR_ID] [--limit 25]
sigy --data-dir PATH_TO_LIBRARY news geotag alpine-wire STORY_ID [--revision 1]
sigy --data-dir PATH_TO_LIBRARY news geo alpine-wire STORY_ID [--revision 1]
sigy --data-dir PATH_TO_LIBRARY news corroborate --term "reservoir" [--place Cairo] [--country EG] [--hours 24]
```

`news add` stores an immutable outlet specification (validated offline CLDR 2-letter `--country`, optional `--city`/`--lat-e5`/`--lon-e5`/`--radius-km`, `--mode feed|scrape|both`, `--listing-url`, `--article-prefix`, `--pin-address`, and `--redirects`; scraping sources enforce same-origin containment and disallow `public` redirects) without resolving DNS or opening sockets. Declared coordinates keep `geo_origin = source_declared`. (`--pin-address` on radio/podcast/news registrations is CLI-only and not exposed via MCP; see [Decision 0152](decisions/0152-security-and-reliability-hardening.md).)

Scrapes visit configured listings first. With spare capacity, they check the sitemaps declared in robots.txt or try `/sitemap.xml` if none are declared. A sitemap index can lead to one level of same-origin child documents. Duplicate URLs and fragments do not trigger additional sitemap requests. Failed requests consume the crawl budget. The parser reads `lastmod`, but the service does not yet maintain a per-URL change cursor.

`news refresh` runs asynchronously in the running service over the shared `HttpAcquirer`: it enforces an automatic 30-minute poll floor (`--force` bypasses only that automatic poll floor while keeping `Retry-After` cooldowns and single in-flight per host active), fetches and enforces RFC 9309 `robots.txt` (`Allow`/`Disallow`/`Crawl-delay`/`Sitemap:`; `429` fails closed, other `4xx` allows, `5xx` or unreachable fails closed), sends conditional `If-None-Match`/`If-Modified-Since` headers (`304 Not Modified` updates validators without duplicating or deleting items), skips `X-Robots-Tag` or `<meta name="robots">` `noindex`/`noarchive` pages, parses RSS 2.0/Atom and XML sitemaps inside Decision 0018 bounds, restricts scraping to depth-1 same-origin listing links (`<= 50` pages, `<= 2 MiB`/page), and records `Full`/`Partial` (anonymously visible paywalled text without circumvention)/`Unsupported` (script-gated empty pages) plus append-only revisions (`news_item_revisions`), cross-outlet `rep:<16-hex>` deduplication groups, and omission retention (`in_latest_feed = 0`).

`news translate` queues a bounded local translation through `LocalProcessExecutor` (up to 4,096 UTF-8 bytes per field, preserving originals untouched and writing append-only `news_item_translations` revisions); undeclared target tags fail closed at admission. `news find` cites an exact literal match from a news item revision (or translation revision) into a cross-source monitor finding (`monitor_news_findings`) bound by composite foreign keys and reports live `stale_item` and `stale_translation` indicators when newer revisions arrive. `news geotag` runs offline GeoNames multi-script extraction over a stored item revision (keeping `text_inferred` mentions separate from `source_declared` outlet coordinates and disambiguating duplicate names by outlet country and feature class); `news corroborate` queries stored news revisions alongside transcript cues, counts distinct `repetition_group` values and always reporting `status = "unresolved"` and `independence = "unknown"`. For a translated excerpt, `translation_target` and `translation_revision` identify the matching version. Matching checks each stored translation separately. Respect each publisher's terms, prefer feeds, and do not circumvent paywalls or access controls. Read-only MCP tools `news_list`, `news_items`, `news_show`, `news_translations`, and `news_geo` inspect stored news sources, item revisions, translations, and text-inferred geotags offline (use the CLI or desktop to link and inspect findings). See [Decision 0148](decisions/0148-news-sources-and-claim-corroboration.md), [Decision 0149](decisions/0149-news-integration-music-and-receive-only-signals.md), and [Decision 0151](decisions/0151-news-geotagging-corroboration-and-place-anomalies.md).

## Isolated anomaly lens

```text
sigy --data-dir PATH_TO_LIBRARY anomaly status
sigy --data-dir PATH_TO_LIBRARY anomaly enable
sigy --data-dir PATH_TO_LIBRARY anomaly disable
sigy --data-dir PATH_TO_LIBRARY anomaly evaluate --keyword reservoir
sigy --data-dir PATH_TO_LIBRARY anomaly evaluate-place --place Cairo [--keyword flooding] [--min-count 2]
sigy --data-dir PATH_TO_LIBRARY anomaly list --limit 32
```

The Stage 9 statistical outlier lens is **OFF by default** and stays strictly isolated from `claims*` tables and claim evaluation. `anomaly evaluate` and `anomaly evaluate-place` refuse to run until `anomaly enable` is executed explicitly; when enabled, they evaluate keyword and trailing 28-day baseline counts over stored `news_item_revisions` (or geotagged place slices enforcing `--min-count >= 2` with `provenance` noting `novelty=not_assessed`) using exact integer milli-scores, record the denominator, list `signals_fired` and provenance, and always enforce `status = "unverified"` (never `"confirmed"`). See [Decision 0148](decisions/0148-news-sources-and-claim-corroboration.md) and [Decision 0151](decisions/0151-news-geotagging-corroboration-and-place-anomalies.md).

## Music intelligence

```text
sigy --data-dir PATH_TO_LIBRARY music record OBSERVATION_ID --start-ms 1000 --duration 180 --title "Suzanna" --artist "Sauti Sol" [--recording RECORDING_ID] [--source SOURCE_REV] [--language sw] [--fingerprint SHA256] [--provenance metadata_icy|fingerprint_match|manual] [--category TAG] [--confidence 850]
sigy --data-dir PATH_TO_LIBRARY music list [--recording RECORDING_ID] [--limit 25]
sigy --data-dir PATH_TO_LIBRARY music report --week-start-ms START_MS --week-end-ms END_MS --total-sampled-seconds TOTAL_S --observed-music-seconds MUSIC_S --unknown-airtime-seconds UNKNOWN_S [--panel-sources 1] [--stable-panel]
```

`music record` stores immutable, strictly receive-only track observations preserving non-English Unicode titles/artists, explicit provenance (`metadata_icy`, `fingerprint_match`, or `manual`), optional 64-character lowercase hex acoustic fingerprints, and optional confidence in milli-units (`0..=1000`). `music report` normalizes track keys canonically across whitespace/scripts, applies a 180-second cooldown deduplication window, and preserves the explicit `unknown_airtime_seconds` inside `total_sampled_seconds` denominators so play shares and unknown-airtime shares remain exact integer basis points (`bps`). `music_summary` exposes read-only stored observations over MCP. See [Decision 0149](decisions/0149-news-integration-music-and-receive-only-signals.md).

## Receive-only signals

```text
sigy --data-dir PATH_TO_LIBRARY signal bands
sigy --data-dir PATH_TO_LIBRARY signal import ARTIFACT_ID [--mode receive_only] --kind iq_samples|spectrum_filterbank|timed_symbols|packet_frame|telemetry_event --format cf32_le|ci16_le|cu8|f32_power|binary_frame [--sample-rate HZ] [--center-freq HZ] [--bandwidth HZ] [--duration-ms MS] [--dropped-samples N] [--calibration relative|dbfs|physical] [--physical-unit UNIT] --provenance LABEL --license LICENSE --sha256 SHA256 --bytes N
sigy --data-dir PATH_TO_LIBRARY signal list [--limit 25]
sigy --data-dir PATH_TO_LIBRARY signal show ARTIFACT_ID
sigy --data-dir PATH_TO_LIBRARY signal waterfall --min-hz MIN_HZ --max-hz MAX_HZ [--calibration relative|dbfs|physical] [--physical-unit UNIT] --rows "0,500,1000;250,750,1000"
sigy --data-dir PATH_TO_LIBRARY signal lora-inspect --hex HEX_BYTES
sigy --data-dir PATH_TO_LIBRARY signal rfi-check [--on-label on-source] --on-freq-hz HZ [--on-drift-milli 0] --on-power-milli-db MDB --on-floor-milli-db MDB --on-duration-ms MS [--off-label off-source] --off-freq-hz HZ [--off-drift-milli 0] --off-power-milli-db MDB --off-floor-milli-db MDB --off-duration-ms MS
```

Stage 10 RF, SDR, and `LoRa` workbench operations fail closed on any non-receive mode (such as `transmit` or `tx`). `signal bands` lists five receive-only reference profiles (CB, AM, FM, HF, and `LoRa` ISM RX) without authorizing hardware tuning or emission. `signal import` preserves uncalibrated `relative`, `dbfs`, or physical-unit calibration (`--physical-unit` required when `--calibration physical`), explicit dropped-sample counts, and `metadata_complete` flags (`false` when IQ sample rate, center frequency, or duration is omitted). `signal waterfall` renders a bounded ASCII grid (`max 256x256`) using exact integer `i128` scaling with explicit units and axis labels. `signal lora-inspect` parses bounded receive-only `LoRa` frames (`<= 256` bytes), keeping RF occupancy detection distinct from MAC header identity (`dev_addr` and `fcnt` alone never verify cryptographic identity). `signal rfi-check` compares ON-source and OFF-source cadence samples against interference baselines cleanly (`LikelyTerrestrialRfi`, `Inconclusive`, or `CandidateRequiresFollowUp`). `signal_list` exposes stored artifact summaries read-only over MCP. See [Decision 0149](decisions/0149-news-integration-music-and-receive-only-signals.md).

## Workbench

```text
sigy --data-dir PATH_TO_LIBRARY workbench morse-encode "CQ DE SIGY" [--wpm 20]
sigy --data-dir PATH_TO_LIBRARY workbench morse-decode --events "m:180,g:60,m:60,g:60,m:180,g:60,m:60" [--wpm 20]
sigy --data-dir PATH_TO_LIBRARY workbench enigma-trace AAAAAA --variant enigma_i|enigma_m3|enigma_m4 --reflector ukw_b --rotors III,II,I --rings AAA --window ADO [--plugs AM,FI]
sigy --data-dir PATH_TO_LIBRARY workbench challenge-create CHALLENGE_ID PLAINTEXT --crib CRIB [--crib CRIB2] --variant enigma_i --reflector ukw_b --rotors I,II,III --rings AAA --window ABA [--plugs AM,FI]
sigy --data-dir PATH_TO_LIBRARY workbench challenges [--limit 25]
sigy --data-dir PATH_TO_LIBRARY workbench attempt CHALLENGE_ID ATTEMPT_ID [--budget 128]
sigy --data-dir PATH_TO_LIBRARY workbench reveal CHALLENGE_ID ATTEMPT_ID
sigy --data-dir PATH_TO_LIBRARY workbench lessons
sigy --data-dir PATH_TO_LIBRARY workbench guidance
sigy --data-dir PATH_TO_LIBRARY workbench set-guidance COUNTRY_CODE [--region CODE]
```

Stage 11 workbench commands run offline with zero network, RF, or paid dispatch. `morse-encode` and `morse-decode` apply ITU-R M.1677-1 timing at `5..=60` WPM and surface ambiguous marks or gaps explicitly as `?` with uncertainty counters. `enigma-trace` implements Enigma I, Naval M3, and 4-rotor Naval M4 (`Beta`/`Gamma` stationary Greek wheels with `ukw_b_thin`/`ukw_c_thin`) including middle-rotor double-stepping and dual notches. `challenge-create` stores withheld solutions in a separate catalog table unreachable by `challenges` and bounded `attempt` (`1..=17576` candidate start windows) searches until explicit `reveal`. `lessons` lists six built-in offline exercises, and `guidance` defaults to `US` without IP or GPS inference (`set-guidance` edits local setup reminders without conferring legal or radio authority). See [Decision 0150](decisions/0150-workbench-morse-enigma-and-modern-pqc-crypto.md).

## Crypto

```text
sigy --data-dir PATH_TO_LIBRARY crypto profiles
sigy --data-dir PATH_TO_LIBRARY crypto keygen KEY_ID --profile aes-256-gcm-siv|aes-256-gcm|chacha20-poly1305|ml-kem-768|ml-kem-1024|x25519-ml-kem-768-hkdf-sha256-aes-256-gcm-siv|ed25519|ml-dsa-65|ml-dsa-87|slh-dsa-sha2-128f|slh-dsa-sha2-128s
sigy --data-dir PATH_TO_LIBRARY crypto keys [--limit 25]
sigy --data-dir PATH_TO_LIBRARY crypto seal ENVELOPE_ID --key KEY_ID [--nonce-hex HEX24] [--aad TEXT | --aad-hex HEX] (--text TEXT | --hex HEX)
sigy --data-dir PATH_TO_LIBRARY crypto kem-seal ENVELOPE_ID --key KEY_ID [--aad TEXT | --aad-hex HEX] (--text TEXT | --hex HEX)
sigy --data-dir PATH_TO_LIBRARY crypto open ENVELOPE_ID [--aad TEXT | --aad-hex HEX]
sigy --data-dir PATH_TO_LIBRARY crypto sign KEY_ID (--text TEXT | --hex HEX)
sigy --data-dir PATH_TO_LIBRARY crypto verify KEY_ID --sig-hex HEX (--text TEXT | --hex HEX)
```

Stage 12 commands demonstrate modern AEAD and NIST FIPS 203/204/205 post-quantum primitives backed by `aws-lc-rs` and `slh-dsa` using catalog-isolated demonstration keys (`--key` handles only; no CLI flag accepts raw secret key bytes and `keys` exposes only public bytes and SHA-256 fingerprints). `crypto profiles` separates finalized operational algorithms from fail-closed `ResearchTrackerOnly` entries (`hqc-draft`, `fn-dsa-fips206-draft`, and `nist-ir-8610-round3` citing the July 2026 `HAWK` withdrawal), which `keygen` refuses. `aes-256-gcm` and `chacha20-poly1305` persist used nonces per key across restarts and refuse nonce reuse, whereas `aes-256-gcm-siv` permits deterministic reuse. `open` verifies tags, AAD, and hybrid `X25519 + ML-KEM-768` encapsulations atomically before releasing plaintext, and `slh-dsa-sha2-128f` provides fast interactive signing alongside the compact `slh-dsa-sha2-128s` signing profile used in `sigy-release-sig-v1`. See [Decision 0150](decisions/0150-workbench-morse-enigma-and-modern-pqc-crypto.md).

## Tasks

```text
sigy --data-dir PATH_TO_LIBRARY task create evening-water --goal "Observe water reports" --monitor water --monitor-version 1 --monitor-actions 0 --from-ms 1790812800000 --to-ms 1790816400000
sigy --data-dir PATH_TO_LIBRARY task show evening-water
sigy --data-dir PATH_TO_LIBRARY task list --limit 16
sigy --data-dir PATH_TO_LIBRARY task checkpoint evening-water observation-1 --expected-checkpoint 0
sigy --data-dir PATH_TO_LIBRARY task checkpoint-show evening-water 1
sigy --data-dir PATH_TO_LIBRARY task execute evening-water publish-1 --checkpoint 1 --max-findings 4 --expected-generation 0
sigy --data-dir PATH_TO_LIBRARY task execution evening-water
```

This first task slice stores a finite observation scope bound to an existing monitor's exact version and stored action count, including refusals. Inspect `monitor show` and its actions first, then supply those values. The example's monitor and timestamps must be replaced with the intended existing monitor and window. Goals are preserved as text, limited to 2,048 UTF-8 bytes, and must contain no control characters. The capture-start window has a nonnegative start, positive duration of at most 31 days, and an exclusive end. Replaying the same task identifier and exact scope changes nothing; a different scope conflicts.

`checkpoint` freezes bounded monitor coverage and literal citation references without starting collection, analysis, playback, findings or paid work. Existing monitor operations retain their own authority. A library permits at most 256 tasks, each with at most 128 lifetime observations shared by legacy checkpoints and exact snapshots, with separate ordinals. Task history has no deletion command. A repeated request id returns the same checkpoint; use a new request id and the exact current ordinal for another observation. A changed monitor version or stored action count makes the task scope stale and refuses a new checkpoint. Historical scope and checkpoints remain readable.

Output separates elapsed windows, paused monitor processing, absent results and truncated observations. A literal match does not establish semantic task completion, and citations do not hold media against expiry. `task list` has stable identifier pagination with a limit of 1 to 16; follow its `next_after` cursor. Tasks and checkpoints persist across client exit and service restart. This is not yet a natural-language planner or general workflow executor. Task mutations are not exposed through MCP; [durable task workflows](decisions/0066-durable-task-workflows.md) records this increment and its limits.

`task execute` explicitly delegates one finite publication run from a selected checkpoint. `--max-findings` is required and ranges from 1 to 64. The fixed workflow attempts those checkpoint citations and publishes a briefing containing exactly its own findings with the checkpoint's frozen coverage. It does not start capture, recognition, translation or a model. Unsupported citations become explicit skipped outcomes. A missing translation is not synthesized. One task admits one run, starting at generation 1; replay the same request and scope to inspect that run without another admission.

The service advances accepted runs independently of the client. Offline admission is allowed, but publication waits for the service to run. `task execution` shows committed receipts, artifact identities and the current generation. `completed` means the finite publication workflow ended; semantic goal completion and language quality remain unmeasured. Missing coverage, gaps, truncation and unsupported publications yield a partial outcome. A changed monitor version or action count revokes pending task publication.

To cancel pending task publications, inspect the current generation and run `task cancel evening-water stop-1 --expected-generation N`, replacing `N` with that exact value. A stale generation conflicts. Repeating the same cancellation request and expected generation changes nothing. Cancellation preserves committed findings and never stops an independent schedule, capture, monitor or shared processing job. No task mutation is exposed through MCP. See [finite evidence execution](decisions/0067-task-evidence-execution.md) for the bounded contract and verification requirements.

### Finite task collection

```text
sigy --data-dir PATH_TO_LIBRARY task collect evening-water collect-1 --source north:v1 --source south:v1 --start-ms 1790812800000 --seconds 60 --max-bytes 1048576 --expected-generation 0
sigy --data-dir PATH_TO_LIBRARY task collection evening-water
sigy --data-dir PATH_TO_LIBRARY task cancel-collection evening-water stop-collection-1 --expected-generation 1
```

Replace the example's sources and timestamps with registered source revisions and your intended window. The monitor must already follow those sources and have explicit capture limits. `task collect` grants one or two new once schedules, with a shared UTC start, duration and byte ceiling in this CLI. The start must be on a whole second, each duration is 1 to 900 seconds, and each byte ceiling is 1 to 256 MiB. Every full planned interval must fit inside the task window. The aggregate duration and byte ceiling must fit the frozen monitor's lifetime capture bounds; its remaining shared daily and lifetime caps are checked again at actual admission.

One task receives one lifetime collection grant, starting at generation 1. Exact replay creates no additional schedule or reservation. The service owns the schedules after the client exits. An ended window stays missed, and a late admission retains the original plan and records its prefix gap. Full planned seconds and maximum bytes are reserved before connection and never refill after failure, restart or cancellation. `task collection` shows only the grant's exact schedules, occurrences and recording identities, with current recording states and cancellation or scope-change holds. It does not adopt unrelated recordings from the same source.

`cancel-collection` has its own generation, separate from publication cancellation. It stops future admissions and preserves already admitted recordings, reservations and independently authorized work. Any new monitor version or action, including a refused proposal or processing-pause action, changes the task's frozen scope and holds its future collection. Already admitted captures continue; independent monitor-owned schedules retain their existing pause behavior. Task-owned schedule rules cannot be revised through ordinary schedule commands.

Collection alone starts no task-owned recognition, translation or planning model; `task process` grants that separately. A monitor may process a recording under its separately saved policy. Existing checkpoints still observe that monitor's broader window rather than just task-owned captures. Use recording inspection to assess published media, gaps and retention. See [task-owned collection](decisions/0069-task-owned-collection.md) for authority, recovery and remaining work.

### Finite task processing

```text
sigy --data-dir PATH_TO_LIBRARY task process evening-water process-1 --recognition-profile turbo-q5-cpu --translation-profile hy-mt2-cpu --translation-target en --max-audio-seconds 120 --expected-generation 0
sigy --data-dir PATH_TO_LIBRARY task processing evening-water
sigy --data-dir PATH_TO_LIBRARY task cancel-processing evening-water stop-processing-1 --expected-generation 1
```

Replace the example's profiles with existing local profiles from `analysis profile list` and `analysis translation-profile list`. `task process` needs an existing collection grant and a current task scope. It binds the named profiles, their stored hashes, an optional `--translation-target` (requires `--translation-profile`; defaults to `en`), and one lifetime recognition audio allowance of 1 to 1,800 seconds across the task's collected recordings. Omit `--translation-profile` to recognize without translating. Paid allowance is zero. One task receives one processing grant, starting at generation 1; exact replay changes nothing and a changed request conflicts.

The running service then processes only the grant's exact collected recordings, after the client exits. When a recording completes and is retained, the service pins it and admits one canonical recognition job. When that job publishes text, it admits translation of that exact transcript revision. Each admission commits the job, the task's immutable receipt, its job interest and its audio charge together before any worker starts. A compatible job already admitted by a monitor or direct request is shared; each authority charges its own allowance once. Two tasks cannot currently own the same collection recording/job because collection occurrences are globally unique. A failed, missed or expired recording, a recording longer than the remaining allowance, a failed recognition and a transcript without text are recorded once as refusals. The allowance never refills after failure, restart or cancellation.

`task processing` shows the grant, its receipts, the audio charged, each job's current state, historical interest counts and withdrawn task count. Historical counts do not establish current surviving authority. `cancel-processing` has its own generation. It stops future task admissions only; admitted jobs and direct or monitor interests continue. Any new monitor version or action holds future task processing as it holds collection. A grant stamped later than the service clock holds until time catches up. Finished jobs are not language quality or semantic task success. No task mutation is exposed through MCP. See [task-owned processing](decisions/0072-task-owned-processing.md).

### Task evidence

```text
sigy --data-dir PATH_TO_LIBRARY task evidence evening-water
```

`task evidence` reconciles the collection grant through task processing to literal evidence, read-only. Each collected entry shows its schedule state, exact recording, recorded audio, uncovered time (planned but not recorded) and unprocessed time (recorded but without task recognition coverage), the task's recognition and translation receipts with live job states, the transcript revision the task's own recognition published and the translation of that revision. Citations are literal matches of the frozen monitor version's terms in those exact revisions; a later correction is not substituted. The outcome is `pending` while collection or processing can still advance, `cited` when every planned entry was recorded, recognized and translated and at least one passage matched, `no_literal_match` when coverage and processing are complete without a match, and `partial` otherwise, with reasons such as `capture-missed`, `uncovered-time`, `processing-not-granted`, `recognition-failed`, `no-recognized-text`, `translation-skipped` or `untranslated-cues`. An exhausted or truncated scan is partial with unknown remainder even while collection or processing remains pending. Literal citations are not semantic support, and wording, language and translation quality remain unmeasured. Use `task freeze` and `task publish` below to publish this exact task evidence. `task checkpoint` and `task execute` retain the separate broader monitor observation path.

### Exact task snapshots and publication

```text
sigy --data-dir PATH_TO_LIBRARY task freeze evening-water freeze-1 --expected-snapshot 0
sigy --data-dir PATH_TO_LIBRARY task snapshot evening-water 1
sigy --data-dir PATH_TO_LIBRARY task publish evening-water publish-1 --snapshot 1 --max-findings 4 --expected-generation 0
sigy --data-dir PATH_TO_LIBRARY task execution evening-water
sigy --data-dir PATH_TO_LIBRARY task briefing evening-water
```

Freeze stores only this task's collected recordings, processing receipts, exact published revisions and literal citations. It grants no work authority. Pending work is frozen as observed; later completion and corrections do not expand the snapshot. Fresh observations require the current scope and exact expected snapshot ordinal. Old checkpoints and exact snapshots share 128 lifetime observation slots, with separate ordinal sequences. Exact replay reads the original observation after scope drift or clock regression.

Publication requires a frozen snapshot and an explicit finding ceiling of 1 to 64. It shares the task's single lifetime run allowance with `task execute`; the two commands cannot grant separate runs. Findings and receipts commit together. Original-only citations without the required translation become explicit skipped outcomes. `task briefing` reads exactly the successful run-owned findings and that snapshot's frozen collection coverage, including pending work, gaps and omitted remainder. Broader monitor coverage remains a separate live read. The finite workflow's completion does not establish semantic success, translation quality or independent corroboration. See [exact evidence and publication](decisions/0078-exact-task-evidence-publication.md).

### Withdraw a task's processing interests

```text
sigy --data-dir PATH_TO_LIBRARY task withdraw-processing evening-water stop-1 --expected-processing-generation 1 --expected-withdrawal-generation 0
sigy --data-dir PATH_TO_LIBRARY task withdrawal evening-water
```

This explicit operation stops future task processing admission and withdraws only that task's existing interests. Direct, monitor and conservatively preserved legacy authority keep shared jobs running. Unshared queued work is cancelled; an unshared running native job remains cancelling until its contained process group is proven empty and finalization commits. Existing audio charges never refill. `cancel-processing` retains its earlier admission-only behavior. A previously cancelled processing grant uses expected processing generation 2 for this separate withdrawal; replay retains the original expected parameters.

Restart without a committed native completion proof retains a visible unresolved hold, leases and scratch. New native claims and global scratch cleanup wait; capture, control, inspection and independent verification remain available. This is conservative preservation, with no automatic reconstruction or release of an unknown process-group obligation. Processing withdrawal does not cancel collection or publication. See [interest withdrawal and native completion](decisions/0079-task-interest-withdrawal.md).

### Local task planner

```text
sigy --data-dir PATH_TO_LIBRARY task planner-profile add local-plan --runtime-dir PATH_TO_LLAMA_CPP --model PATH_TO_GGUF --threads 4 --memory-mib 3072 --wall-seconds 30 --max-output-bytes 4096
sigy --data-dir PATH_TO_LIBRARY task planner-profile list
sigy --data-dir PATH_TO_LIBRARY task plan plan-001 --task evening-water --request-id req-001 --profile local-plan --max-steps 4 --max-calls 4 --max-no-progress 2
sigy --data-dir PATH_TO_LIBRARY task plan-status plan-001
sigy --data-dir PATH_TO_LIBRARY task cancel-plan plan-001
```

`task planner-profile add` hashes a local `llama.cpp` runtime directory (`--executable` defaults to `llama-completion` / `llama-completion.exe`) and GGUF model, pinned to the versioned reusable skill `monitor-observation-plan-v1` (`--wall-seconds` 1 to 60, default 30; `--max-output-bytes` 256 to 16,384, default 4,096; `--memory-mib` default 3,072). `task plan` requires a running service and executes one bounded, zero-spend planning loop strictly inside an existing immutable `TaskSpec` scope (`--max-steps` 1 to 16, default 4; `--max-calls` 1 to 16, default 4; `--max-no-progress` 1 to 4, default 2). Each planner call runs in a contained local process (`--offline -dev none -ngl 0`) under `Planning` non-capture host headroom, wraps untrusted goal and cue data in `<UNTRUSTED_OBSERVATION_DATA>`, parses closed typed proposals (`ObserveCheckpoint`, `FreezeEvidence`, `PublishBriefing`, `Abstain`, `Done`), and validates every step against current task state before any catalog mutation. The planner cannot modify budgets, add sources, widen windows, run shell commands, or open paid routes. `task plan-status` inspects the durable plan state and append-only step log (storing proposal digests and validation outcomes without hidden chain-of-thought); `task cancel-plan` cancels a running plan and releases its resource claim. Interrupted plans recover on service startup. Local planner commands are not exposed as MCP mutations, and real LLM planning quality remains unqualified. See [Decision 0133](decisions/0133-local-task-planner-report-bundles-and-diagnostics.md).

## Provenance report bundles

```text
sigy --data-dir PATH_TO_LIBRARY service stop
sigy --data-dir PATH_TO_LIBRARY report bundle-briefing dam week --out NEW_BUNDLE_DIR
sigy --data-dir PATH_TO_LIBRARY report bundle-task evening-water --out NEW_TASK_BUNDLE_DIR --include-audio
sigy --data-dir PATH_TO_LIBRARY report bundle-finding dam world --out NEW_FINDING_BUNDLE_DIR --include-audio
sigy report verify NEW_TASK_BUNDLE_DIR
sigy --data-dir PATH_TO_LIBRARY report export-knowledge dam --out NEW_OKF_DIR
sigy report verify-knowledge NEW_OKF_DIR
```

`report bundle-briefing`, `report bundle-task`, and `report bundle-finding` write a self-contained, redacted `sigy-report-bundle-v1` directory to a fresh `--out` path. Stop the service first because export opens the library lock. Each bundle contains `provenance.json` (redacted source origins only; full URLs, credentials, local filesystem paths, and raw SQLite databases are omitted), optional verified retained segment audio under `media/` when `--include-audio` is passed (checked against `recording_intervals.sha256`, 128 MiB cap), and a manifest-last `manifest.json` of exact file sizes and SHA-256 digests.

`report verify` runs completely offline without `--data-dir`, a catalog, or network access. It enforces path containment, refuses symlinks and Windows reparse points, checks the exact file inventory and SHA-256/byte counts, and cross-checks internal citation and audio digests. `report export-knowledge` writes a byte-deterministic, redacted `sigy-okf-v1` Markdown (`index.md`, `topics/MONITOR.md` with OKF v0.2 YAML frontmatter pinned to commit `0b87c52c6ef999286c745e19998fdfcd03d5dbee`) and `provenance.json` bundle, and offline `report verify-knowledge` validates file hashes, frontmatter safety, internal links, and non-executable guarantees with zero catalog access. SHA-256 manifests detect tampering and corruption; they are not cryptographic publisher signatures. See [Decision 0133](decisions/0133-local-task-planner-report-bundles-and-diagnostics.md) and [Decision 0146](decisions/0146-knowledge-memory-context-okf-and-host-profiles.md).

## Private diagnostics

```text
sigy --data-dir PATH_TO_LIBRARY diagnostics status
sigy --data-dir PATH_TO_LIBRARY diagnostics tail --limit 32
sigy --data-dir PATH_TO_LIBRARY diagnostics clear
sigy --data-dir PATH_TO_LIBRARY service stop
sigy --data-dir PATH_TO_LIBRARY diagnostics export NEW_SUPPORT_DIRECTORY
```

Sigy writes bounded local diagnostic records to a private `<library>/diagnostics/` directory (`0700` directory and `0600` files on Unix; symlinks and reparse points refused), strictly outside `catalog.sqlite3`, `media/` DVR quota, and `library backup`. The ring rotates across at most two JSONL files (`current.jsonl` and `previous.jsonl`) of 512 KiB each (1 MiB total ceiling). Records use a closed allow-list of component, static stage/outcome, error class, and sanitized entity ID; URLs, headers, prompts, transcripts, translations, credentials, raw filesystem paths, and raw OS error strings are excluded. Recording is fault-isolated so disk pressure or permission faults on diagnostics never block capture, retention, or accounting.

`diagnostics status` reports ring file count, bytes, readable events, corrupt lines, dropped counts, and any fault. `diagnostics tail` prints up to `--limit` (1 to 64) recent redacted events. `diagnostics clear` removes rotated diagnostic files without touching the catalog, ledger, or media. `diagnostics export` (also available as `sigy doctor --export-support NEW_SUPPORT_DIRECTORY`) requires stopping the service first and writes a redacted local `sigy-support-bundle-v1` directory with zero network egress. Diagnostics mutations are not exposed through MCP. See [Decision 0133](decisions/0133-local-task-planner-report-bundles-and-diagnostics.md).

## Publication changes

```text
sigy --data-dir PATH_TO_LIBRARY changes --limit 32
sigy --data-dir PATH_TO_LIBRARY changes --since EPOCH:SEQ --json
sigy --data-dir PATH_TO_LIBRARY changes --since EPOCH:SEQ --allow-truncated --json
```

`changes` reads the durable, transactional, identity-only `publication_log` (`schema v60`, `IPC v64`) in commit order without contacting networks or returning transcript or feed text payloads. It covers ten closed kinds (`transcript_revision`, `translation_revision`, `transcript_correction`, `finding`, `briefing`, `claim_revision`, `task_publication`, `task_withdrawal`, `job_failed`, and `job_interrupted`) and excludes high-frequency segment seals. Retention defaults prune rows beyond 10,000 entries or 30 days, and catalog restore rotates `log_epoch`. Passing an expired cursor or a cursor from another epoch exits `1` with `Next: sigy changes --json` unless `--allow-truncated` restarts from the earliest retained sequence (`truncated=true`). See [Decision 0144](decisions/0144-publication-log-and-design-pass.md).

## Listening

For a cached direct-audio station, use a UUID from `radio search`:

```text
sigy dvr set-decoder ABSOLUTE_PATH_TO_FFMPEG
sigy doctor
sigy play STATION_UUID
sigy stop
```

`play` requires the running service, a configured decoder and enforceable native limits. It uses the station's one exact audio revision. If none is registered, the explicit command registers `station-STATION_UUID:v1` with redirects denied, then uses the bounded direct-listen path. Multiple registrations, HLS and unknown stations require explicit source selection instead. No favorite is required. It prints fresh listen and revision IDs; registration can remain after a failed listen. `--destination null` decodes without acoustic output. Windows live `system` output uses the same fixed native helper as retained playback and does not require an FFmpeg Windows output muxer. macOS live and retained `system` output use the bounded CoreAudio helper. Linux `system` output still needs a usable local FFmpeg output adapter. Completed Windows JSON also reports negotiated output, estimated presentation and native closure separately from decoder progress. Null decoding proves no audibility.

`stop` requests service cancellation of the latest quick/panel listen in the same library. Explicit `listen stop LISTEN_ID` remains available. Neither stops recordings. `play --cancel-on-stdin --parent-pid PID` supports launchers; Ctrl-C requests the same orderly listen stop. A stop request, decoder completion and native drain remain separate observations. Quick and panel playback share a private session hint; that hint is not authoritative playback evidence.

```text
sigy --data-dir PATH_TO_LIBRARY listen file morning-001 --destination null
sigy --data-dir PATH_TO_LIBRARY listen file morning-001 --destination system --seek-us 500000
sigy --data-dir PATH_TO_LIBRARY listen file morning-001 --destination null --request replay-morning
sigy --data-dir PATH_TO_LIBRARY listen file morning-001 --seek-us 125000 --end-us 375000 --destination null --request excerpt-morning
sigy --data-dir PATH_TO_LIBRARY listen finding topic-watch finding-001 --destination null --request cited-morning
sigy --data-dir PATH_TO_LIBRARY listen reader show replay-morning
sigy --data-dir PATH_TO_LIBRARY listen reader list
sigy --data-dir PATH_TO_LIBRARY listen reader stop replay-morning --generation 1
```

Retained playback requires the background service and a configured decoder. The service protects and reads one sealed interval; the client receives a private byte stream. `--destination null` discards samples and retains the existing headless path. On Windows, retained `--destination system` uses a supervised local CPAL output helper with the current default floating-point mono/stereo device at 8 to 192 kHz. Unsupported or changed endpoints refuse without fallback. Other platforms and direct live listening retain their existing decoder-output paths. `--seek-us` is a recording-timeline offset, including any gaps; it is converted to the selected file's relative offset. Playback ends at that interval's end without stitching another segment. Actual endpoint qualification and current gate outcomes belong in [active work](development/progress.md); this implemented adapter establishes no acoustic-delivery or platform-support claim. See [bounded Windows output](decisions/0084-bounded-windows-audio-output.md).

An explicit `--request` makes replay inspectable: repeating the same request returns its stored receipt and starts no audio. Omit it or choose a new ID for another playback. Ctrl+C stops client decoding and requests the exact reader's stop. Original-file protection remains until actual service reader closure; an uncertain restart preserves a visible `recovery_held` receipt and can hold reclamation. Show/list remain read-only after service exit. Stop requires the service and the inspected generation. At most four unresolved readers and 4,096 lifetime receipts are admitted per library. See [protected retained readers](decisions/0083-protected-retained-readers.md) for bounds and limitations.

`--end-us` requests an exclusive excerpt end on the recording timeline. The complete range must fit one sealed, retained segment with no overlapping gap; the end may equal its sealed edge. Changed ends or request modes conflict under the same ID. `listen finding MONITOR FINDING` requires `--request` and resolves that exact stored citation atomically. A stale revision remains the cited revision; expired, released or missing media refuses fresh playback without deleting history. See [exact excerpts](decisions/0087-exact-retained-excerpts.md).

`listen file` and `listen finding` also accept `--cancel-on-stdin` and `--parent-pid`. Without those flags, playback keeps its blocking path. The terminal uses them for one foreground listen. In Recordings, `P` then `y` plays one whole retained recording that is not capturing. In Findings, `P` then `y` plays one cited interval when the loaded page stores one. Both children use `--destination system` and a new request ID. Enter, selection, filters, reload, and Back do not start a listen. In Recordings, `,` and `.` move across sealed intervals already on the loaded map and write nothing. `I` then `y` plays that interval's own half-open bounds with one `listen file`, passing `--seek-us` only when the start is above zero and always passing `--end-us`. The open object, a released interval, an overlapping gap, an empty length, a partial map, and a recording that is not reserved or retained start nothing. A sealed earlier interval can play while capture is still running when its object is not the open object. That listen stores an end, so it does not hand off. `K` then `y` records one hold on that same sealed interval and starts no playback. A repeated confirmation records another hold. A range that includes a gap stays on `record hold`. `L` then `y` plays the newest playable sealed interval on that map. The listen starts at that interval and passes no `--end-us`, so the existing handoff can continue. A whole-segment listen already at or after that start is not restarted. The exclusive end is not a seek target. Press `g` on a loaded non-truncated Recordings timeline to open the free-form retained range editor: `Tab`/`Shift-Tab` switches between Start and End, `s` cycles step size (`1s`, `5s`, `10s`, `60s`), Left/Right or `[`/`]` nudges the active edge, `P` or Enter plays a contiguous gap-free sealed range (refusing gaps, open tails, released segments, and truncated maps), `K` previews intersecting gaps and records a multi-segment hold, and Esc cancels. While the child decodes, stderr carries `decoder-timeline-us N` at most once per second of decoder output, plus a later final frame. The `Retained:` row shows `decoder N us`. That number is FFmpeg output time from the admitted start. It is not the metadata playhead and does not prove audible output. Capital `H` pauses that listen at the latest decoder sample, and the next `H` starts one `listen file` at that recording-timeline position. A finding resume keeps the cited end. The new reader receipt does not carry the finding citation. A missing sample, a position outside the admitted range, a second press while the client is still stopping, and a listen that no longer matches write nothing. Child exit is not a pause and does not prove the device is silent. `S`, quit, and a new confirmed play clear that hold. Capture keeps running. `[` and `]` seek ten seconds inside the admitted range. A step that would leave that range does not stop the listen. Exit with no decoder sample keeps the previous position and writes no reader. When that whole segment's reader completes, the terminal reads the recording once per second. A sealed interval starts one new `listen file` at the segment's exclusive end. Up to 3 seconds before the end of a sealed segment, bounded one-segment prefetch may pre-admit the next contiguous sealed segment (never reading open tails, gaps, released segments, or cited findings, falling back cleanly if host resources or reader slots are full, and cancelling on `H`, `[`, `]`, `S`, replacement, or `q`). The open tail waits and starts no decoder. The wait ends after 30 minutes. A gap, a released edge, or a capture that is no longer running starts nothing. A cited listen does not continue. `H`, `[`, `]`, `S`, quit, and a new confirmed play cancel the wait and do not call `listen pause` or `listen seek`. Exit with no decoder sample keeps that edge and writes no reader. See [DVR range selection and prefetch](decisions/0132-resolved-places-source-maintenance-and-dvr-range.md), [latest sealed interval](decisions/0115-latest-sealed-interval.md), [confirmed interval hold](decisions/0114-confirmed-interval-hold.md), [confirmed sealed interval](decisions/0113-confirmed-sealed-interval.md), [latest-sealed follow](decisions/0112-latest-sealed-follow.md), [heard segment handoff](decisions/0107-heard-segment-handoff.md), [heard seek](decisions/0106-heard-seek.md), [heard pause](decisions/0105-heard-pause.md), [terminal retained playback](decisions/0102-terminal-retained-playback.md) and [decoder timeline](decisions/0103-decoder-timeline.md).

Explicit excerpts select counted PCM samples after resampling and require the exact frame count. Silent excerpts use 48 kHz stereo and open no device; Windows system excerpts use the negotiated helper profile. Every requested native limit must be enforceable; other system-output adapters and uncontained hosts refuse this new path. Legacy requests without an end retain their prior behavior. The same-rate WAV witness is not compressed-format, other-rate or platform qualification.

The report separates raw decoder progress, requested range, reader outcome, operation failures, native closure and Windows output evidence. Output reports include underruns, output-only clipped samples and estimated presentation; successful native completion does not prove sound heard at a device. An excerpt can complete while its full-object transfer ends early, with both outcomes visible. If service loss or a cleanup deadline prevents observing original-reader closure, the command fails while preserving already observed decoding/native results and its last admitted receipt. JSON reports `reader_closure_failure`; inspect that exact request with `listen reader show` after reconnecting. Only actual service reader closure can release original-file protection; output reports cannot. Playback does not stop recording, change retention or reserve quota. Partial files and open tails are not playable. `record metadata` emits a versioned JSON sidecar. Reusing a recording ID reconciles its recording request independently of playback IDs.

```text
sigy --data-dir PATH_TO_LIBRARY listen source live-001 --revision demo:v1 --destination null
sigy --data-dir PATH_TO_LIBRARY listen status live-001
sigy --data-dir PATH_TO_LIBRARY listen stop live-001
```

The service fetches the bytes. This client decodes a private local pipe and does not receive the source URL. Reusing the listen id does not open the source again. A playlist response or interleaved ICY metadata fails before decode. The session is not a recording and does not reserve quota. Restart marks a running listen interrupted and does not resume it. Stopping it does not stop a recording. See [direct listen](decisions/0011-direct-listen.md).

## List explorer

With an empty station cache, Home and Find stations show country selection, an explicitly confirmed directory fetch, and why random exploration is unavailable. Esc dismisses the guidance for this client. For scripts and agents, use `sigy --data-dir LIBRARY mcp` or commands with `--json`. Noninteractive `tui` guidance uses a cache-only JSON search; `--fetch` is the explicit network step.

Press `:` to search actions across all screens, including Go to entries, or `?` to search this screen's keys. Type a case-insensitive substring, use Up/Down to select, Enter to run, and Esc to close. Typing never triggers shortcuts. Other-screen actions say which screen to open first. Selection refusals and confirmations use the existing action paths. At 80 by 24 or larger the workspace stays visible around the popup; smaller terminals use the full screen. See [discovery guidance and action search](decisions/0125-discovery-guidance-and-action-search.md).

Start with explicit filters using `sigy tui --country Canada --tag jazz`, or use `sigy tui NAME` for a name substring. These startup filters read the cache only. `R` previews one filtered directory request; `y` confirms and `n`/Escape cancels. Browsing and the current play stay available while a bounded observer follows the service-owned fetch. The printed request ID remains durable after observation ends or the explorer closes. `r` reloads local/service state; it does not submit another fetch. Favorites are local choices, so leave favorites-only mode with `v` before fetching. Empty/no-match guidance uses the applied filters and your custom library path. If a POSIX locale supplies a known territory, setup may print an optional country command without selecting or fetching it.

In Explore (`1`), Globe (`7`) and Live (`2`), `P` offers a confirmation for the selected station; `y` starts an explicit play and `n` or Escape cancels the offer. Confirmation binds the frozen station UUID and can register its first audio revision and contact its stream. `S` requests a listen stop. These keys are held while editing search/filter text. Player status is requested at most once per second through an independent bounded observer. A delayed player reply leaves local navigation, resize, stop intent and quit available. Stop closes owned client stdin promptly and targets the last observed exact listen ID; repeated keys follow the same receipt. Missing identity or uncertain delivery stays unresolved. After an uncertain stop, a fresh same-ID running receipt enables another explicit S retry; accepted stops are not resent while draining. Search, linked context, monitor, finding and reload reads use one bounded observer. Resize, Back, stop and quit keep working while a read is delayed, and a late success or failure cannot replace a newer view. A favorite change uses a separate observer and is not cancelled or replayed when reads are replaced. Child diagnostics remain bounded and replacement waits for their drain. Quitting closes the play client's stdin and its parent fence also detects abrupt exit; the service and recordings keep running. Device output, graceful drain and platform support retain their own qualification requirements.

In Explore (`1`) or Globe (`7`), Enter inspects the selected station from the current cached page. Up/Down scrolls full directory metadata; Escape or Backspace returns to the same query, page, station and focus. Wide nonlinear terminals keep results beside the pane. While inspecting, browser/filter/favorite keys are held. Opening and closing send no request and start no player. Press `i` to inspect exact linked registrations and recording metadata, with the same four-by-four bounds as `radio linked`. The frozen UUID, catalog namespace/revision/comparison and request generation fence replies. Catalog drift refuses that read; failures preserve any earlier linked observation. Directory language, location and health remain listing observations. [Focused context](decisions/0082-focused-station-context.md) and [exact linked context](decisions/0085-exact-linked-station-context.md) record these boundaries.

![Station list rendered from a real cached directory page](images/explorer-list.png)

These interface renders show the 2026-10-02 application over one retained 16-station directory page. The cache age and idle playback remain visible; they are not a live station survey. Current filter controls are described below.

```text
sigy --data-dir PATH_TO_LIBRARY tui
sigy --data-dir PATH_TO_LIBRARY tui --reduced-motion --monochrome
```

In Explore (`1`) and Globe (`7`), `F` opens the cached-station filter editor. Combine station name, country name/code, directory language, directory tag, upstream check success and favorites. `Tab`/`Shift-Tab` or up/down select a field, `Space` toggles a yes/no field and `Ctrl-U` clears it. `Enter` explicitly applies a cache read; `Esc` discards the current draft and returns to results. `/` edits only the station name. From results, `x` clears every filter and requests page 1.

Press `e` from results in either workspace to choose uniformly from all cached stations with coordinates under the applied filters, including stations beyond the displayed page. The globe cuts directly to the pick and stops turning. Reduced motion uses the same immediate cut; `NO_COLOR` keeps the ordinary monochrome presentation. The result names the eligible count and labels directory coordinates approximate. `e` picks again and `g` opens the first cached page. Playback and capture are unaffected; `P` still requires confirmation. See [random exploration](decisions/0094-random-cached-exploration.md).

Displayed rows retain their applied filter scope until a matching successful response arrives. Invalid input, failed reads and disconnects keep the last results. `r`, `n` and `p` use the applied scope. Country accepts a unique name, a two-letter code such as `CA` or `FR`, or blank for all. `C` opens the offline worldwide country picker even with an empty station cache, preserving its previous query, page, locale and selection during this client session. Type to filter; Up/Down selects, Left/Right pages, Tab/Shift-Tab cycles display locales and Ctrl-U clears to the full reference. Enter selects into the filter draft; Enter again explicitly applies the cache query. Escape from the picker returns unchanged to the editor; Escape from the editor discards the draft. Right on the country field opens this same picker. In Explore (`1`) and Globe (`7`), `G` opens the offline major-city and capital picker (scoped to the active country when set). Type to filter, Up/Down selects, Left/Right pages, Tab/Shift-Tab cycles the eight display locales, `[`/`]` steps the search radius across `10`, `25`, `50` (default), `100`, `250`, `500`, and `1000` km, Ctrl-U clears the query and then clears an active place filter, Enter applies the local-cache radius filter and centers the Globe, and Escape cancels without changing filters or contacting any network. Language and tag match whole directory labels, not recognized speech. Upstream health is a dated directory observation, not local playback validation. Filtering contacts no station and does not fetch the directory. See [terminal cache filters](decisions/0077-terminal-cache-filters.md), [offline country selection](decisions/0080-offline-country-reference.md), and [resolved place discovery](decisions/0132-resolved-places-source-maintenance-and-dvr-range.md).

`sigy tui` opens on Home unless a country, name, language, tag, or health filter is set, and renders a read-only "Since last visit" publication count summary alongside the eight tasks when `publication_log` entries exist. It is the list explorer on Ratatui 0.30.2 with the Termina 0.3.3 backend. Selection and Enter do not start audio, capture, a fetch, or a click. Recordings and Findings start one retained listen only after `P` then `y`. Quit does not stop the service. Home lists eight tasks in number-key order: `1` Find stations, `2` Listen, `3` Recordings, `4` Watch topics, `5` Findings, `6` System, `7` Globe, and `8` Jobs. Enter opens the selected task. Digits `1` through `8` jump. `0` returns Home. Esc or Backspace goes up one level, and from a task it returns Home. From Home, `e` opens Globe when the random read is submitted and stays on Home when it is not. Leaving a monitor detail closes it, so the next Watch topics visit shows the list. That row says `Not loaded` until the list has been read, then it counts topics, including zero. The key overlay says Esc or Backspace goes up one level. At 60 columns and at least 16 rows a breadcrumb reads `Home`, or `Home /` plus the task. Below 60 columns or below 16 rows the connection line names Home or the task and there is no separate breadcrumb row. Left and right arrows cycle tasks when a task is open. The first line says whether the explorer reads through the running service or, with no service, the local catalog. The help line follows the current task and still ends `? more`. From Find stations, Globe, Recordings, or Findings, Space opens an action menu for the selection. At 40 columns by 12 rows or larger, a confirmation names its target in a dialog and keeps the status sentence. Below that size the status sentence is the whole prompt. Opening Listen reads cached favorites once and starts no playback. Enter or `P` then `y` plays the selected station. `f` favorites that station. Stations started in this client stay listed until the client exits. `H`, `[`, and `]` are listed on Listen only while a retained listen is active. Recordings lists one row per recording. Enter opens its timeline. Esc returns to that list. A narrow pane shortens the revision id so the state and the length stay whole. The exact microsecond range stays on the timeline.

The station list uses the available height and aligns the name, favorite, directory health and directory language columns by terminal cell width. Long names end in `~`. Station IDs appear when the whole ID fits, from about 115 columns. While the list has focus, the selected row is drawn reversed; elsewhere `>` marks it. `n` and `p` turn through pages of up to 16 cached stations in name order, using the same cursor as `radio search --order name --after`; `r` reloads the current page. A new search or the favorites filter returns to page 1. A changed catalog or stale reply keeps previous rows and applied filters. Press `g` in Explore (`1`) or Globe (`7`) to open the first cached page; close an active filter editor first with Escape. (On a loaded Recordings timeline, `g` instead opens the free-form retained range editor.) Wider views show catalog revision, page and snapshot age. Paging reads the local cache only. Empty views name the command to run, such as `sigy init --radio` for an empty cache. Quota sizes are decimal, matching `dvr configure --quota-gb`.

The default drawing uses the terminal palette for connection, health, favorites, and focus without using ANSI cyan slots (6 or 14; `Tone::Accent` uses bold default foreground and selected non-live globe markers use `BOLD | REVERSED`, [Decision 0144](decisions/0144-publication-log-and-design-pass.md)). The words stay, so the screen still reads with color removed. `--linear` uses one reading order and gives each station two lines with every value labeled. It keeps semantic color unless `--monochrome` or `NO_COLOR` is also set. `NO_COLOR`, `--monochrome`, and `--color=never` select monochrome. `TERM=dumb` selects monochrome for other command output. `--color=always` requests color even when stdout is not a terminal. Human command output uses the same roles on a terminal and stays plain when piped or when `--json` is set. `FORCE_COLOR` can request color for a pipe, and `NO_COLOR` still wins. Any non-empty `SIGY_REDUCED_MOTION`, `SIGY_LINEAR`, `SIGY_MONOCHROME`, or `SIGY_HIGH_CONTRAST` selects that mode; an empty value leaves it off. `--high-contrast` bolds emphasis. Failure and live roles keep their color when color is on, and other roles use the terminal's default foreground. `--inspect PATH` draws one frame, writes a size report, and exits when stdin and stdout are both terminals and `TERM` is not `dumb`. A pipe, a redirect, or `TERM=dumb` prints `The explorer needs an interactive terminal.` and `Next:` with a non-interactive search command, then exits 1. That refusal writes no escape sequence and does not change terminal modes. `--json` puts the same words in one stderr object with `error` and `next`. Watch topics, Findings, and Jobs are read-only workspaces; finding enumeration is pending. See [terminal usability](decisions/0076-terminal-usability.md).

Press `5` for Findings. The first open reads the stored claims list and writes nothing. A second `5` while Findings is already open stays on that screen. `/` still looks up one named stored citation as `MONITOR FINDING`. A loaded finding leads with the finding, the transcript state, the cited interval as a clock range, the original, and English. `d` shows the full text, boundary notes, and the exact microsecond interval. The claims list and the summary do not show a microsecond range. Arrows scroll the original script, uncertain English, exact revisions, stale flags and cited media interval. Long text wraps without splitting graphemes; each displayed script is limited to 4,096 characters. Press `o` to inspect the cited recording's metadata and select its timeline in Recordings. A recording that was not already selected opens at its first sealed interval. The same recording keeps a chosen interval the loaded map still contains. The original state is the stored statement at publication. Current catalog availability is checked separately and does not verify a file or guarantee playback. Failed or mismatched reads preserve the previous citation. Escape leaves the editor, and `q` quits outside editing. These actions publish no finding and start no capture or processing. `P` then `y` plays the cited interval when one is stored. Enter and `o` do not play. A missing interval starts nothing. See [terminal finding navigation](decisions/0063-terminal-finding-navigation.md) and [terminal retained playback](decisions/0102-terminal-retained-playback.md). Press `c` on Findings to open stored claims. The list and one claim are reads. Enter opens a claim, Escape returns, and `r` reloads. That page does not create a claim or start playback. Leaving Findings closes it. `H`, `[`, and `]` still control an already running retained listen.

Press `4` for Watch topics. The arrows select a saved topic. A row names the topic. After that topic has been opened, the row also names the version, paused or active, and the passage count. Enter opens Coverage, one line per source. Tab switches to Passages. A passage row shows the original, English when present, and media time as `m:ss` or `h:mm:ss`. It does not show a microsecond range. Enter on a passage shows revisions and the exact `[start, end)us` interval. `o` opens that recording. Esc or Backspace goes up one level. Passages come from captures started in the last 24 hours. They are not stored findings. Classification stays off. A disconnect keeps the previous snapshot. A policy version change during the read keeps the previous detail so you can retry. The view queues no processing or capture and changes no monitor. See [classification off and monitor inspection](decisions/0061-classification-off-and-monitor-inspection.md) and [Decision 0124](decisions/0124-watch-topics-findings-and-jobs.md).

Press `8` for Jobs. The screen reads running captures, schedule rules, and tasks. Tab switches section. `n` and `p` turn a page of at most 16 rows. Enter shows the same fields as `record show`, `schedule show`, or `task show`. Each row names the `sigy` command that manages that row. A schedule row shows the rule clock in the stored zone. It does not compute the next time the rule will fire. A disconnect keeps the last snapshot and its age. Before the first read the header says the snapshot is unread. No key starts, stops, or changes a capture, schedule, or task. `H`, `[`, and `]` are not listed here. They still pause and seek a retained listen on the other tasks and on Home. See [Decision 0124](decisions/0124-watch-topics-findings-and-jobs.md).

Press `3` for the recordings list. One row names the source revision, or the recording id when that revision is empty, plus the state and a human length. Enter opens the timeline. Esc returns to that list with the same selection. Arrows select a recording from the loaded page; `r` reloads the metadata snapshot. The axis shows `m:ss` from `0:00`. Exact `[start, end)us` stays on the detail line and in `--json`. The bar distinguishes retained audio (`█`, or `#` when plain), unavailable intervals (`░` / `x`), gaps (`╳` / `!`), time not yet published (`·` / `.`) and cells containing more than one state (`+`). Plain mode is linear or monochrome. The open tail is not yet published, and a gap is not audio. If the metadata limit is reached, the axis and bar are unavailable and counts are partial. Selecting or viewing the recording starts no play or capture and grants no retention. `P` then `y` plays one whole retained recording that is not capturing, and `g` opens the free-form range editor across contiguous sealed segments (`Tab` switches Start/End, `s` cycles step size, Left/Right or `[`/`]` nudges, `P`/Enter plays gap-free spans, `K` previews gaps and records a multi-segment hold). This is a metadata view, without waveform or live samples. See [terminal recording timeline](decisions/0062-terminal-recording-timeline.md) and [DVR range selection](decisions/0132-resolved-places-source-maintenance-and-dvr-range.md).

Press `7` for the Globe workspace: an orthographic globe, or with `m` a flat world map, drawn from bundled public-domain Natural Earth coastlines, with geometric night (the sun more than 90 degrees from the zenith) at the explicit UTC instant shown in its header. `h`, `l`, `j` and `k` turn by 15 degrees, and `c` centers on the selected station. Stations on the current filtered page are placed by their directory coordinates, which say where a directory believes a stream is located, not where its speakers or subjects are; the header counts how many stations on the page have coordinates. Stations sharing a terminal cell show a count from `2` to `9`, or `+` for ten or more. The selected station uses `@` even in a shared cell. Every station stays selectable in the result list. Press `N` in Globe (`7`) to toggle the offline `source_declared` news overlay (`+` markers and a `+M/T news (source-declared)` header suffix, keeping the frame byte-identical when OFF and respecting `NO_COLOR`, `--reduced-motion`, and `--linear`). Turning, toggling the overlay, or changing the map contacts nothing. See [the list explorer](decisions/0016-list-explorer.md), [terminal globe](decisions/0044-terminal-globe.md), [terminal station clusters](decisions/0060-terminal-station-clusters.md), and [Decision 0149](decisions/0149-news-integration-music-and-receive-only-signals.md).

![Globe at the documented interface checkpoint with the selected station](images/globe.png)

The same page has coordinates for two stations. The globe uses those directory positions and offline coastlines; its night layer is geometric.

In an interactive color terminal, `s` in the Globe workspace toggles optional slow turning, initially off. The header shows its state. Turning moves east at six degrees per second; `h`, `l`, `j`, `k` or `c` stops it. It pauses in a flat map, hidden pane, small terminal or after five minutes without input, and resumes without jumping. `--reduced-motion`, `SIGY_REDUCED_MOTION=1`, `--linear`, monochrome presentation, `NO_COLOR`, and one-frame inspection keep the globe still. A pipe or `TERM=dumb` refuses the explorer before a frame. `r` reloads local state in every workspace, including Globe. See [optional globe rotation](decisions/0093-optional-globe-rotation.md) and [workspace actions](decisions/0118-workspace-actions.md).

## Desktop panel

For a ready-to-copy Waybar module and six-state CSS, see [desktop integration](desktop.md). Left click opens the explorer; right click requests a listen stop. Linux playback additionally requires the delegated native context and a usable local output; a working read-only bar does not establish either.

```text
sigy --data-dir PATH_TO_LIBRARY panel status
sigy --data-dir PATH_TO_LIBRARY panel status --json
sigy --data-dir PATH_TO_LIBRARY panel bar
sigy --data-dir PATH_TO_LIBRARY panel desk
sigy --data-dir PATH_TO_LIBRARY panel play STATION_UUID
sigy --data-dir PATH_TO_LIBRARY panel play STATION_UUID --cancel-on-stdin --parent-pid PID
sigy --data-dir PATH_TO_LIBRARY panel stop
```

`panel desk` opens a read-only keyboard surface on the same projection. Arrows or Tab move the selection. Enter on a favorite does not play. Enter on Open full Sigy prints `sigy tui` and does not start that process. `r` repeats the read and does not fetch the directory. A pipe or `TERM=dumb` exits 1 with `Next: sigy panel status` before opening the library. The listen station is `unknown` until a catalog lookup exists. See [the quick panel](decisions/0101-desktop-quick-panel.md).

`panel status` and `panel bar` inspect ambient library and service presence for desktop widgets and status bars, such as Waybar on Omarchy (an agentic Arch Linux distribution using Hyprland) or other desktop environments. `panel status` (and `panel desk`) emits human-readable or structured JSON (`unseen_publications`) summaries of service state, directory freshness, bounded favorites, recent publication counts, and active recordings without starting a service or making network requests. `panel bar` outputs a single Waybar-compatible JSON object with `text`, `class`, and `tooltip` fields mapped to deterministic priority states: `offline`, `failed`, `playing`, `recording`, `stale`, or `idle`. Status outputs explicitly declare platform and language qualification limits (`"qualified_platform": false`, `"qualified_linux": false`, `"qualified_omarchy": false`).

`panel play STATION_UUID` enables one-station playback of an existing cached favorite station. Admission requires that the station is cached, marked as a favorite, not an HLS stream, and has exactly one registered audio source revision. It records an active session hint in `panel-session.json` (secured with `0600` permissions on Unix) and cancels cleanly when stdin closes (`--cancel-on-stdin`) or if the launching parent process terminates (`--parent-pid`). `panel stop` reads the active session hint or accepts an explicit `--id` to dispatch an orderly stop through the background service and settle the session file. See [Omarchy and desktop panel integration](decisions/0088-omarchy-desktop-panel.md).

## Agents

`sigy mcp` speaks MCP 2026-07-28 on stdio. The portable package is `agent-plugin/`, in the Agent Plugins 1.0.0 layout. The server library is the `--data-dir` from startup. A tool cannot point at another directory, change a budget, or run a shell command. Discovery tools include read-only `radio_places` (offline GeoNames lookup) and radius slots on `radio_search`. Catalog inspection tools `news_list`, `news_items`, `news_show`, `news_translations`, `news_geo`, `music_summary`, `signal_list`, `workbench_lessons`, and `crypto_algorithms` read stored catalog entries or built-in offline definitions only and never add sources, fetch feeds, geotag, transmit, generate or expose crypto keys, reveal withheld challenge answers, modify guidance, access monitor findings/briefings, or access the opt-in anomaly lens. Analysis tools let an agent queue local recognition and translation with profiles you configured (accepting optional canonical `target` tags on `analysis_translate`, `analysis_translation`, and `analysis_search`), then read the results; no tool adds a profile or a paid provider. `analysis_search` reads stored text across the library with the same bounds as `analysis search` and publishes nothing. Monitor tools read monitors, coverage and matches and record proposals as `model`; no tool creates or revises a monitor. Source maintenance mutations, local task planner mutations, and diagnostics mutations stay off MCP. See [agent plugin](decisions/0021-agent-plugin.md).

`listen_file` accepts an optional bounded `request` replay ID. `listen_reader_show` and `listen_reader_list` inspect its durable receipts without new work. No reader-stop tool is added; the existing library and finite tool-process limits remain in force.

`doctor`, `analysis_search`, `monitor_matches`, `monitor_coverage`, `analysis_transcript` and `analysis_translation` declare an `outputSchema` in `tools/list`. Their `structuredContent` preserves the complete CLI JSON snapshot. Failures without a snapshot use `{ "error": "message" }`; failed doctor checks retain the report and set `isError`. The [checked-in schemas](schemas/) describe required evidence, nullability and revision fields. See [the output contract](decisions/0095-mcp-evidence-output-schemas.md). In addition, `sigy mcp` advertises read-only SEP-3415 `events/list` (ten identity-only `publication.*` event descriptors, zero text schemas) and `events/poll` (`cursor` and `limit`, bounded by the 60-calls-in-60s limit and returning `truncated` on epoch/retention resets; [Decision 0144](decisions/0144-publication-log-and-design-pass.md)).

## Verification

When your environment points multiple checkouts at one global Cargo target, set `CARGO_TARGET_DIR` to a dedicated Sigy target before `cargo verify-coverage`. Its lock protects Sigy's collection, but cannot fence unrelated Cargo cleanup in the same instrumented directory. Preserve the unique report path printed by a successful run. Coverage still requires at least 80% for every workspace crate without source exclusions.

From the repository root, `cargo verify` checks native-source hashes, formatting, tests, warnings-denied Clippy, the build, and dependency audits. It requires cargo-audit. A push to `main` runs that command on GitHub-hosted Windows, with additional Linux/macOS all-target compile/lint and fail-closed platform fixtures. `cargo verify-media` runs the native recording and playback tests. It needs FFmpeg on `PATH`, or `SIGY_TEST_FFMPEG`. That media check stays local. The install scripts do not run these checks.

`cargo verify-coverage` is the local per-crate coverage gate. It requires `cargo-llvm-cov`, the pinned toolchain's `llvm-tools` component, and the same FFmpeg setup. It runs ordinary tests with two threads and native fixtures with one, includes build scripts and test sources without source exclusions, and fails unless every workspace crate reaches at least 80% line coverage. A concurrent run is refused; measured JSON receipts are kept separately under `target/coverage-reports/`. It is an additional local check, separate from `cargo verify` and its CI job.

## Lawful use

`sigy workbench` runs offline with self-generated exercises, classical historical Enigma traces, and an editable local setup reminder (`workbench set-guidance`, defaulting to `US`, never inferred from IP/GPS). `sigy crypto` runs isolated local demonstrations using generated handles rather than arbitrary external traffic keys. Choosing or acknowledging a region grants no legal, operational, network, or RF authority. Historical exercises and modern supplied-key cryptography keep separate boundaries in the [workbench plan](planning/08-signal-extensions-and-workbench.md) and [Decision 0150](decisions/0150-workbench-morse-enigma-and-modern-pqc-crypto.md).

Sigy is intended for lawful listening, research, learning, and analysis of sources you are authorized to access. You are responsible for complying with the laws and permissions applicable to your location, equipment, and use, including rules governing reception, interception, recording, privacy, decryption, radio transmission, copyright, and redistribution. A signal being receivable or a stream being accessible does not by itself establish permission to record, decrypt, publish, or reuse it.

Do not use Sigy for unauthorized access or interception, unlawful decryption or disclosure, harmful interference, or transmission without any required authorization. Respect source and service terms. Hardware integration is initially scoped to reception. Modern decryption workflows use supplied keys and supported protocols.

Transcriptions, translations, identifications, and generated findings can be incorrect. Check important results against the original material. This documentation is not legal advice, and this notice does not make an otherwise unlawful activity permissible. It does not add restrictions to the Apache License.
