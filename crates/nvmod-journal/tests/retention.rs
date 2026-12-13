// SPDX-License-Identifier: GPL-3.0-only
//! The retention pass of the journal and the trash, on a clock the tests set. Journal entries are written by
//! hand at chosen times, so nothing sleeps; every file is synthetic.

use nvmod_instance::NvmodInstance;
use nvmod_journal::retention::{Mode, Policy, What, after_change_at, load_policy, pass};
use nvmod_journal::{RollbackError, begin_kind, complete, list, load, redo, restore_to, rollback};
use nvmod_testkit::{BaseBuilder, TempDir, snapshot, write_file};
use nvmod_testkit::{covers, ids};
use std::fs;
use std::path::PathBuf;

const DAY: u64 = 86_400_000;
const HOUR: u64 = 3_600_000;
/// The time the tests call now: a round number far from the real clock.
const NOW: u64 = 2_000_000_000_000;

struct Scratch {
    _base: TempDir,
    _tmp: TempDir,
    instance: NvmodInstance,
    made: u64,
    /// The time the ages of the entries count back from.
    now: u64,
}

impl Scratch {
    fn new() -> Scratch {
        let base = TempDir::new("ret-base");
        BaseBuilder::steam().write(base.path());
        let tmp = TempDir::new("ret-inst");
        let instance = NvmodInstance::create(&tmp.path().join("fnv"), base.path()).expect("create");
        instance.create_profile("Default").expect("Default");
        instance.create_profile("Other").expect("Other");
        Scratch {
            _base: base,
            _tmp: tmp,
            instance,
            made: 0,
            now: NOW,
        }
    }

    fn root(&self) -> PathBuf {
        self.instance.root.clone()
    }

    fn journal(&self, id: &str) -> PathBuf {
        self.root().join(".nvmod/journal").join(id)
    }

    fn trash(&self, id: &str) -> PathBuf {
        self.root().join(".nvmod/trash").join(id)
    }

    /// A journal entry of `profile` made `age` before now, as a list change that left nothing in the trash.
    fn entry(&mut self, profile: &str, age: u64, status: &str) -> String {
        self.made += 1;
        let at = self.now - age;
        let id = format!("{at:016}-{:06}-4242", self.made);
        let text = format!(
            r#"{{"schema":1,"id":"{id}","mod":"","profile":"{profile}","status":"{status}","at_ms":{at},"kind":"mods","existed":[false,false,false,false,false],"staging_existed":false}}"#
        );
        write_file(&self.journal(&id), "journal.json", text.as_bytes());
        id
    }

    /// A completed removal of the Mod `name` made `age` before now: the Mod folder lies in the entry's trash,
    /// as `nvmod mods remove` leaves it.
    fn removal(&mut self, profile: &str, age: u64, name: &str, bytes: &[u8]) -> String {
        self.made += 1;
        let at = self.now - age;
        let id = format!("{at:016}-{:06}-4242", self.made);
        let text = format!(
            r#"{{"schema":1,"id":"{id}","mod":"","profile":"{profile}","status":"complete","at_ms":{at},"kind":"lifecycle","existed":[false,false,false,false,false],"staging_existed":false,"ops":[{{"op":"move","from":"mods/{name}","to":".nvmod/trash/{id}/{name}"}}]}}"#
        );
        write_file(&self.journal(&id), "journal.json", text.as_bytes());
        write_file(&self.trash(&id), &format!("{name}/Textures/a.dds"), bytes);
        id
    }

    fn ids(&self, profile: &str) -> Vec<String> {
        list(&self.instance, profile)
            .into_iter()
            .map(|s| s.id)
            .collect()
    }
}

fn keep(entries: usize, days: u32) -> Mode {
    Mode::Retain(Policy {
        keep_entries: entries,
        keep_days: days,
    })
}

#[test]
fn the_defaults_are_twenty_changes_and_fourteen_days() {
    covers(&[ids::safety::retention::POLICY_FILE]);
    let s = Scratch::new();
    assert_eq!(
        load_policy(&s.instance),
        Policy {
            keep_entries: 20,
            keep_days: 14
        }
    );
}

