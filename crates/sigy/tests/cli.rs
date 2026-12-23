use std::process::Command;
mod common;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn plain_directory_reads_render_their_scoped_results_instead_of_library_status() -> TestResult {
    let directory = tempfile::tempdir()?;
    let initialized = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory.path())
            .args(["library", "init"]),
    )?;
    assert!(initialized.status.success());
    for (arguments, expected) in [
        (
            vec!["radio", "linked", "00000000-0000-0000-0000-000000000001"],
            "Linked station 00000000-0000-0000-0000-000000000001",
        ),
        (vec!["radio", "search", "--order", "name"], "Name order"),
    ] {
        let output = common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(directory.path())
                .env("NO_COLOR", "1")
                .args(arguments),
        )?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let display = String::from_utf8(output.stdout)?;
        assert!(display.contains(expected), "{display}");
        assert!(!display.contains("Library ready.") && !display.contains("Provider dispatch"));
    }
    assert!(!directory.path().join("service.json").exists());
    Ok(())
}

#[test]
fn update_help_needs_no_home_and_missing_default_guides_initialization() -> TestResult {
    let directory = tempfile::tempdir()?;
    let home = directory.path().join("isolated user home");
    std::fs::create_dir(&home)?;
    let help = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .env_remove("USERPROFILE")
            .env_remove("HOME")
            .args(["update", "--help"]),
    )?;
    assert!(
        help.status.success(),
        "{}",
        String::from_utf8_lossy(&help.stderr)
    );
    let missing = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .env("USERPROFILE", &home)
            .env("HOME", &home)
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_RUNTIME_DIR")
            .current_dir(directory.path())
            .args(["library", "status"]),
    )?;
    assert!(!missing.status.success());
    let error = String::from_utf8_lossy(&missing.stderr);
    assert!(error.contains("sigy init"), "{error}");
    assert!(!home.join(".sigy").exists());
    Ok(())
}

#[test]
fn update_status_is_local_bounded_and_preserves_structured_data() -> TestResult {
    let directory = tempfile::tempdir()?;
    let home = directory.path().join("isolated update home");
    std::fs::create_dir(&home)?;
    let invoke = |arguments: &[&str]| {
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .env("USERPROFILE", &home)
                .env("HOME", &home)
                .env_remove("XDG_DATA_HOME")
                .env_remove("XDG_STATE_HOME")
                .env_remove("XDG_CACHE_HOME")
                .env_remove("XDG_RUNTIME_DIR")
                .env("PATH", "")
                .current_dir(directory.path())
                .args(arguments),
        )
    };
    let empty = invoke(&["update", "--status", "--json"])?;
    assert!(empty.status.success());
    let value: serde_json::Value = serde_json::from_slice(&empty.stdout)?;
    assert!(value["recorded_update"].is_null());
    assert_eq!(value["liveness_observed"], false);
    assert!(!home.join(".sigy").exists());

    let metadata = home.join(".sigy");
    std::fs::create_dir(&metadata)?;
    let root = home.join("root\u{1b}[31m\u{202e}suffix");
    let receipt = serde_json::json!({
        "protocol": 1, "operation": "12-34", "state": "pending",
        "commit": "a".repeat(40), "install_root": root,
        "reason": "\u{202e}held"
    });
    let path = metadata.join("update-status.json");
    let original = serde_json::to_vec(&receipt)?;
    std::fs::write(&path, &original)?;
    let plain = invoke(&["update", "--status"])?;
    assert!(plain.status.success());
    let text = String::from_utf8(plain.stdout)?;
    assert!(
        text.contains("pending") && text.contains("Completion is unproven"),
        "{text}"
    );
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{202e}'),
        "{text}"
    );
    let structured = invoke(&["update", "--status", "--json"])?;
    assert!(structured.status.success());
    let value: serde_json::Value = serde_json::from_slice(&structured.stdout)?;
    assert_eq!(value["recorded_update"], receipt);
    assert_eq!(std::fs::read(&path)?, original);
    assert!(!metadata.join("library").exists());
    assert!(!metadata.join("src").exists());
    assert!(!metadata.join("install.lock").exists());

    std::fs::write(&path, vec![b' '; 8193])?;
    let oversized = invoke(&["update", "--status", "--json"])?;
    assert!(!oversized.status.success());
    let error: serde_json::Value = serde_json::from_slice(&oversized.stderr)?;
    assert!(
        error["error"]
            .as_str()
            .is_some_and(|message| message.contains("byte bound"))
    );
    assert_eq!(oversized.stdout, [] as [u8; 0]);
    let conflict = invoke(&["update", "--check", "--status"])?;
    assert!(!conflict.status.success());
    assert!(String::from_utf8(conflict.stderr)?.contains("cannot be used with"));
    Ok(())
}

#[test]
fn help_and_version_work_without_initializing_a_library() -> TestResult {
    for arguments in [&["--help"][..], &["--version"][..]] {
        let output = common::output(Command::new(env!("CARGO_BIN_EXE_sigy")).args(arguments))?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_ne!(output.stdout, [] as [u8; 0]);
        if arguments == ["--help"] {
            let help = String::from_utf8(output.stdout)?;
            assert!(help.contains("Usage: sigy [OPTIONS] <COMMAND>"), "{help}");
        }
    }
    Ok(())
}

#[test]
fn cli_initializes_reopens_and_reports_exact_budgets() -> TestResult {
    let directory = tempfile::tempdir()?;
    let library = directory.path().join("library");
    for arguments in [
        vec!["library", "init"],
        vec!["budget", "set", "global", "--usd", "0.123456"],
        vec!["library", "status"],
    ] {
        let output = common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&library)
                .arg("--json")
                .args(&arguments),
        )?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(value["provider_dispatch_available"], false);
        assert_eq!(value["budgets"][0]["reserved_usd"], "0.000000");
        assert_eq!(value["budgets"][0]["settled_usd"], "0.000000");
        if arguments != ["library", "init"] {
            assert_eq!(value["budgets"][0]["limit_usd"], "0.123456");
        }
    }
    Ok(())
}

