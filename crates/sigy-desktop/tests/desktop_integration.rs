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
    control::{self, ClaimOperation, MonitorOperation, Operation, TaskOperation},
    library::Library,
    monitor::{MonitorSpec, MonitorTerm},
    sources::{HttpSource, NetworkScope, RedirectPolicy},
    storage::Store,
    task::TaskSpec,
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

async fn pump_until(
    stage: &str,
    app: &mut DesktopApp,
    predicate: impl Fn(&DesktopApp) -> bool,
) -> TestResult {
    if timeout(Duration::from_secs(5), async {
        loop {
            app.pump();
            if predicate(app) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .is_err()
    {
        let m = app.model();
        return Err(format!(
            "timed out at stage '{stage}': conn={:?}, last_error={:?}, recs={}, play={}, mon_ids={:?}, mon={:?}, claim_ids={:?}, claim={:?}, task_ids={:?}, task={:?}, diag={}",
            m.connection,
            m.last_error,
            m.recordings.len(),
            m.playback_sessions.len(),
            m.watch.monitor_ids,
            m.watch.monitor.as_ref().map(|v| &v.id),
            m.watch.claim_ids,
            m.watch.claim.as_ref().map(|v| &v.id),
            m.tasks.task_ids,
            m.tasks.task.as_ref().map(|v| &v.id),
            m.system.diagnostics.is_some(),
        )
        .into());
    }
    Ok(())
}

async fn seed_watch_and_tasks_over_ipc(cli: &SigyClient) -> TestResult {
    cli.control_request(Operation::Monitor {
        command: MonitorOperation::Create {
            id: "mon-mtl".into(),
            spec: Box::new(MonitorSpec {
                name: "Montreal Jazz Watch".into(),
                goal: "Follow Montreal festival broadcasts".into(),
                terms: vec![MonitorTerm {
                    language: "fr".into(),
                    text: "festival".into(),
                }],
                sources: vec!["src:mtl-v1".into()],
                candidate_sources: Vec::new(),
                schedules: Vec::new(),
                daily_audio_seconds: 600,
                total_audio_seconds: 3_600,
                recognition_profile: None,
                translation_profile: None,
                translation_target: None,
                capture: None,
            }),
        },
    })
    .await?;
    cli.control_request(Operation::Claim {
        command: ClaimOperation::Create {
            id: "claim-mtl".into(),
            text: "Evening concert announced for Place des Arts.".into(),
        },
    })
    .await?;
    cli.control_request(Operation::Task {
        command: TaskOperation::Create {
            id: "task-mtl".into(),
            spec: Box::new(TaskSpec {
                goal: "Track festival broadcast windows".into(),
                monitor_id: "mon-mtl".into(),
                monitor_version: 1,
                monitor_actions: 0,
                from_ms: 0,
                to_ms: 86_400_000,
            }),
        },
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
    let run_result = run_desktop_assertions(&mut app, &cli).await;

    // Always shut down and drop DesktopApp off the async executor even if assertions fail.
    tokio::task::spawn_blocking(move || {
        app.shutdown();
        drop(app);
    })
    .await?;
    run_result?;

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

async fn exercise_pause_archive_and_missing_reads(app: &mut DesktopApp) -> TestResult {
    app.model_mut().pause_active_playback();
    app.model_mut().reader.archive_term = "festival".into();
    app.model_mut().queue_archive_search();
    app.model_mut()
        .pending_commands
        .push(sigy_desktop::state::DesktopCommand::RefreshDiagnostics { limit: 16 });
    pump_until("archive-and-pause", app, |a| {
        a.model().reader.archive_page.is_some()
            && a.model()
                .active_playback()
                .is_some_and(|p| p.state == "paused")
    })
    .await?;
    app.model_mut().reader.transcript_id_input = "missing-pin".into();
    app.model_mut().queue_load_transcript();
    pump_until("missing-transcript-error", app, |a| {
        a.model().last_error.is_some()
    })
    .await?;
    app.model_mut().last_error = None;
    app.model_mut().queue_compare_revisions();
    pump_until("missing-diff-error", app, |a| {
        a.model().last_error.is_some()
    })
    .await?;
    app.model_mut().last_error = None;
    app.model_mut()
        .pending_commands
        .push(sigy_desktop::state::DesktopCommand::InspectTaskPlan {
            plan_id: "missing-plan".into(),
        });
    pump_until("missing-plan-error", app, |a| {
        a.model().last_error.is_some()
    })
    .await?;
    Ok(())
}

async fn register_local_news(app: &mut DesktopApp, cli: &SigyClient) -> TestResult {
    use sigy_client::{NewsCoverageArea, NewsGeoOrigin, NewsMode, NewsSourceSpec, RedirectPolicy};
    use sigy_desktop::{signals::Change, state::PendingAction};
    let spec = NewsSourceSpec {
        id: "city-news".into(),
        name: "City News".into(),
        origin: "https://example.invalid".into(),
        mode: NewsMode::Feed,
        feed_url: Some("https://example.invalid/feed".into()),
        language_hint: None,
        network: sigy_service::sources::NetworkScope::PublicInternet {},
        redirects: RedirectPolicy::Deny,
        poll_floor_ms: 1_800_000,
        coverage: NewsCoverageArea {
            country_code: "KE".into(),
            city: Some("Nairobi".into()),
            lat_e5: None,
            lon_e5: None,
            radius_km: None,
            geo_origin: NewsGeoOrigin::SourceDeclared,
        },
        scrape: None,
    };
    app.model_mut()
        .request_confirmation(PendingAction::News(Change::Add(Box::new(spec))));
    assert_eq!(cli.news_list_sources().await?.sources.len(), 0);
    app.model_mut().confirm_pending_action();
    pump_until("news-source", app, |a| {
        a.model().signals.library.outlets.len() == 1
    })
    .await?;
    let sources = cli.news_list_sources().await?.sources;
    assert_eq!(sources[0].id, "city-news");
    assert_eq!(sources[0].last_refresh_ms, None);
    app.model_mut().signals.library.outlets.clear();
    app.model_mut().queue_refresh_all();
    pump_until("saved-outlets", app, |a| {
        a.model().signals.library.outlets.len() == 1
    })
    .await?;
    app.model_mut().signals.comparison.term = "festival".into();
    app.model_mut().compare_sources();
    pump_until("local-comparison", app, |a| {
        matches!(
            a.model().signals.comparison.results,
            sigy_desktop::signals::compare::Results::Ready(_)
        )
    })
    .await?;
    app.model_mut().read_news_findings(None);
    pump_until("saved-findings",app,|a|matches!(&a.model().signals.comparison.results,sigy_desktop::signals::compare::Results::Saved(rows) if rows.is_empty())).await?;
    Ok(())
}

async fn run_desktop_assertions(app: &mut DesktopApp, cli: &SigyClient) -> TestResult {
    pump_until("initial-connect", app, |a| {
        matches!(a.model().connection, ConnectionState::Connected { .. })
            && !a.model().recordings.is_empty()
            && a.model().station_page.is_some()
            && a.model().last_error.is_none()
    })
    .await?;

    register_local_news(app, cli).await?;
    // Desktop attaches its own isolated playback session and seeks independently.
    app.model_mut().attach_selected_recording();
    pump_until("playback-attach", app, |a| {
        !a.model().playback_sessions.is_empty()
    })
    .await?;
    app.model_mut().seek_active_playback(5_000_000);
    pump_until("playback-seek", app, |a| {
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
    pump_until("source-event-cursor", app, |a| {
        matches!(
            a.model().connection,
            ConnectionState::Connected { event_cursor, .. } if event_cursor > before_cursor
        )
    })
    .await?;

    // CLI creates a watch monitor, manual claim, and finite task -> Desktop receives live
    // IPC v63 updates and populates Watch & Claims and Tasks & Bundles workspaces!
    seed_watch_and_tasks_over_ipc(cli).await?;

    pump_until("watch-claim-task-sync", app, |a| {
        a.model()
            .watch
            .monitor
            .as_ref()
            .is_some_and(|m| m.id == "mon-mtl")
            && a.model()
                .watch
                .claim
                .as_ref()
                .is_some_and(|c| c.id == "claim-mtl")
            && a.model()
                .tasks
                .task
                .as_ref()
                .is_some_and(|t| t.id == "task-mtl")
            && a.model().system.diagnostics.is_some()
            && a.model()
                .recent_changes
                .as_ref()
                .is_some_and(|c| !c.entries.is_empty())
    })
    .await?;

    // Empty cached station view keeps Home active and surfaces unseen ClaimRevision publications (#88).
    assert_eq!(app.model().tab, WorkspaceTab::Home);
    assert!(app.model().unseen_changes_count() >= 1);
    app.model_mut().mark_changes_seen();
    assert_eq!(app.model().unseen_changes_count(), 0);

    // Offline report bundle verifier fails closed on an empty directory without touching catalog.
    let bad_bundle = tempfile::tempdir()?;
    app.model_mut().tasks.bundle_path_input = bad_bundle.path().display().to_string();
    app.model_mut().queue_verify_report_bundle();
    pump_until("bundle-verify", app, |a| {
        a.model().tasks.verified_bundle.is_some()
    })
    .await?;
    assert!(matches!(app.model().tasks.verified_bundle, Some(Err(_))));
    assert!(app.model().system.rendered_unit.is_some());
    assert!(app.model().ambient_tray_summary().contains("paid:$0.00"));
    exercise_pause_archive_and_missing_reads(app).await?;

    verify_headless_renders(app.model_mut());
    Ok(())
}

fn verify_headless_renders(model: &mut sigy_desktop::state::DesktopModel) {
    // Headless render of populated live state across all 7 tabs, theme modes, and DPI scales.
    for (mode, tab, scale) in [
        (ThemeMode::Light, WorkspaceTab::Home, 1.0_f32),
        (ThemeMode::Light, WorkspaceTab::WorldDesk, 1.0),
        (ThemeMode::Dark, WorkspaceTab::RadioDvr, 1.5),
        (ThemeMode::Light, WorkspaceTab::Reader, 1.0),
        (ThemeMode::Dark, WorkspaceTab::Watch, 2.0),
        (ThemeMode::HighContrastLight, WorkspaceTab::Tasks, 1.5),
        (ThemeMode::HighContrastDark, WorkspaceTab::SystemStatus, 1.0),
    ] {
        let ctx = Context::default();
        ctx.set_pixels_per_point(scale);
        model.theme_mode = mode;
        model.select_tab(tab);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1360.0, 860.0))),
            ..RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| render_ui(model, ui));
        assert_ne!(output.shapes.len(), 0);
        output.textures_delta.clear();
    }
}
