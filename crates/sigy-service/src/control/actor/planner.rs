//! Service actor orchestration for bounded local task planning (S-08).

use std::path::PathBuf;

use tokio::sync::watch;

use super::{Actor, Message, Worker};
use crate::{
    Result,
    diagnostics::{DiagnosticComponent, DiagnosticRecord},
    execution::{
        AssetRef, AssetRole, Executor, InlineText, LocalProcessExecutor, LocalStage,
        PlanningParams, PlanningResult, SPEC_VERSION, TaskInput, TaskKind, TaskLimits, TaskParams,
        TaskResult, TaskSpec,
    },
    storage::{
        now_ms,
        tasks::planner::{ActivePlan, StepDisposition},
    },
    task::planner::{PlanContext, PlanSpec},
};

impl Actor {
    pub(super) fn start_task_plan(
        &mut self,
        plan_id: &str,
        task_id: &str,
        request_id: &str,
        spec: &PlanSpec,
    ) -> Result<()> {
        let now = now_ms()?;
        let Some(active) = self
            .library
            .store_mut()
            .begin_task_plan(plan_id, task_id, request_id, spec, now)?
        else {
            return Ok(());
        };
        self.diagnostics.record(DiagnosticRecord {
            component: DiagnosticComponent::Planner,
            stage: "plan_admitted",
            outcome: "ok",
            error: None,
            entity_id: Some(plan_id),
            duration_ms: None,
            count: Some(u64::from(active.max_steps)),
        });
        self.spawn_planner_step(active)?;
        Ok(())
    }

    pub(super) fn cancel_task_plan_live(&mut self, plan_id: &str) -> Result<()> {
        if let Some((active_id, worker)) = self.planner_worker.as_ref()
            && active_id == plan_id
        {
            worker.stop.send_replace(true);
        }
        let now = now_ms()?;
        self.library.store_mut().cancel_task_plan(plan_id, now)?;
        self.diagnostics.record(DiagnosticRecord {
            component: DiagnosticComponent::Planner,
            stage: "plan_cancelled",
            outcome: "cancelled",
            error: None,
            entity_id: Some(plan_id),
            duration_ms: None,
            count: None,
        });
        self.schedule()?;
        Ok(())
    }

    fn spawn_planner_step(&mut self, active: ActivePlan) -> Result<()> {
        let context = self.library.store().build_plan_context(&active.task_id)?;
        let prompt = context.render_prompt();
        let spec = TaskSpec {
            version: SPEC_VERSION.into(),
            task_id: active.id.clone(),
            generation: active.generation,
            kind: TaskKind::Planning,
            engine: active.profile.engine.clone(),
            template: active.profile.skill_id.clone(),
            profile_sha256: active.profile.profile_sha256.clone(),
            inputs: vec![TaskInput::Text(InlineText::new(0, &prompt))],
            assets: vec![
                AssetRef {
                    role: AssetRole::Runtime,
                    sha256: active.profile.runtime_sha256.clone(),
                    bytes: active.profile.runtime_bytes,
                    files: active.profile.runtime_files,
                    entry: Some(active.profile.executable.clone()),
                },
                AssetRef {
                    role: AssetRole::Model,
                    sha256: active.profile.model_sha256.clone(),
                    bytes: active.profile.model_bytes,
                    files: 1,
                    entry: None,
                },
            ],
            params: TaskParams::Planning(PlanningParams {
                skill_id: active.profile.skill_id.clone(),
                skill_sha256: active.profile.skill_sha256.clone(),
                threads: active.profile.threads,
            }),
            limits: TaskLimits {
                processes: 1,
                memory_bytes: active.profile.memory_bytes,
                cpu_rate: active.profile.threads,
                wall_ms: active.profile.wall_ms,
                output_bytes: active.profile.max_output_bytes,
                decoder: None,
            },
            spec_sha256: String::new(),
        }
        .seal()?;
        let spec_sha = spec.spec_sha256.clone();
        let stage = LocalStage::new(self.library.directory())
            .asset(
                AssetRole::Runtime,
                &active.profile.runtime_sha256,
                PathBuf::from(&active.profile.runtime_dir),
            )
            .asset(
                AssetRole::Model,
                &active.profile.model_sha256,
                PathBuf::from(&active.profile.model_path),
            );
        let (stop, signal) = watch::channel(false);
        let sender = self.sender.clone();
        let plan_id = active.id.clone();
        let task = self.runtime.spawn(async move {
            let result = LocalProcessExecutor.execute(spec, stage, signal).await;
            if let Some(sender) = sender.upgrade() {
                let _ = sender
                    .send(Message::PlannerStepFinished {
                        plan: Box::new(active),
                        context: Box::new(context),
                        spec_sha256: spec_sha,
                        result,
                    })
                    .await;
            }
        });
        self.planner_worker = Some((plan_id, Worker { stop, task }));
        Ok(())
    }

    pub(super) fn finish_planner_step(
        &mut self,
        plan: ActivePlan,
        context: &PlanContext,
        spec_sha256: &str,
        result: Result<crate::execution::ResultEnvelope>,
    ) -> Result<()> {
        if self
            .planner_worker
            .as_ref()
            .is_some_and(|(id, _)| id == &plan.id)
        {
            self.planner_worker = None;
        }
        let now = now_ms()?;
        let outcome = match result {
            Ok(envelope) => match envelope.accept(&plan.id, plan.generation, Some(spec_sha256)) {
                Ok((TaskResult::Planning(planning), _)) => planning,
                Ok(_) => PlanningResult::Failed("unexpected-task-result"),
                Err(_) => PlanningResult::Failed("planner-envelope-rejected"),
            },
            Err(_) => PlanningResult::Failed("planner-containment-unproven"),
        };
        match outcome {
            PlanningResult::Output(text) => {
                let disposition = self.library.store_mut().apply_plan_step(
                    &plan.id,
                    plan.generation,
                    context,
                    &text,
                    now,
                )?;
                match disposition {
                    StepDisposition::Continue => {
                        self.spawn_planner_step(plan)?;
                    }
                    StepDisposition::Terminal => {
                        self.diagnostics.record(DiagnosticRecord {
                            component: DiagnosticComponent::Planner,
                            stage: "plan_finished",
                            outcome: "terminal",
                            error: None,
                            entity_id: Some(&plan.id),
                            duration_ms: None,
                            count: None,
                        });
                        self.schedule()?;
                    }
                }
            }
            PlanningResult::Cancelled => {
                self.library.store_mut().finish_task_plan_terminal(
                    &plan.id,
                    "cancelled",
                    Some("cancelled"),
                    now,
                )?;
                self.schedule()?;
            }
            PlanningResult::Failed(reason) => {
                self.library.store_mut().finish_task_plan_terminal(
                    &plan.id,
                    "failed",
                    Some(reason),
                    now,
                )?;
                self.diagnostics.record(DiagnosticRecord {
                    component: DiagnosticComponent::Planner,
                    stage: "plan_failed",
                    outcome: "error",
                    error: None,
                    entity_id: Some(&plan.id),
                    duration_ms: None,
                    count: None,
                });
                self.schedule()?;
            }
        }
        Ok(())
    }
}
