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
    /// Open the world display in full screen.
    #[arg(long)]
    display: bool,
    /// Open the standalone, synthetic wall simulation without a service connection.
    #[arg(long)]
    demo: bool,
    /// Library data directory hosting the shared local sigy-service IPC endpoint.
    #[arg(long, value_name = "PATH")]
    data_dir: Option<PathBuf>,

    /// Initial appearance mode: system, light, dark, hc-light, or hc-dark.
    #[arg(long)]
    theme: Option<String>,
    /// Graphite, Carmine, Sienna, Grove, Violet, Copper, Rose or a contrast-checked light,dark RGB pair (5634bd,bba6ff).
    #[arg(long)]
    accent: Option<sigy_desktop::theme::Accent>,
}

fn parse_launch_config(args: Args, saved: ThemeMode) -> Result<(PathBuf, ThemeMode), String> {
    let data_dir = resolve_data_dir(args.data_dir)?;
    let Some(theme) = args.theme else {
        return Ok((data_dir, saved));
    };
    let theme_mode = ThemeMode::parse_flag(&theme).ok_or_else(|| {
        "invalid --theme (use system, light, dark, hc-light, or hc-dark)".to_owned()
    })?;
    Ok((data_dir, theme_mode))
}

fn build_native_options() -> NativeOptions {
    NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Sigy Desktop Workstation")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([900.0, 600.0]),
        ..NativeOptions::default()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    if args.demo {
        return sigy_desktop::display::run_demo(build_native_options());
    }
    let display = args.display;
    let path = sigy_desktop::preferences::Appearance::path();
    let saved = path
        .as_deref()
        .map_or_default(sigy_desktop::preferences::Appearance::load);
    let accent = args.accent.unwrap_or(saved.accent);
    let (data_dir, theme_mode) = parse_launch_config(args, saved.mode)?;
    let options = build_native_options();

    eframe::run_native(
        "Sigy Desktop Workstation",
        options,
        Box::new(move |cc| {
            let mut app = DesktopApp::new(data_dir, theme_mode, Some(cc.egui_ctx.clone()))?;
            app.appearance_path = path;
            if display {
                app.model_mut().display.toggle(&cc.egui_ctx);
            }
            app.model_mut().accent = accent;
            app.model_mut().custom_accent = (accent.name == "Custom").then_some(accent);
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_config_parses_explicit_dir_and_rejects_bad_theme() {
        let parsed = Args::try_parse_from([
            "sigy-desktop",
            "--data-dir",
            "/tmp/sigy-demo",
            "--theme",
            "hc-dark",
        ]);
        assert!(parsed.is_ok());
        if let Ok(args) = parsed {
            assert_eq!(
                parse_launch_config(args, ThemeMode::Light),
                Ok((PathBuf::from("/tmp/sigy-demo"), ThemeMode::HighContrastDark))
            );
        }

        let bad = Args {
            display: false,
            demo: false,
            data_dir: Some(PathBuf::from("/tmp/sigy-demo")),
            theme: Some("neon-invalid".into()),
            accent: None,
        };
        assert!(parse_launch_config(bad, ThemeMode::Dark).is_err());

        let options = build_native_options();
        assert_eq!(
            options.viewport.title.as_deref(),
            Some("Sigy Desktop Workstation")
        );
    }
}
