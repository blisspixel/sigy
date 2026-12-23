//! Owned media store identity, offline second-local-volume moves, NAS mount-loss fences,
//! and read-only placement inventory (Wave 16B, ST-01..ST-04).

use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    str::FromStr,
};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    Store,
    dvr::{hex, validate_object_key},
    validate_key,
};
use crate::{Error, Result, library::Library};

#[cfg(test)]
mod tests;

pub const DEFAULT_STORE_ID: &str = "default";
const STORE_MARKER_FILE: &str = ".sigy-media-store";
const MARKER_FORMAT: &str = "sigy-media-store-v1";
const MAX_MARKER_BYTES: u64 = 4_096;
const MAX_MOVE_OBJECT_BYTES: u64 = 512 * 1024 * 1024;
const DEFAULT_MAX_INFLIGHT_IO: u32 = 4;

/// Physical storage deployment class for one registered media store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaStoreKind {
    LocalDefault,
    LocalVolume,
    NasProfile,
}

impl MediaStoreKind {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LocalDefault => "local_default",
            Self::LocalVolume => "local_volume",
            Self::NasProfile => "nas_profile",
        }
    }
}

impl FromStr for MediaStoreKind {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "local_default" => Ok(Self::LocalDefault),
            "local_volume" => Ok(Self::LocalVolume),
            "nas_profile" => Ok(Self::NasProfile),
            _ => Err(Error::StorageIntegrity),
        }
    }
}

/// Administrative state of a registered media store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaStoreState {
    Active,
    ReadOnly,
    Offline,
}

impl MediaStoreState {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::ReadOnly => "read_only",
            Self::Offline => "offline",
        }
    }
}

impl FromStr for MediaStoreState {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "active" => Ok(Self::Active),
            "read_only" => Ok(Self::ReadOnly),
            "offline" => Ok(Self::Offline),
            _ => Err(Error::StorageIntegrity),
        }
    }
}

/// Durability state of an offline second-volume or external store media move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaMoveState {
    Staged,
    Verified,
    Committed,
    Completed,
    Aborted,
}

impl MediaMoveState {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Verified => "verified",
            Self::Committed => "committed",
            Self::Completed => "completed",
            Self::Aborted => "aborted",
        }
    }
}

impl FromStr for MediaMoveState {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "staged" => Ok(Self::Staged),
            "verified" => Ok(Self::Verified),
            "committed" => Ok(Self::Committed),
            "completed" => Ok(Self::Completed),
            "aborted" => Ok(Self::Aborted),
            _ => Err(Error::StorageIntegrity),
        }
    }
}

/// Catalog summary and live mount verification view of one media store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaStoreView {
    pub id: String,
    pub kind: MediaStoreKind,
    pub root_path: String,
    pub marker_uuid: String,
    pub state: MediaStoreState,
    pub max_inflight_io: u32,
    pub mount_healthy: bool,
    pub object_count: u64,
    pub stored_bytes: u64,
    pub created_ms: i64,
    pub updated_ms: i64,
}

/// Durable receipt for one finite offline media object move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaMoveReceipt {
    pub move_id: String,
    pub object_key: String,
    pub from_store_id: String,
    pub to_store_id: String,
    pub bytes: u64,
    pub sha256: String,
    pub state: MediaMoveState,
    pub temp_reserved_bytes: u64,
    pub created_ms: i64,
    pub updated_ms: i64,
}

/// Read-only placement inventory (ST-01): OS/arch, catalog/media paths, quota, and stores.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacementInventory {
    pub os: String,
    pub arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_media_path: Option<String>,
    pub quota_bytes: u64,
    pub charged_bytes: u64,
    pub reserved_bytes: u64,
    pub available_bytes: u64,
    pub temp_reserved_bytes: u64,
    pub pending_move_count: u64,
    pub stores: Vec<MediaStoreView>,
    pub unmeasured_locality_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoreMarker {
    format: String,
    store_id: String,
    marker_uuid: String,
}

#[derive(Debug, Clone)]
struct StoreRow {
    id: String,
    kind: MediaStoreKind,
    root_path: String,
    marker_uuid: String,
    state: MediaStoreState,
    max_inflight_io: u32,
    created_ms: i64,
    updated_ms: i64,
}

