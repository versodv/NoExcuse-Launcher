//! Minimal PE (Windows .exe/.dll) reader for platforms without the Win32 version APIs.
//!
//! Reads only the headers and the ranges it needs, because the FSR core DLLs are 28–68 MB
//! and a library scan inspects hundreds of files.

use crate::core::scanner::PeVersionInfo;
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const DIR_IMPORT: usize = 1;
const DIR_RESOURCE: usize = 2;
const DIR_DELAY_IMPORT: usize = 13;
const RT_VERSION: u32 = 16;
/// Upper bound for a single read, so a corrupt size field cannot exhaust memory.
const MAX_READ: usize = 1024 * 1024;

struct Section {
    rva: u32,
    size: u32,
    file_offset: u32,
}

pub struct PeFile {
    file: File,
    len: u64,
    sections: Vec<Section>,
    /// (rva, size) of each data directory.
    dirs: Vec<(u32, u32)>,
}

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

impl PeFile {
    pub fn open(path: &Path) -> Option<Self> {
        let file = File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        let mut pe = PeFile {
            file,
            len,
            sections: Vec::new(),
            dirs: Vec::new(),
        };

        let dos = pe.read_at(0, 0x40)?;
        if &dos[..2] != b"MZ" {
            return None;
        }
        let pe_off = u32_at(&dos, 0x3C)? as u64;
        let coff = pe.read_at(pe_off, 24)?;
        if &coff[..4] != b"PE\0\0" {
            return None;
        }
        let num_sections = u16_at(&coff, 6)? as usize;
        let opt_size = u16_at(&coff, 20)? as usize;
        let opt = pe.read_at(pe_off + 24, opt_size)?;
        let dirs_off = match u16_at(&opt, 0)? {
            0x20B => 112,
            0x10B => 96,
            _ => return None,
        };
        let num_dirs = (u32_at(&opt, dirs_off - 4)? as usize).min(16);
        for i in 0..num_dirs {
            let off = dirs_off + i * 8;
            let (Some(rva), Some(size)) = (u32_at(&opt, off), u32_at(&opt, off + 4)) else {
                break;
            };
            pe.dirs.push((rva, size));
        }

        let table = pe.read_at(pe_off + 24 + opt_size as u64, num_sections * 40)?;
        for s in table.chunks_exact(40) {
            pe.sections.push(Section {
                size: u32_at(s, 8)?.max(u32_at(s, 16)?),
                rva: u32_at(s, 12)?,
                file_offset: u32_at(s, 20)?,
            });
        }
        Some(pe)
    }

    fn read_at(&mut self, off: u64, len: usize) -> Option<Vec<u8>> {
        if len > MAX_READ || off.checked_add(len as u64)? > self.len {
            return None;
        }
        let mut buf = vec![0u8; len];
        self.file.seek(SeekFrom::Start(off)).ok()?;
        self.file.read_exact(&mut buf).ok()?;
        Some(buf)
    }

    fn rva_to_offset(&self, rva: u32) -> Option<u64> {
        self.sections
            .iter()
            .find(|s| rva >= s.rva && rva - s.rva < s.size)
            .map(|s| s.file_offset as u64 + (rva - s.rva) as u64)
    }

    fn read_rva(&mut self, rva: u32, len: usize) -> Option<Vec<u8>> {
        let off = self.rva_to_offset(rva)?;
        self.read_at(off, len)
    }

    fn read_c_string(&mut self, rva: u32) -> Option<String> {
        let off = self.rva_to_offset(rva)?;
        let len = self.len.saturating_sub(off).min(260) as usize;
        let buf = self.read_at(off, len)?;
        let end = buf.iter().position(|&b| b == 0)?;
        Some(String::from_utf8_lossy(&buf[..end]).into_owned())
    }

