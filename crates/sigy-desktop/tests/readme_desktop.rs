//! Explicit offline capture of `docs/images/desktop-dark.png` from the native workstation.
//! Run via `cargo readme-desktop` (requires a local windowing session). Skips during default
//! `cargo test` runs when `--ignored` is omitted so headless CI stays fast and deterministic.

use std::{
    collections::HashSet,
    io::Write,
    path::Path,
    process::ExitCode,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use eframe::{NativeOptions, egui};
use flate2::{Compression, write::ZlibEncoder};
use sigy_client::{ClientRole, NetworkScope, RefreshRequest, SigyClient, StationFilter};
use sigy_desktop::{
    DesktopApp,
    state::{ConnectionState, WorkspaceTab},
    theme::ThemeMode,
    ui::render_ui,
};
use sigy_service::{control, library::Library};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
    time::timeout,
};

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const FIXED_CLOCK_UTC_S: i64 = 1_792_598_400; // 2026-10-21 16:00 UTC
const NORTH_COAST_ID: &str = "00000000-0000-4000-8000-000000000001";
const MAX_PNG_BYTES: usize = 2 * 1024 * 1024;

fn main() -> ExitCode {
    if !std::env::args().any(|arg| arg == "--ignored") {
        return ExitCode::SUCCESS;
    }
    match run_capture() {
        Ok(path) => {
            println!("README desktop: {path}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("readme_desktop failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn synthetic_station_json() -> &'static str {
    r#"[
      {"stationuuid":"00000000-0000-4000-8000-000000000001","name":"North Coast","url":"https://stream.example.invalid/north-coast.mp3","countrycode":"FR","state":"Brittany","language":"french,english","languagecodes":"fr,en","tags":"news,maritime,culture","codec":"MP3","bitrate":128,"hls":0,"lastcheckok":1,"geo_lat":48.2,"geo_long":-2.2},
      {"stationuuid":"00000000-0000-4000-8000-000000000002","name":"Ribeira","url":"https://stream.example.invalid/ribeira.mp3","countrycode":"PT","state":"Lisbon","language":"portuguese","languagecodes":"pt","tags":"fado,news","codec":"AAC","bitrate":192,"hls":0,"lastcheckok":1,"geo_lat":38.7,"geo_long":-9.1},
      {"stationuuid":"00000000-0000-4000-8000-000000000003","name":"Kyst","url":"https://stream.example.invalid/kyst.mp3","countrycode":"NO","state":"Vestland","language":"norwegian","languagecodes":"no","tags":"weather,maritime","codec":"OPUS","bitrate":96,"hls":0,"lastcheckok":1,"geo_lat":60.4,"geo_long":5.3},
      {"stationuuid":"00000000-0000-4000-8000-000000000004","name":"Radio Tokyo","url":"https://stream.example.invalid/tokyo.mp3","countrycode":"JP","state":"Tokyo","language":"japanese,english","languagecodes":"ja,en","tags":"public,science","codec":"AAC","bitrate":128,"hls":0,"lastcheckok":1,"geo_lat":35.7,"geo_long":139.7},
      {"stationuuid":"00000000-0000-4000-8000-000000000005","name":"Nile Dispatch","url":"https://stream.example.invalid/nile.mp3","countrycode":"EG","state":"Cairo","language":"arabic,english","languagecodes":"ar,en","tags":"news,regional","codec":"MP3","bitrate":128,"hls":0,"lastcheckok":1,"geo_lat":30.0,"geo_long":31.2},
      {"stationuuid":"00000000-0000-4000-8000-000000000006","name":"Andes FM","url":"https://stream.example.invalid/andes.mp3","countrycode":"CL","state":"Santiago","language":"spanish","languagecodes":"es","tags":"news,folk","codec":"AAC","bitrate":128,"hls":0,"lastcheckok":1,"geo_lat":-33.4,"geo_long":-70.6},
      {"stationuuid":"00000000-0000-4000-8000-000000000007","name":"Reykjavik Harbor","url":"https://stream.example.invalid/harbor.mp3","countrycode":"IS","state":"Capital","language":"icelandic","languagecodes":"is","tags":"maritime,ambient","codec":"OPUS","bitrate":128,"hls":0,"lastcheckok":1,"geo_lat":64.1,"geo_long":-21.9}
    ]"#
}

struct LocalHarness {
    _dir: tempfile::TempDir,
    data_dir: std::path::PathBuf,
    shutdown: Option<oneshot::Sender<()>>,
    join: Option<thread::JoinHandle<()>>,
}

impl LocalHarness {
    fn start() -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let data_dir = dir.path().to_path_buf();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let lib_path = data_dir.clone();
        let join = thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    let _ = ready_tx.send(Err(err.to_string()));
                    return;
                }
            };
            rt.block_on(async move {
                if let Err(err) = run_service_and_seed(&lib_path, shutdown_rx, &ready_tx).await {
                    let _ = ready_tx.send(Err(err.to_string()));
                }
            });
        });
        ready_rx
            .recv_timeout(Duration::from_secs(15))
            .map_err(|err| format!("service harness ready wait: {err}"))?
            .map_err(|err| -> Box<dyn std::error::Error> { err.into() })?;
        Ok(Self {
            _dir: dir,
            data_dir,
            shutdown: Some(shutdown_tx),
            join: Some(join),
        })
    }

    fn stop(mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

async fn run_service_and_seed(
    lib_path: &Path,
    shutdown_rx: oneshot::Receiver<()>,
    ready_tx: &std::sync::mpsc::Sender<Result<(), String>>,
) -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let mirror_task = tokio::spawn(async move {
        let body = synthetic_station_json().as_bytes();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut req_buf = [0_u8; 2048];
            let _ = socket.read(&mut req_buf).await;
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(body).await;
        }
    });

    let library = Library::open(lib_path, true)?;
    let (svc_stop_tx, svc_stop_rx) = oneshot::channel::<()>();
    let svc_task = tokio::spawn(control::run(library, async move {
        let _ = svc_stop_rx.await;
    }));

    wait_service_online(lib_path).await?;
    seed_synthetic_stations(lib_path, port).await?;
    let _ = ready_tx.send(Ok(()));

    let _ = shutdown_rx.await;
    mirror_task.abort();
    let _ = svc_stop_tx.send(());
    let _ = timeout(Duration::from_secs(5), svc_task).await;
    Ok(())
}

