//! Multilingual Original/Target Reader, bounded Archive search, and Operation 46
//! cue-level revision comparison & dependency inspection workspace.

use eframe::egui::{self, CentralPanel, Panel, RichText, ScrollArea, Ui};
use sigy_client::{ArchiveFields, ArchiveMedia, ArchiveRevisions, CueDiffKind};

use crate::{state::DesktopModel, theme::DesktopPalette, timeline::micros_to_secs};

/// Render the Reader & Revision Diffs workstation tab.
pub fn render_reader_workspace(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    Panel::left("reader_controls")
        .default_size(310.0)
        .min_size(260.0)
        .max_size(400.0)
        .frame(crate::theme::surface(palette))
        .show(ui, |ui| {
            render_reader_sidebar(model, ui, palette);
        });

    CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
            left: 14,
            ..Default::default()
        }))
        .show(ui, |ui| {
            if model.reader.archive_page.is_some() && model.reader.transcript.is_some() {
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut model.reader.archive_first, false, "Transcript");
                    ui.selectable_value(&mut model.reader.archive_first, true, "Search results");
                });
                ui.add_space(8.0);
            }
            let results = model.reader.archive_page.is_some()
                && (model.reader.archive_first || model.reader.transcript.is_none());
            ScrollArea::vertical()
                .id_salt((
                    "reader_center_scroll",
                    results,
                    model.reader.archive_generation,
                ))
                .show(ui, |ui| {
                    if results {
                        render_archive_results(model, ui, palette);
                    } else {
                        render_parallel_cues(model, ui, palette);
                    }
                    ui.add_space(10.0);
                    render_revision_diff_and_deps(model, ui, palette);
                });
        });
}

fn render_reader_sidebar(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ScrollArea::vertical()
        .id_salt("reader_sidebar_scroll")
        .show(ui, |ui| {
            ui.heading("Open a transcript");
            ui.label(
                RichText::new(
                    "Check machine wording against the original audio before quoting it.",
                )
                .size(12.0)
                .color(palette.text_muted),
            );
            ui.add_space(6.0);

            ui.label("Transcript or analysis ID");
            ui.text_edit_singleline(&mut model.reader.transcript_id_input);
            ui.horizontal_wrapped(|ui| {
                ui.label("Rev:");
                ui.add(
                    egui::TextEdit::singleline(&mut model.reader.revision_input)
                        .desired_width(60.0)
                        .hint_text("latest"),
                );
                ui.label("Target:");
                ui.add(
                    egui::TextEdit::singleline(&mut model.reader.target_input)
                        .desired_width(72.0)
                        .hint_text("en / fr-CA"),
                );
            });
            if ui.button("Open transcript").clicked() {
                model.queue_load_transcript();
            }

            ui.separator();
            render_archive_search_controls(model, ui);
            ui.separator();
            render_diff_controls(model, ui);
        });
}

fn render_archive_search_controls(model: &mut DesktopModel, ui: &mut Ui) {
    ui.heading("Search the archive");
    ui.label("Literal term");
    ui.text_edit_singleline(&mut model.reader.archive_term);
    ui.horizontal_wrapped(|ui| {
        ui.label("Lang:");
        ui.add(
            egui::TextEdit::singleline(&mut model.reader.archive_language)
                .desired_width(64.0)
                .hint_text("ar / fr"),
        );
        ui.label("Target:");
        ui.add(
            egui::TextEdit::singleline(&mut model.reader.archive_target)
                .desired_width(64.0)
                .hint_text("en"),
        );
    });
    ui.horizontal_wrapped(|ui| {
        for (fields, label) in [
            (ArchiveFields::Both, "Both"),
            (ArchiveFields::Original, "Original"),
            (ArchiveFields::English, "Target"),
        ] {
            if ui
                .selectable_label(model.reader.archive_fields == fields, label)
                .clicked()
            {
                model.reader.archive_fields = fields;
            }
        }
        ui.separator();
        for (rev, label) in [
            (ArchiveRevisions::Current, "Current"),
            (ArchiveRevisions::All, "All revs"),
        ] {
            if ui
                .selectable_label(model.reader.archive_revisions == rev, label)
                .clicked()
            {
                model.reader.archive_revisions = rev;
            }
        }
    });
    if ui.button("Search Archive").clicked() {
        model.queue_archive_search();
    }
}

