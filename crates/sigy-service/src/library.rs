//! Explicit library ownership for maintenance and the service process.

use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::{Error, Result, storage::Store};

/// An OS-backed exclusive lock, released even if the owning process crashes.
#[derive(Debug)]
pub struct Library {
    directory: PathBuf,
    store: Store,
    lock: Arc<File>,
}

impl Library {
    /// Creates or opens an explicitly chosen library, holding its exclusive lock.
    /// # Errors
    /// Rejects a busy library, links at owned paths, or storage/catalog failures.
    pub fn open(directory: &Path, create: bool) -> Result<Self> {
        if create {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(directory)?;
            #[cfg(unix)]
            make_private(directory)?;
        }
        let metadata = fs::symlink_metadata(directory)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(Error::InvalidInput("library directory"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(Error::InvalidInput("library directory reparse point"));
            }
        }
        let directory = directory.canonicalize()?;
        for name in [
            "service.lock",
            "catalog.sqlite3",
            "catalog.sqlite3-wal",
            "catalog.sqlite3-shm",
        ] {
            reject_link(&directory.join(name))?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(directory.join("service.lock"))?;
        lock.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => Error::LibraryBusy,
            std::fs::TryLockError::Error(error) => Error::Io(error),
        })?;
        let catalog = directory.join("catalog.sqlite3");
        if !create && !catalog.is_file() {
            return Err(Error::InvalidInput("library has not been initialized"));
        }
        let store = Store::open(&catalog)?;
        Ok(Self {
            directory,
            lock: Arc::new(lock),
            store,
        })
    }

    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    #[must_use]
    pub const fn store(&self) -> &Store {
        &self.store
    }

    pub const fn store_mut(&mut self) -> &mut Store {
        &mut self.store
    }

    pub(crate) fn hold_ownership(&self) -> Arc<File> {
        Arc::clone(&self.lock)
    }
}

pub(crate) fn reject_link(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                return Err(Error::InvalidInput("library-owned file path"));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    return Err(Error::InvalidInput("library-owned file reparse point"));
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn reject_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(Error::InvalidInput("library-owned symlink"));
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    return Err(Error::InvalidInput("library-owned reparse point"));
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Initialization makes the chosen directory private to this user, because the control
/// socket and listen pipes inside it rely on mode 0700. An existing directory created with
/// the default umask (often 0755) is tightened; one owned by another user is refused.
#[cfg(unix)]
fn make_private(directory: &Path) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let metadata = fs::symlink_metadata(directory)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(Error::InvalidInput("library directory"));
    }
    if metadata.uid() != rustix::process::geteuid().as_raw() {
        return Err(Error::InvalidInput(
            "library directory must be owned by this user",
        ));
    }
    if metadata.mode() & 0o077 != 0 {
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Checks the directory boundary before publishing or trusting a control endpoint.
pub(crate) fn control_directory(path: &Path) -> Result<PathBuf> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(Error::InvalidInput("control directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.mode() & 0o077 != 0 || metadata.uid() != rustix::process::geteuid().as_raw() {
            return Err(Error::InvalidInput(
                "control directory must be owned by this user with mode 0700",
            ));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(Error::InvalidInput("control directory reparse point"));
        }
    }
    Ok(path.canonicalize()?)
}

/// Validate the host's actual Unix address capacity without binding a socket.
#[cfg(unix)]
pub(crate) fn check_socket_path(path: &Path) -> Result<()> {
    std::os::unix::net::SocketAddr::from_pathname(path)
        .map(|_| ())
        .map_err(|_| {
            Error::InvalidInput(
                "local socket path: choose a shorter --data-dir within the Unix socket path limit",
            )
        })
}

/// Persist directory entry updates (create, rename, unlink) on Unix filesystems.
///
/// On Unix, opening a directory handle read-only and calling `File::sync_all()` issues
/// `fsync(dir_fd)` with zero unsafe code. On Windows, unprivileged directory handles
/// cannot be passed to `FlushFileBuffers`; file durability relies on writable file
/// `sync_all()` calls and SQLite `WAL` + `synchronous=FULL` (see Decision 0134).
pub(crate) fn sync_dir(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(Error::InvalidInput("sync target is not a directory"));
        }
    }
    Ok(())
}

/// Persist the parent directory of `path` after a create, rename, or unlink boundary.
pub(crate) fn sync_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        sync_dir(parent)?;
    }
    Ok(())
}

#[cfg(test)]
mod sync_tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn sync_dir_and_parent_dir_succeed_on_real_paths() -> TestResult {
        let dir = tempfile::tempdir()?;
        let child = dir.path().join("entry.dat");
        fs::write(&child, b"durable")?;
        sync_dir(dir.path())?;
        sync_parent_dir(&child)?;
        assert!(sync_dir(&dir.path().join("does-not-exist")).is_err());
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn init_makes_an_existing_shared_directory_private() -> TestResult {
        let parent = tempfile::tempdir()?;
        let directory = parent.path().join("library");
        fs::create_dir(&directory)?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755))?;
        assert!(control_directory(&directory).is_err());
        drop(Library::open(&directory, true)?);
        let mode = fs::metadata(&directory)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert!(control_directory(&directory).is_ok());
        // Opening without init never changes permissions.
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o750))?;
        drop(Library::open(&directory, false)?);
        let mode = fs::metadata(&directory)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o750);
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn open_and_reject_link_reject_reparse_points() -> TestResult {
        let parent = tempfile::tempdir()?;
        let real_dir = parent.path().join("real_lib");
        fs::create_dir(&real_dir)?;
        let link_dir = parent.path().join("junction_lib");
        // Create directory junction using cmd /c mklink /J
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                link_dir.to_str().ok_or("link_dir to string")?,
                real_dir.to_str().ok_or("real_dir to string")?,
            ])
            .output()?;
        assert!(
            status.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert!(matches!(
            Library::open(&link_dir, false),
            Err(Error::InvalidInput(_))
        ));
        assert!(matches!(
            Library::open(&link_dir, true),
            Err(Error::InvalidInput(_))
        ));
        Ok(())
    }
}
