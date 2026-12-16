# Decision 0142: Desktop quality pass, optional desktop install, and audit fixes

Date: 2026-12-15
Status: Accepted (implemented in Wave 15.5)
Amends: None
Builds on: [Decision 0140](0140-native-desktop-workstation-shell.md), [Decision 0141](0141-desktop-workspace-parity-and-service-lifecycle.md)

## Context

Wave 15 delivered six native desktop workspaces and read-only OS service unit templates. Everyday use still lacked favorite toggles, a keyboard help overlay, copy actions, truthful empty states, and a station-page cursor. The source installers built only `sigy`. A Windows update helper also inherited the caller's working directory, and its tests could touch the developer profile through `LOCALAPPDATA`.

## Decision

1. **Desktop quality controls stay on the existing IPC v63 client.** `sigy-client::set_favorite` calls `DirectoryOperation::SetFavorite`. The desktop queues that write and then reloads the current cached station page, including the page cursor. `F1` and the Help control open a shortcut overlay. Copy actions copy station UUIDs, stream origins, recording IDs, the ambient status line, and generated service-unit text through the toolkit clipboard. Empty, loading, and unselected station states use different sentences. Catalog schema stays v59. Local IPC stays v63. The desktop still opens no SQLite handle.
2. **The desktop binary stays opt-in.** `scripts/install.ps1` and `scripts/install.sh` install `sigy` as before. `SIGY_WITH_DESKTOP=1` also runs `cargo install --path crates/sigy-desktop --locked --force`. The default install does not build the desktop crate. Neither script registers an operating-system service.
3. **The Windows update helper starts in its update workspace.** `current_dir` is the workspace that holds `install.ps1` and `scope.json`. Windows installer tests set `LOCALAPPDATA` to the fixture directory so the helper cannot read or write the developer profile.
4. **Coverage of the new client helpers is a live IPC test, not a new service behavior.** `wave15_typed_metadata_and_favorite_helpers_work_over_ipc` creates one monitor, claim, and task on a disposable library, reads the typed metadata helpers, and checks that missing transcripts, findings, briefings, plans, and favorites fail closed.

## Consequences

- Favorite state on the desktop matches the catalog page after the write, including a favorites-only filter that drops an unfavorited row.
- Operators who want `sigy-desktop` opt in at install time. Everyone else keeps the smaller `sigy` install.
- Help, copy, and empty-state copy do not qualify audio devices, OS screen readers, or language quality. The `accesskit` hold in Decision 0141 stays in force.
- No roadmap stage exits. No binary or model is distributed by this decision.
