//! Backup and restore on real catalogs and media files in temporary directories.

use std::path::Path;

use sha2::{Digest, Sha256};

use super::*;
use crate::{
    sources::{HttpHop, HttpSource, NetworkScope},
    storage::dvr::{Publication, Retention},
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;
type Damage<'a> = &'a dyn Fn(&Path) -> std::io::Result<()>;

fn library(root: &Path) -> Result<Library> {
    let mut library = Library::open(root, true)?;
    let executable = std::env::current_exe()?;
    library.store_mut().configure_dvr(
        10_000,
        64 * 1024 * 1024,
        14,
        executable
            .to_str()
            .ok_or(Error::InvalidInput("test executable"))?,
    )?;
    library.store_mut().register_source(
        "radio:v1",
        &HttpSource::new(
            "Test radio",
            "https://example.com/audio",
            NetworkScope::PublicInternet {},
        )?,
    )?;
    Ok(library)
}

fn publish(library: &mut Library, id: &str, bytes: &[u8]) -> Result<PathBuf> {
    let sha = hex(&Sha256::digest(bytes));
    let job = library
        .store_mut()
        .admit_recording(id, "radio:v1", 60, 600, Retention::Kept, false)?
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
    Ok(path)
}

fn populated(root: &Path) -> Result<Library> {
    let mut library = library(root)?;
    publish(&mut library, "one", b"first retained recording bytes")?;
    publish(
        &mut library,
        "two",
        "second recording, not ASCII: \u{6771}\u{4eac}".as_bytes(),
    )?;
    Ok(library)
}

#[test]
fn backup_and_restore_reproduce_the_catalog_and_every_retained_object() -> TestResult {
    let root = tempfile::tempdir()?;
    let original = populated(&root.path().join("library"))?;
    let manifest = backup(&original, &root.path().join("backup"))?;
    assert_eq!(manifest.format, BACKUP_FORMAT);
    assert_eq!(manifest.media.len(), 2);
    assert_eq!(verify(&root.path().join("backup"))?, manifest);
    let before = original.store().recordings(None, 10)?;
    drop(original);

    let restored_path = root.path().join("restored");
    restore(&root.path().join("backup"), &restored_path)?;
    let restored = Library::open(&restored_path, false)?;
    assert_eq!(
        serde_json::to_value(restored.store().recordings(None, 10)?)?,
        serde_json::to_value(&before)?
    );
    for recording in &before {
        let interval = recording.intervals.first().ok_or("interval")?;
        let bytes = fs::read(crate::recordings::media_path(
            &restored_path,
            &interval.object_key,
        )?)?;
        assert_eq!(hex(&Sha256::digest(&bytes)), interval.sha256);
    }
    assert!(restored.store().integrity_ok()?);
    Ok(())
}

#[test]
fn existing_destinations_are_refused_and_nothing_is_overwritten() -> TestResult {
    let root = tempfile::tempdir()?;
    let original = populated(&root.path().join("library"))?;
    fs::create_dir(root.path().join("taken"))?;
    assert!(backup(&original, &root.path().join("taken")).is_err());
    backup(&original, &root.path().join("backup"))?;
    assert!(restore(&root.path().join("backup"), &root.path().join("library")).is_err());
    assert!(restore(&root.path().join("backup"), &root.path().join("taken")).is_err());
    assert!(fs::read_dir(root.path().join("taken"))?.next().is_none());
    Ok(())
}

#[test]
fn a_missing_or_changed_source_object_fails_the_backup() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut original = library(&root.path().join("library"))?;
    let path = publish(&mut original, "one", b"original bytes")?;
    fs::write(&path, b"changed bytes!")?;
    assert!(matches!(
        backup(&original, &root.path().join("changed")),
        Err(Error::Analysis("backup-media-mismatch"))
    ));
    assert!(!root.path().join("changed").join(MANIFEST).exists());
    fs::remove_file(&path)?;
    assert!(matches!(
        backup(&original, &root.path().join("missing")),
        Err(Error::Analysis("backup-media-unavailable"))
    ));
    Ok(())
}

