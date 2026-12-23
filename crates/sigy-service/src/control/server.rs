use std::{future::Future, net::SocketAddr, path::Path, sync::Arc, time::Duration};

use interprocess::local_socket::tokio::prelude::*;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinSet,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;

use super::{
    Failure, MAX_CLIENTS, MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, Operation, PROTOCOL_VERSION,
    REQUEST_TIMEOUT, Request, Response, Snapshot,
    actor::{self, Message},
    endpoint::{self, Endpoint},
    frame, remote,
};
use crate::{Error, Result, library::Library, local_stream::LocalStream, remote_tls};

type RemoteListenerState = (TcpListener, Arc<TlsAcceptor>, bool);

/// Serves until a stop operation or caller shutdown signal. Client exit does
/// not own this lifetime. Library ownership remains held through final cleanup.
/// # Errors
/// Returns endpoint, recovery, listener, or catalog-thread errors.
pub async fn run(library: Library, shutdown: impl Future<Output = ()>) -> Result<()> {
    serve(library, shutdown, REQUEST_TIMEOUT).await
}

async fn serve(
    library: Library,
    shutdown: impl Future<Output = ()>,
    deadline: Duration,
) -> Result<()> {
    serve_with_remote(library, shutdown, deadline, None).await
}

/// Serves both local IPC and an opt-in PQ-hybrid mTLS remote TCP control listener.
///
/// # Errors
/// Returns TLS config, TCP bind, endpoint, recovery, or catalog-thread errors.
pub async fn run_with_remote(
    library: Library,
    remote_bind: SocketAddr,
    tls: remote_tls::RemoteTlsServerConfig,
    bound_tx: Option<oneshot::Sender<SocketAddr>>,
    shutdown: impl Future<Output = ()>,
) -> Result<()> {
    let acceptor = Arc::new(remote_tls::build_server_acceptor(&tls)?);
    let tcp = TcpListener::bind(remote_bind).await?;
    let local_addr = tcp.local_addr()?;
    if let Some(tx) = bound_tx {
        let _ = tx.send(local_addr);
    }
    serve_with_remote(
        library,
        shutdown,
        REQUEST_TIMEOUT,
        Some((tcp, acceptor, tls.require_pq_hybrid)),
    )
    .await
}

fn recover_catalog(library: &mut Library) -> Result<()> {
    while library.store_mut().recover_submitted()? != 0 {}
    while library.store_mut().recover_captures()? != 0 {}
    library.store_mut().recover_directory_refreshes()?;
    library.store_mut().recover_podcast_refreshes()?;
    library.store_mut().recover_publisher_text()?;
    library.store_mut().recover_playlist_resolves()?;
    library.store_mut().recover_source_validations()?;
    library.store_mut().recover_clicks()?;
    library.store_mut().recover_listens()?;
    library
        .store_mut()
        .recover_retained_readers(crate::storage::Store::clock_ms()?)?;
    library.store_mut().recover_analysis_jobs()?;
    library.store_mut().recover_translation_jobs()?;
    library.store_mut().recover_task_plans()?;
    if !library.store().native_completion_unproven()? {
        crate::recognizer::clear_scratch(library.directory())?;
    }
    crate::recordings::recover_deletions(library)
}

const MAX_REMOTE_CLIENTS: usize = 16;

fn is_transient_accept_error(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::TimedOut
    )
}

async fn accept_remote_or_pending(listener: Option<&TcpListener>) -> std::io::Result<TcpStream> {
    match listener {
        Some(tcp) => {
            let (stream, _) = tcp.accept().await?;
            Ok(stream)
        }
        None => std::future::pending().await,
    }
}

fn spawn_remote_client(
    remote_clients: &mut JoinSet<()>,
    tcp_stream: TcpStream,
    tls: (&Arc<TlsAcceptor>, bool),
    deadline: Duration,
    actor: (
        &mpsc::Sender<Message>,
        &broadcast::Sender<u64>,
        &watch::Receiver<bool>,
    ),
) {
    let acceptor = Arc::clone(tls.0);
    let require_pq = tls.1;
    let catalog = actor.0.clone();
    let event_notify = actor.1.clone();
    let stop_rx = actor.2.clone();
    remote_clients.spawn(async move {
        let _ = timeout(
            deadline,
            remote::handle_connection(
                tcp_stream,
                acceptor,
                require_pq,
                catalog,
                event_notify,
                stop_rx,
            ),
        )
        .await;
    });
}

