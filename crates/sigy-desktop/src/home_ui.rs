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
            ui.heading("Welcome to Sigy");
            ui.label(
                RichText::new(
                    "Local-first radio listening, DVR recording, and evidence workstation. Nothing contacts remote servers or spends money unless you confirm it.",
                )
                .color(palette.text_muted),
            );
            ui.add_space(10.0);

            render_onboarding_checklist(model, ui, palette);
            ui.add_space(10.0);
            render_since_last_visit_card(model, ui, palette);
        });
}

fn render_onboarding_checklist(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    let connected = matches!(model.connection, ConnectionState::Connected { .. });
    let cached_count = model
        .workspace
        .as_ref()
        .and(model.station_page.as_ref())
        .map_or(0, |page| page.entries.len());

    ui.group(|ui| {
        ui.label(
            RichText::new("Getting Started Checklist")
                .strong()
                .size(14.0),
        );
        ui.add_space(4.0);

        // Step 1: Private local library (delegated cleanly to `sigy library init`).
        ui.horizontal_wrapped(|ui| {
            let library_ready = model.library_presence.is_present();
            let (badge, color) = if library_ready {
                ("[READY]", palette.ok)
            } else {
                ("[NEEDED]", palette.warn)
            };
            ui.label(RichText::new(badge).strong().color(color));
            ui.label(format!(
                "1. Private local library at {}",
                model.data_dir_display
            ));
            if !library_ready && ui.button("Initialize Library...").clicked() {
                model.request_confirmation(PendingAction::InitLibrary);
            }
        });

        // Step 2: Shared background service (`sigy service start`).
        ui.horizontal_wrapped(|ui| {
            let (badge, color, desc) = if connected {
                (
                    "[CONNECTED]",
                    palette.ok,
                    "2. Shared local sigy-service is running.",
                )
            } else {
                (
                    "[OFFLINE]",
                    palette.warn,
                    "2. Local background service is not running yet.",
                )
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
                ("[READY]", palette.ok)
            } else {
                ("[EMPTY]", palette.warn)
            };
            ui.label(RichText::new(badge).strong().color(color));
            ui.label(format!(
                "3. Station directory cache ({cached_count} station(s) in current view)"
            ));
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
                .size(11.5)
                .color(palette.text_muted),
            );
        }
    });
}

fn render_since_last_visit_card(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    let unseen = model.unseen_changes_count();
    ui.group(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Since Your Last Visit").strong().size(14.0));
            let (badge, color) = if unseen > 0 {
                (format!("{unseen} unseen"), palette.accent)
            } else {
                ("Up to date".to_owned(), palette.ok)
            };
            ui.label(RichText::new(format!("[{badge}]")).strong().color(color));
            if ui.small_button("Reload Changes").clicked() {
                model.pending_commands.push(DesktopCommand::RefreshChanges);
            }
            if unseen > 0 && ui.small_button("Mark seen").clicked() {
                model.mark_changes_seen();
            }
        });

        let Some(page) = &model.recent_changes else {
            ui.label(
                RichText::new(
                    "Connect to sigy-service to load identity-only publication activity across restarts.",
                )
                .color(palette.text_muted),
            );
            return;
        };

        if page.entries.is_empty() {
            ui.label(
                RichText::new("No durable publications recorded in this library epoch yet.")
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
            .size(11.5)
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
                .size(11.5),
            );
        }
    });
}
