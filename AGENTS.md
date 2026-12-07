# Sigy

Sigy is a local-first, multilingual signals discovery and analysis platform in Rust (Python is excluded per [Decision 0001](docs/decisions/0001-rust-foundation.md)). Read [README.md](README.md), [INTENT.md](INTENT.md), [ROADMAP.md](ROADMAP.md), [the planning index](docs/planning/README.md), and [active work](docs/development/progress.md) before consequential changes. Resume from the roadmap build order and active work, not conversation history. Active implementation continues toward the first complete release (roadmap stage 7); no roadmap stage is exited and there is no supported release. Distinguish confirmed intent, proposed design, implemented behavior, tested behavior, released behavior, and operationally validated behavior.

## Layout and seams

- `sigy-core` has no dependencies. `sigy-service` owns the SQLite catalog, migrations, exact accounting, and single library lock (which must outlive the catalog connection). `sigy` owns CLI parsing, terminal UI, and output. `sigy-xtask` owns verification commands.
- Local control and capture journal live in `sigy-service::control` ([local controller](docs/decisions/0002-local-controller.md), [capture journal](docs/decisions/0003-capture-journal.md)). Control and listen streams are owned by `LocalStream`; follow [local stream close](docs/decisions/0071-local-stream-close.md). Recovery invalidates old workers.
- Source authority and HTTP acquisition share one instance in `sigy-service::sources`, with immutable revisions in `storage::sources`. Keep DNS cancellable, redirects opt-in (max 3 hops, original deadline, destination checked per hop; [Decision 0007](docs/decisions/0007-authorized-redirects.md)), and no implicit proxies or retries.
- Directory adapters live in `sigy-service::discovery` and `storage::discovery` ([Decision 0006](docs/decisions/0006-radio-discovery.md), [Decision 0008](docs/decisions/0008-radio-favorites.md)). Only `radio click` reports clicks (`GET /json/url/{stationuuid}`, redirects denied, body discarded; `/json/vote/` never requested; [Decision 0010](docs/decisions/0010-directory-clicks.md)).
- Recordings live behind `sigy-service::recordings` and `storage::dvr` ([Decision 0005](docs/decisions/0005-recording-and-retention.md)). The user-installed FFmpeg receives only a local published file or an already-fetched byte pipe under a protocol whitelist, never a source URL. The service never opens the audio device.
- `sigy mcp` speaks MCP 2026-07-28 on stdio (`agent-plugin/`), requires an explicit `--data-dir`, and cannot switch libraries, change budgets, run shell commands, run `sigy update`, or mutate tasks, findings, briefings, claims, or profiles ([Decision 0021](docs/decisions/0021-agent-plugin.md)).
- `vendor/libsqlite3-sys` is retained historical provenance only; the active build uses maintained upstream SQLite bindings ([Decision 0126](docs/decisions/0126-maintained-sqlite-and-query-scopes.md), [vendor/README.md](vendor/README.md)). Preserve third-party notices and bytes; never reformat or alter checksum expectations to conceal unexplained changes.
- Sources of truth: source code, tests, manifests, lockfiles, and CI outrank prose. Implemented contracts live in [docs/decisions](docs/decisions); dated external evidence belongs in [research/](research/README.md).
- Agent scratch directory: `.agents/` (gitignored; never store credentials there).

<!-- agent-baseline v1. Shared across repositories. Edit the canonical copy, not this block. -->
## Working agreements

### Start tidy, stop tidy
Work here may come from several agent tools, and sessions can end partway through a task.
- **Check first.** Before new work, run `git fetch --prune`, then check `git worktree list`, local and remote branches, and open PRs. Finish, merge or park leftover work instead of starting a parallel attempt. Squash merges hide merged work from ancestry, so check PR state, not only `git branch --merged`.
- **Checkpoint and hand off.** Commit and push at meaningful checkpoints. Before stopping, leave a short handoff note in the PR or commit message saying what is done and what is next.
- **Keep the tree clean.** Fixtures, scratch scripts, logs and generated output go only in the designated test or temp locations or this repository's gitignored agent scratch directory. Remove scratch artifacts before finishing.
- **Leave no orphans.** Merge promptly, delete merged branches, and close finished PRs and issues. Remove a worktree or branch only once its work is merged or pushed, never with `--force`. Run `git worktree prune` for entries whose directories are gone.
- **Goal state.** One `main` with CI passing. Never leave `main` red or work stranded on a side branch.
- **Ask when unclear.** If it is unclear whether leftover work should be finished, kept or removed, stop and ask instead of guessing.

### Evidence over assertion
- Done means the repository's own checks pass on the exact revision and the evidence matches the claim: a test, a smoke run, a measurement. Say which commands ran and what they showed.
- The author of a change never certifies its own work. Tests you wrote or changed are judged by CI or an independent reviewer, not by your summary.
- Never weaken, skip or delete a check, test or lint rule to get green. Fix the root cause, or stop and report.

### Stay current
- Use the latest stable release of dependencies, toolchains, actions and base images. Pins and lockfiles exist for reproducibility and are bumped by automation; they are never a reason to stay on an old version.
- Never downgrade or pin back to make CI pass. A hold needs a reason, a linked upstream issue and an expiry date, and is tracked as debt.
- Fix security advisories by updating.

