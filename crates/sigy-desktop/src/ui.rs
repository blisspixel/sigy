//! Native desktop workstation UI layout over `egui` (`eframe 0.38`).
//!
//! Renders workspace navigation, World Listening Desk (interactive globe + offline 257-territory
//! country picker + 2,639-place `GeoNames` radius search + station inspector), Radio DVR
//! Workstation (interactive multi-segment timeline + client-isolated playback transport +
//! Operation 37 PCM meter), System & Doctor overview, and keyboard shortcuts.

use eframe::egui::{self, CentralPanel, Key, Panel, RichText, ScrollArea, Ui};
use sigy_client::{PROTOCOL_VERSION, Retention};

use crate::{
    globe::show_globe,
    home_ui::render_home_workspace,
    reader_ui::render_reader_workspace,
    state::{ConnectionState, DesktopModel, PendingAction, WorkspaceTab},
    system_ui::render_system_workspace,
    tasks_ui::render_tasks_workspace,
    theme::{ACCENTS, DesktopPalette, ThemeMode, apply_accent},
    timeline::{TimelineScene, micros_to_secs, show_pcm_meter, show_timeline},
    watch_ui::render_watch_workspace,
};

/// Render one complete frame of the Sigy native desktop workstation.
pub fn render_ui(model: &mut DesktopModel, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    if !ctx.text_edit_focused()
        && ctx.input(|i| i.key_pressed(Key::F10))
        && model.pending_confirmation.is_none()
    {
        model.display.toggle(&ctx);
        return;
    }
    if model.display.enabled() {
        crate::display::show(model, ui);
        return;
    }
    handle_shortcuts(model, &ctx);
    let palette = apply_accent(&ctx, model.theme_mode, model.accent);
    ui.set_style(ctx.global_style());

    let compact = ui.available_width() < 1120.0;
    Panel::left("navigation")
        .exact_size(if compact { 96.0 } else { 172.0 })
        .frame(egui::Frame::NONE.fill(palette.panel_bg).inner_margin(10))
        .show(ui, |ui| {
            ScrollArea::vertical().id_salt("workspaces").show(ui, |ui| {
                navigation(model, ui, &palette, compact);
            });
        });

    if let Some((id, station)) = model.active_listen.clone() {
        Panel::bottom("active_session").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("Audio player   /   {station}")).color(palette.accent),
                )
                .on_hover_text(&id);
                if ui.button("Stop session...").clicked() {
                    model.request_confirmation(PendingAction::StopListen { listen_id: id });
                }
            });
        });
    }
    if model.pending_confirmation.is_some() {
        Panel::top("sigy_confirm_bar").show(ui, |ui| {
            render_confirmation_bar(model, ui, &palette);
        });
    }

    if model.last_error.is_some() || model.status_banner.is_some() {
        Panel::bottom("sigy_status_bar")
            .frame(
                egui::Frame::NONE
                    .fill(palette.panel_bg)
                    .inner_margin(egui::Margin::symmetric(18, 6)),
            )
            .show(ui, |ui| {
                render_status_bar(model, ui, &palette);
            });
    }
    CentralPanel::default()
        .frame(egui::Frame::NONE.fill(palette.canvas_bg).inner_margin(12))
        .show(ui, |ui| match model.tab {
            WorkspaceTab::Home => render_home_workspace(model, ui, &palette),
            WorkspaceTab::WorldDesk => render_world_desk(model, ui, &palette),
            WorkspaceTab::RadioDvr => render_radio_dvr(model, ui, &palette),
            WorkspaceTab::Reader => render_reader_workspace(model, ui, &palette),
            WorkspaceTab::Watch => render_watch_workspace(model, ui, &palette),
            WorkspaceTab::Tasks => render_tasks_workspace(model, ui, &palette),
            WorkspaceTab::SystemStatus => render_system_workspace(model, ui, &palette),
        });

    if model.show_help {
        render_help_window(model, &ctx, &palette);
    }
}

fn render_confirmation_bar(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    let Some(action) = model.pending_confirmation.clone() else {
        return;
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("Confirm action:")
                .strong()
                .color(palette.warn),
        );
        ui.label(action.summary(&model.data_dir_display));
        if ui
            .button(RichText::new("Confirm").strong().color(palette.accent))
            .clicked()
        {
            model.confirm_pending_action();
        }
        if ui.button("Cancel (Esc)").clicked() {
            model.cancel_confirmation();
        }
    });
}

fn render_help_window(model: &mut DesktopModel, ctx: &egui::Context, palette: &DesktopPalette) {
    let mut open = model.show_help;
    egui::Window::new("Keyboard Shortcuts & Controls")
        .open(&mut open)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label(
                RichText::new(format!(
                    "Sigy Desktop operates strictly over sigy-client IPC v{PROTOCOL_VERSION} (zero SQLite handles)."
                ))
                .color(palette.text_muted),
            );
            ui.separator();
            for (keys, desc) in [
                ("0 - 6", "Switch workspaces (Home, World, DVR, Reader, Watch, Tasks, System)"),
                ("T", "Cycle theme (System, Light, Dark, HC Light, HC Dark)"),
                ("M", "Toggle orthographic globe vs flat day/night map (World Desk)"),
                ("F10", "Enter or leave the wall display. Space holds the tour, M changes projection."),
                ("J / K", "Select next or previous station on this page"),
                ("Arrow keys", "Pan globe/map center (World Desk)"),
                ("R", "Refresh workspace summary, stations, recordings, monitors, tasks, changes"),
                ("F", "Favorite or unfavorite the selected cached station (World Desk)"),
                (
                    "PageUp / PageDown",
                    "Previous or next cached station page (World Desk)",
                ),
                ("Space", "Pause isolated desktop playback session (Radio DVR)"),
                ("[ / ]", "Seek -10s / +10s within sealed retained intervals (Radio DVR)"),
                ("F1", "Toggle this keyboard shortcuts reference"),
                ("Esc", "Cancel staged confirmation, close help, or clear error banner"),
            ] {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(keys).monospace().strong().color(palette.accent));
                    ui.label(desc);
                });
            }
            ui.separator();
            ui.label(
                RichText::new(
                    "On Linux with winit 0.30.13, System appearance falls back cleanly to Dark; press T or pick Light/Dark from the Theme menu anytime. All station selection and library actions require confirmation before touching network, audio, or disk.",
                )
                .color(palette.text_muted),
            );
            if ui.button("Close").clicked() {
                model.show_help = false;
            }
        });
    if !open {
        model.show_help = false;
    }
}

fn switch_tab(model: &mut DesktopModel, ctx: &egui::Context, tab: WorkspaceTab) {
    model.select_tab(tab);
    if let Some(focused) = ctx.memory(egui::Memory::focused) {
        ctx.memory_mut(|mem| mem.surrender_focus(focused));
    }
}

