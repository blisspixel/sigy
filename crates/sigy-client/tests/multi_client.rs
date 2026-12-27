//! Live multi-client IPC v63 integration tests across simultaneous CLI, TUI, and Desktop clients.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use sigy_client::{
    ArchiveQuery, ClientId, ClientRole, EVENT_RING_CAPACITY, EventUpdate, ExecutorClass,
    PROTOCOL_VERSION, RemoteEndpoint, RemoteTlsClientConfig, ServiceEventKind, SigyClient,
    StationFilter,
};
use sigy_service::{
    Error,
    control::{self, ClaimOperation, MonitorOperation, Operation, TaskOperation},
    library::Library,
    monitor::{MonitorSpec, MonitorTerm},
    remote_tls::RemoteTlsServerConfig,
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
    let placement = cli.placement_inventory().await?;
    assert_eq!(placement.stores.len(), 1);
    assert_eq!(placement.stores[0].id, "default");
    let projection = cli.projection_status().await?;
    assert_eq!(projection.generation, 1);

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
    stale_stream.reset_cursor_with_epoch(fresh.event_cursor.unwrap_or(0), fresh.event_epoch);
    assert!(matches!(
        stale_stream.next_update(0).await,
        EventUpdate::Idle { latest_cursor: 0 }
    ));
    let epoch_stream = capture_epoch_before_stop(&writer, &fresh).await?;
    let _ = control::request(temp.path(), Operation::Status {}).await?;
    let _ = writer.stop_service().await?;
    restarted.stop().await?;

    verify_epoch_resync_when_new_counter_exceeds_old(temp.path(), &writer, epoch_stream).await
}

async fn capture_epoch_before_stop(
    writer: &SigyClient,
    fresh: &sigy_client::Snapshot,
) -> Result<sigy_client::EventStream, Box<dyn std::error::Error>> {
    let mut epoch_stream =
        writer.event_stream_with_epoch(fresh.event_cursor.unwrap_or(0), fresh.event_epoch);
    writer.set_budget("global", "12.00").await?;
    assert!(matches!(
        epoch_stream.next_update(0).await,
        EventUpdate::Events {
            latest_cursor: 1,
            ..
        }
    ));
    Ok(epoch_stream)
}