### Privacy, spend and CI
- Privacy first: no telemetry, analytics or phone-home code. Network calls only for the product's stated purpose.
- No paid service calls, cloud resources or new spend without the owner's explicit approval. Add a dependency only with a stated need.
- Private repositories run CI only on the self-hosted runners, with no hosted fallback. Public repositories never use self-hosted runners.
- Never cancel CI runs, and never set `cancel-in-progress: true`.

### Writing and attribution
- No AI or tool attribution anywhere: no `Co-authored-by` trailer naming a tool, model or bot, no "Generated with" lines, and no tool names as credit in commits, PRs, issues, release notes, comments or docs.
- No em dashes, en dashes or emoji in anything written to the repository or forge.
- Instruction files name no individuals. Say "the owner" or "the maintainer".
<!-- end agent-baseline v1 -->

## Verify

Toolchain: pinned in [rust-toolchain.toml](rust-toolchain.toml) and `.github/workflows/verify.yml`. Preserve `Cargo.lock` and regenerate intentionally after manifest changes. Workspace lints forbid `unsafe_code`, deny `unwrap_used` and `expect_used`, and deny Clippy `all` and `pedantic` warnings during verification. Split or redesign code that exceeds a lint; do not allow it away.

- Local full gate (matches Windows CI in `.github/workflows/verify.yml`): `cargo verify` (runs `sigy-xtask`: vendor/script checks, release-tag changelog heading check, rustfmt, warnings-denied Clippy, workspace tests, build, and locked `cargo audit --deny warnings` across the root lockfile and all five standalone experiment lockfiles).
- Unix CI compile and lint checks: `sh -n scripts/install.sh`, `cargo check --workspace --all-targets --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, plus the platform contract and delegated Linux fixtures named in `.github/workflows/verify.yml`.
- Native media gate (required for recording, playback, or HTTP acquisition changes): `cargo verify-media` (single-threaded; uses `SIGY_TEST_FFMPEG` or `ffmpeg` on `PATH`).
- Per-crate coverage gate (>= 80% line coverage per crate, no exclusions): `cargo verify-coverage` (requires `cargo-llvm-cov`, `llvm-tools`, and FFmpeg).
- Offline visual gallery and README hero pair (not part of `cargo verify`): `cargo visual-qa`, `cargo readme-hero`.

## Repository gates

- **Local-first and exact accounting.** Keep capture independent of analysis and rendering. Never replace exact monetary integers or strings with floating point, drop uncertain liabilities, or dispatch on an idempotent replay. Missing bounds fail closed; overload must not trigger paid processing. Treat network data, files, database records, model output, and terminal text as untrusted. Keep state and journal mutations in one transaction and require exact revision and generation on capture mutations.
- **Spend ceiling.** The active implementation goal has a cumulative USD 20 external-spend ceiling authorized by the owner on 2026-09-22 (excluding coding-session costs). Prefer USD 0 where it answers the question. Paid inference requires the operation 27 billing-fault gate, a bounded allocation, and a recorded ledger reservation before dispatch. Default product paid budget stays zero. Public model and licensed corpus downloads are permitted within the [language pipeline plan](docs/development/language-pipeline.md); do not alter existing user models.
- **Releases and tags.** Keep ordinary increments on `main` and remove obsolete branches promptly. A supported release waits for a roadmap stage exit. Source-only development prereleases require passing local gates, a matching `## version` heading in `CHANGELOG.md` (not `## Unreleased`), and green hosted CI on the exact commit. Preserve older tags and distribute no unqualified binaries or models.
- **Issue closure notes.** Before finishing or closing an issue, post a short comment naming what changed, the shared seam, the PR or commit, every check that ran and its outcome (passed, failed, blocked, not run), links to [active work](docs/development/progress.md), remaining qualification or stage-exit limits, and reconciled acceptance criteria or deferred follow-ups.
- **Licenses and provenance.** Keep Apache 2.0 and all third-party copyright, license, and NOTICE files intact. Do not copy assets, names, or links from private inspiration references into public content.
- **Platform notes.** Hosted CI runs `cargo verify` on Windows plus Unix compile, lint, and named fixtures on Ubuntu and macOS; a Linux-only test runs in hosted CI only when `.github/workflows/verify.yml` names it. A Job Object or cgroup is a resource limit, not a network sandbox.

## Deeper docs

- [Still-binding limits and doctor contract](docs/development/binding-limits.md) (language, settlement, containment, tasks/storage/claims, hardware, interface evidence, `sigy doctor`)
- [Language pipeline plan](docs/development/language-pipeline.md) and [active work](docs/development/progress.md)
- [Planning index](docs/planning/README.md): [architecture and data](docs/planning/02-architecture-and-data.md), [assurance](docs/planning/04-assurance-and-validation.md), [delivery and decisions](docs/planning/05-delivery-and-decisions.md), [providers and cost](docs/planning/07-providers-and-cost-policy.md), [signal extensions](docs/planning/08-signal-extensions-and-workbench.md), [security and release](docs/planning/09-security-privacy-and-release.md), [analysis and knowledge](docs/planning/10-analysis-and-knowledge.md), [explorer and DVR](docs/planning/11-radio-explorer-and-dvr.md), [repository engineering](docs/planning/12-repository-and-engineering.md)
- [Decision records](docs/decisions), [visual QA](docs/development/visual-qa.md), [interface images](docs/development/interface-images.md), and [research](research/README.md)
