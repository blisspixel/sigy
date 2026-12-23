//! Verification for owned media store identity, offline moves, crash recovery, and mount-loss fences (ST-01..ST-04).

use std::{
    fs,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use super::*;
use crate::{
    control::doctor::{self, DoctorState},
    library::Library,
    sources::{HttpHop, HttpSource, NetworkScope},
    storage::dvr::{Publication, Retention, hex},
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

fn setup_library(root: &Path) -> Result<Library> {
    let mut library = Library::open(root, true)?;
    let exe = std::env::current_exe()?
        .to_str()
        .ok_or(Error::InvalidInput("test executable"))?
        .to_owned();
    library
        .store_mut()
        .configure_dvr(512 * 1024, 128 * 1024 * 1024, 14, &exe)?;
    library.store_mut().register_source(
        "radio:v1",
        &HttpSource::new(
            "Test Radio",
            "https://example.com/audio",
            NetworkScope::PublicInternet {},
        )?,
    )?;
    Ok(library)
}

fn publish_object(library: &mut Library, id: &str, bytes: &[u8]) -> Result<(String, PathBuf)> {
    let sha = hex(&Sha256::digest(bytes));
    let job = library
        .store_mut()
        .admit_recording(id, "radio:v1", 60, 64 * 1024, Retention::Kept, false)?
        .ok_or(Error::StorageIntegrity)?;
    let length = u64::try_from(bytes.len()).map_err(|_| Error::StorageIntegrity)?;
    library.store_mut().publish_recording(
        &job.version,
        &Publication {
            bytes: length,
            sha256: sha,
            format: "wav",
            decoded_microseconds: 1_000_000,
            end_reason: "end_of_body",
            http_route: vec![HttpHop {
                origin: "https://example.com".into(),
                peer: std::net::SocketAddr::from(([8, 8, 8, 8], 443)),
                status: 200,
            }],
            observations: Vec::new(),
            segments_sealed: false,
            gap: None,
        },
    )?;
    let key = library
        .store()
        .recording(id)?
        .intervals
        .first()
        .ok_or(Error::StorageIntegrity)?
        .object_key
        .clone();
    crate::recordings::checked_directory(library.directory(), true)?;
    let path = crate::recordings::media_path(library.directory(), &key)?;
    fs::write(&path, bytes)?;
    Ok((key, path))
}

#[test]
fn placement_inventory_tracks_default_and_external_stores() -> TestResult {
    let temp = tempfile::tempdir()?;
    let mut lib = setup_library(&temp.path().join("library"))?;
    let payload_a = b"first retained object bytes";
    let payload_b = b"second retained object payload with extra length";
    let (_key_a, _) = publish_object(&mut lib, "rec-a", payload_a)?;
    let (_key_b, _) = publish_object(&mut lib, "rec-b", payload_b)?;

    let inventory = lib.store().placement_inventory()?;
    assert_eq!(inventory.os, std::env::consts::OS);
    assert_eq!(inventory.arch, std::env::consts::ARCH);
    assert!(inventory.default_media_path.is_some());
    assert_eq!(inventory.stores.len(), 1);
    assert_eq!(inventory.stores[0].id, DEFAULT_STORE_ID);
    assert_eq!(inventory.stores[0].kind, MediaStoreKind::LocalDefault);
    assert!(inventory.stores[0].mount_healthy);
    assert_eq!(inventory.stores[0].object_count, 2);
    assert_eq!(
        inventory.stores[0].stored_bytes,
        u64::try_from(payload_a.len() + payload_b.len())?
    );
    assert!(inventory.unmeasured_locality_note.contains("unmeasured"));

    // Registering a missing directory must fail closed without creating it.
    let missing_root = temp.path().join("never-created-mount");
    assert!(matches!(
        lib.store_mut().register_media_store(
            "vol2",
            MediaStoreKind::LocalVolume,
            &missing_root.display().to_string(),
            None,
            100,
        ),
        Err(Error::MissingMediaStore { ref store_id }) if store_id == "vol2"
    ));
    assert!(!missing_root.exists());

    // Register a real second local volume directory and verify its marker.
    let vol2_root = temp.path().join("vol2");
    fs::create_dir(&vol2_root)?;
    let registered = lib.store_mut().register_media_store(
        "vol2",
        MediaStoreKind::LocalVolume,
        &vol2_root.display().to_string(),
        Some(2),
        100,
    )?;
    assert_eq!(registered.kind, MediaStoreKind::LocalVolume);
    assert!(registered.mount_healthy);
    assert!(vol2_root.join(".sigy-media-store").is_file());

    // Idempotent repeat registration succeeds, while mismatched path or default override fails.
    let same = lib.store_mut().register_media_store(
        "vol2",
        MediaStoreKind::LocalVolume,
        &vol2_root.display().to_string(),
        Some(2),
        101,
    )?;
    assert_eq!(same.marker_uuid, registered.marker_uuid);
    let other_root = temp.path().join("vol3");
    fs::create_dir(&other_root)?;
    assert!(matches!(
        lib.store_mut().register_media_store(
            "vol2",
            MediaStoreKind::LocalVolume,
            &other_root.display().to_string(),
            None,
            102,
        ),
        Err(Error::IdempotencyConflict)
    ));
    assert!(
        lib.store_mut()
            .set_media_store_state(DEFAULT_STORE_ID, MediaStoreState::Offline, 102)
            .is_err()
    );

    Ok(())
}

#[test]
fn offline_move_relocates_media_and_updates_inventory_and_guards() -> TestResult {
    let temp = tempfile::tempdir()?;
    let mut lib = setup_library(&temp.path().join("library"))?;
    let payload_a = b"retained object a for second local volume";
    let payload_b = b"retained object b stays on default store";
    let (key_a, path_a) = publish_object(&mut lib, "rec-a", payload_a)?;
    let (key_b, _) = publish_object(&mut lib, "rec-b", payload_b)?;

    let vol2_root = temp.path().join("vol2");
    fs::create_dir(&vol2_root)?;
    lib.store_mut().register_media_store(
        "vol2",
        MediaStoreKind::LocalVolume,
        &vol2_root.display().to_string(),
        None,
        100,
    )?;

    // Refuse relocating while a retained reader lease is open on key_a.
    let (spec, _) = lib
        .store_mut()
        .admit_retained_reader("reader-1", "rec-a", 0, 200)?;
    assert!(matches!(
        move_media_object(&mut lib, &key_a, "vol2", Some("move-blocked"), 201),
        Err(Error::RequestState)
    ));
    let receipt = crate::recordings::retained::RetainedReadReceipt::for_test_completed(spec);
    lib.store_mut().finish_retained_reader(&receipt, 202)?;

    // Move key_a to vol2 with explicit move ID.
    let receipt = move_media_object(&mut lib, &key_a, "vol2", Some("move-a1"), 300)?;
    assert_eq!(receipt.state, MediaMoveState::Completed);
    assert_eq!(receipt.from_store_id, DEFAULT_STORE_ID);
    assert_eq!(receipt.to_store_id, "vol2");
    assert_eq!(receipt.temp_reserved_bytes, 0);
    assert!(!path_a.exists());

    let resolved_a = resolve_media_path(lib.directory(), lib.store(), &key_a)?;
    assert!(resolved_a.starts_with(vol2_root.canonicalize()?));
    assert_eq!(fs::read(&resolved_a)?, payload_a);

    // Same-ID replay is idempotent; conflicting target returns IdempotencyConflict.
    let replay = move_media_object(&mut lib, &key_a, "vol2", Some("move-a1"), 301)?;
    assert_eq!(replay.state, MediaMoveState::Completed);
    assert!(matches!(
        move_media_object(&mut lib, &key_a, DEFAULT_STORE_ID, Some("move-a1"), 302),
        Err(Error::IdempotencyConflict)
    ));
    assert!(matches!(
        move_media_object(&mut lib, &key_a, "vol2", Some("move-same-store"), 303),
        Err(Error::InvalidInput(_))
    ));

    let inv = lib.store().placement_inventory()?;
    let def = inv
        .stores
        .iter()
        .find(|s| s.id == DEFAULT_STORE_ID)
        .ok_or("missing default")?;
    let v2 = inv
        .stores
        .iter()
        .find(|s| s.id == "vol2")
        .ok_or("missing vol2")?;
    assert_eq!(def.object_count, 1);
    assert_eq!(def.stored_bytes, u64::try_from(payload_b.len())?);
    assert_eq!(v2.object_count, 1);
    assert_eq!(v2.stored_bytes, u64::try_from(payload_a.len())?);
    assert_eq!(lib.store().object_store_id(&key_b)?, DEFAULT_STORE_ID);

    // Verify backup media checksum helper and whole-library backup consolidate both stores cleanly.
    assert_eq!(crate::backup::verify_library_media(&lib)?, 2);
    let backup_dir = temp.path().join("backup-out");
    let manifest = crate::backup::backup(&lib, &backup_dir)?;
    assert_eq!(manifest.media.len(), 2);

    // Restoring consolidates media onto default store and resets relocated store mappings.
    let restored_dir = temp.path().join("restored-library");
    crate::backup::restore(&backup_dir, &restored_dir)?;
    let restored = Library::open(&restored_dir, false)?;
    assert_eq!(restored.store().object_store_id(&key_a)?, DEFAULT_STORE_ID);
    assert!(
        resolve_media_path(restored.directory(), restored.store(), &key_a)?
            .starts_with(restored.directory())
    );
    assert_eq!(crate::backup::verify_library_media(&restored)?, 2);

    Ok(())
}

#[test]
fn interrupted_move_reconciliation_and_quota_headroom_work() -> TestResult {
    let temp = tempfile::tempdir()?;
    let mut lib = setup_library(&temp.path().join("library"))?;
    let payload = vec![0x5Au8; 4_096];
    let (key, src_path) = publish_object(&mut lib, "rec-q", &payload)?;
    let (bytes, sha256) = lib.store().retained_object_identity(&key)?;

    let vol2_root = temp.path().join("vol2");
    fs::create_dir(&vol2_root)?;
    let v2 = lib.store_mut().register_media_store(
        "vol2",
        MediaStoreKind::LocalVolume,
        &vol2_root.display().to_string(),
        None,
        100,
    )?;

    // Quota exhaustion blocks temporary duplicate move copy without losing source.
    let exe = std::env::current_exe()?
        .to_str()
        .ok_or(Error::InvalidInput("test executable"))?
        .to_owned();
    let dvr = lib.store().dvr_status()?;
    lib.store_mut()
        .configure_dvr(dvr.charged_bytes, 64 * 1024 * 1024, 14, &exe)?;
    assert!(matches!(
        move_media_object(&mut lib, &key, "vol2", Some("move-nospace"), 200),
        Err(Error::StorageQuota)
    ));
    assert!(src_path.is_file());

    // Restore headroom and simulate crash during Verified staging before commit.
    lib.store_mut()
        .configure_dvr(512 * 1024, 64 * 1024 * 1024, 14, &exe)?;
    lib.store_mut().insert_staged_move(StagedMove {
        move_id: "move-crashed-verified",
        object_key: &key,
        from_store_id: DEFAULT_STORE_ID,
        to_store_id: "vol2",
        bytes,
        sha256: &sha256,
        now_ms: 300,
    })?;
    let to_root = Path::new(&v2.root_path);
    let staged_file = temp_move_path(to_root, &key, "move-crashed-verified")?;
    fs::write(&staged_file, &payload)?;
    lib.store_mut().mark_move_state(
        "move-crashed-verified",
        MediaMoveState::Verified,
        bytes,
        301,
    )?;

    let settled_abort = reconcile_interrupted_moves(&mut lib, 310)?;
    assert_eq!(settled_abort.len(), 1);
    assert_eq!(settled_abort[0].state, MediaMoveState::Aborted);
    assert_eq!(settled_abort[0].temp_reserved_bytes, 0);
    assert!(!staged_file.exists());
    assert!(src_path.is_file());
    assert_eq!(lib.store().object_store_id(&key)?, DEFAULT_STORE_ID);

    // Simulate crash right after commit_moved_location (destination present, old source not yet unlinked).
    lib.store_mut().insert_staged_move(StagedMove {
        move_id: "move-crashed-committed",
        object_key: &key,
        from_store_id: DEFAULT_STORE_ID,
        to_store_id: "vol2",
        bytes,
        sha256: &sha256,
        now_ms: 400,
    })?;
    let dst = object_path_in_root(to_root, &key, "vol2")?;
    fs::write(&dst, &payload)?;
    lib.store_mut().commit_moved_location(
        "move-crashed-committed",
        &key,
        "vol2",
        bytes,
        &sha256,
        401,
    )?;
    assert!(src_path.is_file());

    let settled_commit = reconcile_interrupted_moves(&mut lib, 410)?;
    assert_eq!(settled_commit.len(), 1);
    assert_eq!(settled_commit[0].state, MediaMoveState::Completed);
    assert!(!src_path.exists());
    assert!(dst.is_file());
    assert_eq!(lib.store().object_store_id(&key)?, "vol2");

    Ok(())
}

#[test]
fn nas_mount_loss_fails_closed_without_creating_dirs_or_pruning() -> TestResult {
    let temp = tempfile::tempdir()?;
    let mut lib = setup_library(&temp.path().join("library"))?;
    let payload = b"nas hosted recording payload";
    let (key, _) = publish_object(&mut lib, "rec-nas", payload)?;

    let nas_mount = temp.path().join("nas-mount");
    fs::create_dir(&nas_mount)?;
    lib.store_mut().register_media_store(
        "nas1",
        MediaStoreKind::NasProfile,
        &nas_mount.display().to_string(),
        Some(1),
        100,
    )?;
    move_media_object(&mut lib, &key, "nas1", Some("move-to-nas"), 200)?;
    let healthy_doctor = doctor::apply(lib.store())?.doctor.ok_or("missing doctor")?;
    let healthy_check = healthy_doctor
        .checks
        .iter()
        .find(|c| c.name == "storage_placement")
        .ok_or("missing storage_placement")?;
    assert_eq!(healthy_check.state, DoctorState::Ok);

    // Simulate unmounted SMB/NFS share.
    fs::remove_dir_all(&nas_mount)?;
    assert!(!nas_mount.exists());

    assert!(matches!(
        resolve_media_path(lib.directory(), lib.store(), &key),
        Err(Error::MissingMediaStore { ref store_id }) if store_id == "nas1"
    ));
    assert!(!nas_mount.exists());

    // Doctor surfaces Blocked on unmounted store holding retained objects.
    let broken_doctor = doctor::apply(lib.store())?.doctor.ok_or("missing doctor")?;
    let broken_check = broken_doctor
        .checks
        .iter()
        .find(|c| c.name == "storage_placement")
        .ok_or("missing storage_placement")?;
    assert_eq!(broken_check.state, DoctorState::Blocked);

    // Deleting or backing up refuses without losing or marking catalog rows deleted.
    assert!(matches!(
        crate::recordings::delete(&mut lib, "rec-nas", false),
        Err(Error::MissingMediaStore { ref store_id }) if store_id == "nas1"
    ));
    assert_eq!(lib.store().recording("rec-nas")?.storage_state, "retained");
    assert!(matches!(
        crate::backup::backup(&lib, &temp.path().join("backup-fail")),
        Err(Error::MissingMediaStore { ref store_id }) if store_id == "nas1"
    ));

    // Re-mounting directory with wrong or missing marker also refuses.
    fs::create_dir(&nas_mount)?;
    assert!(matches!(
        resolve_media_path(lib.directory(), lib.store(), &key),
        Err(Error::MissingMediaStore { ref store_id }) if store_id == "nas1"
    ));

    Ok(())
}
