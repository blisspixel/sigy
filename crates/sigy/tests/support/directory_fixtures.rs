use super::{RunningChild, TestResult, invoke, success};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct DirectoryServer {
    origin: String,
    hits: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<std::io::Result<()>>>,
}

impl DirectoryServer {
    fn start(response: Vec<u8>, delay: Duration) -> std::io::Result<Self> {
        Self::sequence(vec![response], delay)
    }

    fn sequence(responses: Vec<Vec<u8>>, delay: Duration) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let origin = format!("http://fixture.invalid:{}", listener.local_addr()?.port());
        let stop = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(AtomicUsize::new(0));
        let connections = Arc::new(AtomicUsize::new(0));
        let cancelled = stop.clone();
        let counter = hits.clone();
        let counter_all = connections.clone();
        let worker = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !cancelled.load(Ordering::Relaxed) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        counter_all.fetch_add(1, Ordering::Relaxed);
                        socket.set_nonblocking(false)?;
                        socket.set_read_timeout(Some(Duration::from_secs(15)))?;
                        socket.set_write_timeout(Some(Duration::from_secs(15)))?;
                        let mut bytes = Vec::new();
                        while bytes.len() < 4096 && !bytes.ends_with(b"\r\n\r\n") {
                            let mut byte = [0];
                            if socket.read_exact(&mut byte).is_err() {
                                break;
                            }
                            bytes.push(byte[0]);
                        }
                        let expected = b"name=Qu%C3%A9bec&hidebroken=";
                        let matches = bytes.starts_with(b"GET /json/stations/search?")
                            && bytes
                                .windows(expected.len())
                                .any(|window| window == expected);
                        if !matches {
                            let _ = socket.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                            continue;
                        }
                        let attempt = counter.fetch_add(1, Ordering::Relaxed);
                        thread::sleep(delay);
                        // A killed client can close the fixture before the response.
                        if let Some(response) = responses.get(attempt).or_else(|| responses.last())
                        {
                            let _ = socket.write_all(response);
                        }
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                        ) =>
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        });
        Ok(Self {
            origin,
            hits,
            connections,
            stop,
            worker: Some(worker),
        })
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::Relaxed)
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::Relaxed)
    }

    fn request<'a>(&'a self, id: &'a str) -> Vec<&'a str> {
        vec![
            "radio",
            "refresh",
            id,
            "--mirror",
            &self.origin,
            "--pin-address",
            "127.0.0.1",
            "--name",
            "Québec",
        ]
    }
}

impl Drop for DirectoryServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn response() -> Vec<u8> {
    let body = serde_json::json!([{"stationuuid":"12345678-1234-1234-1234-123456789abc", "name":"Radio Québec", "url":"https://stream.example/audio", "countrycode":"CA", "language":"french,english", "tags":"news", "lastcheckok":1}]).to_string();
    format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes()
}

#[test]
fn random_explore_uses_cached_coordinates_without_directory_or_stream_contact() -> TestResult {
    let directory = tempfile::tempdir()?;
    let stream = DirectoryServer::start(Vec::new(), Duration::ZERO)?;
    let body = serde_json::json!([{
        "stationuuid":"12345678-1234-1234-1234-123456789abc", "name":"Radio Québec",
        "url":format!("{}/audio", stream.origin),
        "countrycode":"CA", "language":"french", "tags":"news", "lastcheckok":1,
        "geo_lat":45.5, "geo_long":-73.6
    }])
    .to_string();
    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes();
    let fixture = DirectoryServer::start(response, Duration::ZERO)?;
    success(directory.path(), &["library", "init"])?;
    let mut service = RunningChild::start(directory.path())?;
    success(directory.path(), &fixture.request("random-fixture"))?;
    assert_eq!(
        wait_refresh(directory.path(), "random-fixture")?["directory_refresh"]["accepted"],
        1
    );
    let id = "12345678-1234-1234-1234-123456789abc";
    success(directory.path(), &["radio", "favorite", id])?;
    for _ in 0..3 {
        let picked = success(
            directory.path(),
            &[
                "explore",
                "--country",
                "Canada",
                "--name",
                "QUÉBEC",
                "--language",
                "FRENCH",
                "--tag",
                "news",
                "--favorites",
                "--healthy",
            ],
        )?;
        assert_eq!(picked["random_station"]["station"]["id"], id);
        assert_eq!(picked["random_station"]["eligible_count"], 1);
        assert_eq!(picked["random_station"]["favorite"], true);
        assert!(
            picked["source_page"].is_null()
                && picked["listen"].is_null()
                && picked["directory_refresh"].is_null()
        );
    }
    success(directory.path(), &["service", "stop"])?;
    service.wait()?;
    let offline = success(directory.path(), &["explore", "--country", "US"])?;
    assert_eq!(offline["random_station"]["eligible_count"], 0);
    assert!(offline["random_station"]["station"].is_null());
    assert_eq!(fixture.connections(), 1);
    assert_eq!(stream.connections(), 0);
    Ok(())
}