fn handle_shortcuts(model: &mut DesktopModel, ctx: &egui::Context) {
    if ctx.text_edit_focused() {
        return;
    }
    let has_focus = ctx.memory(|mem| mem.focused().is_some());
    let map_visible = model.tab == WorkspaceTab::WorldDesk && !model.signals.comparison.open;
    let radio_visible = map_visible && !model.signals.news;
    let switched = ctx.input(|input| {
        if input.modifiers.ctrl
            || input.modifiers.alt
            || input.modifiers.mac_cmd
            || input.modifiers.command
        {
            return None;
        }
        if input.key_pressed(Key::Num0) {
            return Some(WorkspaceTab::Home);
        } else if input.key_pressed(Key::Num1) {
            return Some(WorkspaceTab::WorldDesk);
        } else if input.key_pressed(Key::Num2) {
            return Some(WorkspaceTab::RadioDvr);
        } else if input.key_pressed(Key::Num3) {
            return Some(WorkspaceTab::Reader);
        } else if input.key_pressed(Key::Num4) {
            return Some(WorkspaceTab::Watch);
        } else if input.key_pressed(Key::Num5) {
            return Some(WorkspaceTab::Tasks);
        } else if input.key_pressed(Key::Num6) {
            return Some(WorkspaceTab::SystemStatus);
        } else if input.key_pressed(Key::T) {
            model.theme_mode = model.theme_mode.next();
        } else if input.key_pressed(Key::M) && map_visible {
            model.camera.flat_map = !model.camera.flat_map;
        } else if input.key_pressed(Key::R) {
            model.queue_refresh_all();
        } else if input.key_pressed(Key::ArrowLeft) && map_visible {
            model.camera.pan(-15.0, 0.0);
        } else if input.key_pressed(Key::ArrowRight) && map_visible {
            model.camera.pan(15.0, 0.0);
        } else if input.key_pressed(Key::ArrowUp) && map_visible {
            model.camera.pan(0.0, 10.0);
        } else if input.key_pressed(Key::ArrowDown) && map_visible {
            model.camera.pan(0.0, -10.0);
        } else if (input.key_pressed(Key::J) || input.key_pressed(Key::K))
            && radio_visible
            && !model.stations_loading()
            && !model.show_help
            && model.pending_confirmation.is_none()
        {
            model.step_station(input.key_pressed(Key::J));
        } else if input.key_pressed(Key::F) && radio_visible {
            model.toggle_selected_favorite();
        } else if input.key_pressed(Key::PageDown) && radio_visible && !model.stations_loading() {
            model.next_station_page();
        } else if input.key_pressed(Key::PageUp) && radio_visible && !model.stations_loading() {
            model.prev_station_page();
        } else if input.key_pressed(Key::Space) && model.tab == WorkspaceTab::RadioDvr && !has_focus
        {
            model.pause_active_playback();
        } else if input.key_pressed(Key::OpenBracket) && model.tab == WorkspaceTab::RadioDvr {
            model.seek_relative_us(-10_000_000);
        } else if input.key_pressed(Key::CloseBracket) && model.tab == WorkspaceTab::RadioDvr {
            model.seek_relative_us(10_000_000);
        } else if input.key_pressed(Key::F1) {
            model.show_help = !model.show_help;
        } else if input.key_pressed(Key::Escape) {
            if model.pending_confirmation.is_some() {
                model.cancel_confirmation();
            } else if model.show_help {
                model.show_help = false;
            } else {
                model.last_error = None;
            }
        }
        None
    });
    if let Some(tab) = switched {
        switch_tab(model, ctx, tab);
    }
}

fn navigation(model: &mut DesktopModel, ui: &mut Ui, p: &DesktopPalette, compact: bool) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if !compact {
            ui.add_space(9.0);
        }
        let (r, _) = ui.allocate_exact_size(egui::vec2(26.0, 34.0), egui::Sense::hover());
        for (x, h) in [
            (-10.0, 4.0),
            (-5.0, 9.0),
            (0.0, 14.0),
            (5.0, 7.0),
            (10.0, 3.0),
        ] {
            let c = r.center() + egui::vec2(x, 0.0);
            ui.painter().vline(c.x, c.y - h..=c.y + h, (3.0, p.accent));
        }
        ui.label(
            RichText::new("Sigy")
                .size(if compact { 18.0 } else { 25.0 })
                .strong(),
        );
    });
    ui.add_space(16.0);
    for (i, (tab, name)) in WorkspaceTab::ALL
        .into_iter()
        .zip([
            "Home",
            "World Desk",
            "Radio DVR",
            "Reader",
            "Watch",
            "Tasks",
            "System",
        ])
        .enumerate()
    {
        if !compact && (i == 0 || i == 3) {
            if i == 3 {
                ui.add_space(14.0);
            }
            ui.label(
                RichText::new(if i == 0 {
                    "    EXPLORE"
                } else {
                    "    WORKSPACE"
                })
                .size(11.5)
                .color(p.text_muted),
            );
        }
        let active = model.tab == tab;
        let color = if active { p.accent } else { p.text_muted };
        let mut label = egui::text::LayoutJob::default();
        label.append(
            name,
            if compact { 0.0 } else { 31.0 },
            egui::TextFormat::simple(
                egui::FontId::proportional(if compact { 12.0 } else { 15.0 }),
                if active { p.text_primary } else { p.text_muted },
            ),
        );
        let response = ui
            .add(
                egui::Button::selectable(active, label)
                    .min_size(egui::vec2(ui.available_width(), 40.0))
                    .corner_radius(9),
            )
            .on_hover_text(format!("{}  ({i})", tab.label()));
        if !compact {
            draw_icon(
                ui.painter(),
                response.rect.left_center() + egui::vec2(20.0, 0.0),
                tab,
                color,
            );
        }
        if response.clicked() {
            switch_tab(model, ui.ctx(), tab);
        }
    }
    navigation_tools(model, ui, p);
}

fn navigation_tools(model: &mut DesktopModel, ui: &mut Ui, p: &DesktopPalette) {
    ui.add_space((ui.available_height() - 199.0).max(10.0));
    ui.separator();
    ui.add_enabled_ui(model.pending_confirmation.is_none(), |ui| {
        ui.menu_button("Display", |ui| {
            if ui.button("World display    F10").clicked() {
                model.display.toggle(ui.ctx());
                ui.close();
            }
            if ui.button("Relay simulation").clicked() {
                model.display.preview(ui.ctx());
                ui.close();
            }
        });
    });
    appearance_menu(model, ui, p);
    if ui
        .add(
            egui::Button::new("Refresh")
                .frame_when_inactive(false)
                .min_size(egui::vec2(ui.available_width(), 30.0)),
        )
        .on_hover_text("Reload local data (R)")
        .clicked()
    {
        model.queue_refresh_all();
    }
    if ui
        .add(
            egui::Button::new("Help")
                .frame_when_inactive(false)
                .min_size(egui::vec2(ui.available_width(), 30.0)),
        )
        .on_hover_text("Keyboard shortcuts (F1)")
        .clicked()
    {
        model.show_help = !model.show_help;
    }
    let (details, color) = connection_badge(&model.connection, p);
    let label = match model.connection {
        ConnectionState::Connected { .. } => "Connected",
        ConnectionState::Disconnected(_) => "Offline",
        _ => &details,
    };
    ui.label(RichText::new(label).size(12.0).color(color))
        .on_hover_text(format!("{}  /  {}", model.client_id, details));
}

fn draw_icon(painter: &egui::Painter, c: egui::Pos2, tab: WorkspaceTab, color: egui::Color32) {
    use egui::vec2;
    let stroke = egui::Stroke::new(1.65, color);
    let path = |points: &[(i8, i8)]| {
        painter.add(egui::Shape::line(
            points
                .iter()
                .map(|&(x, y)| c + vec2(f32::from(x), f32::from(y)))
                .collect(),
            stroke,
        ));
    };
    match tab {
        WorkspaceTab::Home => path(&[
            (-9, 0),
            (0, -8),
            (9, 0),
            (7, 0),
            (7, 8),
            (2, 8),
            (2, 2),
            (-2, 2),
            (-2, 8),
            (-7, 8),
            (-7, 0),
            (-9, 0),
        ]),
        WorkspaceTab::WorldDesk => {
            painter.circle_stroke(c, 9.0, stroke);
            painter.add(egui::Shape::ellipse_stroke(c, vec2(4.0, 9.0), stroke));
            path(&[(-9, 0), (9, 0)]);
        }
        WorkspaceTab::RadioDvr => {
            painter.circle_stroke(c, 9.0, stroke);
            painter.circle_filled(c, 4.0, color);
        }
        WorkspaceTab::Reader => {
            path(&[(-7, -8), (7, -8), (7, 8), (-7, 8), (-7, -8)]);
            for y in [-4, 0, 4] {
                path(&[(-4, y), (4, y)]);
            }
        }
        WorkspaceTab::Watch => {
            path(&[
                (-10, 0),
                (-6, 0),
                (-3, -7),
                (1, 7),
                (5, -3),
                (7, 0),
                (10, 0),
            ]);
        }
        WorkspaceTab::Tasks => {
            for y in [-4, 4] {
                path(&[(-9, y), (-7, y + 2), (-4, y - 2)]);
                path(&[(0, y), (9, y)]);
            }
        }
        WorkspaceTab::SystemStatus => {
            for (x, y) in [(-3_i8, -5), (4, 0), (-3, 5)] {
                path(&[(-9, y), (9, y)]);
                painter.circle_filled(c + vec2(f32::from(x), f32::from(y)), 2.5, color);
            }
        }
    }
}

