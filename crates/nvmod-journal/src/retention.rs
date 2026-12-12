// SPDX-License-Identifier: GPL-3.0-only
//! Retention of the journal and the trash. What a change removes or replaces goes to
//! `<instance>/.nvmod/trash/<journal id>/` so a rollback can bring it back; this module is what removes it for
//! good. One pass keeps, per Profile, the newest [`Policy::keep_entries`] journal entries and every entry younger
//! than [`Policy::keep_days`] days, and removes the rest together with their trash folders. The entries of a
//! Profile that no longer exists (it was deleted or renamed) are kept by their age alone: nothing new will ever
//! push them out, and a deleted Profile is the largest thing the trash holds. A kept entry keeps its
//! trash, so its rollback still restores byte for byte. Trash folders without a journal entry go too, and the
//! folders of `.nvmod/trash/downloads/` follow the same age rule.
//!
//! The pass never touches an entry that is still `in-progress` or one it cannot read, and it removes nothing
//! outside `.nvmod/journal` and `.nvmod/trash`. [`crate::complete`] runs it after every journaled change through
//! [`after_change`], which skips the walk while nothing can be old enough.

use crate::{at_ms_from_id, journal_root, read_ids, read_journal, write_atomic};
use nvmod_instance::NvmodInstance;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// How many of the newest journal entries of a Profile are kept whatever their age.
pub const DEFAULT_KEEP_ENTRIES: usize = 20;
/// How many days a journal entry, its trash and a forgotten download are kept.
pub const DEFAULT_KEEP_DAYS: u32 = 14;

const DAY_MS: u64 = 86_400_000;
/// The automatic pass walks the journal at most this often, so a run of small changes pays for one walk.
const MIN_INTERVAL_MS: u64 = 3_600_000;
const POLICY_FILE: &str = "retention.json";
const STATE_FILE: &str = "retention-state.json";
const DOWNLOADS: &str = "downloads";

/// What is kept. Read from `.nvmod/retention.json`; a missing key takes its default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Policy {
    /// The newest this many completed entries of each Profile that exists are kept whatever their age.
    pub keep_entries: usize,
    /// Every entry, and every forgotten download, younger than this many days is kept.
    pub keep_days: u32,
}

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            keep_entries: DEFAULT_KEEP_ENTRIES,
            keep_days: DEFAULT_KEEP_DAYS,
        }
    }
}

impl Policy {
    fn keep_ms(self) -> u64 {
        u64::from(self.keep_days) * DAY_MS
    }
}

/// The policy of the Instance; the defaults when `.nvmod/retention.json` is missing or cannot be read.
#[must_use]
pub fn load_policy(instance: &NvmodInstance) -> Policy {
    fs::read_to_string(instance.root.join(".nvmod").join(POLICY_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// What a pass removes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// What the policy does not keep, trash folders without a journal entry and old forgotten downloads.
    Retain(Policy),
    /// The whole trash: every trash folder and every forgotten download. Of each Profile the journal entries up
    /// to the newest one that has files in the trash go with it, because an older entry cannot be rolled back
    /// across one whose files are gone; newer entries stay.
    Empty,
}

/// The sort of thing a pass removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// A journal entry, with its trash folder when it has one.
    Entry,
    /// A trash folder that has no journal entry.
    Orphan,
    /// A folder of `.nvmod/trash/downloads/`.
    Download,
}

/// One thing a pass removed, or would remove in a dry run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Removed {
    /// What it is.
    pub what: What,
    /// The journal id, or the folder name under the trash.
    pub id: String,
    /// The Profile of a journal entry (empty otherwise).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub profile: String,
    /// The kind of change of a journal entry (empty otherwise).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kind: String,
    /// The label of a journal entry (empty when it has none).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// When it was made, in milliseconds since the Unix epoch (0 when that cannot be told).
    pub at_ms: u64,
    /// The size of its files in the trash, in bytes.
    pub bytes: u64,
}

/// What a pass found and did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    /// Whether nothing was removed (`removed` is then what a real pass would remove).
    pub dry_run: bool,
    /// Whether the pass emptied the trash ([`Mode::Empty`]).
    pub emptied: bool,
    /// The newest entries of a Profile that are kept whatever their age.
    pub keep_entries: usize,
    /// The days an entry and its trash are kept.
    pub keep_days: u32,
    /// The size of `.nvmod/trash` before the pass, in bytes. Files are counted at their own size: a trashed
    /// Staging tree is made of hard links to Mod files, so removing it frees less than it measures.
    pub trash_bytes: u64,
    /// The number of files in `.nvmod/trash` before the pass.
    pub trash_files: u64,
    /// The number of journal entries before the pass.
    pub journal_entries: usize,
    /// The entries that are still in progress or cannot be read: never touched, and neither is their trash.
    pub untouched: Vec<String>,
    /// What was removed, or would be in a dry run: entries newest first, then orphans, then downloads.
    pub removed: Vec<Removed>,
    /// The bytes of `removed`.
    pub freed_bytes: u64,
    /// What could not be removed, each with its reason. Empty in a dry run.
    pub failures: Vec<String>,
}

