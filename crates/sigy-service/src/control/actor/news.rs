use std::{collections::HashSet, time::Duration};

use sha2::{Digest, Sha256};

use super::{Actor, Message};
use crate::{
    Error, Result,
    news::{
        DEFAULT_MIN_DELAY_MS, NewsExtractionState, NewsItemIdentityKind, NewsMode,
        NewsScrapePolicy,
        dedup::normalized_sha256,
        extract::{extract_article, extract_same_origin_listing_links},
        feed::parse_news_feed,
        politeness::HostPolitenessState,
        robots::{RobotsPolicy, robots_forbids_storage},
        sitemap::{SitemapKind, parse_sitemap},
    },
    podcast::document_sha256,
    sources::{
        HttpSource, NetworkScope, RedirectPolicy,
        http::{AcquisitionLimits, ConditionalFetch, HttpAcquirer},
    },
    storage::{
        news_items::{
            MAX_ITEMS_PER_SOURCE, NewsItemInput, NewsRefreshCommit, NewsRefreshContext,
            NewsSitemapUrlUpdate,
        },
        now_ms,
    },
};

struct CrawlState {
    items: Vec<NewsItemInput>,
    seen_urls: HashSet<String>,
    mark_omitted: bool,
    etag: Option<String>,
    last_modified: Option<String>,
    next_allowed_ms: Option<i64>,
    document_sha256: Option<String>,
    pages_fetched: u32,
    partial_count: u32,
    unsupported_count: u32,
    empty_count: u32,
    robots_skipped_count: u32,
    failure: Option<String>,
    rate_limited: bool,
    retry_after_secs: Option<u64>,
    reset_failures: bool,
    sitemap_updates: Vec<NewsSitemapUrlUpdate>,
}

impl CrawlState {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            seen_urls: HashSet::new(),
            mark_omitted: false,
            etag: None,
            last_modified: None,
            next_allowed_ms: None,
            document_sha256: None,
            pages_fetched: 0,
            partial_count: 0,
            unsupported_count: 0,
            empty_count: 0,
            robots_skipped_count: 0,
            failure: None,
            rate_limited: false,
            retry_after_secs: None,
            reset_failures: true,
            sitemap_updates: Vec::new(),
        }
    }

    fn into_commit(self, source_id: String) -> NewsRefreshCommit {
        NewsRefreshCommit {
            source_id,
            items: self.items,
            mark_omitted: self.mark_omitted,
            etag: self.etag,
            last_modified: self.last_modified,
            next_allowed_ms: self.next_allowed_ms,
            document_sha256: self.document_sha256,
            pages_fetched: self.pages_fetched,
            partial_count: self.partial_count,
            unsupported_count: self.unsupported_count,
            empty_count: self.empty_count,
            robots_skipped_count: self.robots_skipped_count,
            failure: self.failure,
            reset_failures: self.reset_failures,
            sitemap_updates: self.sitemap_updates,
        }
    }
}

impl Actor {
    pub(super) fn start_news_refresh(&mut self, id: &str, force: bool) -> Result<()> {
        if self.news_worker.is_some() {
            return Err(Error::InvalidInput("news refresh already in progress"));
        }
        let ctx = self.library.store().load_news_source_refresh_context(id)?;
        let now = now_ms()?;
        if ctx.next_allowed_ms.is_some_and(|next| now < next) {
            return Err(Error::InvalidInput("host politeness cooldown active"));
        }
        if !force
            && !HostPolitenessState::can_poll_auto(ctx.last_refresh_ms, ctx.spec.poll_floor_ms, now)
        {
            return Err(Error::InvalidInput(
                "news automatic poll floor active; use --force",
            ));
        }
        let worker_id = id.to_owned();
        let acquirer = self.acquirer.clone();
        self.news_worker = Some(self.spawn_worker(
            move |mut stop| async move {
                tokio::select! {
                    biased;
                    _ = stop.changed() => Err(Error::Acquisition("news refresh stopped")),
                    result = fetch_news_source(&acquirer, &ctx, now) => result,
                }
            },
            move |result| Message::NewsFinished {
                source_id: worker_id,
                result,
            },
        )?);
        Ok(())
    }

