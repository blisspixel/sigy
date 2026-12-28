//! Bounded news outlet registrations, politeness state, and append-only item revisions (#13).

use std::collections::{BTreeMap, HashSet};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use super::{Store, validate_key};
use crate::{
    Error, Result,
    monitor::term_matches,
    news::{
        NewsCoverageArea, NewsExtractionHealth, NewsExtractionState, NewsGeoOrigin,
        NewsItemIdentityKind, NewsItemView, NewsMode, NewsScrapePolicy, NewsSourceSpec,
        NewsSourceView,
        dedup::{normalized_sha256, resolve_repetition_group, simhash64},
    },
    podcast::document_sha256,
    sources::{NetworkScope, RedirectPolicy},
};

mod extensions;
mod geotag;
#[cfg(test)]
pub(in crate::storage) mod tests;

pub use extensions::NewsItemTranslationInput;
pub(in crate::storage) use geotag::migrate_067;
#[cfg(test)]
pub(crate) fn revert_067_for_tests(connection: &Connection) -> Result<()> {
    super::revert_068_for_tests(connection)?;
    geotag::revert_067_for_tests(connection)
}

const MAX_NEWS_SOURCES: i64 = 64;
pub(crate) const MAX_ITEMS_PER_SOURCE: usize = 500;
const MAX_SITEMAP_HISTORY_PER_SOURCE: i64 = 2_000;
const MAX_LIST_LIMIT: u32 = 100;
const MAX_ITEM_REV_LIST: usize = 64;

/// Observed sitemap `<lastmod>` (or `<news:publication_date>`) recorded after a successful fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsSitemapUrlUpdate {
    pub url: String,
    pub lastmod_ms: i64,
}

/// Politeness and validator context loaded before executing an async news refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsRefreshContext {
    pub spec: NewsSourceSpec,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub last_refresh_ms: Option<i64>,
    pub next_allowed_ms: Option<i64>,
    pub consecutive_failures: u32,
    pub sitemap_lastmod_ms: BTreeMap<String, i64>,
}

/// Extracted feed or scraped article payload supplied by the news fetcher to [`Store::commit_news_refresh`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsItemInput {
    pub item_id: String,
    pub identity_kind: NewsItemIdentityKind,
    pub guid: Option<String>,
    pub canonical_url: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub rights: Option<String>,
    pub published_ms: Option<i64>,
    pub updated_ms: Option<i64>,
    pub language_hint: Option<String>,
    pub extraction_state: NewsExtractionState,
    pub summary_text: String,
    pub body_text: String,
}

/// Atomic commit bundle produced by one news source refresh cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsRefreshCommit {
    pub source_id: String,
    pub items: Vec<NewsItemInput>,
    pub mark_omitted: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub next_allowed_ms: Option<i64>,
    pub document_sha256: Option<String>,
    pub pages_fetched: u32,
    pub partial_count: u32,
    pub unsupported_count: u32,
    pub empty_count: u32,
    pub robots_skipped_count: u32,
    pub failure: Option<String>,
    pub reset_failures: bool,
    pub sitemap_updates: Vec<NewsSitemapUrlUpdate>,
}

/// Apply schema v69 migration (`news_sitemap_urls`).
///
/// # Errors
/// Fails closed if SQL migration execution or foreign-key checks fail.
pub(super) fn migrate_069(transaction: &Transaction<'_>) -> Result<()> {
    transaction.execute_batch(include_str!("069-news-sitemap-history.sql"))?;
    let invalid: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
        [],
        |row| row.get(0),
    )?;
    if invalid {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Idempotent v69 -> v68 downgrade for migration/rollback tests.
#[cfg(test)]
pub(crate) fn revert_069_for_tests(connection: &Connection) -> Result<()> {
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema
         WHERE type = 'table' AND name = 'news_sitemap_urls')",
        [],
        |row| row.get(0),
    )?;
    if exists {
        connection.execute_batch(
            "DROP INDEX IF EXISTS idx_news_sitemap_urls_source_fetched;
             DROP TABLE IF EXISTS news_sitemap_urls;
             PRAGMA user_version = 68;",
        )?;
    }
    Ok(())
}

