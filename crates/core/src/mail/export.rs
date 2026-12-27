// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX Feature 15: mail export formats, written by hand (no new
//! dependencies beyond base64, already in the build).
//!
//! - `.eml`: full RFC 5322/MIME with attachments (embedded mail as
//!   `message/rfc822`).
//! - `.msg`: an OLE compound file with the MSG property streams Outlook
//!   reads. Partial: headers, body, recipients and file attachments are
//!   written; embedded messages become `.eml` attachments, RTF/HTML bodies
//!   and named properties are not written. The UI says so.
//! - PDF bundle: a simple text PDF (Helvetica, WinAnsi; characters outside
//!   WinAnsi become `?`), one message after another.
//! - Excel register: a real `.xlsx` (stored-zip OOXML with inline strings),
//!   plus the same register as CSV.

use base64::Engine as _;

use super::{MailMessage, format_date, format_rfc2822};

/// One attachment ready for export.
#[derive(Clone, Debug)]
pub struct ExportAttachment {
    /// File name.
    pub name: String,
    /// MIME type, when known.
    pub mime: Option<String>,
    /// Bytes (for an embedded message, its `.eml` rendering).
    pub bytes: Vec<u8>,
    /// An embedded message rendered as `.eml`.
    pub embedded_eml: bool,
}

fn mime_for(name: &str, stored: Option<&str>) -> String {
    if let Some(mime) = stored.filter(|m| m.contains('/')) {
        return mime.to_string();
    }
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "zip" => "application/zip",
        "eml" => "message/rfc822",
        _ => "application/octet-stream",
    }
    .to_string()
}

fn encoded_word(text: &str) -> String {
    if text.is_ascii() {
        return text.replace(['\r', '\n'], " ");
    }
    format!(
        "=?UTF-8?B?{}?=",
        base64::engine::general_purpose::STANDARD.encode(text)
    )
}

fn header_address(display: &str) -> String {
    // `Name <address>` keeps the address bare, encodes the name.
    if let Some((name, rest)) = display.rsplit_once('<')
        && rest.trim_end().ends_with('>')
    {
        let name = name.trim();
        if name.is_empty() {
            return display.to_string();
        }
        return format!(
            "{} <{}>",
            encoded_word(name),
            rest.trim_end_matches('>').trim()
        );
    }
    encoded_word(display)
}

fn base64_lines(bytes: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut out = String::new();
    for chunk in encoded.as_bytes().chunks(76) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        out.push_str("\r\n");
    }
    out
}

/// The message as an `.eml` file.
pub fn eml(message: &MailMessage, attachments: &[ExportAttachment]) -> Vec<u8> {
    let mut out = String::new();
    if !message.from.is_empty() {
        out.push_str(&format!("From: {}\r\n", header_address(&message.from)));
    }
    if !message.to.is_empty() {
        let to: Vec<String> = message.to.iter().map(|t| header_address(t)).collect();
        out.push_str(&format!("To: {}\r\n", to.join(", ")));
    }
    if !message.cc.is_empty() {
        let cc: Vec<String> = message.cc.iter().map(|t| header_address(t)).collect();
        out.push_str(&format!("Cc: {}\r\n", cc.join(", ")));
    }
    out.push_str(&format!("Subject: {}\r\n", encoded_word(&message.subject)));
    if let Some(date) = message.date_unix {
        out.push_str(&format!("Date: {}\r\n", format_rfc2822(date)));
    }
    if let Some(id) = &message.message_id {
        let id = id.trim();
        if !id.is_empty() {
            if id.starts_with('<') {
                out.push_str(&format!("Message-ID: {id}\r\n"));
            } else {
                out.push_str(&format!("Message-ID: <{id}>\r\n"));
            }
        }
    }
    out.push_str("MIME-Version: 1.0\r\n");
    out.push_str("X-NAVIX-Export: PST/OST mail archive (read-only export)\r\n");
    if attachments.is_empty() {
        out.push_str("Content-Type: text/plain; charset=utf-8\r\n");
        out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
        out.push_str(&base64_lines(message.body.as_bytes()));
        return out.into_bytes();
    }
    let boundary = format!(
        "----=_NAVIX_{:08x}",
        message.id ^ (message.body.len() as u32).rotate_left(7)
    );
    out.push_str(&format!(
        "Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n"
    ));
    out.push_str(&format!("--{boundary}\r\n"));
    out.push_str("Content-Type: text/plain; charset=utf-8\r\n");
    out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
    out.push_str(&base64_lines(message.body.as_bytes()));
    for attachment in attachments {
        out.push_str(&format!("--{boundary}\r\n"));
        let mime = mime_for(&attachment.name, attachment.mime.as_deref());
        out.push_str(&format!(
            "Content-Type: {mime}; name=\"{}\"\r\n",
            attachment.name.replace('"', "'")
        ));
        out.push_str(&format!(
            "Content-Disposition: attachment; filename=\"{}\"\r\n",
            attachment.name.replace('"', "'")
        ));
        out.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
        out.push_str(&base64_lines(&attachment.bytes));
    }
    out.push_str(&format!("--{boundary}--\r\n"));
    out.into_bytes()
}

