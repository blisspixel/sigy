//! Non-blocking Tokio + `SigyClient` bridge connecting the native desktop UI to `sigy-service`.
//!
//! Holds ZERO SQLite catalog or `Library` lock handles. All state reads, playback actions,
//! cursor-based event streaming, and clean per-client disconnect go exclusively through
//! `sigy-client` over IPC v63 so CLI, `sigy tui`, and `sigy-desktop` coexist cleanly on
//! the same machine.

use std::{path::PathBuf, sync::Arc, time::Duration};

use eframe::egui;
use sigy_client::{ClientRole, Result, SigyClient, StationFilter};
use tokio::sync::{mpsc, watch};

use crate::state::{BackendEvent, DesktopCommand};

const COMMAND_QUEUE_CAPACITY: usize = 32;
const EVENT_QUEUE_CAPACITY: usize = 64;
const EVENT_LONG_POLL_MS: u16 = 1_500;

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
        ));
        runtime.spawn(run_event_loop(
            client.clone(),
            event_tx,
            notify,
            shutdown_rx,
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
    pub fn send(&self, command: DesktopCommand) {
        let _ = self.cmd_tx.try_send(command);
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

async fn run_command_loop(
    client: SigyClient,
    mut cmd_rx: mpsc::Receiver<DesktopCommand>,
    event_tx: mpsc::Sender<BackendEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        let command = tokio::select! {
            _ = shutdown.changed() => break,
            cmd = cmd_rx.recv() => match cmd {
                Some(cmd) => cmd,
                None => break,
            }
        };
        execute_command(&client, command, &event_tx, &notify).await;
    }
}

async fn execute_command(
    client: &SigyClient,
    command: DesktopCommand,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match command {
        DesktopCommand::RefreshAll {
            filter,
            favorites_only,
        } => {
            refresh_all(client, filter, favorites_only, event_tx, notify).await;
        }
        DesktopCommand::SearchStations {
            filter,
            favorites_only,
        } => match client
            .search_stations(filter, favorites_only, None, 64)
            .await
        {
            Ok(page) => emit(
                event_tx,
                notify,
                BackendEvent::StationsLoaded(Box::new(page)),
            ),
            Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())),
        },
        DesktopCommand::RefreshRecordings => match client.list_recordings(None, 32).await {
            Ok(page) => emit(
                event_tx,
                notify,
                BackendEvent::RecordingsLoaded(Box::new(page)),
            ),
            Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())),
        },
        DesktopCommand::PlaybackAttach {
            session_id,
            recording_id,
        } => match client.playback_attach(session_id, recording_id).await {
            Ok(view) => emit(event_tx, notify, BackendEvent::PlaybackUpdated(view)),
            Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())),
        },
        DesktopCommand::PlaybackPause { session_id } => {
            match client.playback_pause(session_id).await {
                Ok(view) => emit(event_tx, notify, BackendEvent::PlaybackUpdated(view)),
                Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())),
            }
        }
        DesktopCommand::PlaybackSeek {
            session_id,
            seek_us,
        } => match client.playback_seek(session_id, seek_us).await {
            Ok(view) => emit(event_tx, notify, BackendEvent::PlaybackUpdated(view)),
            Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())),
        },
        DesktopCommand::PlaybackLive { session_id } => match client.playback_live(session_id).await
        {
            Ok(view) => emit(event_tx, notify, BackendEvent::PlaybackUpdated(view)),
            Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())),
        },
        DesktopCommand::PlaybackDetach { session_id } => {
            match client.playback_detach(session_id).await {
                Ok(view) => emit(event_tx, notify, BackendEvent::PlaybackUpdated(view)),
                Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())),
            }
        }
        DesktopCommand::RefreshPlaybackSessions => match client.playback_list_mine().await {
            Ok(list) => emit(event_tx, notify, BackendEvent::PlaybackSessionsLoaded(list)),
            Err(err) => emit(event_tx, notify, BackendEvent::Error(err.to_string())),
        },
    }
}

async fn refresh_all(
    client: &SigyClient,
    filter: StationFilter,
    favorites_only: bool,
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
) {
    match client.load_workspace_summary().await {
        Ok(summary) => emit(
            event_tx,
            notify,
            BackendEvent::WorkspaceLoaded(Box::new(summary)),
        ),
        Err(err) => {
            emit(event_tx, notify, BackendEvent::Error(err.to_string()));
            return;
        }
    }
    if let Ok(stations) = client
        .search_stations(filter, favorites_only, None, 64)
        .await
    {
        emit(
            event_tx,
            notify,
            BackendEvent::StationsLoaded(Box::new(stations)),
        );
    }
    if let Ok(recordings) = client.list_recordings(None, 32).await {
        emit(
            event_tx,
            notify,
            BackendEvent::RecordingsLoaded(Box::new(recordings)),
        );
    }
}

async fn run_event_loop(
    client: SigyClient,
    event_tx: mpsc::Sender<BackendEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut stream = client.event_stream(0);
    loop {
        if *shutdown.borrow() {
            break;
        }
        let update = tokio::select! {
            _ = shutdown.changed() => break,
            update = stream.next_update(EVENT_LONG_POLL_MS) => update,
        };
        let is_disconnected = matches!(
            update,
            sigy_client::EventUpdate::Disconnected(_) | sigy_client::EventUpdate::ServiceStopping
        );
        emit(&event_tx, &notify, BackendEvent::ServiceEvents(update));
        if is_disconnected {
            tokio::select! {
                _ = shutdown.changed() => break,
                () = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        }
    }
}

fn emit(
    event_tx: &mpsc::Sender<BackendEvent>,
    notify: &Arc<dyn Fn() + Send + Sync>,
    event: BackendEvent,
) {
    let _ = event_tx.try_send(event);
    notify();
}
