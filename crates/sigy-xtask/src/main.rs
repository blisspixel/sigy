//! Workspace verification. This is a development tool, not the Sigy application.

mod changelog;
mod coastline;
mod coverage;
mod land;
mod linux_runner;
mod scripts;
mod vendor;

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use scripts::check_scripts;
use vendor::check_vendor;

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{0}")]
    Check(String),
    #[error("verification failed: cargo {0}")]
    Cargo(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn main() -> ExitCode {
    let mut raw_args = env::args().skip(1);
    if raw_args.next().as_deref() == Some("linux-test-runner") {
        return linux_runner::exec_in_unit(raw_args);
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("sigy-xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Error> {
    let mut args = env::args().skip(1).filter(|arg| arg != "--");
    let command = args.next().ok_or_else(|| {
        Error::Check("use verify, verify-media, verify-coverage or verify-coverage-report".into())
    })?;
    let root = workspace_root()?;
    match command.as_str() {
        "verify" => verify(&root),
        "verify-media" => verify_media(&root, args.next()),
        "verify-coverage" => coverage::verify(&root, &decoder_path(args.next())?),
        "verify-coverage-report" => {
            let usage = "usage: verify-coverage-report MANIFEST_PATH LLVM_JSON_REPORT";
            let manifest = args.next().ok_or_else(|| Error::Check(usage.into()))?;
            let report = args.next().ok_or_else(|| Error::Check(usage.into()))?;
            if args.next().is_some() {
                return Err(Error::Check(usage.into()));
            }
            coverage::verify_report(Path::new(&manifest), Path::new(&report))
        }
        "land" => {
            let source = args
                .next()
                .ok_or_else(|| Error::Check("usage: land SOURCE_GEOJSON".into()))?;
            land::convert(
                Path::new(&source),
                &root.join("crates/sigy/assets/ne_110m_land.rle"),
            )
            .map_err(Error::Check)
        }
        "coastline" => {
            let source = args
                .next()
                .ok_or_else(|| Error::Check("usage: coastline SOURCE_GEOJSON".into()))?;
            coastline::convert(
                Path::new(&source),
                &root.join("crates/sigy/assets/ne_110m_coastline.txt"),
            )
            .map_err(Error::Check)
        }
        other => Err(Error::Check(format!(
            "unknown command {other}; use verify, verify-media, verify-coverage or verify-coverage-report"
        ))),
    }
}

fn verify(root: &Path) -> Result<(), Error> {
    check_vendor(root).map_err(Error::Check)?;
    check_scripts(root).map_err(Error::Check)?;
    changelog::check_release_changelog(root).map_err(Error::Check)?;
    run_cargo(root, &["fmt", "--all", "--", "--check"])?;
    // The running sigy-xtask binary cannot be replaced on Windows, so the
    // product commands exclude this package and its own check uses another directory.
    let isolated = root.join("target").join("xtask-check");
    run_cargo_isolated(
        root,
        &[
            "clippy",
            "-p",
            "sigy-xtask",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
        &isolated,
    )?;
    run_cargo(
        root,
        &[
            "clippy",
            "--workspace",
            "--exclude",
            "sigy-xtask",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    run_cargo_isolated(
        root,
        &[
            "test",
            "-p",
            "sigy-xtask",
            "--locked",
            "--",
            "--test-threads=2",
        ],
        &isolated,
    )?;
    let runner_env = linux_runner::cargo_runner_env();
    let test_env: Vec<(&str, &std::ffi::OsStr)> = runner_env
        .as_ref()
        .map_or_default(|(key, value)| vec![(key.as_str(), value.as_os_str())]);
    run_cargo_with(
        root,
        &[
            "test",
            "--workspace",
            "--exclude",
            "sigy-xtask",
            "--locked",
            "--",
            "--test-threads=2",
        ],
        &test_env,
        None,
    )?;
    run_cargo(
        root,
        &[
            "build",
            "--workspace",
            "--exclude",
            "sigy-xtask",
            "--locked",
        ],
    )?;
    audit_dependencies(root)?;
    Ok(())
}

fn audit_dependencies(root: &Path) -> Result<(), Error> {
    // Fetch locked metadata before asking cargo-audit to check yanked packages.
    // These standalone tools are deliberately outside the product workspace.
    run_cargo(root, &["fetch", "--locked"])?;
    run_cargo(root, &["audit", "--deny", "warnings"])?;
    for manifest in [
        "research/experiments/terminal/Cargo.toml",
        "research/experiments/native-boundary/Cargo.toml",
        "research/experiments/language-scorer/Cargo.toml",
        "research/experiments/local-mt/judge-runner/Cargo.toml",
        "research/experiments/hosted-eval/Cargo.toml",
    ] {
        run_cargo(root, &["fetch", "--manifest-path", manifest, "--locked"])?;
        let lockfile = manifest.replace("Cargo.toml", "Cargo.lock");
        run_cargo(
            root,
            &[
                "audit",
                "--no-fetch",
                "--file",
                &lockfile,
                "--deny",
                "warnings",
            ],
        )?;
    }
    Ok(())
}

fn verify_media(root: &Path, decoder: Option<String>) -> Result<(), Error> {
    let ffmpeg = decoder_path(decoder)?;
    // The fault-injecting stand-in recognizer must sit beside the test binaries.
    run_cargo(root, &["build", "--locked", "-p", "sigy-test-recognizer"])?;
    run_cargo_with(
        root,
        &[
            "test",
            "--locked",
            "-p",
            "sigy",
            "--test",
            "service",
            "--",
            "--ignored",
            "--test-threads=1",
        ],
        &[("SIGY_TEST_FFMPEG", ffmpeg.as_os_str())],
        None,
    )?;
    let runner_env = linux_runner::cargo_runner_env();
    let mut media_env = vec![("SIGY_TEST_FFMPEG", ffmpeg.as_os_str())];
    if let Some((key, value)) = runner_env.as_ref() {
        media_env.push((key.as_str(), value.as_os_str()));
    }
    run_cargo_with(
        root,
        &[
            "test",
            "--locked",
            "-p",
            "sigy-service",
            "--lib",
            "direct_live_pcm",
            "--",
            "--ignored",
            "--test-threads=1",
        ],
        &media_env,
        None,
    )
}

fn workspace_root() -> Result<PathBuf, Error> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| Error::Check("workspace root is missing".into()))?;
    Ok(fs::canonicalize(root)?)
}

fn cargo_program() -> String {
    env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

fn run_cargo(root: &Path, args: &[&str]) -> Result<(), Error> {
    run_cargo_with(root, args, &[], None)
}

fn run_cargo_isolated(root: &Path, args: &[&str], target_dir: &Path) -> Result<(), Error> {
    run_cargo_with(root, args, &[], Some(target_dir))
}

fn run_cargo_with(
    root: &Path,
    args: &[&str],
    extra_env: &[(&str, &std::ffi::OsStr)],
    target_dir: Option<&Path>,
) -> Result<(), Error> {
    let command = args.join(" ");
    eprintln!("cargo {command}");
    let mut process = Command::new(cargo_program());
    process.args(args).current_dir(root);
    if let Some(target_dir) = target_dir {
        process.env("CARGO_TARGET_DIR", target_dir);
    }
    for (key, value) in extra_env {
        process.env(key, value);
    }
    let status = process.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Cargo(command))
    }
}

fn decoder_path(explicit: Option<String>) -> Result<PathBuf, Error> {
    let raw = if let Some(path) = explicit {
        path
    } else if let Ok(path) = env::var("SIGY_TEST_FFMPEG") {
        path
    } else {
        find_on_path("ffmpeg")?
    };
    let path = PathBuf::from(raw);
    if !path.is_file() {
        return Err(Error::Check(format!(
            "FFmpeg executable was not found at {}",
            path.display()
        )));
    }
    Ok(fs::canonicalize(&path)?)
}

fn find_on_path(name: &str) -> Result<String, Error> {
    let path = env::var_os("PATH").ok_or_else(|| Error::Check("PATH is not set".into()))?;
    let extensions = if cfg!(windows) {
        env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into())
    } else {
        String::new()
    };
    let mut suffixes = vec![String::new()];
    suffixes.extend(extensions.split(';').map(str::to_owned));
    for directory in env::split_paths(&path) {
        for suffix in &suffixes {
            let candidate = directory.join(format!("{name}{suffix}"));
            if candidate.is_file() {
                return Ok(candidate.to_string_lossy().into_owned());
            }
        }
    }
    Err(Error::Check(
        "FFmpeg was not found on PATH; set SIGY_TEST_FFMPEG".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_and_explicit_decoder_paths_are_checked() -> Result<(), Error> {
        let root = workspace_root()?;
        assert!(root.join("Cargo.toml").is_file());
        let temporary = tempfile::tempdir()?;
        let file = temporary.path().join("decoder.exe");
        fs::write(&file, b"fixture")?;
        assert_eq!(
            decoder_path(Some(file.to_string_lossy().into_owned()))?,
            fs::canonicalize(&file)?
        );
        assert!(
            decoder_path(Some(
                temporary
                    .path()
                    .join("missing")
                    .to_string_lossy()
                    .into_owned()
            ))
            .is_err()
        );
        assert!(find_on_path("sigy-deliberately-missing-test-executable-18413").is_err());
        assert!(verify(temporary.path()).is_err());
        Ok(())
    }
}