/// Apply schema v64 migration (`news_sources`, `news_politeness`, `news_items`,
/// `news_item_revisions`, `news_outlier_lens_config`, `news_outlier_signals`).
///
/// # Errors
/// Fails closed if SQL migration execution or foreign-key checks fail.
pub(super) fn migrate_064(transaction: &Transaction<'_>) -> Result<()> {
    transaction.execute_batch(include_str!("064-news-and-anomaly.sql"))?;
    let violations: i64 =
        transaction.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Idempotent v64 -> v63 downgrade for migration/rollback tests.
#[cfg(test)]
pub(crate) fn revert_064_for_tests(connection: &Connection) -> Result<()> {
    super::news_items::revert_067_for_tests(connection)?;
    super::signals::revert_065_for_tests(connection)?;
    let tables = [
        "news_sources",
        "news_politeness",
        "news_items",
        "news_item_revisions",
        "news_outlier_lens_config",
        "news_outlier_signals",
    ];
    let mut exists = false;
    for table in tables {
        let found: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
            [table],
            |row| row.get(0),
        )?;
        if found {
            exists = true;
            break;
        }
    }
    if !exists {
        return Ok(());
    }
    connection.execute_batch(
        "DROP TRIGGER IF EXISTS news_outlier_signals_retained;
         DROP TABLE IF EXISTS news_outlier_signals;
         DROP TABLE IF EXISTS news_outlier_lens_config;
         DROP INDEX IF EXISTS idx_news_item_revisions_group;
         DROP INDEX IF EXISTS idx_news_item_revisions_norm;
         DROP TRIGGER IF EXISTS news_item_revisions_append_only_delete;
         DROP TRIGGER IF EXISTS news_item_revisions_append_only_update;
         DROP TABLE IF EXISTS news_item_revisions;
         DROP TRIGGER IF EXISTS news_items_retained;
         DROP TRIGGER IF EXISTS news_items_identity_immutable;
         DROP TABLE IF EXISTS news_items;
         DROP TABLE IF EXISTS news_politeness;
         DROP TRIGGER IF EXISTS news_sources_retained;
         DROP TABLE IF EXISTS news_sources;
         PRAGMA user_version = 63;",
    )?;
    Ok(())
}

