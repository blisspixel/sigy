//! Bounded news sources via RSS/Atom feeds, sitemaps, and depth-1 site extraction (#13).
//!
//! Feeds, listings, and article text are untrusted input and never add sources,
//! widen network scope, bypass access controls, or create findings automatically.

pub mod dedup;
pub mod extract;
pub mod feed;
pub mod geotag;
pub mod politeness;
pub mod robots;
pub mod sitemap;

pub use geotag::{
    AudioCorroborationRef, CrossSourceCorroborationReport, NewsCorroborationRef,
    NewsGeoInferenceView,
};

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    discovery::countries,
    sources::{HttpSource, NetworkScope, RedirectPolicy, unsafe_display},
    storage::validate_key,
};

/// Minimum automatic poll interval floor for news sources (30 minutes).
pub const DEFAULT_POLL_FLOOR_MS: i64 = 1_800_000;
/// Minimum per-host politeness gap between requests (5 seconds).
pub const DEFAULT_MIN_DELAY_MS: u64 = 5_000;
/// Maximum pages fetched in one bounded site crawl (depth 1 only).
pub const MAX_CRAWL_PAGES: u32 = 50;
/// Maximum bytes accepted per HTML page during news extraction (2 MiB).
pub const MAX_PAGE_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum user-configured listing URLs per scraping news source.
pub const MAX_LISTING_URLS: usize = 8;

/// Acquisition mode chosen when configuring a news outlet source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsMode {
    Feed,
    Scrape,
    Both,
}

impl NewsMode {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Feed => "feed",
            Self::Scrape => "scrape",
            Self::Both => "both",
        }
    }

    /// Parse canonical CLI/SQL token.
    ///
    /// # Errors
    /// Rejects unknown news acquisition modes.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "feed" => Ok(Self::Feed),
            "scrape" => Ok(Self::Scrape),
            "both" => Ok(Self::Both),
            _ => Err(Error::InvalidInput("news source mode")),
        }
    }
}

/// Origin label explaining where an item's globe coordinates originated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsGeoOrigin {
    SourceDeclared,
    TextInferred,
}

impl NewsGeoOrigin {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SourceDeclared => "source_declared",
            Self::TextInferred => "text_inferred",
        }
    }

    /// Parse stored origin token.
    ///
    /// # Errors
    /// Rejects unrecognized geo-origin labels.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "source_declared" => Ok(Self::SourceDeclared),
            "text_inferred" => Ok(Self::TextInferred),
            _ => Err(Error::CatalogIntegrity),
        }
    }
}

/// Truthful extraction completeness state for fetched news articles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsExtractionState {
    Full,
    Partial,
    Unsupported,
}

impl NewsExtractionState {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Partial => "partial",
            Self::Unsupported => "unsupported",
        }
    }

    /// Parse stored extraction state token.
    ///
    /// # Errors
    /// Rejects unrecognized extraction states.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "full" => Ok(Self::Full),
            "partial" => Ok(Self::Partial),
            "unsupported" => Ok(Self::Unsupported),
            _ => Err(Error::CatalogIntegrity),
        }
    }
}

/// How an ingested news item derived its durable identity within one subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewsItemIdentityKind {
    PublisherGuid,
    CanonicalUrl,
    DerivedLinkTime,
}

impl NewsItemIdentityKind {
    /// Canonical SQL and wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PublisherGuid => "publisher_guid",
            Self::CanonicalUrl => "canonical_url",
            Self::DerivedLinkTime => "derived_link_time",
        }
    }

    /// Parse stored identity kind token.
    ///
    /// # Errors
    /// Rejects unrecognized identity kinds.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "publisher_guid" => Ok(Self::PublisherGuid),
            "canonical_url" => Ok(Self::CanonicalUrl),
            "derived_link_time" => Ok(Self::DerivedLinkTime),
            _ => Err(Error::CatalogIntegrity),
        }
    }
}

/// Declared coverage area inherited by items in Phase 1 (`geo_origin = source_declared`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsCoverageArea {
    pub country_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat_e5: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lon_e5: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius_km: Option<u32>,
    pub geo_origin: NewsGeoOrigin,
}

