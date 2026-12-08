use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
};

use super::*;
use crate::{
    backup,
    control::{DirectoryOperation, Operation, SourceMaintenanceOperation, apply, request, run},
    discovery::{
        Candidate, GeoRadiusFilter, RefreshBatch, RefreshRequest, Station, StationFilter, places,
        radio_browser,
    },
    library::Library,
    sources::{HttpSource, NetworkScope, RedirectPolicy, http::HttpAcquirer},
    storage::directory_policy::{MIN_DIRECTORY_POLICY_MS, PolicyDraft, SaveResult},
};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

fn uuid(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn station_candidate(
    id: &str,
    name: &str,
    country: &str,
    endpoint: &str,
    coords: Option<(f64, f64)>,
) -> Result<Candidate> {
    let source = HttpSource::new(name, endpoint, NetworkScope::PublicInternet {})?;
    Ok(Candidate {
        station: Station {
            provider: "radio_browser".into(),
            id: id.into(),
            name: name.into(),
            country: country.into(),
            state: String::new(),
            languages: vec!["french".into()],
            language_codes: vec!["fr".into()],
            tags: vec!["news".into()],
            codec: "MP3".into(),
            bitrate_kbps: 128,
            hls: false,
            last_check_ok: Some(true),
            latitude: coords.map(|(lat, _)| lat),
            longitude: coords.map(|(_, lon)| lon),
            stream_origin: source.origin(),
            observed_ms: 1_000,
            refresh_id: "seed".into(),
        },
        endpoint: endpoint.into(),
    })
}

fn seed_stations(store: &mut Store, id: &str, candidates: Vec<Candidate>) -> Result<()> {
    let request = RefreshRequest {
        filter: StationFilter::default(),
        limit: u32::try_from(candidates.len().max(1)).unwrap_or(16),
        offset: 0,
        mirror: None,
        network: NetworkScope::PublicInternet {},
    };
    store.begin_refresh(id, &request)?;
    store.finish_refresh(
        id,
        RefreshBatch {
            candidates,
            skipped: 0,
            origin: "https://mirror.example".into(),
        },
    )
}

#[test]
fn ex03_radius_search_handles_places_antimeridian_poles_missing_coords_and_v57_migration()
-> TestResult {
    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite3");
    let mut store = Store::open(&catalog)?;

    let montreal = places::resolve("Montréal", "CA")?;
    assert_eq!(montreal.id, "geonames:6077243");

    seed_radius_fixture(&mut store)?;

    // Test v57 -> v58 populated migration preserves and backfills numeric coordinates.
    revert_058_for_tests(&store.connection)?;
    drop(store);
    let store = Store::open(&catalog)?;
    assert_radius_queries(&store, &montreal)?;

    // Tampered numeric coordinate column fails audit on Store::open.
    store.connection.execute(
        "UPDATE directory_stations SET latitude = 0.0 WHERE id = ?1",
        [uuid(1)],
    )?;
    drop(store);
    assert!(Store::open(&catalog).is_err());
    Ok(())
}

fn seed_radius_fixture(store: &mut Store) -> Result<()> {
    seed_stations(
        store,
        "seed-1",
        vec![
            station_candidate(
                &uuid(1),
                "Radio Alpha Montreal",
                "CA",
                "https://alpha.example/stream",
                Some((45.51, -73.57)),
            )?,
            station_candidate(
                &uuid(2),
                "Radio Beta Laval",
                "CA",
                "https://beta.example/stream",
                Some((45.57, -73.70)),
            )?,
            station_candidate(
                &uuid(3),
                "Radio Gamma Toronto",
                "CA",
                "https://gamma.example/stream",
                Some((43.65, -79.38)),
            )?,
            station_candidate(
                &uuid(4),
                "Radio Delta No Coords",
                "CA",
                "https://delta.example/stream",
                None,
            )?,
            station_candidate(
                &uuid(5),
                "Pacific West",
                "FJ",
                "https://west.example/stream",
                Some((0.0, -179.9)),
            )?,
            station_candidate(
                &uuid(6),
                "Arctic Far",
                "NO",
                "https://arctic.example/stream",
                Some((89.6, 180.0)),
            )?,
        ],
    )
}

fn assert_radius_queries(store: &Store, montreal: &places::Place) -> TestResult {
    // Place-bound radius search around Montreal (50 km): catches Alpha + Beta, excludes Toronto,
    // reports missing_coordinates_count = 1 for Delta.
    let near_mtl = GeoRadiusFilter::from_degrees(
        montreal.latitude,
        montreal.longitude,
        50,
        Some(montreal.id.clone()),
        Some(places::VERSION.to_owned()),
    )?;
    let filter = StationFilter {
        country: "CA".into(),
        near: Some(near_mtl),
        ..StationFilter::default()
    };
    let page1 = store.search_stations_ordered(&filter, false, None, 1)?;
    assert_eq!(page1.entries.len(), 1);
    assert_eq!(page1.entries[0].id, uuid(1));
    assert_eq!(page1.missing_coordinates_count, Some(1));
    let cursor = page1.next_after.as_deref().ok_or("page1 cursor")?;

    let page2 = store.search_stations_ordered(&filter, false, Some(cursor), 1)?;
    assert_eq!(page2.entries.len(), 1);
    assert_eq!(page2.entries[0].id, uuid(2));
    assert!(page2.next_after.is_none());

    let wider = StationFilter {
        country: "CA".into(),
        near: Some(GeoRadiusFilter::from_degrees(
            montreal.latitude,
            montreal.longitude,
            600,
            Some(montreal.id.clone()),
            Some(places::VERSION.to_owned()),
        )?),
        ..StationFilter::default()
    };
    assert!(
        store
            .search_stations_ordered(&wider, false, Some(cursor), 1)
            .is_err()
    );
    assert_eq!(
        store
            .search_stations_ordered(&wider, false, None, 16)?
            .entries
            .len(),
        3
    );
    assert_eq!(store.search_stations(&filter, false, None, 16)?.len(), 2);
    let pick = store.guarded_directory_read(|s| s.random_station_in_work(&filter, false))?;
    assert_eq!(pick.eligible_count, 2);

    let antimeridian = StationFilter {
        near: Some(GeoRadiusFilter::from_degrees(0.0, 179.9, 50, None, None)?),
        ..StationFilter::default()
    };
    let am_page = store.search_stations_ordered(&antimeridian, false, None, 16)?;
    assert_eq!(am_page.entries.len(), 1);
    assert_eq!(am_page.entries[0].id, uuid(5));

    let pole = StationFilter {
        near: Some(GeoRadiusFilter::from_degrees(89.5, 0.0, 200, None, None)?),
        ..StationFilter::default()
    };
    let pole_page = store.search_stations_ordered(&pole, false, None, 16)?;
    assert_eq!(pole_page.entries.len(), 1);
    assert_eq!(pole_page.entries[0].id, uuid(6));

    let bad_refresh = RefreshRequest {
        filter,
        limit: 16,
        offset: 0,
        mirror: None,
        network: NetworkScope::PublicInternet {},
    };
    assert!(bad_refresh.validate().is_err());
    Ok(())
}

async fn spawn_http_server(
    handler: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static,
) -> Result<(u16, Arc<AtomicUsize>, oneshot::Sender<()>)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);
    let handler = Arc::new(handler);
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                accepted = listener.accept() => {
                    let Ok((mut socket, _)) = accepted else { break };
                    let hits = Arc::clone(&hits_clone);
                    let handler = Arc::clone(&handler);
                    tokio::spawn(async move {
                        let mut buf = [0_u8; 4096];
                        if let Ok(n) = socket.read(&mut buf).await
                            && n > 0
                        {
                            hits.fetch_add(1, Ordering::SeqCst);
                            let req = String::from_utf8_lossy(&buf[..n]);
                            let path = req
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/");
                            let response = handler(path);
                            let _ = socket.write_all(&response).await;
                            let _ = socket.shutdown().await;
                        }
                    });
                }
            }
        }
    });
    Ok((port, hits, stop_tx))
}

