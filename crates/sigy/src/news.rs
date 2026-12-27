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

#[cfg(test)]
mod tests;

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
    /// Translate one stored news item revision using a local translation profile.
    Translate {
        /// News source key.
        source: String,
        /// News item key.
        item: String,
        /// Optional immutable item revision ordinal (`>= 1`).
        #[arg(long)]
        revision: Option<i64>,
        /// Translation profile ID.
        #[arg(long)]
        profile: String,
        /// Canonical BCP 47 target tag declared by the profile (for example `en` or `fr-CA`).
        #[arg(long, default_value = "en")]
        target: String,
    },
    /// List append-only translations stored for a news item revision.
    Translations {
        /// News source key.
        source: String,
        /// News item key.
        item: String,
        /// Optional immutable item revision ordinal (`>= 1`).
        #[arg(long)]
        revision: Option<i64>,
    },
    /// Cite an exact literal passage match from a news item into a topic monitor finding.
    Find {
        /// Topic monitor ID.
        monitor: String,
        /// New or replay finding ID.
        finding: String,
        /// Cited news source key.
        source: String,
        /// Cited news item key.
        item: String,
        /// Cited immutable item revision ordinal (`>= 1`).
        #[arg(long)]
        revision: i64,
        /// Exact literal term matched in the cited item (or cited translation).
        #[arg(long)]
        term: String,
        /// Link an existing audio finding on this monitor. Its source must be active
        /// and both citations must match the same configured monitor term.
        #[arg(long, value_name = "ID", value_parser = audio_finding_id)]
        audio_finding: Option<String>,
        /// Optional translation target tag when citing a translation revision.
        #[arg(long, requires = "translation_revision")]
        translation_target: Option<String>,
        /// Optional translation revision ordinal (`>= 1`).
        #[arg(long, requires = "translation_target")]
        translation_revision: Option<i64>,
    },
    /// Show a news finding and its linked audio cue, when available.
    Finding {
        /// Topic monitor ID.
        monitor: String,
        /// News finding ID.
        finding: String,
    },
    /// List stored cross-source monitor findings anchored to news items.
    Findings {
        /// Filter to one monitor ID.
        #[arg(long)]
        monitor: Option<String>,
        /// Maximum findings to return (`1..=100`).
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
    },
    /// Infer offline multi-script gazetteer tags (`text_inferred`) for a stored news item revision.
    Geotag {
        /// News source key.
        source: String,
        /// News item key.
        item: String,
        /// Optional immutable item revision ordinal (`>= 1`).
        #[arg(long)]
        revision: Option<i64>,
    },
    /// List stored `text_inferred` place tags for a stored news item revision.
    Geo {
        /// News source key.
        source: String,
        /// News item key.
        item: String,
        /// Optional immutable item revision ordinal (`>= 1`).
        #[arg(long)]
        revision: Option<i64>,
    },
    /// Inspect unresolved cross-source news + station passage corroboration for a literal term.
    Corroborate {
        /// Exact literal term matched across stored news and audio transcripts/translations.
        #[arg(long)]
        term: String,
        /// Optional place ID or name filter (`geonames:...`, city, or `text_inferred` place).
        #[arg(long)]
        place: Option<String>,
        /// Optional 2-letter CLDR country filter.
        #[arg(long)]
        country: Option<String>,
        /// Trailing UTC window in hours (`1..=168`, default `24`).
        #[arg(long, default_value_t = 24, value_parser = clap::value_parser!(u32).range(1..=168))]
        window_hours: u32,
    },
}

impl NewsCommand {
    /// Convert `sigy news` subcommand into typed IPC [`Operation`].
    ///
    /// # Errors
    /// Refuses invalid mode, country code, URL, or crawl policy parameters.
    pub fn operation(&self) -> Result<Operation> {
        let command = if let Some(intel) = self.intel_operation() {
            intel
        } else {
            match self {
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
                Self::Finding { monitor, finding } => NewsOperation::ShowFinding {
                    monitor_id: monitor.clone(),
                    finding_id: finding.clone(),
                },
                _ => unreachable!("intel commands handled in intel_operation"),
            }
        };
        Ok(Operation::News { command })
    }

