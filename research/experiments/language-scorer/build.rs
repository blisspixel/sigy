use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=Cargo.lock");
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_else(|| {
        panic!("CARGO_MANIFEST_DIR is not set");
    }));
    let lock_path = manifest_dir.join("Cargo.lock");
    let lock = fs::read_to_string(&lock_path).unwrap_or_else(|error| {
        panic!("cannot read {}: {error}", lock_path.display());
    });
    let version = locked_package_version(&lock, "unicode-normalization").unwrap_or_else(|| {
        panic!("unicode-normalization version not found in Cargo.lock");
    });
    println!("cargo:rustc-env=LOCKED_UNICODE_NORMALIZATION_VERSION={version}");
}

fn locked_package_version(lock: &str, package: &str) -> Option<String> {
    let target = format!("name = \"{package}\"");
    let mut found: Option<String> = None;
    let mut in_target = false;
    for line in lock.lines() {
        let trimmed = line.trim();
        if trimmed == "[[package]]" {
            in_target = false;
        } else if trimmed == target {
            in_target = true;
        } else if in_target && let Some(rest) = trimmed.strip_prefix("version = \"") {
            let version = rest.strip_suffix('"')?.to_owned();
            assert!(
                found.is_none(),
                "multiple {package} versions found in Cargo.lock"
            );
            found = Some(version);
            in_target = false;
        }
    }
    found
}