impl Store {
    /// Audit v64 news & anomaly schema invariants at `Store::open`.
    ///
    /// # Errors
    /// Fails closed if `news_outlier_lens_config` is missing/corrupt, any outlier row claims a
    /// status other than `unverified`, or any news item lacks an immutable revision `1`.
    pub(crate) fn audit_news_and_anomaly(&self) -> Result<()> {
        let config_ok: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM news_outlier_lens_config WHERE id = 1 AND enabled IN (0, 1))",
                [],
                |row| row.get(0),
            )?;
        let bad_anomaly: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM news_outlier_signals WHERE status != 'unverified')",
            [],
            |row| row.get(0),
        )?;
        let bad_news: bool = self.connection.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM news_items i
                WHERE NOT EXISTS (
                    SELECT 1 FROM news_item_revisions r
                    WHERE r.source_id = i.source_id AND r.item_id = i.item_id AND r.revision = 1
                ) OR (
                    SELECT count(*) FROM news_item_revisions r
                    WHERE r.source_id = i.source_id AND r.item_id = i.item_id
                ) != i.latest_revision
            )",
            [],
            |row| row.get(0),
        )?;
        if !config_ok || bad_anomaly || bad_news {
            return Err(Error::CatalogIntegrity);
        }
        Ok(())
    }

    /// Register or deterministically replay a news outlet source (creates zero DNS or network work).
    ///
    /// # Errors
    /// Refuses invalid specs, capacity exceedance, or conflicting attributes for an existing ID.
    pub fn register_news_source(
        &mut self,
        spec: &NewsSourceSpec,
        now_ms: i64,
    ) -> Result<NewsSourceView> {
        spec.validate()?;
        if now_ms < 0 {
            return Err(Error::InvalidInput("clock"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if load_source_spec(&tx, &spec.id)?.is_some() {
            let existing = load_source_spec(&tx, &spec.id)?.ok_or(Error::CatalogIntegrity)?;
            if &existing == spec {
                let view = load_source_view(&tx, &spec.id)?;
                tx.commit()?;
                return Ok(view);
            }
            return Err(Error::IdempotencyConflict);
        }
        let count: i64 = tx.query_row("SELECT count(*) FROM news_sources", [], |row| row.get(0))?;
        if count >= MAX_NEWS_SOURCES {
            return Err(Error::InvalidInput("news source capacity reached"));
        }
        insert_source_rows(&tx, spec, now_ms)?;
        let view = load_source_view(&tx, &spec.id)?;
        tx.commit()?;
        Ok(view)
    }

    /// List registered news sources ordered by identifier.
    ///
    /// # Errors
    /// Fails closed if stored rows violate schema invariants.
    pub fn list_news_sources(&self) -> Result<Vec<NewsSourceView>> {
        let mut stmt = self
            .connection
            .prepare("SELECT id FROM news_sources ORDER BY id LIMIT ?1")?;
        let ids = stmt
            .query_map([MAX_NEWS_SOURCES], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|id| load_source_view(&self.connection, &id))
            .collect()
    }

    /// Inspect one registered news source.
    ///
    /// # Errors
    /// Returns [`Error::NotFound`] when missing.
    pub fn show_news_source(&self, id: &str) -> Result<NewsSourceView> {
        validate_key(id, "news source ID")?;
        load_source_view(&self.connection, id)
    }

    /// Load immutable source spec and politeness state before polling in `control::actor`.
    ///
    /// # Errors
    /// Returns [`Error::NotFound`] if missing or [`Error::CatalogIntegrity`] on bad rows.
    pub fn load_news_source_refresh_context(&self, id: &str) -> Result<NewsRefreshContext> {
        validate_key(id, "news source ID")?;
        let spec = load_source_spec(&self.connection, id)?.ok_or(Error::NotFound)?;
        let (etag, last_modified, last_refresh_ms, next_allowed_ms, failures) = self
            .connection
            .query_row(
                "SELECT etag, last_modified, last_refresh_ms, next_allowed_ms, consecutive_failures
                 FROM news_politeness WHERE source_id = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::CatalogIntegrity)?;
        let sitemap_lastmod_ms = load_sitemap_history(&self.connection, id)?;
        Ok(NewsRefreshContext {
            spec,
            etag,
            last_modified,
            last_refresh_ms,
            next_allowed_ms,
            consecutive_failures: u32::try_from(failures).map_err(|_| Error::CatalogIntegrity)?,
            sitemap_lastmod_ms,
        })
    }

    /// Atomically commit one news source refresh: update politeness/health and append item revisions.
    ///
    /// # Errors
    /// Fails closed on unknown source, oversize batch, invalid keys, or integrity violations.
    pub fn commit_news_refresh(
        &mut self,
        commit: &NewsRefreshCommit,
        now_ms: i64,
    ) -> Result<NewsSourceView> {
        validate_key(&commit.source_id, "news source ID")?;
        if now_ms < 0
            || commit.items.len() > MAX_ITEMS_PER_SOURCE
            || commit.sitemap_updates.len() > MAX_ITEMS_PER_SOURCE
        {
            return Err(Error::InvalidInput("news refresh commit bounds"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let spec = load_source_spec(&tx, &commit.source_id)?.ok_or(Error::NotFound)?;
        if commit.mark_omitted {
            tx.execute(
                "UPDATE news_items SET in_latest_feed = 0 WHERE source_id = ?1",
                [&commit.source_id],
            )?;
        }
        let (extracted, deduplicated) = apply_item_commits(&tx, &spec, commit, now_ms)?;
        apply_sitemap_updates(&tx, &commit.source_id, &commit.sitemap_updates, now_ms)?;
        update_politeness_row(&tx, commit, extracted, deduplicated, now_ms)?;
        let view = load_source_view(&tx, &commit.source_id)?;
        tx.commit()?;
        Ok(view)
    }

    /// List latest revisions of stored news items, optionally scoped to one outlet.
    ///
    /// # Errors
    /// Rejects invalid source IDs, out-of-range limits, or corrupt stored rows.
    pub fn list_news_items(
        &self,
        source_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<NewsItemView>> {
        if !(1..=MAX_LIST_LIMIT).contains(&limit) {
            return Err(Error::InvalidInput("news item list limit"));
        }
        if let Some(src) = source_id {
            validate_key(src, "news source ID")?;
            if load_source_spec(&self.connection, src)?.is_none() {
                return Err(Error::NotFound);
            }
        }
        query_latest_items(&self.connection, source_id, limit)
    }

    /// Load one news item at a specific or latest immutable revision.
    ///
    /// # Errors
    /// Returns [`Error::NotFound`] if the source, item, or requested revision does not exist.
    pub fn show_news_item(
        &self,
        source_id: &str,
        item_id: &str,
        revision: Option<i64>,
    ) -> Result<NewsItemView> {
        validate_key(source_id, "news source ID")?;
        validate_key(item_id, "news item ID")?;
        if let Some(rev) = revision
            && rev < 1
        {
            return Err(Error::InvalidInput("news item revision"));
        }
        load_item_revision(&self.connection, source_id, item_id, revision)?.ok_or(Error::NotFound)
    }

    /// List all append-only revisions recorded for one news item in ascending revision order.
    ///
    /// # Errors
    /// Rejects invalid identifiers or unknown items.
    pub fn list_news_item_revisions(
        &self,
        source_id: &str,
        item_id: &str,
    ) -> Result<Vec<NewsItemView>> {
        validate_key(source_id, "news source ID")?;
        validate_key(item_id, "news item ID")?;
        let mut stmt = self.connection.prepare(
            "SELECT r.revision
             FROM news_item_revisions r
             WHERE r.source_id = ?1 AND r.item_id = ?2
             ORDER BY r.revision ASC
             LIMIT ?3",
        )?;
        let revs = stmt
            .query_map(
                params![
                    source_id,
                    item_id,
                    i64::try_from(MAX_ITEM_REV_LIST).unwrap_or(64)
                ],
                |row| row.get::<_, i64>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if revs.is_empty() {
            return Err(Error::NotFound);
        }
        revs.into_iter()
            .map(|rev| {
                load_item_revision(&self.connection, source_id, item_id, Some(rev))?
                    .ok_or(Error::CatalogIntegrity)
            })
            .collect()
    }

    /// Match a literal monitor term over stored news item titles/summaries/bodies without creating findings.
    ///
    /// # Errors
    /// Rejects empty/oversize terms or out-of-range limits.
    pub fn match_news_passages(&self, term: &str, limit: u32) -> Result<Vec<NewsItemView>> {
        let trimmed = term.trim();
        if trimmed.is_empty() || trimmed.len() > 256 || !(1..=MAX_LIST_LIMIT).contains(&limit) {
            return Err(Error::InvalidInput("news passage match term or limit"));
        }
        let candidates = query_latest_items(&self.connection, None, MAX_LIST_LIMIT)?;
        let max_keep = usize::try_from(limit).unwrap_or(usize::MAX);
        let mut matches = Vec::new();
        for item in candidates {
            let haystack = format!(
                "{}\n{}\n{}",
                item.title.as_deref().unwrap_or(""),
                item.summary_text,
                item.body_text
            );
            if term_matches(trimmed, &haystack) {
                matches.push(item);
                if matches.len() >= max_keep {
                    break;
                }
            }
        }
        Ok(matches)
    }
}

fn insert_source_rows(tx: &Transaction<'_>, spec: &NewsSourceSpec, now_ms: i64) -> Result<()> {
    let network_json = serde_json::to_string(&spec.network)?;
    let redirects = spec.redirects.to_string();
    let scrape_json = spec
        .scrape
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    tx.execute(
        "INSERT INTO news_sources(
            id, name, mode, feed_url, origin, language_hint, network_json, redirects,
            poll_floor_ms, country_code, city, lat_e5, lon_e5, radius_km, geo_origin,
            scrape_json, created_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            spec.id,
            spec.name,
            spec.mode.as_str(),
            spec.feed_url,
            spec.origin,
            spec.language_hint,
            network_json,
            redirects,
            spec.poll_floor_ms,
            spec.coverage.country_code,
            spec.coverage.city,
            spec.coverage.lat_e5,
            spec.coverage.lon_e5,
            spec.coverage.radius_km.map(i64::from),
            spec.coverage.geo_origin.as_str(),
            scrape_json,
            now_ms,
        ],
    )?;
    tx.execute(
        "INSERT INTO news_politeness(source_id) VALUES (?1)",
        [&spec.id],
    )?;
    Ok(())
}

fn load_source_spec(conn: &Connection, id: &str) -> Result<Option<NewsSourceSpec>> {
    let row = conn
        .query_row(
            "SELECT name, mode, feed_url, origin, language_hint, network_json, redirects,
                    poll_floor_ms, country_code, city, lat_e5, lon_e5, radius_km, geo_origin,
                    scrape_json
             FROM news_sources WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<i32>>(10)?,
                    row.get::<_, Option<i32>>(11)?,
                    row.get::<_, Option<i64>>(12)?,
                    row.get::<_, String>(13)?,
                    row.get::<_, Option<String>>(14)?,
                ))
            },
        )
        .optional()?;
    let Some(r) = row else {
        return Ok(None);
    };
    let network: NetworkScope = serde_json::from_str(&r.5).map_err(|_| Error::CatalogIntegrity)?;
    let redirects: RedirectPolicy = r.6.parse().map_err(|_| Error::CatalogIntegrity)?;
    let radius_km =
        r.12.map(u32::try_from)
            .transpose()
            .map_err(|_| Error::CatalogIntegrity)?;
    let scrape: Option<NewsScrapePolicy> =
        r.14.as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| Error::CatalogIntegrity)?;
    Ok(Some(NewsSourceSpec {
        id: id.to_owned(),
        name: r.0,
        mode: NewsMode::parse(&r.1).map_err(|_| Error::CatalogIntegrity)?,
        feed_url: r.2,
        origin: r.3,
        language_hint: r.4,
        network,
        redirects,
        poll_floor_ms: r.7,
        coverage: NewsCoverageArea {
            country_code: r.8,
            city: r.9,
            lat_e5: r.10,
            lon_e5: r.11,
            radius_km,
            geo_origin: NewsGeoOrigin::parse(&r.13)?,
        },
        scrape,
    }))
}

fn load_source_view(conn: &Connection, id: &str) -> Result<NewsSourceView> {
    let spec = load_source_spec(conn, id)?.ok_or(Error::NotFound)?;
    let item_count: i64 = conn.query_row(
        "SELECT count(*) FROM news_items WHERE source_id = ?1",
        [id],
        |row| row.get(0),
    )?;
    let row = conn
        .query_row(
            "SELECT etag, last_modified, last_refresh_ms, pages_fetched, articles_extracted,
                    partial_count, unsupported_count, empty_count, robots_skipped_count,
                    deduplicated_count
             FROM news_politeness WHERE source_id = ?1",
            [id],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                    row.get::<_, i64>(8)?,
                    row.get::<_, i64>(9)?,
                ))
            },
        )
        .optional()?
        .ok_or(Error::CatalogIntegrity)?;
    Ok(NewsSourceView {
        id: spec.id,
        name: spec.name,
        mode: spec.mode,
        feed_url: spec.feed_url,
        origin: spec.origin,
        language_hint: spec.language_hint,
        network: spec.network,
        redirects: spec.redirects,
        poll_floor_ms: spec.poll_floor_ms,
        coverage: spec.coverage,
        etag: row.0,
        last_modified: row.1,
        last_refresh_ms: row.2,
        item_count: u32::try_from(item_count).map_err(|_| Error::CatalogIntegrity)?,
        health: NewsExtractionHealth {
            pages_fetched: u32::try_from(row.3).map_err(|_| Error::CatalogIntegrity)?,
            articles_extracted: u32::try_from(row.4).map_err(|_| Error::CatalogIntegrity)?,
            partial_count: u32::try_from(row.5).map_err(|_| Error::CatalogIntegrity)?,
            unsupported_count: u32::try_from(row.6).map_err(|_| Error::CatalogIntegrity)?,
            empty_count: u32::try_from(row.7).map_err(|_| Error::CatalogIntegrity)?,
            robots_skipped_count: u32::try_from(row.8).map_err(|_| Error::CatalogIntegrity)?,
            deduplicated_count: u32::try_from(row.9).map_err(|_| Error::CatalogIntegrity)?,
        },
    })
}

