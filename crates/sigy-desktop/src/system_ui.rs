//! System, Multi-Client Coexistence, Preflight Doctor, Operation 47 Private Diagnostics,
//! Cross-Platform OS Service Lifecycle Unit Generator, and Release Update Contract UI.

use eframe::egui::{self, RichText, ScrollArea, Ui};
use sigy_client::{DoctorState, ServicePlatform};

use crate::{
    state::{DesktopCommand, DesktopModel},
    theme::DesktopPalette,
};

/// Render the System, Doctor, Diagnostics & OS Service Lifecycle tab.
pub fn render_system_workspace(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ScrollArea::vertical()
        .id_salt("system_workspace_scroll")
        .show(ui, |ui| {
            ui.heading("System health");
            ui.label(
                RichText::new(format!(
                    "Data directory: {} | Desktop client ID: {}",
                    model.data_dir_display, model.client_id
                ))
                .color(palette.text_muted),
            );
            ui.add_space(6.0);

            // Ambient status tray summary card (aligned with `sigy panel`)
            let summary_line = model.ambient_tray_summary();
            crate::theme::surface(palette).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Service summary").strong());
                    if ui.small_button("Copy Summary").clicked() {
                        ui.ctx().copy_text(summary_line.clone());
                        model.status_banner = Some("Copied ambient status summary.".into());
                    }
                });
                ui.label(
                    RichText::new(&summary_line)
                        .monospace()
                        .color(palette.accent),
                );
            });
            ui.add_space(8.0);

            render_service_and_doctor(model, ui, palette);
            ui.add_space(8.0);
            render_diagnostics_ring(model, ui, palette);
            ui.add_space(8.0);
            render_service_lifecycle_section(model, ui, palette);
            ui.add_space(8.0);
            render_release_contract_card(ui, palette);
        });
}

fn render_service_and_doctor(model: &DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    let Some(summary) = &model.workspace else {
        ui.label(
            RichText::new("Waiting for sigy-service workspace summary...").color(palette.warn),
        );
        return;
    };

    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Service & Multi-Client Coexistence").strong());
        ui.label(format!(
            "IPC v{} | Schema v{} | SQLite {} | Event cursor #{}",
            summary.protocol_version,
            summary.schema_version,
            summary.sqlite_version,
            summary.event_cursor
        ));
        ui.label(
            RichText::new(
                "Appearance: Light, Dark, HC Light, HC Dark, or System (on Linux with winit 0.30.13, System follows Dark; toggle anytime with T).",
            )
            .size(12.5)
            .color(palette.text_muted),
        );
        ui.label(format!(
            "Captures: {} active, {} scheduled, {} interrupted, {} terminal | Dispatch available: {}",
            summary.captures.active,
            summary.captures.scheduled,
            summary.captures.interrupted,
            summary.captures.terminal,
            summary.captures.dispatch_available
        ));
        ui.label(format!(
            "DVR quota: {} bytes | charged: {} bytes | reserved: {} bytes | retention: {} days",
            summary.dvr.quota_bytes,
            summary.dvr.charged_bytes,
            summary.dvr.reserved_bytes,
            summary.dvr.retention_days
        ));
    });

    ui.add_space(8.0);
    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Preflight Doctor Checks").strong());
        for check in &summary.doctor.checks {
            let (badge, color) = match check.state {
                DoctorState::Ok => ("OK", palette.ok),
                DoctorState::Attention => ("ATTENTION", palette.warn),
                DoctorState::Blocked => ("BLOCKED", palette.danger),
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("[{badge}]")).strong().color(color));
                ui.label(RichText::new(&check.name).strong());
                ui.label(&check.detail);
            });
        }
    });
}

