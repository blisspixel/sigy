//! Home workspace: first-run plain-language onboarding (Story 2) and read-only
//! "Since your last visit" publication summary card (`#88`).
//!
//! Every network, service-lifecycle, or library-creation action is gated behind an explicit
//! confirmation step; opening Home never touches SQLite directly or contacts the network.

use eframe::egui::{RichText, ScrollArea, Ui};

use crate::{
    state::{ConnectionState, DesktopCommand, DesktopModel, PendingAction, WorkspaceTab},
    theme::DesktopPalette,
};

/// Render the Home workspace (`0` shortcut): Story 2 onboarding checklist and `#88` changes feed.
pub fn render_home_workspace(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ScrollArea::vertical()
        .id_salt("home_workspace_scroll")
        .show(ui, |ui| {
            render_welcome(model, ui, palette);
            ui.add_space(18.0);
            ui.label(RichText::new("Your library").size(21.0).strong());
            ui.add_space(4.0);
            ui.columns(3, |columns| {
                for (column, (title, description, tab)) in columns.iter_mut().zip([
                    (
                        "World Desk",
                        "Explore news and radio by place",
                        WorkspaceTab::WorldDesk,
                    ),
                    (
                        "Radio DVR",
                        "Review recordings and gaps",
                        WorkspaceTab::RadioDvr,
                    ),
                    (
                        "Reader",
                        "Compare transcript passages",
                        WorkspaceTab::Reader,
                    ),
                ]) {
                    let mut text = eframe::egui::text::LayoutJob::default();
                    for (line, size, color) in [
                        (title, 18.0, palette.text_primary),
                        ("\n", 6.0, palette.text_muted),
                        (description, 13.5, palette.text_muted),
                    ] {
                        text.append(
                            line,
                            0.0,
                            eframe::egui::TextFormat::simple(
                                eframe::egui::FontId::proportional(size),
                                color,
                            ),
                        );
                    }
                    if column
                        .add(
                            eframe::egui::Button::new(text)
                                .wrap()
                                .corner_radius(12)
                                .min_size(eframe::egui::vec2(column.available_width(), 82.0)),
                        )
                        .clicked()
                    {
                        model.select_tab(tab);
                    }
                }
            });
            ui.add_space(16.0);
            if matches!(model.connection, ConnectionState::Connected { .. })
                || model.recent_changes.is_some()
            {
                render_since_last_visit_card(model, ui, palette);
            }
        });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NextStep {
    Create,
    Connect,
    Wait,
    Fetch,
    Browse,
}

fn next_step(model: &DesktopModel) -> NextStep {
    if !model.library_presence.is_present() {
        return NextStep::Create;
    }
    match model.connection {
        ConnectionState::Disconnected(_) => NextStep::Connect,
        ConnectionState::Connected { .. } if !model.stations_loading() => {
            if model
                .station_page
                .as_ref()
                .is_some_and(|page| page.entries.is_empty())
                && model.name_query.is_empty()
                && model.language_query.is_empty()
                && model.tag_query.is_empty()
                && !model.favorites_only
                && !model.healthy_only
                && model.selected_country.is_none()
                && model.selected_place.is_none()
                && model.station_cursor_history.is_empty()
            {
                NextStep::Fetch
            } else {
                NextStep::Browse
            }
        }
        _ => NextStep::Wait,
    }
}

fn welcome_copy(step: NextStep) -> (&'static str, &'static str, &'static str, &'static str) {
    match step {
        NextStep::Create => (
            "01   /   LOCAL SETUP",
            "Welcome to Sigy",
            "Create a private library on this computer for stations, recordings and transcripts.",
            "Create library...",
        ),
        NextStep::Connect => (
            "02   /   LOCAL SETUP",
            "Open your library",
            "Start the local service to browse your stations and recordings.",
            "Start local service...",
        ),
        NextStep::Wait => (
            "LOCAL LIBRARY",
            "Opening your library",
            "Waiting for the local service. You can check its status in System.",
            "View system",
        ),
        NextStep::Fetch => (
            "03   /   WORLD DESK",
            "Start with a place",
            "Explore a city, add a news feed or fetch stations from the public directory.",
            "Fetch stations...",
        ),
        NextStep::Browse => (
            "LOCAL LIBRARY",
            "Explore a place",
            "Choose a place to read local news, find radio stations or search saved transcripts.",
            "Open World Desk",
        ),
    }
}

fn render_welcome(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    use eframe::egui;
    let step = next_step(model);
    let (caption, heading, body, action) = welcome_copy(step);
    ui.add_space(10.0);
    egui::Frame::NONE
        .fill(palette.panel_bg)
        .inner_margin(32)
        .corner_radius(18)
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_min_width(width);
            let start = ui.cursor().min;
            let wide = width > 650.0;
            if wide {
                ui.set_width(width * 0.56);
            }
            ui.label(RichText::new(caption).size(12.0).color(palette.accent));
            ui.add_space(7.0);
            ui.label(RichText::new(heading).size(34.0).strong());
            ui.label(RichText::new(body).size(16.0).color(palette.text_muted));
            if step == NextStep::Create || step == NextStep::Connect {
                ui.label(
                    RichText::new(&model.data_dir_display)
                        .size(13.0)
                        .monospace(),
                );
            }
            ui.add_space(10.0);
            if step == NextStep::Fetch
                && ui
                    .add(crate::theme::primary("Open World Desk", palette))
                    .clicked()
            {
                model.select_tab(WorkspaceTab::WorldDesk);
            }
            if ui.add(crate::theme::primary(action, palette)).clicked() {
                match step {
                    NextStep::Create => model.request_confirmation(PendingAction::InitLibrary),
                    NextStep::Connect => model.request_confirmation(PendingAction::StartService),
                    NextStep::Wait => model.select_tab(WorkspaceTab::SystemStatus),
                    NextStep::Fetch => model.request_confirmation(PendingAction::RefreshDirectory),
                    NextStep::Browse => model.select_tab(WorkspaceTab::WorldDesk),
                }
            }
            ui.label(
                RichText::new("You confirm before Sigy fetches, plays or records a station.")
                    .size(13.0)
                    .color(palette.text_muted),
            );
            if wide {
                let center = start + egui::vec2(width * 0.79, 110.0);
                for n in -36_i16..=36 {
                    let t = f32::from(n) / 36.0;
                    let h = (1.0 - t * t)
                        * (12.0
                            + 55.0 * (t * 8.0 + 0.9).cos().powi(2)
                            + 22.0 * (t * 23.0).sin().abs());
                    ui.painter().vline(
                        center.x + t * width * 0.19,
                        center.y - h..=center.y + h,
                        (
                            width * 0.003,
                            palette.accent.gamma_multiply(1.0 - t.abs() * 0.8),
                        ),
                    );
                }
            }
            ui.set_width(width);
            if let Some(refresh) = &model.last_refresh {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "Last directory fetch {}: {} ({} accepted, {} skipped)",
                        refresh.id, refresh.state, refresh.accepted, refresh.skipped
                    ))
                    .size(12.5)
                    .color(palette.text_muted),
                );
            }
        });
}

