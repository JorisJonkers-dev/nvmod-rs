// SPDX-License-Identifier: GPL-3.0-only
//! The trash of an Instance and the journal that owns it. What a change removes or replaces is kept under
//! `.nvmod/trash` so a rollback can bring it back, for a limited time: a journal entry older than
//! [`DEFAULT_KEEP_DAYS`] days that is not among the newest [`DEFAULT_KEEP_ENTRIES`] of its Profile is removed with
//! its trash (`.nvmod/retention.json` sets other numbers). That pass runs by itself after every journaled change;
//! [`pass`] reports the size of the trash and what the next pass would remove, runs the pass now, or empties the
//! trash.

use crate::{CancelToken, ErrorKind, Event, JobError, Outcome, Progress};
use nvmod_journal::retention::{self, Mode};
pub use nvmod_journal::retention::{
    DEFAULT_KEEP_DAYS, DEFAULT_KEEP_ENTRIES, Policy, Removed, Report, What,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

const PASS: &str = "trash.pass";

/// What [`pass`] does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Measure the trash and say what a pass would remove. Nothing is changed.
    #[default]
    Report,
    /// Remove what the policy no longer keeps: old journal entries with their trash, trash folders without a
    /// journal entry and old forgotten downloads.
    Clean,
    /// Remove the whole trash. Of each Profile the journal entries up to the newest one with files in the trash
    /// go with it and can no longer be rolled back; newer entries stay.
    Empty,
}

/// What [`pass`] needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassRequest {
    /// The Instance folder.
    pub instance: PathBuf,
    /// What to do; [`Action::Report`] when absent.
    #[serde(default)]
    pub action: Action,
    /// For `clean` and `empty`: remove nothing and report what would go.
    #[serde(default)]
    pub dry_run: bool,
    /// The newest entries of a Profile to keep, for this pass only; the Instance's policy when absent.
    #[serde(default)]
    pub keep_entries: Option<usize>,
    /// The days to keep an entry, for this pass only; the Instance's policy when absent.
    #[serde(default)]
    pub keep_days: Option<u32>,
    /// The time of the pass in milliseconds since the Unix epoch; the clock when absent.
    #[serde(default)]
    pub now_ms: Option<u64>,
}

/// Report on the trash of the Instance, run the retention pass now, or empty the trash. The report holds the
/// size of the trash before the pass (`trash_bytes`), what was removed or would be (`removed`, `freed_bytes`) and
/// the entries left alone because they are in progress or unreadable (`untouched`).
///
/// # Errors
/// [`ErrorKind::Refused`] when the folder is not an Instance; [`ErrorKind::Failed`] when something could not be
/// removed (everything else that was due is removed).
pub fn pass(
    request: &PassRequest,
    progress: &mut dyn Progress,
    cancel: &CancelToken,
) -> Result<Outcome<Report>, JobError> {
    let _scope = cancel.scope();
    if cancel.is_cancelled() {
        return Ok(Outcome::Cancelled);
    }
    let dry_run = request.dry_run || request.action == Action::Report;
    let instance = crate::open(&request.instance, !dry_run, PASS)?;
    if cancel.is_cancelled() {
        return Ok(Outcome::Cancelled);
    }
    progress.report(&Event::step("trash-pass", "trash.pass.walking"));
    let mode = if request.action == Action::Empty {
        Mode::Empty
    } else {
        let mut policy = retention::load_policy(&instance);
        if let Some(n) = request.keep_entries {
            policy.keep_entries = n;
        }
        if let Some(n) = request.keep_days {
            policy.keep_days = n;
        }
        Mode::Retain(policy)
    };
    if cancel.is_cancelled() {
        return Ok(Outcome::Cancelled);
    }
    let now_ms = request.now_ms.unwrap_or_else(retention::now_ms);
    let report = retention::pass(&instance, mode, now_ms, dry_run);
    if let Some(first) = report.failures.first() {
        return Err(JobError::new(
            ErrorKind::Failed,
            PASS,
            format!(
                "{} thing(s) of the trash could not be removed ({} were): {first}",
                report.failures.len(),
                report.removed.len()
            ),
        ));
    }
    Ok(Outcome::Done(report))
}
