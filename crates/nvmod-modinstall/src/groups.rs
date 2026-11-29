// SPDX-License-Identifier: GPL-3.0-only
//! Groups: how the separators of a `modlist.txt` divide its entries, and moving a whole group.
//!
//! `modlist.txt` lists the highest priority first, and MO2 shows the list the other way round, with a separator
//! above the Mods it holds. So in the file a separator **closes** its group: the group is the separator line and
//! the entries just above it, back to the previous separator. The entries below the last separator belong to no
//! group (the Toolbox calls them Ungrouped). See `docs/decisions/2026-11-29-mod-groups.md`.
//!
//! Everything here works on the bytes of the file: a move permutes the contents of the entry lines among the entry
//! lines' own places, so a line's end (`\r\n`, `\n`, none), the header, blank lines, repeated lines and a byte
//! order mark stay where they were, and moving back gives the original bytes.

use crate::mods::{ModsError, Place};
use nvmod_formats::ModState;
use nvmod_formats::text::decode;

fn refuse<T>(why: impl Into<String>) -> Result<T, ModsError> {
    Err(ModsError::Refused(why.into()))
}

/// One line of the file: its bytes without the line end, and the line end.
#[derive(Debug, Clone, Copy)]
struct Raw<'a> {
    content: &'a [u8],
    eol: &'a [u8],
}

/// An entry line, as `Modlist::parse` reads it (a repeated name is not an entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) state: ModState,
    /// A separator that closes a group (a foreign `*..._separator` is only a member).
    pub(crate) boundary: bool,
}

/// The file split into lines, with the entries picked out.
pub(crate) struct Parsed<'a> {
    lines: Vec<Raw<'a>>,
    /// Index into `lines` of each entry, in file order.
    slots: Vec<usize>,
    pub(crate) entries: Vec<Entry>,
    /// Names that a later line repeats (the parser keeps the first).
    repeated: Vec<String>,
}

fn split(bytes: &[u8]) -> Vec<Raw<'_>> {
    let mut lines = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        match rest.iter().position(|&b| b == b'\n') {
            Some(at) => {
                let (line, tail) = rest.split_at(at);
                rest = &tail[1..];
                match line.strip_suffix(b"\r") {
                    Some(content) => lines.push(Raw {
                        content,
                        eol: b"\r\n",
                    }),
                    None => lines.push(Raw {
                        content: line,
                        eol: b"\n",
                    }),
                }
            }
            None => {
                lines.push(Raw {
                    content: rest,
                    eol: b"",
                });
                rest = &[];
            }
        }
    }
    lines
}

/// The name and state of a line, or `None` for a comment, a blank line or a line without a name.
fn classify(content: &[u8]) -> Option<(String, ModState)> {
    let text = decode(content);
    let line = text.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (state, rest) = if let Some(rest) = line.strip_prefix('+') {
        (ModState::Enabled, rest)
    } else if let Some(rest) = line.strip_prefix('-') {
        (ModState::Disabled, rest)
    } else if let Some(rest) = line.strip_prefix('*') {
        (ModState::Foreign, rest)
    } else {
        (ModState::Enabled, line)
    };
    let name = rest.trim();
    (!name.is_empty()).then(|| (name.to_owned(), state))
}

impl<'a> Parsed<'a> {
    pub(crate) fn parse(bytes: &'a [u8]) -> Parsed<'a> {
        let lines = split(bytes);
        let mut slots = Vec::new();
        let mut entries: Vec<Entry> = Vec::new();
        let mut repeated = Vec::new();
        for (i, raw) in lines.iter().enumerate() {
            let Some((name, state)) = classify(raw.content) else {
                continue;
            };
            if entries.iter().any(|e| e.name == name) {
                repeated.push(name);
                continue;
            }
            let boundary = name.ends_with("_separator") && state != ModState::Foreign;
            slots.push(i);
            entries.push(Entry {
                name,
                state,
                boundary,
            });
        }
        Parsed {
            lines,
            slots,
            entries,
            repeated,
        }
    }

    /// The groups in file order (each an entry index list that ends with its separator) and the entries after the
    /// last separator.
    pub(crate) fn blocks(&self) -> (Vec<Vec<usize>>, Vec<usize>) {
        let mut blocks = Vec::new();
        let mut open = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            open.push(i);
            if e.boundary {
                blocks.push(std::mem::take(&mut open));
            }
        }
        (blocks, open)
    }

