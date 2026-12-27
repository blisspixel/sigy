//! Watch Topics, Coverage Windows, Literal Matches, Findings, Briefings, and Manual claims UI.
//!
//! Coverage is presented before matches and citations. Manual claims display their
//! explicit examined timeline and gaps before sightings and assign zero invented scores.

use eframe::egui::{self, CentralPanel, Panel, RichText, ScrollArea, Ui};
use sigy_client::FindingOriginal;

use crate::{
    state::{DesktopCommand, DesktopModel, PendingAction},
    theme::DesktopPalette,
    timeline::micros_to_secs,
};

/// Render the Watch Topics & Manual claims workstation tab.
pub fn render_watch_workspace(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    Panel::left("watch_lists")
        .default_size(270.0)
        .min_size(260.0)
        .max_size(400.0)
        .frame(crate::theme::surface(palette))
        .show(ui, |ui| {
            render_watch_sidebar(model, ui, palette);
        });

    CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
            left: 14,
            ..Default::default()
        }))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("watch_center_scroll")
                .show(ui, |ui| {
                    render_monitor_detail(model, ui, palette);
                    ui.add_space(10.0);
                    render_claim_detail(model, ui, palette);
                });
        });
}

fn render_watch_sidebar(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ScrollArea::vertical()
        .id_salt("watch_sidebar_scroll")
        .show(ui, |ui| {
            ui.heading("Topic monitors");
            if ui.button("Reload Monitors & Claims").clicked() {
                model
                    .pending_commands
                    .push(DesktopCommand::RefreshMonitorsAndClaims);
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Window:");
                for hours in [6_u32, 24, 72, 168] {
                    if ui
                        .selectable_label(model.watch.window_hours == hours, format!("{hours}h"))
                        .clicked()
                    {
                        model.watch.window_hours = hours;
                        if let Some(id) = model.watch.selected_monitor_id.clone() {
                            model.queue_inspect_monitor(id);
                        }
                    }
                }
            });
            ui.separator();
            if model.watch.monitor_ids.is_empty() {
                ui.label(
                    RichText::new("No watch monitors stored yet.")
                        .size(12.5)
                        .color(palette.text_muted),
                );
            } else {
                let ids = model.watch.monitor_ids.clone();
                for id in ids {
                    let selected = model.watch.selected_monitor_id.as_deref() == Some(id.as_str());
                    if ui.selectable_label(selected, &id).clicked() {
                        model.queue_inspect_monitor(id);
                    }
                }
            }

            ui.add_space(12.0);
            ui.separator();
            ui.heading("Manual claims");
            if model.watch.claim_ids.is_empty() {
                ui.label(
                    RichText::new("No manual claims stored yet.")
                        .size(12.5)
                        .color(palette.text_muted),
                );
            } else {
                let ids = model.watch.claim_ids.clone();
                for id in ids {
                    let selected = model.watch.selected_claim_id.as_deref() == Some(id.as_str());
                    if ui.selectable_label(selected, &id).clicked() {
                        model.watch.selected_claim_id = Some(id.clone());
                        model
                            .pending_commands
                            .push(DesktopCommand::InspectClaim { id });
                    }
                }
            }
        });
}

