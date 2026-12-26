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
            render_actions(model, ui, palette);
            render_onboarding_checklist(model, ui, palette);
            ui.add_space(10.0);
            render_since_last_visit_card(model, ui, palette);
        });
}

fn render_actions(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.add_space(12.0);
    ui.label(RichText::new("What would you like to do?").size(28.0));
    ui.label(
        RichText::new("Browse offline. Confirm before fetching stations, listening or recording.")
            .color(palette.text_muted),
    );
    ui.add_space(10.0);
    ui.columns(3, |columns| {
        for (column, (title, subtitle, tab)) in columns.iter_mut().zip([
            (
                "Explore stations",
                "Browse the globe or find a city",
                WorkspaceTab::WorldDesk,
            ),
            (
                "Play a recording",
                "Review audio and gaps",
                WorkspaceTab::RadioDvr,
            ),
            (
                "Read a transcript",
                "Search and compare passages",
                WorkspaceTab::Reader,
            ),
        ]) {
            crate::theme::surface(palette).show(column, |ui| {
                ui.set_width(ui.available_width());
                if ui.add(crate::theme::primary(title, palette)).clicked() {
                    model.select_tab(tab);
                }
                ui.label(subtitle);
            });
        }
    });
    ui.add_space(12.0);
}

fn render_onboarding_checklist(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    let connected = matches!(model.connection, ConnectionState::Connected { .. });
    let cached_count = model
        .workspace
        .as_ref()
        .and(model.station_page.as_ref())
        .map_or(0, |page| page.entries.len());

    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Local setup").strong().size(18.0));
        ui.add_space(4.0);

        // Step 1: Private local library (delegated cleanly to `sigy library init`).
        ui.horizontal_wrapped(|ui| {
            let library_ready = model.library_presence.is_present();
            let (badge, color) = if library_ready {
                ("Ready", palette.ok)
            } else {
                ("Set up", palette.warn)
            };
            ui.label(RichText::new(badge).strong().color(color));
            ui.label(format!("Library {}", model.data_dir_display));
            if !library_ready && ui.button("Initialize Library...").clicked() {
                model.request_confirmation(PendingAction::InitLibrary);
            }
        });

        // Step 2: Shared background service (`sigy service start`).
        ui.horizontal_wrapped(|ui| {
            let (badge, color, desc) = if connected {
                ("Connected", palette.ok, "Local service is running.")
            } else {
                ("Offline", palette.warn, "Waiting for the local service.")
            };
            ui.label(RichText::new(badge).strong().color(color));
            ui.label(desc);
            if !connected
                && model.library_presence.is_present()
                && ui.button("Start Local Service...").clicked()
            {
                model.request_confirmation(PendingAction::StartService);
            }
        });

        // Step 3: Directory station cache.
        ui.horizontal_wrapped(|ui| {
            let (badge, color) = if cached_count > 0 {
                ("Ready", palette.ok)
            } else {
                ("Empty", palette.warn)
            };
            ui.label(RichText::new(badge).strong().color(color));
            ui.label(format!("Stations in this view: {cached_count}"));
            if connected && ui.button("Fetch Directory Page...").clicked() {
                model.request_confirmation(PendingAction::RefreshDirectory);
            }
            if cached_count > 0 && ui.button("Open World Desk (1)").clicked() {
                model.select_tab(WorkspaceTab::WorldDesk);
            }
        });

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
            let (badge, color) = if model.recent_changes.is_none() {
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
