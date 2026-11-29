// SPDX-License-Identifier: GPL-3.0-only
//! `pid_alive` against real child processes: one that runs, and one that has ended and been reaped.

use nvmod_run::pid_alive;
use std::process::Command;

/// A program of the system that runs for half a minute.
fn long() -> Command {
    let mut c;
    if cfg!(windows) {
        c = Command::new("ping");
        c.args(["-n", "30", "127.0.0.1"]);
    } else {
        c = Command::new("sleep");
        c.arg("30");
    }
    c.stdout(std::process::Stdio::null());
    c
}

/// A program of the system that ends at once.
fn short() -> Command {
    if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", "exit"]);
        c
    } else {
        Command::new("true")
    }
}

#[test]
fn a_running_process_is_alive_and_a_reaped_one_is_gone() {
    let mut sleeping = long().spawn().unwrap();
    let pid = sleeping.id();
    assert!(pid_alive(pid));
    sleeping.kill().unwrap();
    sleeping.wait().unwrap();
    drop(sleeping);
    assert!(!pid_alive(pid));

    let mut done = short().spawn().unwrap();
    let pid = done.id();
    done.wait().unwrap();
    assert!(!pid_alive(pid));
}