async fn wait_validation(
    lib_dir: &std::path::Path,
    id: &str,
) -> std::result::Result<SourceValidationView, Box<dyn std::error::Error>> {
    for _ in 0..40 {
        let snap = request(
            lib_dir,
            SourceMaintenanceOperation::ValidationStatus { id: id.into() }.into(),
        )
        .await?;
        let view = snap
            .source_maintenance
            .and_then(|m| m.validation)
            .ok_or("missing validation")?;
        if view.state != "running" {
            return Ok(view);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("validation did not finish".into())
}

async fn run_validation_checks(
    lib_dir: &std::path::Path,
    port: u16,
    hits: &AtomicUsize,
) -> TestResult {
    let pin = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let url = format!("http://127.0.0.1:{port}/redirect");
    for (rev, redirects) in [
        ("rev:deny", RedirectPolicy::Deny),
        ("rev:same", RedirectPolicy::SameOrigin),
    ] {
        request(
            lib_dir,
            Operation::RegisterSource {
                revision_id: rev.into(),
                name: format!("Pinned {rev}"),
                url: url.clone(),
                network: NetworkScope::PinnedAddress { address: pin },
                redirects,
            },
        )
        .await?;
    }

    request(
        lib_dir,
        SourceMaintenanceOperation::Validate {
            id: "val:deny".into(),
            revision_id: "rev:deny".into(),
            max_bytes: Some(4096),
            max_ms: Some(4000),
            decode_check: false,
        }
        .into(),
    )
    .await?;
    assert_eq!(wait_validation(lib_dir, "val:deny").await?.state, "failed");

    let hits_before = hits.load(Ordering::SeqCst);
    request(
        lib_dir,
        SourceMaintenanceOperation::Validate {
            id: "val:same".into(),
            revision_id: "rev:same".into(),
            max_bytes: Some(4096),
            max_ms: Some(4000),
            decode_check: false,
        }
        .into(),
    )
    .await?;
    let ok_status = wait_validation(lib_dir, "val:same").await?;
    assert_eq!(ok_status.state, "completed");
    assert_eq!(ok_status.bytes_received, 4096);
    assert_eq!(ok_status.route.len(), 2);
    assert_eq!(ok_status.format.as_deref(), Some("mp3"));
    assert_eq!(
        ok_status.declared_content_type.as_deref(),
        Some("audio/mpeg")
    );
    let hits_after = hits.load(Ordering::SeqCst);
    assert_eq!(hits_after - hits_before, 2);

    // Exact replay does NOT issue another HTTP request; conflicting replay fails closed.
    request(
        lib_dir,
        SourceMaintenanceOperation::Validate {
            id: "val:same".into(),
            revision_id: "rev:same".into(),
            max_bytes: Some(4096),
            max_ms: Some(4000),
            decode_check: false,
        }
        .into(),
    )
    .await?;
    assert_eq!(hits.load(Ordering::SeqCst), hits_after);
    assert!(
        request(
            lib_dir,
            SourceMaintenanceOperation::Validate {
                id: "val:same".into(),
                revision_id: "rev:same".into(),
                max_bytes: Some(8192),
                max_ms: Some(4000),
                decode_check: false,
            }
            .into(),
        )
        .await
        .is_err()
    );
    Ok(())
}

async fn run_repair_checks(lib_dir: &std::path::Path, port: u16) -> TestResult {
    let url_direct = format!("http://127.0.0.1:{port}/audio");
    let proposed = request(
        lib_dir,
        SourceMaintenanceOperation::ProposeRepair {
            id: "rep:1".into(),
            parent_revision: "rev:same".into(),
            station_id: None,
            candidate_endpoint: url_direct.clone(),
            candidate_source_kind: RepairSourceKind::ValidationRedirect,
            validation_id: Some("val:same".into()),
        }
        .into(),
    )
    .await?;
    assert_eq!(
        proposed
            .source_maintenance
            .as_ref()
            .and_then(|m| m.repair.as_ref())
            .map(|r| r.state.as_str()),
        Some("proposed")
    );
    assert!(
        request(
            lib_dir,
            SourceMaintenanceOperation::ProposeRepair {
                id: "rep:bad".into(),
                parent_revision: "rev:deny".into(),
                station_id: None,
                candidate_endpoint: url_direct.clone(),
                candidate_source_kind: RepairSourceKind::ValidationRedirect,
                validation_id: None,
            }
            .into(),
        )
        .await
        .is_err()
    );
    let accepted = request(
        lib_dir,
        SourceMaintenanceOperation::AcceptRepair {
            id: "rep:1".into(),
            child_revision: "rev:repaired".into(),
        }
        .into(),
    )
    .await?;
    let repair = accepted
        .source_maintenance
        .and_then(|m| m.repair)
        .ok_or("accepted repair")?;
    assert_eq!(repair.state, "accepted");
    assert_eq!(repair.child_revision.as_deref(), Some("rev:repaired"));

    request(
        lib_dir,
        SourceMaintenanceOperation::ProposeRepair {
            id: "rep:2".into(),
            parent_revision: "rev:deny".into(),
            station_id: None,
            candidate_endpoint: url_direct,
            candidate_source_kind: RepairSourceKind::Explicit,
            validation_id: None,
        }
        .into(),
    )
    .await?;
    let rejected = request(
        lib_dir,
        SourceMaintenanceOperation::RejectRepair {
            id: "rep:2".into(),
            reason: "operator declined".into(),
        }
        .into(),
    )
    .await?;
    assert_eq!(
        rejected
            .source_maintenance
            .and_then(|m| m.repair)
            .map(|r| r.state),
        Some("rejected".into())
    );
    Ok(())
}

#[tokio::test]
async fn ex04_loopback_validation_redirects_repair_policy_and_backup_restore() -> TestResult {
    let body = [0xFF_u8, 0xFB, 0x90, 0x64].repeat(2048);
    let (port, hits, _stop_http) = spawn_http_server(move |path| {
        if path == "/redirect" {
            b"HTTP/1.1 302 Found\r\nLocation: /audio\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
        } else if path == "/audio" {
            let mut out = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            out.extend_from_slice(&body);
            out
        } else {
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
        }
    })
    .await?;

    let dir = tempfile::tempdir()?;
    let lib_dir = dir.path().join("library");
    let library = Library::open(&lib_dir, true)?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        let _ = run(library, async move {
            let _ = shutdown_rx.await;
        })
        .await;
    });
    tokio::time::sleep(Duration::from_millis(120)).await;

    run_validation_checks(&lib_dir, port, &hits).await?;
    run_repair_checks(&lib_dir, port).await?;

    let _ = shutdown_tx.send(());
    let _ = server_task.await;

    let backup_dir = dir.path().join("backup");
    let restored_dir = dir.path().join("restored");
    let library = Library::open(&lib_dir, false)?;
    assert!(library.store().source("rev:same")?.is_some());
    assert!(library.store().source("rev:repaired")?.is_some());
    backup::backup(&library, &backup_dir)?;
    drop(library);
    backup::verify(&backup_dir)?;
    backup::restore(&backup_dir, &restored_dir)?;
    let restored = Library::open(&restored_dir, false)?;
    assert_eq!(
        restored
            .store()
            .source_validation("val:same")?
            .bytes_received,
        4096
    );
    assert_eq!(
        restored
            .store()
            .source_repair("rep:1")?
            .child_revision
            .as_deref(),
        Some("rev:repaired")
    );
    Ok(())
}

