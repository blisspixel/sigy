//! User-local desktop appearance. No library handles, station data or service calls.
use crate::theme::{Accent, ThemeMode};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const LIMIT: u64 = 96;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Appearance {
    pub mode: ThemeMode,
    pub accent: Accent,
}

impl Appearance {
    #[must_use]
    pub fn path() -> Option<PathBuf> {
        let home = sigy_service::layout::home_dir().ok()?;
        Some(
            sigy_service::layout::process_places(&home)
                .state_dir
                .join("desktop-appearance"),
        )
    }

    #[must_use]
    pub fn load(path: &Path) -> Self {
        Self::read(path).unwrap_or_default()
    }

    fn read(path: &Path) -> Option<Self> {
        let metadata = path.symlink_metadata().ok()?;
        if !metadata.is_file() || metadata.len() > LIMIT {
            return None;
        }
        let mut value = String::new();
        fs::File::open(path)
            .ok()?
            .take(LIMIT + 1)
            .read_to_string(&mut value)
            .ok()?;
        if value.len() > 96 {
            return None;
        }
        let mut tokens = value.split_ascii_whitespace();
        if tokens.next()? != "v1" {
            return None;
        }
        let mode = ThemeMode::parse_flag(tokens.next()?)?;
        let accent = tokens.next()?.parse().ok()?;
        tokens.next().is_none().then_some(Self { mode, accent })
    }

    fn encode(self) -> String {
        let mode = self.mode.label().to_ascii_lowercase().replace(' ', "-");
        let rgb = |c: eframe::egui::Color32| format!("{:02x}{:02x}{:02x}", c.r(), c.g(), c.b());
        let color = if self.accent.name == "Custom" {
            format!("{},{}", rgb(self.accent.light), rgb(self.accent.dark))
        } else {
            self.accent.name.to_owned()
        };
        format!("v1 {mode} {color}\n")
    }

    fn save(self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let scratch = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut target = fs::File::create_new(&scratch)?;
        let result = target
            .write_all(self.encode().as_bytes())
            .and_then(|()| target.sync_all());
        drop(target);
        let result = result.and_then(|()| fs::rename(&scratch, path));
        if result.is_err() {
            let _ = fs::remove_file(&scratch);
        }
        result
    }

    // Merge only changes made in the window. Launch flags never participate
    // unless the user explicitly requests the whole current combination.
    pub(crate) fn update(path: &Path, before: Self, after: Self, explicit: bool) -> io::Result<()> {
        if !explicit && before == after {
            return Ok(());
        }
        let mut saved = Self::load(path);
        if explicit || before.mode != after.mode {
            saved.mode = after.mode;
        }
        if explicit || before.accent != after.accent {
            saved.accent = after.accent;
        }
        saved.save(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn system_follows_changes_without_replacing_saved_selection() {
        use eframe::egui::{Context, RawInput, Theme};
        let ctx = Context::default();
        let choice = Appearance::default();
        for (system_theme, dark) in [
            (Some(Theme::Dark), true),
            (Some(Theme::Light), false),
            (None, true),
        ] {
            let mut output = ctx.run_ui(
                RawInput {
                    system_theme,
                    ..Default::default()
                },
                |_| {
                    assert_eq!(
                        crate::theme::apply_accent(&ctx, choice.mode, choice.accent).is_dark,
                        dark
                    );
                },
            );
            output.textures_delta.clear();
        }
        assert_eq!(choice.mode, ThemeMode::System);
    }

    #[test]
    fn missing_oversize_and_untrusted_settings_fall_back() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("prefs");
        assert_eq!(Appearance::load(&path), Appearance::default());
        for data in [
            "v1 dark unknown",
            "v1 hc-dark ffffff,000000",
            "v1 light Rose trailing",
            "v2 system Copper",
            "v1 broken Copper",
        ] {
            fs::write(&path, data)?;
            assert_eq!(Appearance::load(&path), Appearance::default());
        }
        fs::write(&path, format!("v1 dark Copper{}", " ".repeat(97)))?;
        assert_eq!(Appearance::load(&path), Appearance::default());
        Ok(())
    }

    #[test]
    fn restart_and_temporary_overrides_are_independent() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state/prefs");
        let custom = Appearance {
            mode: ThemeMode::System,
            accent: "5634bd,bba6ff".parse()?,
        };
        Appearance::update(&path, custom, custom, false)?;
        assert!(!path.exists());
        Appearance::update(&path, custom, custom, true)?;
        assert_eq!(Appearance::load(&path), custom);
        let flags = Appearance {
            mode: ThemeMode::Light,
            accent: "Rose".parse()?,
        };
        Appearance::update(&path, flags, flags, false)?;
        assert_eq!(Appearance::load(&path), custom);
        let high = Appearance {
            mode: ThemeMode::HighContrastDark,
            ..flags
        };
        Appearance::update(&path, flags, high, false)?;
        let saved = Appearance::load(&path);
        assert_eq!(
            saved,
            Appearance {
                mode: high.mode,
                ..custom
            }
        );
        let fixed = high.mode.resolve_palette(None);
        assert_eq!(saved.accent.apply(fixed), fixed);
        let switched = Appearance {
            accent: "Grove".parse()?,
            ..flags
        };
        Appearance::update(&path, flags, switched, false)?;
        assert_eq!(
            Appearance::load(&path),
            Appearance {
                mode: high.mode,
                ..switched
            }
        );
        Ok(())
    }
}
