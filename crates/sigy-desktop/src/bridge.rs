//! Non-blocking Tokio + `SigyClient` bridge connecting the native desktop UI to `sigy-service`.
//!
//! Uses the shared local service via `sigy-client`. A sibling `sigy listen source` process
//! owns live device output. CLI, `sigy tui`, and `sigy-desktop` coexist on
//! the same machine. Offline report bundle verification runs inside `spawn_blocking`
//! without opening any catalog or contacting any network.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use eframe::egui;
use sigy_client::{
    ClaimPage, ClientRole, MonitorPage, RedirectPolicy, Result, SigyClient, StationFilter, TaskPage,
};
use tokio::sync::{mpsc, watch};

use crate::state::{BackendEvent, DesktopCommand};

const RECORDING_PAGE_LIMIT: u32 = 32;
const TASK_PAGE_LIMIT: u32 = 16;
const SCHEDULE_PAGE_LIMIT: u32 = 32;
const DIAGNOSTICS_TAIL_LIMIT: u32 = 32;
const CHANGES_PAGE_LIMIT: u32 = 32;
const COMMAND_QUEUE_CAPACITY: usize = 64;
const EVENT_QUEUE_CAPACITY: usize = 128;
const EVENT_LONG_POLL_MS: u16 = 1_500;
const STATION_PAGE_LIMIT: u32 = 16;

/// Owned background Tokio runtime driving `SigyClient` commands and IPC v63 push events.
#[derive(Debug)]
pub struct DesktopBridge {
    client: SigyClient,
    cmd_tx: mpsc::Sender<DesktopCommand>,
    event_rx: mpsc::Receiver<BackendEvent>,
    shutdown_tx: watch::Sender<bool>,
    runtime: tokio::runtime::Runtime,
}

impl DesktopBridge {
    /// Start the non-blocking background bridge targeting `data_dir` with a unique `desktop-*`
    /// client identifier.
    ///
    /// # Errors
    /// Fails if OS randomness or the Tokio runtime cannot be initialized.
    pub fn start(data_dir: PathBuf, repaint_ctx: Option<egui::Context>) -> Result<Self> {
        let client = SigyClient::for_role(data_dir, ClientRole::Desktop)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(4)
            .enable_all()
            .build()?;
        let (cmd_tx, cmd_rx) = mpsc::channel(COMMAND_QUEUE_CAPACITY);
        let (event_tx, event_rx) = mpsc::channel(EVENT_QUEUE_CAPACITY);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (event_floor_tx, event_floor_rx) = watch::channel(None::<(u64, Option<u64>)>);

        let notify: Arc<dyn Fn() + Send + Sync> = match repaint_ctx {
            Some(ctx) => Arc::new(move || ctx.request_repaint()),
            None => Arc::new(|| {}),
        };

        runtime.spawn(run_command_loop(
            client.clone(),
            cmd_rx,
            event_tx.clone(),
            Arc::clone(&notify),
            shutdown_rx.clone(),
            event_floor_tx,
        ));
        runtime.spawn(run_event_loop(
            client.clone(),
            event_tx,
            notify,
            shutdown_rx,
            event_floor_rx,
        ));

        Ok(Self {
            client,
            cmd_tx,
            event_rx,
            shutdown_tx,
            runtime,
        })
    }

    /// Unique `desktop-*` client identifier sent on playback ownership and disconnect calls.
    #[must_use]
    pub fn client_id(&self) -> &str {
        self.client.client_id().as_str()
    }

    /// Non-blocking dispatch of one [`DesktopCommand`] to the background client worker.
    ///
    /// # Errors
    ///
    /// Returns the command when the queue is full or the worker is gone so the UI can
    /// clear a station load that would otherwise stay pending.
    pub fn send(&self, command: DesktopCommand) -> std::result::Result<(), Box<DesktopCommand>> {
        self.cmd_tx
            .try_send(command)
            .map_err(|err| Box::new(err.into_inner()))
    }

    /// Drain all pending [`BackendEvent`] messages ready for the UI frame without blocking.
    pub fn drain_events(&mut self) -> Vec<BackendEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.event_rx.try_recv() {
            events.push(event);
        }
        events
    }

    /// Cleanly detach only this desktop window's playback sessions and stop background tasks
    /// without disturbing CLI, `sigy tui`, or running service captures.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        let client = self.client.clone();
        self.runtime.block_on(async move {
            let _ = tokio::time::timeout(Duration::from_secs(2), client.disconnect()).await;
        });
    }
}