fn load_dedup_groups(tx: &Transaction<'_>) -> Result<Vec<(String, u64, String)>> {
    let mut stmt = tx.prepare(
        "SELECT r.normalized_sha256, r.simhash64, r.repetition_group
         FROM news_items i
         JOIN news_item_revisions r
           ON r.source_id = i.source_id AND r.item_id = i.item_id AND r.revision = i.latest_revision
         ORDER BY r.fetched_ms DESC, r.source_id, r.item_id
         LIMIT 2000",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(norm, sim_hex, group)| {
            let sim = u64::from_str_radix(&sim_hex, 16).map_err(|_| Error::CatalogIntegrity)?;
            Ok((norm, sim, group))
        })
        .collect()
}

fn apply_item_commits(
    tx: &Transaction<'_>,
    spec: &NewsSourceSpec,
    commit: &NewsRefreshCommit,
    now_ms: i64,
) -> Result<(u32, u32)> {
    let mut dedup_groups = load_dedup_groups(tx)?;
    let mut known_groups: HashSet<String> = dedup_groups.iter().map(|g| g.2.clone()).collect();
    let mut extracted = 0_u32;
    let mut deduplicated = 0_u32;
    for item in &commit.items {
        validate_key(&item.item_id, "news item ID")?;
        let combined_text = combined_item_text(item);
        let content_sha = content_digest(&combined_text, item);
        let norm_sha = normalized_sha256(&combined_text);
        let sim = simhash64(&combined_text);
        let group = {
            let refs: Vec<(&str, u64, &str)> = dedup_groups
                .iter()
                .map(|(h, s, g)| (h.as_str(), *s, g.as_str()))
                .collect();
            resolve_repetition_group(&norm_sha, sim, &refs)
        };
        let wrote_rev = upsert_single_item(
            tx,
            spec,
            item,
            (&content_sha, &norm_sha, &format!("{sim:016x}"), &group),
            now_ms,
        )?;
        if wrote_rev {
            extracted = extracted.saturating_add(1);
            if known_groups.contains(&group) {
                deduplicated = deduplicated.saturating_add(1);
            } else {
                known_groups.insert(group.clone());
            }
            dedup_groups.push((norm_sha, sim, group));
        }
    }
    Ok((extracted, deduplicated))
}