    pub(super) fn finish_news_refresh(
        &mut self,
        source_id: &str,
        result: Result<NewsRefreshCommit>,
    ) -> Result<()> {
        self.news_worker.take();
        let now = now_ms()?;
        match result {
            Ok(commit) => {
                let _ = self.library.store_mut().commit_news_refresh(&commit, now)?;
                Ok(())
            }
            Err(err) => {
                let prev_failures = self
                    .library
                    .store()
                    .load_news_source_refresh_context(source_id)
                    .map_or(0, |ctx| ctx.consecutive_failures);
                let mut pol = HostPolitenessState {
                    consecutive_failures: prev_failures,
                    backoff_step: prev_failures,
                    ..HostPolitenessState::default()
                };
                pol.finish_throttle_or_error(
                    None,
                    u64::try_from(now).unwrap_or(1),
                    DEFAULT_MIN_DELAY_MS,
                    now,
                );
                let commit = NewsRefreshCommit {
                    source_id: source_id.to_owned(),
                    items: Vec::new(),
                    mark_omitted: false,
                    etag: None,
                    last_modified: None,
                    next_allowed_ms: Some(pol.next_allowed_ms),
                    document_sha256: None,
                    pages_fetched: 0,
                    partial_count: 0,
                    unsupported_count: 0,
                    empty_count: 0,
                    robots_skipped_count: 0,
                    failure: Some(err.to_string()),
                    reset_failures: false,
                    sitemap_updates: Vec::new(),
                };
                let _ = self.library.store_mut().commit_news_refresh(&commit, now)?;
                Ok(())
            }
        }
    }

    pub(super) fn start_news_translation(
        &mut self,
        source_id: &str,
        item_id: &str,
        revision: Option<i64>,
        profile_id: &str,
        target: &str,
    ) -> Result<i64> {
        if self.news_translation_worker.is_some() {
            return Err(Error::InvalidInput("news translation already in progress"));
        }
        let target = crate::translation::canonical_target(target)?;
        let item = self
            .library
            .store()
            .show_news_item(source_id, item_id, revision)?;
        let profile = self.library.store().translation_profile(profile_id)?;
        if profile.identity().ok().as_deref() != Some(profile.profile_sha256.as_str()) {
            return Err(Error::Analysis("profile-unavailable"));
        }
        if !profile.declares_target(&target) {
            return Err(Error::InvalidInput(
                "translation target not declared by profile",
            ));
        }
        let item_rev = item.revision;
        let msg_source = item.source_id.clone();
        let msg_item = item.id.clone();
        let task = crate::recognizer::translate::NewsTranslationTask {
            directory: self.library.directory().to_path_buf(),
            source_id: item.source_id,
            item_id: item.id,
            item_revision: item_rev,
            profile,
            target,
            language: item.language_hint,
            title: item.title,
            summary_text: item.summary_text,
            body_text: item.body_text,
        };
        self.news_translation_worker = Some(self.spawn_worker(
            move |signal| crate::recognizer::translate::run_news_item(task, signal),
            move |result| Message::NewsTranslationFinished {
                source_id: msg_source,
                item_id: msg_item,
                result,
            },
        )?);
        Ok(item_rev)
    }

    pub(super) fn finish_news_translation(
        &mut self,
        result: Result<crate::storage::news_items::NewsItemTranslationInput>,
    ) -> Result<()> {
        self.news_translation_worker.take();
        let input = result?;
        let now = now_ms()?;
        let _ = self
            .library
            .store_mut()
            .store_news_translation(&input, now)?;
        Ok(())
    }
}

