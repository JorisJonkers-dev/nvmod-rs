// SPDX-License-Identifier: GPL-3.0-only
#![allow(clippy::missing_panics_doc, clippy::must_use_candidate)]
//! Builds small archives in code: a stored (uncompressed) zip, a ustar tar and a rar (RAR4 or RAR5, written by the
//! pure-Rust `rars` crate, so no rar tool is needed), including the hostile entries the
//! installer has to refuse (a path that escapes, a symbolic link). No archive file is ever committed.

use std::path::Path;

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[derive(Debug, Clone)]
struct Entry {
    name: String,
    data: Vec<u8>,
    /// Unix mode (with the file type bits), as stored by the archive.
    mode: u32,
}

/// A zip archive made of stored entries.
#[derive(Debug, Clone, Default)]
pub struct ZipBuilder {
    entries: Vec<Entry>,
}

impl ZipBuilder {
    /// An empty archive.
    pub fn new() -> ZipBuilder {
        ZipBuilder::default()
    }

    /// Add a file; `name` is stored exactly as given (so `../x` and `a\\b` can be made).
    #[must_use]
    pub fn file(mut self, name: &str, data: &[u8]) -> ZipBuilder {
        self.entries.push(Entry {
            name: name.to_owned(),
            data: data.to_vec(),
            mode: 0o100_644,
        });
        self
    }

    /// Add a symbolic link entry pointing at `target`.
    #[must_use]
    pub fn symlink(mut self, name: &str, target: &str) -> ZipBuilder {
        self.entries.push(Entry {
            name: name.to_owned(),
            data: target.as_bytes().to_vec(),
            mode: 0o120_777,
        });
        self
    }

    /// The bytes of the archive.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for e in &self.entries {
            let offset = u32::try_from(out.len()).unwrap();
            let crc = crc32(&e.data);
            let len = u32::try_from(e.data.len()).unwrap();
            let name_len = u16::try_from(e.name.len()).unwrap();
            out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // version, flags, method, time, date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0_u16.to_le_bytes());
            out.extend_from_slice(e.name.as_bytes());
            out.extend_from_slice(&e.data);

            central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            central.extend_from_slice(&[0x1E, 3, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // made by unix, needed, flags, method, time, date
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&[0; 8]); // extra, comment, disk, internal attributes
            central.extend_from_slice(&(e.mode << 16).to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(e.name.as_bytes());
        }
        let central_offset = u32::try_from(out.len()).unwrap();
        let count = u16::try_from(self.entries.len()).unwrap();
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&u32::try_from(central.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&central_offset.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    /// Write the archive to `path`.
    pub fn write(&self, path: &Path) {
        std::fs::write(path, self.bytes()).expect("write zip");
    }
}

/// A ustar tar archive.
#[derive(Debug, Clone, Default)]
pub struct TarBuilder {
    blocks: Vec<u8>,
}

impl TarBuilder {
    /// An empty archive.
    pub fn new() -> TarBuilder {
        TarBuilder::default()
    }

    fn entry(mut self, name: &str, kind: u8, link: &str, data: &[u8]) -> TarBuilder {
        assert!(name.len() <= 100 && link.len() <= 100, "short names only");
        let mut h = [0_u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        h[108..115].copy_from_slice(b"0000000");
        h[116..123].copy_from_slice(b"0000000");
        h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
        h[136..147].copy_from_slice(b"00000000000");
        h[148..156].fill(b' ');
        h[156] = kind;
        h[157..157 + link.len()].copy_from_slice(link.as_bytes());
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        self.blocks.extend_from_slice(&h);
        self.blocks.extend_from_slice(data);
        self.blocks.resize(self.blocks.len().div_ceil(512) * 512, 0);
        self
    }

    /// Add a file; `name` is stored as given.
    #[must_use]
    pub fn file(self, name: &str, data: &[u8]) -> TarBuilder {
        self.entry(name, b'0', "", data)
    }

    /// Add a directory entry.
    #[must_use]
    pub fn dir(self, name: &str) -> TarBuilder {
        self.entry(name, b'5', "", b"")
    }

    /// Add a symbolic link entry.
    #[must_use]
    pub fn symlink(self, name: &str, target: &str) -> TarBuilder {
        self.entry(name, b'2', target, b"")
    }

    /// The bytes of the archive.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = self.blocks.clone();
        out.extend_from_slice(&[0; 1024]);
        out
    }

    /// Write the archive to `path`.
    pub fn write(&self, path: &Path) {
        std::fs::write(path, self.bytes()).expect("write tar");
    }
}

/// Which rar format a [`RarBuilder`] writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RarFormat {
    /// RAR 2.9 to 4.x (the `Rar!\x1a\x07\x00` signature).
    Rar4,
    /// RAR 5 (the `Rar!\x1a\x07\x01\x00` signature).
    Rar5,
}

/// A rar archive, compressed (not stored) unless [`RarBuilder::stored`] says otherwise.
#[derive(Debug, Clone)]
pub struct RarBuilder {
    format: RarFormat,
    stored: bool,
    solid: bool,
    items: Vec<RarItem>,
    /// `(placeholder, hostile)` pairs of equal length, swapped into the written bytes.
    renames: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
enum RarItem {
    File(String, Vec<u8>),
    Dir(String),
    Symlink(String, String),
}

impl RarBuilder {
    /// An empty archive of `format`.
    pub fn new(format: RarFormat) -> RarBuilder {
        RarBuilder {
            format,
            stored: false,
            solid: false,
            items: Vec::new(),
            renames: Vec::new(),
        }
    }