fn render_diff_controls(model: &mut DesktopModel, ui: &mut Ui) {
    ui.heading("Compare revisions");
    ui.horizontal_wrapped(|ui| {
        ui.label("Left:");
        ui.add(egui::TextEdit::singleline(&mut model.reader.diff_left_input).desired_width(48.0));
        ui.label("Right:");
        ui.add(egui::TextEdit::singleline(&mut model.reader.diff_right_input).desired_width(48.0));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Base rev:");
        ui.add(
            egui::TextEdit::singleline(&mut model.reader.diff_transcript_rev_input)
                .desired_width(48.0)
                .hint_text("opt"),
        );
        ui.label("Target:");
        ui.add(
            egui::TextEdit::singleline(&mut model.reader.diff_target_input)
                .desired_width(56.0)
                .hint_text("opt"),
        );
    });
    ui.horizontal_wrapped(|ui| {
        if ui.button("Compare Revisions").clicked() {
            model.queue_compare_revisions();
        }
        if ui.button("Inspect Dependents").clicked() {
            model.queue_load_dependencies();
        }
    });
}

fn render_parallel_cues(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.label(RichText::new("READER").strong().color(palette.accent));
    let Some(transcript) = model.reader.transcript.clone() else {
        ui.label(
            RichText::new(
                "Search for a phrase in the archive or open a transcript by ID. Select a cue to review its recording.",
            )
            .color(palette.text_muted),
        );
        return;
    };

    let summary = &transcript.transcript;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&summary.id).size(23.0).strong());
        ui.label(
            RichText::new(format!(
                "Revision {}   /   {} cues",
                summary.revision, summary.cue_count
            ))
            .color(palette.text_muted),
        );
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("Recording   {}", summary.recording_id));
        ui.label(RichText::new(format!("Wording   {}", summary.wording)).color(palette.warn));
        ui.label(
            RichText::new(format!(
                "{}   /   {}   /   {}",
                summary.kind, summary.outcome, summary.profile
            ))
            .color(palette.text_muted),
        );
    });
    ui.add_space(6.0);
    let copy_page = ui
        .add_enabled(
            !transcript.cues.is_empty(),
            egui::Button::new("Copy original page as WebVTT"),
        )
        .on_hover_text("Clipboard history and sync may retain the original cues and timings.");
    if copy_page.clicked() {
        let cues = transcript
            .cues
            .iter()
            .map(|c| (c.ordinal, c.start_us, c.end_us, c.script.as_str()));
        match crate::captions::webvtt(cues) {
            Ok(content) => {
                ui.ctx().copy_text(content);
                model.status_banner = Some(format!(
                    "Copied {} original cues from this page. Save as a UTF-8 .vtt file for subtitle review.",
                    transcript.cues.len()
                ));
            }
            Err(message) => model.last_error = Some(message.into()),
        }
    }
    if let Some(stale_rev) = transcript.stale_translation_of {
        ui.label(
            RichText::new(format!(
                "Notice: newest translation belongs to older transcript revision {stale_rev}."
            ))
            .color(palette.warn),
        );
    }

    let translation = model.reader.translation.clone();
    if let Some(tr) = &translation {
        let stale_tag = if tr.stale == Some(true) {
            "   /   Earlier transcript"
        } else {
            ""
        };
        ui.label(
            RichText::new(format!(
                "Translation v{}   /   {}   /   {}   /   {} of {} cues translated{stale_tag}",
                tr.revision, tr.target, tr.profile, tr.translated_count, tr.cue_count
            ))
            .color(if tr.stale == Some(true) {
                palette.warn
            } else {
                palette.accent
            }),
        );
    }

    ui.add_space(4.0);
    render_cue_rows(model, &transcript, translation.as_ref(), ui, palette);
}

