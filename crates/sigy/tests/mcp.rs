use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn mcp_stdio_reads_one_library_and_rejects_another_directory() -> TestResult {
    let directory = tempfile::tempdir()?;
    let library = directory.path().join("library");
    let init = Command::new(env!("CARGO_BIN_EXE_sigy"))
        .arg("--data-dir")
        .arg(&library)
        .arg("--json")
        .args(["library", "init"])
        .output()?;
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_sigy"))
        .arg("--data-dir")
        .arg(&library)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let stdout = child.stdout.take().ok_or("stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    for line in [
        r#"{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"library_status","arguments":{"data_dir":"elsewhere"}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"library_status","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"listen_reader_list","arguments":{}}}"#,
    ] {
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
    }
    stdin.flush()?;
    drop(stdin);
    let discover: serde_json::Value = serde_json::from_str(&lines.next().ok_or("discover")??)?;
    let rejected: serde_json::Value = serde_json::from_str(&lines.next().ok_or("rejected")??)?;
    let status: serde_json::Value = serde_json::from_str(&lines.next().ok_or("status")??)?;
    let readers: serde_json::Value = serde_json::from_str(&lines.next().ok_or("readers")??)?;
    let _ = child.wait();
    if discover["result"]["supportedVersions"][0] != "2026-07-28" {
        return Err(discover.to_string().into());
    }
    let rejected_text = rejected["result"]["content"][0]["text"]
        .as_str()
        .ok_or("rejected text")?;
    if rejected["result"]["isError"] != true || !rejected_text.contains("unexpected") {
        return Err(rejected.to_string().into());
    }
    if status["result"]["isError"] != false
        || status["result"]["structuredContent"]["sqlite_version"].is_null()
    {
        return Err(status.to_string().into());
    }
    assert_eq!(readers["result"]["isError"], false, "{readers}");
    assert_eq!(
        readers["result"]["structuredContent"]["entries"],
        serde_json::json!([])
    );
    Ok(())
}

#[test]
fn task_publication_and_cancellation_remain_outside_mcp_authority() -> TestResult {
    let directory = tempfile::tempdir()?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_sigy"))
        .arg("--data-dir")
        .arg(directory.path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let stdout = child.stdout.take().ok_or("stdout")?;
    for (id, name) in [
        (1, "task_execute"),
        (2, "task_cancel"),
        (3, "task_create"),
        (4, "source_validate"),
        (5, "source_repair_propose"),
        (6, "source_repair_accept"),
    ] {
        serde_json::to_writer(
            &mut stdin,
            &serde_json::json!({"jsonrpc":"2.0", "id":id, "method":"tools/call", "params":{"name":name,"arguments":{"id":"private-task-canary", "shell":"arbitrary", "paid_allowance":"20"}}}),
        )?;
        stdin.write_all(b"\n")?;
    }
    stdin.flush()?;
    drop(stdin);
    let replies = BufReader::new(stdout)
        .lines()
        .collect::<Result<Vec<_>, _>>()?;
    let status = child.wait()?;
    assert!(status.success());
    assert_eq!(replies.len(), 6);
    for reply in replies {
        let value: serde_json::Value = serde_json::from_str(&reply)?;
        assert_eq!(value["result"]["isError"], true);
        assert!(
            value["result"]["content"][0]["text"]
                .as_str()
                .ok_or("error text")?
                .contains("unknown tool")
        );
        assert!(!reply.contains("private-task-canary"));
    }
    assert!(!directory.path().join("catalog.sqlite").exists());
    Ok(())
}

#[test]
fn mcp_radio_places_resolves_offline_without_creating_a_catalog() -> TestResult {
    let directory = tempfile::tempdir()?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_sigy"))
        .arg("--data-dir")
        .arg(directory.path())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let stdout = child.stdout.take().ok_or("stdout")?;
    serde_json::to_writer(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "radio_places",
                "arguments": { "query": "東京", "country": "JP", "locale": "zh" }
            }
        }),
    )?;
    stdin.write_all(b"\n")?;
    stdin.flush()?;
    drop(stdin);
    let reply = BufReader::new(stdout)
        .lines()
        .next()
        .ok_or("missing mcp reply")??;
    let status = child.wait()?;
    assert!(status.success());
    let value: serde_json::Value = serde_json::from_str(&reply)?;
    assert_eq!(value["result"]["isError"], false, "{value}");
    let entries = value["result"]["structuredContent"]["entries"]
        .as_array()
        .ok_or("entries")?;
    assert!(!entries.is_empty(), "{value}");
    assert_eq!(entries[0]["country_code"], "JP");
    assert!(!directory.path().join("catalog.sqlite").exists());
    Ok(())
}

