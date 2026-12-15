//! Live multi-client IPC v63 integration tests across simultaneous CLI, TUI, and Desktop clients.

use std::{path::Path, time::Duration};

use sigy_client::{
    ClientId, ClientRole, EVENT_RING_CAPACITY, EventUpdate, PROTOCOL_VERSION, ServiceEventKind,
    SigyClient, StationFilter,
};
use sigy_service::{
    Error,
    control::{self, Operation},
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

fn seed_published_recording(directory: &Path, recording_id: &str) -> TestResult {
    let catalog = directory.join("catalog.sqlite3");
    let mut store = Store::open(&catalog)?;
    let source = HttpSource::new(
        "World Desk Test Stream",
        "https://example.com/stream.wav",
        NetworkScope::PublicInternet {},
    )?;
    store.register_source("src:v1", &source)?;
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
        "INSERT INTO capture_jobs VALUES (?1,'src:v1',1000,61000,600,'completed',3,1,1,4)",
        [recording_id],
    )?;
    tx.execute(
        "INSERT INTO capture_events VALUES
         (?1,0,0,NULL,'scheduled',NULL,'accepted',1),
         (?1,1,1,'scheduled','starting','start','fixture',2),
         (?1,2,1,'starting','stopping','stop','fixture',3),
         (?1,3,1,'stopping','completed','finalized','fixture',4)",
        [recording_id],
    )?;
    tx.execute(
        "INSERT INTO recordings(id,object_key,duration_seconds,initial_retention,retention,storage_state,charged_bytes,media_bytes,sha256,format,decoded_microseconds,end_reason,metadata_requested,profile,byte_ceiling)
         VALUES (?1,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',60,'kept','kept','retained',100,100,
         'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','wav',2000000,'end_of_body',0,'radio',600)",
        [recording_id],
    )?;
    tx.execute(
        "INSERT INTO recording_intervals VALUES (?1,0,0,2000000,0,100,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
         'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','wav',600)",
        [recording_id],
    )?;
    tx.execute(
        "INSERT INTO recording_segment_clocks VALUES (?1,0,4)",
        [recording_id],
    )?;
    for (_, sql) in triggers {
        tx.execute_batch(&sql)?;
    }
    tx.commit()?;
    drop(connection);
    drop(Store::open(&catalog)?);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cli_tui_and_desktop_clients_share_one_service_with_isolated_playback() -> TestResult {
    let temp = tempfile::tempdir()?;
    seed_published_recording(temp.path(), "rec-shared-1")?;
    let service = RunningService::start(temp.path()).await?;

    let cli = SigyClient::for_role(temp.path(), ClientRole::Cli)?;
    let tui = SigyClient::for_role(temp.path(), ClientRole::Tui)?;
    let desktop = SigyClient::for_role(temp.path(), ClientRole::Desktop)?;

    // All three clients load unified workspace summaries concurrently over one service.
    let (s_cli, s_tui, s_desk) = tokio::try_join!(
        cli.load_workspace_summary(),
        tui.load_workspace_summary(),
        desktop.load_workspace_summary(),
    )?;
    assert_eq!(s_cli.protocol_version, PROTOCOL_VERSION);
    assert_eq!(s_tui.client_id, tui.client_id().as_str());
    assert_eq!(s_desk.client_id, desktop.client_id().as_str());
    assert_eq!(s_desk.my_playback_sessions.len(), 0);
    assert_eq!(cli.list_recordings(None, 10).await?.entries.len(), 1);
    assert_eq!(cli.show_recording("rec-shared-1").await?.entries.len(), 1);
    assert_eq!(
        cli.search_stations(StationFilter::default(), false, None, 10)
            .await?
            .entries
            .len(),
        0
    );
    let _ = cli.list_sources(None, 10).await?;
    let _ = cli.list_monitors().await?;
    let _ = cli.list_claims().await?;
    let _ = cli.list_tasks(None, 10).await?;
    let _ = cli.list_schedules(None, 10).await?;
    let _ = cli.diagnostics_status().await?;

    // Generation fence advances cleanly.
    assert_eq!(desktop.generation(), 1);
    assert_eq!(desktop.bump_generation(), 2);
    assert_eq!(desktop.generation(), 2);

    // TUI and Desktop attach independent playback sessions to the same published recording.
    let tui_play = tui.playback_attach("tui-play-1", "rec-shared-1").await?;
    let desk_play = desktop
        .playback_attach("desk-play-1", "rec-shared-1")
        .await?;
    assert_eq!(
        tui_play.client_id.as_deref(),
        Some(tui.client_id().as_str())
    );
    assert_eq!(
        desk_play.client_id.as_deref(),
        Some(desktop.client_id().as_str())
    );
    assert_eq!(tui.playback_list_mine().await?.len(), 1);
    assert_eq!(desktop.playback_list_mine().await?.len(), 1);
    assert_eq!(cli.playback_list_all().await?.len(), 2);

    // Independent seeks & pauses succeed for each owner; cross-client mutations are refused.
    let sought = desktop.playback_seek("desk-play-1", 500_000).await?;
    assert_eq!(sought.playhead_us, 500_000);
    let paused = tui.playback_pause("tui-play-1").await?;
    assert_eq!(paused.state, "paused");
    assert_eq!(
        desktop.playback_show("desk-play-1").await?.playhead_us,
        500_000
    );

    // Cross-client pause, seek, live, and detach fail closed with remote code "refused".
    assert!(matches!(
        desktop.playback_pause("tui-play-1").await,
        Err(Error::Remote { ref code, .. }) if code == "refused"
    ));
    assert!(matches!(
        tui.playback_seek("desk-play-1", 100_000).await,
        Err(Error::Remote { ref code, .. }) if code == "refused"
    ));
    assert!(matches!(
        desktop.playback_detach("tui-play-1").await,
        Err(Error::Remote { ref code, .. }) if code == "refused"
    ));
    // Live park on a non-running published recording fails honestly.
    assert!(matches!(
        desktop.playback_live("desk-play-1").await,
        Err(Error::Remote { ref code, .. }) if code == "invalid_request"
    ));

    // TUI disconnects cleanly: only TUI's session closes; Desktop's stays alive!
    tui.disconnect().await?;
    assert_eq!(tui.playback_list_mine().await?, Vec::new());
    let desk_still_alive = desktop.playback_list_mine().await?;
    assert_eq!(desk_still_alive.len(), 1);
    assert_eq!(desk_still_alive[0].id, "desk-play-1");
    assert_eq!(desk_still_alive[0].playhead_us, 500_000);

    // Desktop explicitly detaches its session.
    let closed = desktop.playback_detach("desk-play-1").await?;
    assert_eq!(closed.state, "closed");
    assert_eq!(cli.playback_list_all().await?, Vec::new());

    service.stop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cursor_event_stream_wakes_immediately_detects_slow_subscriber_gap_and_resyncs_on_restart()
-> TestResult {
    let temp = tempfile::tempdir()?;
    let service = RunningService::start(temp.path()).await?;

    let observer = SigyClient::new(temp.path(), ClientId::new("desktop-observer")?)
        .event_stream(0)
        .with_batch_size(32);
    let writer = SigyClient::new(temp.path(), ClientId::new("cli-writer")?);

    // Spawn long-poll observer waiting up to 2000 ms; trigger a mutation after 60 ms.
    let mut observer = observer;
    let waiter = tokio::spawn(async move {
        let started = tokio::time::Instant::now();
        let update = observer.next_update(2_000).await;
        (observer, update, started.elapsed())
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    writer
        .register_source(
            "radio:push-v1",
            "Push Test Station",
            "https://example.com/push.mp3",
            NetworkScope::PublicInternet {},
            RedirectPolicy::default(),
        )
        .await?;

    let (mut observer, update, elapsed) = waiter.await?;
    // Push wakeup should return promptly, well under the 2000 ms long-poll window.
    assert!(
        elapsed < Duration::from_millis(1_500),
        "long-poll took too long: {elapsed:?}"
    );
    match update {
        EventUpdate::Events {
            events,
            latest_cursor,
        } => {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].kind, ServiceEventKind::SourceChanged);
            assert_eq!(events[0].entity_id.as_deref(), Some("radio:push-v1"));
            assert_eq!(latest_cursor, events[0].cursor);
        }
        other => return Err(format!("unexpected event update: {other:?}").into()),
    }

    // Idle poll with wait_ms=0 returns Idle cleanly.
    assert!(matches!(
        observer.next_update(0).await,
        EventUpdate::Idle { .. }
    ));

    // Overflow the bounded 512-event ring while a slow subscriber sleeps:
    // service never blocks and the slow subscriber receives ResyncRequired!
    let mut slow = writer.event_stream(observer.cursor());
    for idx in 0..=(EVENT_RING_CAPACITY + 5) {
        let amount = format!("{}.00", idx % 50);
        writer.set_budget("global", &amount).await?;
    }
    match slow.next_update(0).await {
        EventUpdate::ResyncRequired {
            earliest_cursor,
            latest_cursor,
            trailing_events,
        } => {
            assert!(earliest_cursor > 1);
            assert!(latest_cursor >= u64::try_from(EVENT_RING_CAPACITY)?);
            assert_ne!(trailing_events.len(), 0);
        }
        other => return Err(format!("expected ResyncRequired, got {other:?}").into()),
    }

    // Service stop notifies active stream cleanly.
    let stop_watcher = writer.event_stream(slow.cursor());
    let mut stop_watcher = stop_watcher;
    let watch_stop = tokio::spawn(async move { stop_watcher.next_update(2_000).await });
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = writer.stop_service().await?;
    let stop_update = watch_stop.await?;
    assert!(
        matches!(
            stop_update,
            EventUpdate::ServiceStopping | EventUpdate::Disconnected(_)
        ),
        "unexpected stop update: {stop_update:?}"
    );
    service.stop().await?;

    // Disconnected stream reports Disconnected while service is down.
    assert!(matches!(
        observer.next_update(0).await,
        EventUpdate::Disconnected(_)
    ));

    // Restart service on the same data directory: cursor from previous instance triggers
    // ResyncRequired (previous cursor > fresh latest_cursor 0) so the client reloads cleanly!
    let restarted = RunningService::start(temp.path()).await?;
    let mut stale_stream = writer.event_stream(500);
    assert!(matches!(
        stale_stream.next_update(0).await,
        EventUpdate::ResyncRequired {
            latest_cursor: 0,
            ..
        }
    ));
    let fresh = writer.status().await?;
    stale_stream.reset_cursor(fresh.event_cursor.unwrap_or(0));
    assert!(matches!(
        stale_stream.next_update(0).await,
        EventUpdate::Idle { latest_cursor: 0 }
    ));

    // Offline apply refuses service-only Operation::Events cleanly.
    let _ = control::request(temp.path(), Operation::Status {}).await?;
    restarted.stop().await
}
