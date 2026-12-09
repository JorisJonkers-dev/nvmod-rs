// SPDX-License-Identifier: GPL-3.0-only
//! The in-process readers (7z, rar, tar.gz, tar.xz, tar.bz2, tar.zst) against small synthetic archives built here.
//! Each format must extract clean trees and refuse traversal, absolute and drive paths, links, corrupt input
//! and anything over the entry or byte limits. Nothing is written outside a per-test temp directory.

use nvmod_modinstall::{Limits, extract::extract};
use nvmod_testkit::{RarBuilder, RarFormat, TempDir};
use nvmod_testkit::{covers, ids};
use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// One archive member: a file holding `data`, or a symbolic link whose target is `data`.
struct Item<'a> {
    name: &'a str,
    data: &'a [u8],
    symlink: bool,
}

fn file<'a>(name: &'a str, data: &'a [u8]) -> Item<'a> {
    Item {
        name,
        data,
        symlink: false,
    }
}

fn link<'a>(name: &'a str, target: &'a str) -> Item<'a> {
    Item {
        name,
        data: target.as_bytes(),
        symlink: true,
    }
}

/// A ustar stream. Names are written into the header bytes as given, so `../x` survives (`Builder::append_data`
/// would refuse it).
fn tar_bytes(items: &[Item]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for item in items {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.as_old_mut().name[..item.name.len()].copy_from_slice(item.name.as_bytes());
        if item.symlink {
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.as_old_mut().linkname[..item.data.len()].copy_from_slice(item.data);
            header.set_cksum();
            builder.append(&header, io::empty()).unwrap();
        } else {
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(u64::try_from(item.data.len()).unwrap());
            header.set_cksum();
            builder.append(&header, item.data).unwrap();
        }
    }
    builder.into_inner().unwrap()
}

fn gzip(tar: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(tar).unwrap();
    encoder.finish().unwrap()
}

fn xz(tar: &[u8]) -> Vec<u8> {
    let mut writer =
        lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
    writer.write_all(tar).unwrap();
    writer.finish().unwrap()
}

fn bzip2(tar: &[u8]) -> Vec<u8> {
    let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    encoder.write_all(tar).unwrap();
    encoder.finish().unwrap()
}

fn zstd(tar: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(tar, ruzstd::encoding::CompressionLevel::Fastest)
}

fn make_7z(path: &Path, items: &[Item]) {
    let mut writer = sevenz_rust2::ArchiveWriter::create(path).unwrap();
    for item in items {
        let mut entry = sevenz_rust2::ArchiveEntry::new_file(item.name);
        if item.symlink {
            // Unix mode in the high 16 bits, flagged by 0x8000: a symbolic link.
            entry.has_windows_attributes = true;
            entry.windows_attributes = 0x8000 | (0o120_777 << 16);
        }
        writer.push_archive_entry(entry, Some(item.data)).unwrap();
    }
    writer.finish().unwrap();
}

/// Write the archive made from `items` by `write`, extract it into a fresh `out` folder and return the outcome.
/// The temp directory is returned so the caller can check what was written beside `out`.
fn extract_made(label: &str, write: impl FnOnce(&Path)) -> (TempDir, Result<(), String>) {
    let dir = TempDir::new(label);
    let archive = dir.path().join("archive");
    write(&archive);
    fs::create_dir(dir.path().join("out")).unwrap();
    let result = extract(&archive, &dir.path().join("out"), Limits::default());
    (dir, result)
}

fn assert_refused(result: &Result<(), String>, needle: &str) {
    match result {
        Err(why) => assert!(why.contains(needle), "expected `{needle}` in: {why}"),
        Ok(()) => panic!("archive was accepted; expected a refusal containing `{needle}`"),
    }
}

fn is_empty_dir(path: &Path) -> bool {
    fs::read_dir(path).unwrap().next().is_none()
}