impl NewsCoverageArea {
    /// Validate country code against the offline CLDR table and bounded coordinate ranges.
    ///
    /// # Errors
    /// Refuses unknown country codes, partial lat/lon pairs, or unsafe city strings.
    pub fn validate(&self) -> Result<()> {
        let code = self.country_code.trim();
        if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(Error::InvalidInput(
                "news coverage country code (use 2-letter CLDR code)",
            ));
        }
        let resolved = countries::resolve(code)?;
        if resolved != code {
            return Err(Error::InvalidInput("news coverage country code"));
        }
        if let Some(city) = &self.city {
            let trimmed = city.trim();
            if trimmed.is_empty() || trimmed.len() > 128 || trimmed.chars().any(unsafe_display) {
                return Err(Error::InvalidInput("news coverage city"));
            }
        }
        match (self.lat_e5, self.lon_e5) {
            (Some(lat), Some(lon)) => {
                if !(-9_000_000..=9_000_000).contains(&lat)
                    || !(-18_000_000..=18_000_000).contains(&lon)
                {
                    return Err(Error::InvalidInput("news coverage coordinates"));
                }
            }
            (None, None) => {}
            _ => {
                return Err(Error::InvalidInput(
                    "news coverage requires both lat and lon",
                ));
            }
        }
        if self.radius_km.is_some_and(|r| !(1..=5_000).contains(&r)) {
            return Err(Error::InvalidInput("news coverage radius_km"));
        }
        Ok(())
    }
}

/// Depth-1 bounded per-outlet scraping limits. Never crawls off-origin links or bypasses access gates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsScrapePolicy {
    pub allowed_origin: String,
    pub listing_urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub article_url_prefix: Option<String>,
    pub max_pages: u32,
    pub max_bytes_per_page: u64,
    pub min_delay_ms: u64,
}

impl NewsScrapePolicy {
    /// Validate origin containment, depth-1 listing URLs, and bounded per-crawl limits.
    ///
    /// # Errors
    /// Refuses off-origin URLs, excessive crawl caps, or unsafe URLs.
    pub fn validate(&self) -> Result<()> {
        let origin_url = reqwest::Url::parse(&self.allowed_origin)
            .map_err(|_| Error::InvalidInput("news scrape allowed_origin"))?;
        if !matches!(origin_url.scheme(), "http" | "https") {
            return Err(Error::InvalidInput("news scrape origin scheme"));
        }
        let expected_origin = origin_url.origin().ascii_serialization();
        if expected_origin != self.allowed_origin {
            return Err(Error::InvalidInput("news scrape allowed_origin format"));
        }
        if self.listing_urls.is_empty() || self.listing_urls.len() > MAX_LISTING_URLS {
            return Err(Error::InvalidInput("news scrape listing URL count"));
        }
        for listing in &self.listing_urls {
            let parsed = reqwest::Url::parse(listing)
                .map_err(|_| Error::InvalidInput("news scrape listing URL"))?;
            if parsed.origin().ascii_serialization() != self.allowed_origin {
                return Err(Error::InvalidInput(
                    "news listing URL must stay same-origin",
                ));
            }
        }
        if let Some(prefix) = &self.article_url_prefix {
            let parsed = reqwest::Url::parse(prefix)
                .map_err(|_| Error::InvalidInput("news scrape article_url_prefix"))?;
            if parsed.origin().ascii_serialization() != self.allowed_origin {
                return Err(Error::InvalidInput(
                    "article URL prefix must stay same-origin",
                ));
            }
        }
        if !(1..=MAX_CRAWL_PAGES).contains(&self.max_pages)
            || !(4_096..=MAX_PAGE_BYTES).contains(&self.max_bytes_per_page)
            || self.min_delay_ms < DEFAULT_MIN_DELAY_MS
        {
            return Err(Error::InvalidInput("news scrape page/byte/delay bounds"));
        }
        Ok(())
    }
}

/// Immutable news outlet source configuration (creates zero DNS or network work on add).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsSourceSpec {
    pub id: String,
    pub name: String,
    pub mode: NewsMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feed_url: Option<String>,
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_hint: Option<String>,
    pub network: NetworkScope,
    pub redirects: RedirectPolicy,
    pub poll_floor_ms: i64,
    pub coverage: NewsCoverageArea,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrape: Option<NewsScrapePolicy>,
}