/// `deadline` bounds each whole client exchange, including the wait for its close.
async fn serve_with_remote(
    mut library: Library,
    shutdown: impl Future<Output = ()>,
    deadline: Duration,
    remote_listener: Option<RemoteListenerState>,
) -> Result<()> {
    // The actor may fail. Retain ownership until endpoint cleanup even if its
    // catalog connection has already unwound.
    let _ownership = library.hold_ownership();
    let directory = endpoint::directory(library.directory())?;
    recover_catalog(&mut library)?;
    let endpoint = Endpoint::new()?;
    let listener = endpoint.listen(&directory)?;
    let publication = endpoint.publish(&directory)?;
    let (stopping, mut stopped) = watch::channel(false);
    let (catalog, event_notify, worker) = actor::spawn(library, stopping)?;
    let mut clients = JoinSet::new();
    let mut remote_clients = JoinSet::new();
    let mut retention_tick = tokio::time::interval(std::time::Duration::from_secs(60));
    retention_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut schedule_tick = tokio::time::interval(std::time::Duration::from_secs(1));
    schedule_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::pin!(shutdown);
    let result = loop {
        tokio::select! {
            _ = retention_tick.tick() => { let _ = catalog.try_send(Message::Sweep); },
            _ = schedule_tick.tick() => { let _ = catalog.try_send(Message::Schedules); },
            () = &mut shutdown => break Ok(()),
            _ = stopped.changed() => break Ok(()),
            joined = clients.join_next(), if !clients.is_empty() => {
                if joined.is_some_and(|result| result.is_err()) {
                    break Err(Error::Protocol("client handler failed"));
                }
            },
            joined_remote = remote_clients.join_next(), if !remote_clients.is_empty() => {
                let _ = joined_remote;
            },
            accepted = listener.accept(), if clients.len() < MAX_CLIENTS => {
                match accepted {
                    Ok(stream) => {
                        let stream = LocalStream::new(stream);
                        let catalog = catalog.clone();
                        let event_notify = event_notify.clone();
                        let stop_rx = stopped.clone();
                        clients.spawn(async move {
                            let _ = timeout(
                                deadline,
                                handle(stream, catalog, event_notify, stop_rx),
                            )
                            .await;
                        });
                    },
                    Err(error) => break Err(error.into()),
                }
            }
            accepted_remote = accept_remote_or_pending(
                remote_listener.as_ref().map(|(tcp, _, _)| tcp),
            ), if remote_listener.is_some() && remote_clients.len() < MAX_REMOTE_CLIENTS => {
                match accepted_remote {
                    Ok(tcp_stream) => {
                        if let Some((_, acceptor, require_pq_hybrid)) = &remote_listener {
                            spawn_remote_client(
                                &mut remote_clients,
                                tcp_stream,
                                (acceptor, *require_pq_hybrid),
                                deadline,
                                (&catalog, &event_notify, &stopped),
                            );
                        }
                    }
                    Err(error) if is_transient_accept_error(&error) => {}
                    Err(error) => {
                        if error.kind() == std::io::ErrorKind::OutOfMemory {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        }
                        break Err(error.into());
                    }
                }
            }
        }
    };
    drop(listener);
    drop(remote_listener);
    remote_clients.abort_all();
    // Every handler has a fixed deadline. Drain replies before dropping the actor.
    while clients.join_next().await.is_some() {}
    while remote_clients.join_next().await.is_some() {}
    drop(publication);
    let _ = catalog.send(Message::Shutdown).await;
    drop(catalog);
    tokio::task::spawn_blocking(move || worker.join())
        .await
        .map_err(|_| Error::Protocol("catalog join task failed"))?
        .map_err(|_| Error::Protocol("catalog owner failed"))?;
    result
}