// ── .msg (OLE compound file, partial) ────────────────────────────────────

struct CfbEntry {
    name: String,
    kind: u8, // 1 storage, 2 stream, 5 root
    children: Vec<usize>,
    data: Vec<u8>, // streams only
}

const NO_STREAM: u32 = 0xFFFF_FFFF;
const END_OF_CHAIN: u32 = 0xFFFF_FFFE;
const FAT_SECT: u32 = 0xFFFF_FFFD;
const FREE_SECT: u32 = 0xFFFF_FFFF;
const MINI_CUTOFF: usize = 4096;

fn substg_name(prop: u16, ty: u16) -> String {
    format!("__substg1.0_{prop:04X}{ty:04X}")
}

fn utf16z(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2 + 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// One MSG property: id, type, and either inline value bytes (fixed size)
/// or a substg stream's bytes (variable size).
struct MsgProp {
    id: u16,
    ty: u16,
    inline: Option<[u8; 8]>,
    stream: Option<Vec<u8>>,
}

fn prop_string(id: u16, text: &str) -> MsgProp {
    MsgProp {
        id,
        ty: 0x001F,
        inline: None,
        stream: Some(utf16z(text)),
    }
}

fn prop_int(id: u16, value: i32) -> MsgProp {
    let mut inline = [0u8; 8];
    inline[..4].copy_from_slice(&value.to_le_bytes());
    MsgProp {
        id,
        ty: 0x0003,
        inline: Some(inline),
        stream: None,
    }
}

fn prop_bool(id: u16, value: bool) -> MsgProp {
    let mut inline = [0u8; 8];
    inline[0] = u8::from(value);
    MsgProp {
        id,
        ty: 0x000B,
        inline: Some(inline),
        stream: None,
    }
}

fn prop_time(id: u16, unix: i64) -> MsgProp {
    let filetime = (unix + 11_644_473_600) * 10_000_000;
    MsgProp {
        id,
        ty: 0x0040,
        inline: Some(filetime.to_le_bytes()),
        stream: None,
    }
}

fn properties_stream(header_len: usize, props: &[MsgProp]) -> Vec<u8> {
    let mut out = vec![0u8; header_len];
    for prop in props {
        let tag = (u32::from(prop.id) << 16) | u32::from(prop.ty);
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&6u32.to_le_bytes()); // readable | writable
        match (&prop.inline, &prop.stream) {
            (Some(inline), _) => out.extend_from_slice(inline),
            (None, Some(stream)) => {
                out.extend_from_slice(&(stream.len() as u32).to_le_bytes());
                out.extend_from_slice(&[0, 0, 0, 0]);
            }
            (None, None) => out.extend_from_slice(&[0; 8]),
        }
    }
    out
}

