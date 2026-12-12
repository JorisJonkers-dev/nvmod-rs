// SPDX-License-Identifier: GPL-3.0-only
//! The trash job: the size of the trash, the retention pass and emptying, for a program that links nvmod. The
//! journal entries are written by hand at chosen times and the clock is the request's `now_ms`.

use nvmod_api::trash::{Action, PassRequest, pass};
use nvmod_api::{CancelToken, ErrorKind, NoProgress, Outcome};
use nvmod_instance::NvmodInstance;
use nvmod_testkit::{BaseBuilder, TempDir, snapshot, write_file};
use nvmod_testkit::{covers, ids};
use std::path::PathBuf;

const DAY: u64 = 86_400_000;
const NOW: u64 = 2_000_000_000_000;

struct Scratch {
    base: TempDir,
    tmp: TempDir,
}

impl Scratch {
    /// An Instance with one removal of the Mod `Old` (nine bytes in its trash) made twenty days before [`NOW`]
    /// and one list change made a day before it.
    fn new() -> (Scratch, String) {
        let base = TempDir::new("api-trash-base");
        BaseBuilder::steam().write(base.path());
        let tmp = TempDir::new("api-trash");
        let s = Scratch { base, tmp };
        let instance = NvmodInstance::create(&s.root(), s.base.path()).expect("create");
        instance.create_profile("Default").expect("Default");
        let old = s.entry(20 * DAY, 1);
        write_file(
            &s.root().join(".nvmod/trash").join(&old),
            "Old/a.dds",
            b"old bytes",
        );
        s.entry(DAY, 2);
        (s, old)
    }

    fn root(&self) -> PathBuf {
        self.tmp.path().join("fnv")
    }

    fn entry(&self, age: u64, n: u32) -> String {
        let at = NOW - age;
        let id = format!("{at:016}-{n:06}-4242");
        let text = format!(
            r#"{{"schema":1,"id":"{id}","mod":"","profile":"Default","status":"complete","at_ms":{at},"kind":"mods","existed":[false,false,false,false,false],"staging_existed":false}}"#
        );
        write_file(
            &self.root().join(".nvmod/journal").join(&id),
            "journal.json",
            text.as_bytes(),
        );
        id
    }

    fn request(&self, action: Action) -> PassRequest {
        PassRequest {
            instance: self.root(),
            action,
            dry_run: false,
            keep_entries: Some(1),
            keep_days: None,
            now_ms: Some(NOW),
        }
    }
}

fn done(request: &PassRequest) -> nvmod_api::trash::Report {
    match pass(request, &mut NoProgress, &CancelToken::new()) {
        Ok(Outcome::Done(report)) => report,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_report_gives_the_size_of_the_trash_and_what_would_go_and_changes_nothing() {
    covers(&[ids::safety::retention::API_JOB]);
    let (s, old) = Scratch::new();
    let before = snapshot(&s.root());

    let report = done(&s.request(Action::Report));

    assert_eq!(snapshot(&s.root()), before);
    assert_eq!(
        (report.trash_bytes, report.freed_bytes, report.dry_run),
        (9, 9, true)
    );
    assert_eq!(report.removed[0].id, old);
}

#[test]
fn clean_removes_the_change_outside_the_window_with_its_trash() {
    covers(&[ids::safety::retention::API_JOB]);
    let (s, old) = Scratch::new();

    let report = done(&s.request(Action::Clean));

    assert!(!s.root().join(".nvmod/journal").join(&old).exists());
    assert!(!s.root().join(".nvmod/trash").join(&old).exists());
    assert_eq!(report.removed.len(), 1);
}

#[test]
fn empty_removes_the_trash_whatever_its_age() {
    covers(&[ids::safety::retention::API_JOB]);
    let (s, old) = Scratch::new();
    let mut request = s.request(Action::Empty);
    request.keep_entries = Some(100);

    let report = done(&request);

    assert!(!s.root().join(".nvmod/trash").join(&old).exists());
    assert!(report.emptied);
}

#[test]
fn a_request_with_only_the_instance_is_a_report() {
    covers(&[ids::safety::retention::API_JOB]);
    let request: PassRequest = serde_json::from_str(r#"{"instance": "/x"}"#).unwrap();

    assert_eq!(
        request,
        PassRequest {
            instance: PathBuf::from("/x"),
            action: Action::Report,
            dry_run: false,
            keep_entries: None,
            keep_days: None,
            now_ms: None,
        }
    );
}

#[test]
fn a_cancelled_trash_job_is_a_result_and_removes_nothing() {
    covers(&[ids::safety::retention::API_JOB]);
    let (s, _) = Scratch::new();
    let before = snapshot(&s.root());
    let cancel = CancelToken::new();
    cancel.cancel();

    let outcome = pass(&s.request(Action::Empty), &mut NoProgress, &cancel);

    assert!(matches!(outcome, Ok(Outcome::Cancelled)));
    assert_eq!(snapshot(&s.root()), before);
}

#[test]
fn a_folder_that_is_not_an_instance_is_refused() {
    covers(&[ids::safety::retention::API_JOB]);
    let dir = TempDir::new("api-trash-none");
    let request = PassRequest {
        instance: dir.path().to_path_buf(),
        action: Action::Clean,
        dry_run: false,
        keep_entries: None,
        keep_days: None,
        now_ms: None,
    };

    let error = pass(&request, &mut NoProgress, &CancelToken::new()).unwrap_err();

    assert_eq!((error.kind, error.job), (ErrorKind::Refused, "trash.pass"));
}
