// SPDX-License-Identifier: GPL-3.0-only
//! `nvmod mods remove|rename|create|clone|hide|unhide|note`, `mods separator add|rename|remove|move`, `mods adopt`,
//! `mods unlisted` and `mods category set`: the life of a Mod folder and its separators. A change is journaled
//! (kind `lifecycle`), so `nvmod rollback` takes it back, and is refused while the game or Mod Organizer runs.

use crate::{OK, REFUSED, ROLLED_BACK, USAGE, args::Args};
use nvmod_instance::NvmodInstance;
use nvmod_modinstall::lifecycle::{self, Action, Report};
use nvmod_modinstall::mods::{ModsError, Place};
use std::io::Write;
use std::path::Path;

pub(crate) const USAGE_TEXT: &str = "usage: nvmod mods remove <mod> [--force] [common options]
       nvmod mods rename <mod> <new name> [common options]
       nvmod mods create <name> [--top | --bottom | --before <mod> | --after <mod> | --position <n>] [common options]
       nvmod mods clone <mod> [--name <name>] [--hardlink] [common options]
       nvmod mods hide|unhide <mod> <path inside the Mod> [common options]
       nvmod mods note <mod> <text> [common options]
       nvmod mods separator add <label> (--top | --bottom | --before <mod> | --after <mod>) [common options]
       nvmod mods separator rename <label> <new label> [--all-profiles] [common options]
       nvmod mods separator remove <label> [--all-profiles] [common options]
       nvmod mods separator move <label> (--top | --bottom | --before <label> | --after <label>) [--all-profiles]
                [common options]
       nvmod mods unlisted --instance <dir> [--profile <name>] [--json]
       nvmod mods adopt <mod> [--enabled] [--top | --bottom | --before <mod> | --after <mod> | --position <n>]
                [common options]
       nvmod mods category set <mod> [<id>...] [common options]
  common options: --instance <dir> [--profile <name>] [--dry-run] [--json]";

/// Whether `sub` (the word after `nvmod mods`) is a command of this module.
pub(crate) fn handles(sub: Option<&str>) -> bool {
    matches!(
        sub,
        Some(
            "remove"
                | "rename"
                | "create"
                | "clone"
                | "hide"
                | "unhide"
                | "note"
                | "separator"
                | "adopt"
                | "unlisted"
                | "category"
        )
    )
}

fn place_of(args: &Args, required: bool) -> Result<Option<Place>, ()> {
    let mut places = Vec::new();
    if args.flag("top") {
        places.push(Place::Top);
    }
    if args.flag("bottom") {
        places.push(Place::Bottom);
    }
    if let Some(n) = args.option("before") {
        places.push(Place::Before(n.to_owned()));
    }
    if let Some(n) = args.option("after") {
        places.push(Place::After(n.to_owned()));
    }
    if let Some(n) = args.option("position") {
        places.push(Place::Position(n.parse().map_err(|_| ())?));
    }
    match places.len() {
        0 if !required => Ok(None),
        1 => Ok(places.pop()),
        _ => Err(()),
    }
}