#[test]
fn missing_library_fails_with_json_and_no_success_output() -> TestResult {
    let directory = tempfile::tempdir()?;
    let output = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory.path().join("missing"))
            .args(["--json", "library", "status"]),
    )?;
    assert!(!output.status.success());
    assert_eq!(output.stdout, [] as [u8; 0]);
    let error: serde_json::Value = serde_json::from_slice(&output.stderr)?;
    assert!(error["error"].is_string());
    Ok(())
}

#[test]
fn source_cli_registers_explicit_authority_preserves_languages_and_bounds_lists() -> TestResult {
    let directory = tempfile::tempdir()?;
    let invoke = |args: &[&str]| {
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(directory.path())
                .arg("--json")
                .args(args),
        )
    };
    assert!(invoke(&["library", "init"])?.status.success());
    let public_denied = invoke(&[
        "source",
        "add",
        "local:v1",
        "--name",
        "Diné Bizaad",
        "--url",
        "http://127.0.0.1:8123/audio",
    ])?;
    assert!(!public_denied.status.success());
    assert_eq!(public_denied.stdout, [] as [u8; 0]);
    let arguments = [
        "source",
        "add",
        "local:v1",
        "--name",
        "Diné Bizaad",
        "--url",
        "http://127.0.0.1:8123/audio?token=hidden",
        "--pin-address",
        "127.0.0.1",
    ];
    for newly_created in [true, false] {
        let output = invoke(&arguments)?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout)?;
        assert!(!text.contains("hidden"));
        let value: serde_json::Value = serde_json::from_str(&text)?;
        assert_eq!(value["source_page"]["newly_created"], newly_created);
        assert_eq!(value["source_page"]["entries"][0]["name"], "Diné Bizaad");
        assert_eq!(
            value["source_page"]["entries"][0]["network"]["kind"],
            "pinned_address"
        );
        assert_eq!(value["captures"]["dispatch_available"], false);
    }
    let output = invoke(&[
        "source",
        "add",
        "public:v1",
        "--name",
        "tlhIngan Hol",
        "--url",
        "https://unresolved.invalid/radio",
    ])?;
    assert!(output.status.success());
    let page = invoke(&["source", "list", "--limit", "1"])?;
    let page: serde_json::Value = serde_json::from_slice(&page.stdout)?;
    assert_eq!(page["source_page"]["next_after"], "local:v1");
    let next = invoke(&["source", "list", "--limit", "1", "--after", "local:v1"])?;
    let next: serde_json::Value = serde_json::from_slice(&next.stdout)?;
    assert_eq!(next["source_page"]["entries"][0]["name"], "tlhIngan Hol");
    assert!(next["source_page"]["next_after"].is_null());
    assert!(
        !invoke(&["source", "list", "--limit", "1000000"])?
            .status
            .success()
    );
    assert!(!invoke(&["source", "show", "missing"])?.status.success());
    let output = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory.path())
            .args(["source", "show", "local:v1"]),
    )?;
    assert!(output.status.success());
    let display = String::from_utf8(output.stdout)?;
    assert!(display.contains("Diné Bizaad"));
    assert!(!display.contains("hidden"));
    Ok(())
}

fn podcast_invoke(
    directory: &std::path::Path,
    args: &[&str],
) -> std::io::Result<std::process::Output> {
    common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory)
            .arg("--json")
            .args(args),
    )
}

#[test]
fn podcast_subscribe_is_local_and_omits_feed_paths() -> TestResult {
    let directory = tempfile::tempdir()?;
    assert!(
        podcast_invoke(directory.path(), &["library", "init"])?
            .status
            .success()
    );
    let denied = podcast_invoke(
        directory.path(),
        &[
            "podcast",
            "subscribe",
            "local",
            "--url",
            "http://127.0.0.1:9/secret/feed.xml?token=hidden",
        ],
    )?;
    assert!(!denied.status.success());
    assert_eq!(denied.stdout, [] as [u8; 0]);
    assert!(!String::from_utf8_lossy(&denied.stderr).contains("hidden"));
    let arguments = [
        "podcast",
        "subscribe",
        "local",
        "--url",
        "http://127.0.0.1:9/secret/feed.xml?token=hidden",
        "--pin-address",
        "127.0.0.1",
    ];
    for newly_created in [true, false] {
        let output = podcast_invoke(directory.path(), &arguments)?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout)?;
        assert!(!text.contains("hidden") && !text.contains("secret"));
        let value: serde_json::Value = serde_json::from_str(&text)?;
        assert_eq!(
            value["schema_version"],
            sigy_service::storage::SCHEMA_VERSION
        );
        assert_eq!(value["podcast_page"]["newly_created"], newly_created);
        assert_eq!(
            value["podcast_page"]["entries"][0]["origin"],
            "http://127.0.0.1:9"
        );
        assert_eq!(value["podcast_page"]["entries"][0]["polls"], "active");
        assert_eq!(value["captures"]["scheduled"], 0);
        assert_eq!(value["captures"]["active"], 0);
        assert_eq!(value["captures"]["terminal"], 0);
        assert!(value["source_page"].is_null());
    }
    let plain = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory.path())
            .args(["podcast", "show", "local"]),
    )?;
    assert!(plain.status.success());
    let display = String::from_utf8(plain.stdout)?;
    assert!(display.contains("pinned address 127.0.0.1"));
    assert!(display.contains("polls: active"));
    assert!(!display.contains("hidden"));
    Ok(())
}