fn upsert_single_item(
    tx: &Transaction<'_>,
    spec: &NewsSourceSpec,
    item: &NewsItemInput,
    hashes: (&str, &str, &str, &str),
    now_ms: i64,
) -> Result<bool> {
    let (content_sha, norm_sha, sim_hex, group) = hashes;
    let existing = tx
        .query_row(
            "SELECT i.identity_kind, i.latest_revision, r.content_sha256
             FROM news_items i
             JOIN news_item_revisions r
               ON r.source_id = i.source_id AND r.item_id = i.item_id AND r.revision = i.latest_revision
             WHERE i.source_id = ?1 AND i.item_id = ?2",
            params![spec.id, item.item_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)),
        )
        .optional()?;
    let rev = match existing {
        None => {
            tx.execute(
                "INSERT INTO news_items(
                    source_id, item_id, identity_kind, guid, canonical_url,
                    latest_revision, in_latest_feed, first_observed_ms, last_observed_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, 1, 1, ?6, ?6)",
                params![
                    spec.id,
                    item.item_id,
                    item.identity_kind.as_str(),
                    clip_opt(item.guid.as_deref(), 2048),
                    clip_opt(item.canonical_url.as_deref(), 2048),
                    now_ms,
                ],
            )?;
            1
        }
        Some((stored_kind, latest_rev, prev_sha)) => {
            if stored_kind != item.identity_kind.as_str() {
                return Err(Error::CatalogIntegrity);
            }
            if prev_sha == content_sha {
                tx.execute(
                    "UPDATE news_items
                     SET canonical_url = COALESCE(?3, canonical_url),
                         in_latest_feed = 1,
                         last_observed_ms = MAX(last_observed_ms, ?4)
                     WHERE source_id = ?1 AND item_id = ?2",
                    params![
                        spec.id,
                        item.item_id,
                        clip_opt(item.canonical_url.as_deref(), 2048),
                        now_ms,
                    ],
                )?;
                return Ok(false);
            }
            let next_rev = latest_rev + 1;
            tx.execute(
                "UPDATE news_items
                 SET canonical_url = COALESCE(?3, canonical_url),
                     latest_revision = ?4,
                     in_latest_feed = 1,
                     last_observed_ms = MAX(last_observed_ms, ?5)
                 WHERE source_id = ?1 AND item_id = ?2",
                params![
                    spec.id,
                    item.item_id,
                    clip_opt(item.canonical_url.as_deref(), 2048),
                    next_rev,
                    now_ms,
                ],
            )?;
            next_rev
        }
    };
    insert_revision_row(
        tx,
        spec,
        item,
        rev,
        (content_sha, norm_sha, sim_hex, group),
        now_ms,
    )?;
    Ok(true)
}

