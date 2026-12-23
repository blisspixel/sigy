//! Translation profiles, jobs and immutable target-aware revisions of one transcript revision.

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use super::{
    Store,
    job_pool::{self, Family},
    validate_key, widen,
};
use crate::{
    Error, Result,
    translation::{
        DEFAULT_TARGET, SourceCue, TRANSLATION_PAGE_ITEMS, TranslatedCue, TranslationJob,
        TranslationOutcome, TranslationPage, TranslationPairView, TranslationProfile,
        TranslationRequest, TranslationResult, TranslationWork, canonical_target, target_valid,
    },
};

const PROFILE_COLUMNS: &str = "id, engine, template, runtime_dir, executable, runtime_sha256, runtime_files, runtime_bytes, model_path, model_sha256, model_bytes, languages, targets, threads, memory_bytes, cue_deadline_ms, profile_sha256";
const MAX_ENGLISH_BYTES: usize = 4096;

enum TranslationBody<'a> {
    Succeeded(&'a [TranslatedCue]),
    Failed(&'a str),
    Cancelled,
}

mod replay;

fn sql(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::InvalidInput("translation integer range"))
}

fn unsigned(row: &Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(index)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, value))
}

fn profile_row(row: &Row<'_>) -> rusqlite::Result<TranslationProfile> {
    Ok(TranslationProfile {
        id: row.get(0)?,
        engine: row.get(1)?,
        template: row.get(2)?,
        runtime_dir: row.get(3)?,
        executable: row.get(4)?,
        runtime_sha256: row.get(5)?,
        runtime_files: row.get(6)?,
        runtime_bytes: unsigned(row, 7)?,
        model_path: row.get(8)?,
        model_sha256: row.get(9)?,
        model_bytes: unsigned(row, 10)?,
        languages: row.get(11)?,
        targets: row.get(12)?,
        threads: row.get(13)?,
        memory_bytes: unsigned(row, 14)?,
        cue_deadline_ms: unsigned(row, 15)?,
        profile_sha256: row.get(16)?,
    })
}

fn job_row(row: &Row<'_>) -> rusqlite::Result<TranslationJob> {
    Ok(TranslationJob {
        request: TranslationRequest {
            id: row.get(0)?,
            transcript_id: row.get(2)?,
            transcript_revision: row.get(3)?,
            profile: row.get(4)?,
            profile_sha256: row.get(5)?,
            target: row.get(6)?,
        },
        generation: row.get(1)?,
        state: row.get(7)?,
        reason: row.get(8)?,
        amount_usd: "0.000000".into(),
        created_ms: row.get(9)?,
        finished_ms: row.get(10)?,
        attempt: row.get(11)?,
        started_ms: row.get(12)?,
    })
}

const JOB_COLUMNS: &str = "id, generation, transcript_id, transcript_revision, profile, profile_sha256, target, state, reason, created_ms, finished_ms, attempt, started_ms";

impl Store {
    /// Store one immutable translation profile. An identical replay is unchanged.
    /// # Errors
    /// Refuses invalid bounds, a mismatched identity, or a changed profile under an existing ID.
    pub(crate) fn add_translation_profile(
        &mut self,
        profile: &TranslationProfile,
        now: i64,
    ) -> Result<bool> {
        profile.validate()?;
        if now < 0 {
            return Err(Error::InvalidInput("clock range"));
        }
        if let Some(existing) = self.find_translation_profile(&profile.id)? {
            if existing != *profile {
                return Err(Error::IdempotencyConflict);
            }
            return Ok(false);
        }
        self.connection.execute(
            &format!("INSERT INTO translation_profiles({PROFILE_COLUMNS}, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)"),
            params![
                profile.id, profile.engine, profile.template, profile.runtime_dir,
                profile.executable, profile.runtime_sha256, profile.runtime_files,
                sql(profile.runtime_bytes)?, profile.model_path, profile.model_sha256,
                sql(profile.model_bytes)?, profile.languages, profile.targets, profile.threads,
                sql(profile.memory_bytes)?, sql(profile.cue_deadline_ms)?,
                profile.profile_sha256, now
            ],
        )?;
        Ok(true)
    }

    /// Read one translation profile.
    /// # Errors
    /// Refuses a malformed or missing ID and invalid stored rows.
    pub fn translation_profile(&self, id: &str) -> Result<TranslationProfile> {
        validate_key(id, "translation profile")?;
        self.find_translation_profile(id)?.ok_or(Error::NotFound)
    }