/// One test per behaviour, for one format. `$make` writes an archive from items; `$magic` starts a corrupt one.
macro_rules! format_tests {
    ($module:ident, $make:expr, $magic:expr) => {
        mod $module {
            use super::*;

            fn make(path: &Path, items: &[Item]) {
                ($make)(path, items);
            }

            #[test]
            fn nested_folders_extract() {
                let items = [file("a/b/c.txt", b"deep"), file("top.txt", b"top")];
                let (dir, result) = extract_made(stringify!($module), |p| make(p, &items));
                result.unwrap();
                let out = dir.path().join("out");
                assert_eq!(fs::read(out.join("a/b/c.txt")).unwrap(), b"deep");
                assert_eq!(fs::read(out.join("top.txt")).unwrap(), b"top");
            }

            #[test]
            fn backslash_names_become_folders() {
                let items = [file("a\\b\\c.txt", b"win")];
                let (dir, result) = extract_made(stringify!($module), |p| make(p, &items));
                result.unwrap();
                assert_eq!(fs::read(dir.path().join("out/a/b/c.txt")).unwrap(), b"win");
            }

            #[test]
            fn traversal_is_refused_and_nothing_leaves_dest() {
                covers(&[ids::mods::install::HOSTILE_ARCHIVES_REFUSED]);
                let items = [file("../evil.txt", b"x"), file("ok.txt", b"ok")];
                let (dir, result) = extract_made(stringify!($module), |p| make(p, &items));
                assert_refused(&result, "escapes");
                assert!(!dir.path().join("evil.txt").exists());
                assert!(is_empty_dir(&dir.path().join("out")));
            }

            #[test]
            fn absolute_path_is_refused() {
                let items = [file("/abs.txt", b"x")];
                let (dir, result) = extract_made(stringify!($module), |p| make(p, &items));
                assert_refused(&result, "absolute");
                assert!(is_empty_dir(&dir.path().join("out")));
            }

            #[test]
            fn drive_path_is_refused() {
                let items = [file("C:\\x.txt", b"x")];
                let (dir, result) = extract_made(stringify!($module), |p| make(p, &items));
                assert_refused(&result, "absolute");
                assert!(is_empty_dir(&dir.path().join("out")));
            }

            #[test]
            fn symbolic_link_is_refused() {
                let items = [link("evil", "../../outside.txt")];
                let (dir, result) = extract_made(stringify!($module), |p| make(p, &items));
                assert_refused(&result, "link or special file");
                assert!(!dir.path().join("out/evil").exists());
            }

            #[test]
            fn corrupt_archive_is_refused_without_panic() {
                let mut bytes = $magic.to_vec();
                bytes.extend_from_slice(&[0xA5; 300]);
                let (_dir, result) = extract_made(stringify!($module), |p| {
                    fs::write(p, &bytes).unwrap();
                });
                assert_refused(&result, "not a readable");
            }

            #[test]
            fn too_many_entries_is_refused() {
                let items = [
                    file("1.txt", b"1"),
                    file("2.txt", b"2"),
                    file("3.txt", b"3"),
                ];
                let dir = TempDir::new(stringify!($module));
                let archive = dir.path().join("archive");
                make(&archive, &items);
                fs::create_dir(dir.path().join("out")).unwrap();
                let limits = Limits {
                    max_entries: 2,
                    ..Limits::default()
                };
                let result = extract(&archive, &dir.path().join("out"), limits);
                assert_refused(&result, "entries");
            }

            #[test]
            fn too_many_bytes_is_refused() {
                let data = [7_u8; 100];
                let items = [file("big.txt", &data)];
                let dir = TempDir::new(stringify!($module));
                let archive = dir.path().join("archive");
                make(&archive, &items);
                fs::create_dir(dir.path().join("out")).unwrap();
                let limits = Limits {
                    max_bytes: 10,
                    ..Limits::default()
                };
                let result = extract(&archive, &dir.path().join("out"), limits);
                assert_refused(&result, "bytes once extracted");
            }

            #[test]
            fn running_total_over_the_limit_is_refused() {
                let data = [7_u8; 600];
                let items = [
                    file("1.bin", &data),
                    file("2.bin", &data),
                    file("3.bin", &data),
                ];
                let dir = TempDir::new(stringify!($module));
                let archive = dir.path().join("archive");
                make(&archive, &items);
                fs::create_dir(dir.path().join("out")).unwrap();
                let limits = Limits {
                    max_bytes: 1000,
                    ..Limits::default()
                };
                let result = extract(&archive, &dir.path().join("out"), limits);
                assert_refused(&result, "bytes once extracted");
            }

            #[test]
            fn windows_reserved_and_stream_names_are_refused() {
                let cases = [
                    ("CON.txt", "reserved Windows name"),
                    ("dir/nul", "reserved Windows name"),
                    ("a.txt:stream", "holds a `:`"),
                    ("COM1", "reserved Windows name"),
                ];
                for (name, needle) in cases {
                    let items = [file(name, b"x")];
                    let (dir, result) = extract_made(stringify!($module), |p| make(p, &items));
                    assert_refused(&result, needle);
                    assert!(is_empty_dir(&dir.path().join("out")));
                }
            }

            #[test]
            fn decompression_bomb_is_refused() {
                let zeros = vec![0_u8; 1 << 20];
                let items = [file("zeros.bin", &zeros)];
                let dir = TempDir::new(stringify!($module));
                let archive = dir.path().join("archive");
                make(&archive, &items);
                fs::create_dir(dir.path().join("out")).unwrap();
                let limits = Limits {
                    max_bytes: 1024,
                    ..Limits::default()
                };
                let result = extract(&archive, &dir.path().join("out"), limits);
                assert_refused(&result, "bytes once extracted");
                assert!(!dir.path().join("out/zeros.bin").exists());
            }
        }
    };
}