fn appearance_menu(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.menu_button(
        if ui.available_width() < 105.0 {
            "Theme".into()
        } else {
            format!("Theme  {}", model.theme_mode.label())
        },
        |ui| {
            ui.label("Appearance");
            for mode in [
                ThemeMode::System,
                ThemeMode::Light,
                ThemeMode::Dark,
                ThemeMode::HighContrastLight,
                ThemeMode::HighContrastDark,
            ] {
                if ui
                    .selectable_value(&mut model.theme_mode, mode, mode.label())
                    .clicked()
                {
                    ui.close();
                }
            }
            ui.separator();
            if palette.high_contrast {
                ui.label("Fixed high contrast colors");
            } else {
                ui.label("Color palette");
                let base = model.theme_mode.resolve_palette(ui.ctx().system_theme());
                for accent in ACCENTS[3..]
                    .iter()
                    .chain(&ACCENTS[..3])
                    .chain(model.custom_accent.iter())
                {
                    let sample = accent.apply(base);
                    ui.horizontal(|ui| {
                        let (r, _) =
                            ui.allocate_exact_size(egui::vec2(51.0, 20.0), egui::Sense::hover());
                        for (index, color) in [
                            sample.accent,
                            sample.globe_coast_day,
                            sample.globe_ocean_day,
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            let c = r.left_center() + egui::vec2([8.0, 25.0, 42.0][index], 0.0);
                            ui.painter().circle_filled(c, 7.0, color);
                            ui.painter().circle_stroke(c, 7.0, (0.75, palette.border));
                        }
                        if ui
                            .selectable_value(&mut model.accent, *accent, accent.name)
                            .clicked()
                        {
                            ui.close();
                        }
                    });
                }
            }
            ui.separator();
            if ui
                .button("Save current appearance")
                .on_hover_text("Remember both settings, including launch overrides")
                .clicked()
            {
                model.save_appearance = Some(model.appearance());
                ui.close();
            }
        },
    );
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
        if let Some(error) = &model.last_error {
            ui.add(egui::Label::new(RichText::new(error).color(palette.danger)).truncate())
                .on_hover_text(error);
        } else if let Some(banner) = &model.status_banner {
            ui.add(egui::Label::new(banner).truncate())
                .on_hover_text(banner);
        }
    });
}

fn render_world_desk(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    Panel::right("world_directory")
        .default_size(322.0)
        .min_size(265.0)
        .max_size(390.0)
        .frame(crate::theme::surface(palette))
        .show(ui, |ui| {
            ScrollArea::vertical().id_salt("directory").show(ui, |ui| {
                crate::signals::location(model, ui, palette);
                if model.signals.comparison.open {
                    crate::signals::compare::controls(model, ui, palette);
                    return;
                }
                if model.signals.news {
                    crate::signals::sidebar(model, ui, palette);
                    return;
                }
                ui.add_space(6.0);
                if model.selected_place.is_some() {
                    ui.horizontal_wrapped(|ui| {
                        for km in [50_u32, 150, 350, 750] {
                            if ui
                                .selectable_value(&mut model.radius_km, km, format!("{km} km"))
                                .changed()
                            {
                                model.queue_station_search();
                            }
                        }
                    });
                }

                render_world_filters(model, ui);
                ui.separator();
                render_station_sidebar(model, ui, palette);
            });
        });
    CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
            left: 12,
            right: 12,
            top: 9,
            ..Default::default()
        }))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt(("map_and_inspector", model.signals.comparison.open))
                .show(ui, |ui| {
                    if model.signals.comparison.open {
                        crate::signals::compare::panel(model, ui, palette);
                    } else {
                        render_world_map_center(model, ui, palette);
                    }
                });
        });
}

fn render_world_filters(model: &mut DesktopModel, ui: &mut Ui) {
    let name_changed = ui
        .add(
            egui::TextEdit::singleline(&mut model.name_query)
                .hint_text("Search by station name")
                .desired_width(f32::INFINITY)
                .margin(8),
        )
        .changed();
    let filtered = !model.language_query.is_empty()
        || !model.tag_query.is_empty()
        || model.selected_country.is_some()
        || model.selected_place.is_some();
    ui.horizontal_wrapped(|ui| {
        let fav_changed = ui
            .checkbox(&mut model.favorites_only, "Favorites only")
            .changed();
        let healthy_changed = ui
            .checkbox(&mut model.healthy_only, "Healthy only")
            .changed();

        if name_changed || fav_changed || healthy_changed {
            model.queue_station_search();
        }
    });
    ui.horizontal_wrapped(|ui| {
        if (filtered || model.healthy_only || model.favorites_only || !model.name_query.is_empty())
            && ui.button("Clear all").clicked()
        {
            model.clear_station_filters();
        }
        if matches!(model.connection, ConnectionState::Connected { .. })
            && ui
                .button("Fetch stations...")
                .on_hover_text("Request a directory page over the network")
                .clicked()
        {
            model.request_confirmation(PendingAction::RefreshDirectory);
        }
    });
    egui::CollapsingHeader::new("Language and tags")
        .id_salt("more_filters")
        .show(ui, |ui| {
            ui.label("Language");
            let lang = ui.text_edit_singleline(&mut model.language_query).changed();
            ui.label("Tag");
            let tag = ui.text_edit_singleline(&mut model.tag_query).changed();
            if lang || tag {
                model.queue_station_search();
            }
        });
}

fn render_world_map_center(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    let pins = model.signal_pins();
    let total = if model.signals.news {
        model
            .signals
            .library
            .outlets
            .iter()
            .filter(|o| crate::signals::area_matches(model, &o.area))
            .count()
    } else {
        model
            .station_page
            .as_ref()
            .map_or(0, |page| page.entries.len())
    };

    let provenance = crate::globe::LayerProvenance::summarize(
        model.camera.surface,
        model.utc_unix_seconds,
        model.signals.news,
        &pins,
        total,
        model.latest_world_observed_ms(),
    );

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("World Desk").size(28.0).strong());
        ui.add_space(8.0);
        ui.selectable_value(&mut model.camera.flat_map, false, "Globe");
        ui.selectable_value(&mut model.camera.flat_map, true, "Map");
        ui.menu_button("Layers", |ui| {
            render_layers_menu(model, ui, palette, &provenance);
        });
        ui.menu_button("Rotate view", |ui| {
            for (label, lon, lat) in [
                ("Americas", -82.0, 22.0),
                ("Europe", 12.0, 49.0),
                ("Africa", 20.0, 3.0),
                ("Asia / Pacific", 105.0, 20.0),
            ] {
                if ui.button(label).clicked() {
                    model.camera.focus(lon, lat);
                    ui.close();
                }
            }
        });
    });
    ui.label(
        RichText::new(format!(
            "{}     /     {} of {total} mapped     /     {}     /     {}",
            provenance.utc_label,
            pins.len(),
            if model.signals.news {
                "Declared outlet coverage"
            } else {
                "Approximate station locations"
            },
            provenance.freshness.short_label(),
        ))
        .size(13.0)
        .color(palette.text_muted),
    );
    if let Some(clicked_id) = show_globe(
        ui,
        &mut model.camera,
        model.utc_unix_seconds,
        &pins,
        palette,
        model.signals.news,
    ) {
        if model.signals.news {
            model.signals.outlet = Some(clicked_id);
        } else {
            model.selected_station_id = Some(clicked_id);
        }
    }

    ui.add_space(8.0);
    if model.signals.news {
        crate::signals::articles(model, ui, palette);
    } else {
        render_selected_station(model, ui, palette);
    }
}

