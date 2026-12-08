//! Self-contained redacted provenance report bundles and independent verifier (Operation 46).
//!
//! A report bundle (`sigy-report-bundle-v1`) writes `provenance.json`, optional verified
//! cited media segment objects (`media/<object_key>.media`), and `manifest.json` last into a
//! fresh `0700` directory. Full URLs, endpoints, credentials, local filesystem paths, and
//! raw catalog databases are omitted. `verify()` checks every file hash, path boundary, and
//! internal citation link without opening any catalog or contacting any network.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Error, Result,
    control::SourceView,
    library::Library,
    monitor::{FindingOriginal, MonitorCoverage},
    storage::dvr::{RecordingGap, RecordingInterval, hex, validate_object_key},
};

#[cfg(test)]
mod tests;

pub const REPORT_BUNDLE_FORMAT: &str = "sigy-report-bundle-v1";
const MANIFEST_FILE: &str = "manifest.json";
const PROVENANCE_FILE: &str = "provenance.json";
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PROVENANCE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_BUNDLE_FILES: usize = 256;
const MAX_BUNDLE_MEDIA_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BundleKind {
    MonitorBriefing,
    TaskBriefing,
    Finding,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleFile {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportBundleManifest {
    pub format: String,
    pub schema_version: u32,
    pub created_ms: i64,
    pub bundle_kind: BundleKind,
    pub catalog: bool,
    pub authority: String,
    pub redacted: bool,
    pub include_audio: bool,
    pub note: String,
    pub files: Vec<BundleFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BundleScope {
    MonitorBriefing {
        monitor_id: String,
        briefing_id: String,
        monitor_version: u32,
        generation: u32,
        from_ms: i64,
        to_ms: i64,
        corroboration: u32,
        coverage: MonitorCoverage,
    },
    TaskBriefing {
        task_id: String,
        monitor_id: String,
        briefing_id: String,
        scope_sha256: String,
        generation: u32,
        snapshot_ordinal: u32,
        created_ms: i64,
    },
    Finding {
        monitor_id: String,
        finding_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleRecording {
    pub id: String,
    pub source_revision: String,
    pub state: String,
    pub storage_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoded_microseconds: Option<u64>,
    pub intervals: Vec<RecordingInterval>,
    pub gaps: Vec<RecordingGap>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleTranscript {
    pub id: String,
    pub revision: i64,
    pub analysis_revision: i64,
    pub recording_id: String,
    pub media_sha256: String,
    pub kind: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_revision: Option<i64>,
    pub profile: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_generation: Option<i64>,
    pub stale: bool,
    pub amount_micros: i64,
    pub created_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleTranslation {
    pub transcript_id: String,
    pub transcript_revision: i64,
    pub revision: i64,
    pub target: String,
    pub profile: String,
    pub profile_sha256: String,
    pub job_id: String,
    pub job_generation: i64,
    pub stale: bool,
    pub amount_micros: i64,
    pub created_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleFinding {
    pub monitor_id: String,
    pub finding_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_ordinal: Option<u32>,
    pub recording_id: String,
    pub original_state: FindingOriginal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_us: Option<u64>,
    pub transcript_id: String,
    pub transcript_revision: i64,
    pub translation_revision: i64,
    pub translation_target: String,
    pub cue_ordinal: u32,
    pub script: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translated: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untranslated_reason: Option<String>,
    pub stale_transcript: bool,
    pub stale_translation: bool,
    pub audio_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportProvenance {
    pub format: String,
    pub schema_version: u32,
    pub created_ms: i64,
    pub redacted: bool,
    pub scope: BundleScope,
    pub sources: Vec<SourceView>,
    pub recordings: Vec<BundleRecording>,
    pub transcripts: Vec<BundleTranscript>,
    pub translations: Vec<BundleTranslation>,
    pub language_evidence: Vec<serde_json::Value>,
    pub findings: Vec<BundleFinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiedReportBundle {
    pub manifest: ReportBundleManifest,
    pub verified_files: usize,
    pub verified_findings: usize,
    pub verified_audio_files: usize,
    pub verified_media_bytes: u64,
}

/// Export a redacted self-contained provenance bundle for one monitor briefing.
/// # Errors
/// Refuses an existing destination, unknown briefing, or inconsistent media hashes.
pub fn export_monitor_briefing(
    library: &Library,
    monitor_id: &str,
    briefing_id: &str,
    destination: &Path,
    include_audio: bool,
) -> Result<ReportBundleManifest> {
    let page = library.store().briefing(monitor_id, briefing_id)?;
    let findings_spec: Vec<(String, String, Option<u32>)> = page
        .members
        .iter()
        .map(|member| {
            (
                page.monitor_id.clone(),
                member.finding_id.clone(),
                Some(member.group_ordinal),
            )
        })
        .collect();
    let scope = BundleScope::MonitorBriefing {
        monitor_id: page.monitor_id,
        briefing_id: page.id,
        monitor_version: page.monitor_version,
        generation: page.generation,
        from_ms: page.from_ms,
        to_ms: page.to_ms,
        corroboration: page.corroboration,
        coverage: page.coverage,
    };
    write_bundle(
        library,
        BundleKind::MonitorBriefing,
        scope,
        &findings_spec,
        destination,
        include_audio,
    )
}

/// Export a redacted self-contained provenance bundle for one task evidence briefing.
/// # Errors
/// Refuses an existing destination, missing task briefing, or inconsistent media hashes.
pub fn export_task_briefing(
    library: &Library,
    task_id: &str,
    destination: &Path,
    include_audio: bool,
) -> Result<ReportBundleManifest> {
    let task = library.store().task(task_id)?;
    let briefing = library
        .store()
        .task_evidence_briefing(task_id)?
        .ok_or(Error::NotFound)?;
    let findings_spec: Vec<(String, String, Option<u32>)> = briefing
        .members
        .iter()
        .map(|member| {
            (
                briefing.monitor_id.clone(),
                member.finding_id.clone(),
                Some(member.group_ordinal),
            )
        })
        .collect();
    let scope = BundleScope::TaskBriefing {
        task_id: task.id,
        monitor_id: briefing.monitor_id,
        briefing_id: briefing.id,
        scope_sha256: task.scope_sha256,
        generation: briefing.generation,
        snapshot_ordinal: briefing.snapshot.ordinal,
        created_ms: briefing.created_ms,
    };
    write_bundle(
        library,
        BundleKind::TaskBriefing,
        scope,
        &findings_spec,
        destination,
        include_audio,
    )
}

/// Export a redacted self-contained provenance bundle for a single monitor finding.
/// # Errors
/// Refuses an existing destination, unknown finding, or inconsistent media hashes.
pub fn export_finding(
    library: &Library,
    monitor_id: &str,
    finding_id: &str,
    destination: &Path,
    include_audio: bool,
) -> Result<ReportBundleManifest> {
    let finding = library.store().finding(monitor_id, finding_id)?;
    let findings_spec = vec![(finding.monitor_id.clone(), finding.id.clone(), None)];
    let scope = BundleScope::Finding {
        monitor_id: finding.monitor_id,
        finding_id: finding.id,
    };
    write_bundle(
        library,
        BundleKind::Finding,
        scope,
        &findings_spec,
        destination,
        include_audio,
    )
}

fn write_bundle(
    library: &Library,
    bundle_kind: BundleKind,
    scope: BundleScope,
    finding_keys: &[(String, String, Option<u32>)],
    destination: &Path,
    include_audio: bool,
) -> Result<ReportBundleManifest> {
    fresh_dir(destination)?;
    let created_ms = crate::storage::now_ms()?;
    let (mut provenance, audio_plan) =
        collect_provenance(library, scope, finding_keys, created_ms, include_audio)?;
    create_private_dir(destination)?;

    let mut files = Vec::new();
    let mut media_bytes_total = 0_u64;
    if !audio_plan.is_empty() {
        create_private_dir(&destination.join("media"))?;
    }
    let mut copied_objects: BTreeMap<String, (String, u64, String)> = BTreeMap::new();
    for (idx, item) in audio_plan {
        let relative = format!("media/{}.media", item.object_key);
        if let Some((path, _, sha)) = copied_objects.get(&item.object_key) {
            provenance.findings[idx].audio_status = "included".into();
            provenance.findings[idx].audio_path = Some(path.clone());
            provenance.findings[idx].audio_sha256 = Some(sha.clone());
            continue;
        }
        let source = crate::recordings::media_path(library.directory(), &item.object_key)?;
        if !source.is_file() {
            provenance.findings[idx].audio_status = "missing".into();
            continue;
        }
        let target = destination
            .join("media")
            .join(format!("{}.media", item.object_key));
        let (bytes, sha) =
            copy_verified(&source, &target, item.expected_bytes, &item.expected_sha256)?;
        media_bytes_total = media_bytes_total
            .checked_add(bytes)
            .ok_or(Error::InvalidInput("bundle media byte overflow"))?;
        if media_bytes_total > MAX_BUNDLE_MEDIA_BYTES || files.len() + 2 > MAX_BUNDLE_FILES {
            return Err(Error::InvalidInput("bundle media limit exceeded"));
        }
        files.push(BundleFile {
            path: relative.clone(),
            bytes,
            sha256: sha.clone(),
        });
        copied_objects.insert(item.object_key, (relative.clone(), bytes, sha.clone()));
        provenance.findings[idx].audio_status = "included".into();
        provenance.findings[idx].audio_path = Some(relative);
        provenance.findings[idx].audio_sha256 = Some(sha);
    }

    let provenance_bytes = serde_json::to_vec_pretty(&provenance)?;
    if provenance_bytes.len() as u64 > MAX_PROVENANCE_BYTES {
        return Err(Error::InvalidInput(
            "bundle provenance exceeds byte ceiling",
        ));
    }
    let (prov_len, prov_sha) =
        write_private_file(&destination.join(PROVENANCE_FILE), &provenance_bytes)?;
    files.insert(
        0,
        BundleFile {
            path: PROVENANCE_FILE.into(),
            bytes: prov_len,
            sha256: prov_sha,
        },
    );
    files.sort_by(|a, b| a.path.cmp(&b.path));

    let manifest = ReportBundleManifest {
        format: REPORT_BUNDLE_FORMAT.into(),
        schema_version: crate::storage::SCHEMA_VERSION,
        created_ms,
        bundle_kind,
        catalog: false,
        authority: "none".into(),
        redacted: true,
        include_audio,
        note: "Self-contained redacted provenance bundle. Hashes verify bundle integrity, not cryptographic signatures or semantic truth.".into(),
        files,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    write_private_file(&destination.join(MANIFEST_FILE), &manifest_bytes)?;
    #[cfg(unix)]
    {
        if destination.join("media").is_dir() {
            sync_dir(&destination.join("media"))?;
        }
        sync_dir(destination)?;
    }
    Ok(manifest)
}

struct AudioCopyPlan {
    object_key: String,
    expected_bytes: u64,
    expected_sha256: String,
}

fn collect_provenance(
    library: &Library,
    scope: BundleScope,
    finding_keys: &[(String, String, Option<u32>)],
    created_ms: i64,
    include_audio: bool,
) -> Result<(ReportProvenance, Vec<(usize, AudioCopyPlan)>)> {
    let store = library.store();
    let (findings, recording_ids, transcript_keys, translation_keys) =
        load_bundle_findings(store, finding_keys, include_audio)?;

    let mut recordings = Vec::new();
    let mut source_ids = BTreeSet::new();
    let mut recording_map = BTreeMap::new();
    for recording_id in &recording_ids {
        let rec = store.recording(recording_id)?;
        source_ids.insert(rec.source_revision.clone());
        let bundle_rec = BundleRecording {
            id: rec.id.clone(),
            source_revision: rec.source_revision,
            state: rec.state,
            storage_state: rec.storage_state,
            format: rec.format,
            sha256: rec.sha256,
            decoded_microseconds: rec.decoded_microseconds,
            intervals: rec.intervals,
            gaps: rec.gaps,
        };
        recording_map.insert(recording_id.clone(), bundle_rec.clone());
        recordings.push(bundle_rec);
    }

    let mut sources = Vec::new();
    for source_id in &source_ids {
        if let Some(revision) = store.source(source_id)? {
            sources.push(SourceView::from(revision));
        }
    }

    let mut transcripts = Vec::new();
    let mut language_evidence = Vec::new();
    for (transcript_id, rev) in &transcript_keys {
        transcripts.push(store.bundle_transcript_row(transcript_id, *rev)?);
        language_evidence.extend(store.bundle_language_evidence_rows(transcript_id, *rev)?);
    }

    let mut translations = Vec::new();
    for (transcript_id, tr_rev, rev) in &translation_keys {
        translations.push(store.bundle_translation_row(transcript_id, *tr_rev, *rev)?);
    }

    let audio_plan = if include_audio {
        plan_bundle_audio(&findings, &recording_map)
    } else {
        Vec::new()
    };

    Ok((
        ReportProvenance {
            format: REPORT_BUNDLE_FORMAT.into(),
            schema_version: crate::storage::SCHEMA_VERSION,
            created_ms,
            redacted: true,
            scope,
            sources,
            recordings,
            transcripts,
            translations,
            language_evidence,
            findings,
        },
        audio_plan,
    ))
}

type FindingKeys = (
    Vec<BundleFinding>,
    BTreeSet<String>,
    BTreeSet<(String, i64)>,
    BTreeSet<(String, i64, i64)>,
);

fn load_bundle_findings(
    store: &crate::storage::Store,
    finding_keys: &[(String, String, Option<u32>)],
    include_audio: bool,
) -> Result<FindingKeys> {
    let mut findings = Vec::with_capacity(finding_keys.len());
    let mut recording_ids = BTreeSet::new();
    let mut transcript_keys = BTreeSet::new();
    let mut translation_keys = BTreeSet::new();
    for (monitor_id, finding_id, group_ordinal) in finding_keys {
        let page = store.finding(monitor_id, finding_id)?;
        recording_ids.insert(page.recording_id.clone());
        transcript_keys.insert((page.transcript_id.clone(), page.transcript_revision));
        translation_keys.insert((
            page.transcript_id.clone(),
            page.transcript_revision,
            page.translation_revision,
        ));
        let audio_status = match page.original {
            FindingOriginal::Retained if include_audio => "missing",
            FindingOriginal::Retained => "omitted",
            FindingOriginal::Expired => "expired",
            FindingOriginal::Missing => "missing",
        };
        findings.push(BundleFinding {
            monitor_id: page.monitor_id,
            finding_id: page.id,
            group_ordinal: *group_ordinal,
            recording_id: page.recording_id,
            original_state: page.original,
            start_us: page.start_us,
            end_us: page.end_us,
            transcript_id: page.transcript_id,
            transcript_revision: page.transcript_revision,
            translation_revision: page.translation_revision,
            translation_target: page
                .translation_target
                .unwrap_or_else(|| crate::translation::DEFAULT_TARGET.to_owned()),
            cue_ordinal: page.cue_ordinal,
            script: page.original_script,
            translated: page.english,
            untranslated_reason: page.untranslated_reason,
            stale_transcript: page.stale_transcript.unwrap_or(false),
            stale_translation: page.stale_translation.unwrap_or(false),
            audio_status: audio_status.into(),
            audio_path: None,
            audio_sha256: None,
        });
    }
    Ok((findings, recording_ids, transcript_keys, translation_keys))
}

fn plan_bundle_audio(
    findings: &[BundleFinding],
    recording_map: &BTreeMap<String, BundleRecording>,
) -> Vec<(usize, AudioCopyPlan)> {
    let mut audio_plan = Vec::new();
    for (idx, finding) in findings.iter().enumerate() {
        if finding.original_state != FindingOriginal::Retained {
            continue;
        }
        let (Some(start_us), Some(end_us)) = (finding.start_us, finding.end_us) else {
            continue;
        };
        if let Some(rec) = recording_map.get(&finding.recording_id)
            && let Some(interval) = rec.intervals.iter().find(|iv| {
                !iv.released && iv.decoded_start_us <= start_us && iv.decoded_end_us >= end_us
            })
        {
            let bytes = interval.byte_end.saturating_sub(interval.byte_start);
            audio_plan.push((
                idx,
                AudioCopyPlan {
                    object_key: interval.object_key.clone(),
                    expected_bytes: bytes,
                    expected_sha256: interval.sha256.clone(),
                },
            ));
        }
    }
    audio_plan
}

/// Verify a self-contained report bundle without opening any catalog or contacting any network.
/// # Errors
/// Refuses symlinks, path escapes, unknown fields, extra/missing files, hash mismatches, or
/// broken internal citation/audio provenance links.
pub fn verify(bundle_dir: &Path) -> Result<VerifiedReportBundle> {
    crate::library::reject_symlink(bundle_dir)?;
    if !fs::symlink_metadata(bundle_dir)
        .map_err(|_| Error::InvalidInput("report bundle directory missing"))?
        .is_dir()
    {
        return Err(Error::InvalidInput("report bundle path is not a directory"));
    }
    let manifest_path = bundle_dir.join(MANIFEST_FILE);
    crate::library::reject_link(&manifest_path)?;
    let manifest_bytes = read_capped(&manifest_path, MAX_MANIFEST_BYTES)
        .map_err(|_| Error::InvalidInput("report bundle manifest missing or unreadable"))?;
    let manifest: ReportBundleManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|_| Error::InvalidInput("report bundle manifest is malformed"))?;
    if manifest.format != REPORT_BUNDLE_FORMAT || manifest.catalog || !manifest.redacted {
        return Err(Error::InvalidInput("unsupported report bundle manifest"));
    }
    if manifest.files.is_empty() || manifest.files.len() > MAX_BUNDLE_FILES {
        return Err(Error::InvalidInput("invalid report bundle file table"));
    }

    let actual_files = inventory_bundle_files(bundle_dir)?;
    let mut expected_map = BTreeMap::new();
    for entry in &manifest.files {
        validate_bundle_relpath(&entry.path)?;
        if expected_map.insert(entry.path.clone(), entry).is_some() {
            return Err(Error::InvalidInput(
                "duplicate file in report bundle manifest",
            ));
        }
    }
    let expected_set: BTreeSet<String> = expected_map.keys().cloned().collect();
    if actual_files != expected_set {
        return Err(Error::InvalidInput(
            "report bundle files do not match manifest inventory",
        ));
    }
    if !expected_map.contains_key(PROVENANCE_FILE) {
        return Err(Error::InvalidInput("report bundle missing provenance.json"));
    }

    let mut verified_audio_files = 0_usize;
    let mut verified_media_bytes = 0_u64;
    let mut file_hashes = BTreeMap::new();
    for entry in &manifest.files {
        let path = bundle_dir.join(&entry.path);
        let cap = if entry.path == PROVENANCE_FILE {
            MAX_PROVENANCE_BYTES
        } else {
            MAX_BUNDLE_MEDIA_BYTES
        };
        let (bytes, sha) = hash_file(&path, cap)?;
        if bytes != entry.bytes || sha != entry.sha256 {
            return Err(Error::InvalidInput("report bundle file hash mismatch"));
        }
        if entry.path.starts_with("media/") {
            verified_audio_files = verified_audio_files.saturating_add(1);
            verified_media_bytes = verified_media_bytes
                .checked_add(bytes)
                .ok_or(Error::InvalidInput("bundle media byte overflow"))?;
            if verified_media_bytes > MAX_BUNDLE_MEDIA_BYTES {
                return Err(Error::InvalidInput("bundle media limit exceeded"));
            }
        }
        file_hashes.insert(entry.path.clone(), sha);
    }

    let prov_bytes = read_capped(&bundle_dir.join(PROVENANCE_FILE), MAX_PROVENANCE_BYTES)?;
    let provenance: ReportProvenance = serde_json::from_slice(&prov_bytes)
        .map_err(|_| Error::InvalidInput("report bundle provenance is malformed"))?;
    verify_internal_provenance(&manifest, &provenance, &file_hashes)?;

    Ok(VerifiedReportBundle {
        verified_files: manifest.files.len(),
        verified_findings: provenance.findings.len(),
        verified_audio_files,
        verified_media_bytes,
        manifest,
    })
}

fn verify_internal_provenance(
    manifest: &ReportBundleManifest,
    provenance: &ReportProvenance,
    file_hashes: &BTreeMap<String, String>,
) -> Result<()> {
    if provenance.format != manifest.format
        || provenance.schema_version != manifest.schema_version
        || !provenance.redacted
    {
        return Err(Error::InvalidInput("provenance header mismatch"));
    }
    let recordings: BTreeMap<&str, &BundleRecording> = provenance
        .recordings
        .iter()
        .map(|rec| (rec.id.as_str(), rec))
        .collect();
    let transcripts: BTreeSet<(&str, i64)> = provenance
        .transcripts
        .iter()
        .map(|tr| (tr.id.as_str(), tr.revision))
        .collect();
    let translations: BTreeSet<(&str, i64, i64, &str)> = provenance
        .translations
        .iter()
        .map(|tr| {
            (
                tr.transcript_id.as_str(),
                tr.transcript_revision,
                tr.revision,
                tr.target.as_str(),
            )
        })
        .collect();
    for finding in &provenance.findings {
        let rec = recordings
            .get(finding.recording_id.as_str())
            .ok_or(Error::InvalidInput("finding recording missing from bundle"))?;
        if !transcripts.contains(&(finding.transcript_id.as_str(), finding.transcript_revision)) {
            return Err(Error::InvalidInput(
                "finding transcript missing from bundle",
            ));
        }
        if !translations.contains(&(
            finding.transcript_id.as_str(),
            finding.transcript_revision,
            finding.translation_revision,
            finding.translation_target.as_str(),
        )) {
            return Err(Error::InvalidInput(
                "finding translation missing from bundle",
            ));
        }
        match finding.audio_status.as_str() {
            "included" => {
                if finding.original_state != FindingOriginal::Retained {
                    return Err(Error::InvalidInput(
                        "non-retained finding cannot include audio",
                    ));
                }
                let path = finding
                    .audio_path
                    .as_deref()
                    .ok_or(Error::InvalidInput("included finding missing audio path"))?;
                let sha = finding
                    .audio_sha256
                    .as_deref()
                    .ok_or(Error::InvalidInput("included finding missing audio hash"))?;
                if file_hashes.get(path).map(String::as_str) != Some(sha) {
                    return Err(Error::InvalidInput("finding audio hash mismatch"));
                }
                let interval_ok = rec
                    .intervals
                    .iter()
                    .any(|iv| !iv.released && iv.sha256 == sha);
                if !interval_ok {
                    return Err(Error::InvalidInput(
                        "included audio hash does not match any cited recording interval",
                    ));
                }
            }
            "omitted" | "expired" | "missing" => {
                if finding.audio_path.is_some() || finding.audio_sha256.is_some() {
                    return Err(Error::InvalidInput(
                        "non-included finding must not carry audio path or hash",
                    ));
                }
            }
            _ => return Err(Error::InvalidInput("unknown finding audio status")),
        }
    }
    Ok(())
}

fn validate_bundle_relpath(path: &str) -> Result<()> {
    if path == PROVENANCE_FILE {
        return Ok(());
    }
    if let Some(rest) = path.strip_prefix("media/")
        && let Some(key) = rest.strip_suffix(".media")
    {
        validate_object_key(key)?;
        return Ok(());
    }
    Err(Error::InvalidInput(
        "unexpected path in report bundle manifest",
    ))
}

fn inventory_bundle_files(root: &Path) -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        crate::library::reject_symlink(&path)?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| Error::InvalidInput("non-UTF-8 file in report bundle"))?;
        if name == MANIFEST_FILE {
            continue;
        }
        let meta = fs::symlink_metadata(&path)?;
        if name == "media" && meta.is_dir() {
            for media in fs::read_dir(&path)? {
                let media = media?;
                let mpath = media.path();
                crate::library::reject_link(&mpath)?;
                if !fs::symlink_metadata(&mpath)?.is_file() {
                    return Err(Error::InvalidInput("unexpected entry in bundle media dir"));
                }
                let mname = media
                    .file_name()
                    .into_string()
                    .map_err(|_| Error::InvalidInput("non-UTF-8 media file in bundle"))?;
                found.insert(format!("media/{mname}"));
            }
        } else if meta.is_file() {
            found.insert(name);
        } else {
            return Err(Error::InvalidInput("unexpected directory in report bundle"));
        }
    }
    Ok(found)
}

fn fresh_dir(path: &Path) -> Result<()> {
    if path.try_exists()? || fs::symlink_metadata(path).is_ok() {
        return Err(Error::InvalidInput(
            "bundle destination already exists; choose a new directory",
        ));
    }
    Ok(())
}

fn create_private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(u64, String)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    let len = u64::try_from(bytes.len()).map_err(|_| Error::InvalidInput("file length"))?;
    Ok((len, hex(&Sha256::digest(bytes))))
}

fn copy_verified(
    source: &Path,
    destination: &Path,
    expected_bytes: u64,
    expected_sha256: &str,
) -> Result<(u64, String)> {
    crate::library::reject_link(source)?;
    let mut input = File::open(source)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options.open(destination)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let read = input.read(&mut buf)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .ok_or(Error::InvalidInput("file size overflow"))?;
        if total > expected_bytes || total > MAX_BUNDLE_MEDIA_BYTES {
            return Err(Error::Analysis("bundle-media-mismatch"));
        }
        hasher.update(&buf[..read]);
        output.write_all(&buf[..read])?;
    }
    output.sync_all()?;
    let sha = hex(&hasher.finalize());
    if total != expected_bytes || sha != expected_sha256 {
        return Err(Error::Analysis("bundle-media-mismatch"));
    }
    Ok((total, sha))
}

fn read_capped(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    crate::library::reject_link(path)?;
    let mut bytes = Vec::new();
    File::open(path)?
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(Error::InvalidInput("bundle file exceeds size ceiling"));
    }
    Ok(bytes)
}

fn hash_file(path: &Path, max_bytes: u64) -> Result<(u64, String)> {
    crate::library::reject_link(path)?;
    let mut input = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let read = input.read(&mut buf)?;
        if read == 0 {
            break;
        }
        total = total
            .checked_add(read as u64)
            .ok_or(Error::InvalidInput("file size overflow"))?;
        if total > max_bytes {
            return Err(Error::InvalidInput("bundle file exceeds size ceiling"));
        }
        hasher.update(&buf[..read]);
    }
    Ok((total, hex(&hasher.finalize())))
}

#[cfg(unix)]
fn sync_dir(path: &Path) -> Result<()> {
    let dir = File::open(path)?;
    dir.sync_all()?;
    Ok(())
}