async fn fetch_news_source(
    acquirer: &HttpAcquirer,
    ctx: &NewsRefreshContext,
    started_ms: i64,
) -> Result<NewsRefreshCommit> {
    let robots = fetch_robots_policy(acquirer, ctx).await;
    let min_delay_ms = ctx
        .spec
        .scrape
        .as_ref()
        .map_or(DEFAULT_MIN_DELAY_MS, |s| s.min_delay_ms);
    let mut state = CrawlState::new();
    let mut pol = HostPolitenessState {
        consecutive_failures: ctx.consecutive_failures,
        backoff_step: ctx.consecutive_failures,
        crawl_delay_ms: robots.crawl_delay_ms(),
        ..HostPolitenessState::default()
    };

    if matches!(ctx.spec.mode, NewsMode::Feed | NewsMode::Both) {
        fetch_feed_phase(acquirer, ctx, &robots, &mut state).await?;
    }
    if !state.rate_limited
        && matches!(ctx.spec.mode, NewsMode::Scrape | NewsMode::Both)
        && let Some(scrape) = &ctx.spec.scrape
    {
        let mut runner = ScrapeRunner::new(acquirer, ctx, &robots, scrape, &mut state);
        runner.run().await?;
    }

    if state.rate_limited {
        pol.finish_throttle_or_error(
            state.retry_after_secs,
            u64::try_from(started_ms).unwrap_or(1),
            min_delay_ms,
            started_ms,
        );
        state.next_allowed_ms = Some(pol.next_allowed_ms);
        state.reset_failures = false;
        state.mark_omitted = false;
    } else {
        pol.finish_success(min_delay_ms, robots.crawl_delay_ms(), started_ms);
        state.next_allowed_ms = Some(pol.next_allowed_ms);
    }
    Ok(state.into_commit(ctx.spec.id.clone()))
}

async fn fetch_robots_policy(acquirer: &HttpAcquirer, ctx: &NewsRefreshContext) -> RobotsPolicy {
    let Ok(origin_url) = reqwest::Url::parse(&ctx.spec.origin) else {
        return RobotsPolicy::from_http_response(None, None);
    };
    let Ok(robots_url) = origin_url.join("/robots.txt") else {
        return RobotsPolicy::from_http_response(None, None);
    };
    let Ok(source) = HttpSource::new(&ctx.spec.name, robots_url.as_str(), ctx.spec.network)
        .and_then(|s| s.with_redirects(ctx.spec.redirects))
    else {
        return RobotsPolicy::from_http_response(None, None);
    };
    let Ok(limits) = AcquisitionLimits::new(512 * 1024, Duration::from_secs(5)) else {
        return RobotsPolicy::from_http_response(None, None);
    };
    match acquirer
        .conditional_document(&source, limits, "text/plain", None, None)
        .await
    {
        Ok(ConditionalFetch::Ok { status, bytes, .. }) => {
            let text = String::from_utf8_lossy(&bytes);
            RobotsPolicy::from_http_response(Some(status), Some(&text))
        }
        Ok(ConditionalFetch::RateLimited { .. } | ConditionalFetch::NotModified { .. }) => {
            RobotsPolicy::DisallowAll {
                sitemaps: Vec::new(),
            }
        }
        Ok(ConditionalFetch::HttpStatus { status }) => {
            RobotsPolicy::from_http_response(Some(status), None)
        }
        Err(_) => RobotsPolicy::from_http_response(None, None),
    }
}

async fn fetch_feed_phase(
    acquirer: &HttpAcquirer,
    ctx: &NewsRefreshContext,
    robots: &RobotsPolicy,
    state: &mut CrawlState,
) -> Result<()> {
    let Some(feed_url) = ctx.spec.feed_url.as_deref() else {
        return Ok(());
    };
    let parsed_url = reqwest::Url::parse(feed_url).ok();
    if !robots.is_allowed(&path_with_query(parsed_url.as_ref())) {
        state.robots_skipped_count = state.robots_skipped_count.saturating_add(1);
        return Ok(());
    }
    let source = HttpSource::new(&ctx.spec.name, feed_url, ctx.spec.network)?
        .with_redirects(ctx.spec.redirects)?;
    let limits = AcquisitionLimits::new(8 * 1024 * 1024, Duration::from_secs(5))?;
    match acquirer
        .conditional_document(
            &source,
            limits,
            "application/xml",
            ctx.etag.as_deref(),
            ctx.last_modified.as_deref(),
        )
        .await?
    {
        ConditionalFetch::NotModified {
            etag,
            last_modified,
        } => {
            state.etag = etag.or_else(|| ctx.etag.clone());
            state.last_modified = last_modified.or_else(|| ctx.last_modified.clone());
            state.mark_omitted = false;
        }
        ConditionalFetch::RateLimited {
            status,
            retry_after_secs,
        } => {
            state.rate_limited = true;
            state.retry_after_secs = retry_after_secs;
            state.failure = Some(format!("feed rate limited (HTTP {status})"));
        }
        ConditionalFetch::HttpStatus { status } => {
            state.failure = Some(format!("feed HTTP {status}"));
        }
        ConditionalFetch::Ok {
            etag,
            last_modified,
            x_robots_tag,
            bytes,
            ..
        } => {
            ingest_feed_body(
                ctx,
                parsed_url.as_ref(),
                (etag, last_modified, x_robots_tag, &bytes),
                state,
            )?;
        }
    }
    Ok(())
}

