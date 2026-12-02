# Maintenance and delivery waves

Reviewed: 2026-12-02. Starting main: `d71ad2ab92b5e3b405994ef06fdaff30a3d4e2c8`. This is an implementation sequence and source review, not a release or qualification receipt.

## Work sequence

| Wave | Work and shared seam | Acceptance |
| --- | --- | --- |
| 1 | Issues 54 and 44: bounded discovery failure classes, CLI guidance, passive first-use guidance | Old/new failure records, scoped retry, cache-only JSON refusal, no implicit fetch, empty/unknown/filtered cache distinction |
| 2 | Issue 43 and tracker 38: searchable actions from the shared action table | Modal bounded text, direct-key equivalence and confirmations, explicit unavailable reasons, workspace navigation, popup and small/linear fallbacks |
| 3 | Issue 55: toolchain and compatible existing dependency updates | Source/provenance review, locked graph, lint, catalog/ledger/recovery/native regression gates, same hosted runner types |
| 4 | Windows machine validation and source checkpoint | Full local verify, media, at least 80% line coverage per crate without exclusions, rendered review, disposable-library installed-binary checks, exact-commit hosted verify before a source-only prerelease |

The roadmap's recovery and language gates remain priorities after this maintenance checkpoint. Issue 56 needs test-controlled process rendezvous around actual hold and finish commits, independent public observations, and separate recognition/translation execution counts. Existing actor reconstruction tests cannot close that issue. Do not add a production crash switch or describe ordinary restart tests as commit-boundary evidence. The pre-hold result-loss decision keeps S-03B open even after that evidence is added.

Issue 14 retains its wider claim-tracking requirements beyond the implemented manual claim and cited-passage slices. Issue 13 belongs to later stage 9, following dependable capture, understanding, and recovery. Its RSS/scraping authority, retention, provenance, and hostile-input contracts require a separate typed-source increment. Issue 53 is a bounded visual study, not permission to replace the terminal stack or ship an app-owned theme. None of these issues is closed by a navigation or maintenance change. Language qualification still requires independent references, Canadian French, Navajo, and Klingon cases, and calibrated critical-error checks. A source checkpoint qualifies none of those gates.

## Current upstream evidence

- [Rust release notes](https://doc.rust-lang.org/releases.html) list 1.100.1, published 2026-11-27, superseding issue 55's 1.100.0 request. Use the patch release because it repairs a type-inference regression. Keep each CI job's explicit toolchain installation and synchronize the installers and experiment toolchain files.
- [Rusqlite 0.43.0](https://docs.rs/crate/rusqlite/0.43.0) uses libsqlite3-sys 0.40.0. Its maintained bundled engine is SQLite 3.54.1. [SQLite's release identity](https://www.sqlite.org/releaselog/3_54_1.html) and [download hashes](https://www.sqlite.org/download.html) provide independent native provenance. Retire the active old path override only after comparing bundled sources and running the catalog/ledger fixtures. Preserve the previously retained vendor files and notices unchanged.
- [Jiff's changelog](https://github.com/BurntSushi/jiff/blob/master/CHANGELOG.md) lists 1.1.0, published 2026-12-01, beyond issue 55's 1.0.0 request. Review civil-clock, DST, and recurrence tests before accepting the major update. Preserve bundled timezone data and disabled default features.
- [JSON Schema releases](https://github.com/Stranger6667/jsonschema/releases) and the [registry](https://crates.io/crates/jsonschema) list 0.64.1. Preserve `default-features = false`, so an MCP schema check does not enable HTTP/file retrieval. Run the actual packaged schemas and protocol fixtures.
- [Ratatui Termina 0.1.0](https://docs.rs/crate/ratatui-termina/0.1.0) depends on Termina `^0.3`; its [registry dependency record](https://crates.io/api/v1/crates/ratatui-termina/0.1.0/dependencies) confirms that constraint. Sigy's concrete `TerminaBackend<PlatformTerminal>` passes that terminal type across the crate boundary. Raising only the direct pin to Termina 0.4.0 would introduce distinct incompatible terminal traits. Retain 0.3.3 until the maintained backend accepts 0.4, or a separately reviewed backend migration earns its cost. Do not patch third-party terminal code merely to satisfy a version checklist.
- [Rust 1.100.1 CommandExt](https://doc.rust-lang.org/std/os/windows/process/trait.CommandExt.html#tymethod.spawn_with_attributes) still marks creation-time attributes nightly-only. The toolchain update does not close the Decision 0099 suspended assignment window.

No new direct dependency, paid inference, recurring service, or raised CI spending limit is part of these waves. Exact test, coverage, native-source comparison, platform, and release receipts belong in [active work](../docs/development/progress.md).