fn render_layers_menu(
    model: &mut DesktopModel,
    ui: &mut Ui,
    palette: &DesktopPalette,
    provenance: &crate::globe::LayerProvenance,
) {
    use crate::globe::{PinFreshness, Surface};
    ui.set_max_width(300.0);
    for (style, label) in [
        (Surface::Schematic, "Schematic"),
        (Surface::Land, "Land"),
        (Surface::Shaded, "Shaded land"),
    ] {
        if ui
            .selectable_value(&mut model.camera.surface, style, label)
            .clicked()
        {
            ui.close();
        }
    }
    ui.separator();
    ui.label(
        RichText::new(format!("Basemap: {}", provenance.basemap_source))
            .size(12.0)
            .color(palette.text_primary),
    );
    ui.label(
        RichText::new(provenance.basemap_status)
            .size(11.5)
            .color(palette.text_muted),
    );
    ui.label(
        RichText::new(format!(
            "Daylight ({}): {}",
            provenance.utc_label, provenance.terminator_note
        ))
        .size(11.5)
        .color(palette.text_muted),
    );
    ui.separator();
    ui.label(
        RichText::new(format!(
            "Records: {} of {} mapped ({})",
            provenance.mapped_count, provenance.total_count, provenance.feed_source
        ))
        .size(12.0)
        .color(palette.text_primary),
    );
    let freshness_color = match provenance.freshness {
        PinFreshness::Fresh => palette.ok,
        PinFreshness::Stale => palette.warn,
        PinFreshness::Unknown => palette.text_muted,
    };
    ui.label(
        RichText::new(format!(
            "Status: {}   /   {}",
            provenance.freshness.short_label(),
            provenance.observed_label
        ))
        .size(12.0)
        .color(freshness_color),
    );
    ui.label(
        RichText::new(format!(
            "Mapped breakdown: {} fresh, {} stale, {} unknown",
            provenance.fresh_count, provenance.stale_count, provenance.unknown_count
        ))
        .size(11.5)
        .color(palette.text_muted),
    );
}

fn render_selected_station(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    let Some(station) = model.selected_station().cloned() else {
        let message = if model
            .station_page
            .as_ref()
            .is_some_and(|page| page.entries.is_empty())
        {
            "No matches. Clear all filters or fetch stations to update the directory."
        } else if model.station_page.is_none() {
            "Loading cached station directory..."
        } else {
            "Select a cached station to inspect its identity, origin, and favorite state."
        };
        ui.label(RichText::new(message).color(palette.text_muted));
        return;
    };
    let is_fav = model
        .station_page
        .as_ref()
        .is_some_and(|page| page.favorite_ids.contains(&station.id));
    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.heading(&station.name);
            ui.label(
                RichText::new(format!(
                    "{}   /   {}   {} kbps",
                    station.country, station.codec, station.bitrate_kbps
                ))
                .color(palette.text_muted),
            );
            if ui
                .button(if is_fav { "Unfavorite" } else { "Favorite" })
                .clicked()
            {
                model.toggle_selected_favorite();
            }
        });
        render_station_controls(model, &station.id, &station.name, ui, palette);
        ui.horizontal_wrapped(|ui| {
            ui.menu_button("Source details", |ui| {
                ui.set_max_width(360.0);
                ui.label(format!("HLS: {}", station.hls));
                ui.label(&station.stream_origin);
                if ui.button("Copy UUID").clicked() {
                    ui.ctx().copy_text(station.id.clone());
                    model.status_banner = Some("Copied station UUID.".into());
                    ui.close();
                }
                if ui.button("Copy origin").clicked() {
                    ui.ctx().copy_text(station.stream_origin.clone());
                    model.status_banner = Some("Copied station origin.".into());
                    ui.close();
                }
            });
            for (label, values) in [("Languages", &station.languages), ("Tags", &station.tags)] {
                if !values.is_empty() {
                    ui.label(
                        RichText::new(format!("{label}: {}", values.join(", ")))
                            .size(12.5)
                            .color(palette.text_muted),
                    );
                }
            }
        });
    });
}

fn render_station_controls(
    model: &mut DesktopModel,
    station_id: &str,
    station_name: &str,
    ui: &mut Ui,
    palette: &DesktopPalette,
) {
    ui.horizontal_wrapped(|ui| {
        let play = ui
            .add_enabled(
                model.active_listen.is_none(),
                crate::theme::primary("     Play station...", palette)
                    .min_size(egui::vec2(142.0, 38.0))
                    .corner_radius(10),
            )
            .on_hover_text("Play on the system audio device using the local Sigy player.");
        let c = play.rect.left_center() + egui::vec2(21.0, 0.0);
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                c + egui::vec2(-4.0, -6.0),
                c + egui::vec2(6.0, 0.0),
                c + egui::vec2(-4.0, 6.0),
            ],
            palette.accent_text,
            egui::Stroke::NONE,
        ));
        if play.clicked() {
            model.request_confirmation(PendingAction::PlayStation {
                station_id: station_id.to_owned(),
                station_name: station_name.to_owned(),
            });
        }
        ui.separator();
        ui.label(
            RichText::new("Record for")
                .size(12.0)
                .color(palette.text_muted),
        );
        for (secs, label) in [(60_u64, "1m"), (600, "10m"), (1800, "30m")] {
            if ui
                .selectable_label(model.record_duration_seconds == secs, label)
                .clicked()
            {
                model.record_duration_seconds = secs;
            }
        }
        let mut keep = model.record_retention == Retention::Kept;
        if ui.checkbox(&mut keep, "Keep").changed() {
            model.record_retention = if keep {
                Retention::Kept
            } else {
                Retention::Temporary
            };
        }
        if ui
            .button(RichText::new("Record...").color(palette.text_primary))
            .clicked()
        {
            model.request_confirmation(PendingAction::StartRecording {
                station_id: station_id.to_owned(),
                station_name: station_name.to_owned(),
                duration_seconds: model.record_duration_seconds,
                retention: model.record_retention,
            });
        }
    });
}

fn render_station_sidebar(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    if model.stations_loading() {
        ui.label(RichText::new("Loading cached station directory...").color(palette.text_muted));
        return;
    }
    let Some(page) = model.station_page.clone() else {
        ui.label(RichText::new("Loading cached station directory...").color(palette.text_muted));
        return;
    };
    station_pager(model, ui, palette, &page);
    station_rows(model, ui, palette, &page);
}