    /// Lowercase names of every DLL in the import and delay-import tables.
    pub fn imported_dlls(&mut self) -> HashSet<String> {
        let mut names = HashSet::new();
        // (directory, descriptor size, offset of the name RVA inside the descriptor)
        for (dir, entry_size, name_off) in [(DIR_IMPORT, 20, 12), (DIR_DELAY_IMPORT, 32, 4)] {
            let Some(&(rva, size)) = self.dirs.get(dir) else {
                continue;
            };
            if rva == 0 || (size as usize) < entry_size {
                continue;
            }
            for i in 0..512u32 {
                let Some(desc) = rva
                    .checked_add(i * entry_size as u32)
                    .and_then(|r| self.read_rva(r, entry_size))
                else {
                    break;
                };
                let name_rva = u32_at(&desc, name_off).unwrap_or(0);
                if name_rva == 0 {
                    break;
                }
                // Delay-import descriptors without the RVA attribute hold absolute addresses.
                if dir == DIR_DELAY_IMPORT && desc[0] & 1 == 0 {
                    continue;
                }
                if let Some(name) = self.read_c_string(name_rva).filter(|n| !n.is_empty()) {
                    names.insert(name.to_ascii_lowercase());
                }
            }
        }
        names
    }

    /// Entries of the resource directory at `off` inside the resource section: (id, target).
    fn resource_entries(&mut self, base: u32, off: u32) -> Option<Vec<(u32, u32)>> {
        let head = self.read_rva(base.checked_add(off)?, 16)?;
        let count = u16_at(&head, 12)? as usize + u16_at(&head, 14)? as usize;
        let raw = self.read_rva(base.checked_add(off)?.checked_add(16)?, count * 8)?;
        raw.chunks_exact(8)
            .map(|e| Some((u32_at(e, 0)?, u32_at(e, 4)?)))
            .collect()
    }

    pub fn version_info(&mut self) -> Option<PeVersionInfo> {
        const SUBDIR: u32 = 0x8000_0000;
        let &(base, _) = self.dirs.get(DIR_RESOURCE).filter(|d| d.0 != 0)?;

        // Resource tree: type -> name -> language -> data entry.
        let types = self.resource_entries(base, 0)?;
        let &(_, names) = types.iter().find(|(id, _)| *id == RT_VERSION)?;
        let &(_, langs) = self.resource_entries(base, names & !SUBDIR)?.first()?;
        let &(_, leaf) = self.resource_entries(base, langs & !SUBDIR)?.first()?;
        let entry = self.read_rva(base.checked_add(leaf)?, 16)?;
        let blob = self.read_rva(u32_at(&entry, 0)?, u32_at(&entry, 4)? as usize)?;

        let root = VersionNode::parse(&blob)?;
        let mut lang = None;
        let mut tables = Vec::new();
        for child in root.children() {
            match child.key.as_str() {
                "StringFileInfo" => tables.extend(child.children()),
                "VarFileInfo" => {
                    lang = child.children().into_iter().find_map(|v| {
                        Some(format!(
                            "{:04X}{:04X}",
                            u16_at(v.value, 0)?,
                            u16_at(v.value, 2)?
                        ))
                    });
                }
                _ => {}
            }
        }

        // Same lookup order as the Win32 implementation.
        let order = [
            lang.as_deref().unwrap_or("040904B0"),
            "040904B0",
            "040904E4",
            "000004B0",
        ];
        let query = |field: &str| -> String {
            order
                .iter()
                .flat_map(|cp| tables.iter().filter(|t| t.key.eq_ignore_ascii_case(cp)))
                .flat_map(|t| t.children())
                .filter(|s| s.key == field)
                .map(|s| s.text())
                .find(|s| !s.is_empty())
                .unwrap_or_default()
        };
        Some(PeVersionInfo {
            product_name: query("ProductName"),
            product_version: query("ProductVersion"),
            file_version: query("FileVersion"),
            file_description: query("FileDescription"),
            original_filename: query("OriginalFilename"),
        })
    }
}