#[test]
fn mcp_sep3415_events_list_and_poll_stay_read_only_and_identity_only() -> TestResult {
    let directory = tempfile::tempdir()?;
    let library = directory.path().join("library");
    let canary = "SECRET_CLAIM_NOTE_MUST_NOT_LEAK_IN_MCP_EVENTS";
    for args in [
        vec!["library", "init"],
        vec!["claim", "create", "claim-1", "--text", "Summary 1"],
        vec![
            "claim",
            "revise",
            "claim-1",
            "--expected-revision",
            "1",
            "--text",
            canary,
        ],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&library)
            .arg("--json")
            .args(&args)
            .output()?;
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let mut child = Command::new(env!("CARGO_BIN_EXE_sigy"))
        .arg("--data-dir")
        .arg(&library)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let stdout = child.stdout.take().ok_or("stdout")?;
    let mut lines = BufReader::new(stdout).lines();

    for req in [
        r#"{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":2,"method":"events/list","params":{}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":3,"method":"events/poll","params":{"limit":1}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":4,"method":"events/poll","params":{"limit":1,"cursor":"0000000000000000:1"}}"#.to_owned(),
        r#"{"jsonrpc":"2.0","id":5,"method":"events/poll","params":{"data_dir":"elsewhere"}}"#.to_owned(),
    ] {
        stdin.write_all(req.as_bytes())?;
        stdin.write_all(b"\n")?;
    }
    stdin.flush()?;

    let discover: serde_json::Value = serde_json::from_str(&lines.next().ok_or("discover")??)?;
    let list: serde_json::Value = serde_json::from_str(&lines.next().ok_or("list")??)?;
    let poll1: serde_json::Value = serde_json::from_str(&lines.next().ok_or("poll1")??)?;
    let poll_stale: serde_json::Value = serde_json::from_str(&lines.next().ok_or("stale")??)?;
    let poll_bad: serde_json::Value = serde_json::from_str(&lines.next().ok_or("bad")??)?;

    assert_eq!(discover["result"]["capabilities"]["events"]["list"], true);
    assert_eq!(discover["result"]["capabilities"]["events"]["poll"], true);
    assert_eq!(list["result"]["events"].as_array().map(Vec::len), Some(10));

    let ev1 = &poll1["result"]["events"];
    assert_eq!(ev1.as_array().map(Vec::len), Some(1));
    assert_eq!(ev1[0]["name"], "publication.claim_revision");
    assert_eq!(ev1[0]["data"]["entity_id"], "claim-1");
    assert_eq!(poll1["result"]["truncated"], false);
    let next_cursor = poll1["result"]["nextCursor"].as_str().ok_or("nextCursor")?;

    // Paginate from nextCursor over the live session and assert zero text leakage.
    let next_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "events/poll",
        "params": { "cursor": next_cursor, "limit": 10 }
    });
    serde_json::to_writer(&mut stdin, &next_req)?;
    stdin.write_all(b"\n")?;
    stdin.flush()?;
    drop(stdin);

    let poll2: serde_json::Value = serde_json::from_str(&lines.next().ok_or("poll2")??)?;
    let _ = child.wait();

    assert_eq!(poll2["result"]["events"].as_array().map(Vec::len), Some(1));
    assert_eq!(poll2["result"]["events"][0]["data"]["entity_id"], "claim-1");
    assert_eq!(poll2["result"]["events"][0]["data"]["seq"], 2);
    assert!(!poll1.to_string().contains(canary));
    assert!(!poll2.to_string().contains(canary));
    assert!(!poll2.to_string().contains("Summary 1"));

    // Cross-epoch cursor restarts cleanly with truncated=true.
    assert_eq!(poll_stale["result"]["truncated"], true);
    assert_eq!(
        poll_stale["result"]["events"].as_array().map(Vec::len),
        Some(1)
    );

    // Unknown parameter fails closed at -32602.
    assert_eq!(poll_bad["error"]["code"], -32602);
    Ok(())
}

