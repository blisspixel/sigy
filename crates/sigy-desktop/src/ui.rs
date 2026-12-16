//! Native desktop workstation UI layout over `egui` (`eframe 0.38`).
//!
//! Renders Top Navigation, World Listening Desk (interactive globe + offline 257-territory
//! country picker + 2,639-place `GeoNames` radius search + station inspector), Radio DVR
//! Workstation (interactive multi-segment timeline + client-isolated playback transport +
//! Operation 37 PCM meter), System & Doctor overview, and keyboard shortcuts.

use eframe::egui::{self, CentralPanel, Key, Panel, RichText, ScrollArea, Ui};
use sigy_client::{DoctorState, PROTOCOL_VERSION};

use crate::{
    globe::show_globe,
    state::{ConnectionState, DesktopModel, WorkspaceTab},
    theme::{DesktopPalette, ThemeMode, apply_theme},
    timeline::{TimelineScene, micros_to_secs, show_pcm_meter, show_timeline},
};

/// Render one complete frame of the Sigy native desktop workstation.
pub fn render_ui(model: &mut DesktopModel, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let palette = apply_theme(&ctx, model.theme_mode);
    handle_shortcuts(model, &ctx);

    Panel::top("sigy_top_bar").show(ui, |ui| {
        render_top_bar(model, ui, &palette);
    });

    Panel::bottom("sigy_status_bar").show(ui, |ui| {
        render_status_bar(model, ui, &palette);
    });

    CentralPanel::default().show(ui, |ui| match model.tab {
        WorkspaceTab::WorldDesk => render_world_desk(model, ui, &palette),
        WorkspaceTab::RadioDvr => render_radio_dvr(model, ui, &palette),
        WorkspaceTab::SystemStatus => render_system_status(model, ui, &palette),
    });
}

fn handle_shortcuts(model: &mut DesktopModel, ctx: &egui::Context) {
    if ctx.egui_wants_keyboard_input() {
        return;
    }
    ctx.input(|input| {
        if input.key_pressed(Key::Num1) {
            model.tab = WorkspaceTab::WorldDesk;
        } else if input.key_pressed(Key::Num2) {
            model.tab = WorkspaceTab::RadioDvr;
        } else if input.key_pressed(Key::Num3) {
            model.tab = WorkspaceTab::SystemStatus;
        } else if input.key_pressed(Key::T) {
            model.theme_mode = model.theme_mode.next();
        } else if input.key_pressed(Key::M) && model.tab == WorkspaceTab::WorldDesk {
            model.camera.flat_map = !model.camera.flat_map;
        } else if input.key_pressed(Key::R) {
            model.queue_refresh_all();
        } else if input.key_pressed(Key::ArrowLeft) && model.tab == WorkspaceTab::WorldDesk {
            model.camera.pan(-15.0, 0.0);
        } else if input.key_pressed(Key::ArrowRight) && model.tab == WorkspaceTab::WorldDesk {
            model.camera.pan(15.0, 0.0);
        } else if input.key_pressed(Key::ArrowUp) && model.tab == WorkspaceTab::WorldDesk {
            model.camera.pan(0.0, 10.0);
        } else if input.key_pressed(Key::ArrowDown) && model.tab == WorkspaceTab::WorldDesk {
            model.camera.pan(0.0, -10.0);
        } else if input.key_pressed(Key::Space) && model.tab == WorkspaceTab::RadioDvr {
            model.pause_active_playback();
        } else if input.key_pressed(Key::OpenBracket) && model.tab == WorkspaceTab::RadioDvr {
            model.seek_relative_us(-10_000_000);
        } else if input.key_pressed(Key::CloseBracket) && model.tab == WorkspaceTab::RadioDvr {
            model.seek_relative_us(10_000_000);
        } else if input.key_pressed(Key::Escape) {
            model.last_error = None;
        }
    });
}