/// Adds a storage with its properties stream and substg streams; returns
/// the storage's entry index.
fn add_storage(
    entries: &mut Vec<CfbEntry>,
    name: String,
    header_len: usize,
    props: &[MsgProp],
) -> usize {
    let index = entries.len();
    entries.push(CfbEntry {
        name,
        kind: 1,
        children: Vec::new(),
        data: Vec::new(),
    });
    let mut children = Vec::new();
    children.push(entries.len());
    entries.push(CfbEntry {
        name: "__properties_version1.0".to_string(),
        kind: 2,
        children: Vec::new(),
        data: properties_stream(header_len, props),
    });
    for prop in props {
        if let Some(stream) = &prop.stream {
            children.push(entries.len());
            entries.push(CfbEntry {
                name: substg_name(prop.id, prop.ty),
                kind: 2,
                children: Vec::new(),
                data: stream.clone(),
            });
        }
    }
    entries[index].children = children;
    index
}

/// The message as a `.msg` file (partial: see module docs).
pub fn msg(message: &MailMessage, attachments: &[ExportAttachment]) -> Vec<u8> {
    let mut entries: Vec<CfbEntry> = vec![CfbEntry {
        name: "Root Entry".to_string(),
        kind: 5,
        children: Vec::new(),
        data: Vec::new(),
    }];
    let mut root_children: Vec<usize> = Vec::new();

    let mut props = vec![
        prop_string(0x001A, "IPM.Note"),
        prop_string(0x0037, &message.subject),
        prop_string(0x1000, &message.body),
        prop_bool(0x0E1B, !attachments.is_empty()),
        prop_int(0x0E07, 1), // PR_MESSAGE_FLAGS: read
    ];
    if !message.from.is_empty() {
        props.push(prop_string(0x0C1A, &message.from));
        props.push(prop_string(0x0042, &message.from));
    }
    if !message.to.is_empty() {
        props.push(prop_string(0x0E04, &message.to.join("; ")));
    }
    if !message.cc.is_empty() {
        props.push(prop_string(0x0E03, &message.cc.join("; ")));
    }
    if let Some(date) = message.date_unix {
        props.push(prop_time(0x0E06, date));
        props.push(prop_time(0x0039, date));
    }
    if let Some(id) = &message.message_id {
        props.push(prop_string(0x1035, id));
    }
    // Top-level properties stream: 32-byte header with recipient/attachment
    // counts filled in below.
    let props_index = entries.len();
    entries.push(CfbEntry {
        name: "__properties_version1.0".to_string(),
        kind: 2,
        children: Vec::new(),
        data: Vec::new(),
    });
    root_children.push(props_index);
    for prop in &props {
        if let Some(stream) = &prop.stream {
            root_children.push(entries.len());
            entries.push(CfbEntry {
                name: substg_name(prop.id, prop.ty),
                kind: 2,
                children: Vec::new(),
                data: stream.clone(),
            });
        }
    }
    let mut stream = properties_stream(32, &props);
    let recip_count = (message.to.len() + message.cc.len()) as u32;
    stream[8..12].copy_from_slice(&recip_count.to_le_bytes()); // next recipient id
    stream[12..16].copy_from_slice(&(attachments.len() as u32).to_le_bytes());
    stream[16..20].copy_from_slice(&recip_count.to_le_bytes());
    stream[20..24].copy_from_slice(&(attachments.len() as u32).to_le_bytes());
    entries[props_index].data = stream;

    let mut recip_id = 0usize;
    for (list, kind) in [(&message.to, 1), (&message.cc, 2)] {
        for recipient in list {
            let recip_props = vec![
                prop_string(0x3001, recipient),
                prop_string(0x3002, "SMTP"),
                prop_int(0x0C15, kind),
            ];
            let index = add_storage(
                &mut entries,
                format!("__recip_version1.0_#{recip_id:08X}"),
                8,
                &recip_props,
            );
            root_children.push(index);
            recip_id += 1;
        }
    }
    for (index, attachment) in attachments.iter().enumerate() {
        let mut attach_props = vec![
            prop_int(0x3705, 1), // by value (embedded mail arrives as .eml)
            prop_int(0x0E20, attachment.bytes.len() as i32),
            prop_string(0x3707, &attachment.name),
            prop_string(0x3704, &attachment.name),
            prop_string(
                0x370E,
                &mime_for(&attachment.name, attachment.mime.as_deref()),
            ),
        ];
        attach_props.push(MsgProp {
            id: 0x3701,
            ty: 0x0102,
            inline: None,
            stream: Some(attachment.bytes.clone()),
        });
        let storage = add_storage(
            &mut entries,
            format!("__attach_version1.0_#{index:08X}"),
            8,
            &attach_props,
        );
        root_children.push(storage);
    }
    entries[0].children = root_children;
    write_cfb(&entries)
}

