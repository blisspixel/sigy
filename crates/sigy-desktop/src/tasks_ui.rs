//! Tasks, Bounded Local Planner (`monitor-observation-plan-v1`), Recording schedules,
//! and Offline Redacted Provenance Report Bundle Verifier UI.

use eframe::egui::{self, CentralPanel, Panel, RichText, ScrollArea, Ui};

use crate::{
    state::{DesktopCommand, DesktopModel},
    theme::DesktopPalette,
    timeline::micros_to_secs,
};

/// Render the Tasks, Planner, Schedules & Report Bundles workstation tab.
pub fn render_tasks_workspace(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    Panel::left("tasks_sidebar")
        .default_size(270.0)
        .min_size(260.0)
        .max_size(400.0)
        .frame(crate::theme::surface(palette))
        .show(ui, |ui| {
            render_tasks_sidebar(model, ui, palette);
        });

    CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
            left: 14,
            ..Default::default()
        }))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("tasks_center_scroll")
                .show(ui, |ui| {
                    render_task_and_planner(model, ui, palette);
                    ui.add_space(10.0);
                    render_schedules_section(model, ui, palette);
                    ui.add_space(10.0);
                    render_report_bundle_verifier(model, ui, palette);
                });
        });
}

fn render_tasks_sidebar(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ScrollArea::vertical()
        .id_salt("tasks_sidebar_scroll")
        .show(ui, |ui| {
            ui.heading("Tasks");
            if ui.button("Reload Tasks & Schedules").clicked() {
                model
                    .pending_commands
                    .push(DesktopCommand::RefreshTasksAndSchedules);
            }
            ui.separator();
            if model.tasks.task_ids.is_empty() {
                ui.label(
                    RichText::new("No tasks saved in this library.")
                        .size(12.5)
                        .color(palette.text_muted),
                );
            } else {
                let ids = model.tasks.task_ids.clone();
                for id in ids {
                    let selected = model.tasks.selected_task_id.as_deref() == Some(id.as_str());
                    if ui.selectable_label(selected, &id).clicked() {
                        model.tasks.selected_task_id = Some(id.clone());
                        model
                            .pending_commands
                            .push(DesktopCommand::InspectTask { id });
                    }
                }
            }

            ui.add_space(10.0);
            ui.separator();
            ui.heading("Local planners");
            if model.tasks.planner_profiles.is_empty() {
                ui.label(
                    RichText::new("No local planner profiles registered.")
                        .size(12.5)
                        .color(palette.text_muted),
                );
            } else {
                for profile in &model.tasks.planner_profiles {
                    crate::theme::surface(palette).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(&profile.id).strong());
                        ui.label(
                            RichText::new(format!(
                                "{} | {} v{} | {} threads",
                                profile.engine,
                                profile.skill_id,
                                profile.skill_version,
                                profile.threads
                            ))
                            .size(12.0)
                            .color(palette.text_muted),
                        );
                    });
                }
            }
        });
}

fn render_task_and_planner(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.heading("Scope and evidence");
    if let Some(task) = &model.tasks.task {
        let scope_color = if task.scope_current {
            palette.ok
        } else {
            palette.warn
        };
        crate::theme::surface(palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!(
                    "{} ({}) | monitor: {} v{} | paid allowance: ${}",
                    task.id,
                    task.template,
                    task.spec.monitor_id,
                    task.spec.monitor_version,
                    task.paid_allowance_usd
                ))
                .strong(),
            );
            ui.label(format!("Goal: {}", task.spec.goal));
            ui.label(
                RichText::new(format!(
                    "Scope: {} | checkpoints: {} | frozen snapshots: {}",
                    if task.scope_current {
                        "CURRENT"
                    } else {
                        "STALE"
                    },
                    task.checkpoint,
                    task.snapshots
                ))
                .color(scope_color),
            );
        });
    } else {
        ui.label(
            RichText::new(
                "Select a task on the left to inspect its frozen scope and exact evidence.",
            )
            .color(palette.text_muted),
        );
    }

    if let Some(ev) = &model.tasks.evidence {
        crate::theme::surface(palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!(
                    "Reconciled Evidence ({:?}) | planned {:.1}s, recorded {:.1}s, uncovered {:.1}s, recognized {:.1}s, unprocessed {:.1}s",
                    ev.outcome,
                    micros_to_secs(ev.planned_us),
                    micros_to_secs(ev.recorded_us),
                    micros_to_secs(ev.uncovered_us),
                    micros_to_secs(ev.recognized_us),
                    micros_to_secs(ev.unprocessed_us)
                ))
                .strong(),
            );
            if !ev.reasons.is_empty() {
                ui.label(
                    RichText::new(format!("Reasons: {}", ev.reasons.join(", ")))
                        .color(palette.warn),
                );
            }
            ui.label(format!(
                "Entries: {} | Literal citations: {} | More: {}",
                ev.entries.len(),
                ev.citations.len(),
                ev.more
            ));
        });
    }

    ui.add_space(6.0);
    render_planner_run_inspector(model, ui, palette);
}