// Keep stdin outside Child: wait() closes any stdin it still owns. Dropping
// this handle also cancels playback when the window or process exits.
struct LivePlayer {
    id: String,
    child: tokio::process::Child,
    cancel: Option<tokio::process::ChildStdin>,
}

fn append_excerpt(
    command: &mut tokio::process::Command,
    recordings: &[sigy_service::storage::dvr::Recording],
    id: &str,
    start: u64,
    end: u64,
) -> std::result::Result<(), String> {
    if !recordings.iter().any(|r| {
        r.id == id
            && start < end
            && crate::timeline::preview_end(r, start, u64::MAX).is_some_and(|limit| end <= limit)
    }) {
        return Err(
            "This excerpt is unavailable. Select audio within one retained segment in Radio DVR."
                .into(),
        );
    }
    command.args([
        "file",
        id,
        "--seek-us",
        &start.to_string(),
        "--end-us",
        &end.to_string(),
    ]);
    Ok(())
}

impl LivePlayer {
    async fn start(
        client: &SigyClient,
        request: &DesktopCommand,
        id: &str,
        busy: bool,
    ) -> std::result::Result<Self, String> {
        if busy {
            return Err("Stop the current audio before starting another player.".into());
        }
        let path = std::env::current_exe()
            .map_err(|e| e.to_string())?
            .with_file_name(if cfg!(windows) { "sigy.exe" } else { "sigy" });
        if !path.is_file() {
            return Err("Install sigy beside sigy-desktop for audio playback.".into());
        }
        let mut command = tokio::process::Command::new(path);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        command
            .arg("--data-dir")
            .arg(client.data_dir())
            .arg("listen");
        match request {
            DesktopCommand::StartStationListen {
                station_id,
                source_revision,
                ..
            } => {
                client
                    .register_station_source(station_id, source_revision, RedirectPolicy::Deny)
                    .await
                    .map_err(|e| e.to_string())?;
                command.args(["source", id, "--revision", source_revision]);
            }
            DesktopCommand::PlayFinding {
                monitor, finding, ..
            } => {
                let request = sigy_service::recordings::new_retained_request_id()
                    .map_err(|e| e.to_string())?;
                command.args(["finding", monitor, finding, "--request", &request]);
            }
            DesktopCommand::PlayExcerpt {
                recording_id,
                start_us,
                end_us,
                ..
            } => {
                let page = client
                    .show_recording(recording_id)
                    .await
                    .map_err(|e| e.to_string())?;
                append_excerpt(
                    &mut command,
                    &page.entries,
                    recording_id,
                    *start_us,
                    *end_us,
                )?;
            }
            _ => return Err("Invalid playback request.".into()),
        }
        let mut child = command
            .args(["--destination", "system", "--cancel-on-stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not launch the audio player: {e}"))?;
        Ok(Self {
            id: id.into(),
            cancel: child.stdin.take(),
            child,
        })
    }

    async fn finish(&mut self) -> BackendEvent {
        let error = match self.child.wait().await {
            Ok(status) if status.success() || self.cancel.is_none() => None,
            Ok(_) => Some(
                "Playback failed. Check audio availability, FFmpeg and the system output device."
                    .into(),
            ),
            Err(err) => Some(format!("Audio player error: {err}")),
        };
        BackendEvent::ListenEnded {
            id: self.id.clone(),
            error,
        }
    }
}

async fn run_command_loop(
    client: SigyClient,
    mut cmd_rx: mpsc::Receiver<DesktopCommand>,
    event_tx: mpsc::Sender<BackendEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: watch::Receiver<bool>,
    event_floor_tx: watch::Sender<Option<(u64, Option<u64>)>>,
) {
    let mut player: Option<LivePlayer> = None;
    loop {
        let command = tokio::select! {
            event = async {
                match player.as_mut() {
                    Some(active) => active.finish().await,
                    None => std::future::pending().await,
                }
            } => {
                player = None;
                emit(&event_tx, &notify, event).await;
                continue;
            }
            _ = shutdown.changed() => break,
            cmd = cmd_rx.recv() => match cmd {
                Some(cmd) => cmd,
                None => break,
            }
        };
        execute_command(
            &client,
            command,
            &event_tx,
            &notify,
            &event_floor_tx,
            &mut player,
        )
        .await;
    }
}