#[tokio::test]
async fn ex04_multi_page_directory_policy_bounds_and_preserves_favorites() -> TestResult {
    let page0 = format!(
        r#"[{{"stationuuid":"{}","name":"One","url":"https://one.example/stream","url_resolved":"https://one.example/stream","countrycode":"CA","state":"","language":"french","languagecodes":"fr","tags":"news","codec":"MP3","bitrate":128,"hls":0,"lastcheckok":1,"geo_lat":45.5,"geo_long":-73.5}},{{"stationuuid":"{}","name":"Two","url":"https://two.example/stream","url_resolved":"https://two.example/stream","countrycode":"CA","state":"","language":"french","languagecodes":"fr","tags":"news","codec":"MP3","bitrate":128,"hls":0,"lastcheckok":1,"geo_lat":45.6,"geo_long":-73.6}}]"#,
        uuid(10),
        uuid(11),
    );
    let page1 = format!(
        r#"[{{"stationuuid":"{}","name":"Two","url":"https://two.example/stream","url_resolved":"https://two.example/stream","countrycode":"CA","state":"","language":"french","languagecodes":"fr","tags":"news","codec":"MP3","bitrate":128,"hls":0,"lastcheckok":1,"geo_lat":45.6,"geo_long":-73.6}},{{"stationuuid":"{}","name":"Three","url":"https://three.example/stream","url_resolved":"https://three.example/stream","countrycode":"CA","state":"","language":"french","languagecodes":"fr","tags":"news","codec":"MP3","bitrate":128,"hls":0,"lastcheckok":1,"geo_lat":45.7,"geo_long":-73.7}}]"#,
        uuid(11),
        uuid(12),
    );
    let (port, hits, _stop_http) = spawn_http_server(move |path| {
        let body = if path.contains("offset=4") {
            "[]"
        } else if path.contains("offset=2") {
            page1.as_str()
        } else {
            page0.as_str()
        };
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    })
    .await?;

    let dir = tempfile::tempdir()?;
    let mut store = Store::open(&dir.path().join("catalog.sqlite3"))?;
    let mirror = format!("http://127.0.0.1:{port}");
    let pin = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let req = RefreshRequest {
        filter: StationFilter {
            country: "CA".into(),
            ..StationFilter::default()
        },
        limit: 2,
        offset: 0,
        mirror: Some(mirror),
        network: NetworkScope::PinnedAddress { address: pin },
    };

    // Out-of-bounds max_pages rejected.
    for invalid_pages in [0_u8, 5_u8] {
        assert!(
            store
                .save_directory_policy_at(
                    &PolicyDraft {
                        id: "ca".into(),
                        request: req.clone(),
                        interval_ms: MIN_DIRECTORY_POLICY_MS,
                        max_pages: invalid_pages,
                    },
                    1_000,
                )
                .is_err()
        );
    }

    let saved = store.save_directory_policy_at(
        &PolicyDraft {
            id: "ca".into(),
            request: req.clone(),
            interval_ms: MIN_DIRECTORY_POLICY_MS,
            max_pages: 3,
        },
        1_000,
    )?;
    assert_eq!(saved, SaveResult::Created);

    // Fetch up to 3 pages: page 0 (2 rows), page 1 (2 rows, 1 dup), page 2 (0 rows -> early stop).
    let acquirer = HttpAcquirer::default();
    let batch = radio_browser::refresh_pages(&acquirer, &req, 3).await?;
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    assert_eq!(batch.candidates.len(), 3);

    store.begin_refresh("multi-1", &req)?;
    store.finish_refresh_pages("multi-1", batch, 3)?;
    store.set_station_favorite(&uuid(10), true)?;
    let snap = apply(
        &mut store,
        DirectoryOperation::ShowPolicy {
            id: Some("ca".into()),
        }
        .into(),
    )?;
    assert_eq!(
        snap.directory_policy
            .as_ref()
            .map(|p| p.policies[0].max_pages),
        Some(3)
    );
    assert!(store.is_station_favorite(&uuid(10))?);
    Ok(())
}
