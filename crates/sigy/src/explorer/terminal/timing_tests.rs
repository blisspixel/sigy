//! Scripted key-to-frame timing harness for EX-02C over the production `run_loop`.
//!
//! Measures in-process event-loop, state-transition, Ratatui render, and non-blocking
//! IPC-dispatch latency under a real five-second withheld status exchange and a live
//! service with cached stations and scheduled capture state. This does not measure OS
//! PTY, terminal emulator compositor, or physical audio-device latency.

use std::{
    collections::VecDeque,
    io,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use ratatui::{Terminal, backend::TestBackend};
use sigy_service::{
    control::{self, DirectoryOperation, Operation, Snapshot},
    discovery::RefreshRequest,
    library::Library,
    sources::{HttpSource, NetworkScope},
    storage::captures::CapturePlan,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
};

use super::{Driver, LoopContext, plain, render, run_loop_with_audio};
use crate::explorer::{
    audio::Audio,
    client,
    state::{Explorer, Key, Link, Modes},
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Nearest-rank percentile summary in exact integer microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TimingSummary {
    samples: usize,
    p50_us: u64,
    p95_us: u64,
    max_us: u64,
}

impl TimingSummary {
    fn from_samples(raw: &[u64]) -> Result<Self, &'static str> {
        if raw.is_empty() {
            return Err("timing harness recorded zero samples");
        }
        let mut sorted = raw.to_vec();
        sorted.sort_unstable();
        let count = sorted.len();
        let idx50 = (50 * count).div_ceil(100).saturating_sub(1);
        let idx95 = (95 * count).div_ceil(100).saturating_sub(1);
        Ok(Self {
            samples: count,
            p50_us: sorted[idx50],
            p95_us: sorted[idx95],
            max_us: sorted[count - 1],
        })
    }
}

enum ScriptStep {
    Input(Key),
    Idle,
    Quit,
}

struct ScriptedDriver {
    terminal: Terminal<TestBackend>,
    steps: VecDeque<ScriptStep>,
    pending_input: Option<Instant>,
    samples_us: Vec<u64>,
    draw_count: usize,
    idle_draws: usize,
    in_idle_phase: bool,
}

impl ScriptedDriver {
    fn new(width: u16, height: u16, steps: Vec<ScriptStep>) -> Self {
        let Ok(terminal) = Terminal::new(TestBackend::new(width, height));
        Self {
            terminal,
            steps: VecDeque::from(steps),
            pending_input: None,
            samples_us: Vec::new(),
            draw_count: 0,
            idle_draws: 0,
            in_idle_phase: false,
        }
    }
}

impl Driver for ScriptedDriver {
    fn draw(&mut self, model: &Explorer, capture_text: bool) -> io::Result<String> {
        let mut text = String::new();
        let Ok(_) = self.terminal.draw(|frame| {
            render(frame, model);
            if capture_text {
                text = plain(frame);
            }
        });
        self.draw_count += 1;
        if self.in_idle_phase {
            self.idle_draws += 1;
        }
        if let Some(started) = self.pending_input.take() {
            let elapsed = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            self.samples_us.push(elapsed);
        }
        Ok(text)
    }

    fn poll(&mut self, _timeout: Duration) -> io::Result<Option<Key>> {
        if let Some(started) = self.pending_input.take() {
            // A key that did not dirty the frame still finished its loop turn promptly.
            let elapsed = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            self.samples_us.push(elapsed);
        }
        match self.steps.pop_front() {
            Some(ScriptStep::Input(key)) => {
                self.in_idle_phase = false;
                self.pending_input = Some(Instant::now());
                Ok(Some(key))
            }
            Some(ScriptStep::Idle) => {
                self.in_idle_phase = true;
                Ok(None)
            }
            Some(ScriptStep::Quit) | None => {
                self.in_idle_phase = false;
                Ok(Some(Key::Quit))
            }
        }
    }

    fn size(&mut self) -> io::Result<(u16, u16)> {
        let Ok(size) = self.terminal.size();
        Ok((size.width, size.height))
    }
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
}

fn station_fixture_json() -> TestResult<Vec<u8>> {
    let mut stations = Vec::new();
    for idx in 0..20_u32 {
        let uuid = format!("11111111-1111-4111-8111-{idx:012}");
        stations.push(serde_json::json!({
            "stationuuid": uuid,
            "name": format!("Station {idx:02} 東京 Radio Montréal"),
            "url": format!("https://example.invalid/stream/{idx}"),
            "url_resolved": format!("https://example.invalid/stream/{idx}"),
            "country": if idx % 2 == 0 { "Canada" } else { "Japan" },
            "countrycode": if idx % 2 == 0 { "CA" } else { "JP" },
            "language": if idx % 2 == 0 { "french,english" } else { "japanese" },
            "tags": "news,public",
            "codec": "MP3",
            "bitrate": 128,
            "hls": 0,
            "lastcheckok": 1,
            "geo_lat": 45.5 - f64::from(idx),
            "geo_long": -73.6 + f64::from(idx) * 4.0
        }));
    }
    Ok(serde_json::to_vec(&stations)?)
}

fn serve_directory_once(
    rt: &tokio::runtime::Runtime,
    body: Vec<u8>,
) -> TestResult<(String, tokio::task::JoinHandle<()>)> {
    let listener = rt.block_on(TcpListener::bind("127.0.0.1:0"))?;
    let port = listener.local_addr()?.port();
    let mirror = format!("http://127.0.0.1:{port}");
    let task = rt.spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let mut req = [0_u8; 2048];
            let _ = stream.read(&mut req).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes()).await;
            let _ = stream.write_all(&body).await;
            let _ = stream.shutdown().await;
        }
    });
    Ok((mirror, task))
}