fn cue_actions(model: &mut DesktopModel, ui: &mut Ui, id: &str, start_us: u64, end_us: u64) {
    if ui
        .add_enabled(
            model.active_listen.is_none() && start_us < end_us,
            egui::Button::new("Play original...").small(),
        )
        .on_disabled_hover_text("Requires a positive duration and an idle player.")
        .clicked()
    {
        model.request_confirmation(crate::state::PendingAction::PlayExcerpt {
            recording_id: id.into(),
            start_us,
            end_us,
        });
    }
    if ui.small_button("Jump to DVR").clicked() {
        model.jump_to_dvr_citation(id, start_us);
    }
}

fn render_cue_rows(
    model: &mut DesktopModel,
    transcript: &sigy_client::TranscriptCuePage,
    translation: Option<&sigy_client::TranslationPage>,
    ui: &mut Ui,
    palette: &DesktopPalette,
) {
    let recording_id = &transcript.transcript.recording_id;
    if let Some(tr) = translation {
        for pair in &tr.pairs {
            crate::theme::surface(palette).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "#{:03} [{:.1}s - {:.1}s]",
                            pair.ordinal,
                            micros_to_secs(pair.start_us),
                            micros_to_secs(pair.end_us)
                        ))
                        .monospace()
                        .color(palette.text_muted),
                    );
                    cue_actions(model, ui, recording_id, pair.start_us, pair.end_us);
                });
                ui.add_space(6.0);
                ui.columns(2, |cols| {
                    cols[0].label(RichText::new("Original").strong().size(12.0));
                    cols[0].label(RichText::new(&pair.original).size(16.0));
                    cols[1].label(
                        RichText::new(format!("Target ({})", tr.target))
                            .strong()
                            .size(12.0),
                    );
                    if let Some(text) = &pair.english {
                        cols[1].label(RichText::new(text).size(16.0));
                    } else {
                        let reason = pair.reason.as_deref().unwrap_or("untranslated");
                        cols[1].label(
                            RichText::new(format!("[{}: {reason}]", pair.state))
                                .color(palette.warn),
                        );
                    }
                });
            });
        }
    } else {
        for cue in &transcript.cues {
            crate::theme::surface(palette).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "#{:03} [{:.1}s - {:.1}s]",
                            cue.ordinal,
                            micros_to_secs(cue.start_us),
                            micros_to_secs(cue.end_us)
                        ))
                        .monospace()
                        .color(palette.text_muted),
                    );
                    cue_actions(model, ui, recording_id, cue.start_us, cue.end_us);
                });
                ui.label(&cue.script);
            });
        }
    }
}

