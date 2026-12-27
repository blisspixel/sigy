//! Read-only comparison of mentions. Shared wording cannot establish independence.
use crate::{
    state::{DesktopCommand, DesktopModel, PendingAction, WorkspaceTab},
    theme::DesktopPalette,
};
use eframe::egui::{self, RichText, Ui};
use sigy_client::{CrossSourceCorroborationReport as Report, NewsGeoOrigin};
use std::sync::Arc;
mod saved;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub term: String,
    pub hours: u32,
    pub city: Option<String>,
    pub country: Option<String>,
    pub generation: u64,
}

#[derive(Debug, Clone, Default)]
pub enum Results {
    #[default]
    Idle,
    Loading,
    Failed(String),
    Saved(Arc<[sigy_client::NewsFindingView]>),
    Detail(Arc<sigy_client::NewsFindingView>),
    Ready(Arc<Report>),
}

#[derive(Debug, Clone)]
pub struct Comparison {
    pub finding_name: String,
    pub open: bool,
    pub term: String,
    pub hours: u32,
    pub worldwide: bool,
    pub results: Results,
    generation: u64,
}

impl Default for Comparison {
    fn default() -> Self {
        Self {
            finding_name: String::new(),
            open: false,
            term: String::new(),
            hours: 24,
            worldwide: false,
            results: Results::Idle,
            generation: 0,
        }
    }
}

impl Comparison {
    pub(crate) fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.results = Results::Idle;
    }
    pub(crate) fn finish(&mut self, generation: u64, result: Result<Results, String>) {
        if self.generation == generation && matches!(self.results, Results::Loading) {
            self.results = match result {
                Ok(result) => result,
                Err(message) => Results::Failed(message),
            };
        }
    }
}

impl DesktopModel {
    pub fn compare_sources(&mut self) {
        let comparison = &mut self.signals.comparison;
        comparison.reset();
        let term = comparison.term.trim();
        if term.is_empty() || term.len() > 200 || term.chars().any(char::is_control) {
            comparison.results = Results::Failed(
                "Enter a phrase of 1 to 200 UTF-8 bytes without control characters.".into(),
            );
            return;
        }
        let place = self
            .selected_place
            .as_ref()
            .filter(|_| !comparison.worldwide);
        let country = if comparison.worldwide {
            None
        } else {
            place
                .map(|p| p.country_code.clone())
                .or_else(|| self.selected_country.as_ref().map(|c| c.code.clone()))
        };
        comparison.results = Results::Loading;
        self.pending_commands
            .push(DesktopCommand::CompareSources(Query {
                generation: comparison.generation,
                term: term.into(),
                hours: comparison.hours,
                city: place.map(|p| p.name.clone()),
                country,
            }));
    }
}

pub(crate) fn controls(m: &mut DesktopModel, ui: &mut Ui, p: &DesktopPalette) {
    ui.separator();
    ui.label(RichText::new("Compare sources").size(18.0).strong());
    ui.label("Find a phrase in saved news and recorded speech.");
    let scoped = m.selected_place.is_some() || m.selected_country.is_some();
    let area = m.area_label().to_owned();
    let c = &mut m.signals.comparison;
    let field = ui.add(
        egui::TextEdit::singleline(&mut c.term)
            .hint_text("Name or phrase")
            .desired_width(f32::INFINITY)
            .margin(8),
    );
    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if field.changed() {
        c.reset();
    }
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        for (hours, label) in [
            (6, "6 hours"),
            (24, "1 day"),
            (72, "3 days"),
            (168, "7 days"),
        ] {
            if ui.selectable_value(&mut c.hours, hours, label).changed() {
                c.reset();
            }
        }
    });
    if scoped {
        ui.horizontal_wrapped(|ui| {
            for (flag, label) in [(false, area.as_str()), (true, "Worldwide")] {
                if ui.selectable_value(&mut c.worldwide, flag, label).changed() {
                    c.reset();
                }
            }
        });
    } else {
        ui.label("Worldwide search. Choose a country or city to narrow it.");
    }
    ui.add_space(10.0);
    let active = matches!(c.results, Results::Loading);
    if (ui
        .add_enabled(!active, crate::theme::primary("Compare mentions", p))
        .clicked()
        || enter)
        && !active
    {
        m.compare_sources();
    }
    if ui
        .add_enabled(!active, egui::Button::new("Saved findings"))
        .on_hover_text("Latest 50 across all places and monitors")
        .clicked()
    {
        m.read_news_findings(None);
    }
    ui.add_space(10.0);
    ui.label(
        RichText::new(
            "Local library only. No fetch or translation. Searches include stored translations.",
        )
        .color(p.text_muted),
    );
    ui.collapsing("What counts as a match?", |ui| {
        ui.label("News uses publication time or fetch time. Speech uses the recording start.");
        ui.label("A country filter excludes recordings without directory location data.");
        ui.label("Each side checks up to 1,000 candidates and returns at most 100 matches.");
    });
}