/// Writes a compound file (512-byte sectors, version 3) holding `entries`
/// (entry 0 is the root). Sibling chains stand in for the red-black tree;
/// readers walk them the same way.
fn write_cfb(entries: &[CfbEntry]) -> Vec<u8> {
    // Assign data: regular streams get FAT sectors, small streams go into
    // the mini stream (64-byte mini sectors).
    let mut regular: Vec<(usize, Vec<u8>)> = Vec::new(); // (entry, padded data)
    let mut mini_data: Vec<u8> = Vec::new();
    let mut mini_fat: Vec<u32> = Vec::new();
    let mut start_sector: Vec<u32> = vec![END_OF_CHAIN; entries.len()];
    let mut sector_cursor = 0u32;
    for (index, entry) in entries.iter().enumerate() {
        if entry.kind != 2 {
            continue;
        }
        if entry.data.len() >= MINI_CUTOFF {
            let sectors = entry.data.len().div_ceil(512);
            let mut padded = entry.data.clone();
            padded.resize(sectors * 512, 0);
            start_sector[index] = sector_cursor;
            sector_cursor += sectors as u32;
            regular.push((index, padded));
        } else if !entry.data.is_empty() {
            let mini_sectors = entry.data.len().div_ceil(64);
            start_sector[index] = (mini_data.len() / 64) as u32;
            for k in 0..mini_sectors {
                let at = (mini_data.len() / 64) as u32;
                mini_fat.push(if k + 1 == mini_sectors {
                    END_OF_CHAIN
                } else {
                    at + 1
                });
                let start = k * 64;
                let end = (start + 64).min(entry.data.len());
                mini_data.extend_from_slice(&entry.data[start..end]);
                mini_data.resize(mini_data.len().div_ceil(64) * 64, 0);
            }
        }
    }
    // The mini stream itself is a regular stream owned by the root.
    let mini_stream_sectors = mini_data.len().div_ceil(512);
    let mini_stream_start = if mini_stream_sectors > 0 {
        let start = sector_cursor;
        sector_cursor += mini_stream_sectors as u32;
        start
    } else {
        END_OF_CHAIN
    };
    // MiniFAT sectors.
    let mini_fat_sectors = (mini_fat.len() * 4).div_ceil(512);
    let mini_fat_start = if mini_fat_sectors > 0 {
        let start = sector_cursor;
        sector_cursor += mini_fat_sectors as u32;
        start
    } else {
        END_OF_CHAIN
    };
    // Directory sectors (4 entries each).
    let dir_sectors = entries.len().div_ceil(4);
    let dir_start = sector_cursor;
    sector_cursor += dir_sectors as u32;
    // FAT sectors: iterate to a fixed point.
    let mut fat_sectors = 1usize;
    loop {
        let total = sector_cursor as usize + fat_sectors;
        let needed = (total * 4).div_ceil(512);
        if needed <= fat_sectors {
            break;
        }
        fat_sectors = needed;
    }
    let fat_start = sector_cursor;
    let total_sectors = sector_cursor as usize + fat_sectors;

    // FAT contents.
    let mut fat = vec![FREE_SECT; fat_sectors * 128];
    let chain = |fat: &mut Vec<u32>, start: u32, count: usize| {
        for k in 0..count {
            fat[(start as usize) + k] = if k + 1 == count {
                END_OF_CHAIN
            } else {
                start + k as u32 + 1
            };
        }
    };
    for (index, padded) in &regular {
        chain(&mut fat, start_sector[*index], padded.len() / 512);
    }
    if mini_stream_sectors > 0 {
        chain(&mut fat, mini_stream_start, mini_stream_sectors);
    }
    if mini_fat_sectors > 0 {
        chain(&mut fat, mini_fat_start, mini_fat_sectors);
    }
    chain(&mut fat, dir_start, dir_sectors);
    for k in 0..fat_sectors {
        fat[fat_start as usize + k] = FAT_SECT;
    }

    let mut out = vec![0u8; 512 + total_sectors * 512];
    // Header.
    out[..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    let put16 = |out: &mut Vec<u8>, at: usize, v: u16| {
        out[at..at + 2].copy_from_slice(&v.to_le_bytes());
    };
    let put32 = |out: &mut Vec<u8>, at: usize, v: u32| {
        out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    };
    put16(&mut out, 24, 0x003E); // minor version
    put16(&mut out, 26, 3); // major version (512-byte sectors)
    put16(&mut out, 28, 0xFFFE); // byte order
    put16(&mut out, 30, 9); // sector shift
    put16(&mut out, 32, 6); // mini sector shift
    put32(&mut out, 40, 0); // directory sectors (0 for version 3)
    put32(&mut out, 44, fat_sectors as u32);
    put32(&mut out, 48, dir_start);
    put32(&mut out, 56, MINI_CUTOFF as u32);
    put32(&mut out, 60, mini_fat_start);
    put32(&mut out, 64, mini_fat_sectors as u32);
    put32(&mut out, 68, END_OF_CHAIN); // first DIFAT sector
    put32(&mut out, 72, 0); // DIFAT sectors
    for k in 0..109 {
        let value = if k < fat_sectors {
            fat_start + k as u32
        } else {
            FREE_SECT
        };
        put32(&mut out, 76 + k * 4, value);
    }
    let sector_at = |sector: u32| 512 + sector as usize * 512;
    // Regular stream data.
    for (index, padded) in &regular {
        let at = sector_at(start_sector[*index]);
        out[at..at + padded.len()].copy_from_slice(padded);
    }
    // Mini stream.
    if mini_stream_sectors > 0 {
        let at = sector_at(mini_stream_start);
        out[at..at + mini_data.len()].copy_from_slice(&mini_data);
    }
    // MiniFAT.
    if mini_fat_sectors > 0 {
        let at = sector_at(mini_fat_start);
        for (k, value) in mini_fat.iter().enumerate() {
            out[at + k * 4..at + k * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        for k in mini_fat.len()..mini_fat_sectors * 128 {
            out[at + k * 4..at + k * 4 + 4].copy_from_slice(&FREE_SECT.to_le_bytes());
        }
    }
    // Directory.
    let dir_at = sector_at(dir_start);
    for (index, entry) in entries.iter().enumerate() {
        let at = dir_at + index * 128;
        let name = utf16z(&entry.name);
        let name = &name[..name.len().min(64)];
        out[at..at + name.len()].copy_from_slice(name);
        put16(&mut out, at + 64, name.len() as u16);
        out[at + 66] = entry.kind;
        out[at + 67] = 1; // black
        // Sibling chain: right = next sibling, filled by the parent below.
        put32(&mut out, at + 68, NO_STREAM);
        put32(&mut out, at + 72, NO_STREAM);
        put32(
            &mut out,
            at + 76,
            entry.children.first().map_or(NO_STREAM, |c| *c as u32),
        );
        let (start, size) = if entry.kind == 5 {
            (mini_stream_start, mini_data.len() as u64)
        } else if entry.kind == 2 {
            (start_sector[index], entry.data.len() as u64)
        } else {
            (0, 0)
        };
        put32(&mut out, at + 116, start);
        out[at + 120..at + 128].copy_from_slice(&size.to_le_bytes());
    }
    for entry in entries {
        for pair in entry.children.windows(2) {
            let at = dir_at + pair[0] * 128 + 72;
            put32(&mut out, at, pair[1] as u32);
        }
    }
    // FAT.
    let fat_at = sector_at(fat_start);
    for (k, value) in fat.iter().enumerate() {
        out[fat_at + k * 4..fat_at + k * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    out
}

// ── PDF bundle ───────────────────────────────────────────────────────────

fn pdf_escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if (' '..='~').contains(&c) => out.push(c),
            c if ('\u{a0}'..='\u{ff}').contains(&c) => {
                out.push_str(&format!("\\{:03o}", c as u32));
            }
            _ => out.push('?'),
        }
    }
    out
}

fn wrap_line(line: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for word in line.split_whitespace() {
        if current.chars().count() + word.chars().count() + 1 > width && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    out.push(current);
    out
}

/// Messages as one text PDF. Attachment names are listed; attachment
/// contents are not embedded (export them separately).
pub fn pdf_bundle(messages: &[MailMessage]) -> Vec<u8> {
    let mut pages: Vec<Vec<String>> = Vec::new();
    let mut page: Vec<String> = Vec::new();
    let push_line = |page: &mut Vec<String>, pages: &mut Vec<Vec<String>>, line: String| {
        if page.len() >= 52 {
            pages.push(std::mem::take(page));
        }
        page.push(line);
    };
    for (index, message) in messages.iter().enumerate() {
        if index > 0 {
            pages.push(std::mem::take(&mut page));
        }
        for line in wrap_line(&format!("Subject: {}", message.subject), 92) {
            push_line(&mut page, &mut pages, line);
        }
        push_line(&mut page, &mut pages, format!("From: {}", message.from));
        if !message.to.is_empty() {
            push_line(
                &mut page,
                &mut pages,
                format!("To: {}", message.to.join("; ")),
            );
        }
        if !message.cc.is_empty() {
            push_line(
                &mut page,
                &mut pages,
                format!("Cc: {}", message.cc.join("; ")),
            );
        }
        if let Some(date) = message.date_unix {
            push_line(
                &mut page,
                &mut pages,
                format!("Date: {} UTC", format_date(date)),
            );
        }
        if !message.attachments.is_empty() {
            let names: Vec<&str> = message
                .attachments
                .iter()
                .map(|a| a.name.as_str())
                .collect();
            push_line(
                &mut page,
                &mut pages,
                format!("Attachments: {}", names.join("; ")),
            );
        }
        push_line(&mut page, &mut pages, String::new());
        if message.encrypted {
            push_line(
                &mut page,
                &mut pages,
                "(Encrypted message: body cannot be read by NAVIX.)".to_string(),
            );
        }
        for raw in message.body.lines() {
            if raw.trim().is_empty() {
                push_line(&mut page, &mut pages, String::new());
            } else {
                for line in wrap_line(raw, 92) {
                    push_line(&mut page, &mut pages, line);
                }
            }
        }
    }
    if !page.is_empty() || pages.is_empty() {
        pages.push(page);
    }

    // Objects: 1 catalog, 2 pages, 3 font, then per page: page + content.
    let mut objects: Vec<Vec<u8>> = Vec::new();
    let page_ids: Vec<usize> = (0..pages.len()).map(|i| 4 + i * 2).collect();
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let kids: Vec<String> = page_ids.iter().map(|id| format!("{id} 0 R")).collect();
    objects.push(
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        )
        .into_bytes(),
    );
    objects.push(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    );
    for (i, lines) in pages.iter().enumerate() {
        let content_id = page_ids[i] + 1;
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
                 /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
            )
            .into_bytes(),
        );
        let mut stream = String::from("BT /F1 10 Tf 14 TL 42 800 Td\n");
        for line in lines {
            stream.push_str(&format!("({}) Tj T*\n", pdf_escape(line)));
        }
        stream.push_str("ET");
        objects.push(
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            )
            .into_bytes(),
        );
    }
    let mut out = Vec::from(&b"%PDF-1.4\n"[..]);
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