/// The time now in milliseconds since the Unix epoch, or `NVMOD_NOW` (whole Unix seconds) when it is set, which
/// tests use as a clock (as `nvmod-backup` does).
#[must_use]
pub fn now_ms() -> u64 {
    if let Some(fake) = std::env::var("NVMOD_NOW")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        return fake.saturating_mul(1000);
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The bytes and the number of files under `path` (nothing when it does not exist). Links are not followed.
fn measure(path: &Path) -> (u64, u64) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (0, 0);
    };
    if !meta.is_dir() {
        return (meta.len(), 1);
    }
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|child| measure(&child.path()))
        .fold((0, 0), |sum, part| (sum.0 + part.0, sum.1 + part.1))
}

/// The names in `dir`, sorted (none when it does not exist).
fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    all.sort();
    all
}

/// Remove `root/name`, which must be a direct child of `root`: a folder with everything in it, or a file. A name
/// that is gone already is fine.
fn remove(root: &Path, name: &str) -> Result<(), String> {
    let mut parts = Path::new(name).components();
    if !matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    ) {
        return Err(format!("`{name}` is not a name in {}", root.display()));
    }
    let path = root.join(name);
    let removed = match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => Err(e),
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(&path),
        Ok(_) => fs::remove_file(&path),
    };
    removed.map_err(|e| format!("{}: {e}", path.display()))
}

/// When the folder `name` of the downloads trash was made: the milliseconds its name starts with, else the time
/// the folder was last changed, else 0.
fn download_at_ms(dir: &Path, name: &str) -> u64 {
    let from_name = at_ms_from_id(name);
    if from_name > 0 {
        return from_name;
    }
    fs::symlink_metadata(dir.join(name))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// What the automatic pass remembers, in `.nvmod/retention-state.json`: when it last walked the journal and
/// before when nothing more can be due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    checked_ms: u64,
    next_ms: u64,
    policy: Policy,
}

fn state_file(instance: &NvmodInstance) -> PathBuf {
    instance.root.join(".nvmod").join(STATE_FILE)
}

fn trash_root(instance: &NvmodInstance) -> PathBuf {
    instance.root.join(".nvmod").join("trash")
}

/// Run one pass at the time `now_ms` and measure the trash. With `dry_run` nothing is removed or written and the
/// report says what a real pass would remove.
///
/// A thing that cannot be removed is listed in [`Report::failures`] and the pass goes on with the next one.
#[must_use]
pub fn pass(instance: &NvmodInstance, mode: Mode, now_ms: u64, dry_run: bool) -> Report {
    run(instance, mode, now_ms, dry_run, true)
}

