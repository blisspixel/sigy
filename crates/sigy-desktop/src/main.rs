//! Native macOS, Linux, and Windows desktop launcher for Sigy.

use std::path::PathBuf;

use clap::Parser;
use eframe::{NativeOptions, egui};
use sigy_desktop::{DesktopApp, resolve_data_dir, theme::ThemeMode};

#[derive(Debug, Parser)]
#[command(
    name = "sigy-desktop",
    version,
    about = "Native macOS, Linux, and Windows workstation for Sigy over sigy-client (no web wrappers)."
)]
struct Args {
    /// Library data directory hosting the shared local sigy-service IPC endpoint.
    #[arg(long, value_name = "PATH")]
    data_dir: Option<PathBuf>,

    /// Initial appearance mode: system, light, dark, hc-light, or hc-dark.
    #[arg(long, default_value = "system")]
    theme: String,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let data_dir = resolve_data_dir(args.data_dir)?;
    let theme_mode = ThemeMode::parse_flag(&args.theme)
        .ok_or("invalid --theme (use system, light, dark, hc-light, or hc-dark)")?;

    let options = NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Sigy Desktop Workstation")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([900.0, 600.0]),
        ..NativeOptions::default()
    };

    eframe::run_native(
        "Sigy Desktop Workstation",
        options,
        Box::new(move |cc| {
            let app = DesktopApp::new(data_dir, theme_mode, Some(cc.egui_ctx.clone()))?;
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}