// ── Excel register (.xlsx) and CSV ───────────────────────────────────────

/// One register row.
#[derive(Clone, Debug, Default)]
pub struct RegisterRow {
    /// Folder path.
    pub folder: String,
    /// Subject.
    pub subject: String,
    /// Sender.
    pub from: String,
    /// Recipients.
    pub to: String,
    /// Date `YYYY-MM-DD HH:MM` UTC, empty when unknown.
    pub date: String,
    /// Size in bytes.
    pub size: u64,
    /// Attachment names, `; `-joined.
    pub attachments: String,
}

const REGISTER_HEADERS: [&str; 7] = [
    "Folder",
    "Subject",
    "From",
    "To",
    "Date (UTC)",
    "Size (bytes)",
    "Attachments",
];

fn crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut crc = i as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
        *slot = crc;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc = table[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// A stored (uncompressed) zip, enough for OOXML packages.
fn zip_store(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let offset = out.len() as u32;
        let crc = crc32(data);
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
        out.extend_from_slice(&0u16.to_le_bytes()); // stored
        out.extend_from_slice(&[0; 4]); // time/date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&[0; 4]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 10]); // extra/comment/disk/attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let central_at = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn xml_escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => String::new(),
            c => c.to_string(),
        })
        .collect()
}

