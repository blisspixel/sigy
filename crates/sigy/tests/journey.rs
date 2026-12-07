//! Offline, zero-cost README journey acceptance fixture covering discovery,
//! retained evidence, original/English views, manual claims (quotation, negation,
//! correction, carriers, stale-basis review), service restart, and byte-verified
//! backup/restore into a second library.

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
    let verified_manifest = json_ok(primary, &["library", "verify-backup", backup_arg])?;
    assert_eq!(verified_manifest, backup_manifest);
    let restored_manifest = json_ok(
        primary,
        &["library", "restore", backup_arg, "--into", restored_arg],
    )?;
    assert_eq!(restored_manifest, backup_manifest);

    let restored_claim = json_ok(restored, &["claim", "show", "fair-claim"])?;
    assert_eq!(restored_claim["claim"], expected_claim["claim"]);
    let restored_recording = json_ok(restored, &["record", "show", "one"])?;
    assert_eq!(
        restored_recording["recording_page"]["entries"][0]["sha256"],
        expected_digest
    );
    let restored_media = std::fs::read(sigy_service::recordings::media_path(
        restored,
        MEDIA_OBJECT_KEY,
    )?)?;
    assert_eq!(restored_media.as_slice(), MEDIA_BYTES);
    assert_zero_spend(&json_ok(restored, &["library", "status"])?);
    Ok(())
}

#[test]
fn readme_journey_discovery_to_evidence_survives_restart_and_backup_restore() -> TestResult {
    let root = tempfile::tempdir()?;
    let primary = root.path().join("primary");
    let backup = root.path().join("backup");
    let restored = root.path().join("restored");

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

    verify_backup_and_restore(&primary, &backup, &restored, &claim_after, &expected_digest)
}