impl StoreRow {
    fn from_sql(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let kind_raw: String = row.get(1)?;
        let state_raw: String = row.get(4)?;
        let kind = MediaStoreKind::from_str(&kind_raw).map_err(|_| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid media store kind",
                )),
            )
        })?;
        let state = MediaStoreState::from_str(&state_raw).map_err(|_| {
            rusqlite::Error::FromSqlConversionFailure(
                4,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid media store state",
                )),
            )
        })?;
        let max_io: i64 = row.get(5)?;
        let max_inflight_io = u32::try_from(max_io).map_err(|_| {
            rusqlite::Error::FromSqlConversionFailure(
                5,
                rusqlite::types::Type::Integer,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid max_inflight_io",
                )),
            )
        })?;
        Ok(Self {
            id: row.get(0)?,
            kind,
            root_path: row.get(2)?,
            marker_uuid: row.get(3)?,
            state,
            max_inflight_io,
            created_ms: row.get(6)?,
            updated_ms: row.get(7)?,
        })
    }
}

fn check_non_link_dir(path: &Path, store_id: &str) -> Result<()> {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return Err(Error::MissingMediaStore {
            store_id: store_id.to_owned(),
        });
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(Error::MissingMediaStore {
            store_id: store_id.to_owned(),
        });
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(Error::MissingMediaStore {
                store_id: store_id.to_owned(),
            });
        }
    }
    Ok(())
}

fn read_marker(root: &Path, store_id: &str) -> Result<Option<StoreMarker>> {
    let marker_path = root.join(STORE_MARKER_FILE);
    crate::library::reject_link(&marker_path).map_err(|_| Error::MissingMediaStore {
        store_id: store_id.to_owned(),
    })?;
    let file = match File::open(&marker_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(Error::MissingMediaStore {
                store_id: store_id.to_owned(),
            });
        }
    };
    let mut buf = Vec::new();
    file.take(MAX_MARKER_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|_| Error::MissingMediaStore {
            store_id: store_id.to_owned(),
        })?;
    if buf.len() as u64 > MAX_MARKER_BYTES {
        return Err(Error::MissingMediaStore {
            store_id: store_id.to_owned(),
        });
    }
    let marker: StoreMarker =
        serde_json::from_slice(&buf).map_err(|_| Error::MissingMediaStore {
            store_id: store_id.to_owned(),
        })?;
    Ok(Some(marker))
}

fn write_marker(root: &Path, store_id: &str, marker_uuid: &str) -> Result<()> {
    let marker_path = root.join(STORE_MARKER_FILE);
    crate::library::reject_link(&marker_path)?;
    let marker = StoreMarker {
        format: MARKER_FORMAT.to_owned(),
        store_id: store_id.to_owned(),
        marker_uuid: marker_uuid.to_owned(),
    };
    let payload = serde_json::to_vec_pretty(&marker)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker_path)?;
    file.write_all(&payload)?;
    file.sync_all()?;
    crate::library::sync_dir(root)?;
    Ok(())
}

fn generate_uuid_hex() -> Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::StorageIntegrity)?;
    Ok(hex(&bytes))
}

fn normalize_store_root(raw: &str, store_id: &str) -> Result<PathBuf> {
    if raw.is_empty() || raw.len() > 1_024 || raw.chars().any(char::is_control) {
        return Err(Error::InvalidInput("media store root path"));
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(Error::InvalidInput("media store root must be absolute"));
    }
    check_non_link_dir(path, store_id)?;
    let canonical = path.canonicalize().map_err(|_| Error::MissingMediaStore {
        store_id: store_id.to_owned(),
    })?;
    check_non_link_dir(&canonical, store_id)?;
    Ok(canonical)
}

fn verify_store_root(row: &StoreRow, library_dir: Option<&Path>) -> Result<PathBuf> {
    if row.state == MediaStoreState::Offline {
        return Err(Error::MissingMediaStore {
            store_id: row.id.clone(),
        });
    }
    if row.kind == MediaStoreKind::LocalDefault {
        let dir = library_dir.ok_or_else(|| Error::MissingMediaStore {
            store_id: row.id.clone(),
        })?;
        return Ok(dir.join("media"));
    }
    let root = Path::new(&row.root_path);
    check_non_link_dir(root, &row.id)?;
    let Some(marker) = read_marker(root, &row.id)? else {
        return Err(Error::MissingMediaStore {
            store_id: row.id.clone(),
        });
    };
    if marker.format != MARKER_FORMAT
        || marker.store_id != row.id
        || marker.marker_uuid != row.marker_uuid
    {
        return Err(Error::MissingMediaStore {
            store_id: row.id.clone(),
        });
    }
    Ok(root.to_path_buf())
}

fn store_mount_healthy(row: &StoreRow, library_dir: Option<&Path>) -> bool {
    if row.kind == MediaStoreKind::LocalDefault {
        return library_dir.is_some_and(|dir| {
            let media = dir.join("media");
            !media.exists() || crate::library::control_directory(&media).is_ok()
        });
    }
    verify_store_root(row, library_dir).is_ok()
}