fn render_monitor_detail(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.heading("Coverage and findings");
    let Some(monitor) = model.watch.monitor.clone() else {
        ui.label(
            RichText::new("Select a watch monitor on the left to inspect coverage, matches, findings, and briefings.")
                .color(palette.text_muted),
        );
        return;
    };

    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let state = if monitor.paused { "PAUSED" } else { "ACTIVE" };
        ui.label(
            RichText::new(format!(
                "{} (v{}, {state}, target: {})",
                monitor.id,
                monitor.version.version,
                monitor.version.spec.effective_translation_target()
            ))
            .strong()
            .size(14.0),
        );
        ui.label(format!(
            "Active sources: {} | Actions: {} | Daily audio cap: {}s | Paid spend: $0.00",
            monitor.active_sources.join(", "),
            monitor.actions,
            monitor.version.spec.daily_audio_seconds
        ));
        let terms: Vec<String> = monitor
            .version
            .spec
            .terms
            .iter()
            .map(|t| format!("{}[{}]", t.text, t.language))
            .collect();
        ui.label(
            RichText::new(format!("Literal terms: {}", terms.join(", "))).color(palette.text_muted),
        );
    });

    if let Some(cov) = &model.watch.coverage {
        ui.add_space(4.0);
        crate::theme::surface(palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Stage Coverage (no stage implies another)").strong());
            for src in &cov.sources {
                ui.label(format!(
                    "{}: captures={}, published={}, recorded={:.1}s, gaps={} ({:.1}s), transcribed={}, translated={}, untranslated={}",
                    src.source,
                    src.captures,
                    src.published,
                    micros_to_secs(src.recorded_us),
                    src.gaps,
                    micros_to_secs(src.gap_us),
                    src.transcribed,
                    src.translated_cues,
                    src.untranslated_cues
                ));
            }
        });
    }

    let mut jump_target = render_monitor_matches(model, ui, palette);
    if let Some(target) = render_finding_and_briefing(model, ui, palette) {
        jump_target = Some(target);
    }

    if let Some((rec_id, start_us)) = jump_target {
        model.jump_to_dvr_citation(&rec_id, start_us);
    }
}

fn render_monitor_matches(
    model: &DesktopModel,
    ui: &mut Ui,
    palette: &DesktopPalette,
) -> Option<(String, u64)> {
    let matches = model.watch.matches.as_ref()?;
    let mut jump_target = None;
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!(
            "Literal Passage Matches ({} hits, {} transcripts scanned{})",
            matches.matches.len(),
            matches.transcripts_scanned,
            if matches.more { ", more available" } else { "" }
        ))
        .strong(),
    );
    for m in &matches.matches {
        crate::theme::surface(palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "[{}] {} rev {} cue #{} ({:.1}s)",
                        m.term,
                        m.transcript_id,
                        m.transcript_revision,
                        m.cue_ordinal,
                        micros_to_secs(m.start_us)
                    ))
                    .strong(),
                );
                if ui.small_button("Jump to DVR").clicked() {
                    jump_target = Some((m.recording_id.clone(), m.start_us));
                }
            });
            ui.label(&m.original);
            if let Some(eng) = &m.english {
                ui.label(RichText::new(eng).color(palette.text_muted));
            }
        });
    }
    jump_target
}

fn render_finding_and_briefing(
    model: &mut DesktopModel,
    ui: &mut Ui,
    palette: &DesktopPalette,
) -> Option<(String, u64)> {
    let mut jump_target = None;
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.label("Finding ID:");
        ui.add(egui::TextEdit::singleline(&mut model.watch.finding_id_input).desired_width(120.0));
        if ui.button("Inspect Finding").clicked() {
            model.queue_load_finding();
        }
        ui.separator();
        ui.label("Briefing ID:");
        ui.add(egui::TextEdit::singleline(&mut model.watch.briefing_id_input).desired_width(120.0));
        if ui.button("Inspect Briefing").clicked() {
            model.queue_load_briefing();
        }
    });

    if let Some(finding) = model.watch.finding.clone() {
        crate::theme::surface(palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Finding {}/{} | audio when saved: {:?}",
                        finding.monitor_id, finding.id, finding.original
                    ))
                    .strong(),
                );
                if finding.stale_transcript == Some(true) || finding.stale_translation == Some(true)
                {
                    ui.label(RichText::new("[STALE CITATION]").color(palette.warn));
                }
                if finding.original == FindingOriginal::Retained
                    && let Some(start_us) = finding.start_us
                    && ui.small_button("Jump to DVR").clicked()
                {
                    jump_target = Some((finding.recording_id.clone(), start_us));
                }
            });
            ui.label(&finding.original_script);
            if let Some(eng) = &finding.english {
                ui.label(RichText::new(eng).color(palette.text_muted));
            }
            finding_player(model, ui, palette, &finding);
        });
    }

    if let Some(briefing) = &model.watch.briefing {
        crate::theme::surface(palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!(
                    "Briefing {}/{} (gen {}, v{}, classification: {}, repetition groups: {})",
                    briefing.monitor_id,
                    briefing.id,
                    briefing.generation,
                    briefing.monitor_version,
                    briefing.classification,
                    briefing.corroboration
                ))
                .strong(),
            );
            for member in &briefing.members {
                ui.label(format!(
                    "[group {}] {}: {}",
                    member.group_ordinal, member.finding_id, member.original_script
                ));
            }
        });
    }
    jump_target
}