fn source_line(ui: &mut Ui, name: &str, observed_ms: i64, now: i64, p: &DesktopPalette) {
    let minutes = now.saturating_sub(observed_ms.div_euclid(1000)).max(0) / 60;
    let when = if minutes >= 1440 {
        format!("{}d", minutes / 1440)
    } else if minutes >= 60 {
        format!("{}h", minutes / 60)
    } else {
        format!("{minutes}m")
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(name).strong().size(16.0));
        ui.label(RichText::new(format!("{when} ago")).color(p.text_muted));
    });
}

fn excerpt(
    ui: &mut Ui,
    text: &str,
    term: &str,
    target: Option<&str>,
    revision: Option<i64>,
    p: &DesktopPalette,
) {
    if let (Some(target), Some(rev)) = (target, revision) {
        ui.label(
            RichText::new(format!("Translation   /   {target}   /   Revision {rev}")).color(p.warn),
        );
    }
    let folded = text.to_lowercase();
    let needle = term
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let Some(offset) = folded.find(&needle) else {
        ui.label(text);
        return;
    };
    let mut first = text.len();
    let mut end = 0;
    let mut pos = 0;
    for (i, ch) in text.char_indices() {
        let next = pos + ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if next > offset && pos < offset + needle.len() {
            first = first.min(i);
            end = i + ch.len_utf8();
        }
        pos = next;
    }
    if first >= end {
        ui.label(text);
        return;
    }
    let body = egui::TextFormat::simple(egui::FontId::proportional(15.0), p.text_primary);
    let mut job = egui::text::LayoutJob::default();
    job.append(&text[..first], 0.0, body.clone());
    job.append(
        &text[first..end],
        0.0,
        egui::TextFormat {
            background: p.accent,
            color: p.accent_text,
            ..body.clone()
        },
    );
    job.append(&text[end..], 0.0, body);
    ui.label(job);
}