fn insert_revision_row(
    tx: &Transaction<'_>,
    spec: &NewsSourceSpec,
    item: &NewsItemInput,
    rev: i64,
    hashes: (&str, &str, &str, &str),
    now_ms: i64,
) -> Result<()> {
    let (content_sha, norm_sha, sim_hex, group) = hashes;
    let lang = item
        .language_hint
        .as_deref()
        .or(spec.language_hint.as_deref());
    tx.execute(
        "INSERT INTO news_item_revisions(
            source_id, item_id, revision, title, author, rights, published_ms, updated_ms,
            fetched_ms, language_hint, extraction_state, content_sha256, normalized_sha256,
            simhash64, repetition_group, geo_origin, country_code, city, lat_e5, lon_e5,
            summary_text, body_text
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
            ?9, ?10, ?11, ?12, ?13,
            ?14, ?15, ?16, ?17, ?18, ?19, ?20,
            ?21, ?22
         )",
        params![
            spec.id,
            item.item_id,
            rev,
            clip_opt(item.title.as_deref(), 512),
            clip_opt(item.author.as_deref(), 256),
            clip_opt(item.rights.as_deref(), 512),
            item.published_ms,
            item.updated_ms,
            now_ms,
            clip_opt(lang, 35),
            item.extraction_state.as_str(),
            content_sha,
            norm_sha,
            sim_hex,
            group,
            spec.coverage.geo_origin.as_str(),
            spec.coverage.country_code,
            spec.coverage.city,
            spec.coverage.lat_e5,
            spec.coverage.lon_e5,
            clip_str(&item.summary_text, 8192),
            clip_str(&item.body_text, 131_072),
        ],
    )?;
    Ok(())
}