    /// The group label of each entry (`None` for an entry that belongs to no group).
    #[cfg(test)]
    pub(crate) fn group_labels(&self) -> Vec<Option<String>> {
        labels(&self.entries)
    }

    fn render(&self, order: &[usize]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut next = 0;
        for (i, raw) in self.lines.iter().enumerate() {
            let content = if self.slots.get(next) == Some(&i) {
                let from = self.lines[self.slots[order[next]]].content;
                next += 1;
                from
            } else {
                raw.content
            };
            out.extend_from_slice(content);
            out.extend_from_slice(raw.eol);
        }
        out
    }
}

/// The group label of each entry (`None` for an entry that belongs to no group, after the last separator).
pub(crate) fn labels(entries: &[Entry]) -> Vec<Option<String>> {
    let mut out = vec![None; entries.len()];
    let mut open: Vec<usize> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        open.push(i);
        if e.boundary {
            let label = label_of(&e.name).to_owned();
            for j in open.drain(..) {
                out[j] = Some(label.clone());
            }
        }
    }
    out
}

/// The label of a separator name (`Gameplay_separator` is `Gameplay`).
pub(crate) fn label_of(separator: &str) -> &str {
    separator.strip_suffix("_separator").unwrap_or(separator)
}

/// The block index of the separator `label` (`Gameplay` or `Gameplay_separator`): an exact name, or the only
/// one that is equal ignoring case.
fn find_block(parsed: &Parsed<'_>, blocks: &[Vec<usize>], label: &str) -> Result<usize, ModsError> {
    let wanted = if label.ends_with("_separator") {
        label.to_owned()
    } else {
        format!("{label}_separator")
    };
    let name_of = |b: &Vec<usize>| parsed.entries[*b.last().unwrap_or(&0)].name.as_str();
    if let Some(i) = blocks.iter().position(|b| name_of(b) == wanted) {
        return Ok(i);
    }
    let hits: Vec<usize> = (0..blocks.len())
        .filter(|&i| name_of(&blocks[i]).eq_ignore_ascii_case(&wanted))
        .collect();
    match hits.as_slice() {
        [one] => Ok(*one),
        [] => refuse(format!("`{label}` is not a separator in modlist.txt")),
        _ => refuse(format!(
            "`{label}` matches several separators; use the exact label"
        )),
    }
}

/// Whether the file has a group closed by the separator named exactly `name`.
pub(crate) fn has_group(bytes: &[u8], name: &str) -> bool {
    Parsed::parse(bytes)
        .entries
        .iter()
        .any(|e| e.boundary && e.name == name)
}

/// What moving a group does.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Moved {
    /// The new bytes (the same bytes when nothing moves).
    pub(crate) bytes: Vec<u8>,
    /// The entries of the moved group, in file order before the move.
    pub(crate) moved: Vec<String>,
    /// The entries of the groups it passed, in file order before the move.
    pub(crate) passed: Vec<String>,
}

/// Move the group of the separator `label` (with all its entries, as one) to `to`: the top (before every other
/// group), the bottom (after the last group, before the entries that belong to none) or just before or after
/// another separator's group.
///
/// # Errors
/// [`ModsError::Refused`] for an unknown or ambiguous label, a place that is not one of the four, or a move
/// relative to itself.
pub(crate) fn move_group(bytes: &[u8], label: &str, to: &Place) -> Result<Moved, ModsError> {
    let parsed = Parsed::parse(bytes);
    if let Some(name) = parsed.repeated.first() {
        // The parser keeps the first line of a name, so moving the entries around a repeat would change which
        // line (and which enabled state) counts.
        return refuse(format!(
            "modlist.txt lists `{name}` more than once; remove the repeat before moving a group"
        ));
    }
    let (blocks, tail) = parsed.blocks();
    let from = find_block(&parsed, &blocks, label)?;
    let mut order: Vec<usize> = (0..blocks.len()).collect();
    order.remove(from);
    let at = match to {
        Place::Top => 0,
        Place::Bottom => order.len(),
        Place::Before(other) | Place::After(other) => {
            let other = find_block(&parsed, &blocks, other)?;
            if other == from {
                return refuse("a group cannot be moved relative to itself");
            }
            let pos = order.iter().position(|&b| b == other).unwrap_or(0);
            if matches!(to, Place::After(_)) {
                pos + 1
            } else {
                pos
            }
        }
        Place::Position(_) => {
            return refuse("a group moves to --top, --bottom, --before <label> or --after <label>");
        }
    };
    order.insert(at, from);
    if at == from {
        return Ok(Moved {
            bytes: bytes.to_vec(),
            moved: Vec::new(),
            passed: Vec::new(),
        });
    }
    let name_list = |idx: &[usize]| -> Vec<String> {
        idx.iter()
            .flat_map(|&b| blocks[b].iter())
            .map(|&i| parsed.entries[i].name.clone())
            .collect()
    };
    let passed_blocks: Vec<usize> = if at < from {
        (at..from).map(|p| order[p + 1]).collect()
    } else {
        (from..at).map(|p| order[p]).collect()
    };
    let entry_order: Vec<usize> = order
        .iter()
        .flat_map(|&b| blocks[b].iter().copied())
        .chain(tail.iter().copied())
        .collect();
    Ok(Moved {
        bytes: parsed.render(&entry_order),
        moved: name_list(&[from]),
        passed: name_list(&passed_blocks),
    })
}

