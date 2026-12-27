//! True native macOS, Linux, and Windows desktop workstation for Sigy.
//!
//! Built directly on pure-Rust `eframe` / `egui` (`wgpu` + `glow`, `harfrust` + `skrifa` +
//! `egui_system_font_provider` multilingual shaping and native OS Light/Dark/System/High-Contrast
//! themes over the shared toolkit-agnostic `sigy-client` IPC v71 SDK. Zero Electron, Tauri,
//! `WebView`, or embedded browser wrappers; zero direct SQLite or `Library` handles.

pub mod bridge;
mod captions;
pub mod display;
pub mod globe;
pub mod home_ui;
pub mod preferences;
pub mod reader_ui;
pub mod signals;
pub mod state;
pub mod system_ui;
pub mod tasks_ui;
pub mod theme;
pub mod timeline;
pub mod ui;
pub mod watch_ui;

use std::path::PathBuf;

use eframe::egui;

use crate::{bridge::DesktopBridge, state::DesktopModel, theme::ThemeMode};

/// Native `eframe::App` shell wiring [`DesktopModel`] to [`DesktopBridge`].
#[derive(Debug)]
pub struct DesktopApp {
    model: DesktopModel,
    bridge: DesktopBridge,
    pub appearance_path: Option<PathBuf>,
}

impl DesktopApp {
    /// Create the native desktop application bound to `data_dir` via `sigy-client` IPC v64.
    ///
    /// # Errors
    /// Fails if the background Tokio bridge or OS client-ID randomness cannot initialize.
    pub fn new(
        data_dir: PathBuf,
        theme_mode: ThemeMode,
        repaint_ctx: Option<egui::Context>,
    ) -> sigy_client::Result<Self> {
        let display = data_dir.display().to_string();
        let bridge = DesktopBridge::start(data_dir, repaint_ctx)?;
        let mut model = DesktopModel::new(bridge.client_id().to_owned(), display, theme_mode);
        model.queue_refresh_all();
        dispatch_pending(&mut model, &bridge);
        Ok(Self {
            model,
            bridge,
            appearance_path: None,
        })
    }

    /// Read-only access to the sans-IO model (used by headless tests).
    #[must_use]
    pub const fn model(&self) -> &DesktopModel {
        &self.model
    }

    /// Mutable access to the sans-IO model (used by headless tests).
    #[must_use]
    pub const fn model_mut(&mut self) -> &mut DesktopModel {
        &mut self.model
    }

    /// Pump all ready backend events into the model and flush newly queued commands.
    pub fn pump(&mut self) {
        self.model.tick_clock();
        for event in self.bridge.drain_events() {
            self.model.apply_event(event);
        }
        dispatch_pending(&mut self.model, &self.bridge);
    }

    /// Cleanly detach only this desktop window's playback sessions on exit.
    pub fn shutdown(&self) {
        self.bridge.shutdown();
    }
}

impl eframe::App for DesktopApp {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.pump();
        let before = self.model.appearance();
        ui::render_ui(&mut self.model, ui);
        let explicit = self.model.save_appearance.take().is_some();
        let after = self.model.appearance();
        if explicit || before != after {
            match self
                .appearance_path
                .as_deref()
                .ok_or_else(|| std::io::Error::other("user state directory unavailable"))
                .and_then(|path| preferences::Appearance::update(path, before, after, explicit))
            {
                Err(err) => {
                    self.model.last_error = Some(format!("Could not save appearance: {err}"));
                }
                Ok(()) if explicit => self.model.status_banner = Some("Appearance saved.".into()),
                Ok(()) => {}
            }
        }
        dispatch_pending(&mut self.model, &self.bridge);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown();
    }
}

fn dispatch_pending(model: &mut DesktopModel, bridge: &DesktopBridge) {
    for command in model.take_commands() {
        if let Err(rejected) = bridge.send(command) {
            model.note_unsent_command(&rejected);
        }
    }
}

/// Resolve the default Sigy library directory identically to `sigy` CLI/TUI.
///
/// # Errors
/// Fails if neither `--data-dir`, `SIGY_DATA_DIR`, nor a valid home directory is available.
pub fn resolve_data_dir(explicit: Option<PathBuf>) -> std::result::Result<PathBuf, String> {
    if let Some(path) = explicit {
        return Ok(path);
    }
    if let Some(env_dir) = std::env::var_os("SIGY_DATA_DIR")
        && !env_dir.is_empty()
    {
        return Ok(PathBuf::from(env_dir));
    }
    let home = sigy_service::layout::home_dir().map_err(str::to_owned)?;
    Ok(sigy_service::layout::process_places(&home).library)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_data_dir_honors_explicit_path_and_default_home() {
        let explicit = PathBuf::from("/tmp/explicit-sigy-lib");
        assert_eq!(resolve_data_dir(Some(explicit.clone())), Ok(explicit));
        let default_res = resolve_data_dir(None);
        assert!(default_res.is_ok());
    }
}