fn seeded_library(directory: &std::path::Path) -> TestResult<Library> {
    let mut library = Library::open(directory, true)?;
    let store = library.store_mut();
    let source = HttpSource::new(
        "Scheduled Capture Source",
        "https://example.invalid/live.aac",
        NetworkScope::PublicInternet {},
    )?;
    store.register_source("capture-src:v1", &source)?;
    let plan = CapturePlan::new("capture-src:v1", 1_700_000_000_000, 2_000_000_000_000, 1024)?;
    store.create_capture("scheduled-cap-1", &plan)?;
    Ok(library)
}

fn wait_for_service(
    rt: &tokio::runtime::Runtime,
    directory: &std::path::Path,
) -> TestResult<Snapshot> {
    let snapshot = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(snap) = control::request(directory, Operation::Status {}).await {
                    break snap;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
    })?;
    Ok(snapshot)
}

fn populate_directory_via_ipc(
    rt: &tokio::runtime::Runtime,
    directory: &std::path::Path,
) -> TestResult {
    let (mirror, server_task) = serve_directory_once(rt, station_fixture_json()?)?;
    let refresh = RefreshRequest {
        filter: sigy_service::discovery::StationFilter::default(),
        limit: 20,
        offset: 0,
        mirror: Some(mirror),
        network: NetworkScope::PinnedAddress {
            address: "127.0.0.1".parse()?,
        },
    };
    rt.block_on(control::request(
        directory,
        Operation::Radio {
            command: DirectoryOperation::Refresh {
                id: "ex02c-refresh".into(),
                request: refresh,
            },
        },
    ))?;
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snap = control::request(
                    directory,
                    Operation::Radio {
                        command: DirectoryOperation::RefreshStatus {
                            id: "ex02c-refresh".into(),
                        },
                    },
                )
                .await;
                if let Ok(snap) = snap
                    && snap
                        .directory_refresh
                        .as_ref()
                        .is_some_and(|view| view.state == "completed")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
    })?;
    server_task.abort();
    Ok(())
}