/// Rewrite the line of the entry `name` as `new`, keeping its prefix, its line end and every other byte. `None`
/// when the file has no such entry.
pub(crate) fn rename_entry(bytes: &[u8], name: &str, new: &str) -> Option<Vec<u8>> {
    edit_entry(bytes, name, Some(new))
}

/// Drop the line of the entry `name`. `None` when the file has no such entry.
pub(crate) fn remove_entry(bytes: &[u8], name: &str) -> Option<Vec<u8>> {
    edit_entry(bytes, name, None)
}

fn edit_entry(bytes: &[u8], name: &str, new: Option<&str>) -> Option<Vec<u8>> {
    let parsed = Parsed::parse(bytes);
    let at = parsed.entries.iter().position(|e| e.name == name)?;
    let line = parsed.slots[at];
    let mut out = Vec::new();
    for (i, raw) in parsed.lines.iter().enumerate() {
        if i != line {
            out.extend_from_slice(raw.content);
            out.extend_from_slice(raw.eol);
        } else if let Some(new) = new {
            let prefix = match parsed.entries[at].state {
                ModState::Enabled if !is_plain(raw.content) => "+",
                ModState::Disabled => "-",
                ModState::Foreign => "*",
                ModState::Enabled => "",
            };
            out.extend_from_slice(prefix.as_bytes());
            out.extend_from_slice(new.as_bytes());
            out.extend_from_slice(raw.eol);
        }
    }
    Some(out)
}