async fn wait_service_online(lib_path: &Path) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if control::request(lib_path, control::Operation::Status {})
            .await
            .is_ok()
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Err("service failed to come online".into())
}

async fn seed_synthetic_stations(lib_path: &Path, port: u16) -> TestResult {
    let cli = SigyClient::for_role(lib_path, ClientRole::Cli)?;
    let refresh_id = "desktop-readme-seed";
    cli.refresh_directory(
        refresh_id,
        RefreshRequest {
            filter: StationFilter::default(),
            limit: 16,
            offset: 0,
            mirror: Some(format!("http://127.0.0.1:{port}")),
            network: NetworkScope::PinnedAddress {
                address: "127.0.0.1".parse()?,
            },
        },
    )
    .await?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let status = cli.refresh_directory_status(refresh_id).await?;
        if status.state == "completed" {
            break;
        }
        if status.state == "failed" || Instant::now() >= deadline {
            return Err("directory seed refresh did not complete cleanly".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let _ = cli
        .control_request(control::Operation::Radio {
            command: sigy_service::control::DirectoryOperation::SetFavorite {
                id: NORTH_COAST_ID.to_owned(),
                favorite: true,
            },
        })
        .await?;
    Ok(())
}

mod dvr {
    include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/dvr.rs"));
}

fn news_preview(m: &mut sigy_desktop::state::DesktopModel) {
    use sigy_desktop::signals::{Outlet, Story};
    m.tab = WorkspaceTab::WorldDesk;
    m.connection = ConnectionState::Connected {
        event_cursor: 1,
        event_epoch: None,
        service_pid: None,
        uptime_seconds: None,
    };
    m.utc_unix_seconds = FIXED_CLOCK_UTC_S;
    m.signals.news = true;
    if let Ok(city) = sigy_service::discovery::places::resolve("Nairobi", "KE") {
        for (name, title, summary, age) in [
            (
                "City Notebook",
                "New reading rooms open on Saturday",
                "Three neighbourhood libraries will extend their weekend hours during the school break.",
                7,
            ),
            (
                "The Morning Relay",
                "Nairobi hosts a student radio festival",
                "Local schools will share field recordings in a public listening session.",
                32,
            ),
        ] {
            m.signals.library.outlets.push(Outlet {
                id: name.into(),
                name: name.into(),
                origin: "https://example.invalid".into(),
                area: sigy_client::NewsCoverageArea {
                    country_code: "KE".into(),
                    city: Some(city.name.clone()),
                    lat_e5: Some(city.lat_e5()),
                    lon_e5: Some(city.lon_e5()),
                    radius_km: None,
                    geo_origin: sigy_client::NewsGeoOrigin::SourceDeclared,
                },
                last_refresh_ms: Some((FIXED_CLOCK_UTC_S - age * 60) * 1000),
            });
            m.signals.library.items.push(Story {
                source: name.into(),
                title: title.into(),
                summary: summary.into(),
                fetched_ms: (FIXED_CLOCK_UTC_S - age * 60) * 1000,
                revision: 1,
                url: None,
            });
        }
        m.select_place(Some(city));
        m.status_banner = Some("Offline example   /   Fictional outlets and stories".into());
    }
}

fn reader_preview(m: &mut sigy_desktop::state::DesktopModel) {
    use sigy_client::{
        RecognitionCue, TranscriptCuePage, TranscriptSummary, TranslationPage, TranslationPairView,
    };
    m.tab = WorkspaceTab::Reader;
    m.status_banner = Some("Offline example   /   Fictional broadcast and translation".into());
    m.connection = ConnectionState::Connected {
        event_cursor: 1,
        event_epoch: None,
        service_pid: None,
        uptime_seconds: None,
    };
    m.reader.transcript_id_input = "evening-report".into();
    m.reader.target_input = "en".into();
    let lines = [
        (
            "Les bibliothèques du quartier ouvrent samedi.",
            "The neighbourhood libraries open on Saturday.",
        ),
        (
            "Les portes ouvriront à neuf heures.",
            "Doors will open at nine.",
        ),
        (
            "Les élèves présenteront leurs reportages à midi.",
            "Students will present their reports at noon.",
        ),
        (
            "Vous pourrez écouter les entretiens sur place.",
            "You can listen to the interviews on site.",
        ),
    ];
    let mut cues = Vec::new();
    let mut pairs = Vec::new();
    for (ordinal, (original, english)) in (0_u32..).zip(lines) {
        let start_us = u64::from(ordinal) * 5_000_000;
        let end_us = start_us + 4_500_000;
        cues.push(RecognitionCue {
            ordinal,
            start_us,
            end_us,
            script: original.into(),
        });
        pairs.push(TranslationPairView {
            ordinal,
            start_us,
            end_us,
            original: original.into(),
            state: "translated".into(),
            english: Some(english.into()),
            reason: None,
        });
    }
    m.reader.transcript = Some(TranscriptCuePage {
        transcript: TranscriptSummary {
            id: "evening-report".into(),
            revision: 1,
            analysis_revision: 1,
            recording_id: "harbour-04".into(),
            media_sha256: "a".repeat(64),
            kind: "recognition".into(),
            outcome: "text".into(),
            parent_revision: None,
            profile: "sample".into(),
            profile_sha256: None,
            job_id: None,
            job_generation: None,
            cue_count: 4,
            text_bytes: lines
                .iter()
                .flat_map(|(text, _)| text.bytes())
                .map(|_| 1_u64)
                .sum(),
            created_ms: FIXED_CLOCK_UTC_S * 1000,
            amount_usd: "0.000000".into(),
            wording: "unverified".into(),
        },
        cues,
        coverages: Vec::new(),
        next_after_ordinal: None,
        stale_translation_of: None,
        stale_language_of: None,
    });
    m.reader.translation = Some(TranslationPage {
        transcript_id: "evening-report".into(),
        transcript_revision: 1,
        revision: 1,
        job_id: "tr-1".into(),
        profile: "sample".into(),
        profile_sha256: "b".repeat(64),
        target: "en".into(),
        cue_count: 4,
        translated_count: 4,
        amount_usd: "0.000000".into(),
        created_ms: FIXED_CLOCK_UTC_S * 1000,
        pairs,
        next_after_ordinal: None,
        stale: Some(false),
    });
}

mod example {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/comparison.rs"
    ));
}
fn preview_model(file: &str, mode: ThemeMode) -> Option<sigy_desktop::state::DesktopModel> {
    matches!(
        file,
        "desktop-home.png"
            | "desktop-news.png"
            | "desktop-compare.png"
            | "desktop-finding.png"
            | "desktop-dvr.png"
            | "desktop-reader.png"
            | "desktop-outlets.png"
    )
    .then(|| {
        let mut model =
            sigy_desktop::state::DesktopModel::new("preview".into(), "Local library".into(), mode);
        model.connection = ConnectionState::Disconnected("Library not created".into());
        model.library_presence = sigy_desktop::state::LibraryPresence::Missing;
        if file == "desktop-reader.png" {
            reader_preview(&mut model);
        }
        if file == "desktop-outlets.png" {
            news_preview(&mut model);
            model.display.toggle(&egui::Context::default());
        }
        if matches!(file, "desktop-compare.png" | "desktop-finding.png") {
            news_preview(&mut model);
            model.status_banner =
                Some("Offline example   /   Fictional articles and recordings".into());
            let report = example::report(FIXED_CLOCK_UTC_S);
            let c = &mut model.signals.comparison;
            c.open = true;
            c.term.clone_from(&report.term);
            c.results = if file == "desktop-finding.png" {
                sigy_desktop::signals::compare::Results::Detail(Arc::new(example::finding(
                    FIXED_CLOCK_UTC_S,
                )))
            } else {
                sigy_desktop::signals::compare::Results::Ready(Arc::new(report))
            };
        }
        if file == "desktop-news.png" {
            news_preview(&mut model);
        }
        if file == "desktop-dvr.png" {
            let mut rec = dvr::sample_recording();
            rec.id = "North Coast 04".into();
            rec.source_revision = "Harbour Radio v1".into();
            model.tab = WorkspaceTab::RadioDvr;
            model.connection = ConnectionState::Connected {
                event_cursor: 1,
                event_epoch: None,
                service_pid: None,
                uptime_seconds: None,
            };
            model.select_recording(Some(rec.id.clone()));
            model.recordings.push(rec);
            model.preview_seconds = 5;
            model.select_offset(2_500_000);
        }
        model
    })
}

