# First release handoff

Reviewed 2026-12-25 at [7e2c792](https://github.com/blisspixel/sigy/commit/7e2c792ad015498827ee06245a4bc533e8355195). Stage 7 remains open. No stage has exited. Start with the [build order](../../ROADMAP.md#whats-next) and use the [dated evidence](progress.md) for details, including skipped checks and failed runs.

## Desktop follow-up

The desktop now guides first launch, keeps browsing separate from listening and uses a sibling Rust player for live output. See the [desktop guide](../usage.md#native-desktop-sigy-desktop) and [capture method](interface-images.md#native-desktop-workstation). Device playback, screen reader behavior and native rendering on each target still need operator qualification.

## What passed

- [Main verification](https://github.com/blisspixel/sigy/actions/runs/51657039398) passed cargo verify and Unix build and lint on macOS and Ubuntu x64 and ARM64 after [wave 22](https://github.com/blisspixel/sigy/pull/99). This covers the Rust 1.101.0 update and Linux ARM64 build path. A build does not qualify a physical audio device.
- [The development checkpoint](https://github.com/blisspixel/sigy/releases/tag/v0.1.0-dev.20261223) points to [e2e2182](https://github.com/blisspixel/sigy/actions/runs/51484337808), before wave 22. Treat it as a source preview. There is no supported release.

## What evidence to collect next

| Decision | Evidence needed before claiming support |
|---|---|
| Which language profiles qualify? | Choose one declared language, model and device. Measure recognition and translation on held-out material, record costs, and compare monitor recall with the unmodified control. Track [recognition](https://github.com/blisspixel/sigy/issues/85), [translation](https://github.com/blisspixel/sigy/issues/86) and [monitor recall](https://github.com/blisspixel/sigy/issues/87) separately. |
| Which platforms can ship? | For each declared profile, bind physical capture and playback, worker containment, decoder faults, CPU and memory bounds and recovery evidence to the candidate revision. Keep untested devices outside the support list. |
| Can a fresh user install, update and recover? | Follow [release verification](https://github.com/blisspixel/sigy/issues/61) through packaging, installer and update checks. Recheck migration, restore, workload and repeated fault runs on that candidate. |
| Can a user understand and correct a result? | Run the scripted CLI and TUI journeys, review rendered output and record accessibility results. Keep [desktop redesign](https://github.com/blisspixel/sigy/issues/100) separate from required CLI behavior. |

The [release stages](../../ROADMAP.md#release-stages) define acceptance. Later experiments, including news and music identification, do not expand the first release. When advancing the candidate, replace the verification links and record outstanding limitations here. Append detailed results to the dated evidence file.