async fn execute_command(
    client: &SigyClient,
    command: DesktopCommand,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
    event_floor_tx: &watch::Sender<Option<(u64, Option<u64>)>>,
    player: &mut Option<LivePlayer>,
) {
    match command {
        DesktopCommand::RefreshAll {
            filter,
            favorites_only,
            generation,
        } => {
            refresh_all(
                client,
                filter,
                favorites_only,
                generation,
                event_tx,
                notify,
                event_floor_tx,
            )
            .await;
        }
        DesktopCommand::ReadFindings { .. }
        | DesktopCommand::CompareSources(_)
        | DesktopCommand::LoadNews
        | DesktopCommand::ChangeNews(_) => {
            news_command(client, command, event_tx, notify).await;
        }
        DesktopCommand::SearchStations { .. }
        | DesktopCommand::SetFavorite { .. }
        | DesktopCommand::RefreshRecordings => {
            execute_station_command(client, command, event_tx, notify).await;
        }
        DesktopCommand::PlaybackAttach { .. }
        | DesktopCommand::PlaybackPause { .. }
        | DesktopCommand::PlaybackSeek { .. }
        | DesktopCommand::PlaybackLive { .. }
        | DesktopCommand::PlaybackDetach { .. }
        | DesktopCommand::RefreshPlaybackSessions => {
            execute_playback_command(client, command, event_tx, notify).await;
        }
        DesktopCommand::LoadTranscript { .. }
        | DesktopCommand::SearchArchive { .. }
        | DesktopCommand::CompareRevisions { .. }
        | DesktopCommand::LoadDependencies { .. } => {
            execute_reader_command(client, command, event_tx, notify).await;
        }
        DesktopCommand::RefreshMonitorsAndClaims
        | DesktopCommand::InspectMonitor { .. }
        | DesktopCommand::LoadFinding { .. }
        | DesktopCommand::LoadBriefing { .. }
        | DesktopCommand::InspectClaim { .. } => {
            execute_watch_command(client, command, event_tx, notify).await;
        }
        DesktopCommand::RefreshTasksAndSchedules
        | DesktopCommand::InspectTask { .. }
        | DesktopCommand::InspectTaskPlan { .. }
        | DesktopCommand::VerifyReportBundle { .. }
        | DesktopCommand::RefreshDiagnostics { .. } => {
            execute_tasks_and_system_command(client, command, event_tx, notify).await;
        }
        DesktopCommand::InitLocalLibrary
        | DesktopCommand::StartLocalService
        | DesktopCommand::RefreshDirectory { .. }
        | DesktopCommand::RefreshChanges => {
            execute_lifecycle_and_refresh_command(client, command, event_tx, notify).await;
        }
        ref request @ (DesktopCommand::StartStationListen { ref listen_id, .. }
        | DesktopCommand::PlayFinding { ref listen_id, .. }
        | DesktopCommand::PlayExcerpt { ref listen_id, .. }) => {
            match LivePlayer::start(client, request, listen_id, player.is_some()).await {
                Ok(active) => *player = Some(active),
                Err(message) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::ListenEnded {
                            id: listen_id.clone(),
                            error: Some(message),
                        },
                    )
                    .await;
                }
            }
        }
        DesktopCommand::StopListen { listen_id } => {
            if let Some(active) = player.as_mut().filter(|p| p.id == listen_id) {
                active.cancel.take();
            }
        }
        DesktopCommand::StartStationRecording { .. } | DesktopCommand::StopRecording { .. } => {
            execute_media_action_command(client, command, event_tx, notify).await;
        }
    }
}

async fn news_command(
    client: &SigyClient,
    command: DesktopCommand,
    tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    use crate::signals::{Change, compare::Results};
    if let DesktopCommand::ReadFindings {
        generation,
        selection,
    } = command
    {
        let result = if let Some((monitor, id)) = selection {
            client
                .news_show_finding(&monitor, &id)
                .await
                .map_err(|e| e.to_string())
                .and_then(|s| {
                    s.finding
                        .map(|v| Results::Detail(Arc::new(v)))
                        .ok_or_else(|| "Missing finding".to_owned())
                })
        } else {
            client
                .news_list_findings(None, 50)
                .await
                .map(|s| Results::Saved(s.findings.into()))
                .map_err(|e| e.to_string())
        };
        emit(tx, notify, BackendEvent::Compared { generation, result }).await;
        return;
    }
    if let DesktopCommand::CompareSources(q) = command {
        let result = client
            .news_corroborate(&q.term, q.city.as_deref(), q.country.as_deref(), q.hours)
            .await
            .map_err(|e| e.to_string())
            .and_then(|s| {
                s.corroboration
                    .map(|report| Results::Ready(Arc::new(report)))
                    .ok_or_else(|| "Missing comparison".to_owned())
            });
        emit(
            tx,
            notify,
            BackendEvent::Compared {
                generation: q.generation,
                result,
            },
        )
        .await;
        return;
    }
    if let DesktopCommand::ChangeNews(change) = command {
        let result = match change {
            Change::Cite(spec) => {
                let id = format!("{} / {}", spec.monitor_id, spec.finding_id);
                let event = match client.news_publish_finding(*spec).await {
                    Ok(_) => BackendEvent::CitationSaved(id),
                    Err(e) => BackendEvent::Error(e.to_string()),
                };
                emit(tx, notify, event).await;
                return;
            }
            Change::Add(spec) => client.news_add_source(*spec).await.map(|_| true),
            Change::Fetch { id, .. } => client.news_refresh(&id, false).await.map(|_| false),
        };
        match result {
            Ok(added) => emit(tx, notify, BackendEvent::NewsChanged(added)).await,
            Err(err) => {
                emit(tx, notify, BackendEvent::NewsLoaded(Err(err.to_string()))).await;
                return;
            }
        }
    }
    let result = crate::signals::load(client)
        .await
        .map_err(|e| e.to_string());
    emit(tx, notify, BackendEvent::NewsLoaded(result)).await;
}

