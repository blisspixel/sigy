use std::{
    io::{self, Write},
    net::IpAddr,
};

use clap::{Args, Subcommand};
use sigy_service::{
    control::{NewsOperation, Operation},
    news::{
        DEFAULT_MIN_DELAY_MS, DEFAULT_POLL_FLOOR_MS, NewsCoverageArea, NewsGeoOrigin, NewsMode,
        NewsScrapePolicy, NewsSnapshot, NewsSourceSpec,
    },
    sources::{NetworkScope, RedirectPolicy},
};

use crate::explorer::text::sanitize;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Args)]
pub struct AddNewsArgs {
    /// Unique news source key.
    pub id: String,
    /// Human-readable outlet name.
    #[arg(long)]
    pub name: String,
    /// Acquisition mode: `feed`, `scrape`, or `both`.
    #[arg(long, default_value = "feed", value_parser = ["feed", "scrape", "both"])]
    pub mode: String,
    /// HTTP(S) RSS 2.0 or Atom feed URL (required for `feed` or `both`).
    #[arg(long)]
    pub feed_url: Option<String>,
    /// Origin URL (`https://example.org`) anchoring same-origin policy and `robots.txt`.
    #[arg(long)]
    pub origin: String,
    /// Optional BCP 47 / ISO language hint (for example `en` or `fr`).
    #[arg(long)]
    pub language: Option<String>,
    /// Declared 2-letter CLDR country code for globe placement (`source_declared`).
    #[arg(long)]
    pub country: String,
    /// Optional declared city name (`source_declared`).
    #[arg(long)]
    pub city: Option<String>,
    /// Optional latitude in 1e-5 degrees (`-9000000..=9000000`).
    #[arg(long, allow_hyphen_values = true)]
    pub lat_e5: Option<i32>,
    /// Optional longitude in 1e-5 degrees (`-18000000..=18000000`).
    #[arg(long, allow_hyphen_values = true)]
    pub lon_e5: Option<i32>,
    /// Optional coverage radius in kilometers (`1..=5000`).
    #[arg(long)]
    pub radius_km: Option<u32>,
    /// Pin DNS connections to one explicit IP address.
    #[arg(long)]
    pub pin_address: Option<IpAddr>,
    /// Redirect policy: `deny`, `same-origin`, or `public`.
    #[arg(long, default_value = "deny")]
    pub redirects: RedirectPolicy,
    /// Explicit same-origin section/listing URLs for depth-1 extraction (`scrape` or `both`).
    #[arg(long = "listing-url")]
    pub listing_urls: Vec<String>,
    /// Optional same-origin article URL prefix filter.
    #[arg(long)]
    pub article_prefix: Option<String>,
    /// Max pages per crawl (`1..=50`).
    #[arg(long, default_value_t = 10)]
    pub max_pages: u32,
}

#[derive(Debug, Subcommand)]
pub enum NewsCommand {
    /// Register an immutable news outlet source (creates zero DNS or network work).
    Add(Box<AddNewsArgs>),
    /// List registered news sources without issuing network requests.
    List,
    /// Show one news source's configuration, coverage, and extraction health counters.
    Show {
        /// News source key.
        id: String,
    },
    /// Poll one registered news source obeying robots.txt, conditional GETs, and politeness.
    Refresh {
        /// News source key.
        id: String,
        /// Ignore automatic 30-minute poll floor (single in-flight and Retry-After still apply).
        #[arg(long)]
        force: bool,
    },
    /// List latest stored news items cleanly across all sources or one outlet.
    Items {
        /// Restrict listing to this source ID.
        #[arg(long)]
        source: Option<String>,
        /// Maximum items to return (`1..=100`).
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
    },
    /// Inspect one stored news item at latest or specified immutable revision.
    Item {
        /// News source key.
        source: String,
        /// News item key.
        item: String,
        /// Optional immutable revision ordinal (`>= 1`).
        #[arg(long)]
        revision: Option<i64>,
    },
    /// Match a literal monitor term against stored news items without creating findings.
    Match {
        /// Literal search term.
        #[arg(long)]
        term: String,
        /// Maximum matches to return (`1..=100`).
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
    },
}

