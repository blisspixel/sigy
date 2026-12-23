//! Durable storage, bounded step dispatch, and schema v59 migration for the local task planner (S-08).

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{
    Error, Result,
    recognition::sha256_hex,
    storage::{
        Store, now_ms,
        resources::{AcquireOutcome, ResourceRequest, WorkloadClass, acquire_in, release_in},
        widen,
    },
    task::{
        planner::{
            MAX_CONTEXT_EXCERPT_BYTES, PlanContext, PlanOutcome, PlanSpec, PlanStepView,
            PlannerProfile, PlannerProfileView, PlannerProposal, TaskPlanView,
            monitor_observation_skill_sha256, parse_proposal, sanitize_excerpt, validate_proposal,
            validate_short_key,
        },
        run::{TaskRunSpec, TaskSnapshotRunSpec},
    },
};

#[cfg(test)]
mod tests;

const RESOURCE_CLAIMS_059: [(&str, &str); 1] = [(
    "'recognition',\n            'translation'",
    "'recognition',\n            'translation',\n            'planning'",
)];

fn plan_claim_owner(plan_id: &str) -> String {
    format!("plan:{plan_id}")
}

/// Migration 059: widen `resource_claims` with `'planning'` and add planner tables.
/// # Errors
/// Fails closed if `resource_claims` definition differs or foreign keys are violated.
pub(in crate::storage) fn migrate_059(tx: &Transaction<'_>) -> Result<()> {
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    widen::rebuild(tx, "resource_claims", &RESOURCE_CLAIMS_059, &[])?;
    tx.execute_batch(include_str!("../059-planner-and-bundles.sql"))?;
    let violations: i64 =
        tx.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })?;
    if violations != 0 {
        return Err(Error::CatalogIntegrity);
    }
    Ok(())
}

