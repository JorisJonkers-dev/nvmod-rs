// SPDX-License-Identifier: GPL-3.0-only
//! `nvmod trash [clean|empty]`: the size of `.nvmod/trash`, what the retention pass would remove, the pass run
//! by hand, and emptying the trash. The pass itself runs after every journaled change (see `nvmod-journal`).

use crate::{OK, REFUSED, USAGE, args::Args};
use nvmod_api::trash::{Action, PassRequest, Removed, Report, What};
use nvmod_api::{NoProgress, Outcome};
use std::io::Write;
use std::path::PathBuf;

const USAGE_TEXT: &str = "usage: nvmod trash --instance <dir> [--keep <n>] [--days <n>] [--json]
       nvmod trash clean --instance <dir> [--keep <n>] [--days <n>] [--dry-run] [--json]
       nvmod trash empty --instance <dir> [--dry-run] [--json]";

/// `bytes` in the largest binary unit that keeps it at 1 or more, with one decimal: `1.5 GiB`.
fn human(bytes: u64) -> String {
    const UNITS: [(&str, u64); 4] = [
        ("TiB", 1 << 40),
        ("GiB", 1 << 30),
        ("MiB", 1 << 20),
        ("KiB", 1 << 10),
    ];
    for (name, unit) in UNITS {
        if bytes >= unit {
            let tenths = u128::from(bytes) * 10 / u128::from(unit);
            return format!("{}.{} {name}", tenths / 10, tenths % 10);
        }
    }
    format!("{bytes} B")
}

fn describe(item: &Removed) -> String {
    match item.what {
        What::Entry => {
            let label = if item.label.is_empty() {
                String::new()
            } else {
                format!(" ({})", item.label)
            };
            format!(
                "{}  {} change of profile `{}`{label}",
                item.id, item.kind, item.profile
            )
        }
        What::Orphan => format!("{}  trash folder without a journal entry", item.id),
        What::Download => format!("downloads/{}  forgotten download", item.id),
    }
}

fn print_text(out: &mut dyn Write, report: &Report) {
    let _ = writeln!(
        out,
        "nvmod trash: .nvmod/trash holds {} in {} file(s); the journal has {} entries",
        human(report.trash_bytes),
        report.trash_files,
        report.journal_entries
    );
    let _ = writeln!(
        out,
        "  kept for rollback: the newest {} changes of each profile and every change of the last {} days; \
         older ones are removed with their trash after a change",
        report.keep_entries, report.keep_days
    );
    let entries = report
        .removed
        .iter()
        .filter(|r| r.what == What::Entry)
        .count();
    let folders = report.removed.len() - entries;
    let verb = match (report.dry_run, report.emptied) {
        (true, true) => "emptying the trash would remove",
        (true, false) => "a pass would remove",
        (false, _) => "removed",
    };
    let _ = writeln!(
        out,
        "  {verb} {entries} journal entries and {folders} other trash folder(s), {}",
        human(report.freed_bytes)
    );
    // Only what holds files is listed: an old list change has an entry and nothing in the trash.
    for item in report.removed.iter().filter(|r| r.bytes > 0) {
        let _ = writeln!(out, "    {:>10}  {}", human(item.bytes), describe(item));
    }
    if !report.untouched.is_empty() {
        let _ = writeln!(
            out,
            "  left alone (in progress or unreadable): {}",
            report.untouched.join(", ")
        );
    }
}

pub(crate) fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let args = match Args::parse(args, &["json", "dry-run"], &["instance", "keep", "days"]) {
        Ok(a) if a.option("instance").is_some() && a.positional.len() <= 1 => a,
        Ok(_) => {
            let _ = writeln!(err, "{USAGE_TEXT}");
            return USAGE;
        }
        Err(why) => {
            let _ = writeln!(err, "nvmod trash: {why}\n{USAGE_TEXT}");
            return USAGE;
        }
    };
    let action = match args.positional.first().map(String::as_str) {
        None => Action::Report,
        Some("clean") => Action::Clean,
        Some("empty") => Action::Empty,
        Some(other) => {
            let _ = writeln!(
                err,
                "nvmod trash: `{other}` is not clean or empty\n{USAGE_TEXT}"
            );
            return USAGE;
        }
    };
    let keep = args.option("keep").map(str::parse::<usize>);
    let days = args.option("days").map(str::parse::<u32>);
    // The numbers belong to the rule; emptying keeps nothing, and a report is a dry run already.
    let misplaced = (action == Action::Empty && (keep.is_some() || days.is_some()))
        || (action == Action::Report && args.flag("dry-run"));
    if misplaced || matches!(keep, Some(Err(_))) || matches!(days, Some(Err(_))) {
        let _ = writeln!(err, "{USAGE_TEXT}");
        return USAGE;
    }
    let request = PassRequest {
        instance: PathBuf::from(args.option("instance").unwrap_or_default()),
        action,
        dry_run: args.flag("dry-run"),
        keep_entries: keep.and_then(Result::ok),
        keep_days: days.and_then(Result::ok),
        now_ms: None,
    };
    match nvmod_api::trash::pass(&request, &mut NoProgress, &crate::process_token()) {
        Ok(Outcome::Done(report)) => {
            if args.flag("json") {
                let mut value = serde_json::to_value(&report).unwrap_or_default();
                if let Some(map) = value.as_object_mut() {
                    map.insert("schema_version".to_owned(), 1.into());
                }
                let _ = writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_default()
                );
            } else {
                print_text(out, &report);
            }
            OK
        }
        Ok(Outcome::Cancelled) => REFUSED,
        Err(e) => crate::job_failure("trash", &e, err),
    }
}

#[cfg(test)]
mod tests {
    use super::human;

    #[test]
    fn a_size_is_written_in_the_largest_unit_with_one_decimal() {
        assert_eq!(human(0), "0 B");
        assert_eq!(human(1023), "1023 B");
        assert_eq!(human(1536), "1.5 KiB");
        assert_eq!(human(23 * (1 << 30)), "23.0 GiB");
        assert_eq!(human(3 << 40), "3.0 TiB");
    }
}