fn wait_refresh(
    directory: &std::path::Path,
    id: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let value = success(directory, &["radio", "refresh-status", id])?;
        if value["directory_refresh"]["state"] != "running" {
            return Ok(value);
        }
        assert!(Instant::now() < deadline, "refresh deadline");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn directory_jobs_cache_unicode_and_register_without_tuning() -> TestResult {
    let directory = tempfile::tempdir()?;
    let fixture = DirectoryServer::start(response(), Duration::from_millis(250))?;
    success(directory.path(), &["library", "init"])?;
    let mut service = RunningChild::start(directory.path())?;
    success(directory.path(), &fixture.request("one"))?;
    let completed = wait_refresh(directory.path(), "one")?;
    assert_eq!(
        completed["directory_refresh"]["state"], "completed",
        "{completed}"
    );
    assert_eq!(completed["directory_refresh"]["accepted"], 1);
    let found = success(
        directory.path(),
        &[
            "radio",
            "search",
            "--name",
            "QUÉBEC",
            "--language",
            "french",
            "--country",
            "ca",
            "--tag",
            "news",
        ],
    )?;
    let id = found["station_page"]["entries"][0]["id"]
        .as_str()
        .ok_or("station missing")?;
    assert_eq!(found["station_page"]["favorite_ids"], serde_json::json!([]));
    let saved = success(directory.path(), &["radio", "favorite", id])?;
    assert_eq!(saved["directory"]["favorite_stations"], 1);
    assert_eq!(
        saved["station_page"]["favorite_ids"],
        serde_json::json!([id])
    );
    assert!(saved["source_page"].is_null());
    let displayed = super::common::output(
        std::process::Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory.path())
            .args(["radio", "show", id]),
    )?;
    assert!(displayed.status.success());
    let displayed = String::from_utf8(displayed.stdout)?;
    assert!(displayed.contains("Radio Québec [favorite]"));
    assert!(displayed.contains("Favorites: 1"));
    println!("{displayed}");
    let favorites = success(
        directory.path(),
        &["radio", "search", "--favorites", "--name", "QUÉBEC"],
    )?;
    assert_eq!(favorites["station_page"]["entries"][0]["id"], id);
    let source = success(
        directory.path(),
        &[
            "radio",
            "add",
            id,
            "--revision",
            "radio:v1",
            "--redirects",
            "public",
        ],
    )?;
    assert_eq!(
        source["source_page"]["entries"][0]["origin"],
        "https://stream.example"
    );
    assert_eq!(source["captures"]["active"], 0);
    assert_eq!(source["source_page"]["entries"][0]["redirects"], "public");
    success(directory.path(), &fixture.request("one"))?;
    assert_eq!(fixture.hits.load(Ordering::Relaxed), 1);
    success(directory.path(), &["service", "stop"])?;
    service.wait()?;
    let cached = success(directory.path(), &["radio", "search", "--name", "québec"])?;
    assert_eq!(cached["station_page"]["entries"][0]["name"], "Radio Québec");
    assert_eq!(
        cached["station_page"]["favorite_ids"],
        serde_json::json!([id])
    );
    // Exercise the same mutation with the controller stopped, then reopen it.
    let removed = success(directory.path(), &["radio", "unfavorite", id])?;
    assert_eq!(removed["directory"]["favorite_stations"], 0);
    assert_eq!(
        removed["station_page"]["favorite_ids"],
        serde_json::json!([])
    );
    let mut reopened = RunningChild::start(directory.path())?;
    let empty = success(directory.path(), &["radio", "search", "--favorites"])?;
    assert_eq!(empty["station_page"]["entries"], serde_json::json!([]));
    assert_eq!(empty["directory"]["cached_stations"], 1);
    let retained = success(directory.path(), &["source", "show", "radio:v1"])?;
    assert_eq!(
        retained["source_page"]["entries"][0]["origin"],
        "https://stream.example"
    );
    success(directory.path(), &["service", "stop"])?;
    reopened.wait()?;
    assert_eq!(fixture.hits.load(Ordering::Relaxed), 1);
    Ok(())
}