fn print_report(out: &mut dyn Write, r: &Report) {
    let what = match r.status {
        "dry-run" => "would change (dry run, nothing written)",
        "unchanged" => "nothing to change",
        _ => "changed",
    };
    let subject = r
        .new_name
        .as_ref()
        .map_or_else(|| r.name.clone(), |new| format!("{} -> {new}", r.name));
    let _ = writeln!(
        out,
        "nvmod mods {}: profile `{}`: {what}: {subject}",
        r.action, r.profile
    );
    if !r.plugins_dropped.is_empty() {
        let _ = writeln!(out, "plugins dropped: {}", r.plugins_dropped.join(", "));
    }
    if !r.dependants.is_empty() {
        let _ = writeln!(
            out,
            "warning: active plugins that need it (removed anyway with --force): {}",
            r.dependants.join(", ")
        );
    }
    if !r.moved.is_empty() {
        let _ = writeln!(out, "moved with the group: {}", r.moved.join(", "));
    }
    if !r.passed.is_empty() {
        let _ = writeln!(out, "shifted by the move: {}", r.passed.join(", "));
    }
    if let Some(detail) = r.detail.as_ref().filter(|_| r.action == "separator-remove") {
        let _ = writeln!(out, "{detail}");
    }
    if !r.other_profiles.is_empty() {
        let _ = writeln!(
            out,
            "other profiles changed: {}",
            r.other_profiles.join(", ")
        );
    }
    for m in &r.other_profile_moves {
        let _ = writeln!(
            out,
            "profile `{}`: moves {}; shifts {}",
            m.profile,
            m.moved.join(", "),
            m.passed.join(", ")
        );
    }
    if !r.other_profiles_unaffected.is_empty() {
        let _ = writeln!(
            out,
            "other profiles that do not list it, left alone: {}",
            r.other_profiles_unaffected.join(", ")
        );
    }
    if let Some(n) = r.staged_files {
        let _ = writeln!(out, "staged again: {n} file(s)");
    }
    if r.journal.is_some() {
        let _ = writeln!(out, "undo with `nvmod rollback`");
    }
}

fn known_categories(instance: &NvmodInstance) -> Vec<u32> {
    std::fs::read(instance.root.join("categories.dat")).map_or_default(|b| {
        nvmod_formats::categories::Categories::parse(&b)
            .entries
            .iter()
            .map(|c| c.id)
            .collect()
    })
}

