# Native dependency overrides

## ProcessKit 3.3.4 delegated Linux groups

Reviewed 2026-10-11. `processkit/` retains the crates.io 3.3.4 package, whose archive SHA-256 is `1549b59abbe4fc78aa39860e36c81da89262c1278679b8f7299ef4ad7668c004` and source commit is `ba1a6fe77cedad7e1ceeb9f30b158c94b5dc1bb6`. The package-local Cargo lock and registry completion marker are omitted. Its [MIT license](processkit/LICENSE), copyright and notices remain intact.

The local patch changes `Cargo.toml`, `src/group.rs`, `src/sys/mod.rs` and `src/sys/linux.rs`, and adds `src/sys/linux/delegated.rs`. It adds an explicit delegated-parent constructor, immutable native bounds, serialized process admission, a separate finite task cap, exact kernel-limit readback and precompiled seccompiler 0.5.0 process-creation filters inside the existing pre-exec placement hook. Existing Windows and ordinary constructors retain their paths. No first-party unsafe implementation or new executor is introduced. [Decision0090](../docs/decisions/0090-desktop-discovery-and-native-listening.md) records the contract and limitations.

`processkit-checksums.json` verifies every retained package file. Review the small patch against the pinned upstream archive before changing its inventory. Do not format unchanged third-party sources. Remove this override only after a maintained upstream interface supplies the same independently verified delegation, process/thread and lifecycle contract. Resource limits are not a hostile-code or network sandbox.

## libsqlite3-sys 0.38.2 with SQLite 3.53.4

Maintenance update, 2026-12-02: the workspace moved to upstream rusqlite 0.43.0 and libsqlite3-sys 0.40.0 with bundled SQLite 3.54.1, removing the active SQLite path override. On 2026-12-15, the workspace refreshed to upstream rusqlite 0.44.0 and libsqlite3-sys 0.41.0 with bundled SQLite 3.55.0. The older retained source, checksums, and notices below remain unchanged as provenance. The override's upstream-removal criterion is met by the newer maintained engine; current verification is recorded in [active work](../docs/development/progress.md). See the [dependency source review](../research/50-maintenance-and-delivery-waves.md).

The current stable rusqlite 0.40.2 and libsqlite3-sys 0.38.2 releases bundle SQLite 3.53.2. The current stable SQLite patch on 2026-09-20 is 3.53.4. Sigy uses a Cargo path patch to keep the stable Rust binding and compile the current official SQLite engine.

The crate was copied from the crates.io libsqlite3-sys 0.38.2 package. Its code, build settings, generated Rust bindings, license, and upstream notices are retained. The local registry completion marker and package-local lockfile are omitted. Only `sqlite3/sqlite3.c`, `sqlite3/sqlite3.h`, and `sqlite3/sqlite3ext.h` are replaced, byte-for-byte, from the official 3.53.4 amalgamation. No SQLCipher, extension loading, or build-time binding generation feature is enabled by Sigy.

- Source archive: [SQLite 3.53.4 amalgamation](https://www.sqlite.org/2026/sqlite-amalgamation-3530400.zip).
- Archive SHA3-256: `628a44cfe82c66aed1ccbbe85a562d2e33ebe64b3288981ed76285612227934e`.
- `sqlite3.c` SHA3-256: `67f423e9ebbbdc473cbc4772c872ee6b89f31fde4ed0279a5c25d5f65c043a16`.
- [Official release and source identity](https://www.sqlite.org/releaselog/3_53_4.html).
- Binding license: [upstream MIT license](libsqlite3-sys/LICENSE). SQLite's public-domain dedication is preserved in its sources.

This override is temporary. Remove it when a qualified stable upstream binding bundles at least SQLite 3.53.4, after the catalog/ledger tests pass and the runtime version test is updated. Review all changes against the upstream package; do not independently maintain or rewrite the FFI implementation. Run normal dependency advisory checks as well as verifying native source provenance. Avoid formatting or linting third-party source as first-party workspace code.

`checksums.json` records SHA-256 for every retained crate file after the verified replacement. The shared verification script checks it before compilation. The unchanged generated bindings describe the stable SQLite ABI from the upstream crate; compile-time version constants still reflect that upstream binding snapshot. Runtime engine identity is read through SQLite itself, and no product version decision uses those constants.