fn articles(m: &mut DesktopModel, ui: &mut Ui, report: &Report, p: &DesktopPalette) {
    let now = m.utc_unix_seconds;
    let items = &report.news_matches;
    ui.label(
        RichText::new(format!("News   /   {}", items.len()))
            .strong()
            .size(18.0),
    );
    if items.is_empty() {
        ui.label("No matching articles in this sample.");
    }
    let mut groups = std::collections::HashMap::new();
    for item in items {
        let next = groups.len() + 1;
        let group = *groups.entry(&item.repetition_group).or_insert(next);
        let repeated = group != next;
        crate::theme::surface(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            source_line(ui, &item.source_name, item.observed_ms, now, p);
            excerpt(
                ui,
                &item.matched_excerpt,
                &report.term,
                item.translation_target.as_deref(),
                item.translation_revision,
                p,
            );
            ui.add_space(6.0);
            let location = match item.geo_origin {
                NewsGeoOrigin::TextInferred => "Inferred",
                NewsGeoOrigin::SourceDeclared => "Declared",
            };
            let kind = if repeated { "Repeat of group" } else { "Group" };
            ui.label(
                RichText::new(format!(
                    "{location}   {}    /    {kind} {group}",
                    item.country_code
                ))
                .color(if repeated { p.warn } else { p.text_muted }),
            );
            egui::CollapsingHeader::new("Source details")
                .id_salt((&item.source_id, &item.item_id, item.revision))
                .show(ui, |ui| {
                    ui.label(format!("Outlet   {}", item.source_id));
                    ui.label(format!(
                        "Article   {}   /   Revision {}",
                        item.item_id, item.revision
                    ));
                    if let Some(id) = &item.place_id {
                        ui.label(format!("Place   {id}"));
                    }
                    saved::link(m, ui, item, &report.term);
                    if ui.small_button("Copy reference").clicked() {
                        ui.ctx().copy_text(format!(
                            "{} / {} / revision {}",
                            item.source_id, item.item_id, item.revision
                        ));
                    }
                });
        });
        ui.add_space(6.0);
    }
}

fn recordings(m: &mut DesktopModel, ui: &mut Ui, report: &Report, p: &DesktopPalette) {
    let items = &report.audio_matches;
    ui.label(
        RichText::new(format!("Recorded speech   /   {}", items.len()))
            .strong()
            .size(18.0),
    );
    if items.is_empty() {
        ui.label("No matching cues in this sample.");
    }
    for item in items {
        crate::theme::surface(p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            source_line(
                ui,
                &item.source_name,
                item.observed_ms,
                m.utc_unix_seconds,
                p,
            );
            excerpt(
                ui,
                &item.matched_excerpt,
                &report.term,
                item.translation_target.as_deref(),
                item.translation_revision,
                p,
            );
            ui.add_space(6.0);
            if let (Ok(start_us), Ok(end_us)) =
                (u64::try_from(item.start_us), u64::try_from(item.end_us))
                && start_us < end_us
            {
                ui.label(
                    RichText::new(format!(
                        "{}   to   {}",
                        crate::timeline::timestamp(start_us),
                        crate::timeline::timestamp(end_us)
                    ))
                    .monospace()
                    .color(p.text_muted),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            m.active_listen.is_none(),
                            egui::Button::new("Play original..."),
                        )
                        .on_hover_text("Checks the local recording after confirmation.")
                        .clicked()
                    {
                        m.request_confirmation(PendingAction::PlayExcerpt {
                            recording_id: item.recording_id.clone(),
                            start_us,
                            end_us,
                        });
                    }
                    if ui.button("Open Reader").clicked() {
                        m.reader.transcript_id_input.clone_from(&item.transcript_id);
                        m.reader.revision_input = item.transcript_revision.to_string();
                        m.reader.target_input.clear();
                        m.queue_load_transcript();
                        m.select_tab(WorkspaceTab::Reader);
                    }
                });
            }
            ui.label(
                RichText::new(format!(
                    "{}   /   Revision {}   /   Cue {}",
                    item.transcript_id, item.transcript_revision, item.cue_ordinal
                ))
                .color(p.text_muted),
            );
        });
        ui.add_space(6.0);
    }
}

