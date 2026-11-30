// SPDX-License-Identifier: GPL-3.0-only
//! Pinned snapshots: a snapshot someone else depends on (a saved version of a profile, a known-stable setup) is
//! listed in `pinned.json` beside the profile's snapshots, and `prune` never removes it. A pin names an id; the
//! snapshot stays an ordinary snapshot that `list`, `verify` and `restore` handle as before.

use crate::{Error, backups_dir, io, read_manifest};
use nvmod_instance::NvmodInstance;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

/// The schema version of `pinned.json`.
pub const PINS_SCHEMA: u32 = 1;
/// The file name, in the profile's backup folder.
pub const PINS_FILE: &str = "pinned.json";

#[derive(Serialize, Deserialize)]
struct Pins {
    schema_version: u32,
    pinned: Vec<String>,
}

fn pins_path(instance: &NvmodInstance, profile: &str) -> PathBuf {
    backups_dir(instance, profile).join(PINS_FILE)
}

/// The ids pinned for `profile`. A missing or unreadable file pins nothing: `prune` then behaves as it always did.
#[must_use]
pub fn pinned(instance: &NvmodInstance, profile: &str) -> BTreeSet<String> {
    fs::read_to_string(pins_path(instance, profile))
        .ok()
        .and_then(|text| serde_json::from_str::<Pins>(&text).ok())
        .filter(|p| p.schema_version == PINS_SCHEMA)
        .map_or_else(BTreeSet::new, |p| p.pinned.into_iter().collect())
}

fn write(instance: &NvmodInstance, profile: &str, ids: &BTreeSet<String>) -> Result<(), Error> {
    let path = pins_path(instance, profile);
    let text = serde_json::to_string_pretty(&Pins {
        schema_version: PINS_SCHEMA,
        pinned: ids.iter().cloned().collect(),
    })
    .map_err(|e| Error::Failed(e.to_string()))?;
    let temp = path.with_extension("json.tmp");
    fs::write(&temp, text.as_bytes())
        .and_then(|()| fs::rename(&temp, &path))
        .map_err(|e| Error::Failed(io(&path, &e)))
}

/// Pins the snapshot `id` of `profile`, so `prune` keeps it. Pinning twice is fine.
///
/// # Errors
/// `Refused` when there is no snapshot of nvmod's own with that id; `Failed` when the file cannot be written.
pub fn pin(instance: &NvmodInstance, profile: &str, id: &str) -> Result<(), Error> {
    let dir = backups_dir(instance, profile).join(id);
    if !dir.is_dir() || read_manifest(&dir).is_err() {
        return Err(Error::Refused(format!(
            "`{id}` is not a snapshot of profile `{profile}`"
        )));
    }
    let mut ids = pinned(instance, profile);
    if ids.insert(id.to_owned()) {
        write(instance, profile, &ids)?;
    }
    Ok(())
}

/// Lets go of the pin on `id`: `prune` treats the snapshot like any other again. Unpinning an id that is not
/// pinned is fine.
///
/// # Errors
/// `Failed` when the file cannot be written.
pub fn unpin(instance: &NvmodInstance, profile: &str, id: &str) -> Result<(), Error> {
    let mut ids = pinned(instance, profile);
    if ids.remove(id) {
        write(instance, profile, &ids)?;
    }
    Ok(())
}

/// Removes the snapshot `id` of `profile` from disk.
///
/// # Errors
/// `Refused` when the snapshot is pinned (unpin it first) or does not exist; `Failed` when the folder cannot be
/// removed.
pub fn remove(instance: &NvmodInstance, profile: &str, id: &str) -> Result<(), Error> {
    if pinned(instance, profile).contains(id) {
        return Err(Error::Refused(format!("snapshot `{id}` is pinned")));
    }
    let dir = backups_dir(instance, profile).join(id);
    if id.is_empty() || id.contains(['/', '\\']) || id.starts_with('.') || !dir.is_dir() {
        return Err(Error::Refused(format!(
            "`{id}` is not a snapshot of profile `{profile}`"
        )));
    }
    fs::remove_dir_all(&dir).map_err(|e| Error::Failed(io(&dir, &e)))
}