impl NewsCommand {
    /// Convert `sigy news` subcommand into typed IPC [`Operation`].
    ///
    /// # Errors
    /// Refuses invalid mode, country code, URL, or crawl policy parameters.
    pub fn operation(&self) -> Result<Operation> {
        let command = match self {
            Self::Add(args) => NewsOperation::AddSource {
                spec: Box::new(build_source_spec(args)?),
            },
            Self::List => NewsOperation::ListSources {},
            Self::Show { id } => NewsOperation::ShowSource { id: id.clone() },
            Self::Refresh { id, force } => NewsOperation::Refresh {
                id: id.clone(),
                force: *force,
            },
            Self::Items { source, limit } => NewsOperation::ListItems {
                source_id: source.clone(),
                limit: *limit,
            },
            Self::Item {
                source,
                item,
                revision,
            } => NewsOperation::ShowItem {
                source_id: source.clone(),
                item_id: item.clone(),
                revision: *revision,
            },
            Self::Match { term, limit } => NewsOperation::MatchPassages {
                term: term.clone(),
                limit: *limit,
            },
        };
        Ok(Operation::News { command })
    }
}

fn build_source_spec(args: &AddNewsArgs) -> Result<NewsSourceSpec> {
    let mode = NewsMode::parse(&args.mode)?;
    let scrape = if matches!(mode, NewsMode::Scrape | NewsMode::Both) {
        Some(NewsScrapePolicy {
            allowed_origin: args.origin.clone(),
            listing_urls: args.listing_urls.clone(),
            article_url_prefix: args.article_prefix.clone(),
            max_pages: args.max_pages,
            max_bytes_per_page: 256 * 1024,
            min_delay_ms: DEFAULT_MIN_DELAY_MS,
        })
    } else {
        None
    };
    let network = match args.pin_address {
        Some(address) => NetworkScope::PinnedAddress { address },
        None => NetworkScope::PublicInternet {},
    };
    let spec = NewsSourceSpec {
        id: args.id.clone(),
        name: args.name.clone(),
        mode,
        feed_url: args.feed_url.clone(),
        origin: args.origin.clone(),
        language_hint: args.language.clone(),
        network,
        redirects: args.redirects,
        poll_floor_ms: DEFAULT_POLL_FLOOR_MS,
        coverage: NewsCoverageArea {
            country_code: args.country.clone(),
            city: args.city.clone(),
            lat_e5: args.lat_e5,
            lon_e5: args.lon_e5,
            radius_km: args.radius_km,
            geo_origin: NewsGeoOrigin::SourceDeclared,
        },
        scrape,
    };
    spec.validate()?;
    Ok(spec)
}

/// Render human-readable news source/item summary without trusting stored strings.
///
/// # Errors
/// Propagates underlying output write errors.
pub fn render(stdout: &mut impl Write, snapshot: &NewsSnapshot) -> io::Result<()> {
    if let Some(outcome) = &snapshot.refresh_outcome {
        writeln!(stdout, "Refresh: {}", sanitize(outcome, 128))?;
    }
    if let Some(src) = &snapshot.selected_source {
        write_source_line(stdout, src)?;
    } else if !snapshot.sources.is_empty() {
        writeln!(
            stdout,
            "News sources: {} registered.",
            snapshot.sources.len()
        )?;
        for src in &snapshot.sources {
            write_source_line(stdout, src)?;
        }
    }
    if let Some(item) = &snapshot.selected_item {
        write_item_line(stdout, item, true)?;
    } else if !snapshot.items.is_empty() {
        writeln!(stdout, "News items: {} shown.", snapshot.items.len())?;
        for item in &snapshot.items {
            write_item_line(stdout, item, false)?;
        }
    } else if snapshot.selected_source.is_none()
        && snapshot.sources.is_empty()
        && snapshot.refresh_outcome.is_none()
    {
        writeln!(stdout, "News: 0 sources, 0 items.")?;
    }
    Ok(())
}

fn write_source_line(
    stdout: &mut impl Write,
    src: &sigy_service::news::NewsSourceView,
) -> io::Result<()> {
    writeln!(
        stdout,
        "  {} [{}] {} ({}) items={} pages={} partial={} unsupported={} dedup={}",
        sanitize(&src.id, 64),
        src.mode.as_str(),
        sanitize(&src.name, 96),
        sanitize(&src.coverage.country_code, 8),
        src.item_count,
        src.health.pages_fetched,
        src.health.partial_count,
        src.health.unsupported_count,
        src.health.deduplicated_count
    )
}

fn write_item_line(
    stdout: &mut impl Write,
    item: &sigy_service::news::NewsItemView,
    full_body: bool,
) -> io::Result<()> {
    writeln!(
        stdout,
        "  {}/{} rev={} [{}] group={} country={} {}",
        sanitize(&item.source_id, 64),
        sanitize(&item.id, 64),
        item.revision,
        item.extraction_state.as_str(),
        sanitize(&item.repetition_group, 32),
        sanitize(&item.country_code, 8),
        sanitize(item.title.as_deref().unwrap_or("(untitled)"), 128)
    )?;
    if full_body && !item.body_text.is_empty() {
        writeln!(stdout, "    {}", sanitize(&item.body_text, 512))?;
    }
    Ok(())
}
