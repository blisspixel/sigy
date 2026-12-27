//! Append-only translations and cross-source monitor findings for stored news items (#13).

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::super::{
    Store, findings, monitors,
    publication_log::{PublicationKind, PublicationOrigin, append_in_tx, ms_to_us},
    validate_key,
};
use crate::{
    Error, Result,
    monitor::{FindingPage, MonitorSpec, searches_translation, term_matches},
    news::{NewsFindingSpec, NewsFindingView, NewsItemTranslationView},
    translation::canonical_target,
};

const MAX_FINDING_LIST: u32 = 100;
const MAX_TRANSLATIONS_PER_TARGET: i64 = 64;

/// Internal commit record produced after a contained news translation worker finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsItemTranslationInput {
    pub source_id: String,
    pub item_id: String,
    pub item_revision: i64,
    pub target: String,
    pub profile_id: String,
    pub profile_sha256: String,
    pub source_language: Option<String>,
    pub state: String,
    pub reason: Option<String>,
    pub translated_title: Option<String>,
    pub translated_summary: Option<String>,
    pub translated_body: Option<String>,
}

impl Store {
    /// Persist one immutable translation revision against an exact stored news item revision.
    ///
    /// # Errors
    /// Fails closed on unknown items/profiles, invalid targets/states, or exceeded revision cap.
    pub fn store_news_translation(
        &mut self,
        input: &NewsItemTranslationInput,
        now_ms: i64,
    ) -> Result<NewsItemTranslationView> {
        validate_key(&input.source_id, "news source ID")?;
        validate_key(&input.item_id, "news item ID")?;
        validate_key(&input.profile_id, "translation profile ID")?;
        if input.item_revision < 1 || now_ms < 0 {
            return Err(Error::InvalidInput("news translation clock or revision"));
        }
        let target = canonical_target(&input.target)?;
        if !matches!(input.state.as_str(), "translated" | "untranslated")
            || (input.state == "untranslated") != input.reason.is_some()
        {
            return Err(Error::InvalidInput("news translation state"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item_exists: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM news_item_revisions
                WHERE source_id = ?1 AND item_id = ?2 AND revision = ?3
            )",
            params![&input.source_id, &input.item_id, input.item_revision],
            |row| row.get(0),
        )?;
        if !item_exists {
            return Err(Error::NotFound);
        }
        let profile_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM translation_profiles WHERE id = ?1)",
            [&input.profile_id],
            |row| row.get(0),
        )?;
        if !profile_exists {
            return Err(Error::NotFound);
        }
        let next_rev: i64 = tx.query_row(
            "SELECT COALESCE(MAX(revision), 0) + 1
             FROM news_item_translations
             WHERE source_id = ?1 AND item_id = ?2 AND item_revision = ?3 AND target = ?4",
            params![
                &input.source_id,
                &input.item_id,
                input.item_revision,
                &target
            ],
            |row| row.get(0),
        )?;
        if next_rev > MAX_TRANSLATIONS_PER_TARGET {
            return Err(Error::InvalidInput("news translation revision limit"));
        }
        tx.execute(
            "INSERT INTO news_item_translations(
                source_id, item_id, item_revision, target, revision, profile_id, profile_sha256,
                source_language, state, reason, translated_title, translated_summary,
                translated_body, created_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                input.source_id,
                input.item_id,
                input.item_revision,
                target,
                next_rev,
                input.profile_id,
                input.profile_sha256,
                clip_opt(input.source_language.as_deref(), 35),
                input.state,
                clip_opt(input.reason.as_deref(), 128),
                clip_opt(input.translated_title.as_deref(), 1024),
                clip_opt(input.translated_summary.as_deref(), 16_384),
                clip_opt(input.translated_body.as_deref(), 262_144),
                now_ms,
            ],
        )?;
        append_in_tx(
            &tx,
            PublicationKind::TranslationRevision,
            &format!("news:{}:{}", input.source_id, input.item_id),
            &format!("{target}:{next_rev}"),
            &input.item_revision.to_string(),
            PublicationOrigin::User,
            ms_to_us(now_ms),
        )?;
        let view = load_translation(
            &tx,
            &input.source_id,
            &input.item_id,
            input.item_revision,
            &target,
            next_rev,
        )?
        .ok_or(Error::CatalogIntegrity)?;
        tx.commit()?;
        Ok(view)
    }

    /// List translation revisions attached to one stored news item (defaults to latest item revision).
    ///
    /// # Errors
    /// Returns [`Error::NotFound`] when the news item does not exist.
    pub fn list_news_translations(
        &self,
        source_id: &str,
        item_id: &str,
        item_revision: Option<i64>,
    ) -> Result<Vec<NewsItemTranslationView>> {
        validate_key(source_id, "news source ID")?;
        validate_key(item_id, "news item ID")?;
        let target_rev = match item_revision {
            Some(rev) if rev >= 1 => {
                let exists: Option<i64> = self
                    .connection
                    .query_row(
                        "SELECT 1 FROM news_item_revisions
                         WHERE source_id = ?1 AND item_id = ?2 AND revision = ?3",
                        params![source_id, item_id, rev],
                        |row| row.get(0),
                    )
                    .optional()?;
                if exists.is_none() {
                    return Err(Error::NotFound);
                }
                rev
            }
            Some(_) => return Err(Error::InvalidInput("news item revision")),
            None => self
                .connection
                .query_row(
                    "SELECT latest_revision FROM news_items WHERE source_id = ?1 AND item_id = ?2",
                    params![source_id, item_id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
                .ok_or(Error::NotFound)?,
        };
        let mut stmt = self.connection.prepare(
            "SELECT source_id, item_id, item_revision, target, revision,
                    revision = (
                        SELECT MAX(t2.revision) FROM news_item_translations t2
                        WHERE t2.source_id = t.source_id AND t2.item_id = t.item_id
                          AND t2.item_revision = t.item_revision AND t2.target = t.target
                    ) AS is_latest,
                    profile_id, profile_sha256, source_language, state, reason,
                    translated_title, translated_summary, translated_body, created_ms
             FROM news_item_translations t
             WHERE source_id = ?1 AND item_id = ?2 AND item_revision = ?3
             ORDER BY target ASC, revision ASC
             LIMIT 128",
        )?;
        let rows = stmt
            .query_map(params![source_id, item_id, target_rev], map_translation_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Publish an immutable monitor finding anchored to a news item revision (and optional
    /// translation revision) after verifying a literal passage match.
    ///
    /// # Errors
    /// Fails closed if the monitor, item, or cited translation is missing, if `matched_term`
    /// has no literal match, or on conflicting replay attributes.
    pub fn publish_news_finding(
        &mut self,
        spec: &NewsFindingSpec,
        now_ms: i64,
    ) -> Result<NewsFindingView> {
        validate_finding_spec(spec, now_ms)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mon_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM monitors WHERE id = ?1)",
            [&spec.monitor_id],
            |row| row.get(0),
        )?;
        if !mon_exists {
            return Err(Error::NotFound);
        }
        if let Some(existing) = load_finding(&tx, &spec.monitor_id, &spec.finding_id)? {
            return if finding_matches_spec(&existing, spec) {
                tx.commit()?;
                Ok(existing)
            } else {
                Err(Error::Analysis("finding-conflict"))
            };
        }
        let excerpt = resolve_literal_excerpt(&tx, spec)?;
        let canonical_target_tag = spec
            .translation_target
            .as_deref()
            .map(canonical_target)
            .transpose()?;
        tx.execute(
            "INSERT INTO monitor_news_findings(
                monitor_id, id, news_source_id, item_id, item_revision,
                translation_target, translation_revision, matched_term, excerpt, created_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                spec.monitor_id,
                spec.finding_id,
                spec.source_id,
                spec.item_id,
                spec.item_revision,
                canonical_target_tag,
                spec.translation_revision,
                spec.matched_term.trim(),
                excerpt,
                now_ms,
            ],
        )?;
        if let Some(audio_id) = spec.audio_finding_id.as_deref() {
            link_audio(&tx, spec, audio_id)?;
        }
        append_in_tx(
            &tx,
            PublicationKind::Finding,
            &format!("{}:{}", spec.monitor_id, spec.finding_id),
            &spec.item_revision.to_string(),
            &format!("news:{}:{}", spec.source_id, spec.item_id),
            PublicationOrigin::User,
            ms_to_us(now_ms),
        )?;
        let view = load_finding(&tx, &spec.monitor_id, &spec.finding_id)?
            .ok_or(Error::CatalogIntegrity)?;
        tx.commit()?;
        Ok(view)
    }

    /// Inspect one cross-source news finding with live item and translation staleness flags.
    ///
    /// # Errors
    /// Returns [`Error::NotFound`] when missing.
    pub fn news_finding(&self, monitor_id: &str, finding_id: &str) -> Result<NewsFindingView> {
        validate_key(monitor_id, "monitor ID")?;
        validate_key(finding_id, "finding ID")?;
        load_finding(&self.connection, monitor_id, finding_id)?.ok_or(Error::NotFound)
    }

    /// List news findings, optionally scoped to one monitor.
    ///
    /// # Errors
    /// Rejects invalid monitor IDs or limits outside `1..=100`.
    pub fn list_news_findings(
        &self,
        monitor_id: Option<&str>,
        limit: u32,
    ) -> Result<Vec<NewsFindingView>> {
        if !(1..=MAX_FINDING_LIST).contains(&limit) {
            return Err(Error::InvalidInput("news finding list limit"));
        }
        let (filter, order) = if let Some(mon) = monitor_id {
            validate_key(mon, "monitor ID")?;
            ("WHERE f.monitor_id = ?1", "f.created_ms DESC, f.id ASC")
        } else {
            (
                "WHERE ?1 IS NULL",
                "f.created_ms DESC, f.monitor_id ASC, f.id ASC",
            )
        };
        let mut stmt = self.connection.prepare(&format!(
            "{FINDING_SELECT} {filter} ORDER BY {order} LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![monitor_id, limit], map_finding_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

fn matches_monitor(
    policy: &MonitorSpec,
    audio: &FindingPage,
    term: &str,
    news_target: Option<&str>,
) -> bool {
    let target = policy.effective_translation_target();
    policy.terms.iter().any(|configured| {
        configured.text.to_lowercase() == term.to_lowercase()
            && news_target
                .is_none_or(|t| t == target && searches_translation(&configured.language, t))
            && (term_matches(term, &audio.original_script)
                || (audio.translation_target.as_deref() == Some(target)
                    && searches_translation(&configured.language, target)
                    && audio
                        .english
                        .as_deref()
                        .is_some_and(|text| term_matches(term, text))))
    })
}

fn link_audio(conn: &Connection, spec: &NewsFindingSpec, audio_id: &str) -> Result<()> {
    let audio = findings::load(conn, &spec.monitor_id, audio_id)?.ok_or(Error::NotFound)?;
    let version = monitors::latest_version(conn, &spec.monitor_id)?.ok_or(Error::NotFound)?;
    let source: String = conn.query_row(
        "SELECT source_revision FROM capture_jobs WHERE id=?1",
        [&audio.recording_id],
        |r| r.get(0),
    )?;
    let news_target = spec
        .translation_target
        .as_deref()
        .map(canonical_target)
        .transpose()?;
    if !monitors::active_sources(conn, &version)?.contains(&source)
        || !matches_monitor(
            &version.spec,
            &audio,
            spec.matched_term.trim(),
            news_target.as_deref(),
        )
    {
        return Err(Error::Analysis("finding-no-monitor-match"));
    }
    conn.execute(
        "INSERT INTO monitor_news_audio_links(monitor_id,news_finding_id,audio_finding_id,monitor_version)
         VALUES (?1,?2,?3,?4)",
         params![spec.monitor_id,spec.finding_id,audio_id,version.version],
    )?;
    Ok(())
}

fn validate_finding_spec(spec: &NewsFindingSpec, now_ms: i64) -> Result<()> {
    validate_key(&spec.monitor_id, "monitor ID")?;
    validate_key(&spec.finding_id, "finding ID")?;
    if let Some(id) = &spec.audio_finding_id {
        validate_key(id, "audio finding ID")?;
    }
    validate_key(&spec.source_id, "news source ID")?;
    validate_key(&spec.item_id, "news item ID")?;
    if spec.item_revision < 1 || now_ms < 0 {
        return Err(Error::InvalidInput("news finding clock or revision"));
    }
    let trimmed = spec.matched_term.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err(Error::InvalidInput("news finding matched term"));
    }
    if spec.translation_target.is_some() != spec.translation_revision.is_some() {
        return Err(Error::InvalidInput("news finding translation pairing"));
    }
    if let Some(target) = spec.translation_target.as_deref() {
        let _ = canonical_target(target)?;
    }
    if let Some(rev) = spec.translation_revision
        && !(1..=MAX_TRANSLATIONS_PER_TARGET).contains(&rev)
    {
        return Err(Error::InvalidInput("news finding translation revision"));
    }
    Ok(())
}

fn finding_matches_spec(existing: &NewsFindingView, spec: &NewsFindingSpec) -> bool {
    let spec_target = spec
        .translation_target
        .as_deref()
        .and_then(|t| canonical_target(t).ok());
    existing.audio_finding_id == spec.audio_finding_id
        && existing.source_id == spec.source_id
        && existing.item_id == spec.item_id
        && existing.item_revision == spec.item_revision
        && existing.translation_target == spec_target
        && existing.translation_revision == spec.translation_revision
        && existing.matched_term == spec.matched_term.trim()
}

fn resolve_literal_excerpt(conn: &Connection, spec: &NewsFindingSpec) -> Result<String> {
    let candidates =
        if let (Some(target), Some(rev)) = (&spec.translation_target, spec.translation_revision) {
            let canonical = canonical_target(target)?;
            let (state, title, summary, body): (
                String,
                Option<String>,
                Option<String>,
                Option<String>,
            ) = conn
                .query_row(
                    "SELECT state, translated_title, translated_summary, translated_body
                 FROM news_item_translations
                 WHERE source_id = ?1 AND item_id = ?2 AND item_revision = ?3
                   AND target = ?4 AND revision = ?5",
                    params![
                        spec.source_id,
                        spec.item_id,
                        spec.item_revision,
                        canonical,
                        rev
                    ],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?
                .ok_or(Error::NotFound)?;
            if state != "translated" {
                return Err(Error::Analysis("finding-untranslated"));
            }
            [
                title.unwrap_or_default(),
                summary.unwrap_or_default(),
                body.unwrap_or_default(),
            ]
        } else {
            let (title, summary, body): (Option<String>, String, String) = conn
                .query_row(
                    "SELECT title, summary_text, body_text
                 FROM news_item_revisions
                 WHERE source_id = ?1 AND item_id = ?2 AND revision = ?3",
                    params![spec.source_id, spec.item_id, spec.item_revision],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?
                .ok_or(Error::NotFound)?;
            [title.unwrap_or_default(), summary, body]
        };

    let term = spec.matched_term.trim();
    for field in candidates {
        if !field.trim().is_empty() && term_matches(term, &field) {
            return Ok(super::geotag::matching_window(field.trim(), term, 512));
        }
    }
    Err(Error::Analysis("finding-no-literal-match"))
}

fn load_translation(
    conn: &Connection,
    source_id: &str,
    item_id: &str,
    item_revision: i64,
    target: &str,
    revision: i64,
) -> Result<Option<NewsItemTranslationView>> {
    Ok(conn
        .query_row(
            "SELECT source_id, item_id, item_revision, target, revision,
                    revision = (
                        SELECT MAX(t2.revision) FROM news_item_translations t2
                        WHERE t2.source_id = t.source_id AND t2.item_id = t.item_id
                          AND t2.item_revision = t.item_revision AND t2.target = t.target
                    ) AS is_latest,
                    profile_id, profile_sha256, source_language, state, reason,
                    translated_title, translated_summary, translated_body, created_ms
             FROM news_item_translations t
             WHERE source_id = ?1 AND item_id = ?2 AND item_revision = ?3
               AND target = ?4 AND revision = ?5",
            params![source_id, item_id, item_revision, target, revision],
            map_translation_row,
        )
        .optional()?)
}

fn map_translation_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NewsItemTranslationView> {
    Ok(NewsItemTranslationView {
        source_id: row.get(0)?,
        item_id: row.get(1)?,
        item_revision: row.get(2)?,
        target: row.get(3)?,
        revision: row.get(4)?,
        latest: row.get::<_, i64>(5)? != 0,
        profile_id: row.get(6)?,
        profile_sha256: row.get(7)?,
        source_language: row.get(8)?,
        state: row.get(9)?,
        reason: row.get(10)?,
        translated_title: row.get(11)?,
        translated_summary: row.get(12)?,
        translated_body: row.get(13)?,
        created_ms: row.get(14)?,
    })
}

const FINDING_SELECT:&str="SELECT f.monitor_id, f.id, f.news_source_id, f.item_id, f.item_revision,
                    f.translation_target, f.translation_revision,
                    (SELECT i.latest_revision > f.item_revision FROM news_items i
                     WHERE i.source_id = f.news_source_id AND i.item_id = f.item_id) AS stale_item,
                    CASE WHEN f.translation_target IS NULL THEN 0 ELSE EXISTS (
                        SELECT 1 FROM news_item_translations t
                        WHERE t.source_id = f.news_source_id AND t.item_id = f.item_id
                          AND t.item_revision = f.item_revision AND t.target = f.translation_target
                          AND t.revision > f.translation_revision
                    ) END AS stale_trans,
                    f.matched_term, f.excerpt, f.created_ms, l.audio_finding_id, l.monitor_version
             FROM monitor_news_findings f
             LEFT JOIN monitor_news_audio_links l ON l.monitor_id=f.monitor_id AND l.news_finding_id=f.id";

fn load_finding(
    conn: &Connection,
    monitor_id: &str,
    finding_id: &str,
) -> Result<Option<NewsFindingView>> {
    let mut view = conn
        .query_row(
            &format!("{FINDING_SELECT} WHERE f.monitor_id=?1 AND f.id=?2"),
            params![monitor_id, finding_id],
            map_finding_row,
        )
        .optional()?;
    if let Some(v) = &mut view
        && let Some(audio_id) = &v.audio_finding_id
    {
        let audio = findings::load(conn, monitor_id, audio_id)?.ok_or(Error::CatalogIntegrity)?;
        let version = v
            .audio_monitor_version
            .and_then(|x| u32::try_from(x).ok())
            .ok_or(Error::CatalogIntegrity)?;
        let policy = monitors::monitor_version_in(conn, monitor_id, version)?;
        if !matches_monitor(
            &policy.spec,
            &audio,
            &v.matched_term,
            v.translation_target.as_deref(),
        ) || !term_matches(&v.matched_term, &v.excerpt)
        {
            return Err(Error::CatalogIntegrity);
        }
        v.audio = Some(audio);
    }
    Ok(view)
}

fn map_finding_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NewsFindingView> {
    Ok(NewsFindingView {
        audio_finding_id: row.get(12)?,
        audio_monitor_version: row.get(13)?,
        audio: None,
        monitor_id: row.get(0)?,
        id: row.get(1)?,
        source_id: row.get(2)?,
        item_id: row.get(3)?,
        item_revision: row.get(4)?,
        translation_target: row.get(5)?,
        translation_revision: row.get(6)?,
        stale_item: row.get::<_, i64>(7)? != 0,
        stale_translation: row.get::<_, i64>(8)? != 0,
        matched_term: row.get(9)?,
        excerpt: row.get(10)?,
        created_ms: row.get(11)?,
    })
}

fn clip_opt(raw: Option<&str>, max_chars: usize) -> Option<String> {
    raw.map(|s| s.chars().take(max_chars).collect::<String>())
        .filter(|s| !s.is_empty())
}