fn load_sitemap_history(conn: &Connection, source_id: &str) -> Result<BTreeMap<String, i64>> {
    let mut stmt = conn.prepare(
        "SELECT url, lastmod_ms
         FROM news_sitemap_urls
         WHERE source_id = ?1
         ORDER BY fetched_ms DESC, url ASC
         LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![source_id, MAX_SITEMAP_HISTORY_PER_SOURCE], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().collect())
}

fn apply_sitemap_updates(
    tx: &Transaction<'_>,
    source_id: &str,
    updates: &[NewsSitemapUrlUpdate],
    now_ms: i64,
) -> Result<()> {
    if updates.is_empty() {
        return Ok(());
    }
    let mut upsert = tx.prepare(
        "INSERT INTO news_sitemap_urls(source_id, url, lastmod_ms, fetched_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(source_id, url) DO UPDATE
         SET lastmod_ms = MAX(news_sitemap_urls.lastmod_ms, excluded.lastmod_ms),
             fetched_ms = MAX(news_sitemap_urls.fetched_ms, excluded.fetched_ms)",
    )?;
    for update in updates {
        let trimmed = update.url.trim();
        if trimmed.is_empty() || trimmed.len() > 2048 {
            return Err(Error::InvalidInput("news sitemap url"));
        }
        upsert.execute(params![source_id, trimmed, update.lastmod_ms, now_ms])?;
    }
    drop(upsert);
    tx.execute(
        "DELETE FROM news_sitemap_urls
         WHERE source_id = ?1
           AND url NOT IN (
               SELECT url FROM news_sitemap_urls
               WHERE source_id = ?1
               ORDER BY fetched_ms DESC, url ASC
               LIMIT ?2
           )",
        params![source_id, MAX_SITEMAP_HISTORY_PER_SOURCE],
    )?;
    Ok(())
}

fn update_politeness_row(
    tx: &Transaction<'_>,
    commit: &NewsRefreshCommit,
    extracted: u32,
    deduplicated: u32,
    now_ms: i64,
) -> Result<()> {
    let fail_text = clip_opt(commit.failure.as_deref(), 256);
    tx.execute(
        "UPDATE news_politeness
         SET etag = COALESCE(?2, etag),
             last_modified = COALESCE(?3, last_modified),
             last_refresh_ms = ?4,
             next_allowed_ms = COALESCE(?5, next_allowed_ms),
             consecutive_failures = CASE
                 WHEN ?6 != 0 THEN 0
                 WHEN ?7 IS NOT NULL THEN consecutive_failures + 1
                 ELSE consecutive_failures
             END,
             pages_fetched = pages_fetched + ?8,
             articles_extracted = articles_extracted + ?9,
             partial_count = partial_count + ?10,
             unsupported_count = unsupported_count + ?11,
             empty_count = empty_count + ?12,
             robots_skipped_count = robots_skipped_count + ?13,
             deduplicated_count = deduplicated_count + ?14,
             last_document_sha256 = COALESCE(?15, last_document_sha256),
             last_failure = ?7
         WHERE source_id = ?1",
        params![
            commit.source_id,
            clip_opt(commit.etag.as_deref(), 512),
            clip_opt(commit.last_modified.as_deref(), 128),
            now_ms,
            commit.next_allowed_ms,
            i64::from(commit.reset_failures),
            fail_text,
            i64::from(commit.pages_fetched),
            i64::from(extracted),
            i64::from(commit.partial_count),
            i64::from(commit.unsupported_count),
            i64::from(commit.empty_count),
            i64::from(commit.robots_skipped_count),
            i64::from(deduplicated),
            commit.document_sha256,
        ],
    )?;
    Ok(())
}