fn render_since_last_visit_card(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    let unseen = model.unseen_changes_count();
    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Recent activity").strong().size(18.0));
            let (badge, color) = if model.recent_changes.is_none()
                || !matches!(model.connection, ConnectionState::Connected { .. })
            {
                ("Awaiting data".to_owned(), palette.text_muted)
            } else if unseen > 0 {
                (format!("{unseen} unseen"), palette.accent)
            } else {
                ("Up to date".to_owned(), palette.ok)
            };
            ui.label(RichText::new(badge).strong().color(color));
            if ui.small_button("Reload Changes").clicked() {
                model.pending_commands.push(DesktopCommand::RefreshChanges);
            }
            if unseen > 0 && ui.small_button("Mark seen").clicked() {
                model.mark_changes_seen();
            }
        });

        let Some(page) = &model.recent_changes else {
            ui.label(
                RichText::new("Connect to the local service to see recent activity.")
                    .color(palette.text_muted),
            );
            return;
        };

        if page.entries.is_empty() {
            ui.label(
                RichText::new(
                    "Your recordings and analysis will appear here as they are published.",
                )
                .color(palette.text_muted),
            );
            return;
        }

        let kinds = page
            .counts_by_kind
            .iter()
            .map(|(kind, count)| format!("{kind}={count}"))
            .collect::<Vec<_>>()
            .join(", ");
        let trunc_note = if page.truncated {
            " | truncated window"
        } else {
            ""
        };
        ui.label(
            RichText::new(format!(
                "Epoch {} | {} entries ({kinds}){trunc_note}",
                page.log_epoch,
                page.entries.len()
            ))
            .size(12.5)
            .color(palette.text_muted),
        );
        ui.add_space(4.0);
        for entry in page.entries.iter().rev().take(12) {
            let rev = if entry.revision.is_empty() {
                String::new()
            } else {
                format!(" rev={}", entry.revision)
            };
            ui.label(
                RichText::new(format!(
                    "#{} {} {}{} ({})",
                    entry.seq,
                    entry.kind.as_str(),
                    entry.entity_id,
                    rev,
                    entry.origin.as_str()
                ))
                .monospace()
                .size(12.5),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{state::LibraryPresence, theme::ThemeMode};
    #[test]
    fn setup_distinguishes_unavailable_empty_and_filtered_views() {
        let mut model = DesktopModel::new("setup".into(), "test".into(), ThemeMode::Dark);
        model.library_presence = LibraryPresence::Missing;
        assert_eq!(next_step(&model), NextStep::Create);
        model.library_presence = LibraryPresence::Present;
        assert_eq!(next_step(&model), NextStep::Wait);
        model.connection = ConnectionState::Disconnected("offline".into());
        assert_eq!(next_step(&model), NextStep::Connect);
        model.connection = ConnectionState::Connected {
            event_cursor: 0,
            event_epoch: None,
            service_pid: None,
            uptime_seconds: None,
        };
        model.station_page = Some(sigy_client::OrderedStationPage {
            entries: Vec::new(),
            favorite_ids: Vec::new(),
            next_after: None,
            missing_coordinates_count: None,
            catalog: sigy_service::discovery::ordered::DirectoryCatalog {
                namespace: "radio-browser".into(),
                revision: 1,
                comparison: "test".into(),
            },
        });
        assert_eq!(next_step(&model), NextStep::Fetch);
        model.favorites_only = true;
        assert_eq!(next_step(&model), NextStep::Browse);
        assert_eq!(model.take_commands(), Vec::new());
    }
}
