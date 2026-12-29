//! End-to-end bounded news sources & opt-in anomaly lens integration tests (#13).

use std::{
    collections::HashMap,
    fmt::Write as _,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use sigy_service::{
    control::{
        self, AnalysisOperation, AnomalyOperation, MAX_EVENT_BATCH, MonitorOperation,
        NewsOperation, Operation, Snapshot, TranslationProfileOperation,
    },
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
            assert!(srv.hits().iter().any(|path| path == "/sitemap.xml"));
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

fn build_mt_bi_profile(
    dir: &Path,
) -> Result<sigy_service::translation::TranslationProfile, Box<dyn std::error::Error>> {
    use sigy_service::recognizer::translate::{
        TranslationProfileDraft, describe_translation_profile_for_targets,
    };

    let rt_dir = dir.join("fake-mt-rt");
    std::fs::create_dir_all(&rt_dir)?;
    let exe = "fake-mt";
    std::fs::write(rt_dir.join(exe), b"stub-runtime")?;
    let model = dir.join("fake-mt.gguf");
    std::fs::write(&model, b"stub-model")?;
    Ok(describe_translation_profile_for_targets(
        &TranslationProfileDraft {
            id: "mt-bi",
            runtime_dir: &rt_dir,
            executable: exe,
            model: &model,
            languages: "fr,en",
            targets: "en,fr-CA",
            threads: 2,
            memory_bytes: 512 * 1024 * 1024,
            cue_deadline_ms: 30_000,
        },
    )?)
}

fn build_river_monitor_spec(profile_id: &str) -> sigy_service::monitor::MonitorSpec {
    use sigy_service::monitor::{MonitorSpec, MonitorTerm};

    MonitorSpec {
        name: "River".to_owned(),
        goal: "Track flood bulletins".to_owned(),
        terms: vec![MonitorTerm {
            text: "reservoir".to_owned(),
            language: "fr".to_owned(),
        }],
        sources: vec!["radio:seed:v1".to_owned()],
        candidate_sources: Vec::new(),
        schedules: Vec::new(),
        daily_audio_seconds: 3_600,
        total_audio_seconds: 7_200,
        recognition_profile: None,
        translation_profile: Some(profile_id.to_owned()),
        translation_target: Some("fr-CA".to_owned()),
        capture: None,
    }
}

fn build_alpine_post_spec(origin: &str) -> sigy_service::Result<NewsSourceSpec> {
    let spec = NewsSourceSpec {
        id: "alpine-post".to_owned(),
        name: "Alpine Post".to_owned(),
        mode: NewsMode::Feed,
        feed_url: Some(format!("{origin}/rss.xml")),
        origin: origin.to_owned(),
        language_hint: Some("fr".to_owned()),
        network: NetworkScope::PinnedAddress {
            address: [127, 0, 0, 1].into(),
        },
        redirects: RedirectPolicy::Deny,
        poll_floor_ms: DEFAULT_POLL_FLOOR_MS,
        coverage: NewsCoverageArea {
            country_code: "CH".to_owned(),
            city: Some("Geneva".to_owned()),
            lat_e5: Some(4_620_000),
            lon_e5: Some(614_000),
            radius_km: Some(25),
            geo_origin: NewsGeoOrigin::SourceDeclared,
        },
        scrape: None,
    };
    spec.validate()?;
    Ok(spec)
}

fn seed_v1_item_translation(
    lib_dir: &Path,
    profile: &sigy_service::translation::TranslationProfile,
) -> Result<String, Box<dyn std::error::Error>> {
    use sigy_service::storage::news_items::NewsItemTranslationInput;

    let mut lib = Library::open(lib_dir, false)?;
    let items = lib.store().list_news_items(Some("alpine-post"), 10)?;
    let item_id = items
        .first()
        .map(|item| item.id.clone())
        .ok_or("missing polled alpine-post item")?;
    lib.store_mut().store_news_translation(
        &NewsItemTranslationInput {
            source_id: "alpine-post".to_owned(),
            item_id: item_id.clone(),
            item_revision: 1,
            target: "fr-CA".to_owned(),
            profile_id: profile.id.clone(),
            profile_sha256: profile.profile_sha256.clone(),
            source_language: Some("fr".to_owned()),
            state: "translated".to_owned(),
            reason: None,
            translated_title: Some("Alerte reservoir alpin".to_owned()),
            translated_summary: Some("Les autorites ont ouvert le reservoir.".to_owned()),
            translated_body: Some("Le debit du reservoir reste stable.".to_owned()),
        },
        120,
    )?;
    Ok(item_id)
}

async fn prepare_alpine_post_v1_story(
    origin: &str,
    lib_dir: &Path,
) -> Result<String, Box<dyn std::error::Error>> {
    use sigy_service::sources::HttpSource;

    {
        let mut lib = Library::open(lib_dir, true)?;
        lib.store_mut().register_source(
            "radio:seed:v1",
            &HttpSource::new(
                "Seed Station",
                "https://radio.invalid/stream",
                NetworkScope::PublicInternet {},
            )?,
        )?;
    }
    let profile = build_mt_bi_profile(lib_dir)?;
    let (shutdown, task) = start_service(lib_dir).await?;
    let spec = build_alpine_post_spec(origin)?;
    control::request(
        lib_dir,
        Operation::News {
            command: NewsOperation::AddSource {
                spec: Box::new(spec),
            },
        },
    )
    .await?;
    control::request(
        lib_dir,
        Operation::News {
            command: NewsOperation::Refresh {
                id: "alpine-post".to_owned(),
                force: false,
            },
        },
    )
    .await?;
    control::request(
        lib_dir,
        Operation::Analysis {
            command: AnalysisOperation::TranslationProfile {
                command: TranslationProfileOperation::Add {
                    profile: Box::new(profile.clone()),
                },
            },
        },
    )
    .await?;
    control::request(
        lib_dir,
        Operation::Monitor {
            command: MonitorOperation::Create {
                id: "mon-river".to_owned(),
                spec: Box::new(build_river_monitor_spec(&profile.id)),
            },
        },
    )
    .await?;
    wait_refresh_count(lib_dir, "alpine-post", 1).await?;

    let _ = shutdown.send(());
    let _ = timeout(Duration::from_secs(5), task).await;
    seed_v1_item_translation(lib_dir, &profile)
}

async fn verify_translations_and_publish_finding(lib_dir: &Path, item_id: &str) -> TestResult {
    // Undeclared target 'es' fails closed immediately at actor admission.
    let undeclared = control::request(
        lib_dir,
        Operation::News {
            command: NewsOperation::TranslateItem {
                source_id: "alpine-post".to_owned(),
                item_id: item_id.to_owned(),
                revision: Some(1),
                profile: "mt-bi".to_owned(),
                target: "es".to_owned(),
            },
        },
    )
    .await;
    assert!(undeclared.is_err());

    let tr_list = control::request(
        lib_dir,
        Operation::News {
            command: NewsOperation::ListTranslations {
                source_id: "alpine-post".to_owned(),
                item_id: item_id.to_owned(),
                revision: Some(1),
            },
        },
    )
    .await?;
    assert_eq!(tr_list.news.as_ref().map(|n| n.translations.len()), Some(1));

    // Unmatched literal term refuses finding publication.
    let bad_find = control::request(
        lib_dir,
        Operation::News {
            command: NewsOperation::PublishFinding {
                spec: Box::new(sigy_service::news::NewsFindingSpec {
                    monitor_id: "mon-river".to_owned(),
                    finding_id: "find-bad".to_owned(),
                    audio_finding_id: None,
                    source_id: "alpine-post".to_owned(),
                    item_id: item_id.to_owned(),
                    item_revision: 1,
                    translation_target: Some("fr-CA".to_owned()),
                    translation_revision: Some(1),
                    matched_term: "absent-keyword".to_owned(),
                }),
            },
        },
    )
    .await;
    assert!(bad_find.is_err());

    let find = control::request(
        lib_dir,
        Operation::News {
            command: NewsOperation::PublishFinding {
                spec: Box::new(sigy_service::news::NewsFindingSpec {
                    monitor_id: "mon-river".to_owned(),
                    finding_id: "find-1".to_owned(),
                    audio_finding_id: None,
                    source_id: "alpine-post".to_owned(),
                    item_id: item_id.to_owned(),
                    item_revision: 1,
                    translation_target: Some("fr-CA".to_owned()),
                    translation_revision: Some(1),
                    matched_term: "RESERVOIR".to_owned(),
                }),
            },
        },
    )
    .await?;
    let finding = find
        .news
        .as_ref()
        .and_then(|n| n.finding.as_ref())
        .ok_or("finding missing")?;
    assert!(!finding.stale_item);
    assert!(finding.excerpt.contains("reservoir"));
    Ok(())
}

fn verify_news_translation_backup(lib_dir: &Path, root: &Path, item_id: &str) -> TestResult {
    let backup_dir = root.join("backup");
    let restore_dir = root.join("restored");
    let lib_closed = Library::open(lib_dir, false)?;
    sigy_service::backup::backup(&lib_closed, &backup_dir)?;
    drop(lib_closed);
    sigy_service::backup::verify(&backup_dir)?;
    sigy_service::backup::restore(&backup_dir, &restore_dir)?;
    let restored = Library::open(&restore_dir, false)?;
    assert_eq!(
        restored
            .store()
            .list_news_findings(Some("mon-river"), 10)?
            .len(),
        1
    );
    assert_eq!(
        restored
            .store()
            .list_news_translations("alpine-post", item_id, Some(1))?
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn news_translations_findings_and_stale_item_roundtrip() -> TestResult {
    let srv = LoopbackNewsServer::start().await?;
    let origin = format!("http://127.0.0.1:{}", srv.port);
    srv.set("/robots.txt", "404 Not Found", "text/plain", "");
    srv.set(
        "/rss.xml",
        "200 OK",
        "application/rss+xml",
        &format!(
            "<rss version=\"2.0\"><channel><title>Alpine</title>\
             <item><guid>story-1</guid><title>Reservoir Alert</title>\
             <link>{origin}/articles/1</link><description>{}</description></item>\
             </channel></rss>",
            wire_story()
        ),
    );

    let root = tempfile::tempdir()?;
    let lib_dir = root.path().join("lib");
    let item_id = prepare_alpine_post_v1_story(&origin, &lib_dir).await?;
    let (shutdown2, task2) = start_service(&lib_dir).await?;
    verify_translations_and_publish_finding(&lib_dir, &item_id).await?;

    // Poll updated RSS entry -> item rev 2 marks the rev 1 finding stale without overwriting it.
    srv.set(
        "/rss.xml",
        "200 OK",
        "application/rss+xml",
        &format!(
            "<rss version=\"2.0\"><channel><title>Alpine</title>\
             <item><guid>story-1</guid><title>Reservoir Alert (Updated)</title>\
             <link>{origin}/articles/1</link><description>Updated bulletin text.</description></item>\
             </channel></rss>"
        ),
    );
    sleep(Duration::from_millis(5_100)).await;
    control::request(
        &lib_dir,
        Operation::News {
            command: NewsOperation::Refresh {
                id: "alpine-post".to_owned(),
                force: true,
            },
        },
    )
    .await?;
    wait_refresh_count(&lib_dir, "alpine-post", 2).await?;

    let shown = control::request(
        &lib_dir,
        Operation::News {
            command: NewsOperation::ShowFinding {
                monitor_id: "mon-river".to_owned(),
                finding_id: "find-1".to_owned(),
            },
        },
    )
    .await?;
    let updated_view = shown
        .news
        .as_ref()
        .and_then(|n| n.finding.as_ref())
        .ok_or("finding missing")?;
    assert!(updated_view.stale_item);
    assert_eq!(updated_view.item_revision, 1);

    let _ = shutdown2.send(());
    let _ = timeout(Duration::from_secs(5), task2).await;
    verify_news_translation_backup(&lib_dir, root.path(), &item_id)
}

async fn setup_nile_wire_items(
    lib_dir: &Path,
    origin: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    control::request(
        lib_dir,
        Operation::News {
            command: NewsOperation::AddSource {
                spec: Box::new(NewsSourceSpec {
                    id: "nile-wire".to_owned(),
                    name: "Nile Wire".to_owned(),
                    mode: NewsMode::Feed,
                    feed_url: Some(format!("{origin}/rss.xml")),
                    origin: origin.to_owned(),
                    language_hint: Some("ar".to_owned()),
                    network: NetworkScope::PinnedAddress {
                        address: "127.0.0.1".parse()?,
                    },
                    redirects: RedirectPolicy::Deny,
                    poll_floor_ms: DEFAULT_POLL_FLOOR_MS,
                    coverage: NewsCoverageArea {
                        country_code: "EG".to_owned(),
                        city: Some("Alexandria".to_owned()),
                        lat_e5: Some(3_120_176),
                        lon_e5: Some(2_991_582),
                        radius_km: Some(25),
                        geo_origin: NewsGeoOrigin::SourceDeclared,
                    },
                    scrape: None,
                }),
            },
        },
    )
    .await?;
    control::request(
        lib_dir,
        Operation::News {
            command: NewsOperation::Refresh {
                id: "nile-wire".to_owned(),
                force: true,
            },
        },
    )
    .await?;
    wait_refresh_count(lib_dir, "nile-wire", 1).await?;

    let items = control::request(
        lib_dir,
        Operation::News {
            command: NewsOperation::ListItems {
                source_id: Some("nile-wire".to_owned()),
                limit: 10,
            },
        },
    )
    .await?
    .news
    .ok_or("items missing")?
    .items;
    assert_eq!(items.len(), 2);
    Ok(items.into_iter().map(|i| i.id).collect())
}

#[tokio::test]
async fn news_geotag_corroboration_place_anomaly_and_restore_roundtrip() -> TestResult {
    let srv = LoopbackNewsServer::start().await?;
    let origin = format!("http://127.0.0.1:{}", srv.port);
    srv.set("/robots.txt", "404 Not Found", "text/plain", "");
    let wire = wire_story();
    srv.set(
        "/rss.xml",
        "200 OK",
        "application/rss+xml",
        &format!(
            "<rss version=\"2.0\"><channel><title>Nile</title>\
             <item><guid>nile-1</guid><title>Cairo reservoir surge note</title>\
             <link>{origin}/articles/1</link><description>{wire} Reports from القاهرة today.</description></item>\
             <item><guid>nile-2</guid><title>Cairo reservoir surge follow-up</title>\
             <link>{origin}/articles/2</link><description>Second Cairo canal maintenance bulletin.</description></item>\
             </channel></rss>"
        ),
    );

    let root = tempfile::tempdir()?;
    let lib_dir = root.path().join("lib");
    let backup_dir = root.path().join("backup");
    let restore_dir = root.path().join("restore");
    let (shutdown, task) = start_service(&lib_dir).await?;

    let item_ids = setup_nile_wire_items(&lib_dir, &origin).await?;
    for id in &item_ids {
        let geotagged = control::request(
            &lib_dir,
            Operation::News {
                command: NewsOperation::GeotagItem {
                    source_id: "nile-wire".to_owned(),
                    item_id: id.clone(),
                    revision: Some(1),
                },
            },
        )
        .await?
        .news
        .ok_or("geotag snap missing")?;
        assert!(geotagged.geo_inferences.iter().any(|g| {
            g.place_id == "geonames:360630" && g.geo_origin == NewsGeoOrigin::TextInferred
        }));
    }

    let corr = control::request(
        &lib_dir,
        Operation::News {
            command: NewsOperation::Corroborate {
                term: "Cairo".to_owned(),
                place_filter: Some("Cairo".to_owned()),
                country_filter: Some("EG".to_owned()),
                window_hours: 24,
            },
        },
    )
    .await?
    .news
    .and_then(|n| n.corroboration)
    .ok_or("corroboration missing")?;
    assert_eq!(corr.status, "unresolved");
    assert_eq!(corr.independence, "unknown");
    assert_eq!(corr.outlet_count, 2);

    control::request(
        &lib_dir,
        Operation::Anomaly {
            command: AnomalyOperation::Enable {},
        },
    )
    .await?;
    let anom = control::request(
        &lib_dir,
        Operation::Anomaly {
            command: AnomalyOperation::EvaluatePlace {
                place: "Cairo".to_owned(),
                keywords: vec!["Cairo".to_owned()],
                min_count: 2,
            },
        },
    )
    .await?
    .anomaly
    .ok_or("anomaly missing")?;
    assert_eq!(anom.signals.len(), 1);
    assert_eq!(anom.signals[0].subject_kind, "place");
    assert_eq!(anom.signals[0].status, "unverified");

    let _ = shutdown.send(());
    let _ = timeout(Duration::from_secs(5), task).await;

    let lib_closed = Library::open(&lib_dir, false)?;
    sigy_service::backup::backup(&lib_closed, &backup_dir)?;
    drop(lib_closed);
    sigy_service::backup::verify(&backup_dir)?;
    sigy_service::backup::restore(&backup_dir, &restore_dir)?;
    let restored = Library::open(&restore_dir, false)?;
    assert!(
        restored
            .store()
            .list_news_geo_inferences("nile-wire", &item_ids[0], Some(1))?
            .iter()
            .any(|g| g.place_id == "geonames:360630")
    );
    Ok(())
}

fn sample_scrape_spec(
    id: &str,
    origin: &str,
    redirects: RedirectPolicy,
) -> Result<NewsSourceSpec, Box<dyn std::error::Error>> {
    Ok(NewsSourceSpec {
        id: id.to_owned(),
        name: id.to_owned(),
        mode: NewsMode::Scrape,
        feed_url: None,
        origin: origin.to_owned(),
        language_hint: None,
        network: NetworkScope::PinnedAddress {
            address: "127.0.0.1".parse()?,
        },
        redirects,
        poll_floor_ms: DEFAULT_POLL_FLOOR_MS,
        coverage: NewsCoverageArea {
            country_code: "US".to_owned(),
            city: None,
            lat_e5: None,
            lon_e5: None,
            radius_km: None,
            geo_origin: NewsGeoOrigin::SourceDeclared,
        },
        scrape: Some(NewsScrapePolicy {
            allowed_origin: origin.to_owned(),
            listing_urls: vec![format!("{origin}/listing")],
            article_url_prefix: None,
            max_pages: 5,
            max_bytes_per_page: 256 * 1024,
            min_delay_ms: 5_000,
        }),
    })
}

async fn wait_source_condition(
    dir: &std::path::Path,
    source_id: &str,
    timeout_secs: u64,
    pred: impl Fn(&sigy_service::news::NewsSourceView) -> bool,
) -> Result<sigy_service::news::NewsSourceView, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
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
            && pred(src)
        {
            return Ok(src.clone());
        }
        sleep(Duration::from_millis(50)).await;
    }
    Err("timed out waiting for news source state".into())
}

fn seed_index_routes(srv: &LoopbackNewsServer, origin: &str) {
    srv.set(
        "/sitemap.xml",
        "200 OK",
        "application/xml",
        &format!(
            r"<sitemapindex>
        <sitemap><loc>{origin}/sitemap.xml</loc></sitemap>
        <sitemap><loc>https://third-party.example/pwn</loc></sitemap>
        <sitemap><loc>{origin}/private.xml</loc></sitemap>
        <sitemap><loc>{origin}/child.xml</loc></sitemap>
        <sitemap><loc>{origin}/child.xml#duplicate</loc></sitemap>
        </sitemapindex>"
        ),
    );
    srv.set(
        "/child.xml",
        "200 OK",
        "application/xml",
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
               <url><loc>http://third-party.example/pwn</loc></url>\
               <url><loc>{origin}.attacker.invalid/pwn</loc></url>\
               <url><loc>{origin}/articles/local</loc></url>\
             </urlset>"
        ),
    );
    srv.set(
        "/listing",
        "200 OK",
        "text/html",
        "<html><body>No links</body></html>",
    );
    srv.set(
        "/articles/local",
        "200 OK",
        "text/html",
        "<html><head><title>Local</title></head><body><article><p>Local origin article body text.</p></article></body></html>",
    );
}

#[tokio::test]
async fn scrape_enforces_same_origin_and_robots_fails_closed_on_429() -> TestResult {
    let srv = LoopbackNewsServer::start().await?;
    let origin = format!("http://127.0.0.1:{}", srv.port);
    srv.set("/robots.txt", "429 Too Many Requests", "text/plain", "");
    seed_index_routes(&srv, &origin);
    let root = tempfile::tempdir()?;
    let lib_dir = root.path().join("lib");
    let (shutdown, task) = start_service(&lib_dir).await?;

    let bad_redirects = control::request(
        &lib_dir,
        Operation::News {
            command: NewsOperation::AddSource {
                spec: Box::new(sample_scrape_spec(
                    "bad-red",
                    &origin,
                    RedirectPolicy::Public,
                )?),
            },
        },
    )
    .await;
    assert!(bad_redirects.is_err());

    control::request(
        &lib_dir,
        Operation::News {
            command: NewsOperation::AddSource {
                spec: Box::new(sample_scrape_spec(
                    "safe-scrape",
                    &origin,
                    RedirectPolicy::Deny,
                )?),
            },
        },
    )
    .await?;

    control::request(
        &lib_dir,
        Operation::News {
            command: NewsOperation::Refresh {
                id: "safe-scrape".to_owned(),
                force: true,
            },
        },
    )
    .await?;
    let first =
        wait_source_condition(&lib_dir, "safe-scrape", 8, |s| s.last_refresh_ms.is_some()).await?;
    assert_eq!(first.health.pages_fetched, 0);
    assert!(first.health.robots_skipped_count >= 1);
    assert!(!srv.hits().iter().any(|h| h == "/listing"));

    sleep(Duration::from_millis(5_100)).await;
    srv.set(
        "/robots.txt",
        "200 OK",
        "text/plain",
        &format!(
            "User-agent: *\nAllow: /\nDisallow: /private.xml\nSitemap: {origin}/sitemap.xml\n"
        ),
    );
    control::request(
        &lib_dir,
        Operation::News {
            command: NewsOperation::Refresh {
                id: "safe-scrape".to_owned(),
                force: true,
            },
        },
    )
    .await?;
    let second =
        wait_source_condition(&lib_dir, "safe-scrape", 20, |s| s.health.pages_fetched >= 3).await?;
    assert!(second.health.articles_extracted >= 1);
    let hits = srv.hits();
    assert_eq!(
        hits.iter().filter(|h| h.as_str() == "/child.xml").count(),
        1
    );
    assert_eq!(
        hits.iter().filter(|h| h.as_str() == "/sitemap.xml").count(),
        1
    );
    assert!(!hits.iter().any(|h| h == "/private.xml"));
    assert!(hits.iter().any(|h| h == "/articles/local"));
    assert!(!hits.iter().any(|h| h.contains("pwn")));

    let _ = shutdown.send(());
    let _ = timeout(Duration::from_secs(5), task).await;
    Ok(())
}

fn seed_lastmod_routes(srv: &LoopbackNewsServer, origin: &str, a_lastmod: &str, a_body: &str) {
    srv.set(
        "/robots.txt",
        "200 OK",
        "text/plain",
        &format!("User-agent: *\nAllow: /\nSitemap: {origin}/sitemap.xml\n"),
    );
    srv.set(
        "/listing",
        "200 OK",
        "text/html",
        "<html><body>No direct links</body></html>",
    );
    srv.set(
        "/sitemap.xml",
        "200 OK",
        "application/xml",
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\
               <url><loc>{origin}/articles/a</loc><lastmod>{a_lastmod}</lastmod></url>\
               <url><loc>{origin}/articles/no-lastmod</loc></url>\
               <url><loc>{origin}/articles/flaky</loc><lastmod>2026-12-20T00:00:00Z</lastmod></url>\
             </urlset>"
        ),
    );
    srv.set(
        "/articles/a",
        "200 OK",
        "text/html",
        &format!(
            "<html><head><title>Story A</title></head><body><article><p>{a_body}</p></article></body></html>"
        ),
    );
    srv.set(
        "/articles/no-lastmod",
        "200 OK",
        "text/html",
        "<html><head><title>No Lastmod</title></head><body><article><p>Fallback fetch without lastmod.</p></article></body></html>",
    );
}