/// One node of the VS_VERSIONINFO tree. Every node has the same layout: length, value length,
/// type, UTF-16 key, then a value and child nodes, each aligned to four bytes.
struct VersionNode<'a> {
    key: String,
    value: &'a [u8],
    children: &'a [u8],
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

impl<'a> VersionNode<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        let len = u16_at(data, 0)? as usize;
        let node = data.get(..len)?;
        let is_text = u16_at(node, 4)? == 1;
        let value_len = u16_at(node, 2)? as usize * if is_text { 2 } else { 1 };

        let mut key = Vec::new();
        let mut off = 6;
        loop {
            let c = u16_at(node, off)?;
            off += 2;
            if c == 0 {
                break;
            }
            key.push(c);
        }
        let value_start = align4(off).min(node.len());
        let value_end = (value_start + value_len).min(node.len());
        Some(VersionNode {
            key: String::from_utf16_lossy(&key),
            value: &node[value_start..value_end],
            children: &node[align4(value_end).min(node.len())..],
        })
    }

    fn children(&self) -> Vec<VersionNode<'a>> {
        let mut out = Vec::new();
        let mut rest = self.children;
        while let Some(node) = VersionNode::parse(rest) {
            let len = align4(u16_at(rest, 0).unwrap_or(0) as usize);
            out.push(node);
            if len == 0 || len >= rest.len() {
                break;
            }
            rest = &rest[len..];
        }
        out
    }

    fn text(&self) -> String {
        let units: Vec<u16> = self
            .value
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        String::from_utf16_lossy(&units).trim().to_string()
    }
}

#[cfg(test)]
pub mod testing {
    //! Builds tiny but well-formed PE files, so tests can stand in for the real AMD and
    //! NoExcuse DLLs without shipping either.

    fn pad4(v: &mut Vec<u8>) {
        while v.len() % 4 != 0 {
            v.push(0);
        }
    }

