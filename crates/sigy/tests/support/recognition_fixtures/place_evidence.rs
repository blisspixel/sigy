//! Exercise place attribution, retention and cue identity through public CLI calls.
//! The synthetic recognizer supplies the words, not the WAV tone.

use super::{
    Assets, Duration, Instant, Path, Read, RunningChild, TcpListener, TestResult, Write,
    add_profile, add_translator, expect, invoke, record_and_pin, success, thread, translate,
};
use serde_json::Value;

fn serve_feed(listener: &TcpListener) -> std::io::Result<()> {
    let origin = listener.local_addr()?;
    let rss = format!(
        r#"<rss version="2.0"><channel><title>Wire</title>
        <item><guid>dispatch</guid><link>http://{origin}/dispatch</link>
        <title>Bonjour Nairobi</title><description>Opening day of the fair.</description></item>
        </channel></rss>"#
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    for (path, kind, body) in [
        ("/robots.txt", "text/plain", "User-agent: *\nAllow: /\n"),
        ("/rss.xml", "application/rss+xml", rss.as_str()),
    ] {
        let mut socket = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "missing request for {path}");
                    thread::sleep(Duration::from_millis(20));
                }
                Err(err) => return Err(err),
            }
        };
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut request = Vec::new();
        while request.len() < 4096 && !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            socket.read_exact(&mut byte)?;
            request.push(byte[0]);
        }
        assert!(request.starts_with(format!("GET {path} ").as_bytes()));
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )?;
    }
    Ok(())
}

fn refresh_wire(dir: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let origin = format!("http://{}", listener.local_addr()?);
    success(
        dir,
        &[
            "news",
            "add",
            "wire",
            "--name",
            "Wire",
            "--origin",
            &origin,
            "--feed-url",
            &format!("{origin}/rss.xml"),
            "--country",
            "FR",
            "--city",
            "Paris",
            "--pin-address",
            "127.0.0.1",
        ],
    )?;
    let items = ["news", "items", "--source", "wire"];
    assert_eq!(
        success(dir, &items)?["news"]["items"],
        serde_json::json!([])
    );
    assert_eq!(
        listener.accept().err().map(|err| err.kind()),
        Some(std::io::ErrorKind::WouldBlock)
    );
    let server = thread::spawn(move || serve_feed(&listener));
    success(dir, &["news", "refresh", "wire"])?;
    server.join().map_err(|_| "wire server panicked")??;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let snapshot = success(dir, &items)?;
        let item = &snapshot["news"]["items"][0];
        if let Some(id) = item["id"].as_str() {
            assert_eq!(item["revision"], 1);
            assert_eq!(item["title"], "Bonjour Nairobi");
            return Ok(id.to_owned());
        }
        assert!(Instant::now() < deadline, "item missing: {snapshot}");
        thread::sleep(Duration::from_millis(100));
    }
}

fn compare(dir: &Path, filters: &[&str]) -> Result<Value, Box<dyn std::error::Error>> {
    let mut args = vec![
        "news",
        "corroborate",
        "--term",
        "bonjour",
        "--window-hours",
        "24",
    ];
    args.extend_from_slice(filters);
    let response = success(dir, &args)?;
    let report = &response["news"]["corroboration"];
    assert_eq!(report["status"], "unresolved");
    assert_eq!(report["independence"], "unknown");
    Ok(report.clone())
}

fn verify_cue(dir: &Path, item: &str) -> TestResult {
    let hits = success(dir, &["analysis", "search", "--term", "bonjour"])?;
    let hit = &hits["recognition"]["page"]["hits"][0];
    assert_eq!(hit["recording_id"], "morning", "{hits}");
    assert_eq!(hit["original"], "bonjour");
    assert_eq!(hit["start_us"], 0);
    assert_eq!(hit["end_us"], 400_000);
    let report = compare(dir, &[])?;
    assert_eq!(report["outlet_count"], 1);
    assert_eq!(report["station_count"], 1, "{report}");
    assert_eq!(report["news_matches"][0]["item_id"], item);
    let audio = &report["audio_matches"][0];
    assert_eq!(audio["source_revision"], "radio:v1");
    assert_eq!(audio["matched_excerpt"], hit["original"]);
    for field in [
        "recording_id",
        "transcript_id",
        "transcript_revision",
        "cue_ordinal",
        "start_us",
        "end_us",
    ] {
        assert_eq!(audio[field], hit[field], "{field}");
    }
    Ok(())
}