fn count_hits(srv: &LoopbackNewsServer, path: &str) -> usize {
    srv.hits().iter().filter(|h| h.as_str() == path).count()
}

async fn run_forced_refresh(
    dir: &Path,
    source_id: &str,
    prev_refresh_ms: Option<i64>,
) -> Result<sigy_service::news::NewsSourceView, Box<dyn std::error::Error>> {
    control::request(
        dir,
        Operation::News {
            command: NewsOperation::Refresh {
                id: source_id.to_owned(),
                force: true,
            },
        },
    )
    .await?;
    wait_source_condition(dir, source_id, 20, |s| {
        s.last_refresh_ms.is_some() && s.last_refresh_ms != prev_refresh_ms
    })
    .await
}

async fn verify_lastmod_survives_restore(
    srv: &LoopbackNewsServer,
    lib_dir: &Path,
    root: &Path,
    prev_refresh_ms: Option<i64>,
) -> TestResult {
    let backup_dir = root.join("backup");
    let restore_dir = root.join("restored");
    let lib_closed = Library::open(lib_dir, false)?;
    sigy_service::backup::backup(&lib_closed, &backup_dir)?;
    drop(lib_closed);
    sigy_service::backup::verify(&backup_dir)?;
    sigy_service::backup::restore(&backup_dir, &restore_dir)?;

    sleep(Duration::from_millis(5_100)).await;
    let (shutdown, task) = start_service(&restore_dir).await?;
    let _ = run_forced_refresh(&restore_dir, "lastmod-src", prev_refresh_ms).await?;
    assert_eq!(count_hits(srv, "/articles/a"), 2);
    assert_eq!(count_hits(srv, "/articles/flaky"), 2);
    assert_eq!(count_hits(srv, "/articles/no-lastmod"), 4);

    let _ = shutdown.send(());
    let _ = timeout(Duration::from_secs(5), task).await;
    Ok(())
}