/// Whether an enabled entry line has no `+` (MO2 does not write it, other tools may).
fn is_plain(content: &[u8]) -> bool {
    decode(content).trim().strip_prefix('+').is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const LIST: &[u8] = b"# header\r\n+A\r\n-B\r\n-One_separator\r\n+C\r\n-Two_separator\r\n*DLC\r\n-Three_separator\r\n+Loose\r\n";

    fn names(parsed: &Parsed<'_>) -> Vec<String> {
        parsed.entries.iter().map(|e| e.name.clone()).collect()
    }

    fn lines(bytes: &[u8]) -> Vec<String> {
        decode(bytes).lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_separator_closes_its_group() {
        let p = Parsed::parse(LIST);
        let (blocks, tail) = p.blocks();
        assert_eq!(blocks, [vec![0, 1, 2], vec![3, 4], vec![5, 6]]);
        assert_eq!(tail, [7]);
        assert_eq!(
            p.group_labels(),
            [
                Some("One".into()),
                Some("One".into()),
                Some("One".into()),
                Some("Two".into()),
                Some("Two".into()),
                Some("Three".into()),
                Some("Three".into()),
                None
            ]
        );
    }

    #[test]
    fn a_group_moves_with_all_its_entries() {
        let m = move_group(LIST, "Two", &Place::Top).unwrap();
        assert_eq!(
            lines(&m.bytes),
            [
                "# header",
                "+C",
                "-Two_separator",
                "+A",
                "-B",
                "-One_separator",
                "*DLC",
                "-Three_separator",
                "+Loose"
            ]
        );
        assert_eq!(m.moved, ["C", "Two_separator"]);
        assert_eq!(m.passed, ["A", "B", "One_separator"]);
        let back = move_group(&m.bytes, "Two", &Place::After("One".into())).unwrap();
        assert_eq!(back.bytes, LIST);
    }

    #[test]
    fn before_after_and_bottom_land_before_the_ungrouped_tail() {
        let to = |label: &str, place: Place| lines(&move_group(LIST, label, &place).unwrap().bytes);
        assert_eq!(
            to("One", Place::Bottom)[1..],
            [
                "+C",
                "-Two_separator",
                "*DLC",
                "-Three_separator",
                "+A",
                "-B",
                "-One_separator",
                "+Loose"
            ]
        );
        assert_eq!(
            to("Three", Place::Before("One".into()))[1..],
            [
                "*DLC",
                "-Three_separator",
                "+A",
                "-B",
                "-One_separator",
                "+C",
                "-Two_separator",
                "+Loose"
            ]
        );
        assert_eq!(
            to("One", Place::After("Two_separator".into()))[1..],
            [
                "+C",
                "-Two_separator",
                "+A",
                "-B",
                "-One_separator",
                "*DLC",
                "-Three_separator",
                "+Loose"
            ]
        );
    }

    #[test]
    fn moving_to_where_it_is_returns_the_same_bytes() {
        for (label, place) in [
            ("One", Place::Top),
            ("Three", Place::Bottom),
            ("Two", Place::After("One".into())),
            ("Two", Place::Before("Three".into())),
        ] {
            let m = move_group(LIST, label, &place).unwrap();
            assert_eq!(m.bytes, LIST);
            assert!(m.moved.is_empty() && m.passed.is_empty());
        }
    }

    #[test]
    fn labels_are_found_exactly_then_ignoring_case_and_refused_when_unclear() {
        assert!(move_group(LIST, "two", &Place::Top).is_ok());
        assert!(move_group(LIST, "Two_separator", &Place::Top).is_ok());
        let both = b"-Foo_separator\r\n+A\r\n-foo_separator\r\n";
        assert!(move_group(both, "Foo", &Place::Bottom).is_ok());
        let e = move_group(both, "FOO", &Place::Bottom).unwrap_err();
        assert!(
            matches!(&e, ModsError::Refused(w) if w.contains("several")),
            "{e:?}"
        );
        for bad in ["Nope", "A", "DLC", ""] {
            assert!(matches!(
                move_group(LIST, bad, &Place::Top),
                Err(ModsError::Refused(_))
            ));
        }
        assert!(move_group(LIST, "One", &Place::Before("One".into())).is_err());
        assert!(move_group(LIST, "One", &Place::Before("Nope".into())).is_err());
        assert!(move_group(LIST, "One", &Place::Position(1)).is_err());
    }

    #[test]
    fn a_foreign_separator_is_a_member_and_a_repeated_name_refuses_a_move() {
        let list = b"+A\r\n*X_separator\r\n-G_separator\r\n-H_separator\r\n";
        let p = Parsed::parse(list);
        assert_eq!(
            names(&p),
            ["A", "X_separator", "G_separator", "H_separator"]
        );
        let m = move_group(list, "H", &Place::Top).unwrap();
        assert_eq!(
            lines(&m.bytes),
            ["-H_separator", "+A", "*X_separator", "-G_separator"]
        );
        let twice = b"+A\r\n-G_separator\r\n-A\r\n-H_separator\r\n";
        let e = move_group(twice, "H", &Place::Top).unwrap_err();
        assert!(
            matches!(&e, ModsError::Refused(w) if w.contains("more than once")),
            "{e:?}"
        );
    }

    #[test]
    fn line_ends_blank_lines_a_bom_and_a_missing_final_newline_are_kept() {
        let list: &[u8] = b"\xEF\xBB\xBF# h\n\n+A\r\n-G_separator\n\r\n+B\n-H_separator";
        let m = move_group(list, "H", &Place::Top).unwrap();
        assert_eq!(
            m.bytes,
            b"\xEF\xBB\xBF# h\n\n+B\r\n-H_separator\n\r\n+A\n-G_separator"
        );
        let back = move_group(&m.bytes, "H", &Place::After("G".into())).unwrap();
        assert_eq!(back.bytes, list);
    }

    #[test]
    fn no_separator_or_an_empty_file_has_no_groups() {
        assert!(move_group(b"+A\r\n+B\r\n", "A", &Place::Top).is_err());
        assert!(move_group(b"", "A", &Place::Top).is_err());
        assert!(Parsed::parse(b"").blocks().0.is_empty());
        let p = Parsed::parse(b"+A\r\n");
        assert_eq!(p.group_labels(), [None]);
    }

    #[test]
    fn empty_groups_move_like_any_other() {
        let list = b"-E_separator\r\n-F_separator\r\n+A\r\n-G_separator\r\n";
        let m = move_group(list, "E", &Place::Bottom).unwrap();
        assert_eq!(
            lines(&m.bytes),
            ["-F_separator", "+A", "-G_separator", "-E_separator"]
        );
        assert_eq!(m.moved, ["E_separator"]);
    }

    #[test]
    fn rename_and_remove_keep_the_other_bytes() {
        let list = b"# h\n+A\r\n-Old_separator\r\nB\r\n";
        assert_eq!(
            rename_entry(list, "Old_separator", "New_separator").unwrap(),
            b"# h\n+A\r\n-New_separator\r\nB\r\n"
        );
        assert_eq!(
            rename_entry(list, "B", "C").unwrap(),
            b"# h\n+A\r\n-Old_separator\r\nC\r\n"
        );
        assert_eq!(
            remove_entry(list, "A").unwrap(),
            b"# h\n-Old_separator\r\nB\r\n"
        );
        assert!(remove_entry(list, "Nope").is_none());
        assert!(rename_entry(list, "Nope", "x").is_none());
        assert_eq!(rename_entry(b"*X\n+Y\n", "X", "Z").unwrap(), b"*Z\n+Y\n");
    }

    /// A list of entry lines made of mods, separators and foreign entries with distinct names, odd line ends and
    /// a comment or blank line here and there.
    fn arb_list() -> impl Strategy<Value = Vec<u8>> {
        let line = (0u8..7, 0u8..3);
        proptest::collection::vec(line, 0..14).prop_map(|v| {
            v.iter()
                .enumerate()
                .map(|(n, (kind, eol))| {
                    let body = match kind {
                        0 | 1 => format!("+M{n}"),
                        2 => format!("-M{n}"),
                        3 | 4 => format!("-S{n}_separator"),
                        5 => format!("*F{n}"),
                        _ => "# note".to_owned(),
                    };
                    let end = ["\r\n", "\n", "\r\n"][usize::from(*eol)];
                    format!("{body}{end}")
                })
                .collect::<String>()
                .into_bytes()
        })
    }

    proptest! {
        #[test]
        fn a_move_never_loses_duplicates_or_toggles_an_entry_and_moving_back_restores_the_bytes(
            list in arb_list(),
            pick in 0usize..8,
            target in 0usize..8,
            how in 0u8..4,
        ) {
            let p = Parsed::parse(&list);
            let (blocks, _) = p.blocks();
            prop_assume!(!blocks.is_empty());
            let label_at = |i: usize| label_of(&p.entries[*blocks[i % blocks.len()].last().unwrap()].name).to_owned();
            let label = label_at(pick);
            let other = label_at(target);
            let to = match how {
                0 => Place::Top,
                1 => Place::Bottom,
                2 => Place::Before(other),
                _ => Place::After(other),
            };
            let Ok(m) = move_group(&list, &label, &to) else { return Ok(()); };
            // The same lines (with their prefixes), only in another order; the line ends are in their places.
            let mut before: Vec<String> = lines(&list);
            let mut after: Vec<String> = lines(&m.bytes);
            prop_assert_eq!(m.bytes.len(), list.len());
            before.sort();
            after.sort();
            prop_assert_eq!(before, after);
            let q = Parsed::parse(&m.bytes);
            prop_assert_eq!(q.entries.len(), p.entries.len());
            let ends = |b: &[u8]| b.iter().enumerate().filter(|(_, c)| **c == b'\n').map(|(i, _)| i).count();
            prop_assert_eq!(ends(&m.bytes), ends(&list));
            // Move back: put the group between the groups it came from.
            let (old_blocks, _) = p.blocks();
            let at = old_blocks.iter().position(|b| label_of(&p.entries[*b.last().unwrap()].name) == label).unwrap();
            let back_to = if at == 0 {
                Place::Top
            } else {
                Place::After(label_of(&p.entries[*old_blocks[at - 1].last().unwrap()].name).to_owned())
            };
            let back = move_group(&m.bytes, &label, &back_to).unwrap();
            prop_assert_eq!(back.bytes, list);
        }
    }
}