#[test]
fn podcast_unsubscribe_stops_polls_without_a_source_or_capture() -> TestResult {
    let directory = tempfile::tempdir()?;
    assert!(
        podcast_invoke(directory.path(), &["library", "init"])?
            .status
            .success()
    );
    let public = podcast_invoke(
        directory.path(),
        &[
            "podcast",
            "subscribe",
            "remote",
            "--url",
            "https://unresolved.invalid/secret/feed.xml?token=hidden",
        ],
    )?;
    assert!(
        public.status.success(),
        "{}",
        String::from_utf8_lossy(&public.stderr)
    );
    assert!(!String::from_utf8_lossy(&public.stdout).contains("hidden"));
    let changed = podcast_invoke(
        directory.path(),
        &[
            "podcast",
            "subscribe",
            "remote",
            "--url",
            "https://unresolved.invalid/other.xml?token=hidden",
            "--redirects",
            "public",
        ],
    )?;
    assert!(!changed.status.success());
    assert!(!String::from_utf8_lossy(&changed.stderr).contains("hidden"));
    assert!(
        podcast_invoke(
            directory.path(),
            &[
                "podcast",
                "subscribe",
                "local",
                "--url",
                "http://127.0.0.1:9/feed.xml",
                "--pin-address",
                "127.0.0.1",
            ],
        )?
        .status
        .success()
    );
    let page = podcast_invoke(directory.path(), &["podcast", "list", "--limit", "1"])?;
    let page: serde_json::Value = serde_json::from_slice(&page.stdout)?;
    assert_eq!(page["podcast_page"]["next_after"], "local");
    let stopped = podcast_invoke(directory.path(), &["podcast", "unsubscribe", "remote"])?;
    let stopped: serde_json::Value = serde_json::from_slice(&stopped.stdout)?;
    assert_eq!(stopped["podcast_page"]["newly_stopped"], true);
    assert_eq!(stopped["podcast_page"]["entries"][0]["polls"], "stopped");
    assert_eq!(stopped["captures"]["scheduled"], 0);
    let repeat = podcast_invoke(directory.path(), &["podcast", "unsubscribe", "remote"])?;
    let repeat: serde_json::Value = serde_json::from_slice(&repeat.stdout)?;
    assert_eq!(repeat["podcast_page"]["newly_stopped"], false);
    let sources = podcast_invoke(directory.path(), &["source", "list"])?;
    let sources: serde_json::Value = serde_json::from_slice(&sources.stdout)?;
    assert_eq!(sources["source_page"]["entries"], serde_json::json!([]));
    assert!(
        !podcast_invoke(directory.path(), &["podcast", "list", "--limit", "1000000"])?
            .status
            .success()
    );
    assert!(
        !podcast_invoke(directory.path(), &["podcast", "show", "missing"])?
            .status
            .success()
    );
    Ok(())
}

const CANARY: &str = "sk-or-v1-canary-0123456789abcdef";
const ROUTE_ADD: [&str; 16] = [
    "provider",
    "route",
    "add",
    "or-es-en",
    "--provider",
    "openrouter",
    "--origin",
    "https://openrouter.ai",
    "--model",
    "vendor/model",
    "--upstream",
    "deepinfra",
    "--secret-env",
    "SIGY_TEST_PROVIDER_KEY",
    "--pair",
    "es:en",
];
const PRICE_ADD: [&str; 14] = [
    "provider",
    "price",
    "add",
    "p1",
    "--route",
    "or-es-en",
    "--retrieved",
    "2026-09-24T00:00:00Z",
    "--prompt",
    "0.00000015",
    "--completion",
    "0.0000006",
    "--note",
    "fixture catalog, not a real price",
];

fn provider_invoke(
    library: &std::path::Path,
    json: bool,
    arguments: &[&str],
) -> std::io::Result<std::process::Output> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sigy"));
    command
        .env("SIGY_TEST_PROVIDER_KEY", CANARY)
        .arg("--data-dir")
        .arg(library);
    if json {
        command.arg("--json");
    }
    common::output(command.args(arguments))
}

fn contains_canary(bytes: &[u8]) -> bool {
    bytes
        .windows(CANARY.len())
        .any(|window| window == CANARY.as_bytes())
}