fn capture_preset(
    capture: &Result<String, std::env::VarError>,
) -> TestResult<(ThemeMode, &'static str)> {
    Ok(match capture.as_deref() {
        Ok("atlas") => (ThemeMode::Dark, "desktop-atlas.png"),
        Ok("land") => (ThemeMode::Dark, "desktop-land.png"),
        Ok("map") => (ThemeMode::Light, "desktop-map.png"),
        Ok("contrast") => (ThemeMode::HighContrastDark, "desktop-contrast.png"),
        Ok("orbit") => (ThemeMode::Dark, "desktop-orbit.png"),
        Ok("display") => (ThemeMode::Dark, "desktop-display.png"),
        Ok("carmine") => (ThemeMode::Light, "desktop-carmine.png"),
        Ok("sienna") => (ThemeMode::Dark, "desktop-sienna.png"),
        Ok("grove") => (ThemeMode::Dark, "desktop-grove.png"),
        Ok("home") => (ThemeMode::Dark, "desktop-home.png"),
        Ok("light") => (ThemeMode::Light, "desktop-light.png"),
        Ok("reader") => (ThemeMode::Dark, "desktop-reader.png"),
        Ok("outlets") => (ThemeMode::Dark, "desktop-outlets.png"),
        Ok("finding") => (ThemeMode::Dark, "desktop-finding.png"),
        Ok("compare") => (ThemeMode::Dark, "desktop-compare.png"),
        Ok("news") => (ThemeMode::Dark, "desktop-news.png"),
        Ok("dvr") => (ThemeMode::Dark, "desktop-dvr.png"),
        Ok("dark") | Err(std::env::VarError::NotPresent) => (ThemeMode::Dark, "desktop-dark.png"),
        _ => {
            return Err(
                "SIGY_DESKTOP_CAPTURE must be atlas, land, map, contrast, finding, compare, reader, outlets, news, dvr, orbit, display, home, light, dark, carmine, sienna or grove"
                    .into(),
            );
        }
    })
}