fn render_diagnostics_ring(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Private Local Diagnostics Ring (Operation 47)").strong());
            if ui.small_button("Reload Tail").clicked() {
                model
                    .pending_commands
                    .push(DesktopCommand::RefreshDiagnostics { limit: 32 });
            }
        });
        let Some(diag) = &model.system.diagnostics else {
            ui.label(RichText::new("Diagnostics ring not loaded yet.").color(palette.text_muted));
            return;
        };
        ui.label(format!(
            "Files: {} | Bytes: {} / {} | Readable events: {} | Corrupt lines: {} | Dropped: {}",
            diag.status.files,
            diag.status.bytes,
            diag.status.max_bytes,
            diag.status.events_readable,
            diag.status.corrupt_lines,
            diag.status.dropped_events
        ));
        if let Some(fault) = &diag.status.fault {
            ui.label(RichText::new(format!("Ring fault: {fault}")).color(palette.danger));
        }
        if diag.events.is_empty() {
            ui.label(
                RichText::new("No recent diagnostic events to show.")
                    .size(12.5)
                    .color(palette.text_muted),
            );
        } else {
            for event in diag.events.iter().rev().take(12) {
                ui.label(
                    RichText::new(format!(
                        "#{} {:?}/{} -> {} {}",
                        event.seq,
                        event.component,
                        event.stage,
                        event.outcome,
                        event
                            .error_class
                            .as_deref()
                            .map_or_else(String::new, |e| format!("({e})"))
                    ))
                    .monospace()
                    .size(12.5),
                );
            }
        }
    });
}

fn render_service_lifecycle_section(
    model: &mut DesktopModel,
    ui: &mut Ui,
    palette: &DesktopPalette,
) {
    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("OS Service Lifecycle Unit Generator (Read-Only)").strong());
        ui.label(
            RichText::new(
                "Generates deterministic user-level launchd, systemd --user, or Windows Task Scheduler units with zero shell interpolation. Sigy never alters OS service managers silently.",
            )
            .size(12.5)
            .color(palette.text_muted),
        );
        ui.horizontal_wrapped(|ui| {
            for platform in [
                ServicePlatform::LinuxSystemdUser,
                ServicePlatform::MacosLaunchd,
                ServicePlatform::WindowsTaskScheduler,
            ] {
                if ui
                    .selectable_label(model.system.lifecycle_platform == platform, platform.label())
                    .clicked()
                {
                    model.system.lifecycle_platform = platform;
                    model.system.refresh_unit(&model.data_dir_display);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("sigy binary:");
            if ui
                .add(
                    egui::TextEdit::singleline(&mut model.system.lifecycle_executable)
                        .desired_width(340.0),
                )
                .changed()
            {
                model.system.refresh_unit(&model.data_dir_display);
            }
        });

        if let Some(unit) = model.system.rendered_unit.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Unit: {} | Suggested path: {}",
                        unit.unit_name, unit.install_hint_path
                    ))
                    .monospace()
                    .size(12.5)
                    .color(palette.accent),
                );
                if ui.small_button("Copy Unit").clicked() {
                    ui.ctx().copy_text(unit.content.clone());
                    model.status_banner = Some(format!("Copied {} unit content.", unit.unit_name));
                }
            });
            let mut preview = unit.content.clone();
            ui.add(
                egui::TextEdit::multiline(&mut preview)
                    .code_editor()
                    .desired_rows(10)
                    .desired_width(f32::INFINITY)
                    .interactive(false),
            );
            ui.label(RichText::new("Activation steps:").strong());
            for cmd in &unit.activation_commands {
                ui.label(RichText::new(cmd).monospace().size(12.5));
            }
            for note in &unit.notes {
                ui.label(
                    RichText::new(format!("- {note}"))
                        .size(12.0)
                        .color(palette.text_muted),
                );
            }
        } else {
            ui.label(
                RichText::new("Provide a valid non-empty executable path without control characters.")
                    .color(palette.danger),
            );
        }
    });
}

fn render_release_contract_card(ui: &mut Ui, palette: &DesktopPalette) {
    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new("Verified Release & Post-Quantum Update Contract").strong());
        ui.label(format!(
            "Sigy Desktop v{} | Signatures: sigy-release-sig-v1 (Ed25519 + ML-DSA-65/87 + SLH-DSA-SHA2-128s) | TLS: RFC 10024 X25519MLKEM768",
            env!("CARGO_PKG_VERSION")
        ));
        ui.label(
            RichText::new(
                "Zero automatic background phone-home checks. `sigy update --release --check` reports availability and does not verify signatures. `sigy update --release` checks the embedded roots before install.",
            )
            .size(12.5)
            .color(palette.text_muted),
        );
    });
}