async fn execute_station_command(
    client: &SigyClient,
    command: DesktopCommand,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match command {
        DesktopCommand::SearchStations {
            filter,
            favorites_only,
            after,
            generation,
        } => match client
            .search_stations(filter, favorites_only, after, STATION_PAGE_LIMIT)
            .await
        {
            Ok(page) => {
                emit(
                    event_tx,
                    notify,
                    BackendEvent::StationsLoaded {
                        page: Box::new(page),
                        generation,
                    },
                )
                .await;
            }
            Err(err) => {
                emit(
                    event_tx,
                    notify,
                    BackendEvent::StationsFailed {
                        message: err.to_string(),
                        generation,
                    },
                )
                .await;
            }
        },
        DesktopCommand::SetFavorite { id, favorite } => {
            match client.set_favorite(id.clone(), favorite).await {
                Ok(()) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::Notice(if favorite {
                            format!("Saved station {id} to favorites.")
                        } else {
                            format!("Removed station {id} from favorites.")
                        }),
                    )
                    .await;
                }
                Err(err) => {
                    emit(event_tx, notify, BackendEvent::Error(err.to_string())).await;
                }
            }
        }
        DesktopCommand::RefreshRecordings => {
            match client.list_recordings(None, RECORDING_PAGE_LIMIT).await {
                Ok(page) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::RecordingsLoaded(Box::new(page)),
                    )
                    .await;
                }
                Err(err) => {
                    emit(event_tx, notify, BackendEvent::Error(err.to_string())).await;
                }
            }
        }
        _ => {}
    }
}

async fn execute_playback_command(
    client: &SigyClient,
    command: DesktopCommand,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match command {
        DesktopCommand::PlaybackAttach {
            session_id,
            recording_id,
        } => {
            emit_playback(
                client.playback_attach(session_id, recording_id).await,
                event_tx,
                notify,
            )
            .await;
        }
        DesktopCommand::PlaybackPause { session_id } => {
            emit_playback(client.playback_pause(session_id).await, event_tx, notify).await;
        }
        DesktopCommand::PlaybackSeek {
            session_id,
            seek_us,
        } => {
            emit_playback(
                client.playback_seek(session_id, seek_us).await,
                event_tx,
                notify,
            )
            .await;
        }
        DesktopCommand::PlaybackLive { session_id } => {
            emit_playback(client.playback_live(session_id).await, event_tx, notify).await;
        }
        DesktopCommand::PlaybackDetach { session_id } => {
            emit_playback(client.playback_detach(session_id).await, event_tx, notify).await;
        }
        DesktopCommand::RefreshPlaybackSessions => match client.playback_list_mine().await {
            Ok(list) => {
                emit(event_tx, notify, BackendEvent::PlaybackSessionsLoaded(list)).await;
            }
            Err(err) => {
                emit(event_tx, notify, BackendEvent::Error(err.to_string())).await;
            }
        },
        _ => {}
    }
}

async fn execute_reader_command(
    client: &SigyClient,
    command: DesktopCommand,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match command {
        DesktopCommand::LoadTranscript {
            id,
            revision,
            target,
        } => load_transcript(client, id, revision, target, event_tx, notify).await,
        DesktopCommand::SearchArchive { query, generation } => {
            let result = client
                .archive_search(query)
                .await
                .map(Box::new)
                .map_err(|e| e.to_string());
            emit(
                event_tx,
                notify,
                BackendEvent::ArchiveSearchLoaded { generation, result },
            )
            .await;
        }
        DesktopCommand::CompareRevisions {
            id,
            left_revision,
            right_revision,
            transcript_revision,
            target,
        } => match client
            .compare_revisions(
                id,
                left_revision,
                right_revision,
                transcript_revision,
                target,
            )
            .await
        {
            Ok(diff) => {
                emit(
                    event_tx,
                    notify,
                    BackendEvent::RevisionComparisonLoaded(Box::new(diff)),
                )
                .await;
            }
            Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
        },
        DesktopCommand::LoadDependencies {
            id,
            transcript_revision,
        } => match client.revision_dependencies(id, transcript_revision).await {
            Ok(deps) => {
                emit(
                    event_tx,
                    notify,
                    BackendEvent::RevisionDependenciesLoaded(Box::new(deps)),
                )
                .await;
            }
            Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
        },
        _ => {}
    }
}

