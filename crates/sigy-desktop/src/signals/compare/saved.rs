//! Review immutable news references and their optional monitor cues.
use super::{
    DesktopCommand, DesktopModel, DesktopPalette, PendingAction, Results, RichText, Ui,
    WorkspaceTab, egui, excerpt,
};
use sigy_client::{FindingOriginal, NewsCorroborationRef, NewsFindingSpec, NewsFindingView};

impl DesktopModel {
    pub fn read_news_findings(&mut self, selection: Option<(String, String)>) {
        let c = &mut self.signals.comparison;
        c.reset();
        c.results = Results::Loading;
        self.pending_commands.push(DesktopCommand::ReadFindings {
            generation: c.generation,
            selection,
        });
    }
}

pub(super) fn citation(
    m: &DesktopModel,
    item: &NewsCorroborationRef,
    term: &str,
) -> Option<NewsFindingSpec> {
    let audio = m.watch.finding.as_ref()?;
    let id = m.signals.comparison.finding_name.trim();
    if id.is_empty() {
        return None;
    }
    Some(NewsFindingSpec {
        monitor_id: audio.monitor_id.clone(),
        audio_finding_id: Some(audio.id.clone()),
        finding_id: id.into(),
        source_id: item.source_id.clone(),
        item_id: item.item_id.clone(),
        item_revision: item.revision,
        translation_target: item.translation_target.clone(),
        translation_revision: item.translation_revision,
        matched_term: term.to_owned(),
    })
}

pub(super) fn link(m: &mut DesktopModel, ui: &mut Ui, item: &NewsCorroborationRef, term: &str) {
    ui.separator();
    let Some(audio) = &m.watch.finding else {
        ui.label("Load a saved audio finding in Watch to link a passage.");
        return;
    };
    ui.label(format!(
        "From Watch   /   {}   /   {}",
        audio.monitor_id, audio.id
    ));
    ui.label(&audio.original_script);
    if let Some(text) = &audio.english {
        ui.label(text);
    }
    ui.label("Both passages must match the same monitor term.");
    ui.add(
        egui::TextEdit::singleline(&mut m.signals.comparison.finding_name)
            .hint_text("New finding ID")
            .char_limit(128),
    );
    let spec = citation(m, item, term);
    if ui
        .add_enabled(spec.is_some(), egui::Button::new("Review link..."))
        .clicked()
        && let Some(spec) = spec
    {
        m.request_confirmation(PendingAction::News(crate::signals::Change::Cite(Box::new(
            spec,
        ))));
    }
}

fn article(ui: &mut Ui, p: &DesktopPalette, row: &NewsFindingView) {
    ui.label(
        RichText::new(format!("{}   /   {}", row.monitor_id, row.id))
            .strong()
            .size(18.0),
    );
    ui.label(format!(
        "{}   /   {}   /   Revision {}",
        row.source_id, row.item_id, row.item_revision
    ));
    excerpt(
        ui,
        &row.excerpt,
        &row.matched_term,
        row.translation_target.as_deref(),
        row.translation_revision,
        p,
    );
    if row.stale_item || row.stale_translation {
        ui.colored_label(p.warn, "A newer article or translation is available.");
    }
    if let (Some(id), Some(version)) = (&row.audio_finding_id, row.audio_monitor_version) {
        ui.label(
            RichText::new(format!(
                "Audio finding   {id}   /   Monitor version {version}"
            ))
            .color(p.text_muted),
        );
    }
}

pub(super) fn list(
    m: &mut DesktopModel,
    ui: &mut Ui,
    p: &DesktopPalette,
    rows: &[NewsFindingView],
) {
    ui.heading("Saved findings");
    ui.label("Latest 50 news findings across all monitors and places.");
    if rows.is_empty() {
        ui.label("No news findings saved. Open Source details on an article to link a finding from Watch.");
    }
    for row in rows {
        ui.add_space(8.0);
        crate::theme::surface(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            article(ui, p, row);
            if ui.button("Review finding").clicked() {
                m.read_news_findings(Some((row.monitor_id.clone(), row.id.clone())));
            }
        });
    }
}

pub(super) fn detail(m: &mut DesktopModel, ui: &mut Ui, p: &DesktopPalette, row: &NewsFindingView) {
    if ui.button("All saved findings").clicked() {
        m.read_news_findings(None);
    }
    ui.add_space(12.0);
    ui.label(RichText::new(&row.matched_term).strong().size(28.0));
    ui.colored_label(
        p.warn,
        "Unresolved   /   A shared term does not establish independent agreement.",
    );
    ui.add_space(12.0);
    crate::theme::surface(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        article(ui, p, row);
    });
    ui.add_space(10.0);
    let Some(audio) = &row.audio else {
        ui.label("No linked recording.");
        return;
    };
    crate::theme::surface(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Recorded speech").strong().size(18.0));
        ui.label(format!(
            "{}   /   {}   /   Revision {}   /   Cue {}",
            audio.recording_id, audio.transcript_id, audio.transcript_revision, audio.cue_ordinal
        ));
        excerpt(ui, &audio.original_script, &row.matched_term, None, None, p);
        if let Some(text) = &audio.english {
            ui.add_space(8.0);
            excerpt(
                ui,
                text,
                &row.matched_term,
                audio.translation_target.as_deref(),
                Some(audio.translation_revision),
                p,
            );
        }
        if audio.stale_transcript == Some(true) || audio.stale_translation == Some(true) {
            ui.colored_label(p.warn, "A newer transcript or translation is available.");
        }
        ui.add_space(10.0);
        if let (FindingOriginal::Retained, Some(start_us), Some(end_us)) =
            (audio.original, audio.start_us, audio.end_us)
            && start_us < end_us
        {
            ui.label(format!(
                "{}   to   {}",
                crate::timeline::timestamp(start_us),
                crate::timeline::timestamp(end_us)
            ));
            if ui
                .add_enabled(
                    m.active_listen.is_none(),
                    crate::theme::primary("Play original...", p),
                )
                .clicked()
            {
                m.request_confirmation(PendingAction::PlayExcerpt {
                    recording_id: audio.recording_id.clone(),
                    start_us,
                    end_us,
                });
            }
        } else {
            ui.label("Original audio unavailable at citation time.");
        }
        if ui.button("Open Reader").clicked() {
            m.reader
                .transcript_id_input
                .clone_from(&audio.transcript_id);
            m.reader.revision_input = audio.transcript_revision.to_string();
            m.reader.target_input.clear();
            m.queue_load_transcript();
            m.select_tab(WorkspaceTab::Reader);
        }
    });
}