pub(crate) fn panel(m: &mut DesktopModel, ui: &mut Ui, p: &DesktopPalette) {
    ui.label(
        RichText::new("WORLD DESK    /    LOCAL LIBRARY")
            .strong()
            .color(p.text_muted),
    );
    ui.add_space(6.0);
    let report = match &m.signals.comparison.results {
        Results::Idle => {
            ui.heading("Compare news and recorded speech");
            ui.label("Choose a time window and search for the same name or phrase across sources.");
            return;
        }
        Results::Loading => {
            ui.spinner();
            ui.label("Searching saved material...");
            return;
        }
        Results::Failed(message) => {
            ui.colored_label(p.warn, message);
            return;
        }
        Results::Saved(rows) => {
            let rows = Arc::clone(rows);
            saved::list(m, ui, p, &rows);
            return;
        }
        Results::Detail(view) => {
            let view = Arc::clone(view);
            saved::detail(m, ui, p, &view);
            return;
        }
        Results::Ready(report) => Arc::clone(report),
    };
    let scope = report
        .place_filter
        .as_deref()
        .or(report.country_filter.as_deref())
        .unwrap_or("Worldwide");
    ui.label(RichText::new(&report.term).size(28.0).strong());
    ui.label(format!(
        "{scope}   /   Past {} hours   /   {} news groups   /   {} audio source revisions",
        report.window_hours, report.distinct_repetition_group_count, report.station_count
    ));
    ui.add_space(8.0);
    ui.label(
        RichText::new("Unresolved   /   Matching words do not establish independent agreement.")
            .color(p.warn),
    );
    ui.add_space(14.0);
    if ui.available_width() >= 620.0 {
        ui.columns(2, |cols| {
            articles(m, &mut cols[0], &report, p);
            recordings(m, &mut cols[1], &report, p);
        });
    } else {
        articles(m, ui, &report, p);
        recordings(m, ui, &report, p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{state::BackendEvent, theme::ThemeMode};
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/comparison.rs"
    ));
    fn render(m: &mut DesktopModel, width: f32) {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 1800.0),
                )),
                ..Default::default()
            },
            |ui| {
                let p = ThemeMode::Dark.resolve_palette(None);
                controls(m, ui, &p);
                panel(m, ui, &p);
            },
        );
        assert!(output.shapes.len() > 5);
        output.textures_delta.clear();
    }
    #[test]
    fn replay_freezes_the_inspected_finding_and_respects_stop_and_cancel()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut model = DesktopModel::new("test".into(), "library".into(), ThemeMode::Dark);
        let mut cue = finding(100_000).audio.ok_or("fixture cue")?;
        cue.stale_transcript = Some(true);
        let action = PendingAction::replay_finding(&cue).ok_or("retained cue")?;
        assert!(action.summary("").contains("nairobi-arts / morning-train"));
        assert!(action.summary("").contains("42.000000"));
        model.request_confirmation(action.clone());
        model.cancel_confirmation();
        model.confirm_pending_action();
        assert!(model.active_listen.is_none());
        assert_eq!(model.take_commands(), Vec::<DesktopCommand>::new());
        model.request_confirmation(action.clone());
        cue.id = "another".into();
        model.watch.finding = Some(cue.clone());
        model.confirm_pending_action();
        let commands = model.take_commands();
        let [
            DesktopCommand::PlayFinding {
                monitor,
                finding,
                listen_id,
            },
        ] = commands.as_slice()
        else {
            return Err("expected one finding request".into());
        };
        assert_eq!(monitor, "nairobi-arts");
        assert_eq!(finding, "morning-train");
        model.request_confirmation(action);
        model.confirm_pending_action();
        assert_eq!(model.take_commands(), Vec::<DesktopCommand>::new());
        model.request_confirmation(PendingAction::StopListen {
            listen_id: listen_id.clone(),
        });
        model.confirm_pending_action();
        assert_eq!(
            model.take_commands(),
            [DesktopCommand::StopListen {
                listen_id: listen_id.clone()
            }]
        );
        model.note_unsent_command(&commands[0]);
        assert!(model.active_listen.is_none());
        cue.original = sigy_client::FindingOriginal::Expired;
        assert!(PendingAction::replay_finding(&cue).is_none());
        cue.original = sigy_client::FindingOriginal::Retained;
        cue.end_us = cue.start_us;
        assert!(PendingAction::replay_finding(&cue).is_none());
        cue.end_us = None;
        assert!(PendingAction::replay_finding(&cue).is_none());
        Ok(())
    }

    #[test]
    fn review_preserves_both_ids_and_waits_for_confirmation()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut m = DesktopModel::new("test".into(), "library".into(), ThemeMode::Dark);
        let mut row = finding(100_000);
        let report = report(100_000);
        let item = &report.news_matches[0];
        assert!(saved::citation(&m, item, &report.term).is_none());
        m.watch.finding.clone_from(&row.audio);
        m.signals.comparison.finding_name = " opening-day ".into();
        let spec = saved::citation(&m, item, &report.term).ok_or("missing citation")?;
        assert_eq!(spec.audio_finding_id, row.audio_finding_id);
        assert_eq!(spec.item_revision, row.item_revision);
        assert_eq!(spec.finding_id, row.id);
        let action = PendingAction::News(crate::signals::Change::Cite(Box::new(spec)));
        assert!(action.summary("").contains("morning-train"));
        m.request_confirmation(action);
        assert_eq!(m.take_commands(), Vec::<DesktopCommand>::new());
        m.confirm_pending_action();
        assert!(matches!(
            &m.take_commands()[..],
            [DesktopCommand::ChangeNews(crate::signals::Change::Cite(_))]
        ));
        m.read_news_findings(None);
        let generation = m.signals.comparison.generation;
        m.apply_event(BackendEvent::Compared {
            generation,
            result: Ok(Results::Saved(vec![row.clone()].into())),
        });
        render(&mut m, 800.0);
        row.stale_item = true;
        if let Some(cue) = &mut row.audio {
            cue.stale_transcript = Some(true);
        }
        m.signals.comparison.results = Results::Detail(Arc::new(row));
        render(&mut m, 380.0);
        Ok(())
    }
    #[test]
    fn comparison_keeps_the_current_scope() -> Result<(), Box<dyn std::error::Error>> {
        let mut m = DesktopModel::new("test".into(), "library".into(), ThemeMode::Dark);
        render(&mut m, 380.0);
        m.compare_sources();
        assert!(matches!(m.signals.comparison.results, Results::Failed(_)));
        render(&mut m, 380.0);
        m.select_place(Some(sigy_service::discovery::places::resolve(
            "Nairobi", "KE",
        )?));
        m.take_commands();
        m.signals.comparison.term = " radio festival ".into();
        m.compare_sources();
        let cmds = m.take_commands();
        let [DesktopCommand::CompareSources(q)] = cmds.as_slice() else {
            return Err("expected compare".into());
        };
        assert_eq!(q.city.as_deref(), Some("Nairobi"));
        assert_eq!(q.country.as_deref(), Some("KE"));
        assert_eq!(q.term, "radio festival");
        render(&mut m, 860.0);
        m.compare_sources();
        m.apply_event(BackendEvent::Compared {
            generation: q.generation,
            result: Err("late".into()),
        });
        assert!(matches!(m.signals.comparison.results, Results::Loading));
        let generation = m.signals.comparison.generation;
        m.utc_unix_seconds = 100_000;
        m.apply_event(BackendEvent::Compared {
            generation,
            result: Ok(Results::Ready(Arc::new(report(m.utc_unix_seconds)))),
        });
        assert!(matches!(m.signals.comparison.results, Results::Ready(_)));
        render(&mut m, 860.0);
        render(&mut m, 380.0);
        m.take_commands();
        m.signals.comparison.worldwide = true;
        m.compare_sources();
        let cmds = m.take_commands();
        let [DesktopCommand::CompareSources(global)] = cmds.as_slice() else {
            return Err("expected global".into());
        };
        assert!(global.country.is_none() && global.city.is_none());
        m.note_unsent_command(&cmds[0]);
        assert!(matches!(m.signals.comparison.results, Results::Failed(_)));
        m.compare_sources();
        let generation = m.signals.comparison.generation;
        m.select_country(None);
        m.apply_event(BackendEvent::Compared {
            generation,
            result: Ok(Results::Ready(Arc::new(report(0)))),
        });
        assert!(matches!(m.signals.comparison.results, Results::Idle));
        Ok(())
    }
}