async fn execute_watch_command(
    client: &SigyClient,
    command: DesktopCommand,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match command {
        DesktopCommand::RefreshMonitorsAndClaims => {
            refresh_monitors_and_claims(client, event_tx, notify).await;
        }
        DesktopCommand::InspectMonitor { id, from_ms, to_ms } => {
            match client.show_monitor(id.clone(), None).await {
                Ok(MonitorPage::Monitor { monitor, .. }) => {
                    let mut notes = Vec::new();
                    let coverage = match client.monitor_coverage(id.clone(), from_ms, to_ms).await {
                        Ok(page) => Some(Box::new(page)),
                        Err(err) => {
                            notes.push(format!("coverage: {err}"));
                            None
                        }
                    };
                    let matches = match client.monitor_matches(id, from_ms, to_ms).await {
                        Ok(page) => Some(Box::new(page)),
                        Err(err) => {
                            notes.push(format!("matches: {err}"));
                            None
                        }
                    };
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::MonitorDetailLoaded {
                            monitor: Box::new(monitor),
                            coverage,
                            matches,
                        },
                    )
                    .await;
                    emit_partial_errors(event_tx, notify, notes).await;
                }
                Ok(_) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::Error("unexpected monitor page variant".into()),
                    )
                    .await;
                }
                Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
            }
        }
        DesktopCommand::LoadFinding { monitor, finding } => {
            match client.show_finding(monitor, finding).await {
                Ok(page) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::FindingLoaded(Box::new(page)),
                    )
                    .await;
                }
                Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
            }
        }
        DesktopCommand::LoadBriefing { monitor, briefing } => {
            match client.show_briefing(monitor, briefing).await {
                Ok(page) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::BriefingLoaded(Box::new(page)),
                    )
                    .await;
                }
                Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
            }
        }
        DesktopCommand::InspectClaim { id } => match client.show_claim(id).await {
            Ok(claim) => emit(event_tx, notify, BackendEvent::ClaimLoaded(Box::new(claim))).await,
            Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
        },
        _ => {}
    }
}

async fn execute_tasks_and_system_command(
    client: &SigyClient,
    command: DesktopCommand,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match command {
        DesktopCommand::RefreshTasksAndSchedules => {
            refresh_tasks_and_schedules(client, event_tx, notify).await;
        }
        DesktopCommand::InspectTask { id } => match client.show_task(id.clone()).await {
            Ok(task) => {
                let mut notes = Vec::new();
                let evidence = match client.task_evidence(id).await {
                    Ok(page) => page.map(Box::new),
                    Err(err) => {
                        notes.push(format!("evidence: {err}"));
                        None
                    }
                };
                emit(
                    event_tx,
                    notify,
                    BackendEvent::TaskDetailLoaded {
                        task: Box::new(task),
                        evidence,
                    },
                )
                .await;
                emit_partial_errors(event_tx, notify, notes).await;
            }
            Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
        },
        DesktopCommand::InspectTaskPlan { plan_id } => {
            match client.task_plan_status(plan_id).await {
                Ok(plan) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::TaskPlanLoaded(Box::new(plan)),
                    )
                    .await;
                }
                Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
            }
        }
        DesktopCommand::VerifyReportBundle { path } => {
            let outcome = tokio::task::spawn_blocking(move || {
                sigy_service::report_bundle::verify(std::path::Path::new(&path))
                    .map(Box::new)
                    .map_err(|err| err.to_string())
            })
            .await
            .unwrap_or_else(|_| Err("bundle verification worker cancelled".into()));
            emit(
                event_tx,
                notify,
                BackendEvent::ReportBundleVerified(outcome),
            )
            .await;
        }
        DesktopCommand::RefreshDiagnostics { limit } => {
            match client.diagnostics_tail(Some(limit)).await {
                Ok(page) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::DiagnosticsLoaded(Box::new(page)),
                    )
                    .await;
                }
                Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
            }
        }
        _ => {}
    }
}