fn ingest_feed_body(
    ctx: &NewsRefreshContext,
    parsed_url: Option<&reqwest::Url>,
    resp: (Option<String>, Option<String>, Option<String>, &[u8]),
    state: &mut CrawlState,
) -> Result<()> {
    let (etag, last_modified, x_robots_tag, bytes) = resp;
    state.pages_fetched = state.pages_fetched.saturating_add(1);
    state.document_sha256 = Some(document_sha256(&Sha256::digest(bytes)));
    state.etag = etag.or_else(|| ctx.etag.clone());
    state.last_modified = last_modified.or_else(|| ctx.last_modified.clone());
    if robots_forbids_storage(x_robots_tag.as_deref(), None) {
        state.robots_skipped_count = state.robots_skipped_count.saturating_add(1);
        return Ok(());
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::InvalidInput("feed body is not valid UTF-8"))?;
    let parsed = parse_news_feed(text, parsed_url)?;
    state.mark_omitted = true;
    for entry in parsed.items {
        if entry.summary_text.trim().is_empty() && entry.body_text.trim().is_empty() {
            state.empty_count = state.empty_count.saturating_add(1);
        }
        if let Some(ref url) = entry.canonical_url {
            state.seen_urls.insert(url.clone());
        }
        let item_id = safe_item_id(&entry.identity_key);
        merge_or_push_item(
            &mut state.items,
            NewsItemInput {
                item_id,
                identity_kind: entry.identity_kind,
                guid: entry.publisher_id,
                canonical_url: entry.canonical_url,
                title: entry.title,
                author: entry.author,
                rights: entry.rights.or_else(|| parsed.feed_rights.clone()),
                published_ms: entry.published_ms,
                updated_ms: entry.updated_ms,
                language_hint: entry.language_hint.or_else(|| parsed.feed_language.clone()),
                extraction_state: NewsExtractionState::Full,
                summary_text: entry.summary_text,
                body_text: entry.body_text,
            },
        );
    }
    Ok(())
}

struct ScrapeCandidate {
    url: String,
    sitemap_lastmod_ms: Option<i64>,
}

struct ScrapeRunner<'a> {
    acquirer: &'a HttpAcquirer,
    ctx: &'a NewsRefreshContext,
    robots: &'a RobotsPolicy,
    scrape: &'a NewsScrapePolicy,
    state: &'a mut CrawlState,
    article_candidates: Vec<ScrapeCandidate>,
    attempts: u32,
    pace_ms: u64,
}

impl<'a> ScrapeRunner<'a> {
    fn new(
        acquirer: &'a HttpAcquirer,
        ctx: &'a NewsRefreshContext,
        robots: &'a RobotsPolicy,
        scrape: &'a NewsScrapePolicy,
        state: &'a mut CrawlState,
    ) -> Self {
        let is_loopback = matches!(ctx.spec.network, NetworkScope::PinnedAddress { address } if address.is_loopback());
        let pace_ms = if is_loopback {
            robots.crawl_delay_ms().unwrap_or(0).min(20)
        } else {
            scrape
                .min_delay_ms
                .max(robots.crawl_delay_ms().unwrap_or(0))
        };
        Self {
            acquirer,
            ctx,
            robots,
            scrape,
            article_candidates: Vec::new(),
            attempts: state.pages_fetched,
            state,
            pace_ms,
        }
    }

