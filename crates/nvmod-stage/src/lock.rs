// SPDX-License-Identifier: GPL-3.0-only
//! The lock on one Staging tree: a file lock held for the whole build, so two builds of one Profile (threads, or
//! processes such as a command line run beside a GUI) never write the same partial tree. The operating system
//! drops it when the holder ends, however it ends, so no stale lock is left to clear. Read-only callers do not
//! take it: they read the finished tree, which only a rename ever replaces.

use crate::NvmodInstance;
use std::fs;
use std::path::{Path, PathBuf};

/// A held lock; dropping it releases it and removes the lock file.
#[derive(Debug)]
pub(crate) struct Held {
    _file: fs::File,
    path: PathBuf,
    /// Whether another build held the lock first, so this one waited for it.
    pub(crate) waited: bool,
}

impl Drop for Held {
    fn drop(&mut self) {
        // Removed while still locked: a build that waits on this file sees, once it holds the lock, that the path
        // no longer names its file, and starts again on a new one (see `hold`). Where the system refuses to remove
        // a file another process has open (Windows), the empty file stays.
        let _ = fs::remove_file(&self.path);
    }
}

/// `path` with `suffix` added to its last name (`with_extension` would cut a profile name that holds a dot).
pub(crate) fn appended(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// The lock file of the Staging tree of `profile`.
pub(crate) fn staging_lock(instance: &NvmodInstance, profile: &str) -> PathBuf {
    appended(&instance.staging_dir(profile), ".lock")
}

/// Take the lock at `path`, waiting while another build holds it.
///
/// # Errors
/// The reason, when the lock file cannot be made or locked.
pub(crate) fn hold(path: &Path) -> Result<Held, String> {
    let io = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(io)?;
    }
    let mut waited = false;
    loop {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(io)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => {
                waited = true;
                file.lock().map_err(io)?;
            }
            Err(fs::TryLockError::Error(e)) => return Err(io(e)),
        }
        // The previous holder removes the file when it lets go: hold the lock only if the path still names this file.
        if fs::File::open(path).is_ok_and(|now| same_handle(&file, &now)) {
            return Ok(Held {
                _file: file,
                path: path.to_path_buf(),
                waited,
            });
        }
    }
}

/// Whether two open handles are one file.
fn same_handle(a: &fs::File, b: &fs::File) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (a.metadata(), b.metadata()) {
            (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
            _ => false,
        }
    }
    #[cfg(windows)]
    {
        match (
            winapi_util::file::information(a),
            winapi_util::file::information(b),
        ) {
            (Ok(a), Ok(b)) => {
                (a.volume_serial_number(), a.file_index())
                    == (b.volume_serial_number(), b.file_index())
            }
            _ => false,
        }
    }
}