async fn emit_playback(
    result: Result<sigy_client::PlaybackView>,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match result {
        Ok(view) => emit(event_tx, notify, BackendEvent::PlaybackUpdated(view)).await,
        Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
    }
}

async fn refresh_all(
    client: &SigyClient,
    filter: StationFilter,
    favorites_only: bool,
    generation: u64,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
    event_floor_tx: &watch::Sender<Option<(u64, Option<u64>)>>,
) {
    match client.load_workspace_summary().await {
        Ok(summary) => {
            let _ = event_floor_tx.send(Some((summary.event_cursor, summary.event_epoch)));
            emit(
                event_tx,
                notify,
                BackendEvent::WorkspaceLoaded(Box::new(summary)),
            )
            .await;
        }
        Err(err) => {
            let reason = err.to_string();
            emit(
                event_tx,
                notify,
                BackendEvent::ServiceEvents(sigy_client::EventUpdate::Disconnected(reason.clone())),
            )
            .await;
            emit(
                event_tx,
                notify,
                BackendEvent::StationsFailed {
                    message: reason,
                    generation,
                },
            )
            .await;
            return;
        }
    }
    match client
        .search_stations(filter, favorites_only, None, STATION_PAGE_LIMIT)
        .await
    {
        Ok(stations) => {
            emit(
                event_tx,
                notify,
                BackendEvent::StationsLoaded {
                    page: Box::new(stations),
                    generation,
                },
            )
            .await;
        }
        Err(err) => {
            emit(
                event_tx,
                notify,
                BackendEvent::StationsFailed {
                    message: err.to_string(),
                    generation,
                },
            )
            .await;
        }
    }
    match client.list_recordings(None, RECORDING_PAGE_LIMIT).await {
        Ok(recordings) => {
            emit(
                event_tx,
                notify,
                BackendEvent::RecordingsLoaded(Box::new(recordings)),
            )
            .await;
        }
        Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
    }
    news_command(client, DesktopCommand::LoadNews, event_tx, notify).await;
    refresh_monitors_and_claims(client, event_tx, notify).await;
    refresh_tasks_and_schedules(client, event_tx, notify).await;
    refresh_changes(client, event_tx, notify).await;
    match client.diagnostics_tail(Some(DIAGNOSTICS_TAIL_LIMIT)).await {
        Ok(diag) => {
            emit(
                event_tx,
                notify,
                BackendEvent::DiagnosticsLoaded(Box::new(diag)),
            )
            .await;
        }
        Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
    }
}

async fn refresh_monitors_and_claims(
    client: &SigyClient,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match client.list_monitors().await {
        Ok(MonitorPage::List { ids }) => {
            emit(event_tx, notify, BackendEvent::MonitorListLoaded(ids)).await;
        }
        Ok(_) => {}
        Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
    }
    match client.list_claims().await {
        Ok(ClaimPage::List { ids }) => {
            emit(event_tx, notify, BackendEvent::ClaimListLoaded(ids)).await;
        }
        Ok(_) => {}
        Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
    }
}

async fn refresh_tasks_and_schedules(
    client: &SigyClient,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match client.list_tasks(None, TASK_PAGE_LIMIT).await {
        Ok(TaskPage::List { ids, .. }) => {
            emit(event_tx, notify, BackendEvent::TaskListLoaded(ids)).await;
        }
        Ok(_) => {}
        Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
    }
    match client.list_planner_profiles().await {
        Ok(profiles) => {
            emit(
                event_tx,
                notify,
                BackendEvent::PlannerProfilesLoaded(profiles),
            )
            .await;
        }
        Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
    }
    match client.list_schedules(None, SCHEDULE_PAGE_LIMIT).await {
        Ok(schedules) => {
            emit(
                event_tx,
                notify,
                BackendEvent::SchedulesLoaded(Box::new(schedules)),
            )
            .await;
        }
        Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
    }
}

