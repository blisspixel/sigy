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