/// Idempotent v59 -> v58 downgrade for migration/rollback tests.
#[cfg(test)]
pub(crate) fn revert_059_for_tests(connection: &Connection) -> Result<()> {
    crate::storage::publication_log::revert_060_for_tests(connection)?;
    let has_plans: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'task_plans')",
        [],
        |row| row.get(0),
    )?;
    let has_planning_check: bool = connection.query_row(
        "SELECT coalesce((SELECT instr(sql, '''planning''') > 0 FROM sqlite_schema WHERE type = 'table' AND name = 'resource_claims'), 0)",
        [],
        |row| row.get(0),
    )?;
    if !has_plans && !has_planning_check {
        return Ok(());
    }
    connection.execute_batch(
        "DROP TABLE IF EXISTS task_plan_steps;
         DROP TABLE IF EXISTS task_plans;
         DROP TABLE IF EXISTS planner_profiles;",
    )?;
    if has_planning_check {
        connection
            .execute(
                "DELETE FROM resource_claims WHERE workload_class = 'planning'",
                [],
            )
            .ok();
        let reverse = [(RESOURCE_CLAIMS_059[0].1, RESOURCE_CLAIMS_059[0].0)];
        widen::rebuild_in(connection, "resource_claims", &reverse, &[])?;
    }
    connection.execute_batch("PRAGMA user_version = 58;")?;
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct ActivePlan {
    pub id: String,
    pub task_id: String,
    pub generation: u32,
    pub max_steps: u32,
    pub profile: PlannerProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepDisposition {
    Continue,
    Terminal,
}

impl Store {
    /// Register an immutable local planner profile. Exact replay returns `Ok(false)`.
    /// # Errors
    /// Rejects invalid profiles or conflicting replay on an existing ID.
    pub fn register_planner_profile(&mut self, profile: &PlannerProfile, now: i64) -> Result<bool> {
        profile.validate()?;
        if now < 0 {
            return Err(Error::InvalidInput("clock range"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = read_planner_profile(&tx, &profile.id)? {
            tx.commit()?;
            return if existing == *profile {
                Ok(false)
            } else {
                Err(Error::IdempotencyConflict)
            };
        }
        tx.execute(
            "INSERT INTO planner_profiles(
                id, engine, runtime_dir, executable, runtime_sha256, runtime_files, runtime_bytes,
                model_path, model_sha256, model_bytes, skill_id, skill_version, skill_sha256,
                threads, memory_bytes, wall_ms, max_output_bytes, profile_sha256, created_ms
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
            params![
                profile.id,
                profile.engine,
                profile.runtime_dir,
                profile.executable,
                profile.runtime_sha256,
                profile.runtime_files,
                i64::try_from(profile.runtime_bytes)
                    .map_err(|_| Error::InvalidInput("runtime bytes"))?,
                profile.model_path,
                profile.model_sha256,
                i64::try_from(profile.model_bytes)
                    .map_err(|_| Error::InvalidInput("model bytes"))?,
                profile.skill_id,
                profile.skill_version,
                profile.skill_sha256,
                profile.threads,
                i64::try_from(profile.memory_bytes)
                    .map_err(|_| Error::InvalidInput("memory bytes"))?,
                i64::try_from(profile.wall_ms).map_err(|_| Error::InvalidInput("wall ms"))?,
                i64::try_from(profile.max_output_bytes)
                    .map_err(|_| Error::InvalidInput("output bytes"))?,
                profile.profile_sha256,
                now,
            ],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Read one full planner profile (internal execution use only; omits paths in public views).
    /// # Errors
    /// Returns `NotFound` when absent.
    pub(crate) fn planner_profile(&self, id: &str) -> Result<PlannerProfile> {
        validate_short_key(id, "planner profile ID")?;
        read_planner_profile(&self.connection, id)?.ok_or(Error::NotFound)
    }

    /// List redacted planner profiles (omitting local runtime and model filesystem paths).
    /// # Errors
    /// Returns catalog read errors.
    pub fn list_planner_profiles(&self) -> Result<Vec<PlannerProfileView>> {
        let mut statement = self.connection.prepare(
            "SELECT id, engine, executable, runtime_sha256, model_sha256, skill_id, skill_version,
                    skill_sha256, threads, memory_bytes, wall_ms, max_output_bytes, profile_sha256, created_ms
             FROM planner_profiles ORDER BY id",
        )?;
        let rows = statement
            .query_map([], read_profile_view)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().collect()
    }

    /// Admit one bounded local task plan under `WorkloadClass::Planning` non-capture headroom.
    /// Returns `Ok(Some(ActivePlan))` when newly admitted, or `Ok(None)` on exact idempotent replay.
    /// # Errors
    /// Refuses stale task scope, unknown profile, conflicting replay, active plan, or headroom exhaustion.
    pub(crate) fn begin_task_plan(
        &mut self,
        plan_id: &str,
        task_id: &str,
        request_id: &str,
        spec: &PlanSpec,
        now: i64,
    ) -> Result<Option<ActivePlan>> {
        validate_short_key(plan_id, "plan ID")?;
        validate_short_key(task_id, "task ID")?;
        validate_short_key(request_id, "plan request ID")?;
        spec.validate()?;
        if now < 0 {
            return Err(Error::InvalidInput("clock range"));
        }
        let task = self.task(task_id)?;
        let profile = self.planner_profile(&spec.planner_profile_id)?;
        if profile.skill_id != spec.skill_id
            || profile.skill_sha256 != monitor_observation_skill_sha256()
        {
            return Err(Error::InvalidInput("planner skill mismatch"));
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if check_plan_replay(&tx, plan_id, task_id, request_id, spec)? {
            tx.commit()?;
            return Ok(None);
        }
        if !task.scope_current {
            return Err(Error::InvalidInput("task monitor scope changed"));
        }
        let active_for_task: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_plans WHERE task_id = ?1 AND state = 'running')",
            [task_id],
            |row| row.get(0),
        )?;
        if active_for_task {
            return Err(Error::RequestState);
        }
        let generation: u32 = tx.query_row(
            "SELECT coalesce(max(generation), 0) + 1 FROM task_plans WHERE task_id = ?1",
            [task_id],
            |row| row.get(0),
        )?;
        if generation > 64 {
            return Err(Error::InvalidInput("task plan generation limit"));
        }
        let claim = ResourceRequest {
            workload_class: WorkloadClass::Planning,
            owner_id: plan_claim_owner(plan_id),
            generation: u64::from(generation),
            memory_bytes: profile.memory_bytes,
            cpu_milli: u64::from(profile.threads).saturating_mul(1_000),
            worker_slots: 1,
            device_slots: 0,
            device_id: None,
        };
        if let AcquireOutcome::Exhausted(reason) = acquire_in(&tx, &claim, now)? {
            return Err(Error::InvalidInput(reason));
        }
        tx.execute(
            "INSERT INTO task_plans(
                id, task_id, request_id, planner_profile_id, profile_sha256, skill_id, skill_sha256,
                scope_sha256, max_steps, max_calls, max_no_progress, amount_micros, generation,
                state, no_progress_streak, started_ms
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,0,?12,'running',0,?13)",
            params![
                plan_id,
                task_id,
                request_id,
                profile.id,
                profile.profile_sha256,
                profile.skill_id,
                profile.skill_sha256,
                task.scope_sha256,
                spec.max_steps,
                spec.max_calls,
                spec.max_no_progress,
                generation,
                now,
            ],
        )?;
        tx.commit()?;
        Ok(Some(ActivePlan {
            id: plan_id.to_owned(),
            task_id: task_id.to_owned(),
            generation,
            max_steps: spec.max_steps,
            profile,
        }))
    }

    /// Build a frozen bounded `PlanContext` for one step of `task_id`.
    /// # Errors
    /// Returns `NotFound` when the task does not exist.
    pub fn build_plan_context(&self, task_id: &str) -> Result<PlanContext> {
        let task = self.task(task_id)?;
        let monitor_paused = self.monitor(&task.spec.monitor_id)?.paused;
        let has_collection = self.task_collection(task_id)?.is_some();
        let briefing_published = self.task_run(task_id)?.is_some_and(|run| {
            matches!(
                run.state,
                crate::task::run::TaskRunState::Completed | crate::task::run::TaskRunState::Partial
            )
        });
        let latest_citations = task
            .latest_checkpoint
            .as_ref()
            .and_then(|cp| u32::try_from(cp.citations.len()).ok())
            .unwrap_or(0);
        let untrusted_goal = sanitize_excerpt(&task.spec.goal, 512);
        let mut untrusted_excerpts = Vec::new();
        let mut budget = MAX_CONTEXT_EXCERPT_BYTES;
        if let Some(cp) = &task.latest_checkpoint {
            for cite in cp.citations.iter().take(8) {
                let script: Option<String> = self
                    .connection
                    .query_row(
                        "SELECT script FROM transcript_cues WHERE transcript_id = ?1 AND revision = ?2 AND ordinal = ?3",
                        params![cite.transcript_id, cite.transcript_revision, cite.cue_ordinal],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(text) = script {
                    let clean = sanitize_excerpt(&text, budget.min(512));
                    if !clean.is_empty() {
                        budget = budget.saturating_sub(clean.len());
                        untrusted_excerpts.push(clean);
                    }
                }
                if budget == 0 {
                    break;
                }
            }
        }
        let scope_status = if task.scope_current {
            crate::task::planner::ScopeStatus::Current
        } else {
            crate::task::planner::ScopeStatus::Stale
        };
        let monitor_availability = if monitor_paused {
            crate::task::planner::MonitorAvailability::Paused
        } else {
            crate::task::planner::MonitorAvailability::Active
        };
        let mut ctx = PlanContext {
            task_id: task.id,
            scope_sha256: task.scope_sha256,
            monitor_id: task.spec.monitor_id,
            monitor_version: task.spec.monitor_version,
            from_ms: task.spec.from_ms,
            to_ms: task.spec.to_ms,
            scope_status,
            monitor_availability,
            has_collection,
            checkpoint_count: task.checkpoint,
            snapshot_count: task.snapshots,
            briefing_published,
            latest_citations,
            untrusted_goal,
            untrusted_excerpts,
            context_sha256: String::new(),
            state_sha256: String::new(),
        };
        ctx.state_sha256 = ctx.compute_state_sha256();
        ctx.context_sha256 = sha256_hex(ctx.render_prompt().as_bytes());
        Ok(ctx)
    }

    /// Validate one raw worker output, dispatch any accepted bounded step inside immutable
    /// task scope, append an immutable `task_plan_steps` row, and transition terminal plans.
    /// # Errors
    /// Returns catalog errors. Malformed or out-of-scope worker output is recorded durably and
    /// never panics or mutates unauthorized state.
    pub(crate) fn apply_plan_step(
        &mut self,
        plan_id: &str,
        generation: u32,
        context: &PlanContext,
        raw_output: &str,
        now: i64,
    ) -> Result<StepDisposition> {
        let (task_id, max_steps, max_calls, max_no_progress, mut streak, step_count): (
            String,
            u32,
            u32,
            u32,
            u32,
            u32,
        ) = self.connection.query_row(
            "SELECT p.task_id, p.max_steps, p.max_calls, p.max_no_progress, p.no_progress_streak,
                    (SELECT count(*) FROM task_plan_steps s WHERE s.plan_id = p.id)
             FROM task_plans p
             WHERE p.id = ?1 AND p.generation = ?2 AND p.state = 'running'",
            params![plan_id, generation],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )?;
        let ordinal = step_count.saturating_add(1);
        let step_req = format!("{plan_id}-s{ordinal}");
        let eval = self.evaluate_and_dispatch(&task_id, context, raw_output, now)?;
        let after_ctx = self.build_plan_context(&task_id)?;
        let progressed = after_ctx.state_sha256 != context.state_sha256;
        let step_budget = max_steps.min(max_calls);
        let terminal_outcome = if let Some((state, summary)) = eval.terminal.as_ref() {
            Some((*state, summary.clone()))
        } else {
            if eval.outcome == "accepted" && progressed {
                streak = 0;
            } else {
                streak = streak.saturating_add(1);
            }
            if streak >= max_no_progress {
                Some((
                    "no_progress",
                    format!("stopped after {streak} consecutive non-progressing step(s)"),
                ))
            } else if ordinal >= step_budget {
                Some((
                    "partial",
                    format!("reached bounded step limit ({step_budget})"),
                ))
            } else {
                None
            }
        };

        let outcome_label =
            if !progressed && eval.outcome == "accepted" && terminal_outcome.is_none() {
                "no_progress"
            } else {
                eval.outcome
            };
        self.persist_plan_step(PlanStepPersist {
            plan_id,
            ordinal,
            generation,
            step_req: &step_req,
            context_sha256: &context.context_sha256,
            before_sha256: &context.state_sha256,
            after_sha256: &after_ctx.state_sha256,
            outcome_label,
            eval: &eval,
            streak: streak.min(max_no_progress),
            terminal: terminal_outcome
                .as_ref()
                .map(|(state, summary)| (*state, summary.as_str())),
            now,
        })
    }

    fn persist_plan_step(&mut self, step: PlanStepPersist<'_>) -> Result<StepDisposition> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO task_plan_steps(
                plan_id, ordinal, generation, request_id, context_sha256, state_before_sha256,
                state_after_sha256, proposal_kind, proposal_json, validation_outcome,
                refusal_reason, dispatched_operation, effect_id, recorded_ms
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                step.plan_id,
                step.ordinal,
                step.generation,
                step.step_req,
                step.context_sha256,
                step.before_sha256,
                step.after_sha256,
                step.eval.proposal_kind,
                step.eval.proposal_json,
                step.outcome_label,
                step.eval.refusal_reason,
                step.eval.dispatched_operation,
                step.eval.effect_id,
                step.now,
            ],
        )?;
        let disposition = if let Some((final_state, summary)) = step.terminal {
            tx.execute(
                "UPDATE task_plans
                 SET state = ?2, no_progress_streak = ?3, completed_ms = ?4, summary = ?5
                 WHERE id = ?1 AND state = 'running'",
                params![step.plan_id, final_state, step.streak, step.now, summary],
            )?;
            release_in(
                &tx,
                WorkloadClass::Planning,
                &plan_claim_owner(step.plan_id),
                step.now,
                final_state,
            )?;
            if final_state == "failed" {
                crate::storage::publication_log::append_in_tx(
                    &tx,
                    crate::storage::publication_log::PublicationKind::JobFailed,
                    step.plan_id,
                    &step.generation.to_string(),
                    "plan",
                    crate::storage::publication_log::PublicationOrigin::Task,
                    crate::storage::publication_log::ms_to_us(step.now),
                )?;
            }
            StepDisposition::Terminal
        } else {
            tx.execute(
                "UPDATE task_plans SET no_progress_streak = ?2 WHERE id = ?1 AND state = 'running'",
                params![step.plan_id, step.streak],
            )?;
            StepDisposition::Continue
        };
        tx.commit()?;
        Ok(disposition)
    }

    fn evaluate_and_dispatch(
        &mut self,
        task_id: &str,
        context: &PlanContext,
        raw_output: &str,
        now: i64,
    ) -> Result<StepEval> {
        let proposal = match parse_proposal(raw_output) {
            Ok(p) => p,
            Err(reason) => {
                let fallback = serde_json::json!({"malformed": true, "reason": reason}).to_string();
                return Ok(StepEval::rejected(
                    "malformed",
                    fallback,
                    "malformed",
                    reason,
                ));
            }
        };
        let proposal_kind = proposal.kind();
        let proposal_json = serde_json::to_string(&proposal)?;
        if let Err(reason) = validate_proposal(&proposal, context) {
            return Ok(StepEval::rejected(
                proposal_kind,
                proposal_json,
                "refused",
                reason,
            ));
        }
        self.dispatch_validated_proposal(task_id, context, proposal, proposal_json, now)
    }

    fn dispatch_validated_proposal(
        &mut self,
        task_id: &str,
        context: &PlanContext,
        proposal: PlannerProposal,
        proposal_json: String,
        now: i64,
    ) -> Result<StepEval> {
        let proposal_kind = proposal.kind();
        match proposal {
            PlannerProposal::ObserveCheckpoint { request_id } => {
                match self.checkpoint_task(task_id, &request_id, context.checkpoint_count, now) {
                    Ok(cp) => Ok(StepEval::accepted(
                        proposal_kind,
                        proposal_json,
                        "task.checkpoint",
                        format!("checkpoint:{}", cp.ordinal),
                    )),
                    Err(_) => Ok(StepEval::rejected(
                        proposal_kind,
                        proposal_json,
                        "refused",
                        "checkpoint-dispatch-refused",
                    )),
                }
            }
            PlannerProposal::FreezeEvidence { request_id } => {
                match self.freeze_task_evidence(task_id, &request_id, context.snapshot_count, now) {
                    Ok(snap) => Ok(StepEval::accepted(
                        proposal_kind,
                        proposal_json,
                        "task.freeze_evidence",
                        format!("snapshot:{}", snap.ordinal),
                    )),
                    Err(_) => Ok(StepEval::rejected(
                        proposal_kind,
                        proposal_json,
                        "refused",
                        "freeze-dispatch-refused",
                    )),
                }
            }
            PlannerProposal::PublishBriefing {
                request_id,
                briefing_id: _,
            } => self.dispatch_plan_publish(task_id, context, &request_id, proposal_json, now),
            PlannerProposal::Abstain { reason } => Ok(StepEval {
                proposal_kind,
                proposal_json,
                outcome: "abstained",
                refusal_reason: Some(reason.clone()),
                dispatched_operation: None,
                effect_id: None,
                terminal: Some(("abstained", reason)),
            }),
            PlannerProposal::Done { outcome, note } => {
                let state = match outcome {
                    PlanOutcome::Complete => "completed",
                    PlanOutcome::Partial => "partial",
                };
                Ok(StepEval {
                    proposal_kind,
                    proposal_json,
                    outcome: "accepted",
                    refusal_reason: None,
                    dispatched_operation: None,
                    effect_id: None,
                    terminal: Some((state, note)),
                })
            }
        }
    }

    fn dispatch_plan_publish(
        &mut self,
        task_id: &str,
        context: &PlanContext,
        request_id: &str,
        proposal_json: String,
        now: i64,
    ) -> Result<StepEval> {
        let proposal_kind = "publish_briefing";
        let mut current_gen = if let Some(run) = self.task_run(task_id)? {
            if run.state == crate::task::run::TaskRunState::Running {
                run.generation
            } else if run.request_id == request_id {
                return Ok(StepEval::accepted(
                    proposal_kind,
                    proposal_json,
                    "task.publish",
                    format!("run:{}", run.generation),
                ));
            } else {
                return Ok(StepEval::rejected(
                    proposal_kind,
                    proposal_json,
                    "refused",
                    "publish-dispatch-refused",
                ));
            }
        } else {
            let started = retry_transient_work(|| {
                if context.snapshot_count > 0 {
                    let spec = TaskSnapshotRunSpec {
                        snapshot_ordinal: context.snapshot_count,
                        maximum_findings: 16,
                    };
                    self.start_task_snapshot_run(task_id, request_id, &spec, 0, now)
                        .map(|run| run.generation)
                } else {
                    let spec = TaskRunSpec {
                        checkpoint_ordinal: context.checkpoint_count,
                        maximum_findings: 16,
                    };
                    self.start_task_run(task_id, request_id, &spec, 0, now)
                        .map(|run| run.generation)
                }
            });
            match started {
                Ok(gen_id) => gen_id,
                Err(err) if is_transient_work_error(&err) || matches!(err, Error::Database(_)) => {
                    return Err(err);
                }
                Err(_) => {
                    return Ok(StepEval::rejected(
                        proposal_kind,
                        proposal_json,
                        "refused",
                        "publish-dispatch-refused",
                    ));
                }
            }
        };
        // Drive bounded publication intents deterministically (max 64 findings + 1 briefing).
        for _step_idx in 0..70_i64 {
            let advanced =
                retry_transient_work(|| self.advance_task_run(task_id, current_gen, now))?;
            current_gen = advanced.generation;
            if advanced.state != crate::task::run::TaskRunState::Running {
                break;
            }
        }
        Ok(StepEval::accepted(
            proposal_kind,
            proposal_json,
            "task.publish",
            format!("run:{current_gen}"),
        ))
    }

    /// Terminate a running plan due to worker failure or explicit cancellation, releasing its claim.
    /// # Errors
    /// Returns catalog errors.
    pub(crate) fn finish_task_plan_terminal(
        &mut self,
        plan_id: &str,
        state: &'static str,
        failure: Option<&str>,
        now: i64,
    ) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE task_plans SET state = ?2, completed_ms = ?3, failure = ?4
             WHERE id = ?1 AND state = 'running'",
            params![plan_id, state, now, failure],
        )?;
        if changed > 0 {
            release_in(
                &tx,
                WorkloadClass::Planning,
                &plan_claim_owner(plan_id),
                now,
                state,
            )?;
            if state == "failed" {
                crate::storage::publication_log::append_in_tx(
                    &tx,
                    crate::storage::publication_log::PublicationKind::JobFailed,
                    plan_id,
                    "plan",
                    "",
                    crate::storage::publication_log::PublicationOrigin::Task,
                    crate::storage::publication_log::ms_to_us(now),
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Cancel a running task plan cleanly.
    /// # Errors
    /// Returns `NotFound` if the plan does not exist.
    pub(crate) fn cancel_task_plan(&mut self, plan_id: &str, now: i64) -> Result<TaskPlanView> {
        validate_short_key(plan_id, "plan ID")?;
        let _ = self.task_plan(plan_id)?;
        self.finish_task_plan_terminal(plan_id, "cancelled", Some("cancelled"), now)?;
        self.task_plan(plan_id)
    }

    /// Read one task plan and its append-only step history.
    /// # Errors
    /// Returns `NotFound` when absent.
    pub fn task_plan(&self, plan_id: &str) -> Result<TaskPlanView> {
        validate_short_key(plan_id, "plan ID")?;
        let mut plan = self
            .connection
            .query_row(
                "SELECT id, task_id, request_id, planner_profile_id, profile_sha256, skill_id,
                        skill_sha256, scope_sha256, max_steps, max_calls, max_no_progress,
                        generation, state, no_progress_streak, started_ms, completed_ms, summary, failure
                 FROM task_plans WHERE id = ?1",
                [plan_id],
                |row| {
                    Ok(TaskPlanView {
                        id: row.get(0)?,
                        task_id: row.get(1)?,
                        request_id: row.get(2)?,
                        planner_profile_id: row.get(3)?,
                        profile_sha256: row.get(4)?,
                        skill_id: row.get(5)?,
                        skill_sha256: row.get(6)?,
                        scope_sha256: row.get(7)?,
                        max_steps: row.get(8)?,
                        max_calls: row.get(9)?,
                        max_no_progress: row.get(10)?,
                        paid_allowance_usd: "0.000000".into(),
                        generation: row.get(11)?,
                        state: row.get(12)?,
                        no_progress_streak: row.get(13)?,
                        started_ms: row.get(14)?,
                        completed_ms: row.get(15)?,
                        summary: row.get(16)?,
                        failure: row.get(17)?,
                        steps: Vec::new(),
                    })
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let mut statement = self.connection.prepare(
            "SELECT ordinal, generation, request_id, context_sha256, state_before_sha256,
                    state_after_sha256, proposal_kind, proposal_json, validation_outcome,
                    refusal_reason, dispatched_operation, effect_id, recorded_ms
             FROM task_plan_steps WHERE plan_id = ?1 ORDER BY ordinal",
        )?;
        plan.steps = statement
            .query_map([plan_id], |row| {
                Ok(PlanStepView {
                    ordinal: row.get(0)?,
                    generation: row.get(1)?,
                    request_id: row.get(2)?,
                    context_sha256: row.get(3)?,
                    state_before_sha256: row.get(4)?,
                    state_after_sha256: row.get(5)?,
                    proposal_kind: row.get(6)?,
                    proposal_json: row.get(7)?,
                    validation_outcome: row.get(8)?,
                    refusal_reason: row.get(9)?,
                    dispatched_operation: row.get(10)?,
                    effect_id: row.get(11)?,
                    recorded_ms: row.get(12)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(plan)
    }

    /// Startup recovery: mark any leftover running task plans `interrupted` and release claims.
    /// # Errors
    /// Returns catalog errors.
    pub(crate) fn recover_task_plans(&mut self) -> Result<u64> {
        let now = now_ms()?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ids: Vec<String> = {
            let mut stmt = tx.prepare("SELECT id FROM task_plans WHERE state = 'running'")?;
            stmt.query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for id in &ids {
            tx.execute(
                "UPDATE task_plans SET state = 'interrupted', completed_ms = max(started_ms, ?2), failure = 'service-restarted'
                 WHERE id = ?1 AND state = 'running'",
                params![id, now],
            )?;
            release_in(
                &tx,
                WorkloadClass::Planning,
                &plan_claim_owner(id),
                now,
                "interrupted",
            )?;
            crate::storage::publication_log::append_in_tx(
                &tx,
                crate::storage::publication_log::PublicationKind::JobInterrupted,
                id,
                "plan",
                "",
                crate::storage::publication_log::PublicationOrigin::System,
                crate::storage::publication_log::ms_to_us(now),
            )?;
        }
        tx.commit()?;
        Ok(u64::try_from(ids.len()).unwrap_or(0))
    }

    /// Audit planner profiles, task plans, and append-only step integrity on `Store::open`.
    /// # Errors
    /// Fails closed on corrupted profile hashes, non-zero paid allowances, or step gaps.
    pub(crate) fn audit_task_plans(&self) -> Result<()> {
        let mut stmt = self
            .connection
            .prepare("SELECT id FROM planner_profiles ORDER BY id")?;
        let profile_ids = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in profile_ids {
            let profile =
                read_planner_profile(&self.connection, &id)?.ok_or(Error::CatalogIntegrity)?;
            profile.validate().map_err(|_| Error::CatalogIntegrity)?;
        }
        let bad_plans: i64 = self.connection.query_row(
            "SELECT count(*) FROM task_plans WHERE amount_micros != 0 OR (state = 'running' AND completed_ms IS NOT NULL) OR (state != 'running' AND completed_ms IS NULL)",
            [],
            |row| row.get(0),
        )?;
        if bad_plans != 0 {
            return Err(Error::CatalogIntegrity);
        }
        let bad_steps: i64 = self.connection.query_row(
            "SELECT count(*) FROM task_plan_steps s
             WHERE s.ordinal > (SELECT p.max_steps FROM task_plans p WHERE p.id = s.plan_id)",
            [],
            |row| row.get(0),
        )?;
        if bad_steps != 0 {
            return Err(Error::CatalogIntegrity);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct PlanStepPersist<'a> {
    plan_id: &'a str,
    ordinal: u32,
    generation: u32,
    step_req: &'a str,
    context_sha256: &'a str,
    before_sha256: &'a str,
    after_sha256: &'a str,
    outcome_label: &'static str,
    eval: &'a StepEval,
    streak: u32,
    terminal: Option<(&'static str, &'a str)>,
    now: i64,
}

struct StepEval {
    proposal_kind: &'static str,
    proposal_json: String,
    outcome: &'static str,
    refusal_reason: Option<String>,
    dispatched_operation: Option<String>,
    effect_id: Option<String>,
    terminal: Option<(&'static str, String)>,
}

impl StepEval {
    fn accepted(
        proposal_kind: &'static str,
        proposal_json: String,
        op: &'static str,
        effect: String,
    ) -> Self {
        Self {
            proposal_kind,
            proposal_json,
            outcome: "accepted",
            refusal_reason: None,
            dispatched_operation: Some(op.to_owned()),
            effect_id: Some(effect),
            terminal: None,
        }
    }

    fn rejected(
        proposal_kind: &'static str,
        proposal_json: String,
        outcome: &'static str,
        reason: &'static str,
    ) -> Self {
        Self {
            proposal_kind,
            proposal_json,
            outcome,
            refusal_reason: Some(reason.to_owned()),
            dispatched_operation: None,
            effect_id: None,
            terminal: None,
        }
    }
}

fn check_plan_replay(
    tx: &Transaction<'_>,
    plan_id: &str,
    task_id: &str,
    request_id: &str,
    spec: &PlanSpec,
) -> Result<bool> {
    let existing = tx
        .query_row(
            "SELECT task_id, request_id, planner_profile_id, max_steps, max_calls, max_no_progress
             FROM task_plans WHERE id = ?1",
            [plan_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, u32>(3)?,
                    row.get::<_, u32>(4)?,
                    row.get::<_, u32>(5)?,
                ))
            },
        )
        .optional()?;
    let Some((ex_task, ex_req, ex_prof, ex_steps, ex_calls, ex_np)) = existing else {
        return Ok(false);
    };
    if ex_task == task_id
        && ex_req == request_id
        && ex_prof == spec.planner_profile_id
        && ex_steps == spec.max_steps
        && ex_calls == spec.max_calls
        && ex_np == spec.max_no_progress
    {
        Ok(true)
    } else {
        Err(Error::IdempotencyConflict)
    }
}

fn read_planner_profile(connection: &Connection, id: &str) -> Result<Option<PlannerProfile>> {
    connection
        .query_row(
            "SELECT id, engine, runtime_dir, executable, runtime_sha256, runtime_files, runtime_bytes,
                    model_path, model_sha256, model_bytes, skill_id, skill_version, skill_sha256,
                    threads, memory_bytes, wall_ms, max_output_bytes, profile_sha256
             FROM planner_profiles WHERE id = ?1",
            [id],
            |row| {
                let runtime_bytes: i64 = row.get(6)?;
                let model_bytes: i64 = row.get(9)?;
                let memory_bytes: i64 = row.get(14)?;
                let wall_ms: i64 = row.get(15)?;
                let max_output_bytes: i64 = row.get(16)?;
                Ok((|| {
                    Ok(PlannerProfile {
                        id: row.get(0)?,
                        engine: row.get(1)?,
                        runtime_dir: row.get(2)?,
                        executable: row.get(3)?,
                        runtime_sha256: row.get(4)?,
                        runtime_files: row.get(5)?,
                        runtime_bytes: u64::try_from(runtime_bytes)
                            .map_err(|_| Error::CatalogIntegrity)?,
                        model_path: row.get(7)?,
                        model_sha256: row.get(8)?,
                        model_bytes: u64::try_from(model_bytes)
                            .map_err(|_| Error::CatalogIntegrity)?,
                        skill_id: row.get(10)?,
                        skill_version: row.get(11)?,
                        skill_sha256: row.get(12)?,
                        threads: row.get(13)?,
                        memory_bytes: u64::try_from(memory_bytes)
                            .map_err(|_| Error::CatalogIntegrity)?,
                        wall_ms: u64::try_from(wall_ms).map_err(|_| Error::CatalogIntegrity)?,
                        max_output_bytes: u64::try_from(max_output_bytes)
                            .map_err(|_| Error::CatalogIntegrity)?,
                        profile_sha256: row.get(17)?,
                    })
                })())
            },
        )
        .optional()?
        .transpose()
}

fn read_profile_view(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<PlannerProfileView>> {
    let memory_bytes: i64 = row.get(9)?;
    let wall_ms: i64 = row.get(10)?;
    let max_output_bytes: i64 = row.get(11)?;
    Ok((|| {
        Ok(PlannerProfileView {
            id: row.get(0)?,
            engine: row.get(1)?,
            executable: row.get(2)?,
            runtime_sha256: row.get(3)?,
            model_sha256: row.get(4)?,
            skill_id: row.get(5)?,
            skill_version: row.get(6)?,
            skill_sha256: row.get(7)?,
            threads: row.get(8)?,
            memory_bytes: u64::try_from(memory_bytes).map_err(|_| Error::CatalogIntegrity)?,
            wall_ms: u64::try_from(wall_ms).map_err(|_| Error::CatalogIntegrity)?,
            max_output_bytes: u64::try_from(max_output_bytes)
                .map_err(|_| Error::CatalogIntegrity)?,
            profile_sha256: row.get(12)?,
            created_ms: row.get(13)?,
        })
    })())
}

fn is_transient_work_error(error: &Error) -> bool {
    matches!(error, Error::Analysis("query-work-exhausted"))
        || matches!(
            error,
            Error::Database(rusqlite::Error::SqliteFailure(failure, _))
                if failure.code == rusqlite::ErrorCode::OperationInterrupted
        )
}

fn retry_transient_work<T>(mut op: impl FnMut() -> Result<T>) -> Result<T> {
    let mut attempt = 0_u8;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(err) if attempt < 2 && is_transient_work_error(&err) => {
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}