async fn run_event_loop(
    client: SigyClient,
    event_tx: mpsc::Sender<BackendEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: watch::Receiver<bool>,
    mut event_floor: watch::Receiver<Option<(u64, Option<u64>)>>,
) {
    let (cursor, epoch) = loop {
        if *shutdown.borrow() {
            return;
        }
        if let Some(floor) = *event_floor.borrow_and_update() {
            break floor;
        }
        tokio::select! {
            _ = shutdown.changed() => return,
            changed = event_floor.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            () = tokio::time::sleep(Duration::from_millis(1_500)) => {
                // If sigy-service was offline at startup, probe periodically so starting
                // the service externally transitions the desktop back to Connected.
                if let Ok(status) = client.status().await {
                    break (status.event_cursor.unwrap_or(0), status.event_epoch);
                }
            }
        }
    };
    let mut stream = client.event_stream_with_epoch(cursor, epoch);
    loop {
        if *shutdown.borrow() {
            break;
        }
        let update = tokio::select! {
            _ = shutdown.changed() => break,
            changed = event_floor.changed() => {
                if changed.is_err() {
                    break;
                }
                if let Some((new_cursor, new_epoch)) = *event_floor.borrow_and_update() {
                    stream.reset_cursor_with_epoch(new_cursor, new_epoch);
                }
                continue;
            }
            update = stream.next_update(EVENT_LONG_POLL_MS) => update,
        };
        let is_disconnected = matches!(
            update,
            sigy_client::EventUpdate::Disconnected(_) | sigy_client::EventUpdate::ServiceStopping
        );
        emit(&event_tx, &notify, BackendEvent::ServiceEvents(update)).await;
        if is_disconnected {
            tokio::select! {
                _ = shutdown.changed() => break,
                () = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        }
    }
}

async fn emit(
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
    event: BackendEvent,
) {
    if event_tx.send(event).await.is_ok() {
        notify();
    }
}

async fn emit_partial_errors(
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
    notes: Vec<String>,
) {
    if notes.is_empty() {
        return;
    }
    emit(event_tx, notify, BackendEvent::Error(notes.join("; "))).await;
}

async fn load_transcript(
    client: &SigyClient,
    id: String,
    revision: Option<i64>,
    target: Option<String>,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    let transcript = match client.transcript_cues(id.clone(), revision, None).await {
        Ok(transcript) => transcript,
        Err(err) => {
            emit(event_tx, notify, BackendEvent::Error(err.to_string())).await;
            return;
        }
    };
    let tr_rev = Some(transcript.transcript.revision);
    let mut notes = Vec::new();
    let translation = if target.is_some() {
        match client
            .translation_cues(id.clone(), tr_rev, None, target, None)
            .await
        {
            Ok(page) => Some(Box::new(page)),
            Err(err) => {
                notes.push(format!("translation: {err}"));
                None
            }
        }
    } else {
        None
    };
    let dependencies = match client.revision_dependencies(id, tr_rev).await {
        Ok(deps) => Some(Box::new(deps)),
        Err(err) => {
            notes.push(format!("dependencies: {err}"));
            None
        }
    };
    emit(
        event_tx,
        notify,
        BackendEvent::TranscriptLoaded {
            transcript: Box::new(transcript),
            translation,
            dependencies,
        },
    )
    .await;
    emit_partial_errors(event_tx, notify, notes).await;
}

async fn refresh_changes(
    client: &SigyClient,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    if let Ok(page) = client.read_changes(None, CHANGES_PAGE_LIMIT, true).await {
        emit(
            event_tx,
            notify,
            BackendEvent::ChangesLoaded(Box::new(page)),
        )
        .await;
    }
}

async fn execute_lifecycle_and_refresh_command(
    client: &SigyClient,
    command: DesktopCommand,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match command {
        DesktopCommand::InitLocalLibrary => {
            run_cli_lifecycle(
                client,
                &["library", "init"],
                "Initialized local Sigy library.",
                event_tx,
                notify,
            )
            .await;
        }
        DesktopCommand::StartLocalService => {
            run_cli_lifecycle(
                client,
                &["service", "start"],
                "Started shared local sigy-service.",
                event_tx,
                notify,
            )
            .await;
        }
        DesktopCommand::RefreshDirectory { request } => {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let id = format!("desk-dir-{stamp}");
            match client.refresh_directory(id, request).await {
                Ok(status) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::DirectoryRefreshed(Box::new(status)),
                    )
                    .await;
                }
                Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
            }
        }
        DesktopCommand::RefreshChanges => {
            refresh_changes(client, event_tx, notify).await;
        }
        _ => {}
    }
}

async fn execute_media_action_command(
    client: &SigyClient,
    command: DesktopCommand,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match command {
        DesktopCommand::StartStationRecording {
            station_id,
            recording_id,
            source_revision,
            duration_seconds,
            maximum_bytes,
            retention,
        } => {
            if let Err(err) = client
                .register_station_source(&station_id, &source_revision, RedirectPolicy::Deny)
                .await
            {
                emit(event_tx, notify, BackendEvent::Error(err.to_string())).await;
                return;
            }
            match client
                .start_recording(
                    recording_id,
                    source_revision,
                    duration_seconds,
                    maximum_bytes,
                    retention,
                    true,
                )
                .await
            {
                Ok(page) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::RecordingsLoaded(Box::new(page)),
                    )
                    .await;
                }
                Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
            }
        }
        DesktopCommand::StopRecording { recording_id } => {
            match client.stop_recording(recording_id).await {
                Ok(page) => {
                    emit(
                        event_tx,
                        notify,
                        BackendEvent::RecordingsLoaded(Box::new(page)),
                    )
                    .await;
                }
                Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())).await,
            }
        }
        _ => {}
    }
}

