//! End-to-end bounded news sources & opt-in anomaly lens integration tests (#13).

use std::{
    collections::HashMap,
    fmt::Write as _,
    sync::{Arc, Mutex},
    time::Duration,
};

use sigy_service::{
    control::{self, AnomalyOperation, MAX_EVENT_BATCH, NewsOperation, Operation, Snapshot},
    library::Library,
    news::{
        DEFAULT_MIN_DELAY_MS, DEFAULT_POLL_FLOOR_MS, NewsCoverageArea, NewsExtractionState,
        NewsGeoOrigin, NewsMode, NewsScrapePolicy, NewsSourceSpec,
    },
    sources::{NetworkScope, RedirectPolicy},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Clone)]
struct StubReply {
    status_line: &'static str,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

struct LoopbackNewsServer {
    port: u16,
    routes: Arc<Mutex<HashMap<String, StubReply>>>,
    hits: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl LoopbackNewsServer {
    async fn start() -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let routes = Arc::new(Mutex::new(HashMap::<String, StubReply>::new()));
        let hits = Arc::new(Mutex::new(Vec::<String>::new()));
        let routes_bg = Arc::clone(&routes);
        let hits_bg = Arc::clone(&hits);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let routes_conn = Arc::clone(&routes_bg);
                let hits_conn = Arc::clone(&hits_bg);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut byte = [0_u8; 1];
                    while buf.len() < 8192 && !buf.ends_with(b"\r\n\r\n") {
                        if socket.read_exact(&mut byte).await.is_err() {
                            return;
                        }
                        buf.push(byte[0]);
                    }
                    let req = String::from_utf8_lossy(&buf);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    let if_none_match = header_value(&req, "if-none-match");
                    if let Ok(mut log) = hits_conn.lock() {
                        log.push(path.clone());
                    }
                    let reply = routes_conn
                        .lock()
                        .ok()
                        .and_then(|map| map.get(&path).cloned())
                        .unwrap_or_else(|| StubReply {
                            status_line: "404 Not Found",
                            headers: vec![("Content-Type", "text/plain".to_owned())],
                            body: b"not found".to_vec(),
                        });
                    let req_etag = reply
                        .headers
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case("etag"))
                        .map(|(_, v)| v.as_str());
                    let wire = if if_none_match.as_deref().is_some()
                        && if_none_match.as_deref() == req_etag
                    {
                        format!(
                            "HTTP/1.1 304 Not Modified\r\nETag: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            req_etag.unwrap_or("\"v1\"")
                        )
                        .into_bytes()
                    } else {
                        let mut head = format!("HTTP/1.1 {}\r\n", reply.status_line);
                        for (k, v) in &reply.headers {
                            let _ = write!(head, "{k}: {v}\r\n");
                        }
                        let _ = write!(
                            head,
                            "Content-Length: {}\r\nConnection: close\r\n\r\n",
                            reply.body.len()
                        );
                        let mut bytes = head.into_bytes();
                        bytes.extend_from_slice(&reply.body);
                        bytes
                    };
                    let _ = socket.write_all(&wire).await;
                });
            }
        });
        Ok(Self {
            port,
            routes,
            hits,
            task,
        })
    }

    fn set(&self, path: &str, status_line: &'static str, content_type: &str, body: &str) {
        self.set_with_headers(
            path,
            status_line,
            vec![("Content-Type", content_type.to_owned())],
            body,
        );
    }

    fn set_with_headers(
        &self,
        path: &str,
        status_line: &'static str,
        headers: Vec<(&'static str, String)>,
        body: &str,
    ) {
        if let Ok(mut guard) = self.routes.lock() {
            guard.insert(
                path.to_owned(),
                StubReply {
                    status_line,
                    headers,
                    body: body.as_bytes().to_vec(),
                },
            );
        }
    }

    fn hits(&self) -> Vec<String> {
        self.hits.lock().map_or_default(|g| g.clone())
    }
}

impl Drop for LoopbackNewsServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn header_value(req: &str, name: &str) -> Option<String> {
    req.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case(name) {
            Some(v.trim().to_owned())
        } else {
            None
        }
    })
}

async fn start_service(
    dir: &std::path::Path,
) -> Result<(oneshot::Sender<()>, JoinHandle<sigy_service::Result<()>>), Box<dyn std::error::Error>>
{
    let library = Library::open(dir, true)?;
    let (tx, rx) = oneshot::channel();
    let task = tokio::spawn(control::run(library, async {
        let _ = rx.await;
    }));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if control::request(dir, Operation::Status {}).await.is_ok() {
            return Ok((tx, task));
        }
        sleep(Duration::from_millis(25)).await;
    }
    Err("controller did not start".into())
}