    fn node(key: &str, value: &[u8], is_text: bool, children: &[Vec<u8>]) -> Vec<u8> {
        let mut v = vec![0u8; 6];
        v.extend(key.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        pad4(&mut v);
        v.extend(value);
        for c in children {
            pad4(&mut v);
            v.extend(c);
        }
        let len = v.len() as u16;
        let value_len = if is_text { value.len() / 2 } else { value.len() } as u16;
        v[0..2].copy_from_slice(&len.to_le_bytes());
        v[2..4].copy_from_slice(&value_len.to_le_bytes());
        v[4..6].copy_from_slice(&(is_text as u16).to_le_bytes());
        v
    }

    fn utf16z(s: &str) -> Vec<u8> {
        s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
    }

    /// A PE32+ image with the given version strings and import table, padded to `min_len`.
    pub fn fake_pe(strings: &[(&str, &str)], imports: &[&str], min_len: usize) -> Vec<u8> {
        const RVA: u32 = 0x1000;
        const RAW: usize = 0x400;
        let mut sec: Vec<u8> = Vec::new();

        // Import descriptors (terminated by a zeroed one) followed by the names.
        let names_at = (imports.len() + 1) * 20;
        let mut names = Vec::new();
        for i in imports {
            let mut d = [0u8; 20];
            let rva = RVA + (names_at + names.len()) as u32;
            d[12..16].copy_from_slice(&rva.to_le_bytes());
            sec.extend(d);
            names.extend(i.as_bytes());
            names.push(0);
        }
        sec.extend([0u8; 20]);
        sec.extend(names);
        pad4(&mut sec);

        // Resource tree: three one-entry directories, a data entry, then the version blob.
        let entries: Vec<_> = strings
            .iter()
            .map(|(k, v)| node(k, &utf16z(v), true, &[]))
            .collect();
        let table = node("040904B0", &[], true, &entries);
        let trans = node("Translation", &[0x09, 0x04, 0xB0, 0x04], false, &[]);
        let blob = node(
            "VS_VERSION_INFO",
            &[0u8; 52],
            false,
            &[
                node("StringFileInfo", &[], true, &[table]),
                node("VarFileInfo", &[], true, &[trans]),
            ],
        );
        let res_at = sec.len() as u32;
        for (id, target) in [(16u32, 0x8000_0018u32), (1, 0x8000_0030), (0x409, 0x48)] {
            sec.extend([0u8; 14]);
            sec.extend(1u16.to_le_bytes());
            sec.extend(id.to_le_bytes());
            sec.extend(target.to_le_bytes());
        }
        sec.extend((RVA + res_at + 0x58).to_le_bytes());
        sec.extend((blob.len() as u32).to_le_bytes());
        sec.extend([0u8; 8]);
        sec.extend(blob);

        let mut f = vec![0u8; RAW];
        f[..2].copy_from_slice(b"MZ");
        f[0x3C] = 0x40;
        f[0x40..0x44].copy_from_slice(b"PE\0\0");
        f[0x46..0x48].copy_from_slice(&1u16.to_le_bytes()); // one section
        f[0x54..0x56].copy_from_slice(&240u16.to_le_bytes()); // optional header size
        let opt = 0x58;
        f[opt..opt + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
        f[opt + 108..opt + 112].copy_from_slice(&16u32.to_le_bytes());
        let mut dir = |i: usize, rva: u32, size: u32| {
            let o = opt + 112 + i * 8;
            f[o..o + 4].copy_from_slice(&rva.to_le_bytes());
            f[o + 4..o + 8].copy_from_slice(&size.to_le_bytes());
        };
        dir(super::DIR_IMPORT, RVA, names_at as u32);
        dir(super::DIR_RESOURCE, RVA + res_at, sec.len() as u32 - res_at);
        let s = opt + 240;
        f[s + 8..s + 12].copy_from_slice(&(sec.len() as u32).to_le_bytes());
        f[s + 12..s + 16].copy_from_slice(&RVA.to_le_bytes());
        f[s + 16..s + 20].copy_from_slice(&(sec.len() as u32).to_le_bytes());
        f[s + 20..s + 24].copy_from_slice(&(RAW as u32).to_le_bytes());
        f.extend(sec);
        if f.len() < min_len {
            f.resize(min_len, 0);
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::testing::fake_pe;
    use super::*;

    fn temp_file(name: &str, data: &[u8]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("noexcuse_pe_{}_{name}", std::process::id()));
        std::fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn reads_version_strings_and_imports() {
        let p = temp_file(
            "ok.dll",
            &fake_pe(
                &[
                    ("ProductName", "NoExcuse-FG"),
                    ("FileVersion", "4.0.2.4555"),
                    ("ProductVersion", "1.7.3"),
                ],
                &["KERNEL32.dll", "dxgi.dll"],
                0,
            ),
        );
        let mut pe = PeFile::open(&p).unwrap();
        let vi = pe.version_info().unwrap();
        assert_eq!(vi.product_name, "NoExcuse-FG");
        assert_eq!(vi.file_version, "4.0.2.4555");
        assert_eq!(vi.product_version, "1.7.3");
        assert_eq!(vi.original_filename, "");
        let imports = pe.imported_dlls();
        assert!(imports.contains("kernel32.dll") && imports.contains("dxgi.dll"));
        assert_eq!(imports.len(), 2);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn malformed_files_never_panic() {
        let good = fake_pe(&[("ProductName", "X")], &["a.dll"], 0);
        for cut in (0..good.len()).step_by(7) {
            let p = temp_file("cut.dll", &good[..cut]);
            if let Some(mut pe) = PeFile::open(&p) {
                let _ = pe.version_info();
                let _ = pe.imported_dlls();
            }
        }
        // Every byte of the headers and tables forced to 0xFF, one at a time.
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] = 0xFF;
            let p = temp_file("cut.dll", &bad);
            if let Some(mut pe) = PeFile::open(&p) {
                let _ = pe.version_info();
                let _ = pe.imported_dlls();
            }
        }
        let _ = std::fs::remove_file(temp_file("cut.dll", b""));
    }
}