fn read_store_row(connection: &Connection, store_id: &str) -> Result<StoreRow> {
    connection
        .query_row(
            "SELECT id, kind, root_path, marker_uuid, state, max_inflight_io, created_ms, updated_ms
             FROM media_stores WHERE id = ?1",
            [store_id],
            StoreRow::from_sql,
        )
        .optional()?
        .ok_or_else(|| Error::MissingMediaStore {
            store_id: store_id.to_owned(),
        })
}

fn read_move_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MediaMoveReceipt> {
    let state_raw: String = row.get(6)?;
    let state = MediaMoveState::from_str(&state_raw).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            6,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid media move state",
            )),
        )
    })?;
    let bytes = u64::try_from(row.get::<_, i64>(4)?).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Integer,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "negative move bytes",
            )),
        )
    })?;
    let temp_reserved_bytes = u64::try_from(row.get::<_, i64>(7)?).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            7,
            rusqlite::types::Type::Integer,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "negative temp_reserved_bytes",
            )),
        )
    })?;
    Ok(MediaMoveReceipt {
        move_id: row.get(0)?,
        object_key: row.get(1)?,
        from_store_id: row.get(2)?,
        to_store_id: row.get(3)?,
        bytes,
        sha256: row.get(5)?,
        state,
        temp_reserved_bytes,
        created_ms: row.get(8)?,
        updated_ms: row.get(9)?,
    })
}

fn object_path_in_root(root: &Path, key: &str, store_id: &str) -> Result<PathBuf> {
    validate_object_key(key)?;
    let path = root.join(format!("{key}.media"));
    crate::library::reject_link(&path).map_err(|_| Error::MissingMediaStore {
        store_id: store_id.to_owned(),
    })?;
    Ok(path)
}

fn temp_move_path(root: &Path, key: &str, move_id: &str) -> Result<PathBuf> {
    validate_object_key(key)?;
    validate_key(move_id, "move ID")?;
    let path = root.join(format!("{key}.move.{move_id}.tmp"));
    crate::library::reject_link(&path)?;
    Ok(path)
}

fn copy_verified_object(
    source: &Path,
    target: &Path,
    expected_bytes: u64,
    expected_sha: &str,
) -> Result<()> {
    crate::library::reject_link(source)?;
    let mut input = File::open(source)?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 256 * 1024].into_boxed_slice();
    let mut total = 0_u64;
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(u64::try_from(read).map_err(|_| Error::StorageIntegrity)?)
            .ok_or(Error::StorageIntegrity)?;
        if total > MAX_MOVE_OBJECT_BYTES || total > expected_bytes {
            return Err(Error::StorageIntegrity);
        }
        hasher.update(&buffer[..read]);
        output.write_all(&buffer[..read])?;
    }
    output.sync_all()?;
    if total != expected_bytes || hex(&hasher.finalize()) != expected_sha {
        return Err(Error::StorageIntegrity);
    }
    Ok(())
}

fn verify_exact_file_sha(
    path: &Path,
    expected_bytes: u64,
    expected_sha: &str,
    key: &str,
) -> Result<()> {
    crate::library::reject_link(path)?;
    let mut input = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::MissingMediaObject {
                key: key.to_owned(),
            });
        }
        Err(error) => return Err(error.into()),
    };
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 256 * 1024].into_boxed_slice();
    let mut total = 0_u64;
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(u64::try_from(read).map_err(|_| Error::StorageIntegrity)?)
            .ok_or(Error::StorageIntegrity)?;
        if total > expected_bytes {
            return Err(Error::StorageIntegrity);
        }
        hasher.update(&buffer[..read]);
    }
    if total != expected_bytes || hex(&hasher.finalize()) != expected_sha {
        return Err(Error::StorageIntegrity);
    }
    Ok(())
}

/// Resolve an owned media object's filesystem path using its catalog store placement.
///
/// For `LocalVolume` and `NasProfile` stores, refuses missing mount directories, symlinks,
/// or missing/mismatched `.sigy-media-store` markers with [`Error::MissingMediaStore`] without
/// ever creating mount directories.
///
/// # Errors
/// Fails closed if the object key is invalid, the store mount is unavailable, or a link exists.
pub fn resolve_media_path(library_dir: &Path, store: &Store, key: &str) -> Result<PathBuf> {
    let store_id = store.object_store_id(key)?;
    if store_id == DEFAULT_STORE_ID {
        return crate::recordings::media_path(library_dir, key);
    }
    let row = read_store_row(&store.connection, &store_id)?;
    let root = verify_store_root(&row, Some(library_dir))?;
    object_path_in_root(&root, key, &row.id)
}