async fn wait_refresh_count(
    dir: &std::path::Path,
    source_id: &str,
    min_pages: u32,
) -> Result<Snapshot, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        let snap = control::request(
            dir,
            Operation::News {
                command: NewsOperation::ShowSource {
                    id: source_id.to_owned(),
                },
            },
        )
        .await?;
        if let Some(news) = &snap.news
            && let Some(src) = &news.selected_source
            && src.last_refresh_ms.is_some()
            && src.health.pages_fetched >= min_pages
        {
            return Ok(snap);
        }
        sleep(Duration::from_millis(30)).await;
    }
    Err("timed out waiting for news refresh".into())
}

fn wire_story() -> &'static str {
    "Hydrology engineers reported that heavy alpine snowmelt filled the northern valley reservoir \
     throughout Thursday morning before spillway gates opened smoothly under scheduled supervision \
     from regional water authorities across three rural townships today."
}

fn seed_routes(srv: &LoopbackNewsServer, port: u16) {
    let origin = format!("http://127.0.0.1:{port}");
    let story = wire_story();
    srv.set(
        "/robots.txt",
        "200 OK",
        "text/plain",
        "User-agent: *\nAllow: /\nDisallow: /private/\nDisallow: /articles/secret\n",
    );
    let atom = format!(
        r#"<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Partner Atom</title>
  <entry>
    <id>atom-e1</id>
    <title>Reservoir Update</title>
    <link rel="alternate" href="{origin}/articles/full-1"/>
    <published>2026-12-22T08:00:00Z</published>
    <updated>2026-12-22T09:00:00Z</updated>
    <summary>Short summary</summary>
    <content type="html">&lt;p&gt;{story}&lt;/p&gt;</content>
  </entry>
</feed>"#
    );
    srv.set("/feed.atom", "200 OK", "application/atom+xml", &atom);
    let listing = format!(
        r#"<html><body>
  <a href="{origin}/articles/full-1">Full</a>
  <a href="{origin}/articles/paywall-1">Paywall</a>
  <a href="{origin}/articles/js-only-1">JS</a>
  <a href="{origin}/articles/noindex-1">NoIndex</a>
  <a href="{origin}/articles/secret">Secret</a>
  <a href="{origin}/private/blocked">Private</a>
  <a href="https://offorigin.invalid/trap">OffOrigin</a>
</body></html>"#
    );
    srv.set("/section", "200 OK", "text/html", &listing);
    srv.set(
        "/articles/full-1",
        "200 OK",
        "text/html",
        &format!(
            r#"<html><head><title>Reservoir Full</title>
<script type="application/ld+json">{{"@type":"NewsArticle","headline":"Reservoir Full","author":{{"name":"Clara"}}}}</script>
</head><body><article><p>{story}</p></article></body></html>"#
        ),
    );
    srv.set(
        "/articles/paywall-1",
        "200 OK",
        "text/html",
        r#"<html><body><script type="application/ld+json">{"@type":"NewsArticle","isAccessibleForFree":false}</script><article><p>Subscriber preview text here.</p></article></body></html>"#,
    );
    srv.set(
        "/articles/js-only-1",
        "200 OK",
        "text/html",
        "<html><body><div>Please enable JavaScript to view this site.</div></body></html>",
    );
    srv.set_with_headers(
        "/articles/noindex-1",
        "200 OK",
        vec![
            ("Content-Type", "text/html".to_owned()),
            ("X-Robots-Tag", "noindex, noarchive".to_owned()),
        ],
        "<html><body><article><p>Do not store me.</p></article></body></html>",
    );
    srv.set(
        "/articles/secret",
        "200 OK",
        "text/html",
        "<article><p>Private blocked.</p></article>",
    );
    srv.set("/private/blocked", "200 OK", "text/html", "forbidden");
    let rss = format!(
        r#"<rss version="2.0"><channel><title>Swiss Wire</title>
  <item>
    <guid>wire-1</guid>
    <link>{origin}/wire/1</link>
    <title>Wire Snowmelt</title>
    <description>{story} Read full bulletin at localwire.</description>
  </item>
</channel></rss>"#
    );
    srv.set_with_headers(
        "/rss.xml",
        "200 OK",
        vec![
            ("Content-Type", "application/rss+xml".to_owned()),
            ("ETag", "\"v1\"".to_owned()),
        ],
        &rss,
    );
}