async fn run_cli_lifecycle(
    client: &SigyClient,
    args: &'static [&'static str],
    success_notice: &str,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    let dir = client.data_dir().to_path_buf();
    let outcome = tokio::task::spawn_blocking(move || invoke_sibling_sigy(&dir, args)).await;
    match outcome {
        Ok(Ok(())) => {
            let library_exists = client.data_dir().join("catalog.sqlite3").exists();
            emit(
                event_tx,
                notify,
                BackendEvent::LocalLifecycleCompleted {
                    library_exists,
                    notice: success_notice.to_owned(),
                },
            )
            .await;
        }
        Ok(Err(message)) => {
            emit(event_tx, notify, BackendEvent::Error(message)).await;
        }
        Err(_) => {
            emit(
                event_tx,
                notify,
                BackendEvent::Error("local sigy CLI task did not complete".into()),
            )
            .await;
        }
    }
}

fn find_sigy_binary() -> PathBuf {
    let exe_name = if cfg!(windows) { "sigy.exe" } else { "sigy" };
    if let Ok(current) = std::env::current_exe()
        && let Some(dir) = current.parent()
    {
        let sibling = dir.join(exe_name);
        if sibling.is_file() {
            return sibling;
        }
        if let Some(target_dir) = dir.parent() {
            let up = target_dir.join(exe_name);
            if up.is_file() {
                return up;
            }
        }
    }
    PathBuf::from(exe_name)
}

fn invoke_sibling_sigy(data_dir: &Path, args: &[&str]) -> std::result::Result<(), String> {
    let bin = find_sigy_binary();
    let mut child = Command::new(&bin)
        .arg("--data-dir")
        .arg(data_dir)
        .arg("--json")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to launch {}: {err}", bin.display()))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("sigy command timed out after 15 seconds".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(err) => return Err(format!("could not monitor sigy child: {err}")),
        }
    };
    if status.success() {
        return Ok(());
    }
    let output = child.wait_with_output().ok();
    let detail = output
        .as_ref()
        .map(|o| {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
            if err.is_empty() {
                String::from_utf8_lossy(&o.stdout).trim().to_owned()
            } else {
                err
            }
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("sigy exited with status {status}"));
    Err(detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_arguments_require_the_same_retained_recording() -> std::result::Result<(), String> {
        let mut cmd = tokio::process::Command::new("sigy");
        let mut entries = [crate::timeline::fixture::sample_recording()];
        for (id, start, end) in [
            ("other", 0, 5),
            ("rec-1", 5, 5),
            ("rec-1", 4, 2),
            ("rec-1", 0, 10_000_001),
            ("rec-1", 12_000_000, 15_000_000),
        ] {
            assert!(append_excerpt(&mut cmd, &entries, id, start, end).is_err());
        }
        entries[0].intervals[0].released = true;
        assert!(append_excerpt(&mut cmd, &entries, "rec-1", 0, 1).is_err());
        append_excerpt(&mut cmd, &entries, "rec-1", 15_000_123, 25_000_000)?;
        assert_eq!(
            cmd.as_std().get_args().collect::<Vec<_>>(),
            [
                "file",
                "rec-1",
                "--seek-us",
                "15000123",
                "--end-us",
                "25000000"
            ]
        );
        Ok(())
    }

    #[test]
    fn child_waiting_for_pipe_close() -> std::io::Result<()> {
        use std::io::Read;
        if std::env::var_os("SIGY_TEST_PLAYER_PIPE").is_some() {
            assert_eq!(std::io::stdin().read(&mut [0_u8])?, 0);
        }
        Ok(())
    }

    #[tokio::test]
    async fn waiting_does_not_close_player_but_stop_does() -> std::io::Result<()> {
        let mut child = tokio::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "bridge::tests::child_waiting_for_pipe_close"])
            .env("SIGY_TEST_PLAYER_PIPE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut player = LivePlayer {
            id: "live".into(),
            cancel: child.stdin.take(),
            child,
        };
        assert!(player.cancel.is_some());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), player.finish())
                .await
                .is_err()
        );
        player.cancel.take();
        let ended = tokio::time::timeout(Duration::from_secs(15), player.finish()).await?;
        assert!(matches!(ended,BackendEvent::ListenEnded{id,error:None} if id=="live"));
        Ok(())
    }
}