#[test]
fn news_mcp_tools_are_read_only_and_refuse_mutations_and_anomaly() -> TestResult {
    let directory = tempfile::tempdir()?;
    let library = directory.path().join("library");
    for args in [
        vec!["library", "init"],
        vec![
            "news",
            "add",
            "basel-post",
            "--name",
            "Basel Post",
            "--mode",
            "feed",
            "--feed-url",
            "https://basel.invalid/rss.xml",
            "--origin",
            "https://basel.invalid",
            "--country",
            "CH",
        ],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&library)
            .arg("--json")
            .args(&args)
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let mut child = Command::new(env!("CARGO_BIN_EXE_sigy"))
        .arg("--data-dir")
        .arg(&library)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let stdout = child.stdout.take().ok_or("stdout")?;
    for req in [
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"news_list","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"news_items","arguments":{"source":"basel-post","limit":10}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"music_summary","arguments":{"limit":10}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"signal_list","arguments":{"limit":10}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"news_findings","arguments":{"limit":10}}}"#,
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"news_add","arguments":{"id":"x"}}}"#,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"news_refresh","arguments":{"id":"basel-post"}}}"#,
        r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"news_translate","arguments":{"source":"basel-post","item":"s1","profile":"mt"}}}"#,
        r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"news_find","arguments":{"monitor":"m","finding":"f","source":"basel-post","item":"s1","revision":1,"term":"x"}}}"#,
        r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"music_record","arguments":{"id":"m1"}}}"#,
        r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"signal_import","arguments":{"id":"s1"}}}"#,
        r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"anomaly_enable","arguments":{}}}"#,
    ] {
        stdin.write_all(req.as_bytes())?;
        stdin.write_all(b"\n")?;
    }
    stdin.flush()?;
    drop(stdin);
    let replies = BufReader::new(stdout)
        .lines()
        .collect::<Result<Vec<_>, _>>()?;
    let status = child.wait()?;
    assert!(status.success());
    assert_eq!(replies.len(), 12);

    let list: serde_json::Value = serde_json::from_str(&replies[0])?;
    assert_eq!(list["result"]["isError"], false, "{list}");
    assert!(
        list["result"]["content"][0]["text"]
            .as_str()
            .ok_or("text")?
            .contains("basel-post")
    );

    for ok_reply in &replies[1..4] {
        let parsed: serde_json::Value = serde_json::from_str(ok_reply)?;
        assert_eq!(parsed["result"]["isError"], false, "{parsed}");
    }

    for reply in &replies[4..12] {
        let refused: serde_json::Value = serde_json::from_str(reply)?;
        assert_eq!(refused["result"]["isError"], true);
        assert!(
            refused["result"]["content"][0]["text"]
                .as_str()
                .ok_or("err")?
                .contains("unknown tool")
        );
    }
    Ok(())
}