fn build_dual_specs(origin: &str) -> (NewsSourceSpec, NewsSourceSpec) {
    let pinned = NetworkScope::PinnedAddress {
        address: [127, 0, 0, 1].into(),
    };
    let atom_spec = NewsSourceSpec {
        id: "atom-partner".to_owned(),
        name: "Partner Desk".to_owned(),
        mode: NewsMode::Both,
        feed_url: Some(format!("{origin}/feed.atom")),
        origin: origin.to_owned(),
        language_hint: Some("en".to_owned()),
        network: pinned,
        redirects: RedirectPolicy::SameOrigin,
        poll_floor_ms: DEFAULT_POLL_FLOOR_MS,
        coverage: NewsCoverageArea {
            country_code: "FR".to_owned(),
            city: Some("Paris".to_owned()),
            lat_e5: Some(4_885_660),
            lon_e5: Some(235_220),
            radius_km: Some(20),
            geo_origin: NewsGeoOrigin::SourceDeclared,
        },
        scrape: Some(NewsScrapePolicy {
            allowed_origin: origin.to_owned(),
            listing_urls: vec![format!("{origin}/section")],
            article_url_prefix: Some(format!("{origin}/articles/")),
            max_pages: 10,
            max_bytes_per_page: 256 * 1024,
            min_delay_ms: DEFAULT_MIN_DELAY_MS,
        }),
    };
    let wire_spec = NewsSourceSpec {
        id: "wire-rss".to_owned(),
        name: "Alpine Wire".to_owned(),
        mode: NewsMode::Feed,
        feed_url: Some(format!("{origin}/rss.xml")),
        origin: origin.to_owned(),
        language_hint: Some("en".to_owned()),
        network: pinned,
        redirects: RedirectPolicy::SameOrigin,
        poll_floor_ms: DEFAULT_POLL_FLOOR_MS,
        coverage: NewsCoverageArea {
            country_code: "CH".to_owned(),
            city: Some("Zurich".to_owned()),
            lat_e5: None,
            lon_e5: None,
            radius_km: None,
            geo_origin: NewsGeoOrigin::SourceDeclared,
        },
        scrape: None,
    };
    (atom_spec, wire_spec)
}

async fn verify_syndication_and_isolated_anomaly(dir: &std::path::Path) -> TestResult {
    let items_snap = control::request(
        dir,
        Operation::News {
            command: NewsOperation::ListItems {
                source_id: None,
                limit: 20,
            },
        },
    )
    .await?;
    let items = &items_snap.news.as_ref().ok_or("items")?.items;
    let atom_full = items
        .iter()
        .find(|i| i.source_id == "atom-partner" && i.extraction_state == NewsExtractionState::Full)
        .ok_or("atom full missing")?;
    let wire_item = items
        .iter()
        .find(|i| i.source_id == "wire-rss")
        .ok_or("wire item missing")?;
    assert_eq!(atom_full.repetition_group, wire_item.repetition_group);
    assert!(atom_full.repetition_group.starts_with("rep:"));

    let matched = control::request(
        dir,
        Operation::News {
            command: NewsOperation::MatchPassages {
                term: "ALPINE SNOWMELT".to_owned(),
                limit: 10,
            },
        },
    )
    .await?;
    assert!(matched.news.as_ref().ok_or("match")?.items.len() >= 2);

    let status = control::request(
        dir,
        Operation::Anomaly {
            command: AnomalyOperation::Status {},
        },
    )
    .await?;
    assert!(!status.anomaly.as_ref().ok_or("anom")?.status.enabled);
    assert!(
        control::request(
            dir,
            Operation::Anomaly {
                command: AnomalyOperation::Evaluate {
                    keywords: vec!["snowmelt".to_owned()],
                },
            },
        )
        .await
        .is_err()
    );
    control::request(
        dir,
        Operation::Anomaly {
            command: AnomalyOperation::Enable {},
        },
    )
    .await?;
    let eval = control::request(
        dir,
        Operation::Anomaly {
            command: AnomalyOperation::Evaluate {
                keywords: vec!["snowmelt".to_owned()],
            },
        },
    )
    .await?;
    let eval_anom = eval.anomaly.as_ref().ok_or("eval anom")?;
    assert_eq!(eval_anom.signals.len(), 1);
    assert_eq!(eval_anom.signals[0].status, "unverified");
    assert_eq!(eval_anom.signals[0].baseline_days, 28);
    Ok(())
}