#[test]
fn provider_configuration_names_the_secret_and_never_prints_its_value() -> TestResult {
    let directory = tempfile::tempdir()?;
    let library = directory.path().join("library");
    let mut outputs = Vec::new();
    for (json, arguments) in [
        (true, &["library", "init"][..]),
        (true, &ROUTE_ADD[..]),
        (false, &ROUTE_ADD[..]),
        (true, &PRICE_ADD[..]),
        (true, &["provider", "route", "show", "or-es-en"][..]),
        (false, &["provider", "route", "show", "or-es-en"][..]),
        (true, &["provider", "route", "list"][..]),
        (false, &["provider", "price", "show", "p1"][..]),
        (true, &["library", "status"][..]),
    ] {
        let output = provider_invoke(&library, json, arguments)?;
        assert!(
            output.status.success(),
            "{arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!contains_canary(&output.stdout) && !contains_canary(&output.stderr));
        outputs.push(output);
    }
    let shown: serde_json::Value =
        serde_json::from_slice(&outputs.get(4).ok_or("route show")?.stdout)?;
    assert_eq!(shown["provider_dispatch_available"], false);
    assert_eq!(shown["budgets"][0]["limit_usd"], "0.000000");
    let route = &shown["provider"]["routes"][0];
    assert_eq!(route["secret_env"], "SIGY_TEST_PROVIDER_KEY");
    assert_eq!(route["allow_fallbacks"], false);
    assert_eq!(route["dispatch_available"], false);
    assert_eq!(route["language_pairs"][0]["validation"], "unvalidated");
    assert_eq!(
        shown["provider"]["prices"][0]["rates"][0]["usd"],
        "0.00000015"
    );
    let human = String::from_utf8(outputs.get(2).ok_or("human add")?.stdout.clone())?;
    assert!(
        human.contains("SIGY_TEST_PROVIDER_KEY (name only"),
        "{human}"
    );
    assert!(human.contains("Unchanged."), "{human}");
    for entry in std::fs::read_dir(&library)? {
        let path = entry?.path();
        if path.is_file() {
            assert!(
                !contains_canary(&std::fs::read(&path)?),
                "{} holds the secret value",
                path.display()
            );
        }
    }
    Ok(())
}

#[test]
fn provider_commands_refuse_key_text_and_offer_no_send() -> TestResult {
    let directory = tempfile::tempdir()?;
    let library = directory.path().join("library");
    assert!(
        provider_invoke(&library, true, &["library", "init"])?
            .status
            .success()
    );
    let mut pasted = ROUTE_ADD;
    pasted[13] = CANARY;
    let refused = provider_invoke(&library, true, &pasted)?;
    assert!(!refused.status.success());
    let listed = provider_invoke(&library, true, &["provider", "route", "list"])?;
    let listed: serde_json::Value = serde_json::from_slice(&listed.stdout)?;
    assert_eq!(listed["provider"]["routes"], serde_json::json!([]));
    let budget = provider_invoke(&library, false, &["budget", "show"])?;
    let budget = String::from_utf8(budget.stdout)?;
    assert!(
        budget.contains("global: lifetime limit $0.00 (never resets)"),
        "{budget}"
    );
    let help = provider_invoke(&library, false, &["provider", "--help"])?;
    let help = String::from_utf8(help.stdout)?;
    assert!(help.contains("route") && help.contains("price"), "{help}");
    for word in ["send", "test", "dispatch", "call", "run"] {
        assert!(
            !help.lines().any(|line| line.trim_start().starts_with(word)),
            "{help}"
        );
    }
    Ok(())
}

#[test]
fn tui_refuses_a_pipe_and_a_dumb_terminal_without_escape_sequences() -> TestResult {
    let directory = tempfile::tempdir()?;
    let library = directory.path().join("missing-library");
    let report = directory.path().join("frame.json");
    let piped = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .env("TERM", "xterm-256color")
            .arg("--data-dir")
            .arg(&library)
            .args([
                "tui",
                "jazz",
                "--country",
                "CA",
                "--tag",
                "news",
                "--healthy",
            ]),
    )?;
    assert_eq!(
        piped.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&piped.stderr)
    );
    assert_eq!(piped.stdout, [] as [u8; 0]);
    let text = String::from_utf8(piped.stderr)?;
    assert_eq!(
        text.lines().next(),
        Some("The explorer needs an interactive terminal.")
    );
    let next = text.lines().nth(1).ok_or("next line")?;
    assert!(next.starts_with("Next: sigy --data-dir "), "{next}");
    assert!(next.contains(&library.display().to_string()), "{next}");
    assert!(next.contains("--name 'jazz'"), "{next}");
    assert!(next.contains("--country 'CA'"), "{next}");
    assert!(next.contains("--tag 'news'"), "{next}");
    assert!(next.contains("--healthy --json"), "{next}");
    assert!(!next.contains("--fetch"), "{next}");
    assert!(text.contains("Scripts and agents: sigy mcp"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text}");
    assert!(!text.contains("library has not been initialized"), "{text}");
    assert!(!report.exists());

    let dumb = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .env("TERM", "dumb")
            .args(["tui"]),
    )?;
    assert_eq!(dumb.status.code(), Some(1));
    assert_eq!(dumb.stdout, [] as [u8; 0]);
    let dumb_text = String::from_utf8(dumb.stderr)?;
    assert_eq!(
        dumb_text,
        "The explorer needs an interactive terminal.\nNext: sigy radio search --json\nScripts and agents: sigy mcp (requires --data-dir), or commands with --json.\nAdd --fetch to explicitly contact the radio directory.\n"
    );

    let inspect = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("tui")
            .arg("--inspect")
            .arg(&report),
    )?;
    assert_eq!(inspect.status.code(), Some(1));
    assert_eq!(inspect.stdout, [] as [u8; 0]);
    assert!(!report.exists());
    assert!(!String::from_utf8(inspect.stderr)?.contains('\u{1b}'));

    let json = common::output(Command::new(env!("CARGO_BIN_EXE_sigy")).args(["--json", "tui"]))?;
    assert_eq!(json.status.code(), Some(1));
    assert_eq!(json.stdout, [] as [u8; 0]);
    let value: serde_json::Value = serde_json::from_slice(&json.stderr)?;
    assert_eq!(
        value["error"],
        "The explorer needs an interactive terminal."
    );
    assert_eq!(value["next"], "sigy radio search --json");
    assert_eq!(value["code"], "failure");
    Ok(())
}

#[test]
fn exit_codes_separate_usage_failure_and_an_unavailable_service() -> TestResult {
    let version = common::output(Command::new(env!("CARGO_BIN_EXE_sigy")).arg("--version"))?;
    assert_eq!(version.status.code(), Some(0));

    let usage =
        common::output(Command::new(env!("CARGO_BIN_EXE_sigy")).args(["--json", "not-a-command"]))?;
    assert_eq!(usage.status.code(), Some(2));
    assert_eq!(usage.stdout, [] as [u8; 0]);
    let usage_json: serde_json::Value = serde_json::from_slice(&usage.stderr)?;
    assert_eq!(usage_json["code"], "usage");
    assert!(usage_json["error"].is_string());

    let directory = tempfile::tempdir()?;
    let library = directory.path().join("library");
    let missing = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&library)
            .args(["--json", "library", "status"]),
    )?;
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(missing.stdout, [] as [u8; 0]);
    let missing_json: serde_json::Value = serde_json::from_slice(&missing.stderr)?;
    assert_eq!(missing_json["code"], "failure");
    let human = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&library)
            .args(["library", "status"]),
    )?;
    let human_text = String::from_utf8(human.stderr)?;
    let message = missing_json["error"].as_str().ok_or("error")?;
    assert!(human_text.contains(message), "{human_text}");

    let prepared = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&library)
            .args(["init", "--no-start"]),
    )?;
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    let refresh = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&library)
            .args(["--json", "radio", "refresh"]),
    )?;
    assert_eq!(
        refresh.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&refresh.stderr)
    );
    assert_eq!(refresh.stdout, [] as [u8; 0]);
    let refresh_json: serde_json::Value = serde_json::from_slice(&refresh.stderr)?;
    assert_eq!(refresh_json["code"], "service_unavailable");
    let next = refresh_json["next"].as_str().ok_or("next")?;
    assert!(next.contains("service start"), "{next}");
    let human_refresh = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&library)
            .args(["radio", "refresh"]),
    )?;
    assert_eq!(human_refresh.status.code(), Some(3));
    let human_refresh_text = String::from_utf8(human_refresh.stderr)?;
    let refresh_message = refresh_json["error"].as_str().ok_or("error")?;
    assert!(
        human_refresh_text.contains(refresh_message),
        "{human_refresh_text}"
    );
    assert!(human_refresh_text.contains(next), "{human_refresh_text}");
    Ok(())
}