fn make_tar_gz(path: &Path, items: &[Item]) {
    fs::write(path, gzip(&tar_bytes(items))).unwrap();
}

fn make_tar_xz(path: &Path, items: &[Item]) {
    fs::write(path, xz(&tar_bytes(items))).unwrap();
}

fn make_tar_bz2(path: &Path, items: &[Item]) {
    fs::write(path, bzip2(&tar_bytes(items))).unwrap();
}

fn make_tar_zst(path: &Path, items: &[Item]) {
    fs::write(path, zstd(&tar_bytes(items))).unwrap();
}

/// The writer refuses an unsafe path, so a name it refuses is written as a safe one of the same length and swapped.
fn rar_made(format: RarFormat, path: &Path, items: &[Item]) {
    let mut builder = RarBuilder::new(format).stored();
    for item in items {
        let unsafe_name = item.name.starts_with(['/', '.'])
            || item.name.contains(':')
            || item.name.contains("..");
        let stored = if unsafe_name {
            "X".repeat(item.name.len())
        } else {
            item.name.to_owned()
        };
        builder = if item.symlink {
            builder.symlink(&stored, std::str::from_utf8(item.data).unwrap())
        } else {
            builder.file(&stored, item.data)
        };
        if unsafe_name {
            builder = builder.renamed(&stored, item.name);
        }
    }
    builder.write(path);
}

fn make_rar4(path: &Path, items: &[Item]) {
    rar_made(RarFormat::Rar4, path, items);
}

fn make_rar5(path: &Path, items: &[Item]) {
    rar_made(RarFormat::Rar5, path, items);
}

format_tests!(sevenz, make_7z, b"7z\xbc\xaf\x27\x1c");
format_tests!(rar4, make_rar4, b"Rar!\x1a\x07\x00");
format_tests!(rar5, make_rar5, b"Rar!\x1a\x07\x01\x00");
format_tests!(tar_gz, make_tar_gz, b"\x1f\x8b");
format_tests!(tar_xz, make_tar_xz, b"\xfd7zXZ\x00");
format_tests!(tar_bz2, make_tar_bz2, b"BZh9");
format_tests!(tar_zst, make_tar_zst, b"\x28\xb5\x2f\xfd");

/// A gzip tar whose first entry is a GNU long name of 3 MiB: the name is metadata the tar crate reads whole.
#[test]
fn oversized_gnu_long_name_is_refused_as_metadata() {
    let mut header = tar::Header::new_gnu();
    header.as_old_mut().name[..13].copy_from_slice(b"././@LongLink");
    header.set_entry_type(tar::EntryType::new(b'L'));
    header.set_size(3 * 1024 * 1024);
    header.set_cksum();
    let mut bytes = header.as_bytes().to_vec();
    bytes.extend(std::iter::repeat_n(b'a', 3 * 1024 * 1024));
    let (_dir, result) = extract_made("long-name", |p| fs::write(p, gzip(&bytes)).unwrap());
    assert_refused(&result, "metadata");
}

/// A file followed by a path through it is an error, not a panic.
#[test]
fn file_then_path_through_it_is_an_error() {
    let items = [file("a", b"x"), file("a/b", b"y")];
    let (_dir, result) = extract_made("file-then-folder", |p| make_tar_gz(p, &items));
    assert!(result.is_err(), "expected an error, got {result:?}");
}

/// Two separately compressed members, concatenated (as pigz or pbzip2 write them), must extract every file.
fn concatenated_members_extract_all(label: &str, compress: fn(&[u8]) -> Vec<u8>) {
    let tar = tar_bytes(&[
        file("1.bin", &[1_u8; 600]),
        file("2.bin", &[2_u8; 600]),
        file("3.bin", &[3_u8; 600]),
    ]);
    let (head, tail) = tar.split_at(1024);
    let mut bytes = compress(head);
    bytes.extend(compress(tail));
    let (dir, result) = extract_made(label, |p| fs::write(p, &bytes).unwrap());
    result.unwrap();
    let out = dir.path().join("out");
    for (name, byte) in [("1.bin", 1_u8), ("2.bin", 2), ("3.bin", 3)] {
        assert_eq!(fs::read(out.join(name)).unwrap(), vec![byte; 600], "{name}");
    }
}