// One flat match over the command words reads better than ten helpers.
#[allow(clippy::too_many_lines)]
pub(crate) fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    let args = match Args::parse(
        args,
        &[
            "json",
            "dry-run",
            "top",
            "bottom",
            "force",
            "hardlink",
            "enabled",
            "all-profiles",
        ],
        &["instance", "profile", "before", "after", "position", "name"],
    ) {
        Ok(a) if a.option("instance").is_some() && !a.positional.is_empty() => a,
        Ok(_) => {
            let _ = writeln!(err, "{USAGE_TEXT}");
            return USAGE;
        }
        Err(why) => {
            let _ = writeln!(err, "nvmod mods: {why}\n{USAGE_TEXT}");
            return USAGE;
        }
    };
    let usage = |err: &mut dyn Write| {
        let _ = writeln!(err, "{USAGE_TEXT}");
        USAGE
    };
    let words: Vec<&str> = args.positional.iter().map(String::as_str).collect();
    let place = |required| place_of(&args, required);
    if words == ["unlisted"] {
        return unlisted(&args, out, err);
    }
    let parsed: Option<(String, Action)> = match words.as_slice() {
        ["remove", m] => Some((
            (*m).to_owned(),
            Action::Remove {
                force: args.flag("force"),
                dependants: Vec::new(),
            },
        )),
        ["rename", m, to] => Some((
            (*m).to_owned(),
            Action::Rename {
                to: (*to).to_owned(),
            },
        )),
        ["create", name] => place(false)
            .ok()
            .map(|p| ((*name).to_owned(), Action::Create { place: p })),
        ["clone", m] => Some((
            (*m).to_owned(),
            Action::Clone {
                name: args.option("name").map(str::to_owned),
                hardlink: args.flag("hardlink"),
            },
        )),
        ["hide", m, path] => Some((
            (*m).to_owned(),
            Action::Hide {
                path: (*path).to_owned(),
            },
        )),
        ["unhide", m, path] => Some((
            (*m).to_owned(),
            Action::Unhide {
                path: (*path).to_owned(),
            },
        )),
        ["note", m, text] => Some((
            (*m).to_owned(),
            Action::Note {
                text: (*text).to_owned(),
            },
        )),
        ["separator", "add", label] => place(true)
            .ok()
            .flatten()
            .filter(|p| !matches!(p, Place::Position(_)))
            .map(|p| ((*label).to_owned(), Action::SeparatorAdd { place: p })),
        ["separator", "rename", label, to] => Some((
            (*label).to_owned(),
            Action::SeparatorRename {
                to: (*to).to_owned(),
                all_profiles: args.flag("all-profiles"),
            },
        )),
        ["separator", "remove", label] => Some((
            (*label).to_owned(),
            Action::SeparatorRemove {
                all_profiles: args.flag("all-profiles"),
            },
        )),
        ["separator", "move", label] => place(true)
            .ok()
            .flatten()
            .filter(|p| !matches!(p, Place::Position(_)))
            .map(|p| {
                (
                    (*label).to_owned(),
                    Action::SeparatorMove {
                        place: p,
                        all_profiles: args.flag("all-profiles"),
                    },
                )
            }),
        ["adopt", m] => place(false).ok().map(|p| {
            (
                (*m).to_owned(),
                Action::Adopt {
                    enabled: args.flag("enabled"),
                    place: p.unwrap_or(Place::Bottom),
                },
            )
        }),
        ["category", "set", m, ids @ ..] => ids
            .iter()
            .map(|i| i.parse::<u32>().ok())
            .collect::<Option<Vec<u32>>>()
            .map(|ids| {
                (
                    (*m).to_owned(),
                    Action::Categories {
                        ids,
                        known: Vec::new(),
                    },
                )
            }),
        _ => None,
    };
    let Some((target, mut action)) = parsed else {
        return usage(err);
    };
    let refused = |why: &str, err: &mut dyn Write| {
        let _ = writeln!(err, "nvmod mods: refused: {why}");
        REFUSED
    };
    let root = Path::new(args.option("instance").unwrap_or_default());
    let instance = match NvmodInstance::open(root) {
        Ok(i) => i,
        Err(e) => return refused(&crate::install_mod::describe_open_error(root, &e), err),
    };
    let profile = match instance.resolve_profile(args.option("profile")) {
        Ok(p) => p,
        Err(e) => return refused(&e.to_string(), err),
    };
    let dry_run = args.flag("dry-run");
    if !dry_run
        && let Some(name) = nvmod_backup::game_running(&instance.root)
            .or_else(|| nvmod_backup::process_running(&["ModOrganizer.exe"]))
    {
        return refused(
            &format!("`{name}` is running; close it first (a dry run is allowed)"),
            err,
        );
    }
    match &mut action {
        Action::Remove { dependants, .. } => {
            *dependants = nvmod_api::mods::plugin_dependants(&instance, &profile, &target);
        }
        Action::Categories { known, .. } => *known = known_categories(&instance),
        _ => {}
    }
    match lifecycle::apply(&instance, &profile, &target, &action, dry_run) {
        Ok(report) => {
            if args.flag("json") {
                let _ = writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                print_report(out, &report);
            }
            OK
        }
        Err(ModsError::Refused(why)) => refused(&why, err),
        Err(ModsError::Failed(why)) => {
            let _ = writeln!(err, "nvmod mods: {why}");
            ROLLED_BACK
        }
    }
}

/// `nvmod mods unlisted`: the installed Mods the profile's `modlist.txt` does not list.
fn unlisted(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> u8 {
    use nvmod_api::{NoProgress, Outcome};
    let request = nvmod_api::mods::UnlistedRequest {
        instance: Path::new(args.option("instance").unwrap_or_default()).to_path_buf(),
        profile: args.option("profile").map(str::to_owned),
    };
    let listed = match nvmod_api::mods::unlisted(&request, &mut NoProgress, &crate::process_token())
    {
        Ok(Outcome::Done(listed)) => listed,
        Ok(Outcome::Cancelled) => return REFUSED,
        Err(e) => return crate::job_failure("mods", &e, err),
    };
    if args.flag("json") {
        let _ = writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&listed).unwrap_or_default()
        );
    } else {
        let _ = writeln!(
            out,
            "nvmod mods unlisted: profile `{}`, {} installed Mod(s) it does not list",
            listed.profile,
            listed.mods.len()
        );
        for m in &listed.mods {
            let _ = writeln!(
                out,
                "  {}{}",
                m.name,
                if m.listed_in.is_empty() {
                    String::new()
                } else {
                    format!(" (listed in {})", m.listed_in.join(", "))
                }
            );
        }
    }
    OK
}