fn query_latest_items(
    conn: &Connection,
    source_id: Option<&str>,
    limit: u32,
) -> Result<Vec<NewsItemView>> {
    let mut keys: Vec<(String, String, i64)> = Vec::new();
    if let Some(src) = source_id {
        let mut stmt = conn.prepare(
            "SELECT source_id, item_id, latest_revision
             FROM news_items
             WHERE source_id = ?1
             ORDER BY last_observed_ms DESC, item_id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![src, i64::from(limit)], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        for row in rows {
            keys.push(row?);
        }
    } else {
        let mut stmt = conn.prepare(
            "SELECT source_id, item_id, latest_revision
             FROM news_items
             ORDER BY last_observed_ms DESC, source_id ASC, item_id ASC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map([i64::from(limit)], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        for row in rows {
            keys.push(row?);
        }
    }
    keys.into_iter()
        .map(|(src, item_id, rev)| {
            load_item_revision(conn, &src, &item_id, Some(rev))?.ok_or(Error::CatalogIntegrity)
        })
        .collect()
}

fn load_item_revision(
    conn: &Connection,
    source_id: &str,
    item_id: &str,
    revision: Option<i64>,
) -> Result<Option<NewsItemView>> {
    let row = conn
        .query_row(
            "SELECT i.identity_kind, i.canonical_url, i.latest_revision, i.in_latest_feed,
                    r.revision, r.title, r.author, r.rights, r.published_ms, r.updated_ms,
                    r.fetched_ms, r.language_hint, r.extraction_state, r.content_sha256,
                    r.normalized_sha256, r.repetition_group, r.geo_origin, r.country_code,
                    r.city, r.lat_e5, r.lon_e5, r.summary_text, r.body_text
             FROM news_items i
             JOIN news_item_revisions r
               ON r.source_id = i.source_id AND r.item_id = i.item_id
             WHERE i.source_id = ?1
               AND i.item_id = ?2
               AND r.revision = COALESCE(?3, i.latest_revision)",
            params![source_id, item_id, revision],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                    row.get::<_, Option<i64>>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, String>(12)?,
                    row.get::<_, String>(13)?,
                    row.get::<_, String>(14)?,
                    row.get::<_, String>(15)?,
                    row.get::<_, String>(16)?,
                    row.get::<_, String>(17)?,
                    row.get::<_, Option<String>>(18)?,
                    row.get::<_, Option<i32>>(19)?,
                    row.get::<_, Option<i32>>(20)?,
                    row.get::<_, String>(21)?,
                    row.get::<_, String>(22)?,
                ))
            },
        )
        .optional()?;
    let Some(r) = row else {
        return Ok(None);
    };
    Ok(Some(NewsItemView {
        id: item_id.to_owned(),
        source_id: source_id.to_owned(),
        identity_kind: NewsItemIdentityKind::parse(&r.0)?,
        revision: r.4,
        latest: r.4 == r.2,
        in_latest_feed: r.3 != 0,
        canonical_url: r.1,
        title: r.5,
        author: r.6,
        rights: r.7,
        published_ms: r.8,
        updated_ms: r.9,
        fetched_ms: r.10,
        language_hint: r.11,
        extraction_state: NewsExtractionState::parse(&r.12)?,
        content_sha256: r.13,
        normalized_sha256: r.14,
        repetition_group: r.15,
        geo_origin: NewsGeoOrigin::parse(&r.16)?,
        country_code: r.17,
        city: r.18,
        lat_e5: r.19,
        lon_e5: r.20,
        summary_text: r.21,
        body_text: r.22,
    }))
}

fn combined_item_text(item: &NewsItemInput) -> String {
    let mut parts = Vec::new();
    if let Some(title) = item
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        parts.push(title);
    }
    let summary = item.summary_text.trim();
    if !summary.is_empty() {
        parts.push(summary);
    }
    let body = item.body_text.trim();
    if !body.is_empty() && body != summary {
        parts.push(body);
    }
    parts.join(" ")
}

fn content_digest(combined_text: &str, item: &NewsItemInput) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sigy-news-item-rev-v1\0");
    hasher.update(item.extraction_state.as_str().as_bytes());
    hasher.update(b"\0");
    hasher.update(item.title.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\0");
    hasher.update(item.summary_text.as_bytes());
    hasher.update(b"\0");
    hasher.update(item.body_text.as_bytes());
    hasher.update(b"\0");
    hasher.update(combined_text.as_bytes());
    document_sha256(&hasher.finalize())
}

fn clip_str(raw: &str, max_chars: usize) -> String {
    raw.chars().take(max_chars).collect()
}

fn clip_opt(raw: Option<&str>, max_chars: usize) -> Option<String> {
    raw.map(|s| clip_str(s, max_chars))
        .filter(|s| !s.is_empty())
}