    async fn run(&mut self) -> Result<()> {
        for listing in &self.scrape.listing_urls {
            if !self.can_fetch_more() {
                break;
            }
            if let Ok(parsed) = reqwest::Url::parse(listing)
                && self.is_same_allowed_origin(&parsed)
            {
                self.collect_listing(&parsed).await?;
            }
        }
        self.discover_sitemaps().await?;
        let targets = std::mem::take(&mut self.article_candidates);
        for candidate in targets {
            if !self.can_fetch_more() {
                break;
            }
            if let Ok(parsed) = reqwest::Url::parse(&candidate.url)
                && self.is_same_allowed_origin(&parsed)
            {
                self.fetch_article(&parsed, candidate.sitemap_lastmod_ms)
                    .await?;
            }
        }
        Ok(())
    }

    // Follow at most one index level. All requests share the listing/article budget.
    async fn discover_sitemaps(&mut self) -> Result<()> {
        let mut seen = HashSet::new();
        let fallback = format!("{}/sitemap.xml", self.scrape.allowed_origin);
        let roots = if self.robots.sitemaps().is_empty() {
            std::slice::from_ref(&fallback)
        } else {
            self.robots.sitemaps()
        };
        for root in roots {
            if !self.has_discovery_budget() {
                break;
            }
            let Some(url) = self.sitemap_url(root, &mut seen) else {
                continue;
            };
            for child in self.collect_sitemap(&url).await? {
                if !self.has_discovery_budget() {
                    break;
                }
                if let Some(url) = self.sitemap_url(&child, &mut seen) {
                    self.collect_sitemap(&url).await?;
                }
            }
        }
        Ok(())
    }

    fn sitemap_url(&self, raw: &str, seen: &mut HashSet<reqwest::Url>) -> Option<reqwest::Url> {
        let mut url = reqwest::Url::parse(raw).ok()?;
        url.set_fragment(None);
        (self.is_same_allowed_origin(&url)
            && url.username().is_empty()
            && url.password().is_none()
            && seen.insert(url.clone()))
        .then_some(url)
    }

    fn bounded_redirects(&self) -> RedirectPolicy {
        match self.ctx.spec.redirects {
            RedirectPolicy::Public => RedirectPolicy::SameOrigin,
            other => other,
        }
    }

    fn is_same_allowed_origin(&self, url: &reqwest::Url) -> bool {
        url.origin().ascii_serialization() == self.scrape.allowed_origin
    }

    // Preserve room for the articles already found on configured listings.
    fn has_discovery_budget(&self) -> bool {
        let remaining = self.scrape.max_pages.saturating_sub(self.attempts);
        !self.state.rate_limited
            && remaining > 1
            && usize::try_from(remaining - 1)
                .is_ok_and(|slots| slots >= self.article_candidates.len())
    }

    fn can_fetch_more(&self) -> bool {
        self.attempts < self.scrape.max_pages && !self.state.rate_limited
    }