/// Exactly 100 representative interactive keys across workspaces, filtering,
/// Globe turning, overlays, redraw, and repeated stop commands, followed by quit.
fn scripted_100_inputs() -> Vec<ScriptStep> {
    let cycle: [Key; 20] = [
        Key::Char('1'),
        Key::Down,
        Key::Down,
        Key::Up,
        Key::Char('/'),
        Key::Char('t'),
        Key::Char('o'),
        Key::Backspace,
        Key::Escape,
        Key::Char('7'),
        Key::Left,
        Key::Right,
        Key::Char('2'),
        Key::Char('S'),
        Key::Char('3'),
        Key::Char('6'),
        Key::Char('8'),
        Key::Char('?'),
        Key::Escape,
        Key::Redraw,
    ];
    let mut steps = Vec::with_capacity(101);
    for _ in 0..5 {
        for key in &cycle {
            steps.push(ScriptStep::Input(key.clone()));
        }
    }
    assert_eq!(steps.len(), 100);
    steps.push(ScriptStep::Quit);
    steps
}

fn loaded_explorer(
    rt: &tokio::runtime::Runtime,
    directory: &std::path::Path,
) -> TestResult<Explorer> {
    let now = super::super::now_ms()?;
    let mut model = Explorer::new(Modes::resolve(true, false, false), now);
    model.show_home();
    let desk = rt.block_on(client::load_desk(directory, &model.current_search(), now))?;
    model.apply_desk(desk);
    assert!(matches!(model.link(), Link::Service { .. }));
    assert_eq!(model.rows().len(), 16);
    Ok(model)
}

#[test]
fn scripted_100_inputs_under_withheld_status_and_live_service_meet_ex02c_target() -> TestResult {
    let rt = runtime()?;
    let temporary = tempfile::tempdir()?;
    let directory = temporary.path();
    let library = seeded_library(directory)?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let service = rt.spawn(control::run(library, async {
        let _ = shutdown_rx.await;
    }));
    let _ = wait_for_service(&rt, directory)?;
    populate_directory_via_ipc(&rt, directory)?;
    let before = rt.block_on(control::request(directory, Operation::Status {}))?;
    assert_eq!(before.captures.scheduled, 1);

    // Arm a real five-second withheld status exchange on the live audio observer.
    let (release_status_tx, release_status_rx) = oneshot::channel();
    let mut model = loaded_explorer(&rt, directory)?;
    let mut audio = Audio::default();
    let begun = audio.live_mut().withhold_status_for_test(
        &rt,
        &mut model,
        "withheld-listen-1",
        release_status_rx,
    );
    rt.block_on(begun)?;
    let withheld_guard = rt.spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let _ = release_status_tx.send(());
    });

    let mut driver = ScriptedDriver::new(80, 24, scripted_100_inputs());
    let stop = AtomicBool::new(false);
    let mut playback_unresolved = false;
    let started = Instant::now();
    run_loop_with_audio(
        &mut driver,
        &mut LoopContext {
            runtime: &rt,
            directory,
            model: &mut model,
            inspect: None,
            stop: &stop,
            playback_unresolved: &mut playback_unresolved,
        },
        &mut audio,
    )?;
    let total_elapsed = started.elapsed();

    let summary = TimingSummary::from_samples(&driver.samples_us)?;
    assert_eq!(summary.samples, 100);
    assert!(
        total_elapsed < Duration::from_secs(4),
        "100 scripted inputs + stop + quit waited on the 5s withheld status ({total_elapsed:?})"
    );
    assert!(
        summary.p95_us <= 100_000,
        "EX-02C p95 key-to-frame exceeded 100ms: {summary:?}"
    );
    assert!(
        summary.max_us <= 500_000,
        "EX-02C max key-to-frame exceeded 500ms sanity bound: {summary:?}"
    );
    assert!(
        audio.live_mut().status_pending(),
        "withheld status lane should still be pending when scripted loop finished"
    );
    let generation = audio.live_mut().observation_generation();
    assert!(
        (1..=2).contains(&generation),
        "first stop must dispatch independently and repeated stops must not multiply (generation={generation})"
    );

    // Quit must leave service-owned capture state and budgets untouched.
    let after = rt.block_on(control::request(directory, Operation::Status {}))?;
    assert_eq!(
        serde_json::to_value(&after.captures)?,
        serde_json::to_value(&before.captures)?
    );
    assert_eq!(
        serde_json::to_value(&after.budgets)?,
        serde_json::to_value(&before.budgets)?
    );
    assert_eq!(
        after.provider_dispatch_available,
        before.provider_dispatch_available
    );

    withheld_guard.abort();
    let _ = shutdown_tx.send(());
    rt.block_on(service)??;
    eprintln!(
        "EX-02C 80x24 receipt: samples={} p50={}us p95={}us max={}us total={}ms draws={}",
        summary.samples,
        summary.p50_us,
        summary.p95_us,
        summary.max_us,
        total_elapsed.as_millis(),
        driver.draw_count
    );
    Ok(())
}