#[test]
fn refresh_retries_transient_failures_inside_one_id_and_reports_exhaustion() -> TestResult {
    let directory = tempfile::tempdir()?;
    let unavailable =
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_vec();
    let fixture = DirectoryServer::sequence(
        vec![unavailable.clone(), unavailable, response()],
        Duration::ZERO,
    )?;
    success(directory.path(), &["library", "init"])?;
    let mut service = RunningChild::start(directory.path())?;
    let mut args = fixture.request("retry");
    args.push("--wait");
    let completed = success(directory.path(), &args)?;
    assert_eq!(completed["directory_refresh"]["state"], "completed");
    assert_eq!(fixture.hits(), 3);
    success(directory.path(), &args)?;
    assert_eq!(fixture.hits(), 3, "exact replay must not retry again");
    let failing = DirectoryServer::start(
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_vec(),
        Duration::ZERO,
    )?;
    success(directory.path(), &failing.request("exhausted"))?;
    let failed = wait_refresh(directory.path(), "exhausted")?;
    assert_eq!(failed["directory_refresh"]["state"], "failed");
    let reason = failed["directory_refresh"]["failure"]
        .as_str()
        .ok_or("reason missing")?;
    assert!(reason.contains("fixture.invalid"), "{reason}");
    assert!(
        reason.contains("after 3 attempt(s): upstream HTTP server failure"),
        "{reason}"
    );
    assert_eq!(failing.hits(), 3);
    assert_eq!(
        failed["directory"]["cached_stations"], 1,
        "old cache survives"
    );
    success(directory.path(), &["service", "stop"])?;
    service.wait()
}

#[test]
fn automatic_refresh_ids_wait_and_filter_preserving_hints_are_usable() -> TestResult {
    let directory = tempfile::tempdir()?;
    success(directory.path(), &["library", "init"])?;
    let output = super::common::output(
        std::process::Command::new(env!("CARGO_BIN_EXE_sigy"))
            .arg("--data-dir")
            .arg(directory.path())
            .args([
                "radio",
                "search",
                "Québec",
                "--country",
                "Canada",
                "--tag",
                "news",
                "--healthy",
                "--order",
                "name",
            ]),
    )?;
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout)?;
    assert!(text.contains("radio search --name 'Québec' --country 'CA' --tag 'news' --healthy --order name --fetch"), "{text}");
    let fixture = DirectoryServer::start(response(), Duration::from_millis(100))?;
    let mut service = RunningChild::start(directory.path())?;
    let refreshed = success(
        directory.path(),
        &[
            "radio",
            "refresh",
            "--name",
            "Québec",
            "--mirror",
            &fixture.origin,
            "--pin-address",
            "127.0.0.1",
            "--wait",
        ],
    )?;
    assert_eq!(refreshed["directory_refresh"]["state"], "completed");
    assert!(
        refreshed["directory_refresh"]["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("radio-"))
    );
    let found = success(directory.path(), &["radio", "search", "QUÉBEC"])?;
    assert_eq!(found["station_page"]["entries"][0]["name"], "Radio Québec");
    assert_eq!(fixture.hits(), 1);
    success(directory.path(), &["service", "stop"])?;
    service.wait()
}