fn station_pager(
    model: &mut DesktopModel,
    ui: &mut Ui,
    palette: &DesktopPalette,
    page: &sigy_client::OrderedStationPage,
) {
    if !model.station_cursor_history.is_empty() || page.next_after.is_some() {
        ui.horizontal_wrapped(|ui| {
            let has_prev = !model.station_cursor_history.is_empty();
            let has_next = page.next_after.is_some();
            if ui
                .add_enabled(has_prev, egui::Button::new("Prev").small())
                .clicked()
            {
                model.prev_station_page();
            }
            if ui
                .add_enabled(has_next, egui::Button::new("Next").small())
                .clicked()
            {
                model.next_station_page();
            }
            ui.label(
                RichText::new(format!(
                    "Page {} ({} shown)",
                    model.station_cursor_history.len().saturating_add(1),
                    page.entries.len()
                ))
                .size(12.0)
                .color(palette.text_muted),
            );
        });
    }
    if let Some(missing) = page.missing_coordinates_count
        && missing > 0
    {
        ui.label(
            RichText::new(format!(
                "{missing} stations omitted from radius (no coordinates)"
            ))
            .size(12.0)
            .color(palette.warn),
        );
    }
    if page.entries.is_empty() {
        ui.label("No stations in this view.");
    }
}

fn station_rows(
    model: &mut DesktopModel,
    ui: &mut Ui,
    palette: &DesktopPalette,
    page: &sigy_client::OrderedStationPage,
) {
    for station in &page.entries {
        let selected = model.selected_station_id.as_deref() == Some(station.id.as_str());

        let mut title = egui::text::LayoutJob::default();
        title.append(
            &station.name,
            47.0,
            egui::TextFormat::simple(egui::FontId::proportional(16.0), palette.text_primary),
        );
        let favorite = page.favorite_ids.contains(&station.id);
        title.append("\n", 0.0, egui::TextFormat::default());
        title.append(
            &format!(
                "{}   {} kbps{}",
                station.codec,
                station.bitrate_kbps,
                if favorite { "   /   Favorite" } else { "" }
            ),
            47.0,
            egui::TextFormat::simple(egui::FontId::proportional(12.5), palette.text_muted),
        );
        let response = ui.add(
            egui::Button::selectable(selected, title)
                .min_size(egui::vec2(ui.available_width(), 56.0))
                .corner_radius(10)
                .wrap(),
        );
        let center = response.rect.left_center() + egui::vec2(28.0, 0.0);
        let color = if selected {
            palette.accent
        } else if favorite {
            palette.warn
        } else {
            palette.text_muted
        };
        ui.painter().rect_filled(
            egui::Rect::from_center_size(center, egui::vec2(35.0, 35.0)),
            10.0,
            color.gamma_multiply(0.13),
        );
        ui.painter().text(
            center,
            egui::Align2::CENTER_CENTER,
            station.country.chars().take(2).collect::<String>(),
            egui::FontId::proportional(13.5),
            color,
        );
        if selected
            && ui.input(|i| i.key_pressed(Key::J) || i.key_pressed(Key::K))
            && !ui.ctx().text_edit_focused()
        {
            response.scroll_to_me(None);
        }
        if response.clicked() {
            model.selected_station_id = Some(station.id.clone());
            if let (Some(lon), Some(lat)) = (station.longitude, station.latitude) {
                model.camera.focus(lon, lat);
            }
        }
    }
}

fn render_radio_dvr(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    Panel::left("dvr_recordings")
        .default_size(300.0).min_size(260.0).max_size(400.0).frame(crate::theme::surface(palette))
        .show(ui, |ui| {
            ui.heading("Recordings");
            if ui.button("Refresh").clicked() {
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
                            "Choose a station in World Desk and select Record to start your first recording.",
                        )
                        .color(palette.text_muted),
                    );
                }
                if ids.is_empty()
                    && ui.add(crate::theme::primary("Find a station", palette)).clicked()
                {
                    model.select_tab(WorkspaceTab::WorldDesk);
                }
                for (id, state, segs, gaps) in ids {
                    let selected = model.selected_recording_id.as_deref() == Some(id.as_str());
                    let label = format!("{id}\n{state}    /    Segments  {segs}    /    Gaps  {gaps}");
                    if ui.selectable_label(selected, label).clicked() {
                        model.select_recording(Some(id));
                    }
                }
            });
        });

    CentralPanel::default()
        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
            left: 14,
            ..Default::default()
        }))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("dvr_details")
                .show(ui, |ui| {
                    render_dvr_center(model, ui, palette);
                });
        });
}

fn render_dvr_center(model: &mut DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    use crate::timeline::{TimelineSpanKind as Kind, timestamp};
    let Some(recording) = model.selected_recording().cloned() else {
        ui.heading("Radio DVR");
        ui.label("Select a recording to review its audio.");
        return;
    };
    let active = model.active_playback().cloned();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("RADIO DVR").color(palette.accent).strong());
        ui.label(format!(
            "{}   /   {:?} retention",
            recording.state, recording.retention
        ));
        if recording.state == "running"
            && ui
                .button(RichText::new("Stop recording...").color(palette.warn))
                .clicked()
        {
            model.request_confirmation(PendingAction::StopRecording {
                recording_id: recording.id.clone(),
            });
        }
    });
    ui.label(RichText::new(&recording.id).size(24.0).strong());
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!("Source   {}", recording.source_revision))
                .color(palette.text_muted),
        );
        if ui.small_button("Copy ID").clicked() {
            ui.ctx().copy_text(recording.id.clone());
            model.status_banner = Some("Recording ID copied.".into());
        }
    });
    ui.add_space(16.0);
    render_preview(model, ui, palette, &recording);
    if model.meter.active {
        show_pcm_meter(ui, model.meter, palette);
    }
    ui.add_space(12.0);
    ui.collapsing("Playhead controls",|ui|{
        ui.label("Manage independent review positions. These controls do not start or pause speaker audio.");
        render_dvr_transport(model,ui,active.is_some());
        render_dvr_sessions(model,ui,palette);
    });
    ui.add_space(14.0);
    ui.label(RichText::new("Recording history").size(18.0).strong());
    let mut spans = TimelineScene::from_recording(&recording, None, None).spans;
    spans.sort_by_key(|s| s.start_us);

    for span in spans {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            let available = matches!(span.kind, Kind::Sealed | Kind::Held);
            if ui
                .add_enabled(
                    available,
                    egui::Button::new(RichText::new(timestamp(span.start_us)).monospace()),
                )
                .clicked()
            {
                model.select_offset(span.start_us);
            }
            let (name, color) = match span.kind {
                Kind::Sealed => ("Sealed audio".into(), palette.dvr_sealed),
                Kind::Held => ("Held audio".into(), palette.dvr_hold),
                Kind::Gap(cause) => (format!("Gap   /   {cause:?}"), palette.dvr_gap),
                Kind::OpenTail => ("Recording in progress".into(), palette.dvr_open_tail),
                Kind::Released => ("Audio removed".into(), palette.text_muted),
            };
            let (dot, _) = ui.allocate_exact_size(egui::vec2(12.0, 18.0), egui::Sense::hover());
            ui.painter().circle_filled(dot.center(), 3.5, color);
            ui.label(name).on_hover_text(span.label);
            if span.kind != Kind::OpenTail {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{:.2} s",
                            micros_to_secs(span.end_us.saturating_sub(span.start_us))
                        ))
                        .color(palette.text_muted)
                        .monospace(),
                    );
                });
            }
        });
    }
}