#[test]
fn changes_command_renders_empty_view_and_enforces_limit_bounds() -> TestResult {
    let directory = tempfile::tempdir()?;
    let init = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory.path())
            .args(["library", "init"]),
    )?;
    assert!(init.status.success());

    let human = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory.path())
            .env("NO_COLOR", "1")
            .args(["changes"]),
    )?;
    assert!(
        human.status.success(),
        "{}",
        String::from_utf8_lossy(&human.stderr)
    );
    let human_text = String::from_utf8(human.stdout)?;
    assert!(
        human_text.contains("Publication changes (epoch"),
        "{human_text}"
    );
    assert!(
        human_text.contains("No publication changes on this view."),
        "{human_text}"
    );

    let json_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory.path())
            .args(["--json", "changes", "--limit", "16"]),
    )?;
    assert!(json_out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&json_out.stdout)?;
    assert_eq!(doc["changes"]["entries"], serde_json::json!([]));
    assert_eq!(doc["changes"]["truncated"], false);

    let bad_limit = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory.path())
            .args(["--json", "changes", "--limit", "65"]),
    )?;
    assert_eq!(bad_limit.status.code(), Some(2));
    Ok(())
}

#[test]
fn library_storage_and_lexical_projection_commands_roundtrip() -> TestResult {
    let directory = tempfile::tempdir()?;
    let lib_dir = directory.path().join("library");
    let vol2_dir = directory.path().join("vol2");
    std::fs::create_dir(&vol2_dir)?;

    let init = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["library", "init"]),
    )?;
    assert!(init.status.success());

    let status_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "library", "storage-status"]),
    )?;
    assert!(
        status_out.status.success(),
        "{}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_doc: serde_json::Value = serde_json::from_slice(&status_out.stdout)?;
    assert_eq!(status_doc["placement"]["stores"][0]["id"], "default");
    assert_eq!(status_doc["placement"]["stores"][0]["mount_healthy"], true);

    let add_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "library",
                "storage-add",
                "vol2",
                "--kind",
                "local_volume",
                "--root",
            ])
            .arg(&vol2_dir),
    )?;
    assert!(
        add_out.status.success(),
        "{}",
        String::from_utf8_lossy(&add_out.stderr)
    );
    let add_doc: serde_json::Value = serde_json::from_slice(&add_out.stdout)?;
    assert_eq!(
        add_doc["placement"]["stores"].as_array().map(Vec::len),
        Some(2)
    );
    assert!(vol2_dir.join(".sigy-media-store").is_file());

    let proj_before = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "library", "projection-status"]),
    )?;
    assert!(proj_before.status.success());
    let proj_before_doc: serde_json::Value = serde_json::from_slice(&proj_before.stdout)?;
    assert_eq!(proj_before_doc["projection"]["generation"], 1);
    assert_eq!(proj_before_doc["projection"]["backfill_complete"], false);

    let proj_sync = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "library", "projection-sync", "--max-docs", "32"]),
    )?;
    assert!(proj_sync.status.success());
    let proj_sync_doc: serde_json::Value = serde_json::from_slice(&proj_sync.stdout)?;
    assert_eq!(proj_sync_doc["projection"]["backfill_complete"], true);

    let reconcile_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "library", "reconcile-moves"]),
    )?;
    assert!(reconcile_out.status.success());
    let receipts: serde_json::Value = serde_json::from_slice(&reconcile_out.stdout)?;
    assert_eq!(receipts, serde_json::json!([]));
    Ok(())
}

#[test]
fn wave16c_host_profiles_knowledge_memory_and_okf_cli_roundtrip() -> TestResult {
    let directory = tempfile::tempdir()?;
    let lib_dir = directory.path().join("library");
    let export_dir = directory.path().join("okf-export");
    seed_cli_topic_library(&lib_dir)?;

    let sync_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "monitor", "sync-topics", "--id", "topic-cli"]),
    )?;
    assert!(
        sync_out.status.success(),
        "{}",
        String::from_utf8_lossy(&sync_out.stderr)
    );
    let sync_doc: serde_json::Value = serde_json::from_slice(&sync_out.stdout)?;
    assert_eq!(sync_doc["topic_projection"]["monitor_id"], "topic-cli");
    assert_eq!(sync_doc["topic_projection"]["stale_after_restore"], false);

    let topic_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "monitor", "topic", "topic-cli"]),
    )?;
    assert!(topic_out.status.success());
    let topic_doc: serde_json::Value = serde_json::from_slice(&topic_out.stdout)?;
    assert_eq!(topic_doc["topic_projection"]["monitor_id"], "topic-cli");

    let task_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "task",
                "create",
                "task-cli",
                "--goal",
                "Inspect topic memory",
                "--monitor",
                "topic-cli",
                "--monitor-version",
                "1",
                "--monitor-actions",
                "0",
                "--from-ms",
                "0",
                "--to-ms",
                "60000",
            ]),
    )?;
    assert!(
        task_out.status.success(),
        "{}",
        String::from_utf8_lossy(&task_out.stderr)
    );

    let freeze_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "monitor",
                "freeze-context",
                "task-cli",
                "--request-id",
                "req-cli-1",
                "--max-passages",
                "4",
            ]),
    )?;
    assert!(
        freeze_out.status.success(),
        "{}",
        String::from_utf8_lossy(&freeze_out.stderr)
    );
    let freeze_doc: serde_json::Value = serde_json::from_slice(&freeze_out.stdout)?;
    assert_eq!(freeze_doc["context_envelope"]["version"], 1);

    let show_ctx = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "monitor", "context", "task-cli"]),
    )?;
    assert!(show_ctx.status.success());
    let ctx_doc: serde_json::Value = serde_json::from_slice(&show_ctx.stdout)?;
    assert_eq!(ctx_doc["context_envelope"]["request_id"], "req-cli-1");

    verify_cli_okf_export(&lib_dir, &export_dir)
}

fn seed_cli_topic_library(lib_dir: &std::path::Path) -> TestResult {
    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(lib_dir)
                .args(["library", "init"]),
        )?
        .status
        .success()
    );

    let unit_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "service",
                "unit",
                "--platform",
                "linux",
                "--host-profile",
                "small_server_arm64",
                "--memory-max-mib",
                "1024",
            ]),
    )?;
    assert!(
        unit_out.status.success(),
        "{}",
        String::from_utf8_lossy(&unit_out.stderr)
    );
    let unit_doc: serde_json::Value = serde_json::from_slice(&unit_out.stdout)?;
    let unit_content = unit_doc["content"].as_str().ok_or("unit content")?;
    assert!(unit_content.contains("MemoryMax=1024M"));
    assert!(unit_content.contains("SIGY_HOST_PROFILE=small_server_arm64"));

    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(lib_dir)
                .args([
                    "source",
                    "add",
                    "src:v1",
                    "--name",
                    "Test Station",
                    "--url",
                    "https://example.com/audio.wav",
                ]),
        )?
        .status
        .success()
    );
    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(lib_dir)
                .args([
                    "monitor",
                    "create",
                    "topic-cli",
                    "--name",
                    "River Alert",
                    "--goal",
                    "Follow river status",
                    "--term",
                    "en:river",
                    "--source",
                    "src:v1",
                    "--daily-minutes",
                    "10",
                    "--total-hours",
                    "1",
                ]),
        )?
        .status
        .success()
    );
    Ok(())
}

