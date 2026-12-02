# Maintained SQLite and connection-owned query scopes

Date: 2026-12-02. Status: implemented; verification is recorded in [active work](../development/progress.md). Catalog schema stays v54 and local IPC stays v58.

## Maintenance choice

Use stable Rust 1.100.1, rusqlite 0.43.0 with upstream libsqlite3-sys 0.40.0 and SQLite 3.54.1, JSON Schema 0.64.1 with remote retrieval disabled, and Jiff 1.1.0 with bundled timezone data. The [source review](../../research/50-maintenance-and-delivery-waves.md) records alternatives and limitations. Termina stays 0.3.3 because the maintained Ratatui backend still requires that minor line.

The active SQLite path override is removed. The old vendor source, its checksum inventory, and all notices remain unchanged as historical provenance. The upstream bundled `sqlite3.c` SHA3-256 matches the independently published SQLite 3.54.1 release hash, `e2b869d3003b33c942b7dd7063604fbc53553e1b66609570df39b9b7b558ee81`. The direct official archive download failed on this machine; no archive comparison is claimed. Cargo's locked registry checksum separately covers the upstream binding package. Runtime engine identity is checked by the library test.

Rust's unused-dependency reporting identified unused direct `process-wrap` and `windows` dependencies in the service. Remove them rather than suppressing the warning. Execution containment continues through the existing ProcessKit and decoder seams. The toolchain update does not stabilize creation-time Job Object attributes or change Decision 0099's limit.

## Query scope ownership

Rusqlite's hook setters now require a mutable connection. Replacing a progress hook while immutable store operations borrow that connection is no longer a valid API use. Do not remove the work guard, use unsafe access, or widen its limits to make the upgrade compile.

The storage connection now owns one progress dispatcher installed while its connection is mutable. A `QueryWork` scope arms that dispatcher's connection-local state, retains the existing operation counter and monotonic deadline, and temporarily shortens the lock wait. The dispatcher checks every 1,000 VM operations, as before. At most one scope can be active; a nested scope is explicitly refused without disabling the original scope. Other connections have independent state. The guard disarms the scope and restores the previous lock wait on explicit finish or unwind. Poisoned dispatcher state fails closed. No callback spawns a thread or performs I/O.

The task evidence limits remain 100 ms, four million VM operations, and a 10 ms lock wait. Retained-history checks retain their one-second wall bound. A cooperative SQL guard does not force blocked external I/O to return. Existing callers still separate SQL work from output. Test-only one-operation checkpoints are installed before borrowing a transaction and armed only after the fixture's BEGIN, preserving the projection-refusal check.

Jiff migration uses the renamed `to_zoned_datetime` and `to_ambiguous_zoned_datetime` methods. Civil schedule intent, gap/fold handling, and exact timestamps remain the existing contracts. Populated catalog, ledger, snapshot, lock, replay, settlement-fault, schedule, media, coverage, and hosted platform fixtures gate acceptance. This maintenance increment is not restart-publication process evidence for issue 56, language qualification, or a roadmap stage exit.