pub(super) async fn dispatch_request(
    request: Request,
    catalog: &mpsc::Sender<Message>,
    event_notify: &broadcast::Sender<u64>,
    stopping: &mut watch::Receiver<bool>,
) -> Result<Response> {
    if request.version == PROTOCOL_VERSION {
        match request.operation {
            Operation::Events {
                since_cursor,
                expected_epoch,
                max_events,
                wait_ms,
            } => {
                handle_events(
                    catalog,
                    event_notify,
                    stopping,
                    since_cursor,
                    expected_epoch,
                    max_events,
                    wait_ms,
                )
                .await
            }
            operation => send_actor(catalog, operation).await,
        }
    } else {
        Ok(Response {
            version: PROTOCOL_VERSION,
            result: Err(Failure {
                code: "protocol_version".into(),
                message: "unsupported control protocol version".into(),
            }),
        })
    }
}

async fn handle(
    mut stream: LocalStream,
    catalog: mpsc::Sender<Message>,
    event_notify: broadcast::Sender<u64>,
    mut stopping: watch::Receiver<bool>,
) -> Result<()> {
    endpoint::verify_peer(stream.get())?;
    let request: Request = frame::read(&mut stream, MAX_REQUEST_BYTES).await?;
    let response = dispatch_request(request, &catalog, &event_notify, &mut stopping).await?;
    frame::write(&mut stream, &response, MAX_RESPONSE_BYTES).await?;
    // Close after the client has read the response and closed its end, within
    // the caller's deadline. Older clients also close after their response.
    stream.peer_closed().await
}

async fn send_actor(catalog: &mpsc::Sender<Message>, operation: Operation) -> Result<Response> {
    let (reply, response) = oneshot::channel();
    catalog
        .send(Message::Request { operation, reply })
        .await
        .map_err(|_| Error::ServiceStopped)?;
    response.await.map_err(|_| Error::ServiceStopped)
}

async fn handle_events(
    catalog: &mpsc::Sender<Message>,
    event_notify: &broadcast::Sender<u64>,
    stopping: &mut watch::Receiver<bool>,
    since_cursor: u64,
    expected_epoch: Option<u64>,
    max_events: Option<u16>,
    wait_ms: Option<u16>,
) -> Result<Response> {
    // Subscribe BEFORE reading the ring so no wakeup between read and sleep can be lost.
    let mut notify_rx = event_notify.subscribe();
    let initial = send_actor(
        catalog,
        Operation::Events {
            since_cursor,
            expected_epoch,
            max_events,
            wait_ms: Some(0),
        },
    )
    .await?;
    let wait = wait_ms.unwrap_or(0).min(super::MAX_EVENT_WAIT_MS);
    let ready_now = wait == 0
        || match &initial.result {
            Ok(snapshot) => snapshot
                .events
                .as_ref()
                .is_none_or(|batch| !batch.events.is_empty() || batch.gap),
            Err(_) => true,
        };
    if ready_now || *stopping.borrow() {
        return Ok(initial);
    }
    let sleep = tokio::time::sleep(Duration::from_millis(u64::from(wait)));
    tokio::pin!(sleep);
    tokio::select! {
        _ = notify_rx.recv() => {}
        _ = stopping.changed() => {}
        () = &mut sleep => {}
    }
    send_actor(
        catalog,
        Operation::Events {
            since_cursor,
            expected_epoch,
            max_events,
            wait_ms: Some(0),
        },
    )
    .await
}

/// Sends one bounded local request. No mutation is retried automatically.
/// # Errors
/// Returns identity, protocol, timeout, transport, or application errors.
pub async fn request(directory: &Path, operation: Operation) -> Result<Snapshot> {
    let directory = endpoint::directory(directory)?;
    let endpoint = Endpoint::load(&directory)?;
    // Expiry or cancellation drops the stream inside this future.
    timeout(REQUEST_TIMEOUT, exchange(&endpoint, &directory, operation))
        .await
        .map_err(|_| Error::Timeout)?
}

