// SPDX-License-Identifier: GPL-3.0-only
//! Placing a file at a new path by hard link, with a copy where links are not possible: the one fallback every
//! nvmod tree builder uses.
//!
//! The rules, which exist because a hard link and its source are one file:
//!
//! - A copy is made only when the link failed for a reason that means links are not possible here (another volume,
//!   not supported, no permission). "Already exists" is never one: the target is then looked at, not copied onto.
//! - A target is never opened for writing. A copy is written to a temporary name beside the target and renamed
//!   over it, so a target that is a hard link of the source (or of any file a Mod or the game owns) keeps its
//!   content and only the directory entry is replaced.
//! - A target that is already a hard link of the source is kept as it is.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// What [`link_or_copy`] left at the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    /// The target is a hard link of the source.
    Linked,
    /// The target is a copy of the source.
    Copied,
}

/// The device and file number of `path` (Unix), or the volume and file index (Windows). Links are followed.
fn identity(path: &Path) -> io::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path)?;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        let file = fs::File::open(path)?;
        let info = winapi_util::file::information(&file)?;
        Ok((info.volume_serial_number(), info.file_index()))
    }
}

/// Whether `a` and `b` are the same file: two hard links of one file, or one path twice.
///
/// # Errors
/// When either path cannot be read (a path that does not exist included).
pub fn same_file(a: &Path, b: &Path) -> io::Result<bool> {
    Ok(identity(a)? == identity(b)?)
}