fn verify_cli_okf_export(lib_dir: &std::path::Path, export_dir: &std::path::Path) -> TestResult {
    let export_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args(["--json", "report", "export-knowledge", "topic-cli", "--out"])
            .arg(export_dir),
    )?;
    assert!(
        export_out.status.success(),
        "{}",
        String::from_utf8_lossy(&export_out.stderr)
    );
    let export_doc: serde_json::Value = serde_json::from_slice(&export_out.stdout)?;
    assert_eq!(export_doc["format"], "sigy-okf-v1");

    let verify_out = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .args(["--json", "report", "verify-knowledge"])
            .arg(export_dir),
    )?;
    assert!(
        verify_out.status.success(),
        "{}",
        String::from_utf8_lossy(&verify_out.stderr)
    );
    let verify_doc: serde_json::Value = serde_json::from_slice(&verify_out.stdout)?;
    assert_eq!(verify_doc["verified_files"], 3);
    assert_eq!(verify_doc["verified_markdown_pages"], 2);
    Ok(())
}

#[test]
fn worker_container_render_emits_network_disabled_specs() -> TestResult {
    let digest = "a".repeat(64);
    let container_out = common::output(Command::new(env!("CARGO_BIN_EXE_sigy")).args([
        "--json",
        "worker",
        "render-container",
        "--image",
        &format!("ghcr.io/sigy/worker@sha256:{digest}"),
        "--task",
        "task-1",
        "--spec-sha256",
        &"b".repeat(64),
        "--workspace",
        "/tmp/sigy-w1",
    ]))?;
    assert!(
        container_out.status.success(),
        "{}",
        String::from_utf8_lossy(&container_out.stderr)
    );
    let container_doc: serde_json::Value = serde_json::from_slice(&container_out.stdout)?;
    assert_eq!(container_doc["kind"], "rootless_container");
    let argv = container_doc["argv"].as_array().ok_or("argv array")?;
    assert!(argv.iter().any(|v| v == "none"));
    assert!(argv.iter().any(|v| v == "--cap-drop=ALL"));

    let k8s_out = common::output(Command::new(env!("CARGO_BIN_EXE_sigy")).args([
        "worker",
        "render-container",
        "--k8s",
        "--image",
        &format!("ghcr.io/sigy/worker@sha256:{digest}"),
        "--task",
        "task-1",
        "--spec-sha256",
        &"b".repeat(64),
        "--workspace",
        "/tmp/sigy-w1",
    ]))?;
    assert!(k8s_out.status.success());
    let k8s_text = String::from_utf8(k8s_out.stdout)?;
    assert!(k8s_text.contains("kind: Job"));
    assert!(k8s_text.contains("backoffLimit: 0"));
    assert!(k8s_text.contains("deny-default"));
    Ok(())
}

#[test]
fn worker_commands_and_container_spec_render_roundtrip() -> TestResult {
    let dir = tempfile::tempdir()?;
    let lib_dir = dir.path().join("lib");
    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&lib_dir)
                .args(["library", "init"]),
        )?
        .status
        .success()
    );

    let reg = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "worker",
                "register",
                "gpu-node-1",
                "--class",
                "remote_mtls",
                "--device",
                "radeon-780m",
                "--profile",
                "turbo",
                "--max-leases",
                "2",
            ]),
    )?;
    assert!(
        reg.status.success(),
        "{}",
        String::from_utf8_lossy(&reg.stderr)
    );
    let reg_doc: serde_json::Value = serde_json::from_slice(&reg.stdout)?;
    assert_eq!(reg_doc["worker"]["workers"][0]["id"], "gpu-node-1");

    for sub in ["status", "list", "reap-expired", "memo-stats", "memo-clear"] {
        let out = common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&lib_dir)
                .args(["--json", "worker", sub]),
        )?;
        assert!(
            out.status.success(),
            "worker {sub}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let revoke = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "worker", "set-state", "gpu-node-1", "revoked"]),
    )?;
    assert!(revoke.status.success());
    let revoke_doc: serde_json::Value = serde_json::from_slice(&revoke.stdout)?;
    assert_eq!(revoke_doc["worker"]["workers"][0]["state"], "revoked");
    Ok(())
}

#[test]
fn news_and_anomaly_cli_offline_roundtrip() -> TestResult {
    let dir = tempfile::tempdir()?;
    let lib_dir = dir.path().join("lib");
    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&lib_dir)
                .args(["library", "init"]),
        )?
        .status
        .success()
    );

    let add = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "news",
                "add",
                "alpine-wire",
                "--name",
                "Alpine Wire",
                "--mode",
                "feed",
                "--feed-url",
                "https://alpine.invalid/rss.xml",
                "--origin",
                "https://alpine.invalid",
                "--country",
                "CH",
                "--city",
                "Geneva",
            ]),
    )?;
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    let add_doc: serde_json::Value = serde_json::from_slice(&add.stdout)?;
    assert_eq!(add_doc["news"]["selected_source"]["id"], "alpine-wire");

    let list = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "news", "list"]),
    )?;
    assert!(list.status.success());
    let list_doc: serde_json::Value = serde_json::from_slice(&list.stdout)?;
    assert_eq!(
        list_doc["news"]["sources"][0]["coverage"]["country_code"],
        "CH"
    );

    let anom_off = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "anomaly", "status"]),
    )?;
    assert!(anom_off.status.success());
    let anom_doc: serde_json::Value = serde_json::from_slice(&anom_off.stdout)?;
    assert_eq!(anom_doc["anomaly"]["status"]["enabled"], false);

    // Evaluate fails closed while opt-in anomaly lens is disabled.
    let eval_refused = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "anomaly", "evaluate", "--keyword", "port"]),
    )?;
    assert!(!eval_refused.status.success());
    Ok(())
}