    async fn pace(&mut self) {
        if self.attempts > 0 && self.pace_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.pace_ms)).await;
        }
        self.attempts = self.attempts.saturating_add(1);
    }

    fn normalize_candidate_url(&self, raw: &str) -> Option<String> {
        let mut parsed = reqwest::Url::parse(raw).ok()?;
        parsed.set_fragment(None);
        if !self.is_same_allowed_origin(&parsed) {
            return None;
        }
        let normalized = parsed.to_string();
        if let Some(prefix) = &self.scrape.article_url_prefix
            && !normalized.starts_with(prefix)
        {
            return None;
        }
        Some(normalized)
    }

    fn push_candidate_url(&mut self, url: &str) {
        let Some(normalized) = self.normalize_candidate_url(url) else {
            return;
        };
        if !self
            .article_candidates
            .iter()
            .any(|candidate| candidate.url == normalized)
        {
            self.article_candidates.push(ScrapeCandidate {
                url: normalized,
                sitemap_lastmod_ms: None,
            });
        }
    }

    fn push_sitemap_candidate(&mut self, url: &str, sitemap_lastmod_ms: Option<i64>) {
        let Some(normalized) = self.normalize_candidate_url(url) else {
            return;
        };
        if let Some(existing) = self
            .article_candidates
            .iter_mut()
            .find(|candidate| candidate.url == normalized)
        {
            existing.sitemap_lastmod_ms = match (existing.sitemap_lastmod_ms, sitemap_lastmod_ms) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            return;
        }
        if let Some(lastmod) = sitemap_lastmod_ms
            && self
                .ctx
                .sitemap_lastmod_ms
                .get(&normalized)
                .is_some_and(|prev| lastmod <= *prev)
        {
            return;
        }
        self.article_candidates.push(ScrapeCandidate {
            url: normalized,
            sitemap_lastmod_ms,
        });
    }

    async fn collect_sitemap(&mut self, url: &reqwest::Url) -> Result<Vec<String>> {
        if !self.is_same_allowed_origin(url) {
            return Ok(Vec::new());
        }
        if !self.robots.is_allowed(&path_with_query(Some(url))) {
            self.state.robots_skipped_count = self.state.robots_skipped_count.saturating_add(1);
            return Ok(Vec::new());
        }
        self.pace().await;
        let source = HttpSource::new(&self.ctx.spec.name, url.as_str(), self.ctx.spec.network)?
            .with_redirects(self.bounded_redirects())?;
        let limits =
            AcquisitionLimits::new(self.scrape.max_bytes_per_page, Duration::from_secs(5))?;
        match self
            .acquirer
            .conditional_document(&source, limits, "application/xml", None, None)
            .await?
        {
            ConditionalFetch::Ok {
                x_robots_tag,
                bytes,
                ..
            } => {
                self.state.pages_fetched = self.state.pages_fetched.saturating_add(1);
                if robots_forbids_storage(x_robots_tag.as_deref(), None) {
                    self.state.robots_skipped_count =
                        self.state.robots_skipped_count.saturating_add(1);
                    return Ok(Vec::new());
                }
                if let Ok(text) = std::str::from_utf8(&bytes)
                    && let Ok(parsed) = parse_sitemap(text, Some(url))
                {
                    if parsed.kind == SitemapKind::Index {
                        return Ok(parsed.sub_sitemaps);
                    }
                    for entry in parsed.urls {
                        let lastmod = entry.effective_lastmod_ms();
                        self.push_sitemap_candidate(&entry.url, lastmod);
                    }
                }
            }
            ConditionalFetch::RateLimited {
                status,
                retry_after_secs,
            } => {
                self.state.rate_limited = true;
                self.state.retry_after_secs = retry_after_secs;
                self.state.failure = Some(format!("sitemap rate limited (HTTP {status})"));
            }
            ConditionalFetch::NotModified { .. } => {}
            ConditionalFetch::HttpStatus { status: 404 } if self.robots.sitemaps().is_empty() => {}
            ConditionalFetch::HttpStatus { status } => {
                self.state.failure = Some(format!("sitemap HTTP {status}"));
            }
        }
        Ok(Vec::new())
    }

    async fn collect_listing(&mut self, url: &reqwest::Url) -> Result<()> {
        if !self.is_same_allowed_origin(url) {
            return Ok(());
        }
        if !self.robots.is_allowed(&path_with_query(Some(url))) {
            self.state.robots_skipped_count = self.state.robots_skipped_count.saturating_add(1);
            return Ok(());
        }
        self.pace().await;
        let source = HttpSource::new(&self.ctx.spec.name, url.as_str(), self.ctx.spec.network)?
            .with_redirects(self.bounded_redirects())?;
        let limits =
            AcquisitionLimits::new(self.scrape.max_bytes_per_page, Duration::from_secs(5))?;
        match self
            .acquirer
            .conditional_document(&source, limits, "text/html", None, None)
            .await?
        {
            ConditionalFetch::Ok {
                x_robots_tag,
                bytes,
                ..
            } => {
                self.state.pages_fetched = self.state.pages_fetched.saturating_add(1);
                if robots_forbids_storage(x_robots_tag.as_deref(), None) {
                    self.state.robots_skipped_count =
                        self.state.robots_skipped_count.saturating_add(1);
                    return Ok(());
                }
                let html = String::from_utf8_lossy(&bytes);
                for link in extract_same_origin_listing_links(
                    &html,
                    url,
                    &self.scrape.allowed_origin,
                    self.scrape.article_url_prefix.as_deref(),
                    usize::try_from(self.scrape.max_pages).unwrap_or(50),
                ) {
                    self.push_candidate_url(&link);
                }
            }
            ConditionalFetch::RateLimited {
                status,
                retry_after_secs,
            } => {
                self.state.rate_limited = true;
                self.state.retry_after_secs = retry_after_secs;
                self.state.failure = Some(format!("listing rate limited (HTTP {status})"));
            }
            ConditionalFetch::NotModified { .. } => {}
            ConditionalFetch::HttpStatus { status } => {
                self.state.failure = Some(format!("listing HTTP {status}"));
            }
        }
        Ok(())
    }

    async fn fetch_article(
        &mut self,
        url: &reqwest::Url,
        sitemap_lastmod_ms: Option<i64>,
    ) -> Result<()> {
        if !self.is_same_allowed_origin(url) {
            return Ok(());
        }
        if !self.robots.is_allowed(&path_with_query(Some(url))) {
            self.state.robots_skipped_count = self.state.robots_skipped_count.saturating_add(1);
            return Ok(());
        }
        self.pace().await;
        let source = HttpSource::new(&self.ctx.spec.name, url.as_str(), self.ctx.spec.network)?
            .with_redirects(self.bounded_redirects())?;
        let limits =
            AcquisitionLimits::new(self.scrape.max_bytes_per_page, Duration::from_secs(5))?;
        match self
            .acquirer
            .conditional_document(&source, limits, "text/html", None, None)
            .await?
        {
            ConditionalFetch::RateLimited {
                status,
                retry_after_secs,
            } => {
                self.state.rate_limited = true;
                self.state.retry_after_secs = retry_after_secs;
                self.state.failure = Some(format!("article rate limited (HTTP {status})"));
            }
            ConditionalFetch::NotModified { .. } => {
                self.record_sitemap_lastmod(url, sitemap_lastmod_ms);
            }
            ConditionalFetch::HttpStatus { status } => {
                self.state.failure = Some(format!("article HTTP {status}"));
            }
            ConditionalFetch::Ok {
                x_robots_tag,
                bytes,
                ..
            } => {
                if self.record_article_response(url, x_robots_tag.as_deref(), &bytes) {
                    self.record_sitemap_lastmod(url, sitemap_lastmod_ms);
                }
            }
        }
        Ok(())
    }

    fn record_sitemap_lastmod(&mut self, url: &reqwest::Url, sitemap_lastmod_ms: Option<i64>) {
        let Some(lastmod_ms) = sitemap_lastmod_ms else {
            return;
        };
        if self.state.sitemap_updates.len() < MAX_ITEMS_PER_SOURCE {
            self.state.sitemap_updates.push(NewsSitemapUrlUpdate {
                url: url.as_str().to_owned(),
                lastmod_ms,
            });
        }
    }

    fn record_article_response(
        &mut self,
        url: &reqwest::Url,
        x_robots_tag: Option<&str>,
        bytes: &[u8],
    ) -> bool {
        self.state.pages_fetched = self.state.pages_fetched.saturating_add(1);
        let html = String::from_utf8_lossy(bytes);
        let extracted = extract_article(&html, Some(url));
        if robots_forbids_storage(x_robots_tag, extracted.meta_robots.as_deref()) {
            self.state.robots_skipped_count = self.state.robots_skipped_count.saturating_add(1);
            return false;
        }
        match extracted.extraction_state {
            NewsExtractionState::Partial => {
                self.state.partial_count = self.state.partial_count.saturating_add(1);
            }
            NewsExtractionState::Unsupported => {
                self.state.unsupported_count = self.state.unsupported_count.saturating_add(1);
            }
            NewsExtractionState::Full => {}
        }
        if extracted.text.trim().is_empty() {
            self.state.empty_count = self.state.empty_count.saturating_add(1);
        }
        let canon = extracted
            .canonical_url
            .unwrap_or_else(|| url.as_str().to_owned());
        let item_id = safe_item_id(&format!("art:{}", &normalized_sha256(&canon)[..24]));
        merge_or_push_item(
            &mut self.state.items,
            NewsItemInput {
                item_id,
                identity_kind: NewsItemIdentityKind::CanonicalUrl,
                guid: None,
                canonical_url: Some(canon),
                title: extracted.title,
                author: extracted.byline,
                rights: None,
                published_ms: extracted.published_ms,
                updated_ms: extracted.updated_ms,
                language_hint: self.ctx.spec.language_hint.clone(),
                extraction_state: extracted.extraction_state,
                summary_text: String::new(),
                body_text: extracted.text,
            },
        );
        true
    }
}