#[cfg(windows)]
#[test]
fn panel_admits_a_registered_favorite_beyond_the_first_page_without_private_contact() -> TestResult
{
    let directory = tempfile::tempdir()?;
    let forbidden = DirectoryServer::start(Vec::new(), Duration::ZERO)?;
    let stream_url = forbidden.origin.replace("fixture.invalid", "localhost");
    let fixture = favorite_page(&stream_url)?;
    success(directory.path(), &["library", "init"])?;
    let mut service = RunningChild::start(directory.path())?;
    success(directory.path(), &fixture.request("favorites"))?;
    wait_refresh(directory.path(), "favorites")?;
    // Quick listening refuses missing decoder configuration before auto-registration.
    let absent = invoke(
        directory.path(),
        &[
            "play",
            "00000000-0000-0000-0000-000000000019",
            "--destination",
            "null",
        ],
    )?;
    assert!(!absent.status.success());
    assert!(String::from_utf8_lossy(&absent.stderr).contains("no decoder is configured"));
    let untouched = success(
        directory.path(),
        &["radio", "linked", "00000000-0000-0000-0000-000000000019"],
    )?;
    assert_eq!(
        untouched["linked_station_context"]["sources"],
        serde_json::json!([])
    );
    success(
        directory.path(),
        &["dvr", "configure", "--decoder", env!("CARGO_BIN_EXE_sigy")],
    )?;
    let quick = invoke(
        directory.path(),
        &[
            "play",
            "00000000-0000-0000-0000-000000000019",
            "--destination",
            "null",
        ],
    )?;
    assert!(!quick.status.success());
    let diagnostic = String::from_utf8(quick.stderr)?;
    assert!(diagnostic.contains("--data-dir"), "{diagnostic}");
    assert!(
        diagnostic.contains("Registered audio revision station-"),
        "{diagnostic}"
    );
    assert!(
        diagnostic.contains("connection or response headers"),
        "{diagnostic}"
    );
    let quick_hint: serde_json::Value =
        serde_json::from_slice(&std::fs::read(directory.path().join("panel-session.json"))?)?;
    assert!(
        quick_hint["listen_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("play-"))
    );
    assert_eq!(quick_hint["state"], "failed");
    for number in 1..=20 {
        let id = format!("00000000-0000-0000-0000-{number:012}");
        success(directory.path(), &["radio", "favorite", &id])?;
    }
    let id = "00000000-0000-0000-0000-000000000020";
    success(
        directory.path(),
        &["radio", "add", id, "--revision", "favorite:v1"],
    )?;
    check_closed_player(directory.path())?;
    let played = invoke(
        directory.path(),
        &[
            "panel",
            "play",
            id,
            "--id",
            "favorite-listen",
            "--destination",
            "null",
        ],
    )?;
    assert!(!played.status.success());
    let error = String::from_utf8(played.stderr)?;
    assert!(error.contains("connection or response headers"), "{error}");
    let receipt = success(directory.path(), &["listen", "status", "favorite-listen"])?;
    assert_eq!(receipt["listen"]["source_revision"], "favorite:v1");
    assert_eq!(receipt["listen"]["state"], "failed");
    let hint: serde_json::Value =
        serde_json::from_slice(&std::fs::read(directory.path().join("panel-session.json"))?)?;
    assert_eq!(hint["state"], "failed");
    assert_eq!(fixture.hits(), 1, "play never refreshes the directory");
    assert_eq!(
        forbidden.connections(),
        0,
        "private stream is never contacted"
    );
    success(directory.path(), &["service", "stop"])?;
    service.wait()
}

#[cfg(windows)]
fn check_closed_player(path: &std::path::Path) -> TestResult {
    let cancelled = invoke(
        path,
        &[
            "listen",
            "source",
            "closed-player",
            "--revision",
            "favorite:v1",
            "--destination",
            "null",
            "--cancel-on-stdin",
        ],
    )?;
    assert!(!cancelled.status.success());
    let diagnostic = String::from_utf8(cancelled.stderr)?;
    assert!(
        diagnostic.contains("stdin is already closed"),
        "{diagnostic}"
    );
    Ok(())
}

#[cfg(windows)]
fn favorite_page(stream_url: &str) -> std::io::Result<DirectoryServer> {
    let stations = (1..=20)
        .map(|number| {
            serde_json::json!({
                "stationuuid": format!("00000000-0000-0000-0000-{number:012}"),
                "name": format!("Radio Québec {number:02}"),
                "url": format!("{stream_url}/audio"), "countrycode":"CA", "tags":"news",
            })
        })
        .collect::<Vec<_>>();
    let body = serde_json::to_vec(&stations)?;
    let mut bytes = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
    bytes.extend(body);
    DirectoryServer::start(bytes, Duration::ZERO)
}

#[test]
fn killed_directory_refresh_is_interrupted_and_never_replayed() -> TestResult {
    let directory = tempfile::tempdir()?;
    let fixture = DirectoryServer::start(response(), Duration::from_secs(2))?;
    success(directory.path(), &["library", "init"])?;
    let mut service = RunningChild::start(directory.path())?;
    success(directory.path(), &fixture.request("one"))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while fixture.hits.load(Ordering::Relaxed) == 0 {
        if Instant::now() >= deadline {
            let status = success(directory.path(), &["radio", "refresh-status", "one"])?;
            panic!("directory fixture was not contacted: {status}");
        }
        thread::sleep(Duration::from_millis(20));
    }
    service.kill()?;
    service.0.wait()?;
    let mut recovered = RunningChild::start(directory.path())?;
    let replay = success(directory.path(), &fixture.request("one"))?;
    assert_eq!(replay["directory_refresh"]["state"], "interrupted");
    assert_eq!(replay["directory"]["cached_stations"], 0);
    assert_eq!(fixture.hits.load(Ordering::Relaxed), 1);
    success(directory.path(), &["service", "stop"])?;
    recovered.wait()?;
    Ok(())
}

#[test]
fn oversized_directory_response_fails_without_cache_changes() -> TestResult {
    let directory = tempfile::tempdir()?;
    let fixture = DirectoryServer::start(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2097153\r\n\r\n"
            .to_vec(),
        Duration::ZERO,
    )?;
    success(directory.path(), &["library", "init"])?;
    assert!(
        !invoke(directory.path(), &fixture.request("offline"))?
            .status
            .success()
    );
    let mut service = RunningChild::start(directory.path())?;
    success(directory.path(), &fixture.request("one"))?;
    let failed = wait_refresh(directory.path(), "one")?;
    assert_eq!(failed["directory_refresh"]["state"], "failed");
    assert_eq!(failed["directory"]["cached_stations"], 0);
    assert_eq!(fixture.hits.load(Ordering::Relaxed), 1);
    success(directory.path(), &["service", "stop"])?;
    service.wait()?;
    Ok(())
}

/// The service acknowledgement uses an eight-second document deadline.
/// A two-second socket bound expired once while the host was saturated,
/// before that client finished a request it was still allowed to send.
const CLICK_SOCKET_TIMEOUT: Duration = Duration::from_secs(8);

struct ClickServer {
    origin: String,
    paths: Arc<std::sync::Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<std::io::Result<()>>>,
}

impl ClickServer {
    fn start(station_id: &str) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let origin = format!("http://fixture.invalid:{port}");
        let stop = Arc::new(AtomicBool::new(false));
        let paths = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cancelled = stop.clone();
        let recorded = paths.clone();
        let station = station_id.to_owned();
        let worker = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !cancelled.load(Ordering::Relaxed) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        socket.set_nonblocking(false)?;
                        socket.set_read_timeout(Some(CLICK_SOCKET_TIMEOUT))?;
                        socket.set_write_timeout(Some(CLICK_SOCKET_TIMEOUT))?;
                        let mut bytes = Vec::new();
                        while bytes.len() < 4096 && !bytes.ends_with(b"\r\n\r\n") {
                            let mut byte = [0];
                            socket.read_exact(&mut byte)?;
                            bytes.push(byte[0]);
                        }
                        let request = String::from_utf8_lossy(&bytes);
                        let path = request.split_whitespace().nth(1).unwrap_or("").to_owned();
                        if let Ok(mut paths) = recorded.lock() {
                            paths.push(path);
                        }
                        let body = format!(
                            r#"{{"ok":"true","message":"retrieved station url","stationuuid":"{station}","name":"Radio","url":"http://127.0.0.1:{port}/secret-stream"}}"#
                        );
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(response.as_bytes());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        });
        Ok(Self {
            origin,
            paths,
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for ClickServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn wait_click(
    directory: &std::path::Path,
    id: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let value = success(directory, &["radio", "click-status", id])?;
        if value["directory_click"]["state"] != "running" {
            return Ok(value);
        }
        assert!(Instant::now() < deadline, "click deadline");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn explicit_click_is_one_request_and_discards_the_stream_url() -> TestResult {
    const STATION: &str = "12345678-1234-1234-1234-123456789abc";
    let directory = tempfile::tempdir()?;
    let catalog = DirectoryServer::start(response(), Duration::ZERO)?;
    success(directory.path(), &["library", "init"])?;
    let mut service = RunningChild::start(directory.path())?;
    success(directory.path(), &catalog.request("cache"))?;
    let cached = wait_refresh(directory.path(), "cache")?;
    assert_eq!(
        cached["directory_refresh"]["state"], "completed",
        "{cached}"
    );
    success(directory.path(), &["radio", "search", "--name", "Québec"])?;
    success(directory.path(), &["radio", "show", STATION])?;
    success(directory.path(), &["radio", "favorite", STATION])?;
    assert_eq!(catalog.hits.load(Ordering::Relaxed), 1);
    let clicks = ClickServer::start(STATION)?;
    let command = [
        "radio",
        "click",
        "heard",
        "--station",
        STATION,
        "--mirror",
        clicks.origin.as_str(),
        "--pin-address",
        "127.0.0.1",
    ];
    success(directory.path(), &command)?;
    let clicked = wait_click(directory.path(), "heard")?;
    // Check the two-second floor after completion, before launching the replay CLI.
    let early = invoke(
        directory.path(),
        &[
            "radio",
            "click",
            "again",
            "--station",
            STATION,
            "--mirror",
            &clicks.origin,
            "--pin-address",
            "127.0.0.1",
        ],
    )?;
    assert!(!early.status.success());
    success(directory.path(), &command)?;
    assert_eq!(clicked["directory_click"]["state"], "completed");
    assert_eq!(clicked["directory_click"]["acknowledged"], true);
    assert_eq!(clicked["directory_click"]["station_id"], STATION);
    let rendered = clicked.to_string();
    assert!(!rendered.contains("secret-stream"));
    assert!(!rendered.contains("/json/vote/"));
    let paths = clicks.paths.lock().map_err(|_| "click paths")?.clone();
    assert_eq!(paths, vec![format!("/json/url/{STATION}")]);
    assert_eq!(clicks.paths.lock().map_err(|_| "click paths")?.len(), 1);
    success(directory.path(), &["service", "stop"])?;
    service.wait()?;
    Ok(())
}

#[test]
fn saved_policy_does_not_run_because_a_client_is_connected() -> TestResult {
    let directory = tempfile::tempdir()?;
    let fixture = DirectoryServer::start(response(), Duration::from_millis(20))?;
    success(directory.path(), &["library", "init"])?;
    let mut service = RunningChild::start(directory.path())?;
    let created = success(
        directory.path(),
        &[
            "radio",
            "policy",
            "set",
            "french",
            "--mirror",
            &fixture.origin,
            "--pin-address",
            "127.0.0.1",
            "--name",
            "Québec",
            "--every-hours",
            "1",
            "--limit",
            "10",
        ],
    )?;
    assert_eq!(created["directory_policy"]["disposition"], "created");
    let status = success(directory.path(), &["radio", "status"])?;
    assert!(status["directory_refresh"].is_null(), "{status}");
    success(directory.path(), &["radio", "search", "--name", "Québec"])?;
    assert_eq!(fixture.connections(), 0);
    success(directory.path(), &["service", "stop"])?;
    service.wait()?;
    shift_policy(directory.path())?;
    let mut service = RunningChild::start(directory.path())?;
    wait_policy(directory.path())?;
    assert_eq!(fixture.connections(), 1);
    assert_eq!(fixture.hits(), 1);
    let found = success(directory.path(), &["radio", "search", "--name", "Québec"])?;
    let id = found["station_page"]["entries"][0]["id"]
        .as_str()
        .ok_or("cached station missing")?;
    success(directory.path(), &["radio", "favorite", id])?;
    success(directory.path(), &["service", "stop"])?;
    service.wait()?;
    let mut service = RunningChild::start(directory.path())?;
    thread::sleep(Duration::from_millis(400));
    let favorites = success(directory.path(), &["radio", "search", "--favorites"])?;
    let entries = favorites["station_page"]["entries"]
        .as_array()
        .ok_or("favorites missing")?;
    assert_eq!(entries.len(), 1);
    assert_eq!(fixture.connections(), 1);
    assert_eq!(fixture.hits(), 1);
    success(directory.path(), &["service", "stop"])?;
    service.wait()?;
    Ok(())
}

fn shift_policy(directory: &std::path::Path) -> TestResult {
    let connection = rusqlite::Connection::open(directory.join("catalog.sqlite3"))?;
    let request: String = connection.query_row(
        "SELECT request_json FROM directory_refresh_policies WHERE id = 'french'",
        [],
        |row| row.get(0),
    )?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis();
    let started = i64::try_from(now_ms)? - 3_600_000;
    let removed = connection.execute(
        "DELETE FROM directory_refresh_policies WHERE id = 'french'",
        [],
    )?;
    assert_eq!(removed, 1);
    connection.execute(
        "INSERT INTO directory_refresh_policies(id, request_json, interval_ms, revision, created_ms, updated_ms) VALUES ('french', ?1, 3600000, 1, ?2, ?2)",
        rusqlite::params![request, started],
    )?;
    Ok(())
}

fn wait_policy(directory: &std::path::Path) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let value = success(directory, &["radio", "policy", "show", "french"])?;
        let state = value["directory_policy"]["policies"][0]["last_refresh"]["state"].as_str();
        if state == Some("completed") {
            return Ok(());
        }
        assert!(
            state != Some("failed") && state != Some("interrupted"),
            "{value}"
        );
        assert!(Instant::now() < deadline, "policy refresh deadline");
        thread::sleep(Duration::from_millis(20));
    }
}