fn render_top_bar(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("SIGY")
                .strong()
                .size(16.0)
                .color(palette.accent),
        );
        ui.separator();
        for tab in [
            WorkspaceTab::WorldDesk,
            WorkspaceTab::RadioDvr,
            WorkspaceTab::SystemStatus,
        ] {
            if ui.selectable_label(model.tab == tab, tab.label()).clicked() {
                model.tab = tab;
            }
        }
        ui.separator();
        if ui.button("Refresh").clicked() {
            model.queue_refresh_all();
        }
        ui.separator();
        ui.label(RichText::new("Theme:").color(palette.text_muted));
        for mode in [
            ThemeMode::System,
            ThemeMode::Light,
            ThemeMode::Dark,
            ThemeMode::HighContrastLight,
            ThemeMode::HighContrastDark,
        ] {
            if ui
                .selectable_label(model.theme_mode == mode, mode.label())
                .clicked()
            {
                model.theme_mode = mode;
            }
        }
        ui.separator();
        let (conn_label, conn_color) = connection_badge(&model.connection, palette);
        ui.label(RichText::new(conn_label).strong().color(conn_color));
    });
}

fn connection_badge(state: &ConnectionState, palette: &DesktopPalette) -> (String, egui::Color32) {
    match state {
        ConnectionState::Connecting => ("Connecting...".into(), palette.warn),
        ConnectionState::Connected { event_cursor, .. } => (
            format!("IPC v{PROTOCOL_VERSION} | cursor #{event_cursor}"),
            palette.ok,
        ),
        ConnectionState::Resyncing => ("Resyncing snapshot...".into(), palette.warn),
        ConnectionState::ServiceStopping => ("Service stopping".into(), palette.warn),
        ConnectionState::Disconnected(_) => ("Service disconnected".into(), palette.danger),
    }
}

fn render_status_bar(model: &DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!("Client: {}", model.client_id))
                .monospace()
                .size(11.0)
                .color(palette.text_muted),
        );
        ui.separator();
        if let Some(error) = &model.last_error {
            ui.label(RichText::new(error).color(palette.danger));
        } else if let Some(banner) = &model.status_banner {
            ui.label(RichText::new(banner).color(palette.text_muted));
        }
        ui.separator();
        ui.label(
            RichText::new(
                "Keys: 1/2/3 Tabs | T Theme | M Map | R Refresh | Space Pause | [/] Seek",
            )
            .size(11.0)
            .color(palette.text_muted),
        );
    });
}

fn render_world_desk(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    Panel::left("world_filters")
        .default_size(270.0)
        .show(ui, |ui| {
            render_world_filters(model, ui, palette);
        });

    Panel::right("world_station_list")
        .default_size(320.0)
        .show(ui, |ui| {
            render_station_sidebar(model, ui, palette);
        });

    CentralPanel::default().show(ui, |ui| {
        render_world_map_center(model, ui, palette);
    });
}