#[test]
fn concatenated_gzip_members_extract_all_files() {
    concatenated_members_extract_all("gz-members", gzip);
}

#[test]
fn concatenated_bzip2_members_extract_all_files() {
    concatenated_members_extract_all("bz2-members", bzip2);
}

/// What a rar archive of `format` holds must come out the same whether it is compressed, stored or solid, and
/// whatever the nesting: file bodies byte for byte, empty files and empty folders included.
#[test]
fn rar_variants_extract_the_same_tree() {
    covers(&[ids::mods::install::RAR_ARCHIVES]);
    let text = b"the same line, again and again. ".repeat(200);
    let big = vec![9_u8; 70_000];
    for format in [RarFormat::Rar4, RarFormat::Rar5] {
        for (label, stored, solid) in [
            ("packed", false, false),
            ("stored", true, false),
            ("solid", false, true),
        ] {
            let (dir, result) = extract_made(&format!("rar-{label}"), |p| {
                let mut builder = RarBuilder::new(format)
                    .dir("empty")
                    .file("a/b/one.txt", &text)
                    .file("a/two.bin", &big)
                    .file("zero.txt", b"")
                    .file("fomod/ModuleConfig.xml", b"<config/>");
                if stored {
                    builder = builder.stored();
                }
                if solid {
                    builder = builder.solid();
                }
                builder.write(p);
            });
            result.unwrap_or_else(|why| panic!("{format:?} {label}: {why}"));
            let out = dir.path().join("out");
            assert_eq!(
                fs::read(out.join("a/b/one.txt")).unwrap(),
                text,
                "{format:?} {label}"
            );
            assert_eq!(fs::read(out.join("a/two.bin")).unwrap(), big);
            assert_eq!(fs::read(out.join("zero.txt")).unwrap(), b"");
            assert_eq!(
                fs::read(out.join("fomod/ModuleConfig.xml")).unwrap(),
                b"<config/>"
            );
            assert!(out.join("empty").is_dir());
        }
    }
}

/// A rar archive that is cut short is a refusal, not a panic and not a half-trusted tree.
#[test]
fn a_truncated_rar_archive_is_refused() {
    for format in [RarFormat::Rar4, RarFormat::Rar5] {
        let whole = RarBuilder::new(format)
            .stored()
            .file("a.txt", &[1_u8; 5000])
            .bytes();
        let (_dir, result) = extract_made("rar-cut", |p| {
            fs::write(p, &whole[..whole.len() - 2000]).unwrap();
        });
        assert_refused(&result, "rar");
    }
}

/// A flipped bit in a file body fails its checksum.
#[test]
fn a_corrupted_rar_body_is_refused() {
    for format in [RarFormat::Rar4, RarFormat::Rar5] {
        let mut bytes = RarBuilder::new(format)
            .stored()
            .file("a.txt", &[1_u8; 5000])
            .bytes();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0xFF;
        let (_dir, result) = extract_made("rar-flip", |p| fs::write(p, &bytes).unwrap());
        assert!(result.is_err(), "{format:?}: a damaged body was accepted");
    }
}

/// The file's own size, not its name or the first bytes, decides the byte limit for a packed rar archive.
#[test]
fn a_rar_expansion_past_the_ratio_is_refused() {
    let zeros = vec![0_u8; 2 << 20];
    for format in [RarFormat::Rar4, RarFormat::Rar5] {
        let dir = TempDir::new("rar-ratio");
        let archive = dir.path().join("archive");
        RarBuilder::new(format)
            .file("zeros.bin", &zeros)
            .write(&archive);
        fs::create_dir(dir.path().join("out")).unwrap();
        let limits = Limits {
            max_ratio: 2,
            ratio_floor_bytes: 1024,
            ..Limits::default()
        };
        let result = extract(&archive, &dir.path().join("out"), limits);
        assert_refused(&result, "times its size");
    }
}

/// Two names that differ only in letter case would collide on Windows.
#[test]
fn rar_names_that_differ_only_in_case_are_refused() {
    for format in [RarFormat::Rar4, RarFormat::Rar5] {
        let (_dir, result) = extract_made("rar-case", |p| {
            RarBuilder::new(format)
                .file("A.txt", b"1")
                .file("a.txt", b"2")
                .write(p);
        });
        assert_refused(&result, "differs only in letter case");
    }
}