fn run_capture() -> TestResult<String> {
    let capture = std::env::var("SIGY_DESKTOP_CAPTURE");
    let (mode, file) = capture_preset(&capture)?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (scale, output_path) = match std::env::var("SIGY_DESKTOP_CAPTURE_SCALE").as_deref() {
        Ok(value @ ("100" | "150" | "200")) => {
            let dir = root.join("target/atlas-qa");
            std::fs::create_dir_all(&dir)?;
            (
                Some(value.parse::<f32>()? / 100.0),
                dir.join(format!("{value}-{file}")),
            )
        }
        Err(std::env::VarError::NotPresent) => (None, root.join("docs/images").join(file)),
        _ => return Err("SIGY_DESKTOP_CAPTURE_SCALE must be 100, 150 or 200".into()),
    };
    let harness = LocalHarness::start()?;
    let captured: Arc<Mutex<Option<Arc<egui::ColorImage>>>> = Arc::new(Mutex::new(None));
    let capture_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let data_dir = harness.data_dir.clone();
    let captured_ref = Arc::clone(&captured);
    let err_ref = Arc::clone(&capture_error);
    let options = NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Sigy Desktop Workstation")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([900.0, 600.0]),
        ..NativeOptions::default()
    };

    let run_res = eframe::run_native(
        "Sigy Desktop Workstation",
        options,
        Box::new(move |cc| {
            if let Some(scale) = scale {
                cc.egui_ctx.set_pixels_per_point(scale);
            }
            let mut app = DesktopApp::new(data_dir, mode, Some(cc.egui_ctx.clone()))?;
            app.model_mut().camera.surface = match file {
                "desktop-atlas.png" | "desktop-map.png" | "desktop-contrast.png" => {
                    sigy_desktop::globe::Surface::Shaded
                }
                "desktop-land.png" => sigy_desktop::globe::Surface::Land,
                _ => sigy_desktop::globe::Surface::Schematic,
            };
            if let Ok(name @ ("carmine" | "sienna" | "grove")) = capture.as_deref() {
                app.model_mut().accent = name.parse()?;
            }
            if file == "desktop-orbit.png" {
                app.model_mut().display = sigy_desktop::display::Display::orbital_simulation();
            }
            if file == "desktop-display.png" {
                app.model_mut().display = sigy_desktop::display::Display::simulation();
            }
            Ok(Box::new(ScreenshotApp {
                preview: preview_model(file, mode),
                flat_map: file == "desktop-map.png",
                orbit: file == "desktop-orbit.png",
                inner: app,
                started_at: Instant::now(),
                ready_frames: 0,
                screenshot_requested: false,
                captured: captured_ref,
                error: err_ref,
            }))
        }),
    );
    harness.stop();

    if let Err(err) = run_res {
        return Err(format!("eframe run_native error: {err}").into());
    }
    if let Ok(guard) = capture_error.lock()
        && let Some(msg) = guard.as_deref()
    {
        return Err(msg.into());
    }
    let image = captured
        .lock()
        .ok()
        .and_then(|mut g| g.take())
        .ok_or("no screenshot image returned")?;
    let png = encode_color_image_png(&image)?;
    if png.len() > MAX_PNG_BYTES {
        return Err(format!("desktop screenshot exceeded {MAX_PNG_BYTES} bytes").into());
    }
    std::fs::write(&output_path, &png)?;
    Ok(output_path.display().to_string())
}