/// Whether `error` means that a hard link cannot be made at this place, so that a copy is the right answer:
/// the target is on another volume, the file system has no hard links, or the link is not allowed.
#[must_use]
pub fn link_unavailable(error: &io::Error) -> bool {
    use io::ErrorKind::{CrossesDevices, PermissionDenied, TooManyLinks, Unsupported};
    if matches!(
        error.kind(),
        CrossesDevices | PermissionDenied | Unsupported | TooManyLinks
    ) {
        return true;
    }
    // Codes that std does not map to a kind everywhere: Windows ERROR_INVALID_FUNCTION (FAT, exFAT) and
    // ERROR_NOT_SUPPORTED; Unix EOPNOTSUPP.
    let Some(code) = error.raw_os_error() else {
        return false;
    };
    if cfg!(windows) {
        matches!(code, 1 | 50)
    } else if cfg!(target_os = "macos") {
        matches!(code, 45 | 102)
    } else {
        code == 95
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A name beside `target` that no other call, thread or process uses.
fn sibling(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".nvmod-tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    target.with_file_name(name)
}

/// Copy `from` over `to` through a temporary file and a rename: `to` is never opened.
fn copy_replacing(from: &Path, to: &Path) -> io::Result<()> {
    let temp = sibling(to);
    let made = (|| {
        let mut source = fs::File::open(from)?;
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        io::copy(&mut source, &mut out)?;
        out.set_permissions(source.metadata()?.permissions())?;
        drop(out);
        fs::rename(&temp, to)
    })();
    if made.is_err() {
        let _ = fs::remove_file(&temp);
    }
    made
}

/// Hard-link `from` over `to` through a temporary name and a rename: the old `to` is replaced whole.
fn link_replacing(
    from: &Path,
    to: &Path,
    link: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let temp = sibling(to);
    link(from, &temp)?;
    fs::rename(&temp, to).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

/// Put `from` at `to`: a hard link when `copy_only` is off and links are possible, else a copy.
///
/// A `to` that exists is never written into. A hard link of `from` is kept (or, for `copy_only`, replaced by a
/// copy); any other file is replaced through a temporary name and a rename.
///
/// # Errors
/// The I/O error of a link that failed for a reason that is not [`link_unavailable`] (a missing source, say), or of
/// the copy.
pub fn link_or_copy(from: &Path, to: &Path, copy_only: bool) -> io::Result<Placed> {
    link_or_copy_with(from, to, copy_only, &|a, b| fs::hard_link(a, b))
}

/// [`link_or_copy`] with the way of making a link given, so a test can make links fail the way a volume does.
///
/// # Errors
/// As [`link_or_copy`].
pub fn link_or_copy_with(
    from: &Path,
    to: &Path,
    copy_only: bool,
    link: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> io::Result<Placed> {
    if copy_only {
        copy_replacing(from, to)?;
        return Ok(Placed::Copied);
    }
    match link(from, to) {
        Ok(()) => Ok(Placed::Linked),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if same_file(from, to).unwrap_or(false) {
                return Ok(Placed::Linked);
            }
            match link_replacing(from, to, link) {
                Ok(()) => Ok(Placed::Linked),
                Err(e) if link_unavailable(&e) => {
                    copy_replacing(from, to)?;
                    Ok(Placed::Copied)
                }
                Err(e) => Err(e),
            }
        }
        Err(e) if link_unavailable(&e) => {
            copy_replacing(from, to)?;
            Ok(Placed::Copied)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nvmod_testkit::TempDir;

    fn read(p: &Path) -> Vec<u8> {
        fs::read(p).unwrap()
    }

    #[test]
    fn a_target_that_is_a_hard_link_of_the_source_keeps_the_source_whole() {
        let dir = TempDir::new("links-same");
        let (from, to) = (dir.path().join("game.esm"), dir.path().join("staged.esm"));
        fs::write(&from, b"game bytes").unwrap();
        fs::hard_link(&from, &to).unwrap();
        assert_eq!(link_or_copy(&from, &to, false).unwrap(), Placed::Linked);
        assert_eq!(read(&from), b"game bytes");
        assert!(same_file(&from, &to).unwrap());
        // Wanted as a copy, the link is replaced by a copy and the source is still whole.
        assert_eq!(link_or_copy(&from, &to, true).unwrap(), Placed::Copied);
        assert_eq!(read(&from), b"game bytes");
        assert_eq!(read(&to), b"game bytes");
        assert!(!same_file(&from, &to).unwrap());
    }

    #[test]
    fn a_target_that_is_another_file_is_replaced_not_written_into() {
        let dir = TempDir::new("links-other");
        let (from, to, other) = (
            dir.path().join("a"),
            dir.path().join("b"),
            dir.path().join("c"),
        );
        fs::write(&from, b"new").unwrap();
        fs::write(&other, b"owned elsewhere").unwrap();
        fs::hard_link(&other, &to).unwrap();
        assert_eq!(link_or_copy(&from, &to, false).unwrap(), Placed::Linked);
        assert!(same_file(&from, &to).unwrap());
        assert_eq!(
            read(&other),
            b"owned elsewhere",
            "the old file is untouched"
        );
        // Nothing is left beside the target.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[test]
    fn a_link_that_cannot_be_made_here_falls_back_to_a_copy() {
        let dir = TempDir::new("links-fallback");
        let (from, to) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&from, b"bytes").unwrap();
        for kind in [
            io::ErrorKind::CrossesDevices,
            io::ErrorKind::Unsupported,
            io::ErrorKind::PermissionDenied,
        ] {
            let _ = fs::remove_file(&to);
            let placed =
                link_or_copy_with(&from, &to, false, &|_, _| Err(io::Error::from(kind))).unwrap();
            assert_eq!(placed, Placed::Copied, "{kind:?}");
            assert_eq!(read(&to), b"bytes");
            assert!(!same_file(&from, &to).unwrap());
        }
    }

    #[test]
    fn a_link_that_failed_for_another_reason_is_an_error_not_a_copy() {
        let dir = TempDir::new("links-error");
        let (from, to) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&from, b"bytes").unwrap();
        let failed = link_or_copy_with(&from, &to, false, &|_, _| {
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        assert!(failed.is_err());
        assert!(!to.exists(), "no copy was made");
    }

    #[test]
    fn the_error_codes_that_mean_no_links_are_recognised() {
        assert!(link_unavailable(&io::Error::from(
            io::ErrorKind::CrossesDevices
        )));
        assert!(!link_unavailable(&io::Error::from(
            io::ErrorKind::AlreadyExists
        )));
        assert!(!link_unavailable(&io::Error::from(io::ErrorKind::NotFound)));
        #[cfg(target_os = "linux")]
        assert!(link_unavailable(&io::Error::from_raw_os_error(95)));
    }
}