fn path_with_query(url: Option<&reqwest::Url>) -> String {
    let Some(u) = url else {
        return "/".to_owned();
    };
    match u.query() {
        Some(q) => format!("{}?{q}", u.path()),
        None => u.path().to_owned(),
    }
}

fn safe_item_id(raw: &str) -> String {
    if !raw.is_empty()
        && raw.len() <= 128
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
    {
        raw.to_owned()
    } else {
        let hex = document_sha256(&Sha256::digest(raw.as_bytes()));
        format!("sha256:{}", &hex[..32])
    }
}

fn merge_or_push_item(items: &mut Vec<NewsItemInput>, candidate: NewsItemInput) {
    if let Some(canon) = candidate.canonical_url.as_deref()
        && let Some(existing) = items
            .iter_mut()
            .find(|item| item.canonical_url.as_deref() == Some(canon))
    {
        if existing.body_text.trim().is_empty() || !candidate.body_text.trim().is_empty() {
            existing.body_text = candidate.body_text;
        }
        if existing.title.is_none() {
            existing.title = candidate.title;
        }
        if existing.author.is_none() {
            existing.author = candidate.author;
        }
        if existing.published_ms.is_none() {
            existing.published_ms = candidate.published_ms;
        }
        if existing.updated_ms.is_none() {
            existing.updated_ms = candidate.updated_ms;
        }
        existing.extraction_state = candidate.extraction_state;
        return;
    }
    if items.len() < MAX_ITEMS_PER_SOURCE {
        items.push(candidate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item(id: &str, url: &str, body: &str) -> NewsItemInput {
        NewsItemInput {
            item_id: id.to_owned(),
            identity_kind: NewsItemIdentityKind::PublisherGuid,
            guid: Some(id.to_owned()),
            canonical_url: Some(url.to_owned()),
            title: Some(id.to_owned()),
            author: None,
            rights: None,
            published_ms: Some(1_000),
            updated_ms: None,
            language_hint: Some("en".to_owned()),
            extraction_state: NewsExtractionState::Full,
            summary_text: "sum".to_owned(),
            body_text: body.to_owned(),
        }
    }

    #[test]
    fn merge_or_push_item_caps_at_max_items_while_allowing_url_merges() {
        let mut items: Vec<NewsItemInput> = (0..MAX_ITEMS_PER_SOURCE)
            .map(|i| {
                sample_item(
                    &format!("id-{i}"),
                    &format!("https://out.invalid/{i}"),
                    "feed summary",
                )
            })
            .collect();
        merge_or_push_item(
            &mut items,
            sample_item("extra", "https://out.invalid/9999", "extra body"),
        );
        assert_eq!(items.len(), MAX_ITEMS_PER_SOURCE);
        merge_or_push_item(
            &mut items,
            sample_item("dup", "https://out.invalid/0", "scraped full text"),
        );
        assert_eq!(items.len(), MAX_ITEMS_PER_SOURCE);
        assert_eq!(items[0].body_text, "scraped full text");
    }
}