fn render_preview(
    model: &mut DesktopModel,
    ui: &mut Ui,
    palette: &DesktopPalette,
    recording: &sigy_service::storage::dvr::Recording,
) {
    use crate::timeline::{preview_end, timestamp};
    if model.range_start_us.is_none() {
        model.range_start_us = recording
            .intervals
            .iter()
            .map(|i| i.decoded_start_us)
            .filter(|&t| preview_end(recording, t, 1).is_some())
            .min();
    }
    crate::theme::surface(palette).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Audio preview").size(18.0).strong());
            ui.add_space(12.0);
            for secs in [5, 15, 30] {
                ui.selectable_value(&mut model.preview_seconds, secs, format!("{secs} s"));
            }
        });
        ui.add_space(8.0);
        let range = model.range_start_us.and_then(|start| {
            preview_end(recording, start, model.preview_seconds).map(|end| (start, end))
        });
        let scene = TimelineScene::from_recording(recording, model.active_playback(), range);
        if let Some(time) = show_timeline(ui, &scene, palette) {
            model.select_offset(time);
        }
        ui.horizontal_wrapped(|ui| {
            for (color, name) in [
                (palette.dvr_sealed, "Sealed"),
                (palette.dvr_hold, "Held"),
                (palette.dvr_gap, "Gap"),
                (palette.text_muted, "Removed"),
                (palette.dvr_open_tail, "Open tail"),
            ] {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, 9.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 2.0, color);
                ui.label(name);
                ui.add_space(5.0);
            }
        });
        ui.add_space(14.0);
        if let Some((start_us, end_us)) = range {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        model.active_listen.is_none(),
                        crate::theme::primary("Play excerpt...", palette),
                    )
                    .clicked()
                {
                    model.request_confirmation(PendingAction::PlayExcerpt {
                        recording_id: recording.id.clone(),
                        start_us,
                        end_us,
                    });
                }
                ui.label(
                    RichText::new(format!(
                        "{}  to  {}",
                        timestamp(start_us),
                        timestamp(end_us)
                    ))
                    .monospace()
                    .size(16.0),
                );
            });
            let hint = if model.active_listen.is_some() {
                "Stop the current player to preview this selection."
            } else if end_us - start_us < model.preview_seconds.saturating_mul(1_000_000) {
                "Preview ends at the segment boundary. Choose a different start on the timeline."
            } else {
                "Choose a start on the timeline or select a segment below."
            };
            ui.label(RichText::new(hint).color(palette.text_muted));
        } else {
            ui.label("No audio at this position. Choose a sealed or held segment when available.");
        }
    });
}
fn render_dvr_transport(model: &mut DesktopModel, ui: &mut Ui, has_session: bool) {
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(!has_session, egui::Button::new("Attach at selection"))
            .clicked()
        {
            model.attach_selected_recording();
        }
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
}