#[test]
fn retention_json_sets_the_numbers_and_a_missing_key_keeps_its_default() {
    covers(&[ids::safety::retention::POLICY_FILE]);
    let s = Scratch::new();
    write_file(&s.root(), ".nvmod/retention.json", br#"{"keep_days": 3}"#);
    assert_eq!(
        load_policy(&s.instance),
        Policy {
            keep_entries: 20,
            keep_days: 3
        }
    );
}

#[test]
fn a_change_younger_than_the_window_is_kept_beyond_the_newest_n() {
    covers(&[ids::safety::retention::REMOVED_WITH_TRASH]);
    let mut s = Scratch::new();
    let old = s.entry("Default", 15 * DAY, "complete");
    let young = s.entry("Default", 13 * DAY, "complete");
    let newest = s.entry("Default", HOUR, "complete");

    let report = pass(&s.instance, keep(1, 14), NOW, false);

    assert_eq!(s.ids("Default"), [young, newest]);
    assert_eq!(report.removed.len(), 1);
    assert_eq!(report.removed[0].id, old);
}

#[test]
fn the_newest_n_of_each_profile_are_kept_whatever_their_age() {
    covers(&[ids::safety::retention::REMOVED_WITH_TRASH]);
    let mut s = Scratch::new();
    let gone = s.entry("Default", 40 * DAY, "complete");
    let kept: Vec<String> = (0..2)
        .map(|i| s.entry("Default", (30 - i) * DAY, "complete"))
        .collect();
    let other = s.entry("Other", 50 * DAY, "complete");

    let _ = pass(&s.instance, keep(2, 14), NOW, false);

    assert_eq!(s.ids("Default"), kept);
    assert_eq!(s.ids("Other"), [other]);
    assert!(!s.journal(&gone).exists());
}

#[test]
fn the_changes_of_a_profile_that_no_longer_exists_are_kept_by_age_alone() {
    covers(&[ids::safety::retention::DELETED_PROFILE]);
    let mut s = Scratch::new();
    let deleted = s.removal("Deleted", 15 * DAY, "profile", b"a whole profile");

    let _ = pass(&s.instance, keep(20, 14), NOW, false);

    assert!(!s.journal(&deleted).exists() && !s.trash(&deleted).exists());
}

#[test]
fn a_young_change_of_a_profile_that_no_longer_exists_is_kept() {
    covers(&[ids::safety::retention::DELETED_PROFILE]);
    let mut s = Scratch::new();
    let deleted = s.removal("Deleted", 13 * DAY, "profile", b"a whole profile");

    let _ = pass(&s.instance, keep(20, 14), NOW, false);

    assert!(s.trash(&deleted).join("profile/Textures/a.dds").is_file());
}

#[test]
fn a_removed_change_takes_its_trash_folder_with_it() {
    covers(&[ids::safety::retention::REMOVED_WITH_TRASH]);
    let mut s = Scratch::new();
    let old = s.removal("Default", 20 * DAY, "Old", b"old bytes");
    let _newer = s.entry("Default", HOUR, "complete");

    let report = pass(&s.instance, keep(1, 14), NOW, false);

    assert!(!s.journal(&old).exists());
    assert!(!s.trash(&old).exists());
    assert_eq!(report.freed_bytes, 9);
    assert_eq!(report.trash_bytes, 9);
}

#[test]
fn a_kept_change_still_rolls_back_byte_for_byte_after_a_pass() {
    covers(&[ids::safety::retention::KEPT_ROLLS_BACK]);
    let mut s = Scratch::new();
    let _old = s.removal("Default", 20 * DAY, "Old", b"old bytes");
    let kept = s.removal("Default", 2 * DAY, "Kept", b"kept bytes");

    let _ = pass(&s.instance, keep(1, 14), NOW, false);
    let report = rollback(&s.instance).expect("rolled back");

    assert_eq!(report.journal, kept);
    assert_eq!(
        fs::read(s.root().join("mods/Kept/Textures/a.dds")).unwrap(),
        b"kept bytes"
    );
}

#[test]
fn restore_to_a_removed_change_is_refused_in_plain_words() {
    covers(&[ids::safety::retention::REMOVED_REFUSED]);
    let mut s = Scratch::new();
    let old = s.entry("Default", 20 * DAY, "complete");
    let _newer = s.entry("Default", HOUR, "complete");
    let _ = pass(&s.instance, keep(1, 14), NOW, false);

    let refused = restore_to(&s.instance, "Default", &old).unwrap_err();

    assert_eq!(
        refused,
        RollbackError::Refused(format!(
            "journal `{old}` is no longer kept and cannot be rolled back: a change older than 14 days is \
             removed with its trash, except the newest 20 of a Profile that exists"
        ))
    );
}

#[test]
fn redo_of_a_removed_change_is_refused_in_plain_words() {
    covers(&[ids::safety::retention::REMOVED_REFUSED]);
    let mut s = Scratch::new();
    let old = s.entry("Default", 20 * DAY, "rolled-back");
    let _newer = s.entry("Default", HOUR, "complete");
    let _ = pass(&s.instance, keep(1, 14), NOW, false);

    let refused = redo(&s.instance, &old).unwrap_err();

    assert!(
        matches!(&refused, RollbackError::Refused(why) if why.contains("is no longer kept")),
        "{refused:?}"
    );
}

#[test]
fn loading_a_removed_change_says_it_is_no_longer_kept() {
    covers(&[ids::safety::retention::REMOVED_REFUSED]);
    let mut s = Scratch::new();
    let old = s.entry("Default", 20 * DAY, "complete");
    let _newer = s.entry("Default", HOUR, "complete");
    let _ = pass(&s.instance, keep(1, 14), NOW, false);

    let why = load(&s.instance, &old).unwrap_err();

    assert!(why.contains("is no longer kept"), "{why}");
}

#[test]
fn rollback_with_every_change_removed_has_nothing_to_roll_back() {
    covers(&[ids::safety::retention::REMOVED_REFUSED]);
    let mut s = Scratch::new();
    let _old = s.removal("Default", 20 * DAY, "Old", b"old");
    let _ = pass(&s.instance, keep(0, 14), NOW, false);

    assert_eq!(
        rollback(&s.instance).unwrap_err(),
        RollbackError::Refused("there is no install to roll back".to_owned())
    );
}

#[test]
fn an_id_that_nvmod_never_made_is_simply_unknown() {
    covers(&[ids::safety::retention::REMOVED_REFUSED]);
    let s = Scratch::new();

    let refused = restore_to(&s.instance, "Default", "nonsense").unwrap_err();

    assert_eq!(
        refused,
        RollbackError::Refused("there is no journal `nonsense`".to_owned())
    );
}

#[test]
fn a_trash_folder_without_a_journal_entry_is_removed() {
    covers(&[ids::safety::retention::ORPHAN_TRASH]);
    let s = Scratch::new();
    let orphan = "0001999999999000-000001-77";
    write_file(&s.trash(orphan), "Mod/a.dds", b"left behind");

    let report = pass(&s.instance, keep(20, 14), NOW, false);

    assert!(!s.trash(orphan).exists());
    assert_eq!(
        (report.removed[0].what, report.removed[0].id.as_str()),
        (What::Orphan, orphan)
    );
}

#[test]
fn a_forgotten_download_older_than_the_window_is_removed() {
    covers(&[ids::safety::retention::DOWNLOADS_BY_AGE]);
    let s = Scratch::new();
    let old = format!("downloads/{:016}-77", NOW - 15 * DAY);
    write_file(&s.trash(&old), "mod.zip", b"archive");

    let report = pass(&s.instance, keep(20, 14), NOW, false);

    assert!(!s.trash(&old).exists());
    assert_eq!(report.removed[0].what, What::Download);
}

#[test]
fn a_forgotten_download_younger_than_the_window_is_kept() {
    covers(&[ids::safety::retention::DOWNLOADS_BY_AGE]);
    let s = Scratch::new();
    let young = format!("downloads/{:016}-77", NOW - 13 * DAY);
    write_file(&s.trash(&young), "mod.zip", b"archive");

    let report = pass(&s.instance, keep(20, 14), NOW, false);

    assert!(s.trash(&young).join("mod.zip").is_file());
    assert_eq!(report.removed, []);
}

#[test]
fn a_change_still_in_progress_is_never_touched_and_neither_is_its_trash() {
    covers(&[ids::safety::retention::RUNNING_UNTOUCHED]);
    let mut s = Scratch::new();
    let running = s.entry("Default", 90 * DAY, "in-progress");
    write_file(&s.trash(&running), "Mod/a.dds", b"half moved");
    let _newer = s.entry("Default", HOUR, "complete");

    let report = pass(&s.instance, keep(0, 0), NOW, false);

    assert!(s.journal(&running).join("journal.json").is_file());
    assert!(s.trash(&running).join("Mod/a.dds").is_file());
    assert_eq!(report.untouched, [running]);
}

#[test]
fn emptying_the_trash_leaves_a_change_in_progress_alone() {
    covers(&[ids::safety::retention::RUNNING_UNTOUCHED]);
    let mut s = Scratch::new();
    let running = s.entry("Default", HOUR, "in-progress");
    write_file(&s.trash(&running), "Mod/a.dds", b"half moved");

    let _ = pass(&s.instance, Mode::Empty, NOW, false);

    assert!(s.journal(&running).join("journal.json").is_file());
    assert!(s.trash(&running).join("Mod/a.dds").is_file());
}

#[test]
fn a_journal_that_cannot_be_read_is_left_alone_with_its_trash() {
    covers(&[ids::safety::retention::RUNNING_UNTOUCHED]);
    let s = Scratch::new();
    let id = "0000000000000001-000001-77";
    write_file(&s.journal(id), "journal.json", b"not json");
    write_file(&s.trash(id), "Mod/a.dds", b"whose?");

    let report = pass(&s.instance, keep(0, 0), NOW, false);

    assert!(s.trash(id).join("Mod/a.dds").is_file());
    assert_eq!(report.untouched, [id]);
}

#[test]
fn a_pass_removes_nothing_outside_the_trash_and_the_journal() {
    covers(&[ids::safety::retention::ONLY_TRASH_AND_JOURNAL]);
    let mut s = Scratch::new();
    write_file(&s.root(), "mods/Stays/a.dds", b"mod");
    write_file(&s.root(), ".nvmod/backups/Default/keep.txt", b"backup");
    write_file(&s.root(), "downloads/mod.zip", b"archive");
    let _ = s.removal("Default", 30 * DAY, "Old", b"old");
    let outside = |s: &Scratch| {
        let mut all = snapshot(&s.root());
        all.retain(|path, _| {
            !path.starts_with(".nvmod/trash/")
                && !path.starts_with(".nvmod/journal/")
                && path != ".nvmod/retention-state.json"
        });
        all
    };
    let before = outside(&s);

    let _ = pass(&s.instance, Mode::Empty, NOW, false);

    assert_eq!(outside(&s), before);
}

#[test]
fn a_dry_run_reports_what_would_go_and_changes_nothing() {
    covers(&[ids::safety::retention::REPORT_DRY_RUN]);
    let mut s = Scratch::new();
    let old = s.removal("Default", 20 * DAY, "Old", b"old bytes");
    let _newer = s.entry("Default", HOUR, "complete");
    let before = snapshot(&s.root());

    let report = pass(&s.instance, keep(1, 14), NOW, true);

    assert_eq!(snapshot(&s.root()), before);
    assert_eq!(
        (
            report.removed[0].id.as_str(),
            report.freed_bytes,
            report.dry_run
        ),
        (old.as_str(), 9, true)
    );
}

#[test]
fn emptying_removes_every_trash_folder_and_the_changes_up_to_the_last_one_with_files() {
    covers(&[ids::safety::retention::EMPTY]);
    let mut s = Scratch::new();
    let before = s.entry("Default", 3 * HOUR, "complete");
    let removal = s.removal("Default", 2 * HOUR, "Gone", b"gone");
    let after = s.entry("Default", HOUR, "complete");
    let other = s.entry("Other", 4 * HOUR, "complete");
    write_file(&s.trash("downloads/0001999999999000-77"), "m.zip", b"zip");

    let report = pass(&s.instance, Mode::Empty, NOW, false);

    let left = snapshot(&s.root().join(".nvmod/trash"));
    assert!(
        left.keys().all(|path| path.ends_with('/')),
        "only empty folders are left: {:?}",
        left.keys()
    );
    assert_eq!(s.ids("Default"), [after]);
    assert_eq!(s.ids("Other"), [other]);
    assert!(!s.journal(&before).exists() && !s.journal(&removal).exists());
    assert_eq!(report.freed_bytes, 7);
}

#[test]
fn completing_a_change_runs_the_pass() {
    covers(&[ids::safety::retention::AUTOMATIC]);
    let mut s = Scratch::new();
    // The change below is made on the real clock, so the old one counts back from it.
    s.now = nvmod_journal::retention::now_ms();
    write_file(
        &s.root(),
        ".nvmod/retention.json",
        br#"{"keep_entries": 1, "keep_days": 0}"#,
    );
    let old = s.removal("Default", 20 * DAY, "Old", b"old");

    let entry = begin_kind(&s.instance, "Default", "", nvmod_journal::KIND_MODS).unwrap();
    complete(&s.instance, &entry).unwrap();

    assert!(!s.journal(&old).exists() && !s.trash(&old).exists());
    assert_eq!(s.ids("Default"), [entry.id]);
}

#[test]
fn the_automatic_pass_skips_the_walk_until_something_can_be_old_enough() {
    covers(&[ids::safety::retention::SKIPS_WALK]);
    let mut s = Scratch::new();
    let _young = s.entry("Default", DAY, "complete");
    assert!(
        after_change_at(&s.instance, NOW).is_some(),
        "the first walks"
    );
    // An orphan that a walk would remove shows whether one happened.
    let orphan = "0001999999999000-000001-77";
    write_file(&s.trash(orphan), "a.dds", b"x");

    let skipped = after_change_at(&s.instance, NOW + 12 * DAY);

    assert!(skipped.is_none());
    assert!(s.trash(orphan).exists());
}

#[test]
fn the_automatic_pass_walks_again_once_a_kept_change_reaches_the_window() {
    covers(&[ids::safety::retention::SKIPS_WALK]);
    let mut s = Scratch::new();
    let _young = s.entry("Default", DAY, "complete");
    let _ = after_change_at(&s.instance, NOW);

    let walked = after_change_at(&s.instance, NOW + 13 * DAY);

    assert!(walked.is_some());
}

#[test]
fn the_automatic_pass_walks_at_most_once_an_hour_while_old_changes_are_kept_by_number() {
    covers(&[ids::safety::retention::SKIPS_WALK]);
    let mut s = Scratch::new();
    let _old = s.entry("Default", 30 * DAY, "complete");
    let _ = after_change_at(&s.instance, NOW);

    assert!(after_change_at(&s.instance, NOW + HOUR - 1).is_none());
    assert!(after_change_at(&s.instance, NOW + HOUR).is_some());
}

#[test]
fn a_changed_policy_makes_the_automatic_pass_walk_at_once() {
    covers(&[ids::safety::retention::SKIPS_WALK]);
    let mut s = Scratch::new();
    let _young = s.entry("Default", DAY, "complete");
    let _ = after_change_at(&s.instance, NOW);
    write_file(&s.root(), ".nvmod/retention.json", br#"{"keep_days": 1}"#);

    assert!(after_change_at(&s.instance, NOW + 1).is_some());
}

#[test]
fn a_failure_of_the_automatic_pass_does_not_fail_the_change() {
    covers(&[ids::safety::retention::FAILURE_NEVER_FAILS_CHANGE]);
    let s = Scratch::new();
    // The pass cannot write what it remembers: a folder with a file in it stands where its file goes.
    write_file(&s.root(), ".nvmod/retention-state.json/in-the-way", b"x");
    let entry = begin_kind(&s.instance, "Default", "", nvmod_journal::KIND_MODS).unwrap();

    let completed = complete(&s.instance, &entry);

    assert_eq!(completed, Ok(()));
    assert_eq!(load(&s.instance, &entry.id).unwrap().status(), "complete");
}

#[test]
fn the_pass_reports_what_it_could_not_do() {
    covers(&[ids::safety::retention::FAILURE_NEVER_FAILS_CHANGE]);
    let s = Scratch::new();
    write_file(&s.root(), ".nvmod/retention-state.json/in-the-way", b"x");

    let report = after_change_at(&s.instance, NOW).expect("walked");

    assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
}