#[test]
fn workbench_and_crypto_mcp_stay_strictly_read_only() -> TestResult {
    let directory = tempfile::tempdir()?;
    let library = directory.path().join("library");
    let init = Command::new(env!("CARGO_BIN_EXE_sigy"))
        .arg("--data-dir")
        .arg(&library)
        .arg("--json")
        .args(["library", "init"])
        .output()?;
    assert!(init.status.success());

    let mut child = Command::new(env!("CARGO_BIN_EXE_sigy"))
        .arg("--data-dir")
        .arg(&library)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let stdout = child.stdout.take().ok_or("stdout")?;
    for req in [
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"workbench_lessons","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"crypto_algorithms","arguments":{}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"workbench_reveal","arguments":{"challenge_id":"c1","attempt_id":"a1"}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"workbench_challenge_create","arguments":{"id":"c1"}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"crypto_demo_keygen","arguments":{"id":"k1"}}}"#,
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"crypto_aead_open","arguments":{"envelope_id":"e1"}}}"#,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"crypto_sign_demo","arguments":{"key_id":"k1"}}}"#,
        r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"crypto_profiles","arguments":{}}}"#,
    ] {
        stdin.write_all(req.as_bytes())?;
        stdin.write_all(b"\n")?;
    }
    stdin.flush()?;
    drop(stdin);
    let replies = BufReader::new(stdout)
        .lines()
        .collect::<Result<Vec<_>, _>>()?;
    let status = child.wait()?;
    assert!(status.success());
    assert_eq!(replies.len(), 8);

    for ok_reply in &replies[..2] {
        let parsed: serde_json::Value = serde_json::from_str(ok_reply)?;
        assert_eq!(parsed["result"]["isError"], false, "{parsed}");
    }
    for reply in &replies[2..] {
        let refused: serde_json::Value = serde_json::from_str(reply)?;
        assert_eq!(refused["result"]["isError"], true);
        assert!(
            refused["result"]["content"][0]["text"]
                .as_str()
                .ok_or("err")?
                .contains("unknown tool")
        );
    }
    Ok(())
}

#[test]
fn news_phase2_and_anomaly_phase3_stay_strictly_read_only_in_mcp() -> TestResult {
    let directory = tempfile::tempdir()?;
    let library = directory.path().join("library");
    assert!(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&library)
            .args(["library", "init"])
            .output()?
            .status
            .success()
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_sigy"))
        .arg("--data-dir")
        .arg(&library)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let stdout = child.stdout.take().ok_or("stdout")?;
    for req in [
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"news_geo","arguments":{"source":"missing-src","item":"missing-item"}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"news_geotag","arguments":{"source":"s1","item":"i1"}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"news_corroborate","arguments":{"term":"flood"}}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"anomaly_evaluate_place","arguments":{"place":"EG","keywords":["flood"],"min_count":2}}}"#,
    ] {
        stdin.write_all(req.as_bytes())?;
        stdin.write_all(b"\n")?;
    }
    stdin.flush()?;
    drop(stdin);
    let replies = BufReader::new(stdout)
        .lines()
        .collect::<Result<Vec<_>, _>>()?;
    assert!(child.wait()?.success());
    assert_eq!(replies.len(), 5);

    assert!(replies[0].contains("\"news_geo\""));
    let geo_call: serde_json::Value = serde_json::from_str(&replies[1])?;
    assert_eq!(geo_call["result"]["isError"], true);
    assert!(
        !geo_call["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("unknown tool")
    );
    for refused_line in &replies[2..] {
        let refused: serde_json::Value = serde_json::from_str(refused_line)?;
        assert_eq!(refused["result"]["isError"], true);
        assert!(
            refused["result"]["content"][0]["text"]
                .as_str()
                .ok_or("err")?
                .contains("unknown tool")
        );
    }
    Ok(())
}

#[test]
fn podcast_subscribe_refuses_pin_address_ssrf_slot() -> TestResult {
    let directory = tempfile::tempdir()?;
    let library = directory.path().join("library");
    assert!(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&library)
            .args(["library", "init"])
            .output()?
            .status
            .success()
    );

    let mut child = Command::new(env!("CARGO_BIN_EXE_sigy"))
        .arg("--data-dir")
        .arg(&library)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let stdout = child.stdout.take().ok_or("stdout")?;
    let req = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"podcast_subscribe","arguments":{"id":"ssrf-pod","url":"http://127.0.0.1:9/feed.xml","pin_address":"127.0.0.1"}}}"#;
    stdin.write_all(req.as_bytes())?;
    stdin.write_all(b"\n")?;
    stdin.flush()?;
    drop(stdin);
    let replies = BufReader::new(stdout)
        .lines()
        .collect::<Result<Vec<_>, _>>()?;
    assert!(child.wait()?.success());
    assert_eq!(replies.len(), 1);
    let parsed: serde_json::Value = serde_json::from_str(&replies[0])?;
    assert_eq!(parsed["result"]["isError"], true);
    let msg = parsed["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing error text")?;
    assert!(msg.contains("unexpected argument"), "{msg}");
    Ok(())
}