    fn intel_operation(&self) -> Option<NewsOperation> {
        Some(match self {
            Self::Match { term, limit } => NewsOperation::MatchPassages {
                term: term.clone(),
                limit: *limit,
            },
            Self::Translate {
                source,
                item,
                revision,
                profile,
                target,
            } => NewsOperation::TranslateItem {
                source_id: source.clone(),
                item_id: item.clone(),
                revision: *revision,
                profile: profile.clone(),
                target: target.clone(),
            },
            Self::Translations {
                source,
                item,
                revision,
            } => NewsOperation::ListTranslations {
                source_id: source.clone(),
                item_id: item.clone(),
                revision: *revision,
            },
            Self::Find {
                monitor,
                finding,
                audio_finding,
                source,
                item,
                revision,
                term,
                translation_target,
                translation_revision,
            } => NewsOperation::PublishFinding {
                spec: Box::new(sigy_service::news::NewsFindingSpec {
                    monitor_id: monitor.clone(),
                    finding_id: finding.clone(),
                    audio_finding_id: audio_finding.clone(),
                    source_id: source.clone(),
                    item_id: item.clone(),
                    item_revision: *revision,
                    translation_target: translation_target.clone(),
                    translation_revision: *translation_revision,
                    matched_term: term.clone(),
                }),
            },
            Self::Findings { monitor, limit } => NewsOperation::ListFindings {
                monitor_id: monitor.clone(),
                limit: *limit,
            },
            Self::Geotag {
                source,
                item,
                revision,
            } => NewsOperation::GeotagItem {
                source_id: source.clone(),
                item_id: item.clone(),
                revision: *revision,
            },
            Self::Geo {
                source,
                item,
                revision,
            } => NewsOperation::ListGeoInferences {
                source_id: source.clone(),
                item_id: item.clone(),
                revision: *revision,
            },
            Self::Corroborate {
                term,
                place,
                country,
                window_hours,
            } => NewsOperation::Corroborate {
                term: term.clone(),
                place_filter: place.clone(),
                country_filter: country.clone(),
                window_hours: *window_hours,
            },
            Self::Add(_)
            | Self::List
            | Self::Show { .. }
            | Self::Refresh { .. }
            | Self::Items { .. }
            | Self::Finding { .. }
            | Self::Item { .. } => return None,
        })
    }
}

fn audio_finding_id(value: &str) -> std::result::Result<String, String> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':' | b'.'))
    {
        return Err("Audio finding IDs use 1..128 ASCII letters, digits, -, _, : or .".into());
    }
    Ok(value.to_owned())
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
    if !snapshot.translations.is_empty() {
        writeln!(
            stdout,
            "News translations: {} shown.",
            snapshot.translations.len()
        )?;
        for tr in &snapshot.translations {
            writeln!(
                stdout,
                "  {}/{} rev={} -> {}#r{} [{}] {}",
                sanitize(&tr.source_id, 64),
                sanitize(&tr.item_id, 64),
                tr.item_revision,
                sanitize(&tr.target, 24),
                tr.revision,
                sanitize(&tr.state, 24),
                sanitize(
                    tr.translated_title
                        .as_deref()
                        .or(tr.reason.as_deref())
                        .unwrap_or(""),
                    96
                )
            )?;
        }
    }
    if let Some(finding) = &snapshot.finding {
        write_finding_line(stdout, finding)?;
        if let Some(audio) = &finding.audio {
            crate::monitor::render_finding(stdout, audio)?;
        }
    }
    if !snapshot.findings.is_empty() {
        writeln!(stdout, "News findings: {} shown.", snapshot.findings.len())?;
        for finding in &snapshot.findings {
            write_finding_line(stdout, finding)?;
        }
    }
    render_geo_and_corroboration(stdout, snapshot)?;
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
        && snapshot.translations.is_empty()
        && snapshot.finding.is_none()
        && snapshot.findings.is_empty()
        && snapshot.geo_inferences.is_empty()
        && snapshot.corroboration.is_none()
    {
        writeln!(stdout, "News: 0 sources, 0 items.")?;
    }
    Ok(())
}

fn render_geo_and_corroboration(
    stdout: &mut impl Write,
    snapshot: &NewsSnapshot,
) -> io::Result<()> {
    if !snapshot.geo_inferences.is_empty() {
        writeln!(
            stdout,
            "News geo inferences (text_inferred): {} shown.",
            snapshot.geo_inferences.len()
        )?;
        for geo in &snapshot.geo_inferences {
            writeln!(
                stdout,
                "  {}/{} r{} -> {} ({}, {}, script={}, conf_milli={}, ambig={}, {})",
                sanitize(&geo.source_id, 64),
                sanitize(&geo.item_id, 64),
                geo.item_revision,
                sanitize(&geo.place_id, 48),
                sanitize(&geo.place_name, 64),
                sanitize(&geo.country_code, 8),
                sanitize(&geo.matched_script, 24),
                geo.confidence_milli,
                geo.ambiguous,
                sanitize(&geo.disambiguation_basis, 48)
            )?;
        }
    }
    if let Some(corr) = &snapshot.corroboration {
        writeln!(
            stdout,
            "Corroboration [{} / independence={}]: {}",
            sanitize(&corr.status, 24),
            sanitize(&corr.independence, 24),
            sanitize(&corr.summary, 240)
        )?;
    }
    Ok(())
}

fn write_finding_line(
    stdout: &mut impl Write,
    finding: &sigy_service::news::NewsFindingView,
) -> io::Result<()> {
    write!(
        stdout,
        "  {}/{} -> {}/{} r{} term='{}' stale_item={} stale_trans={} \"{}\"",
        sanitize(&finding.monitor_id, 128),
        sanitize(&finding.id, 128),
        sanitize(&finding.source_id, 64),
        sanitize(&finding.item_id, 64),
        finding.item_revision,
        sanitize(&finding.matched_term, 64),
        finding.stale_item,
        finding.stale_translation,
        sanitize(&finding.excerpt, 160)
    )?;
    if let Some(id) = &finding.audio_finding_id {
        write!(stdout, " audio={}", sanitize(id, 128))?;
        if let Some(version) = finding.audio_monitor_version {
            write!(stdout, " audio_monitor_version={version}")?;
        }
    }
    writeln!(stdout)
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