fn render_world_filters(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ScrollArea::vertical().show(ui, |ui| {
        ui.heading("Discovery Filters");
        ui.label(
            RichText::new("Cache-only search; never contacts remote stations automatically.")
                .size(11.0)
                .color(palette.text_muted),
        );
        ui.add_space(6.0);

        ui.label("Station name");
        let name_changed = ui.text_edit_singleline(&mut model.name_query).changed();
        ui.label("Language / Tag");
        let lang_changed = ui.text_edit_singleline(&mut model.language_query).changed();
        let tag_changed = ui.text_edit_singleline(&mut model.tag_query).changed();

        let fav_changed = ui
            .checkbox(&mut model.favorites_only, "Favorites only")
            .changed();
        let healthy_changed = ui
            .checkbox(&mut model.healthy_only, "Healthy only")
            .changed();
        if name_changed || lang_changed || tag_changed || fav_changed || healthy_changed {
            model.queue_station_search();
        }

        ui.separator();
        ui.label(RichText::new("Offline Country (257 CLDR territories)").strong());
        if ui.text_edit_singleline(&mut model.country_query).changed() {
            model.refresh_offline_countries();
        }
        if let Some(selected) = model.selected_country.clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} ({})", selected.name, selected.code)).strong());
                if ui.small_button("Clear").clicked() {
                    model.select_country(None);
                }
            });
        }
        let countries: Vec<_> = model.country_matches.iter().take(6).cloned().collect();
        for country in countries {
            let label = format!("{} [{}]", country.name, country.code);
            let active = model
                .selected_country
                .as_ref()
                .is_some_and(|c| c.code == country.code);
            if ui.selectable_label(active, label).clicked() {
                model.select_country(Some(country));
            }
        }

        ui.separator();
        ui.label(RichText::new("Offline Place & Radius (2,639 GeoNames)").strong());
        if ui.text_edit_singleline(&mut model.place_query).changed() {
            model.refresh_offline_places();
        }
        if let Some(place) = model.selected_place.clone() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{}, {} ({} km)",
                        place.name, place.country_code, model.radius_km
                    ))
                    .strong(),
                );
                if ui.small_button("Clear").clicked() {
                    model.select_place(None);
                }
            });
            ui.horizontal(|ui| {
                for km in [50_u32, 150, 350, 750] {
                    if ui
                        .selectable_label(model.radius_km == km, format!("{km}km"))
                        .clicked()
                    {
                        model.radius_km = km;
                        model.queue_station_search();
                    }
                }
            });
        }
        let places: Vec<_> = model.place_matches.iter().take(6).cloned().collect();
        for place in places {
            let label = format!("{} ({})", place.name, place.country_code);
            let active = model
                .selected_place
                .as_ref()
                .is_some_and(|p| p.id == place.id);
            if ui.selectable_label(active, label).clicked() {
                model.select_place(Some(place));
            }
        }
    });
}

fn render_world_map_center(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    let pins = model.map_pins();
    let total = model
        .station_page
        .as_ref()
        .map_or(0, |page| page.entries.len());

    ui.horizontal_wrapped(|ui| {
        ui.heading("World Listening Desk");
        ui.separator();
        if ui
            .button(if model.camera.flat_map {
                "Switch to Globe"
            } else {
                "Switch to Flat Map"
            })
            .clicked()
        {
            model.camera.flat_map = !model.camera.flat_map;
        }
        for (label, lon, lat) in [
            ("Americas", -82.0, 22.0),
            ("Europe/Africa", 12.0, 25.0),
            ("Asia/Pacific", 105.0, 20.0),
        ] {
            if ui.small_button(label).clicked() {
                model.camera.focus(lon, lat);
            }
        }
    });

    ui.label(
        RichText::new(format!(
            "Center {:.0} deg lon, {:.0} deg lat | {} of {} cached stations mapped (approximate directory coordinates)",
            model.camera.center_lon,
            model.camera.center_lat,
            pins.len(),
            total
        ))
        .size(11.5)
        .color(palette.text_muted),
    );
    ui.add_space(6.0);

    if let Some(clicked_id) = show_globe(
        ui,
        &mut model.camera,
        model.utc_unix_seconds,
        &pins,
        palette,
    ) {
        model.selected_station_id = Some(clicked_id);
    }

    ui.add_space(8.0);
    if let Some(station) = model.selected_station().cloned() {
        ui.group(|ui| {
            ui.label(RichText::new(&station.name).strong().size(14.0));
            ui.label(format!(
                "Country: {} | Codec: {} ({} kbps) | HLS: {}",
                station.country, station.codec, station.bitrate_kbps, station.hls
            ));
            if !station.languages.is_empty() || !station.tags.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "Languages: {} | Tags: {}",
                        station.languages.join(", "),
                        station.tags.join(", ")
                    ))
                    .color(palette.text_muted),
                );
            }
            ui.label(
                RichText::new(format!("Origin: {}", station.stream_origin))
                    .monospace()
                    .size(11.0)
                    .color(palette.text_muted),
            );
        });
    } else {
        ui.label(
            RichText::new(
                "No cached stations match the current filters. Run `sigy radio refresh` or clear filters.",
            )
            .color(palette.text_muted),
        );
    }
}