fn render_archive_results(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    let Some(page) = model.reader.archive_page.clone() else {
        return;
    };
    ui.separator();
    ui.heading(format!(
        "{}   /   {} matches in {} rows",
        page.query.term,
        page.hits.len(),
        page.rows_scanned
    ));
    if let Some(stopped) = page.stopped {
        ui.label(
            RichText::new(format!(
                "Search stopped at {stopped:?}. Narrow your query to see more relevant matches."
            ))
            .color(palette.warn),
        );
    }
    let mut open_transcript: Option<(String, i64)> = None;

    if page.hits.is_empty() {
        ui.label(
            "No matches in the rows searched. Try another spelling or check the language filters.",
        );
    }
    for hit in &page.hits {
        crate::theme::surface(palette).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let media_color = match hit.media {
                ArchiveMedia::Retained => palette.ok,
                ArchiveMedia::Released | ArchiveMedia::Expired => palette.warn,
                ArchiveMedia::Missing | ArchiveMedia::Unavailable => palette.danger,
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} rev {} cue #{} ({:.1}s)",
                        hit.transcript_id,
                        hit.transcript_revision,
                        hit.cue_ordinal,
                        micros_to_secs(hit.start_us)
                    ))
                    .strong(),
                );
                ui.label(RichText::new(format!("[{:?}]", hit.media)).color(media_color));
                if hit.stale_transcript || hit.stale_translation {
                    ui.label(RichText::new("[STALE]").color(palette.warn));
                }
                if ui.small_button("Open Reader").clicked() {
                    model.reader.target_input = hit.translation_target.clone().unwrap_or_default();
                    open_transcript = Some((hit.transcript_id.clone(), hit.transcript_revision));
                }
                if hit.media == ArchiveMedia::Retained {
                    cue_actions(model, ui, &hit.recording_id, hit.start_us, hit.end_us);
                }
            });
            ui.label(&hit.original);
            if let Some(translated) = &hit.english {
                let target = hit.translation_target.as_deref().unwrap_or("en");
                ui.label(
                    RichText::new(format!("[{target}] {translated}")).color(palette.text_muted),
                );
            }
        });
    }
    if let Some((id, rev)) = open_transcript {
        model.reader.transcript_id_input = id;
        model.reader.revision_input = rev.to_string();
        model.queue_load_transcript();
    }
}

fn render_revision_diff_and_deps(model: &DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    if let Some(diff) = &model.reader.comparison {
        ui.separator();
        ui.heading(format!(
            "Revision Comparison: {} ({} rev {} vs rev {})",
            diff.input_id, diff.scope, diff.left.revision, diff.right.revision
        ));
        ui.label(format!(
            "Changed cues: {} | Unchanged cues: {} | Truncated: {}",
            diff.changed_cues, diff.unchanged_cues, diff.truncated
        ));
        for cue in &diff.diffs {
            let (tag, color) = match cue.kind {
                CueDiffKind::Added => ("ADDED", palette.ok),
                CueDiffKind::Removed => ("REMOVED", palette.danger),
                CueDiffKind::Changed => ("CHANGED", palette.warn),
                CueDiffKind::Unchanged => ("SAME", palette.text_muted),
            };
            crate::theme::surface(palette).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("[{tag}]")).strong().color(color));
                    ui.label(format!("cue #{}", cue.ordinal));
                });
                if let Some(left) = &cue.left_text {
                    ui.label(RichText::new(format!("- {left}")).color(palette.danger));
                }
                if let Some(right) = &cue.right_text {
                    ui.label(RichText::new(format!("+ {right}")).color(palette.ok));
                }
            });
        }
    }

    if let Some(deps) = &model.reader.dependencies {
        ui.separator();
        let status = if deps.stale { "STALE" } else { "CURRENT" };
        ui.heading(format!(
            "Dependent Artifacts for {} rev {} (latest {}, {status})",
            deps.input_id, deps.transcript_revision, deps.latest_transcript_revision
        ));
        ui.label(format!(
            "Media: {:?} | Translations: {} | Findings: {} | Briefings: {} | Claims: {}",
            deps.media,
            deps.translations.len(),
            deps.findings.len(),
            deps.briefings.len(),
            deps.claims.len()
        ));
        for tr in &deps.translations {
            ui.label(format!(
                "Translation rev {} -> {} ({}) [{}]",
                tr.revision,
                tr.target,
                tr.profile,
                if tr.stale { "stale" } else { "current" }
            ));
        }
        for finding in &deps.findings {
            ui.label(format!(
                "Finding {}/{} cue #{} [{}]",
                finding.monitor_id,
                finding.finding_id,
                finding.cue_ordinal,
                if finding.stale_transcript {
                    "stale"
                } else {
                    "current"
                }
            ));
        }
        for claim in &deps.claims {
            ui.label(format!(
                "Claim {} sighting {} [{}]",
                claim.claim_id,
                claim.sighting_id,
                if claim.stale_transcript {
                    "stale"
                } else {
                    "current"
                }
            ));
        }
    }
}
