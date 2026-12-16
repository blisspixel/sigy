//! Live multi-client coexistence and headless rendering integration test for `sigy-desktop`.
//!
//! Proves that `DesktopApp` (`sigy-desktop`), a `tui` `SigyClient`, and a `cli` `SigyClient`
//! run simultaneously against ONE live `sigy-service` on the same machine with independent
//! playback ownership, real IPC v63 push wakeup, headless Light/Dark/High-Contrast UI rendering
//! over populated recordings and stations, and clean per-client disconnect on desktop exit.

use std::{path::Path, time::Duration};

use eframe::egui::{Context, RawInput, Rect, pos2};
use sigy_client::{ClientRole, SigyClient};
use sigy_desktop::{
    DesktopApp,
    state::{ConnectionState, WorkspaceTab},
    theme::ThemeMode,
    ui::render_ui,
};
use sigy_service::{
    control,
    library::Library,
    sources::{HttpSource, NetworkScope, RedirectPolicy},
    storage::Store,
};
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct RunningService {
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<sigy_service::Result<()>>,
}

impl RunningService {
    async fn start(directory: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let library = Library::open(directory, true)?;
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(control::run(library, async {
            let _ = signal.await;
        }));
        let probe = SigyClient::for_role(directory, ClientRole::Cli)?;
        timeout(Duration::from_secs(5), async {
            loop {
                if probe.status().await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await?;
        Ok(Self {
            shutdown: Some(shutdown),
            task,
        })
    }

    async fn stop(mut self) -> TestResult {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        timeout(Duration::from_secs(5), self.task).await???;
        Ok(())
    }
}

fn seed_library(directory: &Path) -> TestResult {
    let catalog = directory.join("catalog.sqlite3");
    let mut store = Store::open(&catalog)?;
    let source = HttpSource::new(
        "Montreal Jazz Desk",
        "https://example.com/jazz.wav",
        NetworkScope::PublicInternet {},
    )?;
    store.register_source("src:mtl-v1", &source)?;
    drop(store);

    let mut connection = rusqlite::Connection::open(&catalog)?;
    let triggers = connection
        .prepare("SELECT name, sql FROM sqlite_schema WHERE type = 'trigger'")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let tx = connection.transaction()?;
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    for (name, _) in &triggers {
        tx.execute_batch(&format!("DROP TRIGGER \"{}\"", name.replace('"', "\"\"")))?;
    }
    tx.execute(
        "INSERT INTO capture_jobs VALUES ('rec-mtl-1','src:mtl-v1',1000,61000,600,'completed',3,1,1,4)",
        [],
    )?;
    tx.execute(
        "INSERT INTO capture_events VALUES
         ('rec-mtl-1',0,0,NULL,'scheduled',NULL,'accepted',1),
         ('rec-mtl-1',1,1,'scheduled','starting','start','fixture',2),
         ('rec-mtl-1',2,1,'starting','stopping','stop','fixture',3),
         ('rec-mtl-1',3,1,'stopping','completed','finalized','fixture',4)",
        [],
    )?;
    tx.execute(
        "INSERT INTO recordings(id,object_key,duration_seconds,initial_retention,retention,storage_state,charged_bytes,media_bytes,sha256,format,decoded_microseconds,end_reason,metadata_requested,profile,byte_ceiling)
         VALUES ('rec-mtl-1','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',60,'kept','kept','retained',100,100,
         'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','wav',20000000,'end_of_body',0,'radio',600)",
        [],
    )?;
    tx.execute(
        "INSERT INTO recording_intervals VALUES ('rec-mtl-1',0,0,20000000,0,100,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
         'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','wav',600)",
        [],
    )?;
    tx.execute(
        "INSERT INTO recording_segment_clocks VALUES ('rec-mtl-1',0,4)",
        [],
    )?;
    for (_, sql) in triggers {
        tx.execute_batch(&sql)?;
    }
    tx.commit()?;
    drop(connection);
    drop(Store::open(&catalog)?);
    Ok(())
}

async fn pump_until(app: &mut DesktopApp, predicate: impl Fn(&DesktopApp) -> bool) -> TestResult {
    timeout(Duration::from_secs(5), async {
        loop {
            app.pump();
            if predicate(app) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn desktop_coexists_with_cli_and_tui_renders_all_themes_and_detaches_cleanly() -> TestResult {
    let temp = tempfile::tempdir()?;
    seed_library(temp.path())?;
    let service = RunningService::start(temp.path()).await?;

    let tui = SigyClient::for_role(temp.path(), ClientRole::Tui)?;
    let cli = SigyClient::for_role(temp.path(), ClientRole::Cli)?;

    // TUI opens its own playback session first.
    let tui_session = tui.playback_attach("tui-live-1", "rec-mtl-1").await?;
    assert_eq!(tui_session.recording_id, "rec-mtl-1");

    // Native Desktop connects over sigy-client with zero catalog handles.
    let mut app = DesktopApp::new(temp.path().to_path_buf(), ThemeMode::Light, None)?;
    pump_until(&mut app, |a| {
        matches!(a.model().connection, ConnectionState::Connected { .. })
            && !a.model().recordings.is_empty()
    })
    .await?;

    // Desktop attaches its own isolated playback session and seeks independently.
    app.model_mut().attach_selected_recording();
    pump_until(&mut app, |a| !a.model().playback_sessions.is_empty()).await?;
    app.model_mut().seek_active_playback(5_000_000);
    pump_until(&mut app, |a| {
        a.model()
            .active_playback()
            .is_some_and(|p| p.playhead_us == 5_000_000)
    })
    .await?;

    // Both TUI and Desktop sessions coexist simultaneously on one service.
    assert_eq!(cli.playback_list_all().await?.len(), 2);

    // CLI registers a new source -> Desktop receives IPC v63 push event automatically!
    let before_cursor = match app.model().connection {
        ConnectionState::Connected { event_cursor, .. } => event_cursor,
        _ => 0,
    };
    cli.register_source(
        "src:tokyo-v1",
        "Tokyo NHK Test",
        "https://example.com/tokyo.mp3",
        NetworkScope::PublicInternet {},
        RedirectPolicy::default(),
    )
    .await?;
    pump_until(&mut app, |a| {
        matches!(
            a.model().connection,
            ConnectionState::Connected { event_cursor, .. } if event_cursor > before_cursor
        )
    })
    .await?;

    // Headless render of populated live state across Light, Dark, and High-Contrast modes.
    let ctx = Context::default();
    for (mode, tab) in [
        (ThemeMode::Light, WorkspaceTab::WorldDesk),
        (ThemeMode::Dark, WorkspaceTab::RadioDvr),
        (ThemeMode::HighContrastLight, WorkspaceTab::SystemStatus),
        (ThemeMode::HighContrastDark, WorkspaceTab::RadioDvr),
    ] {
        app.model_mut().theme_mode = mode;
        app.model_mut().tab = tab;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 820.0))),
            ..RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| render_ui(app.model_mut(), ui));
        assert_ne!(output.shapes.len(), 0);
        output.textures_delta.clear();
    }

    // Desktop shuts down cleanly off the async executor (matching real OS UI main thread):
    // ONLY Desktop's session detaches; TUI's stays intact!
    tokio::task::spawn_blocking(move || {
        app.shutdown();
        drop(app);
    })
    .await?;
    let remaining = cli.playback_list_all().await?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, "tui-live-1");
    assert_eq!(
        remaining[0].client_id.as_deref(),
        Some(tui.client_id().as_str())
    );

    tui.disconnect().await?;
    service.stop().await
}