async fn exchange(endpoint: &Endpoint, directory: &Path, operation: Operation) -> Result<Snapshot> {
    let mut stream = endpoint.connect(directory).await?;
    frame::write(&mut stream, &Request::new(operation), MAX_REQUEST_BYTES).await?;
    let response: Response = frame::read(&mut stream, MAX_RESPONSE_BYTES).await?;
    // The service responds only after reading the whole request, so nothing
    // remains to deliver. Closing now also ends the service's wait.
    drop(stream);
    if response.version != PROTOCOL_VERSION {
        return Err(Error::Protocol("unsupported service protocol version"));
    }
    response
        .result
        .map_err(|failure| Error::remote(failure.code, failure.message))
}

#[cfg(test)]
mod exchange_tests;

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bad_clients_and_versions_cannot_mutate_or_stop_the_service()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let temporary = tempfile::tempdir()?;
        let directory = temporary.path().to_owned();
        let library = Library::open(&directory, true)?;
        let (shutdown, signal) = oneshot::channel();
        let service = tokio::spawn(run(library, async {
            let _ = signal.await;
        }));
        let endpoint = timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(endpoint) = Endpoint::load(&directory) {
                    break endpoint;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;

        let mut stream = endpoint.connect(&directory).await?;
        frame::write(
            &mut stream,
            &Request {
                version: PROTOCOL_VERSION + 1,
                operation: Operation::SetBudget {
                    scope: "global".into(),
                    limit_usd: "99".into(),
                },
            },
            MAX_REQUEST_BYTES,
        )
        .await?;
        let response: Response = frame::read(&mut stream, MAX_RESPONSE_BYTES).await?;
        assert_eq!(
            response.result.err().map(|error| error.code),
            Some("protocol_version".into())
        );
        drop(stream);

        let mut oversized = endpoint.connect(&directory).await?;
        oversized.write_u32(u32::MAX).await?;
        assert!(
            timeout(
                Duration::from_secs(2),
                frame::read::<Response>(&mut oversized, MAX_RESPONSE_BYTES)
            )
            .await?
            .is_err()
        );
        drop(oversized);

        let mut invalid = endpoint.connect(&directory).await?;
        frame::write(
            &mut invalid,
            &serde_json::json!({"version": PROTOCOL_VERSION, "operation": {"kind": "stop", "unexpected": true}}),
            MAX_REQUEST_BYTES,
        )
        .await?;
        assert!(
            timeout(
                Duration::from_secs(2),
                frame::read::<Response>(&mut invalid, MAX_RESPONSE_BYTES)
            )
            .await?
            .is_err()
        );
        drop(invalid);

        // A client holding a partial header cannot block another client's status.
        let mut stalled = endpoint.connect(&directory).await?;
        stalled.write_all(&[0]).await?;
        let snapshot = request(&directory, Operation::Status {}).await?;
        assert_eq!(snapshot.budgets[0].limit_usd, "0.000000");
        drop(stalled);
        let _ = shutdown.send(());
        timeout(Duration::from_secs(6), service).await???;
        assert!(!directory.join("service.json").exists());
        Ok(())
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn client_rejects_a_discovery_record_with_the_wrong_process_identity()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let temporary = tempfile::tempdir()?;
        let library = Library::open(temporary.path(), true)?;
        let endpoint = Endpoint::new()?;
        let _listener = endpoint.listen(library.directory())?;
        let _publication = endpoint.publish(library.directory())?;
        let path = library.directory().join("service.json");
        let mut record: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        record["process_id"] = serde_json::json!(u32::MAX);
        std::fs::write(path, serde_json::to_vec(&record)?)?;
        assert!(matches!(
            request(library.directory(), Operation::Stop {}).await,
            Err(Error::Protocol("service process identity mismatch"))
        ));
        Ok(())
    }

    #[test]
    fn transient_tcp_accept_errors_do_not_terminate_service() {
        for kind in [
            std::io::ErrorKind::ConnectionAborted,
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::Interrupted,
            std::io::ErrorKind::WouldBlock,
            std::io::ErrorKind::TimedOut,
        ] {
            assert!(is_transient_accept_error(&std::io::Error::from(kind)));
        }
        assert!(!is_transient_accept_error(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
    }
}
