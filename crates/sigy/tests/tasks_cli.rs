use std::{io, path::Path, process::Command};

mod common;

fn invoke(directory: &Path, arguments: &[&str]) -> std::io::Result<std::process::Output> {
    let context = match arguments.get(1).copied() {
        Some("--help") => "task help",
        Some("create") => "task create",
        Some("list") => "task list",
        Some("checkpoint") => "task checkpoint",
        Some("checkpoint-show") => "task checkpoint-show",
        Some("execute") => "task execute",
        Some("cancel") => "task cancel",
        _ => "task command",
    };
    common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory)
            .args(arguments),
    )
    .map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("{context}: bounded CLI invocation failed: {error}"),
        )
    })
}

#[test]
fn hostile_task_scope_is_refused_before_opening_a_library() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let directory = root.path().join("never-opened");
    let private_goal = "private-task-canary\u{1b}[2J";
    let output = invoke(
        &directory,
        &[
            "task",
            "create",
            "water",
            "--goal",
            private_goal,
            "--monitor",
            "monitor",
            "--monitor-version",
            "1",
            "--monitor-actions",
            "0",
            "--from-ms",
            "0",
            "--to-ms",
            "60000",
        ],
    )?;
    assert!(!output.status.success());
    assert!(!directory.exists());
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8(output.stderr)?;
    assert!(!stdout.contains("private-task-canary"));
    assert!(!stderr.contains("private-task-canary"));
    assert!(!stderr.contains('\u{1b}'));
    assert!(stderr.contains("task scope"));
    Ok(())
}

#[test]
fn task_help_and_parser_expose_bounded_observation_commands()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let directory = root.path().join("never-opened");
    let output = invoke(&directory, &["task", "--help"])?;
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout)?;
    for command in [
        "create",
        "show",
        "list",
        "checkpoint",
        "checkpoint-show",
        "execute",
        "execution",
        "cancel",
        "planner-profile",
        "plan",
        "plan-status",
        "cancel-plan",
    ] {
        assert!(help.contains(command), "missing {command} in help");
    }
    assert!(help.contains("Creates no worker jobs"));
    for arguments in [
        vec!["task", "list", "--limit", "17"],
        vec!["task", "list", "--limit", "0"],
        vec!["task", "checkpoint", "water", "request"],
        vec!["task", "checkpoint-show", "water", "0"],
        vec!["task", "checkpoint-show", "water", "129"],
        vec![
            "task",
            "execute",
            "water",
            "request",
            "--checkpoint",
            "1",
            "--max-findings",
            "65",
            "--expected-generation",
            "0",
        ],
        vec![
            "task",
            "execute",
            "water",
            "request",
            "--checkpoint",
            "0",
            "--max-findings",
            "1",
            "--expected-generation",
            "0",
        ],
        vec![
            "task",
            "execute",
            "water",
            "request",
            "--checkpoint",
            "1",
            "--max-findings",
            "1",
        ],
        vec![
            "task",
            "cancel",
            "water",
            "cancel",
            "--expected-generation",
            "0",
        ],
        vec![
            "task",
            "plan",
            "p1",
            "--task",
            "t1",
            "--request-id",
            "r1",
            "--profile",
            "prof1",
            "--max-steps",
            "17",
        ],
    ] {
        let refused = invoke(&directory, &arguments)?;
        assert!(!refused.status.success());
    }
    assert!(!directory.exists());
    Ok(())
}

#[test]
fn wave9_cli_diagnostics_support_export_and_offline_report_verify_contracts()
-> Result<(), Box<dyn std::error::Error>> {
    use sigy_service::diagnostics::{DiagnosticComponent, DiagnosticRecord, DiagnosticSink};
    let root = tempfile::tempdir()?;
    let lib_dir = root.path().join("lib");
    let url_canary = "CANARY_CLI_URL_SECRET_5512";

    let init = invoke(&lib_dir, &["--json", "library", "init"])?;
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let add_src = invoke(
        &lib_dir,
        &[
            "--json",
            "source",
            "add",
            "radio:v1",
            "--name",
            "Canary Station",
            "--url",
            &format!("https://radio.example/private/{url_canary}?token=secret"),
        ],
    )?;
    assert!(
        add_src.status.success(),
        "{}",
        String::from_utf8_lossy(&add_src.stderr)
    );

    // Write a diagnostic event containing a hostile URL canary; allow-list drops unsafe entity_id.
    let mut sink = DiagnosticSink::new(lib_dir.clone());
    sink.record(DiagnosticRecord {
        component: DiagnosticComponent::Control,
        stage: "ipc_request",
        outcome: "ok",
        error: None,
        entity_id: Some(&format!("https://radio.example/{url_canary}")),
        duration_ms: Some(4),
        count: Some(1),
    });

    let status_out = invoke(&lib_dir, &["--json", "diagnostics", "status"])?;
    assert!(
        status_out.status.success(),
        "{}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_json: serde_json::Value = serde_json::from_slice(&status_out.stdout)?;
    assert_eq!(status_json["diagnostics"]["status"]["events_readable"], 1);

    let tail_out = invoke(&lib_dir, &["--json", "diagnostics", "tail", "--limit", "8"])?;
    assert!(
        tail_out.status.success(),
        "{}",
        String::from_utf8_lossy(&tail_out.stderr)
    );
    let tail_text = String::from_utf8(tail_out.stdout)?;
    assert!(!tail_text.contains(url_canary));

    let support_dir = root.path().join("support-out");
    let support_arg = support_dir.to_str().ok_or("support path")?;
    let doc_out = invoke(
        &lib_dir,
        &["--json", "doctor", "--export-support", support_arg],
    )?;
    assert!(
        doc_out.status.success(),
        "{}",
        String::from_utf8_lossy(&doc_out.stderr)
    );
    let support_body = std::fs::read_to_string(support_dir.join("support.json"))?;
    assert!(!support_body.contains(url_canary));

    let clear_out = invoke(&lib_dir, &["--json", "diagnostics", "clear"])?;
    assert!(
        clear_out.status.success(),
        "{}",
        String::from_utf8_lossy(&clear_out.stderr)
    );
    let clear_json: serde_json::Value = serde_json::from_slice(&clear_out.stdout)?;
    assert_eq!(clear_json["diagnostics"]["cleared_files"], 1);

    // Offline report verify runs without --data-dir and fails closed on missing/invalid directory.
    let missing_bundle = root.path().join("no-such-bundle");
    let verify_out = common::output(Command::new(env!("CARGO_BIN_EXE_sigy")).args([
        "--json",
        "report",
        "verify",
        missing_bundle.to_str().ok_or("bundle path")?,
    ]))?;
    assert!(!verify_out.status.success());
    Ok(())
}