fn render_dvr_sessions(model: &DesktopModel, ui: &mut Ui, palette: &DesktopPalette) {
    ui.add_space(8.0);
    ui.label(RichText::new("Review positions").strong());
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

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, RawInput, Rect, pos2};
    use sigy_client::{
        ArchiveField, ArchiveHit, ArchiveMedia, ArchivePage, ArchiveQuery, BundleKind, ClaimBasis,
        ClaimBasisReason, ClaimEvidenceKind, ClaimEvidenceLink, ClaimSighting, ClaimTimeline,
        ClaimView, CueDiff, CueDiffKind, DiagnosticComponent, DiagnosticEvent, DiagnosticsPage,
        DiagnosticsStatus, FindingOriginal, FindingPage, MonitorCoverage, MonitorMatches,
        MonitorView, PassageMatch, PlanStepView, PlannerProfileView, RecognitionCue,
        ReportBundleManifest, RevisionComparison, RevisionDependencies, RevisionMeta, SchedulePage,
        ScheduleRuleView, SourceCoverage, TaskPlanView, TaskSpec, TaskView, TranscriptCuePage,
        TranscriptSummary, TranslationPage, TranslationPairView, VerifiedReportBundle,
    };
    use sigy_service::monitor::{
        MonitorCaptureUsage, MonitorProcessing, MonitorSpec, MonitorTerm, MonitorVersion,
    };

    fn populated_model() -> DesktopModel {
        let mut model = DesktopModel::new(
            "desktop-headless-test".into(),
            "/tmp/sigy-headless".into(),
            ThemeMode::Light,
        );
        model
            .recordings
            .push(crate::timeline::fixture::sample_recording());
        model.select_recording(Some("rec-1".into()));
        seed_reader_fixture(&mut model);
        seed_reader_diff_fixture(&mut model);
        seed_watch_fixture(&mut model);
        seed_tasks_fixture(&mut model);
        seed_system_fixture(&mut model);
        model
    }

    fn seed_reader_fixture(model: &mut DesktopModel) {
        model.reader.transcript = Some(TranscriptCuePage {
            transcript: TranscriptSummary {
                id: "pin-ar-1".into(),
                revision: 2,
                analysis_revision: 1,
                recording_id: "rec-1".into(),
                media_sha256: "a".repeat(64),
                kind: "correction".into(),
                outcome: "text".into(),
                parent_revision: Some(1),
                profile: "whisper-local".into(),
                profile_sha256: Some("b".repeat(64)),
                job_id: Some("job-1".into()),
                job_generation: Some(1),
                cue_count: 2,
                text_bytes: 96,
                created_ms: 1_700_000_000_000,
                amount_usd: "0.000000".into(),
                wording: "uncertain".into(),
            },
            coverages: Vec::new(),
            cues: vec![RecognitionCue {
                ordinal: 0,
                start_us: 1_000_000,
                end_us: 4_500_000,
                script: "أخبار المياه العذبة من القاهرة".into(),
            }],
            next_after_ordinal: None,
            stale_translation_of: Some(1),
            stale_language_of: None,
        });
        model.reader.translation = Some(TranslationPage {
            transcript_id: "pin-ar-1".into(),
            transcript_revision: 1,
            revision: 1,
            job_id: "tr-1".into(),
            profile: "llama-local".into(),
            profile_sha256: "c".repeat(64),
            target: "fr-CA".into(),
            cue_count: 1,
            translated_count: 1,
            amount_usd: "0.000000".into(),
            created_ms: 1_700_000_001_000,
            pairs: vec![TranslationPairView {
                ordinal: 0,
                start_us: 1_000_000,
                end_us: 4_500_000,
                original: "أخبار المياه العذبة من القاهرة".into(),
                state: "translated".into(),
                english: Some("Nouvelles sur l'eau douce du Caire".into()),
                reason: None,
            }],
            next_after_ordinal: None,
            stale: Some(true),
        });
        model.reader.archive_page = Some(ArchivePage {
            query: ArchiveQuery::new("المياه"),
            hits: vec![ArchiveHit {
                source: "src-1".into(),
                recording_id: "rec-1".into(),
                capture_start_ms: 1_700_000_000_000,
                transcript_id: "pin-ar-1".into(),
                transcript_revision: 2,
                transcript_kind: "correction".into(),
                cue_ordinal: 0,
                start_us: 1_000_000,
                end_us: 4_500_000,
                field: ArchiveField::Original,
                original: "أخبار المياه العذبة من القاهرة".into(),
                translation_revision: Some(1),
                translation_target: Some("fr-CA".into()),
                english: Some("Nouvelles sur l'eau douce du Caire".into()),
                untranslated_reason: None,
                stale_transcript: false,
                stale_translation: true,
                media: ArchiveMedia::Retained,
                languages: Vec::new(),
                more_languages: false,
            }],
            transcripts_scanned: 1,
            rows_scanned: 2,
            language_rows_scanned: 0,
            stopped: None,
            next: None,
        });
    }

    fn seed_reader_diff_fixture(model: &mut DesktopModel) {
        model.reader.comparison = Some(RevisionComparison {
            input_id: "pin-ar-1".into(),
            scope: "transcript".into(),
            transcript_revision: None,
            target: None,
            left: RevisionMeta {
                revision: 1,
                parent_revision: None,
                kind: "recognition".into(),
                profile: "whisper-local".into(),
                profile_sha256: None,
                target: None,
                job_id: None,
                job_generation: None,
                amount_micros: 0,
                created_ms: 1_700_000_000_000,
            },
            right: RevisionMeta {
                revision: 2,
                parent_revision: Some(1),
                kind: "correction".into(),
                profile: "user".into(),
                profile_sha256: None,
                target: None,
                job_id: None,
                job_generation: None,
                amount_micros: 0,
                created_ms: 1_700_000_002_000,
            },
            changed_cues: 1,
            unchanged_cues: 0,
            diffs: vec![CueDiff {
                ordinal: 0,
                kind: CueDiffKind::Changed,
                start_us: Some(1_000_000),
                end_us: Some(4_500_000),
                left_text: Some("أخبار المياه".into()),
                right_text: Some("أخبار المياه العذبة من القاهرة".into()),
                left_reason: None,
                right_reason: None,
            }],
            truncated: false,
        });
        model.reader.dependencies = Some(RevisionDependencies {
            input_id: "pin-ar-1".into(),
            transcript_revision: 1,
            latest_transcript_revision: 2,
            stale: true,
            media: ArchiveMedia::Retained,
            translations: Vec::new(),
            findings: Vec::new(),
            briefings: Vec::new(),
            claims: Vec::new(),
            truncated: false,
        });
    }

    fn seed_watch_fixture(model: &mut DesktopModel) {
        let spec = MonitorSpec {
            name: "Freshwater supply".into(),
            goal: "Track regional water reports".into(),
            terms: vec![MonitorTerm {
                language: "ar".into(),
                text: "المياه".into(),
            }],
            sources: vec!["src-1".into()],
            candidate_sources: Vec::new(),
            schedules: Vec::new(),
            daily_audio_seconds: 3_600,
            total_audio_seconds: 14_400,
            recognition_profile: None,
            translation_profile: None,
            translation_target: None,
            capture: None,
        };
        model.watch.monitor_ids = vec!["water".into()];
        model.watch.selected_monitor_id = Some("water".into());
        model.watch.monitor = Some(MonitorView {
            id: "water".into(),
            version: MonitorVersion {
                monitor_id: "water".into(),
                version: 1,
                spec,
                spec_sha256: "d".repeat(64),
                created_ms: 1_700_000_000_000,
            },
            paused: false,
            active_sources: vec!["src-1".into()],
            actions: 0,
            processing: MonitorProcessing::default(),
            capture_usage: MonitorCaptureUsage::default(),
        });
        model.watch.coverage = Some(MonitorCoverage {
            id: "water".into(),
            version: 1,
            from_ms: 0,
            to_ms: 86_400_000,
            daily_audio_seconds: 3_600,
            sources: vec![SourceCoverage {
                source: "src-1".into(),
                captures: 2,
                published: 2,
                recorded_us: 120_000_000,
                gaps: 0,
                gap_us: 0,
                pinned: 2,
                transcribed: 2,
                transcribed_us: 120_000_000,
                no_text: 0,
                no_text_us: 0,
                translated_cues: 4,
                untranslated_cues: 0,
                cues_without_translation: 0,
                untranslated_reasons: Vec::new(),
                truncated: false,
            }],
            schedules: Vec::new(),
        });
        model.watch.matches = Some(MonitorMatches {
            id: "water".into(),
            version: 1,
            from_ms: 0,
            to_ms: 86_400_000,
            transcripts_scanned: 2,
            matches: vec![PassageMatch {
                source: "src-1".into(),
                recording_id: "rec-1".into(),
                capture_start_ms: 1_700_000_000_000,
                transcript_id: "pin-ar-1".into(),
                transcript_revision: 2,
                cue_ordinal: 0,
                start_us: 1_000_000,
                end_us: 4_500_000,
                term_language: "ar".into(),
                term: "المياه".into(),
                field: "original".into(),
                original: "أخبار المياه العذبة من القاهرة".into(),
                translation_revision: Some(1),
                translation_target: Some("fr-CA".into()),
                english: Some("Nouvelles sur l'eau douce du Caire".into()),
            }],
            more: false,
        });
        seed_claim_fixture(model);
    }

    fn seed_claim_fixture(model: &mut DesktopModel) {
        model.watch.finding = Some(FindingPage {
            monitor_id: "water".into(),
            id: "f-1".into(),
            transcript_id: "pin-ar-1".into(),
            transcript_revision: 1,
            translation_revision: 1,
            translation_target: Some("fr-CA".into()),
            cue_ordinal: 0,
            original: FindingOriginal::Retained,
            recording_id: "rec-1".into(),
            start_us: Some(1_000_000),
            end_us: Some(4_500_000),
            original_script: "أخبار المياه العذبة".into(),
            english: Some("Freshwater news".into()),
            untranslated_reason: None,
            stale_transcript: Some(true),
            stale_translation: None,
        });
        model.watch.claim_ids = vec!["claim-1".into()];
        model.watch.selected_claim_id = Some("claim-1".into());
        model.watch.claim = Some(ClaimView {
            id: "claim-1".into(),
            created_ms: 1_700_000_000_000,
            text_revision: 1,
            text: "Canal flow resumed in the morning broadcast.".into(),
            revisions: Vec::new(),
            timeline: ClaimTimeline {
                searched: ClaimTimeline::SEARCHED.into(),
                library_search: false,
                languages: ClaimTimeline::LANGUAGES.into(),
                window: "1.0s-4.5s".into(),
                gaps: ClaimTimeline::GAPS.into(),
            },
            sightings: vec![ClaimSighting {
                id: "s-1".into(),
                monitor_id: Some("water".into()),
                finding_id: Some("f-1".into()),
                recording_id: "rec-1".into(),
                source_revision: "src-1".into(),
                source_name: Some("Cairo Stream".into()),
                original: FindingOriginal::Retained,
                start_us: Some(1_000_000),
                end_us: Some(4_500_000),
                time_basis: "recording-media".into(),
                stale_transcript: Some(true),
                stale_translation: None,
                transcript_id: None,
                transcript_revision: None,
                translation_revision: None,
                translation_target: None,
                cue_ordinal: None,
            }],
            evidence: vec![ClaimEvidenceLink {
                id: "ev-1".into(),
                sighting_id: "s-1".into(),
                kind: ClaimEvidenceKind::Supports,
                origin: "user".into(),
                note: "Verified against retained recording.".into(),
                relation: "unspecified".into(),
            }],
            status: "corroborated".into(),
            status_label: "corroborated".into(),
            status_revision: 1,
            status_setter: Some("user".into()),
            status_evidence: Some("ev-1".into()),
            basis: ClaimBasis {
                state: "review".into(),
                evidence_id: Some("ev-1".into()),
                sighting_id: Some("s-1".into()),
                finding_id: Some("f-1".into()),
                reasons: vec![ClaimBasisReason::Correction],
            },
            carriers: Vec::new(),
        });
    }

    fn seed_tasks_fixture(model: &mut DesktopModel) {
        model.tasks.task_ids = vec!["task-1".into()];
        model.tasks.selected_task_id = Some("task-1".into());
        model.tasks.task = Some(TaskView {
            id: "task-1".into(),
            template: "monitor-observation-v1".into(),
            paid_allowance_usd: "0.000000".into(),
            spec: TaskSpec {
                goal: "Check regional water broadcasts".into(),
                monitor_id: "water".into(),
                monitor_version: 1,
                monitor_actions: 0,
                from_ms: 0,
                to_ms: 86_400_000,
            },
            scope_sha256: "e".repeat(64),
            monitor_spec_sha256: "d".repeat(64),
            created_ms: 1_700_000_000_000,
            checkpoint: 1,
            snapshots: 1,
            scope_current: true,
            latest_checkpoint: None,
        });
        model.tasks.planner_profiles = vec![PlannerProfileView {
            id: "plan-prof-1".into(),
            engine: "llama.cpp".into(),
            executable: "llama-cli".into(),
            runtime_sha256: "1".repeat(64),
            model_sha256: "2".repeat(64),
            skill_id: "monitor-observation-plan-v1".into(),
            skill_version: "1".into(),
            skill_sha256: "3".repeat(64),
            threads: 4,
            memory_bytes: 512 * 1024 * 1024,
            wall_ms: 15_000,
            max_output_bytes: 8_192,
            profile_sha256: "4".repeat(64),
            created_ms: 1_700_000_000_000,
        }];
        model.tasks.task_plan = Some(TaskPlanView {
            id: "plan-1".into(),
            task_id: "task-1".into(),
            request_id: "req-1".into(),
            planner_profile_id: "plan-prof-1".into(),
            profile_sha256: "4".repeat(64),
            skill_id: "monitor-observation-plan-v1".into(),
            skill_sha256: "3".repeat(64),
            scope_sha256: "e".repeat(64),
            max_steps: 4,
            max_calls: 4,
            max_no_progress: 2,
            paid_allowance_usd: "0.000000".into(),
            generation: 1,
            state: "completed".into(),
            no_progress_streak: 0,
            started_ms: 1_700_000_000_000,
            completed_ms: Some(1_700_000_005_000),
            summary: Some("Frozen snapshot verified".into()),
            failure: None,
            steps: vec![PlanStepView {
                ordinal: 0,
                generation: 1,
                request_id: "step-0".into(),
                context_sha256: "5".repeat(64),
                state_before_sha256: "6".repeat(64),
                state_after_sha256: "7".repeat(64),
                proposal_kind: "freeze_evidence".into(),
                proposal_json: "{}".into(),
                validation_outcome: "applied".into(),
                refusal_reason: None,
                dispatched_operation: Some("freeze_evidence".into()),
                effect_id: Some("snap-1".into()),
                recorded_ms: 1_700_000_001_000,
            }],
        });
    }

    fn seed_system_fixture(model: &mut DesktopModel) {
        model.tasks.schedules = Some(SchedulePage {
            rules: vec![ScheduleRuleView {
                id: "daily-news".into(),
                source_revision: "src-1".into(),
                zone: "UTC".into(),
                recurrence: "daily".into(),
                civil_date: None,
                weekday: None,
                hour: 8,
                minute: 0,
                second: 0,
                duration_seconds: 300,
                maximum_bytes: 16 * 1024 * 1024,
                revision: 1,
                monitor_owner: None,
                task_owned: false,
            }],
            occurrences: Vec::new(),
            next_after: None,
            newly_created: None,
        });
        model.tasks.verified_bundle = Some(Ok(VerifiedReportBundle {
            manifest: ReportBundleManifest {
                format: "sigy-report-bundle-v1".into(),
                schema_version: 59,
                created_ms: 1_700_000_000_000,
                bundle_kind: BundleKind::MonitorBriefing,
                catalog: false,
                authority: "none".into(),
                redacted: true,
                include_audio: false,
                note: "Offline verified redacted bundle.".into(),
                files: Vec::new(),
            },
            verified_files: 2,
            verified_findings: 1,
            verified_audio_files: 0,
            verified_media_bytes: 0,
        }));
        model.system.diagnostics = Some(DiagnosticsPage {
            status: DiagnosticsStatus {
                files: 1,
                bytes: 512,
                max_bytes: 1_048_576,
                events_readable: 1,
                corrupt_lines: 0,
                dropped_events: 0,
                fault: None,
            },
            events: vec![DiagnosticEvent {
                ts_ms: 1_700_000_000_000,
                seq: 1,
                component: DiagnosticComponent::Control,
                stage: "ipc".into(),
                outcome: "ok".into(),
                error_class: None,
                entity_id: None,
                duration_ms: Some(2),
                count: None,
            }],
            cleared_files: None,
        });
    }

    #[test]
    fn headless_ui_renders_every_tab_and_theme_mode_without_display_server() {
        let ctx = Context::default();
        let mut model = populated_model();

        let theme_modes = [
            ThemeMode::System,
            ThemeMode::Light,
            ThemeMode::Dark,
            ThemeMode::HighContrastLight,
            ThemeMode::HighContrastDark,
        ];

        for mode in theme_modes {
            model.theme_mode = mode;
            for tab in WorkspaceTab::ALL {
                model.tab = tab;
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1360.0, 860.0))),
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

    #[test]
    fn reader_can_switch_between_saved_results_and_cues_without_starting_audio() {
        let ctx = Context::default();
        let mut model = populated_model();
        model.tab = WorkspaceTab::Reader;
        let _ = model.take_commands();
        for results in [true, false, true] {
            model.reader.archive_first = results;
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1360.0, 860.0))),
                    ..Default::default()
                },
                |ui| render_ui(&mut model, ui),
            );
            output.textures_delta.clear();
            let shown = output
                .shapes
                .iter()
                .filter_map(|s| {
                    if let egui::Shape::Text(t) = &s.shape {
                        Some(t.galley.text())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(shown.contains("rows"), results);
            assert_eq!(shown.contains("WebVTT"), !results);
            assert!(shown.contains("Play original"));
            assert_eq!(model.active_listen, None);
            assert_eq!(model.take_commands(), Vec::new());
        }
    }

    #[test]
    fn headless_ui_exercises_flat_map_help_overlay_empty_states_and_shortcuts() {
        let ctx = Context::default();
        let mut model = DesktopModel::new(
            "desktop-empty".into(),
            "/tmp/sigy-empty".into(),
            ThemeMode::Dark,
        );
        model.camera.flat_map = true;
        model.show_help = true;
        model.last_error = Some("Sample error banner".into());
        for tab in WorkspaceTab::ALL {
            model.tab = tab;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 800.0))),
                ..RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| render_ui(&mut model, ui));
            assert_ne!(output.shapes.len(), 0);
            output.textures_delta.clear();
        }

        // Exercise keyboard shortcuts across all 7 tabs (`0..6`), Tab focus navigation on
        // non-input controls, and Escape clearing overlays/focus cleanly.
        let key_sequence = [
            Key::Escape,
            Key::F1,
            Key::Escape,
            Key::Num0,
            Key::Tab,
            Key::Num1,
            Key::F,
            Key::PageDown,
            Key::PageUp,
            Key::M,
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::ArrowUp,
            Key::ArrowDown,
            Key::Num2,
            Key::Space,
            Key::OpenBracket,
            Key::CloseBracket,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::T,
            Key::R,
        ];
        for key in key_sequence {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 800.0))),
                events: vec![egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..RawInput::default()
            };
            let mut output = ctx.run_ui(input, |ui| render_ui(&mut model, ui));
            output.textures_delta.clear();
        }
        assert_eq!(model.tab, WorkspaceTab::SystemStatus);
        assert!(!model.show_help);
        assert_ne!(model.take_commands().len(), 0);
    }

    #[test]
    fn headless_ui_scales_cleanly_at_100_150_and_200_percent_dpi() {
        let mut model = populated_model();
        model.request_confirmation(PendingAction::RefreshDirectory);
        for scale in [1.0_f32, 1.5, 2.0] {
            for mode in [
                ThemeMode::Light,
                ThemeMode::Dark,
                ThemeMode::HighContrastDark,
            ] {
                model.theme_mode = mode;
                for tab in WorkspaceTab::ALL {
                    model.tab = tab;
                    let ctx = Context::default();
                    ctx.set_pixels_per_point(scale);
                    let input = RawInput {
                        screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 800.0))),
                        ..RawInput::default()
                    };
                    let mut output = ctx.run_ui(input, |ui| render_ui(&mut model, ui));
                    assert_ne!(output.shapes.len(), 0);
                    output.textures_delta.clear();
                }
            }
        }
    }
}