fn render_station_sidebar(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.heading("Cached Stations");
    let Some(page) = model.station_page.clone() else {
        ui.label(RichText::new("Loading cached station directory...").color(palette.text_muted));
        return;
    };
    if let Some(missing) = page.missing_coordinates_count
        && missing > 0
    {
        ui.label(
            RichText::new(format!(
                "{missing} stations omitted from radius (no coordinates)"
            ))
            .size(11.0)
            .color(palette.warn),
        );
    }
    ScrollArea::vertical().show(ui, |ui| {
        for station in &page.entries {
            let selected = model.selected_station_id.as_deref() == Some(station.id.as_str());
            let fav_prefix = if page.favorite_ids.contains(&station.id) {
                "[*] "
            } else {
                ""
            };
            let title = format!("{fav_prefix}{} ({})", station.name, station.country);
            if ui.selectable_label(selected, title).clicked() {
                model.selected_station_id = Some(station.id.clone());
                if let (Some(lon), Some(lat)) = (station.longitude, station.latitude) {
                    model.camera.focus(lon, lat);
                }
            }
        }
    });
}

fn render_radio_dvr(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    Panel::left("dvr_recordings")
        .default_size(300.0)
        .show(ui, |ui| {
            ui.heading("Recordings");
            if ui.button("Reload Recordings").clicked() {
                model
                    .pending_commands
                    .push(crate::state::DesktopCommand::RefreshRecordings);
            }
            ui.separator();
            ScrollArea::vertical().show(ui, |ui| {
                let ids: Vec<_> = model
                    .recordings
                    .iter()
                    .map(|rec| {
                        (
                            rec.id.clone(),
                            rec.state.clone(),
                            rec.intervals.len(),
                            rec.gaps.len(),
                        )
                    })
                    .collect();
                if ids.is_empty() {
                    ui.label(
                        RichText::new(
                            "No recordings retained yet. Start one with `sigy record start`.",
                        )
                        .color(palette.text_muted),
                    );
                }
                for (id, state, segs, gaps) in ids {
                    let selected = model.selected_recording_id.as_deref() == Some(id.as_str());
                    let label = format!("{id} [{state}] ({segs} segs, {gaps} gaps)");
                    if ui.selectable_label(selected, label).clicked() {
                        model.selected_recording_id = Some(id);
                        model.range_start_us = None;
                        model.range_end_us = None;
                    }
                }
            });
        });

    CentralPanel::default().show(ui, |ui| {
        render_dvr_center(model, ui, palette);
    });
}

fn render_dvr_center(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.heading("Radio DVR Workstation");
    let Some(recording) = model.selected_recording().cloned() else {
        ui.label(
            RichText::new("Select a recording to inspect segments, gaps, and playback.")
                .color(palette.text_muted),
        );
        return;
    };

    let active_play = model.active_playback().cloned();
    let range = model.range_start_us.zip(model.range_end_us);
    let scene = TimelineScene::from_recording(&recording, active_play.as_ref(), range);

    ui.label(format!(
        "Recording {} | state: {} | source: {} | retention: {:?} | {} sealed segments, {} gaps, {} holds",
        recording.id,
        recording.state,
        recording.source_revision,
        recording.retention,
        recording.intervals.len(),
        recording.gaps.len(),
        recording.holds.len()
    ));
    ui.add_space(6.0);

    if let Some(seek_us) = show_timeline(ui, &scene, palette) {
        if active_play.is_some() {
            model.seek_active_playback(seek_us);
        } else {
            model.status_banner = Some(format!(
                "Selected {:.1}s on timeline; click Attach to open an isolated playback session.",
                micros_to_secs(seek_us)
            ));
        }
    }

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Legend:").strong());
        ui.label(RichText::new("Sealed").color(palette.dvr_sealed));
        ui.label(RichText::new("Held").color(palette.dvr_hold));
        ui.label(RichText::new("Gap (unreadable)").color(palette.dvr_gap));
        ui.label(RichText::new("Open Tail (not readable)").color(palette.dvr_open_tail));
    });

    ui.separator();
    ui.horizontal_wrapped(|ui| {
        if ui.button("Attach Session").clicked() {
            model.attach_selected_recording();
        }
        let has_session = active_play.is_some();
        if ui
            .add_enabled(has_session, egui::Button::new("Pause"))
            .clicked()
        {
            model.pause_active_playback();
        }
        if ui
            .add_enabled(has_session, egui::Button::new("-10s"))
            .clicked()
        {
            model.seek_relative_us(-10_000_000);
        }
        if ui
            .add_enabled(has_session, egui::Button::new("+10s"))
            .clicked()
        {
            model.seek_relative_us(10_000_000);
        }
        if ui
            .add_enabled(has_session, egui::Button::new("Park Live"))
            .clicked()
        {
            model.park_live_active_playback();
        }
        if ui
            .add_enabled(has_session, egui::Button::new("Detach"))
            .clicked()
        {
            model.detach_active_playback();
        }
    });

    ui.add_space(8.0);
    ui.label(
        RichText::new(if model.meter.active {
            format!(
                "Operation 37 PCM Activity ({} Hz, {} ch, peak {}/1000, clipped {})",
                model.meter.sample_rate_hz,
                model.meter.channels,
                model.meter.peak_milli,
                model.meter.clipped_samples
            )
        } else {
            "Operation 37 PCM Activity: IDLE / SILENT (zero fabricated motion)".into()
        })
        .strong(),
    );
    show_pcm_meter(ui, model.meter, palette);
    render_dvr_sessions(model, ui, palette);
}