/// Execute an offline crash-safe streamed move of one retained media object onto another store.
///
/// Requires the exclusive `Library` lock, refuses active/open captures or unresolved retained
/// readers on `key`, enforces temporary duplicate-byte headroom inside the DVR quota, verifies
/// source and target SHA-256 checksums, syncs the target before committing location ownership,
/// and cleans up the old copy afterward.
///
/// # Errors
/// Returns `IdempotencyConflict`, `RequestState`, `StorageQuota`, `MissingMediaStore`,
/// `MissingMediaObject`, or `StorageIntegrity` without losing the original copy on failure.
pub fn move_media_object(
    library: &mut Library,
    key: &str,
    to_store_id: &str,
    move_id: Option<&str>,
    now_ms: i64,
) -> Result<MediaMoveReceipt> {
    validate_object_key(key)?;
    validate_key(to_store_id, "store ID")?;
    if now_ms < 0 {
        return Err(Error::InvalidInput("move timestamp"));
    }
    let generated_id;
    let resolved_move_id = if let Some(explicit) = move_id {
        validate_key(explicit, "move ID")?;
        explicit
    } else {
        generated_id = format!("move-{}", generate_uuid_hex()?);
        &generated_id
    };

    if let Some(existing) = library.store().read_move_receipt(resolved_move_id)? {
        if existing.object_key != key || existing.to_store_id != to_store_id {
            return Err(Error::IdempotencyConflict);
        }
        if existing.state == MediaMoveState::Completed {
            return Ok(existing);
        }
    }

    reconcile_interrupted_moves(library, now_ms)?;
    let prep = prepare_move(library, key, to_store_id, now_ms)?;
    let from_root = verify_store_root(&prep.from_store, Some(library.directory()))?;
    let to_root = verify_store_root(&prep.to_store, Some(library.directory()))?;
    let src_path = object_path_in_root(&from_root, key, &prep.from_store.id)?;
    let dst_path = object_path_in_root(&to_root, key, &prep.to_store.id)?;
    let tmp_path = temp_move_path(&to_root, key, resolved_move_id)?;

    verify_exact_file_sha(&src_path, prep.bytes, &prep.sha256, key)?;
    library.store_mut().insert_staged_move(StagedMove {
        move_id: resolved_move_id,
        object_key: key,
        from_store_id: &prep.from_store.id,
        to_store_id,
        bytes: prep.bytes,
        sha256: &prep.sha256,
        now_ms,
    })?;

    if let Err(err) = copy_verified_object(&src_path, &tmp_path, prep.bytes, &prep.sha256) {
        let _ = fs::remove_file(&tmp_path);
        let _ = library.store_mut().mark_move_state(
            resolved_move_id,
            MediaMoveState::Aborted,
            0,
            now_ms,
        );
        return Err(err);
    }

    library.store_mut().mark_move_state(
        resolved_move_id,
        MediaMoveState::Verified,
        prep.bytes,
        now_ms,
    )?;
    if let Err(err) = fs::rename(&tmp_path, &dst_path)
        .map_err(Error::from)
        .and_then(|()| crate::library::sync_dir(&to_root))
    {
        let _ = fs::remove_file(&tmp_path);
        let _ = library.store_mut().mark_move_state(
            resolved_move_id,
            MediaMoveState::Aborted,
            0,
            now_ms,
        );
        return Err(err);
    }

    library.store_mut().commit_moved_location(
        resolved_move_id,
        key,
        to_store_id,
        prep.bytes,
        &prep.sha256,
        now_ms,
    )?;

    remove_source_and_complete(library, &src_path, &from_root, resolved_move_id, now_ms)
}

struct MovePrep {
    from_store: StoreRow,
    to_store: StoreRow,
    bytes: u64,
    sha256: String,
}