fn column_name(mut index: usize) -> String {
    let mut name = Vec::new();
    loop {
        name.push((b'A' + (index % 26) as u8) as char);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    name.iter().rev().collect()
}

/// The register as a real `.xlsx` workbook.
pub fn xlsx_register(rows: &[RegisterRow]) -> Vec<u8> {
    let mut sheet = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
         <sheetData>",
    );
    let write_row = |sheet: &mut String, number: usize, cells: &[String], numeric_last: bool| {
        sheet.push_str(&format!("<row r=\"{number}\">"));
        for (index, cell) in cells.iter().enumerate() {
            let reference = format!("{}{number}", column_name(index));
            if numeric_last && index == 5 {
                sheet.push_str(&format!("<c r=\"{reference}\"><v>{cell}</v></c>"));
            } else {
                sheet.push_str(&format!(
                    "<c r=\"{reference}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                    xml_escape(cell)
                ));
            }
        }
        sheet.push_str("</row>");
    };
    write_row(&mut sheet, 1, &REGISTER_HEADERS.map(str::to_string), false);
    for (index, row) in rows.iter().enumerate() {
        write_row(
            &mut sheet,
            index + 2,
            &[
                row.folder.clone(),
                row.subject.clone(),
                row.from.clone(),
                row.to.clone(),
                row.date.clone(),
                row.size.to_string(),
                row.attachments.clone(),
            ],
            true,
        );
    }
    sheet.push_str("</sheetData></worksheet>");
    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
        <Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>\
        </Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
        </Relationships>";
    let workbook = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
        <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
        xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
        <sheets><sheet name=\"Mail register\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>";
    let workbook_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
        </Relationships>";
    zip_store(&[
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", workbook_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ])
}

/// The register as CSV (UTF-8 with BOM so Excel opens it cleanly).
pub fn csv_register(rows: &[RegisterRow]) -> Vec<u8> {
    let field = |text: &str| format!("\"{}\"", text.replace('"', "\"\""));
    let mut out = String::from("\u{feff}");
    out.push_str(&REGISTER_HEADERS.map(field).join(","));
    out.push_str("\r\n");
    for row in rows {
        out.push_str(
            &[
                field(&row.folder),
                field(&row.subject),
                field(&row.from),
                field(&row.to),
                field(&row.date),
                row.size.to_string(),
                field(&row.attachments),
            ]
            .join(","),
        );
        out.push_str("\r\n");
    }
    out.into_bytes()
}