    /// Read every translation profile, at most 64, ordered by ID.
    /// # Errors
    /// Refuses invalid stored rows.
    pub fn translation_profiles(&self) -> Result<Vec<TranslationProfile>> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {PROFILE_COLUMNS} FROM translation_profiles ORDER BY id LIMIT 65"
        ))?;
        let profiles = statement
            .query_map([], profile_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if profiles.len() > 64 {
            return Err(Error::StorageIntegrity);
        }
        for profile in &profiles {
            profile.validate().map_err(|_| Error::StorageIntegrity)?;
        }
        Ok(profiles)
    }

    fn find_translation_profile(&self, id: &str) -> Result<Option<TranslationProfile>> {
        let profile = self
            .connection
            .query_row(
                &format!("SELECT {PROFILE_COLUMNS} FROM translation_profiles WHERE id = ?1"),
                [id],
                profile_row,
            )
            .optional()?;
        if let Some(profile) = &profile {
            profile.validate().map_err(|_| Error::StorageIntegrity)?;
        }
        Ok(profile)
    }

    /// Read one translation job.
    /// # Errors
    /// Refuses a malformed or missing ID.
    pub fn translation_job(&self, id: &str) -> Result<TranslationJob> {
        validate_key(id, "translation job ID")?;
        self.find_translation_job(id)?.ok_or(Error::NotFound)
    }

    fn find_translation_job(&self, id: &str) -> Result<Option<TranslationJob>> {
        Ok(self
            .connection
            .query_row(
                &format!("SELECT {JOB_COLUMNS} FROM translation_jobs WHERE id = ?1"),
                [id],
                job_row,
            )
            .optional()?)
    }

    /// Queue one translation of an exact recognized transcript revision.
    /// A replay returns history and never dispatches.
    /// # Errors
    /// Refuses a changed replay, a transcript without recognized text, or a full queue.
    pub(crate) fn enqueue_translation(
        &mut self,
        request: &TranslationRequest,
        now: i64,
    ) -> Result<(TranslationJob, bool)> {
        request.validate()?;
        if let Some(job) = self.find_translation_job(&request.id)? {
            if job.request != *request {
                return Err(Error::IdempotencyConflict);
            }
            return Ok((job, false));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let created = enqueue_translation_in(&tx, request, now)?;
        if created {
            super::interests::record(
                &tx,
                "translation",
                &request.id,
                super::interests::Authority::Direct,
                now,
            )?;
        }
        tx.commit()?;
        Ok((self.translation_job(&request.id)?, created))
    }

    /// Read the committed translation claim without starting another attempt.
    ///
    /// `None` means the job is not running or its source cues can no longer be read.
    /// This is not a new claim and not a worker envelope.
    /// # Errors
    /// Returns catalog failures.
    pub(crate) fn resume_translation(&self, id: &str) -> Result<Option<TranslationWork>> {
        let job = self.translation_job(id)?;
        if !matches!(job.state.as_str(), "running" | "cancelling") {
            return Ok(None);
        }
        if !has_text(&self.connection, &job.request)? {
            return Ok(None);
        }
        let cues = source_cues(&self.connection, &job.request)?;
        if cues.is_empty() || cues.len() > 256 {
            return Err(Error::StorageIntegrity);
        }
        let language: Option<String> = self
            .connection
            .query_row(
                "SELECT json_extract(payload_json, '$.spans[0].languages[0].tag') FROM language_evidence WHERE transcript_id = ?1 AND transcript_revision = ?2 AND json_extract(payload_json, '$.method.origin') = 'recognizer' AND json_extract(payload_json, '$.outcome') = 'succeeded' AND json_extract(payload_json, '$.spans[0].observation') = 'identified' ORDER BY created_ms, id LIMIT 1",
                params![job.request.transcript_id, job.request.transcript_revision],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let (attempt, owner) =
            job_pool::committed_claim(&self.connection, Family::Translation, id)?;
        if attempt != job.attempt {
            return Err(Error::StorageIntegrity);
        }
        let claim_owner = owner.ok_or(Error::StorageIntegrity)?;
        let language = language.and_then(|tag| tag.split('-').next().map(str::to_ascii_lowercase));
        Ok(Some(TranslationWork {
            job,
            cues,
            language,
            claim_owner,
        }))
    }

    /// Start one queued translation under this owner, reading its cues and the stored
    /// block language label. Only a committed claim returns a work token.
    /// # Errors
    /// Returns catalog failures.
    pub(crate) fn claim_translation(
        &mut self,
        id: &str,
        owner: &str,
        now: i64,
    ) -> Result<Option<TranslationWork>> {
        if self.native_completion_unproven()? {
            return Ok(None);
        }
        let job = self.translation_job(id)?;
        if job.state != "queued" {
            return Ok(None);
        }
        let request = &job.request;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !has_text(&tx, request)? {
            job_pool::end_queued(
                &tx,
                Family::Translation,
                id,
                "failed",
                "transcript-has-no-recognized-text",
                now,
            )?;
            tx.commit()?;
            return Ok(None);
        }
        let cues = source_cues(&tx, request)?;
        if cues.is_empty() || cues.len() > 256 {
            return Err(Error::StorageIntegrity);
        }
        let language: Option<String> = tx
            .query_row(
                "SELECT json_extract(payload_json, '$.spans[0].languages[0].tag') FROM language_evidence WHERE transcript_id = ?1 AND transcript_revision = ?2 AND json_extract(payload_json, '$.method.origin') = 'recognizer' AND json_extract(payload_json, '$.outcome') = 'succeeded' AND json_extract(payload_json, '$.spans[0].observation') = 'identified' ORDER BY created_ms, id LIMIT 1",
                params![request.transcript_id, request.transcript_revision],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let (cue_deadline, memory_bytes, threads): (i64, i64, u32) = tx.query_row(
            "SELECT cue_deadline_ms, memory_bytes, threads FROM translation_profiles WHERE id = ?1",
            [&request.profile],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let memory_bytes = u64::try_from(memory_bytes).map_err(|_| Error::StorageIntegrity)?;
        let count = i64::try_from(cues.len()).map_err(|_| Error::StorageIntegrity)?;
        let lease = now + cue_deadline * count + job_pool::LEASE_MARGIN_MS;
        if !job_pool::claim_row(&tx, Family::Translation, id, owner, lease, now)? {
            return Ok(None);
        }
        if matches!(
            super::resources::acquire_in(
                &tx,
                &super::resources::ResourceRequest::translation(
                    id,
                    job.generation,
                    memory_bytes,
                    threads,
                    None,
                ),
                now,
            )?,
            super::resources::AcquireOutcome::Exhausted(_)
        ) {
            return Ok(None);
        }
        let (attempt, stored_owner) = job_pool::committed_claim(&tx, Family::Translation, id)?;
        let stored_owner = stored_owner.ok_or(Error::StorageIntegrity)?;
        if stored_owner != owner {
            return Err(Error::StorageIntegrity);
        }
        let claimed = find_job(&tx, id)?;
        if claimed.attempt != attempt {
            return Err(Error::StorageIntegrity);
        }
        tx.commit()?;
        let language = language.map(|tag| {
            tag.split('-')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
        });
        Ok(Some(TranslationWork {
            job: claimed,
            cues,
            language,
            claim_owner: stored_owner,
        }))
    }

    /// Queue and immediately start one translation, as tests did before the pool.
    #[cfg(test)]
    pub(crate) fn admit_translation(
        &mut self,
        request: &TranslationRequest,
        now: i64,
    ) -> Result<(TranslationJob, Option<TranslationWork>)> {
        let (job, created) = self.enqueue_translation(request, now)?;
        if !created {
            return Ok((job, None));
        }
        match self.claim_translation(&request.id, super::analysis_jobs::TEST_OWNER, now)? {
            Some(work) => Ok((work.job.clone(), Some(work))),
            None => Ok((self.translation_job(&request.id)?, None)),
        }
    }

    /// Request cancellation of the exact generation.
    /// # Errors
    /// Refuses a missing ID or a stale generation.
    pub(crate) fn cancel_translation(
        &mut self,
        id: &str,
        generation: u32,
    ) -> Result<TranslationJob> {
        let job = self.translation_job(id)?;
        if job.generation != generation {
            return Err(Error::Analysis("stale-worker"));
        }
        if job.state == "queued" {
            job_pool::end_queued(
                &self.connection,
                Family::Translation,
                id,
                "cancelled",
                "cancelled",
                super::now_ms()?,
            )?;
        } else if job.state == "running" {
            self.connection.execute(
                "UPDATE translation_jobs SET state = 'cancelling' WHERE id = ?1 AND generation = ?2 AND state = 'running'",
                params![id, generation],
            )?;
        }
        self.translation_job(id)
    }

    /// Publish a stored hold. The hold is not a worker envelope.
    /// # Errors
    /// Refuses a stale claim, a conflicting replay, or a failed transaction.
    pub(crate) fn finish_held_translation(
        &mut self,
        work: &TranslationWork,
        held: &super::completion_hold::HeldTranslation,
        now: i64,
    ) -> Result<TranslationJob> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let job = find_job(&tx, &work.job.request.id)?;
        if job.generation != work.job.generation || job.request != work.job.request {
            return Err(Error::Analysis("stale-worker"));
        }
        let (attempt, owner) =
            job_pool::committed_claim(&tx, Family::Translation, &job.request.id)?;
        if attempt != work.job.attempt || owner.as_deref() != Some(work.claim_owner.as_str()) {
            return Err(Error::Analysis("stale-worker"));
        }
        if !matches!(job.state.as_str(), "running" | "cancelling") {
            if job.state == "succeeded" {
                if let super::completion_hold::HeldTranslation::Succeeded(cues) = held {
                    replay::validate_succeeded_cues(&tx, work, cues, &job)?;
                } else {
                    return Err(Error::IdempotencyConflict);
                }
            }
            return Ok(job);
        }
        let body = match held {
            super::completion_hold::HeldTranslation::Succeeded(cues) => {
                TranslationBody::Succeeded(cues)
            }
            super::completion_hold::HeldTranslation::Failed(reason) => {
                TranslationBody::Failed(reason)
            }
            super::completion_hold::HeldTranslation::Cancelled => TranslationBody::Cancelled,
        };
        publish_translation(&tx, work, &job, &body, now)?;
        let finished_job = find_job(&tx, &job.request.id)?;
        tx.commit()?;
        Ok(finished_job)
    }

    /// Finalize a drained worker's result in one transaction with a zero-USD decision.
    /// Cancellation wins over a queued result.
    /// # Errors
    /// Refuses a stale outcome or a failed transaction.
    pub(crate) fn finish_translation(
        &mut self,
        work: &TranslationWork,
        outcome: &TranslationOutcome,
        now: i64,
    ) -> Result<TranslationJob> {
        if !outcome.matches(&work.job) {
            return Err(Error::Analysis("stale-worker"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let job = find_job(&tx, &work.job.request.id)?;
        if job.generation != work.job.generation || job.request != work.job.request {
            return Err(Error::Analysis("stale-worker"));
        }
        let (attempt, owner) =
            job_pool::committed_claim(&tx, Family::Translation, &job.request.id)?;
        if attempt != work.job.attempt || owner.as_deref() != Some(work.claim_owner.as_str()) {
            return Err(Error::Analysis("stale-worker"));
        }
        if !matches!(job.state.as_str(), "running" | "cancelling") {
            if job.state == "succeeded" {
                replay::validate_success(&tx, work, outcome, &job)?;
            }
            return Ok(job);
        }
        let body = match outcome.result() {
            TranslationResult::Succeeded(cues) => TranslationBody::Succeeded(cues),
            TranslationResult::Failed(reason) => TranslationBody::Failed(reason),
            TranslationResult::Cancelled => TranslationBody::Cancelled,
        };
        publish_translation(&tx, work, &job, &body, now)?;
        let finished_job = find_job(&tx, &job.request.id)?;
        tx.commit()?;
        Ok(finished_job)
    }

    /// End every translation lease a previous service process held: requeue running
    /// work under a new generation until its attempt limit, interrupt the rest.
    pub(crate) fn recover_translation_jobs(&mut self) -> Result<()> {
        let now = super::now_ms()?;
        job_pool::recover(&mut self.connection, Family::Translation, now)
    }

    /// The newest English translation revision of a transcript revision, or zero.
    /// # Errors
    /// Refuses a malformed ID.
    pub fn latest_translation_revision(&self, id: &str, transcript_revision: i64) -> Result<i64> {
        self.latest_translation_revision_for(id, transcript_revision, DEFAULT_TARGET)
    }

    /// The newest translation revision of a transcript revision for one canonical target, or zero.
    /// # Errors
    /// Refuses a malformed transcript ID or target tag.
    pub fn latest_translation_revision_for(
        &self,
        id: &str,
        transcript_revision: i64,
        target: &str,
    ) -> Result<i64> {
        validate_key(id, "transcript ID")?;
        let target = canonical_target(target)?;
        Ok(self.connection.query_row(
            "SELECT coalesce(max(revision), 0) FROM translations WHERE transcript_id = ?1 AND transcript_revision = ?2 AND target = ?3",
            params![id, transcript_revision, target],
            |row| row.get(0),
        )?)
    }

    /// Read up to sixteen original and translated cue pairs after an ordinal cursor.
    /// # Errors
    /// Refuses a missing translation or invalid stored rows.
    pub fn translation_page(
        &self,
        id: &str,
        transcript_revision: i64,
        revision: i64,
        after: Option<u32>,
    ) -> Result<TranslationPage> {
        validate_key(id, "transcript ID")?;
        let header = self
            .connection
            .query_row(
                "SELECT job_id, profile, profile_sha256, target, cue_count, translated_count, created_ms FROM translations WHERE transcript_id = ?1 AND transcript_revision = ?2 AND revision = ?3",
                params![id, transcript_revision, revision],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, u32>(4)?,
                        row.get::<_, u32>(5)?,
                        row.get::<_, i64>(6)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let after = after.map_or(-1, i64::from);
        let mut statement = self.connection.prepare(
            "SELECT c.ordinal, s.start_us, s.end_us, s.script, c.state, c.english, c.reason FROM translation_cues c JOIN transcript_cues s ON s.transcript_id = c.transcript_id AND s.revision = c.transcript_revision AND s.ordinal = c.ordinal WHERE c.transcript_id = ?1 AND c.transcript_revision = ?2 AND c.revision = ?3 AND c.ordinal > ?4 ORDER BY c.ordinal LIMIT ?5",
        )?;
        let limit =
            i64::try_from(TRANSLATION_PAGE_ITEMS + 1).map_err(|_| Error::StorageIntegrity)?;
        let mut pairs = statement
            .query_map(
                params![id, transcript_revision, revision, after, limit],
                |row| {
                    Ok(TranslationPairView {
                        ordinal: row.get(0)?,
                        start_us: unsigned(row, 1)?,
                        end_us: unsigned(row, 2)?,
                        original: row.get(3)?,
                        state: row.get(4)?,
                        english: row.get(5)?,
                        reason: row.get(6)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let next_after_ordinal = if pairs.len() > TRANSLATION_PAGE_ITEMS {
            pairs.truncate(TRANSLATION_PAGE_ITEMS);
            pairs.last().map(|pair| pair.ordinal)
        } else {
            None
        };
        let (job_id, profile, profile_sha256, target, cue_count, translated_count, created_ms) =
            header;
        if !target_valid(&target) {
            return Err(Error::StorageIntegrity);
        }
        let latest: i64 = self.connection.query_row(
            "SELECT coalesce(max(revision), 0) FROM transcripts WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?;
        Ok(TranslationPage {
            transcript_id: id.to_owned(),
            transcript_revision,
            revision,
            job_id,
            profile,
            profile_sha256,
            target,
            cue_count,
            translated_count,
            amount_usd: "0.000000".into(),
            created_ms,
            pairs,
            next_after_ordinal,
            stale: (transcript_revision < latest).then_some(true),
        })
    }

    /// Validate persisted translation profiles, jobs, and target bindings on catalog open.
    pub(crate) fn audit_translations(&self) -> Result<()> {
        let profiles = self.translation_profiles()?;
        let mut jobs = self
            .connection
            .prepare(&format!("SELECT {JOB_COLUMNS} FROM translation_jobs"))?;
        let job_rows = jobs
            .query_map([], job_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for job in &job_rows {
            job.request
                .validate()
                .map_err(|_| Error::CatalogIntegrity)?;
            let Some(profile) = profiles.iter().find(|p| p.id == job.request.profile) else {
                return Err(Error::CatalogIntegrity);
            };
            if profile.profile_sha256 != job.request.profile_sha256
                || !profile.declares_target(&job.request.target)
            {
                return Err(Error::CatalogIntegrity);
            }
        }
        let mut published = self.connection.prepare(
            "SELECT t.target, j.target FROM translations t JOIN translation_jobs j ON j.id = t.job_id",
        )?;
        let targets = published
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (published_target, job_target) in targets {
            if !target_valid(&published_target) || published_target != job_target {
                return Err(Error::CatalogIntegrity);
            }
        }
        Ok(())
    }
}

pub(in crate::storage) fn find_profile_in(
    connection: &Connection,
    id: &str,
) -> Result<Option<TranslationProfile>> {
    let profile = connection
        .query_row(
            &format!("SELECT {PROFILE_COLUMNS} FROM translation_profiles WHERE id = ?1"),
            [id],
            profile_row,
        )
        .optional()?;
    if let Some(profile) = &profile {
        profile.validate().map_err(|_| Error::StorageIntegrity)?;
    }
    Ok(profile)
}

fn find_job(connection: &Connection, id: &str) -> Result<TranslationJob> {
    connection
        .query_row(
            &format!("SELECT {JOB_COLUMNS} FROM translation_jobs WHERE id = ?1"),
            [id],
            job_row,
        )
        .optional()?
        .ok_or(Error::NotFound)
}

fn has_text(connection: &rusqlite::Connection, request: &TranslationRequest) -> Result<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM transcripts WHERE id = ?1 AND revision = ?2 AND kind IN ('recognition', 'correction') AND outcome = 'text')",
        params![request.transcript_id, request.transcript_revision],
        |row| row.get(0),
    )?)
}

/// Canonical translation admission inside a caller-owned catalog transaction.
pub(in crate::storage) fn enqueue_translation_in(
    connection: &Connection,
    request: &TranslationRequest,
    now: i64,
) -> Result<bool> {
    request.validate()?;
    let existing = connection
        .query_row(
            &format!("SELECT {JOB_COLUMNS} FROM translation_jobs WHERE id = ?1"),
            [&request.id],
            job_row,
        )
        .optional()?;
    if let Some(job) = existing {
        if job.request != *request {
            return Err(Error::IdempotencyConflict);
        }
        super::withdrawals::attachable(connection, "translation", &request.id)?;
        return Ok(false);
    }
    if now < 0 {
        return Err(Error::InvalidInput("clock range"));
    }
    let profile = find_profile_in(connection, &request.profile)?.ok_or(Error::NotFound)?;
    if profile.profile_sha256 != request.profile_sha256 {
        return Err(Error::IdempotencyConflict);
    }
    if !profile.declares_target(&request.target) {
        return Err(Error::Analysis("unsupported-target"));
    }
    if !has_text(connection, request)? {
        return Err(Error::Analysis("transcript-has-no-recognized-text"));
    }
    job_pool::check_open_bound(connection, Family::Translation)?;
    connection.execute(
        "INSERT INTO translation_jobs(id, generation, transcript_id, transcript_revision, profile, profile_sha256, target, state, created_ms, lineage) VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, ?2)",
        params![request.id, request.transcript_id, request.transcript_revision, request.profile, request.profile_sha256, request.target, now],
    )?;
    Ok(true)
}

fn source_cues(
    connection: &rusqlite::Connection,
    request: &TranslationRequest,
) -> Result<Vec<SourceCue>> {
    let mut statement = connection.prepare(
        "SELECT ordinal, script FROM transcript_cues WHERE transcript_id = ?1 AND revision = ?2 ORDER BY ordinal LIMIT 257",
    )?;
    Ok(statement
        .query_map(
            params![request.transcript_id, request.transcript_revision],
            |row| {
                Ok(SourceCue {
                    ordinal: row.get(0)?,
                    script: row.get(1)?,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Exactly one result per source cue, in order, with bounded untrusted text.
fn cues_valid(work: &TranslationWork, cues: &[TranslatedCue]) -> bool {
    cues.len() == work.cues.len()
        && cues.iter().zip(&work.cues).all(|(cue, source)| {
            cue.ordinal == source.ordinal
                && match cue.state.as_str() {
                    "translated" => {
                        cue.reason.is_none()
                            && cue.english.as_ref().is_some_and(|text| {
                                !text.is_empty()
                                    && text.len() <= MAX_ENGLISH_BYTES
                                    && !text.contains('\0')
                            })
                    }
                    "untranslated" => {
                        cue.english.is_none()
                            && cue
                                .reason
                                .as_ref()
                                .is_some_and(|reason| validate_key(reason, "reason").is_ok())
                    }
                    _ => false,
                }
        })
}

fn publish_translation(
    tx: &Connection,
    work: &TranslationWork,
    job: &TranslationJob,
    body: &TranslationBody<'_>,
    now: i64,
) -> Result<()> {
    let finished =
        super::withdrawals::complete(tx, "translation", &job.request.id, job.generation, now)?;
    let (state, reason, translation_revision) = match body {
        _ if job.state == "cancelling" => ("cancelled", Some("cancelled"), None),
        TranslationBody::Cancelled => ("cancelled", Some("cancelled"), None),
        TranslationBody::Failed(reason) => ("failed", Some(*reason), None),
        TranslationBody::Succeeded(cues) if !cues_valid(work, cues) => {
            ("failed", Some("invalid-worker-output"), None)
        }
        TranslationBody::Succeeded(cues) => {
            let revision = insert_translation(tx, job, cues, finished)?;
            ("succeeded", None, Some(revision))
        }
    };
    let changed = tx.execute(
        "UPDATE translation_jobs SET state = ?3, reason = ?4, finished_ms = ?5 WHERE id = ?1 AND generation = ?2 AND state IN ('running', 'cancelling')",
        params![job.request.id, job.generation, state, reason, finished],
    )?;
    if changed != 1 {
        return Err(Error::StorageIntegrity);
    }
    let origin = super::publication_log::job_origin(tx, "translation", &job.request.id)?;
    let committed_at_us = super::publication_log::ms_to_us(finished);
    if let Some(rev) = translation_revision {
        super::publication_log::append_in_tx(
            tx,
            super::publication_log::PublicationKind::TranslationRevision,
            &job.request.transcript_id,
            &format!(
                "{}:{}:{}",
                job.request.transcript_revision, rev, job.request.target
            ),
            &job.request.id,
            origin,
            committed_at_us,
        )?;
    } else if state == "failed" {
        super::publication_log::append_in_tx(
            tx,
            super::publication_log::PublicationKind::JobFailed,
            &job.request.id,
            &job.generation.to_string(),
            &job.request.transcript_id,
            origin,
            committed_at_us,
        )?;
    }
    super::resources::release_in(
        tx,
        super::resources::WorkloadClass::Translation,
        &job.request.id,
        finished,
        reason.unwrap_or(state),
    )?;
    super::completion_hold::delete_matching(
        tx,
        "translation",
        &job.request.id,
        job.generation,
        work.job.attempt,
        &work.claim_owner,
    )?;
    Ok(())
}

fn insert_translation(
    connection: &rusqlite::Connection,
    job: &TranslationJob,
    cues: &[TranslatedCue],
    now: i64,
) -> Result<i64> {
    let request = &job.request;
    let revision: i64 = connection.query_row(
        "SELECT coalesce(max(revision), 0) + 1 FROM translations WHERE transcript_id = ?1 AND transcript_revision = ?2",
        params![request.transcript_id, request.transcript_revision],
        |row| row.get(0),
    )?;
    let translated = cues.iter().filter(|cue| cue.state == "translated").count();
    connection.execute(
        "INSERT INTO translations(transcript_id, transcript_revision, revision, job_id, job_generation, profile, profile_sha256, target, cue_count, translated_count, amount_micros, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11)",
        params![
            request.transcript_id, request.transcript_revision, revision, request.id,
            job.generation, request.profile, request.profile_sha256, request.target,
            i64::try_from(cues.len()).map_err(|_| Error::StorageIntegrity)?,
            i64::try_from(translated).map_err(|_| Error::StorageIntegrity)?, now
        ],
    )?;
    for cue in cues {
        connection.execute(
            "INSERT INTO translation_cues(transcript_id, transcript_revision, revision, ordinal, state, english, reason) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![request.transcript_id, request.transcript_revision, revision, cue.ordinal, cue.state, cue.english, cue.reason],
        )?;
    }
    Ok(revision)
}

const PROFILES_057: [(&str, &str); 3] = [
    (
        "template TEXT NOT NULL CHECK(template IN ('hy-mt2-plain-v1')),",
        "template TEXT NOT NULL CHECK(template IN ('hy-mt2-plain-v1', 'hy-mt2-directed-v1')),",
    ),
    (
        "    languages TEXT NOT NULL CHECK(length(languages) BETWEEN 2 AND 512),\n",
        "    languages TEXT NOT NULL CHECK(length(languages) BETWEEN 2 AND 512),\n    targets TEXT NOT NULL DEFAULT 'en' CHECK(length(targets) BETWEEN 2 AND 512),\n",
    ),
    (
        "    created_ms INTEGER NOT NULL CHECK(created_ms >= 0)\n) STRICT",
        "    created_ms INTEGER NOT NULL CHECK(created_ms >= 0),\n    CHECK(template != 'hy-mt2-plain-v1' OR targets = 'en')\n) STRICT",
    ),
];

const JOBS_057: [(&str, &str); 1] = [(
    "    profile_sha256 TEXT NOT NULL CHECK(length(profile_sha256) = 64 AND profile_sha256 NOT GLOB '*[^0-9a-f]*'),\n",
    "    profile_sha256 TEXT NOT NULL CHECK(length(profile_sha256) = 64 AND profile_sha256 NOT GLOB '*[^0-9a-f]*'),\n    target TEXT NOT NULL DEFAULT 'en' CHECK(length(target) BETWEEN 2 AND 35 AND target NOT GLOB '*[^A-Za-z0-9-]*'),\n",
)];

const TRANSLATIONS_057: [(&str, &str); 1] = [(
    "target TEXT NOT NULL CHECK(target = 'en'),",
    "target TEXT NOT NULL CHECK(length(target) BETWEEN 2 AND 35 AND target NOT GLOB '*[^A-Za-z0-9-]*'),",
)];

const TASK_PROCESSING_057: [(&str, &str); 1] = [(
    "    translation_profile_sha256 TEXT CHECK(translation_profile_sha256 IS NULL OR (length(translation_profile_sha256) = 64 AND translation_profile_sha256 NOT GLOB '*[^0-9a-f]*')),\n",
    "    translation_profile_sha256 TEXT CHECK(translation_profile_sha256 IS NULL OR (length(translation_profile_sha256) = 64 AND translation_profile_sha256 NOT GLOB '*[^0-9a-f]*')),\n    translation_target TEXT NOT NULL DEFAULT 'en' CHECK(length(translation_target) BETWEEN 2 AND 35 AND translation_target NOT GLOB '*[^A-Za-z0-9-]*'),\n",
)];

/// Migration 057: target-aware translation profiles, jobs, revisions, and task grants.
/// # Errors
/// Fails closed when stored table definitions differ from expected v56 DDL or FK checks fail.
pub(super) fn migrate_057(tx: &Transaction<'_>) -> Result<()> {
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    widen::rebuild(
        tx,
        "translation_profiles",
        &PROFILES_057,
        &[("targets", "'en'")],
    )?;
    widen::rebuild(tx, "translation_jobs", &JOBS_057, &[("target", "'en'")])?;
    widen::rebuild(tx, "translations", &TRANSLATIONS_057, &[])?;
    widen::rebuild(
        tx,
        "task_processing",
        &TASK_PROCESSING_057,
        &[("translation_target", "'en'")],
    )?;
    tx.execute_batch(include_str!("057-translation-targets.sql"))?;
    let violations: i64 =
        tx.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Restores v56 translation table definitions and triggers for historical migration fixtures.
/// Idempotent: returns cleanly when the catalog is already at or before v56.
#[cfg(test)]
pub(crate) fn revert_057_for_tests(connection: &Connection) -> Result<()> {
    fn reverse(pairs: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
        pairs.iter().map(|(old, new)| (*new, *old)).collect()
    }
    super::source_maintenance::revert_058_for_tests(connection)?;
    let has_targets: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('translation_profiles') WHERE name = 'targets')",
        [],
        |row| row.get(0),
    )?;
    if !has_targets {
        return Ok(());
    }
    let has_task_processing: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type = 'table' AND name = 'task_processing')",
        [],
        |row| row.get(0),
    )?;
    connection.execute_batch("SAVEPOINT revert_057; PRAGMA defer_foreign_keys = ON;")?;
    let result = (|| -> Result<()> {
        connection.execute_batch(
            "DROP INDEX IF EXISTS translation_by_target;
             DROP TRIGGER IF EXISTS translation_job_request_immutable;
             DROP TRIGGER IF EXISTS translation_publish;
             DROP TRIGGER IF EXISTS task_processing_translation_binding;",
        )?;
        if has_task_processing {
            widen::rebuild_in(
                connection,
                "task_processing",
                &reverse(&TASK_PROCESSING_057),
                &[],
            )?;
        }
        widen::rebuild_in(connection, "translations", &reverse(&TRANSLATIONS_057), &[])?;
        widen::rebuild_in(connection, "translation_jobs", &reverse(&JOBS_057), &[])?;
        widen::rebuild_in(
            connection,
            "translation_profiles",
            &reverse(&PROFILES_057),
            &[],
        )?;
        connection.execute_batch(
            "CREATE TRIGGER translation_job_request_immutable
             BEFORE UPDATE OF id, transcript_id, transcript_revision, profile, profile_sha256, created_ms, lineage ON translation_jobs
             BEGIN SELECT RAISE(ABORT, 'translation request is immutable'); END;
             CREATE TRIGGER translation_publish BEFORE INSERT ON translations
             WHEN NOT EXISTS (
                 SELECT 1 FROM translation_jobs j WHERE j.id = NEW.job_id AND j.generation = NEW.job_generation
                   AND j.state = 'running' AND j.transcript_id = NEW.transcript_id
                   AND j.transcript_revision = NEW.transcript_revision AND j.profile = NEW.profile
                   AND j.profile_sha256 = NEW.profile_sha256)
               OR NEW.revision != coalesce((SELECT max(revision) + 1 FROM translations WHERE transcript_id = NEW.transcript_id AND transcript_revision = NEW.transcript_revision), 1)
               OR NEW.cue_count != (SELECT count(*) FROM transcript_cues WHERE transcript_id = NEW.transcript_id AND revision = NEW.transcript_revision)
             BEGIN SELECT RAISE(ABORT, 'translation publication'); END;",
        )?;
        if has_task_processing {
            connection.execute_batch(
                "CREATE TRIGGER task_processing_translation_binding BEFORE INSERT ON task_processing_steps
                 WHEN NEW.stage = 'translation' AND NEW.decision = 'queued' AND NOT EXISTS (
                     SELECT 1 FROM translation_jobs j JOIN task_processing p ON p.task_id = NEW.task_id
                       JOIN transcripts t ON t.id = j.transcript_id AND t.revision = j.transcript_revision
                       JOIN task_processing_steps s ON s.task_id = NEW.task_id AND s.ordinal = NEW.ordinal
                         AND s.stage = 'recognition' AND s.decision = 'queued' AND t.job_id = s.job_id
                     WHERE j.id = NEW.job_id AND j.transcript_id = NEW.input_id AND j.transcript_revision = NEW.input_revision
                       AND j.profile = p.translation_profile AND j.profile_sha256 = p.translation_profile_sha256
                       AND t.recording_id = NEW.recording_id AND t.kind = 'recognition' AND t.outcome = 'text')
                 BEGIN SELECT RAISE(ABORT, 'task translation binding'); END;",
            )?;
        }
        connection.execute_batch("PRAGMA user_version = 56;")?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            connection.execute_batch("RELEASE SAVEPOINT revert_057;")?;
            Ok(())
        }
        Err(error) => {
            let _ = connection
                .execute_batch("ROLLBACK TO SAVEPOINT revert_057; RELEASE SAVEPOINT revert_057;");
            Err(error)
        }
    }
}