impl NewsSourceSpec {
    /// Validate news outlet configuration without resolving DNS or touching networks.
    ///
    /// # Errors
    /// Fails closed on bad IDs, invalid HTTP URLs, disallowed mode/config pairs, or unsafe areas.
    pub fn validate(&self) -> Result<()> {
        validate_key(&self.id, "news source ID")?;
        let trimmed_name = self.name.trim();
        if trimmed_name.is_empty()
            || trimmed_name.len() > 200
            || trimmed_name.chars().any(unsafe_display)
        {
            return Err(Error::InvalidInput("news source name"));
        }
        let origin_source = HttpSource::new(trimmed_name, &self.origin, self.network)?;
        if let Some(feed_url) = &self.feed_url {
            let _ = HttpSource::new(trimmed_name, feed_url, self.network)?
                .with_redirects(self.redirects)?;
        }
        if matches!(self.mode, NewsMode::Feed | NewsMode::Both) && self.feed_url.is_none() {
            return Err(Error::InvalidInput(
                "feed/both news source requires feed_url",
            ));
        }
        if matches!(self.mode, NewsMode::Scrape | NewsMode::Both) && self.scrape.is_none() {
            return Err(Error::InvalidInput(
                "scrape/both news source requires scrape policy",
            ));
        }
        if self.poll_floor_ms < DEFAULT_POLL_FLOOR_MS {
            return Err(Error::InvalidInput(
                "news poll floor must be at least 30 minutes",
            ));
        }
        if let Some(lang) = &self.language_hint {
            let trimmed = lang.trim();
            if trimmed.is_empty()
                || trimmed.len() > 35
                || !trimmed
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
            {
                return Err(Error::InvalidInput("news language hint"));
            }
        }
        self.coverage.validate()?;
        if let Some(scrape) = &self.scrape {
            scrape.validate()?;
            if scrape.allowed_origin != origin_source.origin() {
                return Err(Error::InvalidInput(
                    "news scrape allowed_origin must match source origin",
                ));
            }
            if self.redirects == RedirectPolicy::Public {
                return Err(Error::InvalidInput(
                    "news scraping sources cannot enable public cross-origin redirects",
                ));
            }
        }
        Ok(())
    }
}

/// Per-source extraction health counters reported openly instead of failing silently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsExtractionHealth {
    pub pages_fetched: u32,
    pub articles_extracted: u32,
    pub partial_count: u32,
    pub unsupported_count: u32,
    pub empty_count: u32,
    pub robots_skipped_count: u32,
    pub deduplicated_count: u32,
}

/// Read view of one registered news source with current politeness and extraction health.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsSourceView {
    pub id: String,
    pub name: String,
    pub mode: NewsMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feed_url: Option<String>,
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_hint: Option<String>,
    pub network: NetworkScope,
    pub redirects: RedirectPolicy,
    pub poll_floor_ms: i64,
    pub coverage: NewsCoverageArea,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh_ms: Option<i64>,
    pub item_count: u32,
    pub health: NewsExtractionHealth,
}

/// Stored revisioned news item or article view preserving provenance, geo origin, and dedup group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsItemView {
    pub id: String,
    pub source_id: String,
    pub identity_kind: NewsItemIdentityKind,
    pub revision: i64,
    pub latest: bool,
    pub in_latest_feed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rights: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<i64>,
    pub fetched_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_hint: Option<String>,
    pub extraction_state: NewsExtractionState,
    pub content_sha256: String,
    pub normalized_sha256: String,
    pub repetition_group: String,
    pub geo_origin: NewsGeoOrigin,
    pub country_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat_e5: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lon_e5: Option<i32>,
    pub summary_text: String,
    pub body_text: String,
}

/// Append-only NMT/LLM translation revision bound to one immutable [`NewsItemView`] revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsItemTranslationView {
    pub source_id: String,
    pub item_id: String,
    pub item_revision: i64,
    pub target: String,
    pub revision: i64,
    pub latest: bool,
    pub profile_id: String,
    pub profile_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_language: Option<String>,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translated_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translated_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translated_body: Option<String>,
    pub created_ms: i64,
}

/// Request to bind a literal monitor finding onto a stored news item revision (and optional translation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsFindingSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_finding_id: Option<String>,
    pub monitor_id: String,
    pub finding_id: String,
    pub source_id: String,
    pub item_id: String,
    pub item_revision: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_revision: Option<i64>,
    pub matched_term: String,
}

/// Immutable monitor finding bound to an article revision and reporting live staleness flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsFindingView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_finding_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_monitor_version: Option<i64>,
    /// Full cue detail on single-item reads. Lists carry only the stable link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<crate::monitor::FindingPage>,
    pub monitor_id: String,
    pub id: String,
    pub source_id: String,
    pub item_id: String,
    pub item_revision: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation_revision: Option<i64>,
    pub stale_item: bool,
    pub stale_translation: bool,
    pub matched_term: String,
    pub excerpt: String,
    pub created_ms: i64,
}

/// Bounded IPC snapshot returned by `Operation::News`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewsSnapshot {
    pub sources: Vec<NewsSourceView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_source: Option<NewsSourceView>,
    pub items: Vec<NewsItemView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_item: Option<NewsItemView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub translations: Vec<NewsItemTranslationView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finding: Option<NewsFindingView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<NewsFindingView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub geo_inferences: Vec<NewsGeoInferenceView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corroboration: Option<CrossSourceCorroborationReport>,
}
