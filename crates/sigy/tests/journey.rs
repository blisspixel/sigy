//! Offline, zero-cost README journey acceptance fixture covering discovery,
//! resolved place lookup, retained evidence, original/English/fr-CA target-aware
//! translations, manual claims (quotation, negation, correction, carriers,
//! stale-basis review), revision compare/dependencies, provenance report bundle
//! and offline `sigy report verify`, private local diagnostics status/support export,
//! service restart, and byte-verified v59 backup/restore into a second library.

use std::{
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::Value;
use sha2::{Digest, Sha256};

mod common;
#[path = "mcp_output_schemas/fixture.rs"]
mod fixture;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MEDIA_OBJECT_KEY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MEDIA_BYTES: &[u8; 100] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()_+-=[]{}|;:,.<>?/~`012345678";

fn invoke(library: &Path, json: bool, args: &[&str]) -> std::io::Result<std::process::Output> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sigy"));
    command.arg("--data-dir").arg(library);
    if json {
        command.arg("--json");
    }
    common::output(command.args(args))
}

fn invoke_no_library(json: bool, args: &[&str]) -> std::io::Result<std::process::Output> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sigy"));
    if json {
        command.arg("--json");
    }
    common::output(command.args(args))
}

fn json_ok(library: &Path, args: &[&str]) -> Result<Value, Box<dyn std::error::Error>> {
    let output = invoke(library, true, args)?;
    assert!(
        output.status.success(),
        "{args:?}: {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn json_no_library_ok(args: &[&str]) -> Result<Value, Box<dyn std::error::Error>> {
    let output = invoke_no_library(true, args)?;
    assert!(
        output.status.success(),
        "{args:?}: {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn human_ok(library: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = invoke(library, false, args)?;
    assert!(
        output.status.success(),
        "{args:?}: {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

struct RunningService(Child);

impl RunningService {
    fn start(library: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(library)
            .args(["service", "run"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                return Err(format!("service exited early: {status}").into());
            }
            if invoke(library, true, &["service", "status"])?
                .status
                .success()
            {
                return Ok(Self(child));
            }
            thread::sleep(Duration::from_millis(25));
        }
        let _ = child.kill();
        let _ = child.wait();
        Err("service did not become ready".into())
    }

    fn stop(mut self, library: &Path) -> TestResult {
        json_ok(library, &["service", "stop"])?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Some(status) = self.0.try_wait()? {
                assert!(status.success(), "service stop exit: {status}");
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
        }
        Err("service did not exit after stop".into())
    }
}

impl Drop for RunningService {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn hex_sha256(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn write_retained_media_fixture(library: &Path) -> TestResult {
    let media_dir = library.join("media");
    std::fs::create_dir_all(&media_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&media_dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let media_file = sigy_service::recordings::media_path(library, MEDIA_OBJECT_KEY)?;
    std::fs::write(&media_file, MEDIA_BYTES)?;
    let digest = hex_sha256(MEDIA_BYTES);
    let catalog = library.join("catalog.sqlite3");
    let mut connection = rusqlite::Connection::open(&catalog)?;
    let triggers = connection
        .prepare("SELECT name, sql FROM sqlite_schema WHERE type = 'trigger'")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let tx = connection.transaction()?;
    for (name, _) in &triggers {
        tx.execute_batch(&format!("DROP TRIGGER \"{}\"", name.replace('"', "\"\"")))?;
    }
    tx.execute(
        "UPDATE recordings SET sha256 = ?1 WHERE id = 'one'",
        [&digest],
    )?;
    tx.execute(
        "UPDATE recording_intervals SET sha256 = ?1 WHERE recording_id = 'one' AND ordinal = 0",
        [&digest],
    )?;
    tx.execute(
        "UPDATE analysis_inputs SET timeline_json = replace(timeline_json, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', ?1), media_sha256 = ?1 WHERE id = 'pin'",
        [&digest],
    )?;
    tx.execute(
        "UPDATE transcripts SET media_sha256 = ?1 WHERE id = 'pin'",
        [&digest],
    )?;
    tx.execute(
        "UPDATE transcript_coverage SET source_sha256 = ?1 WHERE transcript_id = 'pin'",
        [&digest],
    )?;
    for (_, sql) in triggers {
        tx.execute_batch(&sql)?;
    }
    tx.commit()?;
    drop(connection);
    // Reopen through production Store::open to run all integrity audits.
    drop(sigy_service::storage::Store::open(&catalog)?);
    Ok(())
}

/// Seed Wave 7 target-aware fr-CA translation and Wave 9 monitor finding on the
/// disposable journey library, then reopen through production `Store::open` to run
/// every catalog and translation invariant audit.
fn seed_wave7_to_9_extensions(library: &Path) -> TestResult {
    use rusqlite::{Connection, params};
    use sigy_service::{
        storage::Store,
        translation::{
            HY_MT2_DIRECTED, LLAMA_CPP_COMPLETION, TranslationProfile, canonical_targets,
        },
    };
    let catalog = library.join("catalog.sqlite3");
    let mut directed = TranslationProfile {
        id: "mt-frca".into(),
        engine: LLAMA_CPP_COMPLETION.into(),
        template: HY_MT2_DIRECTED.into(),
        runtime_dir: library.join("unused-runtime").display().to_string(),
        executable: "llama-completion".into(),
        runtime_sha256: "4".repeat(64),
        runtime_files: 3,
        runtime_bytes: 300,
        model_path: library.join("unused-model.gguf").display().to_string(),
        model_sha256: "5".repeat(64),
        model_bytes: 1000,
        languages: "es,fr".into(),
        targets: canonical_targets("fr-CA")?,
        threads: 2,
        memory_bytes: 1 << 30,
        cue_deadline_ms: 60_000,
        profile_sha256: String::new(),
    };
    directed.profile_sha256 = directed.identity()?;
    directed.validate()?;

    let mut connection = Connection::open(&catalog)?;
    let triggers = connection
        .prepare("SELECT name, sql FROM sqlite_schema WHERE type = 'trigger'")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let tx = connection.transaction()?;
    for (name, _) in &triggers {
        tx.execute_batch(&format!("DROP TRIGGER \"{}\"", name.replace('"', "\"\"")))?;
    }
    tx.execute(
        "INSERT INTO translation_profiles(id,engine,template,runtime_dir,executable,runtime_sha256,runtime_files,runtime_bytes,model_path,model_sha256,model_bytes,languages,targets,threads,memory_bytes,cue_deadline_ms,profile_sha256,created_ms) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,35)",
        params![
            directed.id,
            directed.engine,
            directed.template,
            directed.runtime_dir,
            directed.executable,
            directed.runtime_sha256,
            directed.runtime_files,
            i64::try_from(directed.runtime_bytes)?,
            directed.model_path,
            directed.model_sha256,
            i64::try_from(directed.model_bytes)?,
            directed.languages,
            directed.targets,
            directed.threads,
            i64::try_from(directed.memory_bytes)?,
            i64::try_from(directed.cue_deadline_ms)?,
            directed.profile_sha256
        ],
    )?;
    tx.execute(
        "INSERT INTO translation_jobs(id,generation,transcript_id,transcript_revision,profile,profile_sha256,target,state,created_ms,finished_ms,lineage) VALUES ('mt-frca-job',1,'pin',1,'mt-frca',?1,'fr-CA','succeeded',36,37,'pin')",
        [&directed.profile_sha256],
    )?;
    tx.execute(
        "INSERT INTO translations VALUES ('pin',1,2,'mt-frca-job',1,'mt-frca',?1,'fr-CA',2,1,0,37)",
        [&directed.profile_sha256],
    )?;
    tx.execute_batch(
        "INSERT INTO translation_cues VALUES
            ('pin',1,2,0,'translated','Une foire internationale',NULL),
            ('pin',1,2,1,'untranslated',NULL,'unsupported-language');
         INSERT INTO job_interests VALUES ('translation','mt-frca-job','direct','','admitted',36);",
    )?;
    for (_, sql) in triggers {
        tx.execute_batch(&sql)?;
    }
    // Insert the finding with all production citation triggers active.
    tx.execute(
        "INSERT INTO monitor_findings(monitor_id,id,transcript_id,transcript_revision,translation_revision,cue_ordinal,recording_id,original_state,start_us,end_us,created_ms) VALUES ('fair','f-journey','pin',1,1,0,'one','retained',0,500000,40)",
        [],
    )?;
    tx.commit()?;
    drop(connection);
    drop(Store::open(&catalog)?);
    Ok(())
}

fn assert_zero_spend(status: &Value) {
    assert_eq!(status["provider_dispatch_available"], false);
    let global = status["budgets"]
        .as_array()
        .and_then(|budgets| budgets.iter().find(|entry| entry["scope"] == "global"));
    assert!(global.is_some(), "global budget missing: {status}");
    if let Some(global) = global {
        assert_eq!(global["limit_usd"], "0.000000");
        assert_eq!(global["settled_usd"], "0.000000");
        assert_eq!(global["reserved_usd"], "0.000000");
    }
}

fn verify_offline_place_lookup() -> TestResult {
    let montreal = json_no_library_ok(&[
        "radio",
        "places",
        "Montreal",
        "--country",
        "CA",
        "--locale",
        "fr",
    ])?;
    assert_eq!(montreal["entries"][0]["id"], "geonames:6077243");
    let coverage = json_no_library_ok(&["radio", "places", "--coverage"])?;
    assert_eq!(coverage["cldr_territory_count"], 257);
    assert_eq!(coverage["covered_territories"], 244);
    Ok(())
}

fn create_claim_with_relations(library: &Path) -> TestResult {
    json_ok(
        library,
        &[
            "claim",
            "create",
            "fair-claim",
            "--text",
            "Radio reported an international fair.",
        ],
    )?;
    for (sighting, cue) in [("s1", "0"), ("s2", "1")] {
        json_ok(
            library,
            &[
                "claim",
                "sighting",
                "fair-claim",
                sighting,
                "--transcript",
                "pin",
                "--revision",
                "1",
                "--translation",
                "1",
                "--cue",
                cue,
            ],
        )?;
    }
    json_ok(
        library,
        &[
            "claim",
            "evidence",
            "fair-claim",
            "ev-quote",
            "--sighting",
            "s1",
            "--type",
            "supports",
            "--relation",
            "quotation",
            "--note",
            "Direct broadcast phrase.",
        ],
    )?;
    json_ok(
        library,
        &[
            "claim",
            "evidence",
            "fair-claim",
            "ev-neg",
            "--sighting",
            "s2",
            "--type",
            "disputes",
            "--relation",
            "negation",
            "--note",
            "Second cue narrows scope to regional fair.",
        ],
    )?;
    json_ok(
        library,
        &[
            "claim",
            "status",
            "fair-claim",
            "--expected-revision",
            "0",
            "--status",
            "corroborated",
            "--evidence",
            "ev-quote",
        ],
    )?;
    Ok(())
}

fn build_and_correct_claim(library: &Path) -> Result<Value, Box<dyn std::error::Error>> {
    create_claim_with_relations(library)?;
    let before_human = human_ok(library, &["claim", "show", "fair-claim"])?;
    let timeline_pos = before_human
        .find("Timeline")
        .ok_or("missing Timeline section")?;
    let sightings_pos = before_human
        .find("Sightings")
        .ok_or("missing Sightings section")?;
    assert!(timeline_pos < sightings_pos, "{before_human}");
    assert!(
        before_human.contains("independence unknown"),
        "{before_human}"
    );
    assert!(before_human.contains("Basis: current"), "{before_human}");

    json_ok(
        library,
        &[
            "analysis",
            "correct",
            "pin",
            "--expect",
            "1",
            "--ordinal",
            "0",
            "--text",
            "Una feria mundial confirmada",
        ],
    )?;
    let claim_after = json_ok(library, &["claim", "show", "fair-claim"])?;
    assert_eq!(claim_after["claim"]["claim"]["status"], "corroborated");
    assert_eq!(claim_after["claim"]["claim"]["basis"]["state"], "review");
    assert_eq!(
        claim_after["claim"]["claim"]["basis"]["reasons"],
        serde_json::json!(["correction"])
    );
    assert_eq!(
        claim_after["claim"]["claim"]["carriers"][0]["source_revision"],
        "radio:v1"
    );
    assert_eq!(
        claim_after["claim"]["claim"]["carriers"][0]["independence"],
        "unknown"
    );
    Ok(claim_after)
}

fn verify_wave7_to_9_live_views(library: &Path) -> TestResult {
    // Target-aware en + fr-CA translation inspection and target-scoped archive search.
    let en = json_ok(
        library,
        &[
            "analysis",
            "translation",
            "pin",
            "--transcript-revision",
            "1",
            "--target",
            "en",
        ],
    )?;
    assert_eq!(en["recognition"]["page"]["target"], "en");
    assert_eq!(
        en["recognition"]["page"]["pairs"][0]["english"],
        "A world fair"
    );

    let fr_ca = json_ok(
        library,
        &[
            "analysis",
            "translation",
            "pin",
            "--transcript-revision",
            "1",
            "--target",
            "fr-CA",
        ],
    )?;
    assert_eq!(fr_ca["recognition"]["page"]["target"], "fr-CA");
    assert_eq!(
        fr_ca["recognition"]["page"]["pairs"][0]["english"],
        "Une foire internationale"
    );

    let search_fr = json_ok(
        library,
        &[
            "analysis",
            "search",
            "--term",
            "foire",
            "--target",
            "fr-CA",
            "--history",
        ],
    )?;
    assert_eq!(
        search_fr["recognition"]["page"]["hits"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    // Revision compare and dependency/staleness inspection (Wave 9).
    let compared = json_ok(
        library,
        &["analysis", "compare", "pin", "--left", "1", "--right", "2"],
    )?;
    assert_eq!(compared["revision_comparison"]["changed_cues"], 1);
    assert_eq!(
        compared["revision_comparison"]["diffs"][0]["left_text"],
        "Una feria mundial"
    );
    assert_eq!(
        compared["revision_comparison"]["diffs"][0]["right_text"],
        "Una feria mundial confirmada"
    );

    let deps = json_ok(
        library,
        &["analysis", "dependencies", "pin", "--revision", "1"],
    )?;
    assert_eq!(deps["revision_dependencies"]["stale"], true);
    assert_eq!(
        deps["revision_dependencies"]["translations"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(
        deps["revision_dependencies"]["findings"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    // Private local diagnostics status and doctor check (Wave 9).
    verify_diagnostics_and_doctor(library)
}

fn verify_diagnostics_and_doctor(library: &Path) -> TestResult {
    let diag = json_ok(library, &["diagnostics", "status"])?;
    assert_eq!(diag["diagnostics"]["status"]["max_bytes"], 1_048_576);
    assert!(diag["diagnostics"]["status"]["fault"].is_null());

    // On non-delegated Linux, `decoder_containment` is honestly `blocked`,
    // which causes `sigy doctor` to exit 1 after emitting the complete JSON report.
    let doctor_out = invoke(library, true, &["doctor"])?;
    assert!(
        !doctor_out.stdout.is_empty(),
        "doctor emitted no stdout: {}",
        String::from_utf8_lossy(&doctor_out.stderr)
    );
    let doctor: Value = serde_json::from_slice(&doctor_out.stdout)?;
    let checks = doctor["doctor"]["checks"]
        .as_array()
        .ok_or("missing checks array in doctor")?;
    if !doctor_out.status.success() {
        let blocked: Vec<&str> = checks
            .iter()
            .filter(|check| check["state"] == "blocked")
            .filter_map(|check| check["name"].as_str())
            .collect();
        assert_eq!(
            blocked,
            vec!["decoder_containment"],
            "unexpected blocked doctor check(s): {doctor}"
        );
    }
    let diag_check = checks
        .iter()
        .find(|check| check["name"] == "diagnostics")
        .ok_or("missing diagnostics check in doctor")?;
    assert_eq!(diag_check["state"], "ok");
    Ok(())
}

fn verify_report_bundle_and_support_export(
    primary: &Path,
    bundle_dir: &Path,
    support_dir: &Path,
) -> TestResult {
    let bundle_arg = bundle_dir.to_str().ok_or("utf-8 bundle path")?;
    let support_arg = support_dir.to_str().ok_or("utf-8 support path")?;
    let exported = json_ok(
        primary,
        &[
            "report",
            "bundle-finding",
            "fair",
            "f-journey",
            "--out",
            bundle_arg,
            "--include-audio",
        ],
    )?;
    assert_eq!(exported["format"], "sigy-report-bundle-v1");
    assert_eq!(exported["redacted"], true);
    assert_eq!(exported["catalog"], false);
    assert_eq!(exported["include_audio"], true);

    // Offline verification requires NO --data-dir and opens NO catalog.
    let verified = json_no_library_ok(&["report", "verify", bundle_arg])?;
    assert_eq!(verified["verified_findings"], 1);
    assert_eq!(verified["verified_audio_files"], 1);
    assert_eq!(verified["manifest"]["redacted"], true);

    // Redacted local support bundle export (zero network egress).
    let support = json_ok(primary, &["doctor", "--export-support", support_arg])?;
    assert_eq!(support["format"], "sigy-support-bundle-v1");
    assert_eq!(support["redacted"], true);
    assert_eq!(support["network_egress"], false);
    Ok(())
}

fn verify_backup_and_restore(
    primary: &Path,
    backup: &Path,
    restored: &Path,
    expected_claim: &Value,
    expected_digest: &str,
) -> TestResult {
    let backup_arg = backup.to_str().ok_or("utf-8 backup path")?;
    let restored_arg = restored.to_str().ok_or("utf-8 restored path")?;
    let backup_manifest = json_ok(primary, &["library", "backup", backup_arg])?;
    assert_eq!(
        backup_manifest["schema_version"],
        sigy_service::storage::SCHEMA_VERSION
    );
    let verified_manifest = json_ok(primary, &["library", "verify-backup", backup_arg])?;
    assert_eq!(verified_manifest, backup_manifest);
    let restored_manifest = json_ok(
        primary,
        &["library", "restore", backup_arg, "--into", restored_arg],
    )?;
    assert_eq!(restored_manifest, backup_manifest);
    assert!(!backup.join("diagnostics").exists());
    assert!(!restored.join("diagnostics").exists());

    let restored_claim = json_ok(restored, &["claim", "show", "fair-claim"])?;
    assert_eq!(restored_claim["claim"], expected_claim["claim"]);
    let restored_recording = json_ok(restored, &["record", "show", "one"])?;
    assert_eq!(
        restored_recording["recording_page"]["entries"][0]["sha256"],
        expected_digest
    );
    let restored_fr = json_ok(
        restored,
        &[
            "analysis",
            "translation",
            "pin",
            "--transcript-revision",
            "1",
            "--target",
            "fr-CA",
        ],
    )?;
    assert_eq!(
        restored_fr["recognition"]["page"]["pairs"][0]["english"],
        "Une foire internationale"
    );
    let restored_media = std::fs::read(sigy_service::recordings::media_path(
        restored,
        MEDIA_OBJECT_KEY,
    )?)?;
    assert_eq!(restored_media.as_slice(), MEDIA_BYTES);
    assert_zero_spend(&json_ok(restored, &["library", "status"])?);

    // Durable publication_log (#88): primary changes enumerate identity-only events across
    // restarts with zero transcript text, while restored library rotates log_epoch so primary's
    // cursor yields cursor_other_epoch (exit 1, Next: sigy changes --json) unless --allow-truncated.
    let primary_page1 = json_ok(primary, &["changes", "--limit", "2"])?;
    let p1_entries = primary_page1["changes"]["entries"]
        .as_array()
        .ok_or("primary changes page 1")?;
    assert_eq!(p1_entries.len(), 2);
    let p1_cursor = primary_page1["changes"]["next_cursor"]
        .as_str()
        .ok_or("next_cursor")?;
    let primary_page2 = json_ok(primary, &["changes", "--since", p1_cursor, "--limit", "64"])?;
    let p2_entries = primary_page2["changes"]["entries"]
        .as_array()
        .ok_or("primary changes page 2")?;
    assert_ne!(p2_entries, &Vec::<Value>::new());
    let primary_dump = primary_page1.to_string() + &primary_page2.to_string();
    assert!(!primary_dump.contains("Una feria mundial"));
    let primary_latest = primary_page2["changes"]["latest_cursor"]
        .as_str()
        .ok_or("latest_cursor")?;

    let other_epoch = invoke(
        restored,
        true,
        &["changes", "--since", primary_latest, "--limit", "16"],
    )?;
    assert_eq!(other_epoch.status.code(), Some(1));
    let other_err: Value = serde_json::from_slice(&other_epoch.stderr)?;
    assert_eq!(other_err["code"], "cursor_other_epoch");
    assert_eq!(other_err["next"], "sigy changes --json");

    let resynced = json_ok(
        restored,
        &[
            "changes",
            "--since",
            primary_latest,
            "--limit",
            "64",
            "--allow-truncated",
        ],
    )?;
    assert_eq!(resynced["changes"]["truncated"], true);
    assert_ne!(
        resynced["changes"]["log_epoch"],
        primary_page1["changes"]["log_epoch"]
    );
    Ok(())
}

#[test]
fn readme_journey_discovery_to_evidence_survives_restart_and_backup_restore() -> TestResult {
    let root = tempfile::tempdir()?;
    let primary = root.path().join("primary");
    let backup = root.path().join("backup");
    let restored = root.path().join("restored");
    let bundle = root.path().join("report-bundle");
    let support = root.path().join("support-bundle");

    verify_offline_place_lookup()?;

    json_ok(&primary, &["library", "init"])?;
    let empty_search = json_ok(&primary, &["radio", "search", "--country", "CA"])?;
    assert_eq!(
        empty_search["station_page"]["entries"]
            .as_array()
            .map(Vec::len),
        Some(0)
    );
    assert_zero_spend(&json_ok(&primary, &["library", "status"])?);

    fixture::populate(&primary)?;
    write_retained_media_fixture(&primary)?;
    seed_wave7_to_9_extensions(&primary)?;
    let expected_digest = hex_sha256(MEDIA_BYTES);

    let service = RunningService::start(&primary)?;
    let recording = json_ok(&primary, &["record", "show", "one"])?;
    assert_eq!(recording["recording_page"]["entries"][0]["id"], "one");
    assert_eq!(
        recording["recording_page"]["entries"][0]["sha256"],
        expected_digest
    );
    let transcript = json_ok(&primary, &["analysis", "transcript", "pin"])?;
    assert_eq!(
        transcript["recognition"]["page"]["cues"][0]["script"],
        "Una feria mundial"
    );
    let translation = json_ok(&primary, &["analysis", "translation", "pin"])?;
    assert_eq!(
        translation["recognition"]["page"]["pairs"][0]["english"],
        "A world fair"
    );
    assert_eq!(
        translation["recognition"]["page"]["pairs"][1]["state"],
        "untranslated"
    );
    let claim_after = build_and_correct_claim(&primary)?;
    verify_wave7_to_9_live_views(&primary)?;
    service.stop(&primary)?;

    let restarted = RunningService::start(&primary)?;
    let claim_restarted = json_ok(&primary, &["claim", "show", "fair-claim"])?;
    assert_eq!(claim_restarted["claim"], claim_after["claim"]);
    let transcript_restarted = json_ok(&primary, &["analysis", "transcript", "pin"])?;
    assert_eq!(
        transcript_restarted["recognition"]["page"]["transcript"]["revision"],
        2
    );
    assert_eq!(
        transcript_restarted["recognition"]["page"]["cues"][0]["script"],
        "Una feria mundial confirmada"
    );
    restarted.stop(&primary)?;

    verify_report_bundle_and_support_export(&primary, &bundle, &support)?;
    verify_backup_and_restore(&primary, &backup, &restored, &claim_after, &expected_digest)
}