fn cite_pair(dir: &Path, files: &Path, item: &str) -> TestResult {
    let model = files.join("mt.gguf");
    std::fs::write(&model, b"fixture translation model")?;
    add_translator(dir, files, &model, ("mt-echo", "echo", "fr"), "30")?;
    let job = translate(dir, "mt-1", "mt-echo")?;
    assert_eq!(job["state"], "succeeded", "{job}");
    success(
        dir,
        &[
            "monitor",
            "create",
            "fair",
            "--name",
            "Fair",
            "--goal",
            "Review reports",
            "--term",
            "fr:bonjour",
            "--term",
            "fr:Nairobi",
            "--source",
            "radio:v1",
            "--daily-minutes",
            "60",
            "--total-hours",
            "2",
            "--translation-profile",
            "mt-echo",
        ],
    )?;
    success(
        dir,
        &[
            "monitor",
            "finding",
            "fair",
            "speech",
            "add",
            "--transcript",
            "pin",
            "--transcript-revision",
            "1",
            "--translation-revision",
            "1",
            "--ordinal",
            "0",
        ],
    )?;
    let mut link = [
        "news",
        "find",
        "fair",
        "pair",
        "wire",
        item,
        "--revision",
        "1",
        "--audio-finding",
        "speech",
        "--term",
        "Nairobi",
    ];
    // Only the headline contains Nairobi. The rejected attempt must leave the ID free.
    assert!(!invoke(dir, &link)?.status.success());
    link[11] = "bonjour";
    let pair = success(dir, &link)?;
    let finding = &pair["news"]["finding"];
    assert_eq!(finding["item_id"], item, "{pair}");
    assert_eq!(finding["audio_monitor_version"], 1);
    assert_eq!(finding["audio_finding_id"], "speech");
    assert_eq!(finding["audio"]["original_script"], "bonjour");
    assert_eq!(finding["audio"]["english"], "EN bonjour");
    assert_eq!(finding["audio"]["start_us"], 0);
    assert_eq!(finding["audio"]["end_us"], 400_000);
    Ok(())
}

fn replay(dir: &Path, request: &str) -> TestResult {
    let args = [
        "listen",
        "finding",
        "fair",
        "speech",
        "--request",
        request,
        "--destination",
        "null",
    ];
    let played = success(dir, &args)?;
    assert_eq!(played["recording_id"], "morning", "{played}");
    assert_eq!(played["seek_us"], 0);
    assert_eq!(played["requested_end_us"], 400_000);
    assert_eq!(played["decoder_completed"], true, "{played}");
    assert_eq!(played["replayed"], false);
    let receipt = success(dir, &args)?;
    assert_eq!(receipt["replayed"], true, "{receipt}");
    assert_eq!(receipt["decoder_completed"], false);
    Ok(())
}