async fn verify_epoch_resync_when_new_counter_exceeds_old(
    dir: &std::path::Path,
    writer: &SigyClient,
    mut epoch_stream: sigy_client::EventStream,
) -> TestResult {
    // Start a third instance and emit *more* events than epoch_stream's cursor (latest_cursor = 3 > 1).
    // Even though 1 < 3, the new instance_epoch forces ResyncRequired (#88)!
    let third = RunningService::start(dir).await?;
    writer.set_budget("global", "13.00").await?;
    writer.set_budget("global", "14.00").await?;
    writer.set_budget("global", "15.00").await?;
    assert!(matches!(
        epoch_stream.next_update(0).await,
        EventUpdate::ResyncRequired {
            latest_cursor: 3,
            ..
        }
    ));
    third.stop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wave15_typed_metadata_and_favorite_helpers_work_over_ipc() -> TestResult {
    let temp = tempfile::tempdir()?;
    seed_published_recording(temp.path(), "rec-meta-1")?;
    let service = RunningService::start(temp.path()).await?;

    let client = SigyClient::for_role(temp.path(), ClientRole::Desktop)?;
    assert_eq!(client.data_dir(), temp.path());

    // Create a monitor, claim, and task so every typed inspect helper exercises its success path.
    client
        .control_request(Operation::Monitor {
            command: MonitorOperation::Create {
                id: "mon-cov".into(),
                spec: Box::new(MonitorSpec {
                    name: "Coverage Monitor".into(),
                    goal: "Exercise typed metadata API".into(),
                    terms: vec![MonitorTerm {
                        language: "en".into(),
                        text: "signal".into(),
                    }],
                    sources: vec!["src:v1".into()],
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
    client
        .control_request(Operation::Claim {
            command: ClaimOperation::Create {
                id: "claim-cov".into(),
                text: "Manual claim over retained stream.".into(),
            },
        })
        .await?;
    client
        .control_request(Operation::Task {
            command: TaskOperation::Create {
                id: "task-cov".into(),
                spec: Box::new(TaskSpec {
                    goal: "Inspect coverage window".into(),
                    monitor_id: "mon-cov".into(),
                    monitor_version: 1,
                    monitor_actions: 0,
                    from_ms: 0,
                    to_ms: 86_400_000,
                }),
            },
        })
        .await?;

    let monitor_page = client.show_monitor("mon-cov", None).await?;
    assert!(matches!(
        monitor_page,
        sigy_client::MonitorPage::Monitor { .. }
    ));
    let coverage = client.monitor_coverage("mon-cov", 0, 86_400_000).await?;
    assert_eq!(coverage.id, "mon-cov");
    let matches = client.monitor_matches("mon-cov", 0, 86_400_000).await?;
    assert_eq!(matches.id, "mon-cov");

    let topic = client.topic_projection("mon-cov", Some(16), None).await?;
    assert_eq!(topic.monitor_id.as_deref(), Some("mon-cov"));
    assert_eq!(topic.edges, Vec::new());

    let claim = client.show_claim("claim-cov").await?;
    assert_eq!(claim.id, "claim-cov");

    let task = client.show_task("task-cov").await?;
    assert_eq!(task.id, "task-cov");
    assert_eq!(client.task_evidence("task-cov").await?, None);
    assert_eq!(client.list_planner_profiles().await?, Vec::new());

    let archive = client
        .archive_search(ArchiveQuery::new("signal").validate()?)
        .await?;
    assert_eq!(archive.hits, Vec::new());

    let diag = client.diagnostics_tail(Some(16)).await?;
    assert_eq!(diag.status.corrupt_lines, 0);
    assert_missing_typed_reads_fail(&client).await?;

    service.stop().await
}

async fn assert_missing_typed_reads_fail(client: &SigyClient) -> TestResult {
    assert!(
        client
            .transcript_cues("missing-pin", None, None)
            .await
            .is_err()
    );
    assert!(
        client
            .translation_cues("missing-pin", None, None, Some("en".into()), None)
            .await
            .is_err()
    );
    assert!(
        client
            .compare_revisions("missing-pin", 1, 2, None, None)
            .await
            .is_err()
    );
    assert!(
        client
            .revision_dependencies("missing-pin", None)
            .await
            .is_err()
    );
    assert!(client.show_finding("mon-cov", "missing-f").await.is_err());
    assert!(client.show_briefing("mon-cov", "missing-b").await.is_err());
    assert!(client.task_context("task-cov", None).await.is_err());
    assert!(client.task_plan_status("missing-plan").await.is_err());
    assert!(
        client
            .set_favorite("00000000-0000-0000-0000-000000000001", true)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn remote_mtls_client_matches_local_ipc_snapshot_and_worker_queries() -> TestResult {
    let dir = tempfile::tempdir()?;
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or("workspace root")?
        .join("crates/sigy-service/tests/fixtures/mtls");
    let library = Library::open(dir.path(), true)?;
    let (shutdown, signal) = oneshot::channel();
    let (bound_tx, bound_rx) = oneshot::channel();
    let task = tokio::spawn(control::run_with_remote(
        library,
        SocketAddr::from(([127, 0, 0, 1], 0)),
        RemoteTlsServerConfig {
            cert_chain_path: fixtures.join("server-cert.der"),
            private_key_path: fixtures.join("server-key.der"),
            client_ca_path: fixtures.join("ca-cert.der"),
            require_pq_hybrid: true,
        },
        Some(bound_tx),
        async {
            let _ = signal.await;
        },
    ));
    let addr = timeout(Duration::from_secs(5), bound_rx).await??;

    let remote_client = SigyClient::remote_for_role(
        RemoteEndpoint {
            addr,
            server_name: "sigy-remote.invalid".to_owned(),
            tls: RemoteTlsClientConfig {
                ca_cert_path: fixtures.join("ca-cert.der"),
                client_cert_path: fixtures.join("client-cert.der"),
                client_key_path: fixtures.join("client-key.der"),
                require_pq_hybrid: true,
            },
        },
        ClientRole::Desktop,
    )?;
    assert!(remote_client.is_remote());

    let registered = remote_client
        .worker_register(
            "worker-alpha",
            ExecutorClass::RemoteMtls,
            "radeon-780m",
            vec!["turbo".to_owned()],
            2,
        )
        .await?;
    assert_eq!(registered.workers.len(), 1);
    assert_eq!(registered.workers[0].id, "worker-alpha");

    let local_client = SigyClient::for_role(dir.path(), ClientRole::Cli)?;
    let local_status = local_client.worker_status().await?;
    let remote_status = remote_client.worker_status().await?;
    assert_eq!(local_status, remote_status);
    assert_eq!(remote_client.worker_list().await?.len(), 1);
    assert_eq!(remote_client.worker_memo_stats().await?.capacity, 16_384);

    let _ = shutdown.send(());
    timeout(Duration::from_secs(5), task).await???;
    Ok(())
}

// Keep these journeys on the public SDK, including tags and lookup errors.
#[tokio::test]
async fn news_directory_keeps_identity_across_clients_and_rejects_missing_evidence() -> TestResult {
    let temp = tempfile::tempdir()?;
    let service = RunningService::start(temp.path()).await?;
    let writer = SigyClient::for_role(temp.path(), ClientRole::Cli)?;
    let reader = SigyClient::for_role(temp.path(), ClientRole::Desktop)?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let outlet = "local-wire";
    let source = local_wire(outlet, origin);
    let coverage = source.coverage.clone();
    assert_eq!(reader.news_list_sources().await?.sources.len(), 0);
    writer.news_add_source(source).await?;
    let registered = reader
        .news_show_source(outlet)
        .await?
        .selected_source
        .ok_or("missing source")?;
    assert_eq!(registered.coverage, coverage);
    assert_eq!(registered.id, outlet);
    assert_eq!(reader.news_list_sources().await?.sources.len(), 1);
    assert_eq!(
        reader.news_list_items(Some(outlet), 10).await?.items.len(),
        0
    );
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );

    let server = tokio::spawn(serve_news(listener));
    writer.news_refresh(outlet, false).await?;
    timeout(Duration::from_secs(10), server).await???;
    let item = timeout(Duration::from_secs(10), async {
        loop {
            if let Some(item) = reader.news_list_items(Some(outlet), 10).await?.items.pop() {
                return Ok::<_, Error>(item);
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await??;
    assert_eq!(item.source_id, outlet);
    assert!(item.latest);
    assert_eq!(item.title.as_deref(), Some("Paris transit bulletin"));
    let revision = Some(item.revision);
    let selected = reader.news_show_item(outlet, &item.id, revision).await?;
    assert_eq!(selected.selected_item.as_ref(), Some(&item));
    assert_eq!(
        reader.news_match_passages("transit", 10).await?.items.len(),
        1
    );
    writer.news_geotag_item(outlet, &item.id, revision).await?;
    let places = reader
        .news_list_geo_inferences(outlet, &item.id, revision)
        .await?;
    assert!(
        places
            .geo_inferences
            .iter()
            .any(|p| p.country_code == "FR" && p.item_revision == item.revision)
    );
    let report = reader
        .news_corroborate("transit", None, Some("FR"), 24)
        .await?
        .corroboration
        .ok_or("missing comparison")?;
    assert_eq!(report.country_filter.as_deref(), Some("FR"));
    assert_eq!(report.station_count, 0);
    assert!(
        writer
            .news_translate_item(outlet, &item.id, revision, "absent", "fr")
            .await
            .is_err()
    );
    assert_eq!(
        reader
            .news_list_translations(outlet, &item.id, revision)
            .await?
            .translations
            .len(),
        0
    );
    verify_missing_finding(&writer, &reader, &item).await?;
    service.stop().await
}

fn local_wire(outlet: &str, origin: String) -> sigy_client::NewsSourceSpec {
    use sigy_client::{NewsCoverageArea, NewsGeoOrigin, NewsMode, NewsSourceSpec};
    let coverage = NewsCoverageArea {
        country_code: "FR".into(),
        city: Some("Paris".into()),
        lat_e5: Some(4_885_660),
        lon_e5: Some(235_220),
        radius_km: Some(20),
        geo_origin: NewsGeoOrigin::SourceDeclared,
    };
    NewsSourceSpec {
        id: outlet.into(),
        name: "Local wire".into(),
        mode: NewsMode::Feed,
        feed_url: Some(format!("{origin}/feed.xml")),
        origin,
        language_hint: Some("en".into()),
        network: NetworkScope::PinnedAddress {
            address: [127, 0, 0, 1].into(),
        },
        redirects: RedirectPolicy::SameOrigin,
        poll_floor_ms: sigy_service::news::DEFAULT_POLL_FLOOR_MS,
        coverage,
        scrape: None,
    }
}

async fn serve_news(listener: tokio::net::TcpListener) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for (path, mime, body) in [
        ("/robots.txt", "text/plain", "User-agent: *\nAllow: /\n"),
        (
            "/feed.xml",
            "application/rss+xml",
            r#"<rss version="2.0"><channel>
        <title>Local wire</title><item><guid>update-1</guid>
        <title>Paris transit bulletin</title>
        <description>Paris transit service resumes in France.</description>
        </item></channel></rss>"#,
        ),
    ] {
        let (mut stream, _) = listener.accept().await?;
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") && header.len() < 8192 {
            header.push(stream.read_u8().await?);
        }
        assert!(header.starts_with(format!("GET {path} ").as_bytes()));
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await?;
        stream.shutdown().await?;
    }
    Ok(())
}

async fn verify_missing_finding(
    writer: &SigyClient,
    reader: &SigyClient,
    item: &sigy_client::NewsItemView,
) -> TestResult {
    let spec = sigy_client::NewsFindingSpec {
        monitor_id: "missing".into(),
        finding_id: "unsupported".into(),
        audio_finding_id: None,
        source_id: item.source_id.clone(),
        item_id: item.id.clone(),
        item_revision: item.revision,
        translation_target: None,
        translation_revision: None,
        matched_term: "transit".into(),
    };
    assert!(writer.news_publish_finding(spec).await.is_err());
    assert!(
        reader
            .news_show_finding("missing", "unsupported")
            .await
            .is_err()
    );
    assert_eq!(reader.news_list_findings(None, 20).await?.findings.len(), 0);
    assert!(!reader.anomaly_status().await?.status.enabled);
    assert!(
        writer
            .anomaly_evaluate(vec!["transit".into()])
            .await
            .is_err()
    );
    assert!(writer.anomaly_set_enabled(true).await?.status.enabled);
    assert!(reader.anomaly_status().await?.status.enabled);
    assert!(
        writer
            .anomaly_evaluate_place("Paris", vec!["transit".into()], 1)
            .await
            .is_err()
    );
    let evaluation = writer
        .anomaly_evaluate_place("Paris", vec!["transit".into()], 5)
        .await?;
    assert_eq!(evaluation.signals.len(), 0);
    assert!(!writer.anomaly_set_enabled(false).await?.status.enabled);
    Ok(())
}

#[tokio::test]
async fn receive_only_views_preserve_unknown_airtime_and_calibration() -> TestResult {
    use sigy_client::{MusicAirplayWindowSpec, MusicObservationInput, MusicProvenance};
    let temp = tempfile::tempdir()?;
    let service = RunningService::start(temp.path()).await?;
    let client = SigyClient::for_role(temp.path(), ClientRole::Desktop)?;
    let observation = MusicObservationInput {
        id: "play-1".into(),
        recording_id: None,
        source_revision: None,
        start_ms: 10_000,
        duration_seconds: 120,
        title: "夜の駅".into(),
        artist: "東京".into(),
        script_language: Some("ja".into()),
        fingerprint_sha256: None,
        provenance: MusicProvenance::Manual,
        category: None,
        confidence_milli: None,
    };
    let first = client.music_record_observation(observation.clone()).await?;
    let replay = client.music_record_observation(observation).await?;
    assert_eq!(first.observations, replay.observations);
    let saved = client.music_list_observations(None, 10).await?.observations;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].title, "夜の駅");
    assert_eq!(saved[0].confidence_milli, None);
    let spec = MusicAirplayWindowSpec {
        week_start_ms: 0,
        week_end_ms: 604_800_000,
        total_sampled_seconds: 600,
        observed_music_seconds: 120,
        unknown_airtime_seconds: 300,
        panel_source_count: 1,
        stable_panel: true,
    };
    let report = client
        .music_weekly_report(spec)
        .await?
        .weekly_report
        .ok_or("missing weekly report")?;
    assert_eq!(report.raw_observation_count, 1);
    assert_eq!(report.unknown_share_bps, 5000);
    assert_eq!(report.rankings[0].share_of_sampled_bps, 2000);
    verify_signal_views(&client).await?;
    service.stop().await
}

async fn verify_signal_views(client: &SigyClient) -> TestResult {
    use sigy_client::{
        CalibrationState, NumericSampleFormat, ReceiveMode, RfiVerdict, SignalArtifactKind,
        SignalArtifactSpec, SignalCadenceSample,
    };
    let calibration = CalibrationState::UncalibratedRelative;
    let artifact = SignalArtifactSpec {
        id: "local-sample".into(),
        receive_mode: ReceiveMode::ReceiveOnly,
        kind: SignalArtifactKind::IqSamples,
        sample_format: NumericSampleFormat::Cf32Le,
        sample_rate_hz: None,
        center_freq_hz: Some(1_420_405_752),
        bandwidth_hz: None,
        duration_ms: 5000,
        dropped_samples: 0,
        calibration: calibration.clone(),
        provenance_source: "synthetic fixture".into(),
        license: "CC0".into(),
        payload_sha256: "a".repeat(64),
        byte_len: 8192,
        epochs: Vec::new(),
    };
    assert_ne!(client.signal_list_bands().await?.band_profiles.len(), 0);
    let saved = client.signal_register_artifact(artifact).await?.artifacts;
    assert_eq!(saved.len(), 1);
    assert!(saved[0].receive_only);
    assert!(!saved[0].metadata_complete);
    assert_eq!(client.signal_list_artifacts(10).await?.artifacts, saved);
    assert_eq!(
        client.signal_show_artifact("local-sample").await?.artifacts,
        saved
    );
    let frame = client
        .signal_inspect_lora_frame("4004030201000700aabbccdd")
        .await?
        .lora_frame
        .ok_or("missing frame")?;
    assert_eq!(frame.fcnt, Some(7));
    let image = client
        .signal_render_waterfall(
            1_420_000_000,
            1_420_500_000,
            calibration,
            vec![vec![1, 2], vec![3, 4]],
        )
        .await?
        .waterfall
        .ok_or("missing waterfall")?;
    assert_eq!(image.units_label, "relative_counts");
    assert_eq!(image.rows.len(), 2);
    let on = SignalCadenceSample {
        label: "on".into(),
        center_freq_hz: 982_002_000,
        drift_hz_per_s_milli: -90,
        relative_power_milli_db: -84_000,
        noise_floor_milli_db: -100_000,
        duration_ms: 1_800_000,
    };
    let off = SignalCadenceSample {
        label: "off".into(),
        relative_power_milli_db: -90_000,
        ..on.clone()
    };
    let check = client
        .signal_rfi_check(on, off)
        .await?
        .rfi_check
        .ok_or("missing comparison")?;
    assert_eq!(check.verdict, RfiVerdict::LikelyTerrestrialRfi);
    Ok(())
}

#[tokio::test]
async fn local_catalog_reads_and_missing_capture_targets_leave_no_sessions() -> TestResult {
    use sigy_client::{CryptoOperation, RefreshRequest, Retention, WorkbenchOperation};
    let temp = tempfile::tempdir()?;
    let service = RunningService::start(temp.path()).await?;
    let client = SigyClient::for_role(temp.path(), ClientRole::Desktop)?;
    let lessons = client.workbench_lessons().await?;
    assert_ne!(lessons.lessons.len(), 0);
    assert_eq!(
        client
            .workbench_request(WorkbenchOperation::ListLessons {})
            .await?
            .lessons,
        lessons.lessons
    );
    let profiles = client.crypto_profiles().await?;
    assert_ne!(profiles.profiles.len(), 0);
    assert_eq!(profiles.keys.len(), 0);
    assert_eq!(
        client
            .crypto_request(CryptoOperation::ListProfiles {})
            .await?
            .profiles,
        profiles.profiles
    );
    assert!(client.set_budget("invalid scope", "-1").await.is_err());
    let station = "00000000-0000-0000-0000-000000000001";
    assert!(
        client
            .register_station_source(station, "missing:v1", RedirectPolicy::default())
            .await
            .is_err()
    );
    let invalid = RefreshRequest {
        filter: StationFilter::default(),
        limit: 0,
        offset: 0,
        mirror: Some("http://127.0.0.1:1".into()),
        network: NetworkScope::PinnedAddress {
            address: [127, 0, 0, 1].into(),
        },
    };
    assert!(client.refresh_directory("invalid", invalid).await.is_err());
    assert!(client.refresh_directory_status("invalid").await.is_err());
    assert!(
        client
            .start_listen("listen-missing", "missing:v1")
            .await
            .is_err()
    );
    assert!(client.listen_status("listen-missing").await.is_err());
    assert!(client.stop_listen("listen-missing").await.is_err());
    assert!(
        client
            .start_recording(
                "missing-recording",
                "missing:v1",
                60,
                1000,
                Retention::Temporary,
                false
            )
            .await
            .is_err()
    );
    assert!(client.stop_recording("missing-recording").await.is_err());
    assert!(client.list_recordings(None, 10).await?.entries.is_empty());
    assert_eq!(client.playback_list_all().await?.len(), 0);
    assert_eq!(client.read_changes(None, 10, false).await?.entries.len(), 0);
    client.stop_service().await?;
    service.stop().await
}