fn prepare_move(library: &Library, key: &str, to_store_id: &str, _now_ms: i64) -> Result<MovePrep> {
    let store = library.store();
    let conn = &store.connection;
    let busy_recording: bool = conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM recordings r
            JOIN capture_jobs c ON c.id = r.id
            LEFT JOIN recording_intervals i ON i.recording_id = r.id
            WHERE (r.open_object_key = ?1 OR r.object_key = ?1 OR i.object_key = ?1)
              AND (r.open_object_key = ?1
                   OR c.state IN ('starting', 'running', 'stopping')
                   OR EXISTS (
                       SELECT 1 FROM analysis_jobs j
                       WHERE j.recording_id = r.id AND j.state IN ('running', 'cancelling')
                   ))
        )",
        [key],
        |row| row.get(0),
    )?;
    let busy_reader: bool = conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM retained_readers
            WHERE object_key = ?1 AND state IN ('running', 'cancelling', 'recovery_held')
        )",
        [key],
        |row| row.get(0),
    )?;
    if busy_recording || busy_reader {
        return Err(Error::RequestState);
    }

    let (bytes, sha256) = store.retained_object_identity(key)?;
    if bytes > MAX_MOVE_OBJECT_BYTES {
        return Err(Error::InvalidInput(
            "media object exceeds single-object move limit",
        ));
    }
    let from_store_id = store.object_store_id(key)?;
    if from_store_id == to_store_id {
        return Err(Error::InvalidInput(
            "object is already on target media store",
        ));
    }
    let from_store = read_store_row(conn, &from_store_id)?;
    let to_store = read_store_row(conn, to_store_id)?;
    if to_store.state != MediaStoreState::Active {
        return Err(Error::RequestState);
    }

    let dvr = store.dvr_status()?;
    let pending_bytes = store.pending_move_reserved_bytes()?;
    let needed = pending_bytes
        .checked_add(bytes)
        .ok_or(Error::StorageQuota)?;
    if needed > dvr.available_bytes {
        return Err(Error::StorageQuota);
    }

    Ok(MovePrep {
        from_store,
        to_store,
        bytes,
        sha256,
    })
}

fn remove_source_and_complete(
    library: &mut Library,
    src_path: &Path,
    from_root: &Path,
    move_id: &str,
    now_ms: i64,
) -> Result<MediaMoveReceipt> {
    match fs::remove_file(src_path) {
        Ok(()) => (),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    crate::library::sync_dir(from_root)?;
    library
        .store_mut()
        .mark_move_state(move_id, MediaMoveState::Completed, 0, now_ms)?;
    library
        .store()
        .read_move_receipt(move_id)?
        .ok_or(Error::StorageIntegrity)
}

/// Finish or abort incomplete `media_move_receipts` safely after an interruption.
///
/// `staged` and `verified` moves still point to `from_store_id` in the catalog: staging temp
/// files on `to_store_id` are removed (preserving any committed copy if untouched) and marked
/// `aborted`. `committed` moves already switched `media_object_locations` to `to_store_id`: once
/// the target file checksum verifies, the source file is deleted and the receipt completes.
///
/// # Errors
/// Fails closed if either involved store is unmounted or destination checksum verification fails.
pub fn reconcile_interrupted_moves(
    library: &mut Library,
    now_ms: i64,
) -> Result<Vec<MediaMoveReceipt>> {
    let pending = library.store().pending_moves()?;
    let mut settled = Vec::new();
    for receipt in pending {
        let from_row = read_store_row(&library.store().connection, &receipt.from_store_id)?;
        let to_row = read_store_row(&library.store().connection, &receipt.to_store_id)?;
        match receipt.state {
            MediaMoveState::Staged | MediaMoveState::Verified => {
                if let Ok(to_root) = verify_store_root(&to_row, Some(library.directory())) {
                    let tmp_path = temp_move_path(&to_root, &receipt.object_key, &receipt.move_id)?;
                    if tmp_path.exists() {
                        let _ = fs::remove_file(&tmp_path);
                    }
                    let partial_dst =
                        object_path_in_root(&to_root, &receipt.object_key, &to_row.id)?;
                    if partial_dst.exists() {
                        let _ = fs::remove_file(&partial_dst);
                    }
                }
                library.store_mut().mark_move_state(
                    &receipt.move_id,
                    MediaMoveState::Aborted,
                    0,
                    now_ms,
                )?;
                if let Some(updated) = library.store().read_move_receipt(&receipt.move_id)? {
                    settled.push(updated);
                }
            }
            MediaMoveState::Committed => {
                let to_root = verify_store_root(&to_row, Some(library.directory()))?;
                let dst_path = object_path_in_root(&to_root, &receipt.object_key, &to_row.id)?;
                verify_exact_file_sha(
                    &dst_path,
                    receipt.bytes,
                    &receipt.sha256,
                    &receipt.object_key,
                )?;
                let from_root = verify_store_root(&from_row, Some(library.directory()))?;
                let src_path = object_path_in_root(&from_root, &receipt.object_key, &from_row.id)?;
                let done = remove_source_and_complete(
                    library,
                    &src_path,
                    &from_root,
                    &receipt.move_id,
                    now_ms,
                )?;
                settled.push(done);
            }
            MediaMoveState::Completed | MediaMoveState::Aborted => {}
        }
    }
    Ok(settled)
}

#[derive(Clone, Copy)]
struct StagedMove<'a> {
    move_id: &'a str,
    object_key: &'a str,
    from_store_id: &'a str,
    to_store_id: &'a str,
    bytes: u64,
    sha256: &'a str,
    now_ms: i64,
}