fn restore_pair(dir: &Path, root: &Path, expected: &Value) -> TestResult {
    let backup = root.join("backup");
    let backup = backup.to_str().ok_or("backup path")?;
    let restored = root.join("restored");
    let into = restored.to_str().ok_or("restore path")?;
    let manifest = success(dir, &["library", "backup", backup])?;
    assert_eq!(
        success(dir, &["library", "verify-backup", backup])?,
        manifest
    );
    assert_eq!(
        success(dir, &["library", "restore", backup, "--into", into])?,
        manifest
    );
    let mut service = RunningChild::start(&restored)?;
    let found = success(&restored, &["news", "finding", "fair", "pair"])?;
    assert_eq!(&found["news"]["finding"], expected);
    let blocked = invoke(
        &restored,
        &[
            "listen",
            "finding",
            "fair",
            "speech",
            "--request",
            "no-decoder",
            "--destination",
            "null",
        ],
    )?;
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("dvr set-decoder"));
    let mut expected_policy = success(&restored, &["dvr", "status"])?["dvr"].clone();
    assert!(expected_policy["decoder"].is_null());
    assert_eq!(expected_policy["quota_bytes"], 1_000_000_000);
    let decoder = std::env::var("SIGY_TEST_FFMPEG")?;
    let configured = success(&restored, &["dvr", "set-decoder", &decoder])?;
    expected_policy["decoder"] = serde_json::to_value(Path::new(&decoder).canonicalize()?)?;
    assert_eq!(configured["dvr"], expected_policy);
    replay(&restored, "restored-pair")?;
    let status = success(&restored, &["service", "status"])?;
    assert_eq!(status["budgets"][0]["limit_usd"], "0.000000");
    success(&restored, &["service", "stop"])?;
    service.wait()
}

#[test]
#[ignore = "requires SIGY_TEST_FFMPEG and sigy-test-recognizer; run cargo verify-media"]
fn nairobi_dispatch_and_recorded_cue_keep_separate_provenance_after_restart() -> TestResult {
    let library = tempfile::tempdir()?;
    let dir = library.path();
    let places = success(dir, &["radio", "places", "Nairobi", "--country", "KE"])?;
    let place = places["entries"][0]["id"].as_str().ok_or("missing city")?;
    assert_eq!(place, "geonames:184745");
    let mut service = record_and_pin(dir)?;
    let files = tempfile::tempdir()?;
    let assets = Assets {
        model: files.path().join("model.bin"),
        vad: files.path().join("vad.bin"),
    };
    std::fs::write(&assets.model, b"fixture model")?;
    std::fs::write(&assets.vad, b"fixture speech gate")?;
    add_profile(
        dir,
        files.path(),
        &assets,
        ("speech", "speech"),
        "256",
        "30",
    )?;
    expect(dir, "asr-speech", "speech", "succeeded", None)?;
    let item = refresh_wire(dir)?;
    let city = ["--country", "KE", "--place", place];
    assert_eq!(compare(dir, &city)?["outlet_count"], 0);
    success(dir, &["news", "geotag", "wire", &item, "--revision", "1"])?;
    cite_pair(dir, files.path(), &item)?;
    success(dir, &["service", "stop"])?;
    service.wait()?;

    // The feed and audio origins are gone. Only retained evidence can answer.
    let mut restarted = RunningChild::start(dir)?;
    let local = compare(dir, &city)?;
    let story = &local["news_matches"][0];
    assert_eq!(story["item_id"], item, "{local}");
    assert_eq!(story["revision"], 1);
    assert_eq!(story["geo_origin"], "text_inferred");
    assert_eq!(story["place_id"], place);
    assert_eq!(story["country_code"], "KE");
    assert_eq!(local["station_count"], 0);
    let publisher = compare(dir, &["--country", "FR", "--place", "Paris"])?;
    assert_eq!(publisher["news_matches"][0]["item_id"], item);
    assert_eq!(
        publisher["news_matches"][0]["geo_origin"],
        "source_declared"
    );
    verify_cue(dir, &item)?;
    let get = ["news", "finding", "fair", "pair"];
    let mut original = success(dir, &get)?["news"]["finding"].clone();
    assert!(original["audio"]["stale_transcript"].is_null());
    success(
        dir,
        &[
            "analysis",
            "correct",
            "pin",
            "--expect",
            "1",
            "--ordinal",
            "0",
            "--text",
            "salut",
        ],
    )?;
    original["audio"]["stale_transcript"] = true.into();
    assert_eq!(success(dir, &get)?["news"]["finding"], original);
    replay(dir, "after-correction")?;
    success(dir, &["service", "stop"])?;
    restarted.wait()?;
    restore_pair(dir, files.path(), &original)
}