fn render_dvr_sessions(model: &DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.add_space(8.0);
    ui.label(RichText::new("My Isolated Desktop Playback Sessions").strong());
    if model.playback_sessions.is_empty() {
        ui.label(
            RichText::new("No active playback sessions owned by this desktop client.")
                .color(palette.text_muted),
        );
    } else {
        for session in &model.playback_sessions {
            ui.label(format!(
                "{} -> {} [{}] @ {:.1}s (owner: {})",
                session.id,
                session.recording_id,
                session.state,
                micros_to_secs(session.playhead_us),
                session.client_id.as_deref().unwrap_or("unowned")
            ));
        }
    }
}

fn render_system_status(model: &DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ScrollArea::vertical().show(ui, |ui| {
        ui.heading("System, Multi-Client Coexistence & Doctor");
        ui.label(
            RichText::new(format!(
                "Data directory: {} | Desktop client ID: {} | Zero local SQLite handles",
                model.data_dir_display, model.client_id
            ))
            .color(palette.text_muted),
        );
        ui.add_space(8.0);

        let Some(summary) = &model.workspace else {
            ui.label(RichText::new("Waiting for sigy-service workspace summary...").color(palette.warn));
            return;
        };

        ui.group(|ui| {
            ui.label(RichText::new("Service & Coexistence").strong());
            ui.label(format!(
                "IPC v{} | Schema v{} | SQLite {} | Event cursor #{}",
                summary.protocol_version,
                summary.schema_version,
                summary.sqlite_version,
                summary.event_cursor
            ));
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
        ui.group(|ui| {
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
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, RawInput, Rect, pos2};

    #[test]
    fn headless_ui_renders_every_tab_and_theme_mode_without_display_server() {
        let ctx = Context::default();
        let mut model = DesktopModel::new(
            "desktop-headless-test".into(),
            "/tmp/sigy-headless".into(),
            ThemeMode::Light,
        );

        let theme_modes = [
            ThemeMode::System,
            ThemeMode::Light,
            ThemeMode::Dark,
            ThemeMode::HighContrastLight,
            ThemeMode::HighContrastDark,
        ];
        let tabs = [
            WorkspaceTab::WorldDesk,
            WorkspaceTab::RadioDvr,
            WorkspaceTab::SystemStatus,
        ];

        for mode in theme_modes {
            model.theme_mode = mode;
            for tab in tabs {
                model.tab = tab;
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 820.0))),
                    ..RawInput::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    render_ui(&mut model, ui);
                });
                assert_ne!(output.shapes.len(), 0);
                output.textures_delta.clear();
            }
        }
    }
}