struct ScreenshotApp {
    flat_map: bool,
    preview: Option<sigy_desktop::state::DesktopModel>,
    orbit: bool,
    inner: DesktopApp,
    started_at: Instant,
    ready_frames: u32,
    screenshot_requested: bool,
    captured: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
    error: Arc<Mutex<Option<String>>>,
}

impl eframe::App for ScreenshotApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.inner.pump();
        let ready = {
            let model = self.inner.model_mut();
            let connected = matches!(model.connection, ConnectionState::Connected { .. });
            let loaded = model.workspace.is_some()
                && model
                    .station_page
                    .as_ref()
                    .is_some_and(|p| p.entries.len() >= 7);
            if connected && loaded {
                if model.display.enabled() {
                    model.display = sigy_desktop::display::Display::simulation_frame(
                        Duration::from_secs(84),
                        self.orbit,
                    );
                }
                model.tab = WorkspaceTab::WorldDesk;
                model.utc_unix_seconds = FIXED_CLOCK_UTC_S;
                model.camera.flat_map = self.flat_map;
                model.camera.focus(-2.0, 44.0);
                model.selected_station_id = Some(NORTH_COAST_ID.to_owned());
                model.status_banner = None;
                model.last_error = None;
            }
            connected && loaded
        };

        render_ui(
            self.preview
                .as_mut()
                .unwrap_or_else(|| self.inner.model_mut()),
            ui,
        );

        if let Ok(guard) = self.captured.lock()
            && guard.is_some()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.started_at.elapsed() > Duration::from_secs(20) {
            if let Ok(mut err_guard) = self.error.lock() {
                *err_guard = Some("timed out waiting for desktop screenshot settlement".into());
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if ready {
            self.ready_frames = self.ready_frames.saturating_add(1);
            if self.ready_frames >= 6 && !self.screenshot_requested {
                self.screenshot_requested = true;
                println!(
                    "Settled display at {} pixels per point",
                    ctx.pixels_per_point()
                );
                let slot = Arc::clone(&self.captured);
                let close_ctx = ctx.clone();
                ctx.request_screenshot(move |image| {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(image);
                    }
                    close_ctx.request_repaint();
                });
            }
        }
        ctx.request_repaint();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.inner.shutdown();
    }
}