#[test]
fn tampered_missing_extra_or_malformed_backups_do_not_restore() -> TestResult {
    let root = tempfile::tempdir()?;
    let original = populated(&root.path().join("library"))?;
    let manifest = backup(&original, &root.path().join("backup"))?;
    drop(original);
    let object = manifest.media.first().ok_or("media")?;
    let cases: [(&str, Damage<'_>); 5] = [
        ("changed media", &|dir| {
            fs::write(
                dir.join("media").join(format!("{}.media", object.key)),
                b"x",
            )
        }),
        ("missing media", &|dir| {
            fs::remove_file(dir.join("media").join(format!("{}.media", object.key)))
        }),
        ("extra media", &|dir| {
            fs::write(
                dir.join("media")
                    .join("0123456789abcdef0123456789abcdef.media"),
                b"x",
            )
        }),
        ("changed catalog", &|dir| {
            let mut file = fs::OpenOptions::new()
                .append(true)
                .open(dir.join(CATALOG))?;
            file.write_all(b"trailing")
        }),
        ("malformed manifest", &|dir| {
            fs::write(dir.join(MANIFEST), b"{\"format\":")
        }),
    ];
    for (index, (name, damage)) in cases.iter().enumerate() {
        let copy = root.path().join(format!("copy-{index}"));
        copy_tree(&root.path().join("backup"), &copy)?;
        damage(&copy)?;
        assert!(verify(&copy).is_err(), "{name}");
        let target = root.path().join(format!("restored-{index}"));
        assert!(restore(&copy, &target).is_err(), "{name}");
        assert!(!target.exists(), "{name} left a library");
        assert!(
            !root
                .path()
                .join(format!(".restored-{index}.restoring"))
                .exists(),
            "{name} left staging"
        );
    }
    Ok(())
}

#[test]
fn a_manifest_that_omits_an_object_the_catalog_needs_is_refused() -> TestResult {
    let root = tempfile::tempdir()?;
    let original = populated(&root.path().join("library"))?;
    let mut manifest = backup(&original, &root.path().join("backup"))?;
    drop(original);
    let removed = manifest.media.remove(0);
    manifest.media_bytes -= removed.bytes;
    fs::remove_file(
        root.path()
            .join("backup")
            .join("media")
            .join(format!("{}.media", removed.key)),
    )?;
    fs::write(
        root.path().join("backup").join(MANIFEST),
        serde_json::to_vec(&manifest)?,
    )?;
    verify(&root.path().join("backup"))?;
    let target = root.path().join("restored");
    assert!(restore(&root.path().join("backup"), &target).is_err());
    assert!(!target.exists());
    Ok(())
}

#[test]
fn backup_restores_one_recognized_chunk() -> TestResult {
    use crate::recognition::{
        LocalAsrOutcome, LocalAsrRequest, ReapedLocalAsr, RecognitionCoverage, RecognitionOutput,
    };
    let root = tempfile::tempdir()?;
    let mut library = library(&root.path().join("library"))?;
    publish(&mut library, "spoken", b"retained-audio")?;
    library
        .store_mut()
        .admit_analysis("spoken", "spoken", false, 10)?;
    library.store_mut().publish_analysis("spoken", 1)?;
    let request = LocalAsrRequest {
        id: "asr".into(),
        analysis_id: "spoken".into(),
        analysis_revision: 1,
        profile: "synthetic-storage-fixture-v1".into(),
        profile_sha256: "b".repeat(64),
        parent_revision: 0,
    };
    let work = library
        .store_mut()
        .admit_local_asr(&request, 20)?
        .1
        .ok_or(Error::StorageIntegrity)?;
    let chunk = work.input.chunks.first().ok_or(Error::StorageIntegrity)?;
    let output = RecognitionOutput {
        profile_sha256: work.job.request.profile_sha256.clone(),
        manifest_sha256: work.job.manifest_sha256.clone(),
        coverages: vec![RecognitionCoverage {
            ordinal: chunk.ordinal,
            interval_ordinal: chunk.interval_ordinal,
            start_us: chunk.start_us,
            end_us: chunk.end_us,
            source_sha256: chunk.source_sha256.clone(),
            decoded_sha256: "c".repeat(64),
            sample_rate: 16_000,
            sample_count: 16_000,
        }],
        cues: Vec::new(),
    };
    let mut reaped = ReapedLocalAsr::synthetic_fixture(&work, LocalAsrOutcome::Succeeded(output));
    reaped.set_observations(vec![crate::execution::GroupAccount {
        role: "recognize",
        ordinal: 0,
        mechanism: "job_object",
        peak_memory_bytes: Some(4_096),
        cpu_time_us: Some(12),
    }]);
    library.store_mut().finish_local_asr(&work, &reaped, 21)?;
    backup(&library, &root.path().join("backup"))?;
    drop(library);
    let restored_path = root.path().join("restored");
    restore(&root.path().join("backup"), &restored_path)?;
    let restored = Library::open(&restored_path, false)?;
    let page = restored.store().transcript_cues_page("spoken", 1, None)?;
    assert_eq!(page.transcript.outcome, "no_text");
    assert_eq!(page.coverages.len(), 1);
    assert_eq!(page.coverages[0].sample_count, 16_000);
    let cost = restored.store().recognition_worker_cost()?;
    assert_eq!(cost.complete_groups, 1);
    assert_eq!(cost.peak_memory_bytes, Some(4_096));
    assert_eq!(cost.cpu_time_us, Some(12));
    assert!(restored.store().dvr_status()?.decoder.is_none());
    Ok(())
}

#[test]
fn restore_clears_imported_decoder_path() -> TestResult {
    let root = tempfile::tempdir()?;
    let original = populated(&root.path().join("library"))?;
    assert!(original.store().dvr_status()?.decoder.is_some());
    backup(&original, &root.path().join("backup"))?;
    drop(original);

    let restored_path = root.path().join("restored");
    restore(&root.path().join("backup"), &restored_path)?;
    let mut restored = Library::open(&restored_path, false)?;
    assert!(restored.store().dvr_status()?.decoder.is_none());
    let decoder = std::env::current_exe()?;
    let decoder = decoder.to_str().ok_or("decoder path")?;
    let store = restored.store_mut();
    store.configure_dvr(1_234_567_891, 123_456_789, 31, decoder)?;
    let expected = serde_json::to_value(store.dvr_status()?)?;
    store.clear_dvr_decoder()?;
    let before = serde_json::to_value(store.dvr_status()?)?;
    for invalid in ["ffmpeg", restored_path.to_str().ok_or("library path")?] {
        assert!(store.set_dvr_decoder(invalid).is_err());
        assert_eq!(serde_json::to_value(store.dvr_status()?)?, before);
    }
    store.set_dvr_decoder(decoder)?;
    drop(restored);
    let reopened = Library::open(&restored_path, false)?;
    assert_eq!(
        serde_json::to_value(reopened.store().dvr_status()?)?,
        expected
    );
    Ok(())
}

#[test]
fn backup_manifest_bounds_reject_excessive_media_or_catalog() -> TestResult {
    let root = tempfile::tempdir()?;
    let original = populated(&root.path().join("library"))?;
    backup(&original, &root.path().join("backup"))?;
    drop(original);

    let manifest_path = root.path().join("backup").join("manifest.json");
    let mut manifest: BackupManifest = serde_json::from_slice(&fs::read(&manifest_path)?)?;

    // Excessive catalog bytes
    manifest.catalog.bytes = MAX_CATALOG_BYTES + 1;
    fs::write(&manifest_path, serde_json::to_vec(&manifest)?)?;
    assert!(matches!(
        verify(&root.path().join("backup")),
        Err(Error::InvalidInput("backup catalog exceeds byte ceiling"))
    ));

    // Excessive media objects
    manifest.catalog.bytes = 100;
    manifest.media = (0..=MAX_MEDIA_OBJECTS)
        .map(|i| BackupObject {
            key: format!("obj_{i}"),
            bytes: 10,
            sha256: "0".repeat(64),
        })
        .collect();
    manifest.media_bytes = (MAX_MEDIA_OBJECTS + 1) as u64 * 10;
    fs::write(&manifest_path, serde_json::to_vec(&manifest)?)?;
    assert!(matches!(
        verify(&root.path().join("backup")),
        Err(Error::InvalidInput(
            "backup media object count exceeds limit"
        ))
    ));

    Ok(())
}

#[cfg(unix)]
#[test]
fn backup_verify_refuses_symlinked_root_and_media_directory() -> TestResult {
    let root = tempfile::tempdir()?;
    let original = populated(&root.path().join("library"))?;
    let real_backup = root.path().join("real-backup");
    backup(&original, &real_backup)?;
    drop(original);

    let root_link = root.path().join("backup-root-link");
    std::os::unix::fs::symlink(&real_backup, &root_link)?;
    assert!(matches!(verify(&root_link), Err(Error::InvalidInput(_))));

    let media_target = root.path().join("external-media");
    fs::create_dir(&media_target)?;
    fs::remove_dir_all(real_backup.join("media"))?;
    std::os::unix::fs::symlink(&media_target, real_backup.join("media"))?;
    assert!(verify(&real_backup).is_err());
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}
mod release_schema_v59;
mod retained_excerpts;
mod retained_readers;