#[allow(clippy::too_many_lines)]
fn run(instance: &NvmodInstance, mode: Mode, now_ms: u64, dry_run: bool, sizes: bool) -> Report {
    let journal = journal_root(instance);
    let trash = trash_root(instance);
    let policy = match mode {
        Mode::Retain(policy) => policy,
        Mode::Empty => load_policy(instance),
    };
    let size_of = |path: &Path| if sizes { measure(path) } else { (0, 0) };
    let mut report = Report {
        dry_run,
        emptied: mode == Mode::Empty,
        keep_entries: policy.keep_entries,
        keep_days: policy.keep_days,
        trash_bytes: 0,
        trash_files: 0,
        journal_entries: 0,
        untouched: Vec::new(),
        removed: Vec::new(),
        freed_bytes: 0,
        failures: Vec::new(),
    };
    // The oldest thing that stays and that time alone can make due.
    let mut oldest_kept: Option<u64> = None;
    let mut keep = |at: u64| oldest_kept = Some(oldest_kept.map_or(at, |old: u64| old.min(at)));

    // Journal entries, newest first. Per Profile what goes is always the oldest part of its history: once one
    // entry goes, every older one of that Profile goes too, so a rollback never steps over a gap.
    let mut ids = read_ids(instance);
    ids.sort();
    // The number protects the history of a Profile that exists (and the Instance's own entries, which name no
    // Profile). A Profile that is gone gets no new entries, so its old ones would stay for ever.
    let live: HashSet<String> = instance.profiles().into_iter().collect();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut cut: HashSet<String> = HashSet::new();
    let mut measured: HashMap<String, (u64, u64)> = HashMap::new();
    for id in ids.into_iter().rev() {
        let dir = journal.join(&id);
        if !dir.is_dir() {
            continue;
        }
        report.journal_entries += 1;
        let entry = match read_journal(&dir.join("journal.json")) {
            Ok(entry) if entry.status != "in-progress" => entry,
            _ => {
                report.untouched.push(id);
                continue;
            }
        };
        let at = entry.at_ms.unwrap_or_else(|| at_ms_from_id(&id));
        let size = size_of(&trash.join(&id));
        measured.insert(id.clone(), size);
        let rank = seen.entry(entry.profile.clone()).or_insert(0);
        let due = match mode {
            Mode::Retain(policy) => {
                let protected = entry.profile.is_empty() || live.contains(&entry.profile);
                !(protected && *rank < policy.keep_entries)
                    && now_ms.saturating_sub(at) >= policy.keep_ms()
            }
            Mode::Empty => size.1 > 0,
        };
        *rank += 1;
        if due {
            cut.insert(entry.profile.clone());
        }
        if cut.contains(&entry.profile) {
            report.removed.push(Removed {
                what: What::Entry,
                id,
                profile: entry.profile,
                kind: entry.kind,
                label: entry.label,
                at_ms: at,
                bytes: size.0,
            });
        } else {
            keep(at);
        }
    }

    // The trash: a folder of a journal entry goes with its entry, one without an entry goes now.
    let downloads = trash.join(DOWNLOADS);
    for name in names(&trash) {
        if name == DOWNLOADS {
            continue;
        }
        let owned = journal.join(&name).is_dir();
        let size = match measured.get(&name) {
            Some(size) => *size,
            None => size_of(&trash.join(&name)),
        };
        report.trash_bytes += size.0;
        report.trash_files += size.1;
        if !owned {
            report.removed.push(Removed {
                what: What::Orphan,
                at_ms: at_ms_from_id(&name),
                id: name,
                profile: String::new(),
                kind: String::new(),
                label: String::new(),
                bytes: size.0,
            });
        }
    }
    for name in names(&downloads) {
        let at = download_at_ms(&downloads, &name);
        let size = size_of(&downloads.join(&name));
        report.trash_bytes += size.0;
        report.trash_files += size.1;
        let due = match mode {
            Mode::Retain(policy) => now_ms.saturating_sub(at) >= policy.keep_ms(),
            Mode::Empty => true,
        };
        if due {
            report.removed.push(Removed {
                what: What::Download,
                id: name,
                profile: String::new(),
                kind: String::new(),
                label: String::new(),
                at_ms: at,
                bytes: size.0,
            });
        } else {
            keep(at);
        }
    }

    if !dry_run {
        let planned = std::mem::take(&mut report.removed);
        for item in planned {
            // The journal entry first: a stop between the two leaves a trash folder without an entry, which the
            // next pass removes, and never an entry whose rollback would find its files gone.
            let done = match item.what {
                What::Entry => remove(&journal, &item.id).and_then(|()| remove(&trash, &item.id)),
                What::Orphan => remove(&trash, &item.id),
                What::Download => remove(&downloads, &item.id),
            };
            match done {
                Ok(()) => report.removed.push(item),
                Err(why) => report.failures.push(why),
            }
        }
        let due_ms = oldest_kept
            .unwrap_or(now_ms)
            .saturating_add(policy.keep_ms());
        let state = State {
            checked_ms: now_ms,
            // After a failure, and while old entries are kept only by their number, look again in a while.
            next_ms: if report.failures.is_empty() {
                due_ms.max(now_ms.saturating_add(MIN_INTERVAL_MS))
            } else {
                now_ms.saturating_add(MIN_INTERVAL_MS)
            },
            policy,
        };
        let written = serde_json::to_string(&state)
            .map_err(|e| e.to_string())
            .and_then(|text| write_atomic(&state_file(instance), text.as_bytes()));
        if let Err(why) = written {
            report.failures.push(why);
        }
    }
    report.freed_bytes = report.removed.iter().map(|r| r.bytes).sum();
    report
}

/// The automatic pass, which [`crate::complete`] runs after every journaled change: the policy of the Instance at
/// the time [`now_ms`]. A failure is logged as a warning and never returned, so it cannot fail the change.
pub fn after_change(instance: &NvmodInstance) {
    let _ = after_change_at(instance, now_ms());
}

/// [`after_change`] at the time `now_ms`. Returns `None` when the walk was skipped: the last pass found that
/// nothing can be due before a time that has not come yet (at the earliest an hour later). The trash is not
/// measured, so the sizes of the report are 0.
pub fn after_change_at(instance: &NvmodInstance, now_ms: u64) -> Option<Report> {
    let policy = load_policy(instance);
    let state: Option<State> = fs::read_to_string(state_file(instance))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    if state.is_some_and(|s| s.policy == policy && s.checked_ms <= now_ms && now_ms < s.next_ms) {
        return None;
    }
    let report = run(instance, Mode::Retain(policy), now_ms, false, false);
    for why in &report.failures {
        tracing::warn!(
            op = "retention",
            "the journal and trash retention could not finish: {why}"
        );
    }
    if !report.removed.is_empty() {
        tracing::info!(
            op = "retention",
            "removed {} old journal entries and trash folders",
            report.removed.len()
        );
    }
    Some(report)
}

/// Why the journal `id` cannot be used: it is not there. An id that looks like one nvmod made was most likely
/// removed by the retention, so the reason says so with the numbers.
pub(crate) fn gone(instance: &NvmodInstance, id: &str) -> String {
    if at_ms_from_id(id) == 0 {
        return format!("there is no journal `{id}`");
    }
    let policy = load_policy(instance);
    format!(
        "journal `{id}` is no longer kept and cannot be rolled back: a change older than {} days is removed with \
         its trash, except the newest {} of a Profile that exists",
        policy.keep_days, policy.keep_entries
    )
}