fn render_planner_run_inspector(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Local Planner Run ID:");
        ui.add(egui::TextEdit::singleline(&mut model.tasks.plan_id_input).desired_width(160.0));
        if ui.button("Inspect Plan Steps").clicked() {
            let plan_id = model.tasks.plan_id_input.trim().to_owned();
            if !plan_id.is_empty() {
                model
                    .pending_commands
                    .push(DesktopCommand::InspectTaskPlan { plan_id });
            }
        }
    });

    if let Some(plan) = &model.tasks.task_plan {
        crate::theme::surface(palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!(
                    "Plan {} -> task {} [{}] | skill: {} | steps: {}/{} | paid: ${}",
                    plan.id,
                    plan.task_id,
                    plan.state,
                    plan.skill_id,
                    plan.steps.len(),
                    plan.max_steps,
                    plan.paid_allowance_usd
                ))
                .strong(),
            );
            if let Some(summary) = &plan.summary {
                ui.label(summary);
            }
            if let Some(failure) = &plan.failure {
                ui.label(RichText::new(format!("Failure: {failure}")).color(palette.danger));
            }
            for step in &plan.steps {
                ui.label(format!(
                    "Step #{:02} [{}] proposal={} -> {} {}",
                    step.ordinal,
                    step.request_id,
                    step.proposal_kind,
                    step.validation_outcome,
                    step.refusal_reason
                        .as_deref()
                        .map_or_else(String::new, |r| format!("(refused: {r})"))
                ));
            }
        });
    }
}

fn render_schedules_section(model: &DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.separator();
    ui.heading("Recording schedules");
    let Some(page) = &model.tasks.schedules else {
        ui.label(RichText::new("Loading schedules...").color(palette.text_muted));
        return;
    };
    if page.rules.is_empty() {
        ui.label(RichText::new("No recording schedules configured.").color(palette.text_muted));
        return;
    }
    for rule in &page.rules {
        crate::theme::surface(palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!(
                    "{} ({}) | source: {} | {:02}:{:02}:{:02} {} | {}s cap, {} bytes",
                    rule.id,
                    rule.recurrence,
                    rule.source_revision,
                    rule.hour,
                    rule.minute,
                    rule.second,
                    rule.zone,
                    rule.duration_seconds,
                    rule.maximum_bytes
                ))
                .strong(),
            );
        });
    }
}

fn render_report_bundle_verifier(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.separator();
    ui.heading("Verify a report offline");
    ui.label(
        RichText::new(
            "Verifies manifest SHA-256 digests, path boundaries, and internal citation provenance strictly offline without opening any catalog or contacting any network.",
        )
        .size(12.5)
        .color(palette.text_muted),
    );
    ui.horizontal_wrapped(|ui| {
        ui.label("Bundle directory:");
        ui.add(
            egui::TextEdit::singleline(&mut model.tasks.bundle_path_input)
                .desired_width(360.0)
                .hint_text("/path/to/exported-bundle"),
        );
        if ui.button("Verify Offline").clicked() {
            model.queue_verify_report_bundle();
        }
    });

    if let Some(outcome) = &model.tasks.verified_bundle {
        match outcome {
            Ok(verified) => {
                crate::theme::surface(palette).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!(
                            "[VERIFIED] {} ({:?}) | {} files | {} findings | {} audio files ({} bytes)",
                            verified.manifest.format,
                            verified.manifest.bundle_kind,
                            verified.verified_files,
                            verified.verified_findings,
                            verified.verified_audio_files,
                            verified.verified_media_bytes
                        ))
                        .strong()
                        .color(palette.ok),
                    );
                    ui.label(
                        RichText::new(&verified.manifest.note)
                            .size(12.5)
                            .color(palette.text_muted),
                    );
                });
            }
            Err(err) => {
                crate::theme::surface(palette).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!("[VERIFICATION FAILED] {err}"))
                            .strong()
                            .color(palette.danger),
                    );
                });
            }
        }
    }
}