#[tokio::test]
async fn atom_scrape_rss_conditional_304_revision_syndication_and_isolated_anomaly() -> TestResult {
    let srv = LoopbackNewsServer::start().await?;
    seed_routes(&srv, srv.port);
    let origin = format!("http://127.0.0.1:{}", srv.port);
    let dir = tempfile::tempdir()?;
    let (shutdown, task) = start_service(dir.path()).await?;
    let (atom_spec, wire_spec) = build_dual_specs(&origin);

    for (spec, id, min_pages) in [
        (atom_spec, "atom-partner", 5_u32),
        (wire_spec, "wire-rss", 1_u32),
    ] {
        control::request(
            dir.path(),
            Operation::News {
                command: NewsOperation::AddSource {
                    spec: Box::new(spec),
                },
            },
        )
        .await?;
        control::request(
            dir.path(),
            Operation::News {
                command: NewsOperation::Refresh {
                    id: id.to_owned(),
                    force: false,
                },
            },
        )
        .await?;
        let done = wait_refresh_count(dir.path(), id, min_pages).await?;
        let src = done
            .news
            .as_ref()
            .and_then(|n| n.selected_source.as_ref())
            .ok_or("source missing")?;
        if id == "atom-partner" {
            assert_eq!(src.health.partial_count, 1);
            assert_eq!(src.health.unsupported_count, 1);
            assert_eq!(src.health.robots_skipped_count, 2);
            assert!(
                !srv.hits()
                    .iter()
                    .any(|p| p == "/articles/secret" || p == "/private/blocked")
            );
        } else {
            assert_eq!(src.health.deduplicated_count, 1);
            assert_eq!(src.etag.as_deref(), Some("\"v1\""));
        }
    }

    verify_syndication_and_isolated_anomaly(dir.path()).await?;

    let ev = control::request(
        dir.path(),
        Operation::Events {
            since_cursor: 0,
            expected_epoch: None,
            wait_ms: Some(0),
            max_events: Some(MAX_EVENT_BATCH),
        },
    )
    .await?;
    assert_ne!(ev.events.as_ref().ok_or("events")?.events, Vec::new());

    let _ = shutdown.send(());
    let _ = timeout(Duration::from_secs(5), task).await;
    Ok(())
}

async fn wait_first_refresh_done(dir: &std::path::Path, id: &str) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let s = control::request(
            dir,
            Operation::News {
                command: NewsOperation::ShowSource { id: id.to_owned() },
            },
        )
        .await?;
        let src = s
            .news
            .as_ref()
            .and_then(|n| n.selected_source.as_ref())
            .ok_or("src")?;
        if src.last_refresh_ms.is_some() {
            assert_eq!(src.health.robots_skipped_count, 1);
            assert_eq!(src.item_count, 0);
            return Ok(());
        }
        assert!(Instant::now() < deadline, "robots 500 timeout");
        sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn robots_5xx_fails_closed_and_429_retry_after_enforces_cooldown() -> TestResult {
    let srv = LoopbackNewsServer::start().await?;
    let origin = format!("http://127.0.0.1:{}", srv.port);
    srv.set(
        "/robots.txt",
        "500 Internal Server Error",
        "text/plain",
        "down",
    );
    srv.set(
        "/rss.xml",
        "200 OK",
        "application/rss+xml",
        "<rss version=\"2.0\"><channel><title>X</title><item><guid>1</guid><title>Hi</title></item></channel></rss>",
    );

    let dir = tempfile::tempdir()?;
    let (shutdown, task) = start_service(dir.path()).await?;
    let (_, mut spec) = build_dual_specs(&origin);
    spec.id = "throttle-wire".to_owned();
    spec.coverage.country_code = "US".to_owned();
    spec.coverage.city = None;
    control::request(
        dir.path(),
        Operation::News {
            command: NewsOperation::AddSource {
                spec: Box::new(spec),
            },
        },
    )
    .await?;

    // 1. 5xx robots.txt fails closed without touching /rss.xml.
    control::request(
        dir.path(),
        Operation::News {
            command: NewsOperation::Refresh {
                id: "throttle-wire".to_owned(),
                force: false,
            },
        },
    )
    .await?;
    wait_first_refresh_done(dir.path(), "throttle-wire").await?;
    assert!(!srv.hits().iter().any(|p| p == "/rss.xml"));

    // 2. Make robots.txt 404 (AllowAll) and /rss.xml return 429 Retry-After: 42.
    srv.set("/robots.txt", "404 Not Found", "text/plain", "none");
    srv.set_with_headers(
        "/rss.xml",
        "429 Too Many Requests",
        vec![("Retry-After", "42".to_owned())],
        "",
    );
    sleep(Duration::from_millis(5_100)).await;
    control::request(
        dir.path(),
        Operation::News {
            command: NewsOperation::Refresh {
                id: "throttle-wire".to_owned(),
                force: true,
            },
        },
    )
    .await?;
    sleep(Duration::from_millis(250)).await;

    let refused = control::request(
        dir.path(),
        Operation::News {
            command: NewsOperation::Refresh {
                id: "throttle-wire".to_owned(),
                force: true,
            },
        },
    )
    .await;
    assert!(refused.is_err());

    let _ = shutdown.send(());
    let _ = timeout(Duration::from_secs(5), task).await;
    Ok(())
}