#[test]
fn idle_loop_performs_zero_redraws_and_wide_132x40_skips_plain_capture() -> TestResult {
    let rt = runtime()?;
    let temporary = tempfile::tempdir()?;
    let directory = temporary.path();
    let mut model = Explorer::new(Modes::resolve(true, false, false), 1_700_000_000_000);
    model.show_home();
    model.note_link(Link::LocalCatalog);

    // Verify interactive draw skips plain-text extraction while inspect mode captures it.
    let mut driver = ScriptedDriver::new(132, 40, Vec::new());
    let interactive_text = driver.draw(&model, false)?;
    assert_eq!(interactive_text, "");
    let inspect_text = driver.draw(&model, true)?;
    assert!(super::frame_has_labels(&inspect_text), "{inspect_text}");

    // Verify 25 consecutive idle polls trigger zero extra redraws beyond the initial paint.
    let mut idle_steps: Vec<ScriptStep> = (0..25).map(|_| ScriptStep::Idle).collect();
    idle_steps.push(ScriptStep::Quit);
    let mut idle_driver = ScriptedDriver::new(132, 40, idle_steps);
    let stop = AtomicBool::new(false);
    let mut playback_unresolved = false;
    let mut audio = Audio::default();
    run_loop_with_audio(
        &mut idle_driver,
        &mut LoopContext {
            runtime: &rt,
            directory,
            model: &mut model,
            inspect: None,
            stop: &stop,
            playback_unresolved: &mut playback_unresolved,
        },
        &mut audio,
    )?;
    assert_eq!(idle_driver.draw_count, 1);
    assert_eq!(idle_driver.idle_draws, 0);

    // Verify 100 scripted inputs at 132x40 wide layout also stay well under the 100ms p95 target.
    let mut wide_model = Explorer::new(Modes::resolve(true, false, false), 1_700_000_000_000);
    wide_model.note_link(Link::LocalCatalog);
    let mut wide_driver = ScriptedDriver::new(132, 40, scripted_100_inputs());
    let mut wide_audio = Audio::default();
    run_loop_with_audio(
        &mut wide_driver,
        &mut LoopContext {
            runtime: &rt,
            directory,
            model: &mut wide_model,
            inspect: None,
            stop: &stop,
            playback_unresolved: &mut playback_unresolved,
        },
        &mut wide_audio,
    )?;
    let summary = TimingSummary::from_samples(&wide_driver.samples_us)?;
    assert_eq!(summary.samples, 100);
    assert!(
        summary.p95_us <= 100_000,
        "EX-02C 132x40 p95 exceeded 100ms: {summary:?}"
    );
    eprintln!(
        "EX-02C 132x40 receipt: samples={} p50={}us p95={}us max={}us draws={}",
        summary.samples, summary.p50_us, summary.p95_us, summary.max_us, wide_driver.draw_count
    );
    Ok(())
}

#[test]
fn nearest_rank_percentiles_match_hand_computed_values() -> TestResult {
    let ordered: Vec<u64> = (1..=100).collect();
    let summary = TimingSummary::from_samples(&ordered)?;
    assert_eq!(
        summary,
        TimingSummary {
            samples: 100,
            p50_us: 50,
            p95_us: 95,
            max_us: 100,
        }
    );
    assert!(TimingSummary::from_samples(&[]).is_err());
    Ok(())
}