impl Store {
    /// Register an external local volume or NAS media profile with an owned `.sigy-media-store` marker.
    ///
    /// Never creates missing mount root directories so an unmounted NAS/removable mount fails closed.
    ///
    /// # Errors
    /// Rejects invalid IDs/paths, conflicts on existing stores, symlinks, or missing mount directories.
    pub fn register_media_store(
        &mut self,
        id: &str,
        kind: MediaStoreKind,
        root_path: &str,
        max_inflight_io: Option<u32>,
        now_ms: i64,
    ) -> Result<MediaStoreView> {
        validate_key(id, "media store ID")?;
        if id == DEFAULT_STORE_ID || kind == MediaStoreKind::LocalDefault {
            return Err(Error::InvalidInput(
                "cannot register reserved default store",
            ));
        }
        if now_ms < 0 {
            return Err(Error::InvalidInput("media store timestamp"));
        }
        let max_io = max_inflight_io.unwrap_or(DEFAULT_MAX_INFLIGHT_IO);
        if !(1..=64).contains(&max_io) {
            return Err(Error::InvalidInput("max_inflight_io must be in 1..=64"));
        }
        let normalized_root = normalize_store_root(root_path, id)?;
        let root_str = normalized_root
            .to_str()
            .ok_or(Error::InvalidInput("media store path is not valid UTF-8"))?
            .to_owned();

        if let Some(existing) = self
            .connection
            .query_row(
                "SELECT id, kind, root_path, marker_uuid, state, max_inflight_io, created_ms, updated_ms
                 FROM media_stores WHERE id = ?1",
                [id],
                StoreRow::from_sql,
            )
            .optional()?
        {
            if existing.kind == kind && existing.root_path == root_str {
                return self.view_for_row(&existing);
            }
            return Err(Error::IdempotencyConflict);
        }

        let marker_uuid = if let Some(marker) = read_marker(&normalized_root, id)? {
            if marker.format != MARKER_FORMAT || marker.store_id != id {
                return Err(Error::IdempotencyConflict);
            }
            marker.marker_uuid
        } else {
            let uuid = generate_uuid_hex()?;
            write_marker(&normalized_root, id, &uuid)?;
            uuid
        };

        self.connection.execute(
            "INSERT INTO media_stores (id, kind, root_path, marker_uuid, state, max_inflight_io, created_ms, updated_ms)
             VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?6, ?6)",
            params![id, kind.as_str(), root_str, marker_uuid, max_io, now_ms],
        )?;
        let row = read_store_row(&self.connection, id)?;
        self.view_for_row(&row)
    }

    /// List every registered media store with live mount health and assigned object totals.
    ///
    /// # Errors
    /// Returns catalog read or integrity errors.
    pub fn list_media_stores(&self) -> Result<Vec<MediaStoreView>> {
        let mut stmt = self.connection.prepare(
            "SELECT id, kind, root_path, marker_uuid, state, max_inflight_io, created_ms, updated_ms
             FROM media_stores ORDER BY (id != 'default'), id",
        )?;
        let rows = stmt
            .query_map([], StoreRow::from_sql)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.iter().map(|row| self.view_for_row(row)).collect()
    }

    /// Read-only storage placement inventory for `doctor`, CLI, and desktop clients (ST-01).
    ///
    /// # Errors
    /// Returns catalog read or quota integrity errors without opening or walking media files.
    pub fn placement_inventory(&self) -> Result<PlacementInventory> {
        let dvr = self.dvr_status()?;
        let lib_dir = self.library_directory();
        let stores = self.list_media_stores()?;
        let temp_reserved_bytes = self.pending_move_reserved_bytes()?;
        let pending_move_count: i64 = self.connection.query_row(
            "SELECT count(*) FROM media_move_receipts WHERE state IN ('staged', 'verified', 'committed')",
            [],
            |row| row.get(0),
        )?;
        Ok(PlacementInventory {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            library_path: lib_dir.as_ref().map(|p| p.display().to_string()),
            catalog_path: lib_dir
                .as_ref()
                .map(|p| p.join("catalog.sqlite3").display().to_string()),
            default_media_path: lib_dir
                .as_ref()
                .map(|p| p.join("media").display().to_string()),
            quota_bytes: dvr.quota_bytes,
            charged_bytes: dvr.charged_bytes,
            reserved_bytes: dvr.reserved_bytes,
            available_bytes: dvr.available_bytes,
            temp_reserved_bytes,
            pending_move_count: u64::try_from(pending_move_count).map_err(|_| Error::StorageIntegrity)?,
            stores,
            unmeasured_locality_note:
                "Catalog tracking only; physical medium type, bus bandwidth, and device endurance are unmeasured."
                    .to_owned(),
        })
    }

    /// Return the owning `store_id` for a media object key (`"default"` if never relocated).
    ///
    /// # Errors
    /// Fails closed on invalid keys or catalog read errors.
    pub fn object_store_id(&self, key: &str) -> Result<String> {
        validate_object_key(key)?;
        let store_id: Option<String> = self
            .connection
            .query_row(
                "SELECT store_id FROM media_object_locations WHERE object_key = ?1",
                [key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(store_id.unwrap_or_else(|| DEFAULT_STORE_ID.to_owned()))
    }

    /// Update a registered non-default media store's administrative state (`active`, `read_only`, `offline`).
    ///
    /// # Errors
    /// Refuses changing `"default"` or unknown store IDs.
    pub fn set_media_store_state(
        &mut self,
        id: &str,
        state: MediaStoreState,
        now_ms: i64,
    ) -> Result<()> {
        if id == DEFAULT_STORE_ID {
            return Err(Error::InvalidInput(
                "cannot alter default media store state",
            ));
        }
        let changed = self.connection.execute(
            "UPDATE media_stores SET state = ?2, updated_ms = ?3 WHERE id = ?1",
            params![id, state.as_str(), now_ms],
        )?;
        if changed == 0 {
            return Err(Error::MissingMediaStore {
                store_id: id.to_owned(),
            });
        }
        Ok(())
    }

    pub(crate) fn clear_object_location(&mut self, key: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM media_object_locations WHERE object_key = ?1",
            [key],
        )?;
        Ok(())
    }

    pub(crate) fn audit_media_stores(&self) -> Result<()> {
        let default_row: Option<StoreRow> = self
            .connection
            .query_row(
                "SELECT id, kind, root_path, marker_uuid, state, max_inflight_io, created_ms, updated_ms
                 FROM media_stores WHERE id = 'default'",
                [],
                StoreRow::from_sql,
            )
            .optional()?;
        let Some(default_row) = default_row else {
            return Err(Error::StorageIntegrity);
        };
        if default_row.kind != MediaStoreKind::LocalDefault || !default_row.root_path.is_empty() {
            return Err(Error::StorageIntegrity);
        }
        let mut stmt = self.connection.prepare(
            "SELECT id, kind, root_path, marker_uuid, state, max_inflight_io, created_ms, updated_ms
             FROM media_stores",
        )?;
        let _rows = stmt
            .query_map([], StoreRow::from_sql)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(())
    }

    fn view_for_row(&self, row: &StoreRow) -> Result<MediaStoreView> {
        let (object_count, stored_bytes): (u64, u64) = if row.id == DEFAULT_STORE_ID {
            let mut count = 0_u64;
            let mut bytes = 0_u64;
            for object in self.retained_objects()? {
                if self.object_store_id(&object.key)? == DEFAULT_STORE_ID {
                    count = count.saturating_add(1);
                    bytes = bytes
                        .checked_add(object.bytes)
                        .ok_or(Error::StorageIntegrity)?;
                }
            }
            (count, bytes)
        } else {
            let (count, bytes): (i64, i64) = self.connection.query_row(
                "SELECT count(*), coalesce(sum(bytes), 0) FROM media_object_locations WHERE store_id = ?1",
                [&row.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            (
                u64::try_from(count).map_err(|_| Error::StorageIntegrity)?,
                u64::try_from(bytes).map_err(|_| Error::StorageIntegrity)?,
            )
        };
        let lib_dir = self.library_directory();
        Ok(MediaStoreView {
            id: row.id.clone(),
            kind: row.kind,
            root_path: row.root_path.clone(),
            marker_uuid: row.marker_uuid.clone(),
            state: row.state,
            max_inflight_io: row.max_inflight_io,
            mount_healthy: store_mount_healthy(row, lib_dir.as_deref()),
            object_count,
            stored_bytes,
            created_ms: row.created_ms,
            updated_ms: row.updated_ms,
        })
    }

    fn pending_move_reserved_bytes(&self) -> Result<u64> {
        let total: i64 = self.connection.query_row(
            "SELECT coalesce(sum(temp_reserved_bytes), 0)
             FROM media_move_receipts WHERE state IN ('staged', 'verified', 'committed')",
            [],
            |row| row.get(0),
        )?;
        u64::try_from(total).map_err(|_| Error::StorageIntegrity)
    }

    fn read_move_receipt(&self, move_id: &str) -> Result<Option<MediaMoveReceipt>> {
        self.connection
            .query_row(
                "SELECT move_id, object_key, from_store_id, to_store_id, bytes, sha256, state, temp_reserved_bytes, created_ms, updated_ms
                 FROM media_move_receipts WHERE move_id = ?1",
                [move_id],
                read_move_row,
            )
            .optional()
            .map_err(Error::from)
    }

    fn pending_moves(&self) -> Result<Vec<MediaMoveReceipt>> {
        let mut stmt = self.connection.prepare(
            "SELECT move_id, object_key, from_store_id, to_store_id, bytes, sha256, state, temp_reserved_bytes, created_ms, updated_ms
             FROM media_move_receipts
             WHERE state IN ('staged', 'verified', 'committed')
             ORDER BY created_ms ASC, move_id ASC",
        )?;
        let rows = stmt
            .query_map([], read_move_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    fn retained_object_identity(&self, key: &str) -> Result<(u64, String)> {
        if let Some((bytes, sha)) = self
            .connection
            .query_row(
                "SELECT bytes, sha256 FROM media_object_locations WHERE object_key = ?1",
                [key],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
        {
            return Ok((
                u64::try_from(bytes).map_err(|_| Error::StorageIntegrity)?,
                sha,
            ));
        }
        let interval: Option<(i64, String)> = self
            .connection
            .query_row(
                "SELECT s.byte_end - s.byte_start, s.sha256
                 FROM recording_intervals s
                 JOIN recordings r ON r.id = s.recording_id
                 WHERE s.object_key = ?1
                   AND r.storage_state IN ('reserved', 'retained')
                   AND (r.open_object_key IS NULL OR r.open_object_key != s.object_key)
                   AND NOT EXISTS (
                       SELECT 1 FROM recording_releases x
                       WHERE x.recording_id = s.recording_id AND x.segment_ordinal = s.ordinal
                   )
                 LIMIT 1",
                [key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match interval {
            Some((bytes, sha)) => Ok((
                u64::try_from(bytes).map_err(|_| Error::StorageIntegrity)?,
                sha,
            )),
            None => Err(Error::MissingMediaObject {
                key: key.to_owned(),
            }),
        }
    }

    fn insert_staged_move(&mut self, staged: StagedMove<'_>) -> Result<()> {
        let bytes_i64 = i64::try_from(staged.bytes).map_err(|_| Error::StorageQuota)?;
        self.connection.execute(
            "INSERT INTO media_move_receipts
             (move_id, object_key, from_store_id, to_store_id, bytes, sha256, state, temp_reserved_bytes, created_ms, updated_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'staged', ?5, ?7, ?7)",
            params![
                staged.move_id,
                staged.object_key,
                staged.from_store_id,
                staged.to_store_id,
                bytes_i64,
                staged.sha256,
                staged.now_ms,
            ],
        )?;
        Ok(())
    }

    fn mark_move_state(
        &mut self,
        move_id: &str,
        state: MediaMoveState,
        temp_reserved_bytes: u64,
        now_ms: i64,
    ) -> Result<()> {
        let reserved_i64 = i64::try_from(temp_reserved_bytes).map_err(|_| Error::StorageQuota)?;
        self.connection.execute(
            "UPDATE media_move_receipts
             SET state = ?2, temp_reserved_bytes = ?3, updated_ms = ?4
             WHERE move_id = ?1",
            params![move_id, state.as_str(), reserved_i64, now_ms],
        )?;
        Ok(())
    }

    fn commit_moved_location(
        &mut self,
        move_id: &str,
        object_key: &str,
        to_store_id: &str,
        bytes: u64,
        sha256: &str,
        now_ms: i64,
    ) -> Result<()> {
        let bytes_i64 = i64::try_from(bytes).map_err(|_| Error::StorageQuota)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO media_object_locations (object_key, store_id, bytes, sha256, moved_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(object_key) DO UPDATE SET
                 store_id = excluded.store_id,
                 bytes = excluded.bytes,
                 sha256 = excluded.sha256,
                 moved_ms = excluded.moved_ms",
            params![object_key, to_store_id, bytes_i64, sha256, now_ms],
        )?;
        tx.execute(
            "UPDATE media_move_receipts
             SET state = 'committed', updated_ms = ?2
             WHERE move_id = ?1",
            params![move_id, now_ms],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Re-point every catalog media location back onto `default` (used after restore consolidates media).
    pub(crate) fn reset_locations_to_default_on_restore(&mut self) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM media_object_locations", [])?;
        tx.execute(
            "UPDATE media_move_receipts SET state = 'aborted', temp_reserved_bytes = 0
             WHERE state IN ('staged', 'verified', 'committed')",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }
}