fn encode_color_image_png(image: &egui::ColorImage) -> Result<Vec<u8>, String> {
    let width = u32::try_from(image.resolution()[0]).map_err(|_| "image width")?;
    let height = u32::try_from(image.resolution()[1]).map_err(|_| "image height")?;
    let pixels = image.pixels();
    if width < 800 || height < 500 || pixels.len() != (width as usize) * (height as usize) {
        return Err("unexpected screenshot dimensions".into());
    }
    let mut colors = HashSet::new();
    let mut raw = Vec::with_capacity(((width as usize) * 3 + 1) * (height as usize));
    for y in 0..(height as usize) {
        raw.push(0);
        let row_start = y * (width as usize);
        for px in &pixels[row_start..row_start + (width as usize)] {
            raw.extend_from_slice(&[px.r(), px.g(), px.b()]);
            if colors.len() < 16 {
                colors.insert((px.r(), px.g(), px.b()));
            }
        }
    }
    if colors.len() < 8 {
        return Err("screenshot appears blank or monochrome".into());
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(9));
    encoder
        .write_all(&raw)
        .map_err(|error| format!("png deflate: {error}"))?;
    let compressed = encoder
        .finish()
        .map_err(|error| format!("png deflate finish: {error}"))?;
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut png = vec![0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];
    push_png_chunk(&mut png, *b"IHDR", &ihdr)?;
    push_png_chunk(&mut png, *b"IDAT", &compressed)?;
    push_png_chunk(&mut png, *b"IEND", &[])?;
    Ok(png)
}

fn push_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) -> Result<(), String> {
    let len = u32::try_from(data.len()).map_err(|_| "png chunk length")?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(&kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    Ok(())
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = 0_u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}
