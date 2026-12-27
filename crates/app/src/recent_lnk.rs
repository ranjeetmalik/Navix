// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! A minimal, read-only `.lnk` (Shell Link) target parser, used only as a
//! fallback for Home's recent files when `IShellLink::GetPath` yields
//! nothing (a link recorded by a program that stored only LinkInfo, an
//! environment-variable block, or a relative path). It reads the bytes of
//! the shortcut itself and never touches the target, so a disconnected
//! network target cannot stall Home. The format is MS-SHLLINK: a 76-byte
//! header, an optional IDList, optional LinkInfo, optional StringData and
//! optional ExtraData blocks.

use std::path::{Path, PathBuf};

const HEADER_SIZE: usize = 76;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
// LinkFlags bits.
const HAS_LINK_TARGET_ID_LIST: u32 = 0x0000_0001;
const HAS_LINK_INFO: u32 = 0x0000_0002;
const HAS_NAME: u32 = 0x0000_0004;
const HAS_RELATIVE_PATH: u32 = 0x0000_0008;
const HAS_WORKING_DIR: u32 = 0x0000_0010;
const HAS_ARGUMENTS: u32 = 0x0000_0020;
const HAS_ICON_LOCATION: u32 = 0x0000_0040;
const IS_UNICODE: u32 = 0x0000_0080;
// LinkInfoFlags bits.
const VOLUME_ID_AND_LOCAL_BASE_PATH: u32 = 0x1;
const COMMON_NETWORK_RELATIVE_LINK_AND_PATH_SUFFIX: u32 = 0x2;
// ExtraData block signature: EnvironmentVariableDataBlock.
const ENVIRONMENT_VARIABLE_BLOCK: u32 = 0xA000_0001;

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes([
        *bytes.get(at)?,
        *bytes.get(at + 1)?,
        *bytes.get(at + 2)?,
        *bytes.get(at + 3)?,
    ]))
}