    /// Store the files without compression.
    #[must_use]
    pub fn stored(mut self) -> RarBuilder {
        self.stored = true;
        self
    }

    /// Write one solid stream (every file depends on the ones before it).
    #[must_use]
    pub fn solid(mut self) -> RarBuilder {
        self.solid = true;
        self
    }

    /// Add a file; `name` is stored as given.
    #[must_use]
    pub fn file(mut self, name: &str, data: &[u8]) -> RarBuilder {
        self.items
            .push(RarItem::File(name.to_owned(), data.to_vec()));
        self
    }

    /// Add a folder entry.
    #[must_use]
    pub fn dir(mut self, name: &str) -> RarBuilder {
        self.items.push(RarItem::Dir(name.to_owned()));
        self
    }

    /// Add a symbolic link entry pointing at `target`.
    #[must_use]
    pub fn symlink(mut self, name: &str, target: &str) -> RarBuilder {
        self.items
            .push(RarItem::Symlink(name.to_owned(), target.to_owned()));
        self
    }

    /// Rename the entry stored as `placeholder` to `hostile` (the same length) after the archive is written, and
    /// repair the header checksum. The writer itself refuses a name that climbs out of the folder or is absolute,
    /// so this is how an archive made by a hostile tool is built for the tests that must see it refused.
    #[must_use]
    pub fn renamed(mut self, placeholder: &str, hostile: &str) -> RarBuilder {
        assert_eq!(placeholder.len(), hostile.len(), "same length only");
        self.renames
            .push((placeholder.to_owned(), hostile.to_owned()));
        self
    }

    /// The bytes of the archive.
    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = self.written();
        for (placeholder, hostile) in &self.renames {
            let at =
                find(&bytes, placeholder.as_bytes()).expect("placeholder name is in the archive");
            bytes[at..at + hostile.len()].copy_from_slice(hostile.as_bytes());
            self.fix_header_crc(&mut bytes, at);
        }
        bytes
    }

    /// Recompute the checksum of the header that holds the byte at `at`: found as the nearest block start whose
    /// stored checksum matched before the name was changed is no longer testable, so each candidate start is
    /// tried with the checksum over its declared length and the first that covers `at` is taken.
    fn fix_header_crc(&self, bytes: &mut [u8], at: usize) {
        for start in (0..at).rev() {
            match self.format {
                RarFormat::Rar4 => {
                    let size =
                        usize::from(u16::from_le_bytes([bytes[start + 5], bytes[start + 6]]));
                    if start + 7 > bytes.len()
                        || size < 7
                        || start + size <= at
                        || bytes[start + 2] != 0x74
                    {
                        continue;
                    }
                    let crc = crc32(&bytes[start + 2..start + size]);
                    bytes[start..start + 2].copy_from_slice(&crc.to_le_bytes()[..2]);
                    return;
                }
                RarFormat::Rar5 => {
                    let Some((size, used)) = vint(&bytes[start + 4..]) else {
                        continue;
                    };
                    let end = start + 4 + used + usize::try_from(size).unwrap_or(usize::MAX);
                    if end <= at || end > bytes.len() || bytes.get(start + 4 + used) != Some(&2) {
                        continue;
                    }
                    let crc = crc32(&bytes[start + 4..end]);
                    bytes[start..start + 4].copy_from_slice(&crc.to_le_bytes());
                    return;
                }
            }
        }
        panic!("no file header holds the renamed entry");
    }

    fn written(&self) -> Vec<u8> {
        let version = match self.format {
            RarFormat::Rar4 => rars::ArchiveVersion::Rar29,
            RarFormat::Rar5 => rars::ArchiveVersion::Rar50,
        };
        let mut builder = rars::Builder::new(version)
            .store(self.stored)
            .solid(self.solid);
        for item in &self.items {
            match item {
                RarItem::File(name, data) => {
                    builder
                        .add_bytes(name.as_bytes().to_vec(), data.clone(), None, Some(0o644))
                        .expect("queue rar file");
                }
                RarItem::Dir(name) => {
                    builder
                        .add_directory(name.as_bytes().to_vec(), None, Some(0o755))
                        .expect("queue rar folder");
                }
                RarItem::Symlink(name, target) => {
                    builder
                        .add_unix_symlink(
                            name.as_bytes().to_vec(),
                            target.as_bytes().to_vec(),
                            false,
                            None,
                            None,
                        )
                        .expect("queue rar link");
                }
            }
        }
        builder.to_bytes().expect("encode rar")
    }

    /// Write the archive to `path`.
    pub fn write(&self, path: &Path) {
        std::fs::write(path, self.bytes()).expect("write rar");
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// A RAR5 variable-length integer: its value and the bytes it took.
fn vint(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut value = 0_u64;
    for (i, &b) in bytes.iter().take(9).enumerate() {
        value |= u64::from(b & 0x7F) << (7 * i);
        if b & 0x80 == 0 {
            return Some((value, i + 1));
        }
    }
    None
}