#[tokio::test]
async fn sitemap_lastmod_history_skips_unchanged_refetches_updated_and_survives_restore()
-> TestResult {
    let srv = LoopbackNewsServer::start().await?;
    let origin = format!("http://127.0.0.1:{}", srv.port);
    seed_lastmod_routes(
        &srv,
        &origin,
        "2026-12-20T00:00:00Z",
        "Initial story A revision text.",
    );
    srv.set(
        "/articles/flaky",
        "500 Internal Server Error",
        "text/plain",
        "",
    );

    let root = tempfile::tempdir()?;
    let lib_dir = root.path().join("lib");
    let (shutdown, task) = start_service(&lib_dir).await?;

    let mut spec = sample_scrape_spec("lastmod-src", &origin, RedirectPolicy::Deny)?;
    if let Some(scrape) = spec.scrape.as_mut() {
        scrape.max_pages = 10;
    }
    control::request(
        &lib_dir,
        Operation::News {
            command: NewsOperation::AddSource {
                spec: Box::new(spec),
            },
        },
    )
    .await?;

    // Refresh 1: /articles/a and /articles/no-lastmod succeed; /articles/flaky returns 503.
    let r1 = run_forced_refresh(&lib_dir, "lastmod-src", None).await?;
    assert_eq!(count_hits(&srv, "/articles/a"), 1);
    assert_eq!(count_hits(&srv, "/articles/no-lastmod"), 1);
    assert_eq!(count_hits(&srv, "/articles/flaky"), 1);

    // Refresh 2: /articles/a skips (same lastmod), /articles/no-lastmod falls back, /articles/flaky retries.
    sleep(Duration::from_millis(5_100)).await;
    srv.set(
        "/articles/flaky",
        "200 OK",
        "text/html",
        "<html><head><title>Flaky</title></head><body><article><p>Recovered flaky story body.</p></article></body></html>",
    );
    let r2 = run_forced_refresh(&lib_dir, "lastmod-src", r1.last_refresh_ms).await?;
    assert_eq!(count_hits(&srv, "/articles/a"), 1);
    assert_eq!(count_hits(&srv, "/articles/no-lastmod"), 2);
    assert_eq!(count_hits(&srv, "/articles/flaky"), 2);

    // Refresh 3: bump /articles/a lastmod; /articles/a re-fetches to rev 2 while /articles/flaky skips.
    sleep(Duration::from_millis(5_100)).await;
    seed_lastmod_routes(
        &srv,
        &origin,
        "2026-12-22T12:00:00Z",
        "Updated story A revision two body text.",
    );
    let r3 = run_forced_refresh(&lib_dir, "lastmod-src", r2.last_refresh_ms).await?;
    assert_eq!(count_hits(&srv, "/articles/a"), 2);
    assert_eq!(count_hits(&srv, "/articles/flaky"), 2);

    let items_snap = control::request(
        &lib_dir,
        Operation::News {
            command: NewsOperation::ListItems {
                source_id: Some("lastmod-src".to_owned()),
                limit: 10,
            },
        },
    )
    .await?;
    let expected_url = format!("{origin}/articles/a");
    let story_a = items_snap
        .news
        .as_ref()
        .and_then(|n| {
            n.items
                .iter()
                .find(|item| item.canonical_url.as_deref() == Some(expected_url.as_str()))
        })
        .ok_or("story a missing")?;
    assert_eq!(story_a.revision, 2);
    assert!(story_a.body_text.contains("Updated story A revision two"));

    let _ = shutdown.send(());
    let _ = timeout(Duration::from_secs(5), task).await;
    verify_lastmod_survives_restore(&srv, &lib_dir, root.path(), r3.last_refresh_ms).await
}