#[test]
fn music_cli_roundtrip() -> TestResult {
    let dir = tempfile::tempdir()?;
    let lib_dir = dir.path().join("lib");
    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&lib_dir)
                .args(["library", "init"]),
        )?
        .status
        .success()
    );

    let record = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "music",
                "record",
                "track-1",
                "--start-ms",
                "1000",
                "--duration",
                "180",
                "--title",
                "Suzanna",
                "--artist",
                "Sauti Sol",
                "--language",
                "sw",
                "--provenance",
                "manual",
            ]),
    )?;
    assert!(
        record.status.success(),
        "{}",
        String::from_utf8_lossy(&record.stderr)
    );
    let record_doc: serde_json::Value = serde_json::from_slice(&record.stdout)?;
    assert_eq!(record_doc["music"]["observations"][0]["id"], "track-1");

    let report = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "music",
                "report",
                "--week-start-ms",
                "0",
                "--week-end-ms",
                "604800000",
                "--total-sampled-seconds",
                "1800",
                "--observed-music-seconds",
                "180",
                "--unknown-airtime-seconds",
                "900",
                "--stable-panel",
            ]),
    )?;
    assert!(report.status.success());
    let report_doc: serde_json::Value = serde_json::from_slice(&report.stdout)?;
    assert_eq!(
        report_doc["music"]["weekly_report"]["unknown_share_bps"],
        5000
    );
    Ok(())
}

fn run_signal_analytics_cli(lib_dir: &std::path::Path) -> TestResult {
    let wf = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "signal",
                "waterfall",
                "--min-hz",
                "1420000000",
                "--max-hz",
                "1420500000",
                "--rows",
                "0,500,1000;250,750,1000",
            ]),
    )?;
    assert!(wf.status.success());
    let lora = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "signal",
                "lora-inspect",
                "--hex",
                "4004030201000700aabbccdd",
            ]),
    )?;
    assert!(lora.status.success());
    let rfi = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "signal",
                "rfi-check",
                "--on-freq-hz",
                "982002000",
                "--on-power-milli-db",
                "-85000",
                "--on-floor-milli-db",
                "-100000",
                "--on-duration-ms",
                "1800000",
                "--off-freq-hz",
                "982002000",
                "--off-power-milli-db",
                "-91000",
                "--off-floor-milli-db",
                "-100000",
                "--off-duration-ms",
                "1800000",
            ]),
    )?;
    assert!(rfi.status.success());
    Ok(())
}

#[test]
fn signal_cli_roundtrip() -> TestResult {
    let dir = tempfile::tempdir()?;
    let lib_dir = dir.path().join("lib");
    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&lib_dir)
                .args(["library", "init"]),
        )?
        .status
        .success()
    );

    let bands = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "signal", "bands"]),
    )?;
    assert!(bands.status.success());

    let tx_refused = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "signal",
                "import",
                "bad-tx",
                "--mode",
                "transmit",
                "--kind",
                "iq_samples",
                "--format",
                "cf32_le",
                "--provenance",
                "test",
                "--license",
                "CC0-1.0",
                "--sha256",
                &"a".repeat(64),
                "--bytes",
                "1024",
            ]),
    )?;
    assert!(!tx_refused.status.success());

    let ok_import = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "signal",
                "import",
                "rx-lora-1",
                "--kind",
                "packet_frame",
                "--format",
                "binary_frame",
                "--center-freq",
                "915000000",
                "--provenance",
                "Local ISM capture",
                "--license",
                "user-owned",
                "--sha256",
                &"b".repeat(64),
                "--bytes",
                "12",
            ]),
    )?;
    assert!(
        ok_import.status.success(),
        "{}",
        String::from_utf8_lossy(&ok_import.stderr)
    );
    let ok_doc: serde_json::Value = serde_json::from_slice(&ok_import.stdout)?;
    assert_eq!(ok_doc["signal"]["artifacts"][0]["receive_only"], true);

    run_signal_analytics_cli(&lib_dir)
}

fn run_workbench_challenge_cli(lib_dir: &std::path::Path) -> TestResult {
    let create = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "workbench",
                "challenge-create",
                "ch-cli",
                "WETTERVORHERSAGE",
                "--crib",
                "WETTER",
                "--variant",
                "enigma_i",
                "--reflector",
                "ukw_b",
                "--rotors",
                "I,II,III",
                "--rings",
                "AAA",
                "--window",
                "ABA",
            ]),
    )?;
    assert!(create.status.success());

    let listed = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args(["--json", "workbench", "challenges", "--limit", "10"]),
    )?;
    assert!(listed.status.success());
    assert!(
        !String::from_utf8_lossy(&listed.stdout).contains("WETTERVORHERSAGE"),
        "public challenge list leaked withheld plaintext"
    );

    let attempt = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "workbench",
                "attempt",
                "ch-cli",
                "att-cli",
                "--budget",
                "200",
            ]),
    )?;
    assert!(attempt.status.success());

    let reveal = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args(["--json", "workbench", "reveal", "ch-cli", "att-cli"]),
    )?;
    assert!(reveal.status.success());
    let rev_doc: serde_json::Value = serde_json::from_slice(&reveal.stdout)?;
    assert_eq!(rev_doc["workbench"]["reveal"]["plaintext_matched"], true);
    Ok(())
}

#[test]
fn workbench_cli_roundtrip() -> TestResult {
    let dir = tempfile::tempdir()?;
    let lib_dir = dir.path().join("lib");
    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&lib_dir)
                .args(["library", "init"]),
        )?
        .status
        .success()
    );

    for args in [
        vec!["--json", "workbench", "lessons"],
        vec!["--json", "workbench", "guidance"],
        vec![
            "--json",
            "workbench",
            "set-guidance",
            "DE",
            "--region",
            "BW",
        ],
        vec![
            "--json",
            "workbench",
            "morse-encode",
            "CQ DE SIGY",
            "--wpm",
            "20",
        ],
        vec![
            "--json",
            "workbench",
            "morse-decode",
            "--events",
            "m:180,g:60,m:60,g:60,m:180,g:60,m:60",
            "--wpm",
            "20",
        ],
        vec![
            "--json",
            "workbench",
            "enigma-trace",
            "AAAAAA",
            "--variant",
            "enigma_i",
            "--reflector",
            "ukw_b",
            "--rotors",
            "III,II,I",
            "--rings",
            "AAA",
            "--window",
            "ADO",
        ],
    ] {
        let out = common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&lib_dir)
                .args(args),
        )?;
        assert!(out.status.success());
    }

    run_workbench_challenge_cli(&lib_dir)
}