/// A NUL-terminated ANSI string inside `bytes` (the link's own bytes).
fn ansi_at(bytes: &[u8], at: usize) -> Option<String> {
    let rest = bytes.get(at..)?;
    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    let text = String::from_utf8_lossy(&rest[..end]).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

/// A NUL-terminated UTF-16LE string inside `bytes`.
fn utf16_at(bytes: &[u8], at: usize) -> Option<String> {
    let rest = bytes.get(at..)?;
    let mut units = Vec::new();
    for pair in rest.chunks_exact(2) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    let text = String::from_utf16_lossy(&units);
    (!text.trim().is_empty()).then_some(text)
}

/// Joins a LinkInfo base path and its common suffix the way the shell
/// does: the suffix is the part of the target below the base, unless the
/// base already ends with it.
fn join_suffix(base: &str, suffix: Option<&str>) -> String {
    let Some(suffix) = suffix.map(str::trim).filter(|s| !s.is_empty()) else {
        return base.to_owned();
    };
    let base_trim = base.trim_end_matches(['\\', '/']);
    let suffix_trim = suffix.trim_start_matches(['\\', '/']);
    if base_trim
        .to_ascii_lowercase()
        .ends_with(&suffix_trim.to_ascii_lowercase())
    {
        return base.to_owned();
    }
    format!("{base_trim}\\{suffix_trim}")
}

/// Expands `%VAR%` references from the process environment (the values a
/// shortcut recorded, e.g. `%USERPROFILE%\Documents\report.docx`).
/// Unknown variables are left as written, which then simply won't list
/// as a usable path for the caller to reject.
fn expand_env(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(value) => out.push_str(&value),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether `text` looks like an absolute Windows path (drive or UNC).
fn absolute(text: &str) -> bool {
    let bytes = text.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || text.starts_with("\\\\")
}

/// The target recorded in the `.lnk` bytes `bytes`, and whether the link
/// recorded it as a folder. `link_dir` resolves a stored relative path.
/// `None` when the bytes hold no usable target (a shell-namespace item,
/// a URL, a truncated file): the caller counts it as unresolved.
pub(crate) fn parse_lnk_target(bytes: &[u8], link_dir: &Path) -> Option<(PathBuf, bool)> {
    if bytes.len() < HEADER_SIZE || u32_at(bytes, 0)? != 0x4C {
        return None;
    }
    let flags = u32_at(bytes, 20)?;
    let attributes = u32_at(bytes, 24).unwrap_or(0);
    let is_dir = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let mut at = HEADER_SIZE;
    if flags & HAS_LINK_TARGET_ID_LIST != 0 {
        let size = usize::from(u16_at(bytes, at)?);
        at += 2 + size;
    }
    // LinkInfo: LocalBasePath (+ CommonPathSuffix), or a network
    // relative link's NetName (+ suffix).
    if flags & HAS_LINK_INFO != 0 {
        let info = at;
        let size = u32_at(bytes, info)? as usize;
        let header = u32_at(bytes, info + 4)? as usize;
        let info_flags = u32_at(bytes, info + 8).unwrap_or(0);
        let suffix = if header >= 0x24 {
            // Unicode suffix offset, when the header is the long form.
            u32_at(bytes, info + 32)
                .filter(|&off| off != 0)
                .and_then(|off| utf16_at(bytes, info + off as usize))
        } else {
            None
        }
        .or_else(|| {
            u32_at(bytes, info + 24)
                .filter(|&off| off != 0)
                .and_then(|off| ansi_at(bytes, info + off as usize))
        });
        let mut target = None;
        if info_flags & VOLUME_ID_AND_LOCAL_BASE_PATH != 0 {
            target = if header >= 0x24 {
                u32_at(bytes, info + 28)
                    .filter(|&off| off != 0)
                    .and_then(|off| utf16_at(bytes, info + off as usize))
            } else {
                None
            }
            .or_else(|| {
                u32_at(bytes, info + 16)
                    .filter(|&off| off != 0)
                    .and_then(|off| ansi_at(bytes, info + off as usize))
            });
        }
        if target.is_none() && info_flags & COMMON_NETWORK_RELATIVE_LINK_AND_PATH_SUFFIX != 0 {
            // CommonNetworkRelativeLink: NetName is its first string.
            if let Some(net) = u32_at(bytes, info + 20).filter(|&off| off != 0) {
                let net = info + net as usize;
                target = u32_at(bytes, net + 8)
                    .filter(|&off| off != 0)
                    .and_then(|off| ansi_at(bytes, net + off as usize))
                    .or_else(|| {
                        // NetNameOffsetUnicode (long form of the block).
                        u32_at(bytes, net + 20)
                            .filter(|&off| off != 0)
                            .and_then(|off| utf16_at(bytes, net + off as usize))
                    });
            }
        }
        if let Some(base) = target {
            let joined = join_suffix(&base, suffix.as_deref());
            let expanded = expand_env(&joined);
            if absolute(&expanded) {
                return Some((PathBuf::from(expanded), is_dir));
            }
        }
        at += size;
    }
    // StringData, in flag order; only the relative path can name a target.
    let unicode = flags & IS_UNICODE != 0;
    let mut relative = None;
    for (bit, wanted) in [
        (HAS_NAME, false),
        (HAS_RELATIVE_PATH, true),
        (HAS_WORKING_DIR, false),
        (HAS_ARGUMENTS, false),
        (HAS_ICON_LOCATION, false),
    ] {
        if flags & bit == 0 {
            continue;
        }
        let count = usize::from(u16_at(bytes, at)?);
        at += 2;
        let byte_len = if unicode { count * 2 } else { count };
        let raw = bytes.get(at..at + byte_len)?;
        if wanted {
            relative = Some(if unicode {
                let units: Vec<u16> = raw
                    .chunks_exact(2)
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .collect();
                String::from_utf16_lossy(&units)
            } else {
                String::from_utf8_lossy(raw).into_owned()
            });
        }
        at += byte_len;
    }
    if let Some(relative) = relative.filter(|r| !r.trim().is_empty()) {
        let expanded = expand_env(relative.trim());
        if absolute(&expanded) {
            return Some((PathBuf::from(expanded), is_dir));
        }
        // A relative path in a Recent shortcut is relative to the folder
        // the shortcut was made in, which we don't know; resolving it
        // against the Recent folder would invent a wrong file. Only a
        // path that climbs out of a sibling folder is left unresolved.
        let _ = link_dir;
    }
    // ExtraData: an environment-variable block often holds the target
    // when LinkInfo doesn't (portable / synced profiles).
    while at + 8 <= bytes.len() {
        let size = u32_at(bytes, at)? as usize;
        if size < 8 {
            break;
        }
        let signature = u32_at(bytes, at + 4).unwrap_or(0);
        if signature == ENVIRONMENT_VARIABLE_BLOCK {
            // TargetAnsi (260 bytes) then TargetUnicode (520 bytes).
            let target = utf16_at(bytes, at + 8 + 260)
                .or_else(|| ansi_at(bytes, at + 8))
                .map(|t| expand_env(t.trim()))
                .filter(|t| absolute(t));
            if let Some(target) = target {
                return Some((PathBuf::from(target), is_dir));
            }
        }
        at += size;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a synthetic `.lnk`: header + LinkInfo with a Unicode
    /// LocalBasePath and suffix, as Windows writes for a local file.
    fn lnk(base: &str, suffix: &str, attributes: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        bytes[20..24].copy_from_slice(&HAS_LINK_INFO.to_le_bytes());
        bytes[24..28].copy_from_slice(&attributes.to_le_bytes());
        // LinkInfo, long header (0x24): unicode offsets at +28/+32.
        let header = 0x24usize;
        let base_at = header;
        let base_bytes: Vec<u8> = base
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let suffix_at = base_at + base_bytes.len();
        let suffix_bytes: Vec<u8> = suffix
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let size = suffix_at + suffix_bytes.len();
        let mut info = vec![0u8; size];
        info[0..4].copy_from_slice(&(size as u32).to_le_bytes());
        info[4..8].copy_from_slice(&(header as u32).to_le_bytes());
        info[8..12].copy_from_slice(&VOLUME_ID_AND_LOCAL_BASE_PATH.to_le_bytes());
        info[28..32].copy_from_slice(&(base_at as u32).to_le_bytes());
        info[32..36].copy_from_slice(&(suffix_at as u32).to_le_bytes());
        info[base_at..base_at + base_bytes.len()].copy_from_slice(&base_bytes);
        info[suffix_at..suffix_at + suffix_bytes.len()].copy_from_slice(&suffix_bytes);
        bytes.extend(info);
        bytes
    }

    #[test]
    fn link_info_target_and_suffix_join() {
        let bytes = lnk(r"C:\Users\me\Documents", "report.docx", 0x20);
        let (path, is_dir) = parse_lnk_target(&bytes, Path::new(r"C:\Recent")).unwrap();
        assert_eq!(path, PathBuf::from(r"C:\Users\me\Documents\report.docx"));
        assert!(!is_dir);
        // A suffix the base already ends with isn't doubled.
        let bytes = lnk(r"C:\docs\report.docx", "report.docx", 0x20);
        let (path, _) = parse_lnk_target(&bytes, Path::new(r"C:\Recent")).unwrap();
        assert_eq!(path, PathBuf::from(r"C:\docs\report.docx"));
        // The folder attribute is carried through.
        let bytes = lnk(r"C:\docs", "", FILE_ATTRIBUTE_DIRECTORY);
        let (_, is_dir) = parse_lnk_target(&bytes, Path::new(r"C:\Recent")).unwrap();
        assert!(is_dir);
    }

    #[test]
    fn garbage_and_namespace_links_are_unresolved() {
        assert!(parse_lnk_target(&[], Path::new(r"C:\Recent")).is_none());
        assert!(parse_lnk_target(&[0u8; 200], Path::new(r"C:\Recent")).is_none());
        // A header with no LinkInfo/StringData/ExtraData target.
        let mut bytes = vec![0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        assert!(parse_lnk_target(&bytes, Path::new(r"C:\Recent")).is_none());
    }

    #[test]
    fn environment_block_target_expands() {
        let mut bytes = vec![0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        // ExtraData environment block right after the header.
        let size = 8 + 260 + 520;
        let mut block = vec![0u8; size];
        block[0..4].copy_from_slice(&(size as u32).to_le_bytes());
        block[4..8].copy_from_slice(&ENVIRONMENT_VARIABLE_BLOCK.to_le_bytes());
        let target = r"C:\Users\me\notes.txt";
        for (ix, unit) in target.encode_utf16().enumerate() {
            block[8 + 260 + ix * 2..8 + 260 + ix * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
        bytes.extend(block);
        bytes.extend(0u32.to_le_bytes());
        let (path, _) = parse_lnk_target(&bytes, Path::new(r"C:\Recent")).unwrap();
        assert_eq!(path, PathBuf::from(target));
    }
}