pub(crate) fn finding_player(
    model: &mut DesktopModel,
    ui: &mut Ui,
    palette: &DesktopPalette,
    cue: &sigy_client::FindingPage,
) {
    let Some(action) = PendingAction::replay_finding(cue) else {
        ui.label("Original audio unavailable at citation time.");
        return;
    };
    if let (Some(start), Some(end)) = (cue.start_us, cue.end_us) {
        ui.label(format!(
            "{}   to   {}",
            crate::timeline::timestamp(start),
            crate::timeline::timestamp(end)
        ));
    }
    if ui
        .add_enabled(
            model.active_listen.is_none(),
            crate::theme::primary("Play original...", palette),
        )
        .clicked()
    {
        model.request_confirmation(action);
    }
}

fn render_claim_detail(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.separator();
    ui.heading("Claim timeline / no automated scores");
    let Some(claim) = model.watch.claim.clone() else {
        ui.label(
            RichText::new("Select a manual claim on the left to inspect its examined timeline, sightings, and basis review.")
                .color(palette.text_muted),
        );
        return;
    };

    let basis_color = match claim.basis.state.as_str() {
        "review" => palette.warn,
        "current" => palette.ok,
        _ => palette.text_muted,
    };
    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(format!(
                "Claim {} (rev {}) | status: {} ({})",
                claim.id, claim.text_revision, claim.status, claim.status_label
            ))
            .strong()
            .size(14.0),
        );
        ui.label(&claim.text);
        let reasons: Vec<&str> = claim.basis.reasons.iter().map(|r| r.as_str()).collect();
        ui.label(
            RichText::new(format!(
                "Status basis: {} {}",
                claim.basis.state,
                if reasons.is_empty() {
                    String::new()
                } else {
                    format!("[{}]", reasons.join(", "))
                }
            ))
            .strong()
            .color(basis_color),
        );

        ui.separator();
        ui.label(RichText::new("Examined Timeline (stated before sightings)").strong());
        ui.label(format!("Searched: {}", claim.timeline.searched));
        ui.label(format!("Languages: {}", claim.timeline.languages));
        ui.label(format!("Window: {}", claim.timeline.window));
        ui.label(RichText::new(format!("Gaps: {}", claim.timeline.gaps)).color(palette.warn));
    });

    let mut jump_target: Option<(String, u64)> = None;
    for sighting in &claim.sightings {
        crate::theme::surface(palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Sighting {} | rec: {} | original: {:?}",
                        sighting.id, sighting.recording_id, sighting.original
                    ))
                    .strong(),
                );
                if sighting.stale_transcript == Some(true)
                    || sighting.stale_translation == Some(true)
                {
                    ui.label(RichText::new("[STALE]").color(palette.warn));
                }
                if sighting.original == FindingOriginal::Retained
                    && let Some(start_us) = sighting.start_us
                    && ui.small_button("Jump to DVR").clicked()
                {
                    jump_target = Some((sighting.recording_id.clone(), start_us));
                }
            });
            ui.label(format!(
                "Source: {} | basis: {}",
                sighting.source_revision, sighting.time_basis
            ));
        });
    }

    for link in &claim.evidence {
        ui.label(format!(
            "Evidence {} -> sighting {} ({:?} / {}, origin: {}): {}",
            link.id, link.sighting_id, link.kind, link.relation, link.origin, link.note
        ));
    }

    if let Some((rec_id, start_us)) = jump_target {
        model.jump_to_dvr_citation(&rec_id, start_us);
    }
}