fn verify_crypto_pqc_cli(lib_dir: &std::path::Path) -> TestResult {
    let kem = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "crypto",
                "keygen",
                "k-hyb",
                "--profile",
                "x25519-ml-kem-768-hkdf-sha256-aes-256-gcm-siv",
            ]),
    )?;
    assert!(kem.status.success());

    let kem_seal = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "crypto",
                "kem-seal",
                "env-hyb",
                "--key",
                "k-hyb",
                "--aad",
                "hyb",
                "--text",
                "secret pq payload",
            ]),
    )?;
    assert!(kem_seal.status.success());

    let open_ok = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args(["--json", "crypto", "open", "env-hyb"]),
    )?;
    assert!(open_ok.status.success());
    let open_doc: serde_json::Value = serde_json::from_slice(&open_ok.stdout)?;
    assert_eq!(
        open_doc["crypto"]["opened"]["plaintext_utf8"],
        "secret pq payload"
    );

    let open_bad = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args(["--json", "crypto", "open", "env-hyb", "--aad", "wrong"]),
    )?;
    assert!(!open_bad.status.success());

    verify_crypto_sign_cli(lib_dir)
}

fn verify_crypto_sign_cli(lib_dir: &std::path::Path) -> TestResult {
    let dsa = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "crypto",
                "keygen",
                "k-dsa",
                "--profile",
                "ml-dsa-65",
            ]),
    )?;
    assert!(dsa.status.success());
    let signed = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args(["--json", "crypto", "sign", "k-dsa", "--text", "signed note"]),
    )?;
    assert!(signed.status.success());
    let sign_doc: serde_json::Value = serde_json::from_slice(&signed.stdout)?;
    let sig_hex = sign_doc["crypto"]["signed"]["signature_hex"]
        .as_str()
        .ok_or("signature_hex missing")?;

    let ver_ok = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "crypto",
                "verify",
                "k-dsa",
                "--sig-hex",
                sig_hex,
                "--text",
                "signed note",
            ]),
    )?;
    assert!(ver_ok.status.success());
    Ok(())
}

#[test]
fn crypto_cli_roundtrip() -> TestResult {
    let dir = tempfile::tempdir()?;
    let lib_dir = dir.path().join("lib");
    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&lib_dir)
                .args(["library", "init"]),
        )?
        .status
        .success()
    );

    let seal_help = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy")).args(["crypto", "seal", "--help"]),
    )?;
    let help_txt = String::from_utf8_lossy(&seal_help.stdout);
    assert!(!help_txt.contains("secret-key") && !help_txt.contains("private-key"));

    let bad_hqc = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "crypto",
                "keygen",
                "bad",
                "--profile",
                "hqc-draft",
            ]),
    )?;
    assert!(!bad_hqc.status.success());

    for args in [
        vec!["--json", "crypto", "profiles"],
        vec![
            "--json",
            "crypto",
            "keygen",
            "k-siv",
            "--profile",
            "aes-256-gcm-siv",
        ],
        vec!["--json", "crypto", "keys", "--limit", "10"],
        vec![
            "--json",
            "crypto",
            "seal",
            "env-1",
            "--key",
            "k-siv",
            "--aad",
            "stage12",
            "--text",
            "hello pqc",
        ],
        vec!["--json", "crypto", "open", "env-1"],
    ] {
        let out = common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&lib_dir)
                .args(args),
        )?;
        assert!(out.status.success());
    }

    verify_crypto_pqc_cli(&lib_dir)
}

fn run_place_anomaly_cli_checks(lib_dir: &std::path::Path) -> TestResult {
    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(lib_dir)
                .args(["--json", "anomaly", "enable"]),
        )?
        .status
        .success()
    );
    let place_anom = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "anomaly",
                "evaluate-place",
                "--place",
                "EG",
                "--keyword",
                "reservoir",
                "--min-count",
                "2",
            ]),
    )?;
    assert!(place_anom.status.success());

    let bad_min = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(lib_dir)
            .args([
                "--json",
                "anomaly",
                "evaluate-place",
                "--place",
                "EG",
                "--keyword",
                "reservoir",
                "--min-count",
                "1",
            ]),
    )?;
    assert!(!bad_min.status.success());
    Ok(())
}

#[test]
fn news_geotag_corroborate_and_place_anomaly_cli_roundtrip() -> TestResult {
    let dir = tempfile::tempdir()?;
    let lib_dir = dir.path().join("lib");
    assert!(
        common::output(
            Command::new(env!("CARGO_BIN_EXE_sigy"))
                .arg("--data-dir")
                .arg(&lib_dir)
                .args(["library", "init"]),
        )?
        .status
        .success()
    );

    let add = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "news",
                "add",
                "egypt-post",
                "--name",
                "Egypt Post",
                "--mode",
                "feed",
                "--feed-url",
                "https://egypt.invalid/rss.xml",
                "--origin",
                "https://egypt.invalid",
                "--country",
                "EG",
            ]),
    )?;
    assert!(add.status.success());

    let corr = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args([
                "--json",
                "news",
                "corroborate",
                "--term",
                "reservoir",
                "--country",
                "EG",
                "--window-hours",
                "24",
            ]),
    )?;
    assert!(corr.status.success());
    let corr_doc: serde_json::Value = serde_json::from_slice(&corr.stdout)?;
    assert_eq!(corr_doc["news"]["corroboration"]["status"], "unresolved");
    assert_eq!(corr_doc["news"]["corroboration"]["independence"], "unknown");

    let missing_geo = common::output(
        Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(&lib_dir)
            .args(["--json", "news", "geo", "egypt-post", "absent-item"]),
    )?;
    assert!(!missing_geo.status.success());

    run_place_anomaly_cli_checks(&lib_dir)
}
