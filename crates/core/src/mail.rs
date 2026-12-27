// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX Features 3, 14 and 15: read-only Outlook PST/OST mail archives.
//!
//! Parsing is Microsoft's `outlook-pst` reader (MIT) through two forks:
//! `pstsmith` for PST and older OST layouts, `outlook-pst-ost` for the
//! Outlook 2013 OST layout; see THIRD_PARTY_NOTICES.md. This module only ever reads: the file is opened
//! with `File::open`, never written, locked for writing or repaired.
//!
//! - [`load_archive`] lists folders and message summaries from the contents
//!   tables (no message body is opened).
//! - [`read_message`] opens one message: headers, body (plain, else HTML as
//!   text, else decompressed RTF as text), recipients and attachment list.
//! - [`read_attachment`] returns one attachment's bytes, or the embedded
//!   message for an attached mail.
//! - [`search_archive`] walks every message on the caller's thread (the UI
//!   runs it in the background with progress and cancel): operators
//!   `from: to: subject: has:attachment ext: before: after: type:mail`,
//!   free text over subject/sender/recipients/body, and — only when the
//!   caller says content search is on — inside attachment contents through
//!   [`crate::content`]. Password-protected attachments are collected into
//!   the Feature 2 skipped report, never prompted for mid-scan.
//! - [`collect_attachments`] is the attachment vault's grouping source.
//!
//! An Outlook PST password does not encrypt the file (it is a check value
//! Outlook prompts for); [`MailArchiveInfo::password_protected`] reports it
//! so the UI can say so and global indexing can skip the file into the
//! Feature 2 report. Genuinely encrypted items (S/MIME `IPM.Note.SMIME`,
//! IRM) are reported as encrypted with no body: NAVIX cannot decrypt them
//! and says so instead of showing garbage.

pub mod export;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::content::{ContentMatcher, ContentOutcome, PasswordKind, SkippedProtected};

/// Most message summaries one archive listing keeps; beyond this the listing
/// is truncated (and says so) rather than growing without bound.
pub const MAX_SUMMARIES: usize = 250_000;
/// Deepest folder nesting followed (a corrupt hierarchy cannot loop us).
const MAX_DEPTH: usize = 32;

// MAPI property ids (MS-OXPROPS).
const P_CLASS: u16 = 0x001A;
const P_SUBJECT: u16 = 0x0037;
const P_SUBMIT_TIME: u16 = 0x0039;
const P_SENT_REP_NAME: u16 = 0x0042;
const P_SENT_REP_EMAIL: u16 = 0x0065;
const P_TRANSPORT_HEADERS: u16 = 0x007D;
const P_SENDER_NAME: u16 = 0x0C1A;
const P_SENDER_ADDRTYPE: u16 = 0x0C1E;
const P_SENDER_EMAIL: u16 = 0x0C1F;
const P_RECIPIENT_TYPE: u16 = 0x0C15;
const P_DISPLAY_TO: u16 = 0x0E04;
const P_DISPLAY_CC: u16 = 0x0E03;
const P_DELIVERY_TIME: u16 = 0x0E06;
const P_MESSAGE_SIZE: u16 = 0x0E08;
const P_HAS_ATTACH: u16 = 0x0E1B;
const P_MESSAGE_FLAGS: u16 = 0x0E07;
const P_BODY: u16 = 0x1000;
const P_RTF_COMPRESSED: u16 = 0x1009;
const P_HTML: u16 = 0x1013;
const P_INTERNET_MESSAGE_ID: u16 = 0x1035;
const P_DISPLAY_NAME: u16 = 0x3001;
const P_ADDRTYPE: u16 = 0x3002;
const P_EMAIL_ADDRESS: u16 = 0x3003;
const P_CREATION_TIME: u16 = 0x3007;
const P_ATTACH_SIZE: u16 = 0x0E20;
const P_ATTACH_METHOD: u16 = 0x3705;
const P_ATTACH_FILENAME: u16 = 0x3704;
const P_ATTACH_LONG_FILENAME: u16 = 0x3707;
const P_ATTACH_MIME: u16 = 0x370E;
const P_SMTP_ADDRESS: u16 = 0x39FE;
const P_INTERNET_CPID: u16 = 0x3FDE;
const P_MESSAGE_CODEPAGE: u16 = 0x3FFD;
const P_SENDER_SMTP: u16 = 0x5D01;
const P_SENT_REP_SMTP: u16 = 0x5D02;
/// PidTagPstPassword: a CRC check value, not encryption.
const P_PST_PASSWORD: u16 = 0x67FF;

/// Whether `path` names a mail archive by extension.
pub fn is_mail_archive(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("pst") || e.eq_ignore_ascii_case("ost"))
}

/// Why a mail archive could not be read.
#[derive(Debug)]
pub enum MailError {
    /// Not a PST/OST file at all.
    NotMailArchive,
    /// A layout this reader cannot read (the message says which).
    Unsupported(String),
    /// Reading failed (damaged file, I/O).
    Io(io::Error),
}

impl std::fmt::Display for MailError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotMailArchive => write!(f, "not a PST or OST file"),
            Self::Unsupported(what) => write!(f, "unsupported mail archive: {what}"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for MailError {}

impl From<io::Error> for MailError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// One folder of the archive, flattened in tree order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailFolder {
    /// Node id, stable within the file.
    pub id: u32,
    /// Display name.
    pub name: String,
    /// Names from the mailbox top, joined with `/`.
    pub path: String,
    /// Nesting depth under the mailbox top (0 = top-level folder).
    pub depth: usize,
    /// Messages listed directly in it.
    pub count: usize,
}

/// One message as listed, before it is opened.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailSummary {
    /// Node id, stable within the file.
    pub id: u32,
    /// Its folder's node id.
    pub folder_id: u32,
    /// Its folder's path.
    pub folder_path: String,
    /// Subject (prefix markers stripped), empty when none.
    pub subject: String,
    /// Sender display (`Name <address>` when both are known).
    pub from: String,
    /// Display To line as stored.
    pub to: String,
    /// Delivered (else submitted) time, Unix seconds UTC.
    pub date_unix: Option<i64>,
    /// Message size in bytes as stored.
    pub size: u64,
    /// The contents table says it has attachments.
    pub has_attachments: bool,
    /// `IPM.Note` for mail; other classes for calendar/contacts/tasks.
    pub message_class: String,
}

impl MailSummary {
    /// Whether this is ordinary mail (not a calendar/contact/task item).
    pub fn is_mail(&self) -> bool {
        self.message_class.is_empty()
            || self.message_class.eq_ignore_ascii_case("IPM.Note")
            || self
                .message_class
                .to_ascii_lowercase()
                .starts_with("ipm.note.")
    }
}

/// A listed archive: folders, summaries, and what could not be listed.
#[derive(Clone, Debug, Default)]
pub struct MailArchiveInfo {
    /// Store display name (`Personal Folders`, an account address).
    pub display_name: String,
    /// `Unicode PST`, `ANSI PST` or `OST (Outlook 2013 layout)`.
    pub format: String,
    /// An Outlook password is set (a check value; the file is not encrypted).
    pub password_protected: bool,
    /// Folders in tree order.
    pub folders: Vec<MailFolder>,
    /// Every listed message summary.
    pub messages: Vec<MailSummary>,
    /// Folders/messages that could not be listed, in words.
    pub errors: Vec<String>,
    /// The listing hit [`MAX_SUMMARIES`] and stopped.
    pub truncated: bool,
    /// The listing was cancelled before it finished.
    pub cancelled: bool,
}

/// One attachment of an opened message.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailAttachment {
    /// Sub-node id within the message.
    pub node: u32,
    /// File name (long name preferred).
    pub name: String,
    /// Size in bytes as stored.
    pub size: u64,
    /// MAPI attach method (1 = by value, 5 = embedded message, ...).
    pub method: i32,
    /// An attached message rather than a file.
    pub embedded: bool,
    /// MIME type as stored, when present.
    pub mime: Option<String>,
}

/// One opened message.
#[derive(Clone, Debug, Default)]
pub struct MailMessage {
    /// Node id (0 for an embedded message read from an attachment).
    pub id: u32,
    /// Subject.
    pub subject: String,
    /// Sender display.
    pub from: String,
    /// To recipients, display form.
    pub to: Vec<String>,
    /// Cc recipients, display form.
    pub cc: Vec<String>,
    /// Sent/delivered/created time, Unix seconds UTC.
    pub date_unix: Option<i64>,
    /// Plain-text body (from the plain body, else HTML, else RTF).
    pub body: String,
    /// HTML body as stored, when present.
    pub html: Option<String>,
    /// Transport headers as stored, when present.
    pub headers: Option<String>,
    /// Internet Message-ID, when present.
    pub message_id: Option<String>,
    /// Message class.
    pub message_class: String,
    /// S/MIME or IRM encrypted: the body cannot be read here.
    pub encrypted: bool,
    /// Attachments.
    pub attachments: Vec<MailAttachment>,
}

/// What [`read_attachment`] found.
#[derive(Clone, Debug)]
pub enum AttachmentContent {
    /// A file's bytes.
    Bytes {
        /// File name.
        name: String,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// An attached message, opened.
    Embedded(Box<MailMessage>),
}

/// One attachment across the archive, for the vault (Feature 14).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VaultItem {
    /// The message holding it.
    pub message_id: u32,
    /// Attachment sub-node id within that message.
    pub node: u32,
    /// File name.
    pub name: String,
    /// Size in bytes.
    pub size: u64,
    /// Sender of the message.
    pub sender: String,
    /// Message subject.
    pub subject: String,
    /// Folder path of the message.
    pub folder_path: String,
    /// Message date, Unix seconds UTC.
    pub date_unix: Option<i64>,
    /// An attached message rather than a file.
    pub embedded: bool,
}

fn decode_codepage(bytes: &[u8], code_page: u32) -> String {
    if code_page == 65001 || code_page == 20127 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let label: &[u8] = match code_page {
        874 => b"windows-874",
        932 => b"shift_jis",
        936 => b"gbk",
        949 => b"euc-kr",
        950 => b"big5",
        1250 => b"windows-1250",
        1251 => b"windows-1251",
        1252 => b"windows-1252",
        1253 => b"windows-1253",
        1254 => b"windows-1254",
        1255 => b"windows-1255",
        1256 => b"windows-1256",
        1257 => b"windows-1257",
        1258 => b"windows-1258",
        20866 => b"koi8-r",
        21866 => b"koi8-u",
        28591 => b"iso-8859-1",
        28592 => b"iso-8859-2",
        28593 => b"iso-8859-3",
        28594 => b"iso-8859-4",
        28595 => b"iso-8859-5",
        28596 => b"iso-8859-6",
        28597 => b"iso-8859-7",
        28598 => b"iso-8859-8",
        28599 => b"iso-8859-9",
        28603 => b"iso-8859-13",
        28605 => b"iso-8859-15",
        50220 | 50221 | 50222 => b"iso-2022-jp",
        51932 => b"euc-jp",
        51949 => b"euc-kr",
        54936 => b"gb18030",
        _ => b"windows-1252",
    };
    match encoding_rs::Encoding::for_label(label) {
        Some(encoding) => encoding.decode(bytes).0.into_owned(),
        None => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// HTML to readable text: tags dropped, block tags become line breaks,
/// the common entities decoded. Deliberately small; the stored HTML is
/// kept on the message for export.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    // Drop script/style/head wholesale.
    let mut cleaned = html.to_string();
    for tag in ["script", "style", "head"] {
        loop {
            let lower = cleaned.to_ascii_lowercase();
            let Some(start) = lower.find(&format!("<{tag}")) else {
                break;
            };
            let Some(end) = lower[start..].find(&format!("</{tag}>")) else {
                break;
            };
            cleaned.replace_range(start..start + end + tag.len() + 3, "");
        }
    }
    let mut chars = cleaned.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' => {
                let mut tag = String::new();
                for c in chars.by_ref() {
                    if c == '>' {
                        break;
                    }
                    tag.push(c);
                }
                let name = tag
                    .trim_start_matches('/')
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches!(
                    name.as_str(),
                    "p" | "div" | "br" | "tr" | "li" | "h1" | "h2" | "h3" | "h4" | "blockquote"
                ) {
                    out.push('\n');
                }
            }
            '&' => {
                let mut entity = String::new();
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == ';' {
                        closed = true;
                        break;
                    }
                    if entity.len() > 10 || c.is_whitespace() {
                        break;
                    }
                    entity.push(c);
                }
                if closed {
                    match entity.as_str() {
                        "amp" => out.push('&'),
                        "lt" => out.push('<'),
                        "gt" => out.push('>'),
                        "quot" => out.push('"'),
                        "apos" | "#39" => out.push('\''),
                        "nbsp" => out.push(' '),
                        _ => {
                            if let Some(num) = entity
                                .strip_prefix("#x")
                                .and_then(|h| u32::from_str_radix(h, 16).ok())
                                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                                && let Some(ch) = char::from_u32(num)
                            {
                                out.push(ch);
                            }
                        }
                    }
                } else {
                    out.push('&');
                    out.push_str(&entity);
                }
            }
            _ => out.push(c),
        }
    }
    // Collapse 3+ blank lines and trim trailing spaces per line.
    let mut lines: Vec<&str> = out.lines().map(str::trim_end).collect();
    lines.dedup_by(|a, b| a.is_empty() && b.is_empty());
    lines.join("\n").trim().to_string()
}

/// Decompresses an LZFu-compressed RTF body (MS-OXRTFCP) and strips the
/// RTF markup to text. `None` when the stream is not LZFu.
fn rtf_to_text(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 16 {
        return None;
    }
    let raw_size = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
    let magic = &bytes[8..12];
    let body = &bytes[16..];
    let rtf: Vec<u8> = if magic == b"LZFu" {
        // Dictionary seeded with the standard preamble.
        const PREAMBLE: &[u8] = b"{\\rtf1\\ansi\\mac\\deff0\\deftab720{\\fonttbl;}{\\f0\\fnil \\froman \\fswiss \\fmodern \\fscript \\fdecor MS Sans SerifSymbolArialTimes New RomanCourier{\\colortbl\\red0\\green0\\blue0\r\n\\par \\pard\\plain\\f0\\fs20\\b\\i\\u\\tab\\tx";
        let mut dict = [b' '; 4096];
        dict[..PREAMBLE.len()].copy_from_slice(PREAMBLE);
        let mut write = PREAMBLE.len();
        let mut out: Vec<u8> = Vec::with_capacity(raw_size.min(64 * 1024 * 1024));
        let mut i = 0;
        while i < body.len() && out.len() < raw_size {
            let control = body[i];
            i += 1;
            for bit in 0..8 {
                if out.len() >= raw_size || i >= body.len() {
                    break;
                }
                if control & (1 << bit) == 0 {
                    let byte = body[i];
                    i += 1;
                    out.push(byte);
                    dict[write] = byte;
                    write = (write + 1) % 4096;
                } else {
                    if i + 1 >= body.len() {
                        break;
                    }
                    let offset =
                        ((usize::from(body[i]) << 4) | (usize::from(body[i + 1]) >> 4)) & 0xFFF;
                    let length = (usize::from(body[i + 1]) & 0xF) + 2;
                    i += 2;
                    if offset == write {
                        // End marker.
                        i = body.len();
                        break;
                    }
                    for k in 0..length {
                        let byte = dict[(offset + k) % 4096];
                        out.push(byte);
                        dict[write] = byte;
                        write = (write + 1) % 4096;
                        if out.len() >= raw_size {
                            break;
                        }
                    }
                }
            }
        }
        out
    } else if magic == b"MELA" {
        body.to_vec()
    } else {
        return None;
    };
    let text = String::from_utf8_lossy(&rtf);
    Some(strip_rtf(&text))
}

/// RTF markup to text, small and forgiving: groups for fonts/colours/info
/// are skipped, `\par`/`\line` break lines, `\'hh` and `\uN` decode.
fn strip_rtf(rtf: &str) -> String {
    let bytes = rtf.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    let mut skip_depth: Option<usize> = None;
    let mut depth = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                if skip_depth == Some(depth) {
                    skip_depth = None;
                }
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                match bytes[i] {
                    b'\'' if i + 2 < bytes.len() => {
                        let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                        if skip_depth.is_none()
                            && let Ok(byte) = u8::from_str_radix(hex, 16)
                        {
                            out.push_str(&decode_codepage(&[byte], 1252));
                        }
                        i += 3;
                    }
                    b'\\' | b'{' | b'}' => {
                        if skip_depth.is_none() {
                            out.push(bytes[i] as char);
                        }
                        i += 1;
                    }
                    b'*' => {
                        // Destination group: skip it whole.
                        if skip_depth.is_none() {
                            skip_depth = Some(depth);
                        }
                        i += 1;
                    }
                    _ => {
                        let start = i;
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = &rtf[start..i];
                        let num_start = i;
                        if i < bytes.len() && bytes[i] == b'-' {
                            i += 1;
                        }
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        let number: Option<i32> = rtf[num_start..i].parse().ok();
                        if i < bytes.len() && bytes[i] == b' ' {
                            i += 1;
                        }
                        if matches!(
                            word,
                            "fonttbl"
                                | "colortbl"
                                | "stylesheet"
                                | "info"
                                | "pict"
                                | "themedata"
                                | "colorschememapping"
                                | "datastore"
                        ) && skip_depth.is_none()
                        {
                            skip_depth = Some(depth);
                        } else if skip_depth.is_none() {
                            match word {
                                "par" | "line" | "row" => out.push('\n'),
                                "tab" | "cell" => out.push('\t'),
                                "u" => {
                                    if let Some(n) = number {
                                        let code = if n < 0 { n + 65536 } else { n };
                                        if let Some(ch) =
                                            u32::try_from(code).ok().and_then(char::from_u32)
                                        {
                                            out.push(ch);
                                        }
                                    }
                                    // Skip the fallback character.
                                    if i < bytes.len() && bytes[i] == b'?' {
                                        i += 1;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            _ => {
                if skip_depth.is_none() {
                    // Copy one UTF-8 char.
                    let rest = &rtf[i..];
                    let ch = rest.chars().next().unwrap_or(' ');
                    out.push(ch);
                    i += ch.len_utf8();
                } else {
                    i += 1;
                }
            }
        }
    }
    let mut lines: Vec<&str> = out.lines().map(str::trim_end).collect();
    lines.dedup_by(|a, b| a.is_empty() && b.is_empty());
    lines.join("\n").trim().to_string()
}

/// A parsed mail search query (Feature 3 operators + free text).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MailQuery {
    /// `from:` terms (all must match).
    pub from: Vec<String>,
    /// `to:` terms.
    pub to: Vec<String>,
    /// `subject:` terms.
    pub subject: Vec<String>,
    /// `has:attachment`.
    pub has_attachment: bool,
    /// `ext:` attachment extensions (any may match).
    pub ext: Vec<String>,
    /// `before:YYYY-MM-DD` (exclusive, UTC).
    pub before_unix: Option<i64>,
    /// `after:YYYY-MM-DD` (inclusive, UTC).
    pub after_unix: Option<i64>,
    /// `type:mail` (only ordinary mail).
    pub type_mail: bool,
    /// Free-text terms (all must match somewhere).
    pub text: Vec<String>,
}

fn parse_date(text: &str) -> Option<i64> {
    let mut parts = text.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from((month + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400)
}

impl MailQuery {
    /// Parses operators and free text. Quoted phrases stay one term;
    /// unknown `key:value` pairs are treated as free text.
    pub fn parse(input: &str) -> Self {
        let mut query = Self::default();
        let mut terms: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut quoted = false;
        for c in input.chars() {
            match c {
                '"' => quoted = !quoted,
                c if c.is_whitespace() && !quoted => {
                    if !current.is_empty() {
                        terms.push(std::mem::take(&mut current));
                    }
                }
                c => current.push(c),
            }
        }
        if !current.is_empty() {
            terms.push(current);
        }
        for term in terms {
            let lower = term.to_ascii_lowercase();
            let mut handled = true;
            if let Some(v) = lower.strip_prefix("from:") {
                query.from.push(v.to_string());
            } else if let Some(v) = lower.strip_prefix("to:") {
                query.to.push(v.to_string());
            } else if let Some(v) = lower.strip_prefix("subject:") {
                query.subject.push(v.to_string());
            } else if lower == "has:attachment" || lower == "has:attachments" {
                query.has_attachment = true;
            } else if let Some(v) = lower.strip_prefix("ext:") {
                query.ext.push(v.trim_start_matches('.').to_string());
            } else if let Some(v) = lower.strip_prefix("before:") {
                query.before_unix = parse_date(v).or(query.before_unix);
            } else if let Some(v) = lower.strip_prefix("after:") {
                query.after_unix = parse_date(v).or(query.after_unix);
            } else if lower == "type:mail" {
                query.type_mail = true;
            } else {
                handled = false;
            }
            if !handled {
                query.text.push(lower);
            }
        }
        query
    }

    /// Whether the query is empty (matches everything).
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The summary-only part of the match (no body needed).
    pub fn matches_summary(&self, summary: &MailSummary) -> bool {
        if self.type_mail && !summary.is_mail() {
            return false;
        }
        if self.has_attachment && !summary.has_attachments {
            return false;
        }
        if let Some(before) = self.before_unix
            && summary.date_unix.is_none_or(|d| d >= before)
        {
            return false;
        }
        if let Some(after) = self.after_unix
            && summary.date_unix.is_none_or(|d| d < after)
        {
            return false;
        }
        // Contents tables often carry names without addresses: an
        // address term against a name-only summary is undecided here and
        // checked against the opened message in `search_archive`.
        let from = summary.from.to_ascii_lowercase();
        if !self
            .from
            .iter()
            .all(|t| from.contains(t) || (t.contains('@') && !from.contains('@')))
        {
            return false;
        }
        let to = summary.to.to_ascii_lowercase();
        if !self
            .to
            .iter()
            .all(|t| to.contains(t) || (t.contains('@') && !to.contains('@')))
        {
            return false;
        }
        let subject = summary.subject.to_ascii_lowercase();
        self.subject.iter().all(|t| subject.contains(t))
    }
}

/// One search hit with its snippet.
#[derive(Clone, Debug)]
pub struct MailHit {
    /// The message summary.
    pub summary: MailSummary,
    /// The matching line (body, subject or attachment), when there is one.
    pub snippet: String,
}

/// What a mail search came to.
#[derive(Clone, Debug, Default)]
pub struct MailSearchOutcome {
    /// Hits in archive order.
    pub hits: Vec<MailHit>,
    /// Password-protected attachments/archives skipped (Feature 2).
    pub skipped: Vec<SkippedProtected>,
    /// Messages opened and checked.
    pub scanned: usize,
    /// Messages that could not be opened.
    pub errors: usize,
    /// Cancelled before finishing (hits are partial).
    pub cancelled: bool,
}

fn snippet_around(text: &str, needle_lower: &str) -> Option<String> {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(at) = lower.find(needle_lower) {
            let start = line[..at].chars().count().saturating_sub(40);
            let snippet: String = line.chars().skip(start).take(140).collect();
            return Some(snippet.trim().to_string());
        }
    }
    None
}

/// One reader backend, generated for each PST crate. The two crates share
/// Microsoft's `outlook-pst` API but are distinct types, so the backend is
/// written once here and expanded for both: `pstsmith` (the maintained
/// fork, whose reader handles attachments and embedded mail correctly) for
/// PST and older OST layouts, and `outlook-pst-ost` for the Outlook 2013
/// OST layout (`wVer` 36, 4 KiB pages) that pstsmith cannot read. Both are
/// MIT; see THIRD_PARTY_NOTICES.md.
macro_rules! mail_backend {
    ($name:ident, $krate:ident) => {
        mod $name {
            use super::*;
            use $krate::ltp::prop_context::PropertyValue;
            use $krate::ltp::table_context::TableContext;
            use $krate::messaging::attachment::{
                AnsiAttachment, Attachment, AttachmentData, UnicodeAttachment,
            };
            use $krate::messaging::folder::Folder;
            use $krate::messaging::message::{AnsiMessage, Message, UnicodeMessage};
            use $krate::messaging::store::{AnsiStore, EntryId, Store, UnicodeStore};
            use $krate::ndb::node_id::NodeId;
            use $krate::{AnsiPstFile, UnicodePstFile};

            enum StoreKind {
                Unicode(Rc<UnicodeStore>),
                Ansi(Rc<AnsiStore>),
            }

            impl StoreKind {
                fn store(&self) -> Rc<dyn Store> {
                    match self {
                        Self::Unicode(s) => Rc::clone(s) as Rc<dyn Store>,
                        Self::Ansi(s) => Rc::clone(s) as Rc<dyn Store>,
                    }
                }
            }

            struct Opened {
                kind: StoreKind,
                format: &'static str,
            }

            fn open(path: &Path) -> Result<Opened, MailError> {
                let mut file = File::open(path)?;
                let mut header = [0u8; 12];
                if file.read_exact(&mut header).is_err() || &header[..4] != b"!BDN" {
                    return Err(MailError::NotMailArchive);
                }
                let version = u16::from_le_bytes([header[10], header[11]]);
                file.seek(SeekFrom::Start(0))?;
                // The reader takes ownership of a Read+Seek; a plain File keeps this
                // strictly read-only (no write lock, no repair, no AMap rebuild).
                match version {
                    14 | 15 => Ok(Opened {
                        kind: StoreKind::Ansi(AnsiStore::read(Rc::new(AnsiPstFile::read_from(
                            Box::new(file),
                        )?))?),
                        format: "ANSI PST",
                    }),
                    23 => Ok(Opened {
                        kind: StoreKind::Unicode(UnicodeStore::read(Rc::new(
                            UnicodePstFile::read_from(Box::new(file))?,
                        ))?),
                        format: "Unicode PST/OST",
                    }),
                    36 => Ok(Opened {
                        kind: StoreKind::Unicode(UnicodeStore::read(Rc::new(
                            UnicodePstFile::read_from(Box::new(file))?,
                        ))?),
                        format: "OST (Outlook 2013 layout)",
                    }),
                    other => Err(MailError::Unsupported(format!(
                        "file format version {other}"
                    ))),
                }
            }

            fn entry_id(store: &dyn Store, node: u32) -> io::Result<EntryId> {
                store.properties().make_entry_id(NodeId::from(node))
            }

            /// The mailbox top folder: the IPM subtree when the store names one, else
            /// (OSTs) the `IPM_SUBTREE` under `Root - Mailbox`, else the root itself.
            fn top_folder(store: &dyn Store) -> Result<Rc<dyn Folder>, MailError> {
                if let Ok(id) = store.properties().ipm_sub_tree_entry_id()
                    && let Ok(folder) = store.open_folder(&id)
                {
                    return Ok(folder);
                }
                const NID_ROOT_FOLDER: u32 = 0x122;
                let root = store.open_folder(&entry_id(store, NID_ROOT_FOLDER)?)?;
                for top in subfolders(store, root.as_ref()) {
                    for folder in subfolders(store, top.as_ref()) {
                        let name = folder.properties().display_name().unwrap_or_default();
                        let has_folders = folder
                            .hierarchy_table()
                            .is_some_and(|t| t.rows_matrix().next().is_some());
                        if name.trim_end_matches('\0') == "IPM_SUBTREE" && has_folders {
                            return Ok(folder);
                        }
                    }
                }
                Ok(root)
            }

            fn subfolders(store: &dyn Store, folder: &dyn Folder) -> Vec<Rc<dyn Folder>> {
                let Some(table) = folder.hierarchy_table() else {
                    return Vec::new();
                };
                table
                    .rows_matrix()
                    .filter_map(|row| entry_id(store, u32::from(row.id())).ok())
                    .filter_map(|id| store.open_folder(&id).ok())
                    .collect()
            }

            /// The wanted columns of every row of `table`: row id + values by prop id.
            fn rows(
                table: &dyn TableContext,
                wanted: &[u16],
            ) -> Vec<(u32, HashMap<u16, PropertyValue>)> {
                let context = table.context();
                let columns: Vec<_> = context
                    .columns()
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| wanted.contains(&c.prop_id()))
                    .collect();
                let mut out = Vec::new();
                for row in table.rows_matrix() {
                    let Ok(values) = row.columns(context) else {
                        continue;
                    };
                    let mut found = HashMap::new();
                    for (index, column) in &columns {
                        if let Some(Some(value)) = values.get(*index)
                            && let Ok(value) = table.read_column(value, column.prop_type())
                        {
                            found.insert(column.prop_id(), value);
                        }
                    }
                    out.push((u32::from(row.id()), found));
                }
                out
            }

            fn prop_string(value: Option<&PropertyValue>, code_page: u32) -> Option<String> {
                let text = match value? {
                    PropertyValue::Unicode(v) => String::from_utf16_lossy(v.buffer()),
                    PropertyValue::String8(v) => decode_codepage(v.buffer(), code_page),
                    _ => return None,
                };
                Some(text.trim_end_matches('\0').to_string())
            }

            fn prop_int(value: Option<&PropertyValue>) -> Option<i64> {
                match value? {
                    PropertyValue::Integer16(v) => Some(i64::from(*v)),
                    PropertyValue::Integer32(v) => Some(i64::from(*v)),
                    PropertyValue::Integer64(v) => Some(*v),
                    PropertyValue::Boolean(v) => Some(i64::from(*v)),
                    _ => None,
                }
            }

            fn prop_time_unix(value: Option<&PropertyValue>) -> Option<i64> {
                match value? {
                    PropertyValue::Time(filetime) if *filetime > 0 => {
                        Some(filetime.div_euclid(10_000_000) - 11_644_473_600)
                    }
                    _ => None,
                }
            }

            fn prop_binary<'a>(value: Option<&'a PropertyValue>) -> Option<&'a [u8]> {
                match value? {
                    PropertyValue::Binary(v) => Some(v.buffer()),
                    _ => None,
                }
            }

            /// A subject with Outlook's prefix marker (`0x01` + prefix length) removed.
            fn clean_subject(text: &str) -> String {
                let mut chars = text.chars();
                let text = if chars.next() == Some('\u{1}') {
                    chars.next();
                    chars.as_str()
                } else {
                    text
                };
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            }

            fn mailbox_display(name: Option<String>, address: Option<String>) -> String {
                let name = name
                    .map(|n| n.split_whitespace().collect::<Vec<_>>().join(" "))
                    .filter(|n| !n.is_empty());
                let address = address.filter(|a| !a.trim().is_empty());
                match (name, address) {
                    (Some(name), Some(address)) if name != address => format!("{name} <{address}>"),
                    (Some(name), _) => name,
                    (None, Some(address)) => address,
                    (None, None) => String::new(),
                }
            }

            fn sender_of(get: &dyn Fn(u16) -> Option<String>) -> String {
                let smtp = |kind: Option<String>, address: Option<String>| {
                    kind.filter(|k| k.eq_ignore_ascii_case("SMTP")).and(address)
                };
                let address = [
                    get(P_SENDER_SMTP),
                    get(P_SENT_REP_SMTP),
                    smtp(get(P_SENDER_ADDRTYPE), get(P_SENDER_EMAIL)),
                    get(P_SENT_REP_EMAIL),
                    get(P_SENDER_EMAIL),
                ]
                .into_iter()
                .flatten()
                .find(|a| a.contains('@'));
                mailbox_display(get(P_SENDER_NAME).or_else(|| get(P_SENT_REP_NAME)), address)
            }

            /// Lists the archive's folders and message summaries. `progress` is called
            /// with (messages listed so far, folders done) as folders complete; setting
            /// `cancel` stops between folders and returns what was listed, marked
            /// cancelled. Runs on the caller's thread.
            pub(super) fn load_archive(
                path: &Path,
                cancel: &AtomicBool,
                progress: &mut dyn FnMut(usize, usize),
            ) -> Result<MailArchiveInfo, MailError> {
                let opened = open(path)?;
                let store = opened.kind.store();
                let mut info = MailArchiveInfo {
                    display_name: store
                        .properties()
                        .display_name()
                        .map(|n| n.trim_end_matches('\0').trim().to_string())
                        .unwrap_or_default(),
                    format: opened.format.to_string(),
                    password_protected: prop_int(store.properties().get(P_PST_PASSWORD))
                        .is_some_and(|v| v != 0),
                    ..MailArchiveInfo::default()
                };
                let top = top_folder(store.as_ref())?;
                // Depth-first walk with an explicit stack; visited ids guard cycles.
                let mut stack: Vec<(Rc<dyn Folder>, String, usize)> =
                    subfolders(store.as_ref(), top.as_ref())
                        .into_iter()
                        .rev()
                        .map(|f| (f, String::new(), 0))
                        .collect();
                // The top itself can hold messages in some stores; list it first when
                // it has a contents table with rows and a real name.
                let mut visited: HashSet<u32> = HashSet::new();
                let mut folders_done = 0usize;
                while let Some((folder, parent_path, depth)) = stack.pop() {
                    if cancel.load(Ordering::Relaxed) {
                        info.cancelled = true;
                        break;
                    }
                    let folder_id = u32::from(folder.properties().node_id());
                    if !visited.insert(folder_id) || depth > MAX_DEPTH {
                        continue;
                    }
                    let name = folder
                        .properties()
                        .display_name()
                        .map(|n| n.trim_end_matches('\0').trim().to_string())
                        .unwrap_or_default();
                    let name = if name.is_empty() {
                        "(unnamed folder)".to_string()
                    } else {
                        name
                    };
                    let folder_path = if parent_path.is_empty() {
                        name.clone()
                    } else {
                        format!("{parent_path}/{name}")
                    };
                    let mut count = 0usize;
                    if let Some(table) = folder.contents_table() {
                        let wanted = [
                            P_CLASS,
                            P_SUBJECT,
                            P_SUBMIT_TIME,
                            P_SENDER_NAME,
                            P_SENDER_EMAIL,
                            P_SENDER_SMTP,
                            P_SENT_REP_NAME,
                            P_SENT_REP_SMTP,
                            P_DISPLAY_TO,
                            P_DELIVERY_TIME,
                            P_MESSAGE_SIZE,
                            P_HAS_ATTACH,
                            P_MESSAGE_FLAGS,
                            P_MESSAGE_CODEPAGE,
                        ];
                        for (id, values) in rows(table.as_ref(), &wanted) {
                            if info.messages.len() >= MAX_SUMMARIES {
                                info.truncated = true;
                                break;
                            }
                            let code_page = prop_int(values.get(&P_MESSAGE_CODEPAGE))
                                .map_or(1252, |c| c as u32);
                            let get = |prop: u16| {
                                prop_string(values.get(&prop), code_page)
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty())
                            };
                            info.messages.push(MailSummary {
                                id,
                                folder_id,
                                folder_path: folder_path.clone(),
                                subject: get(P_SUBJECT)
                                    .map(|s| clean_subject(&s))
                                    .unwrap_or_default(),
                                from: sender_of(&get),
                                to: get(P_DISPLAY_TO).unwrap_or_default(),
                                date_unix: prop_time_unix(values.get(&P_DELIVERY_TIME))
                                    .or_else(|| prop_time_unix(values.get(&P_SUBMIT_TIME))),
                                size: prop_int(values.get(&P_MESSAGE_SIZE))
                                    .map_or(0, |v| v.max(0) as u64),
                                has_attachments: prop_int(values.get(&P_HAS_ATTACH))
                                    .is_some_and(|v| v != 0)
                                    || prop_int(values.get(&P_MESSAGE_FLAGS))
                                        .is_some_and(|flags| flags & 0x10 != 0),
                                message_class: get(P_CLASS).unwrap_or_default(),
                            });
                            count += 1;
                        }
                    }
                    info.folders.push(MailFolder {
                        id: folder_id,
                        name,
                        path: folder_path.clone(),
                        depth,
                        count,
                    });
                    folders_done += 1;
                    progress(info.messages.len(), folders_done);
                    if info.truncated {
                        break;
                    }
                    for sub in subfolders(store.as_ref(), folder.as_ref())
                        .into_iter()
                        .rev()
                    {
                        stack.push((sub, folder_path.clone(), depth + 1));
                    }
                }
                Ok(info)
            }

            fn recipients(message: &dyn Message, code_page: u32) -> (Vec<String>, Vec<String>) {
                let (mut to, mut cc) = (Vec::new(), Vec::new());
                let Some(table) = message.recipient_table() else {
                    return (to, cc);
                };
                let wanted = [
                    P_RECIPIENT_TYPE,
                    P_DISPLAY_NAME,
                    P_ADDRTYPE,
                    P_EMAIL_ADDRESS,
                    P_SMTP_ADDRESS,
                ];
                for (_, values) in rows(table.as_ref(), &wanted) {
                    let get = |prop: u16| {
                        prop_string(values.get(&prop), code_page)
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                    };
                    let address = get(P_SMTP_ADDRESS)
                        .filter(|a| a.contains('@'))
                        .or_else(|| get(P_EMAIL_ADDRESS).filter(|a| a.contains('@')));
                    let display = mailbox_display(get(P_DISPLAY_NAME), address);
                    if display.is_empty() {
                        continue;
                    }
                    match prop_int(values.get(&P_RECIPIENT_TYPE)).map(|t| t & 0xF) {
                        Some(2) => cc.push(display),
                        Some(3) => {}
                        _ => to.push(display),
                    }
                }
                (to, cc)
            }

            fn attachment_list(message: &dyn Message, code_page: u32) -> Vec<MailAttachment> {
                let Some(table) = message.attachment_table() else {
                    return Vec::new();
                };
                let wanted = [
                    P_DISPLAY_NAME,
                    P_ATTACH_SIZE,
                    P_ATTACH_FILENAME,
                    P_ATTACH_METHOD,
                    P_ATTACH_LONG_FILENAME,
                    P_ATTACH_MIME,
                ];
                rows(table.as_ref(), &wanted)
                    .into_iter()
                    .map(|(node, values)| {
                        let get = |prop: u16| {
                            prop_string(values.get(&prop), code_page)
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                        };
                        let method = prop_int(values.get(&P_ATTACH_METHOD)).unwrap_or(1) as i32;
                        MailAttachment {
                            node,
                            name: get(P_ATTACH_LONG_FILENAME)
                                .or_else(|| get(P_ATTACH_FILENAME))
                                .or_else(|| get(P_DISPLAY_NAME))
                                .unwrap_or_else(|| "attachment".to_string()),
                            size: prop_int(values.get(&P_ATTACH_SIZE))
                                .map_or(0, |v| v.max(0) as u64),
                            method,
                            embedded: method == 5,
                            mime: get(P_ATTACH_MIME),
                        }
                    })
                    .collect()
            }

            fn convert_message(id: u32, message: &dyn Message) -> MailMessage {
                let props = message.properties();
                let code_page = prop_int(props.get(P_MESSAGE_CODEPAGE))
                    .or_else(|| prop_int(props.get(P_INTERNET_CPID)))
                    .map_or(1252, |c| c as u32);
                let get = |prop: u16| {
                    prop_string(props.get(prop), code_page)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                };
                let class = get(P_CLASS).unwrap_or_default();
                let encrypted = class.to_ascii_lowercase().contains("smime")
                    || class.to_ascii_lowercase().contains("irm");
                let html = match prop_binary(props.get(P_HTML)) {
                    Some(bytes) => Some(decode_codepage(bytes, code_page)),
                    None => get(P_HTML),
                };
                let body = if encrypted {
                    String::new()
                } else if let Some(body) =
                    prop_string(props.get(P_BODY), code_page).filter(|b| !b.trim().is_empty())
                {
                    body.trim_end().to_string()
                } else if let Some(html) = &html {
                    html_to_text(html)
                } else if let Some(rtf) = prop_binary(props.get(P_RTF_COMPRESSED)) {
                    rtf_to_text(rtf).unwrap_or_default()
                } else {
                    String::new()
                };
                let (to, cc) = recipients(message, code_page);
                let to = if to.is_empty() {
                    get(P_DISPLAY_TO).map(|t| vec![t]).unwrap_or_default()
                } else {
                    to
                };
                let cc = if cc.is_empty() {
                    get(P_DISPLAY_CC).map(|t| vec![t]).unwrap_or_default()
                } else {
                    cc
                };
                MailMessage {
                    id,
                    subject: get(P_SUBJECT)
                        .map(|s| clean_subject(&s))
                        .unwrap_or_default(),
                    from: sender_of(&get),
                    to,
                    cc,
                    date_unix: prop_time_unix(props.get(P_SUBMIT_TIME))
                        .or_else(|| prop_time_unix(props.get(P_DELIVERY_TIME)))
                        .or_else(|| prop_time_unix(props.get(P_CREATION_TIME))),
                    body,
                    html,
                    headers: prop_string(props.get(P_TRANSPORT_HEADERS), code_page),
                    message_id: get(P_INTERNET_MESSAGE_ID),
                    message_class: class,
                    encrypted,
                    attachments: attachment_list(message, code_page),
                }
            }

            /// Opens one message by node id.
            pub(super) fn read_message(path: &Path, id: u32) -> Result<MailMessage, MailError> {
                let opened = open(path)?;
                let store = opened.kind.store();
                let message = store.open_message(&entry_id(store.as_ref(), id)?, None)?;
                Ok(convert_message(id, message.as_ref()))
            }

            /// Reads one attachment of one message: its bytes, or the embedded message
            /// for an attached mail (converted, with its own attachment list; nested
            /// attachments of an embedded message are listed but their bytes are read
            /// by exporting the embedded message as .eml from the mail view).
            pub(super) fn read_attachment(
                path: &Path,
                message_id: u32,
                node: u32,
            ) -> Result<AttachmentContent, MailError> {
                let opened = open(path)?;
                let store = opened.kind.store();
                let entry = entry_id(store.as_ref(), message_id)?;
                let sub_node = NodeId::from(node);
                let data = match &opened.kind {
                    StoreKind::Unicode(store) => {
                        let message = UnicodeMessage::read(Rc::clone(store), &entry, None)?;
                        let attachment = UnicodeAttachment::read(message, sub_node, None)?;
                        attachment_content(attachment.as_ref())
                    }
                    StoreKind::Ansi(store) => {
                        let message = AnsiMessage::read(Rc::clone(store), &entry, None)?;
                        let attachment = AnsiAttachment::read(message, sub_node, None)?;
                        attachment_content(attachment.as_ref())
                    }
                };
                data.ok_or_else(|| {
                    MailError::Unsupported(
                        "this attachment is not stored in the file (link or reference only)"
                            .to_string(),
                    )
                })
            }

            fn attachment_content(attachment: &dyn Attachment) -> Option<AttachmentContent> {
                let props = attachment.properties();
                let name = prop_string(props.get(P_ATTACH_LONG_FILENAME), 1252)
                    .or_else(|| prop_string(props.get(P_ATTACH_FILENAME), 1252))
                    .or_else(|| prop_string(props.get(P_DISPLAY_NAME), 1252))
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "attachment".to_string());
                match attachment.data()? {
                    AttachmentData::Binary(value) => Some(AttachmentContent::Bytes {
                        name,
                        bytes: value.buffer().to_vec(),
                    }),
                    AttachmentData::Message(message) => Some(AttachmentContent::Embedded(
                        Box::new(convert_message(0, message.as_ref())),
                    )),
                }
            }

            /// Searches the whole archive. Free text matches subject, sender,
            /// recipients, body and attachment names; with `attachment_content` (the
            /// caller passes the global/per-search content-search state) it also
            /// searches inside attachment contents through the content engine, and
            /// protected attachments land in the skipped report. Progress is
            /// (scanned, total); cancel stops between messages.
            pub(super) fn search_archive(
                path: &Path,
                summaries: &[MailSummary],
                query: &MailQuery,
                attachment_content: bool,
                cancel: &AtomicBool,
                progress: &mut dyn FnMut(usize, usize),
            ) -> Result<MailSearchOutcome, MailError> {
                let opened = open(path)?;
                let store = opened.kind.store();
                let mut outcome = MailSearchOutcome::default();
                let total = summaries.len();
                for (index, summary) in summaries.iter().enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        outcome.cancelled = true;
                        break;
                    }
                    if index % 25 == 0 {
                        progress(index, total);
                    }
                    if !query.matches_summary(summary) {
                        continue;
                    }
                    // Summary-only queries never open a message, unless an address
                    // term still needs the opened message to decide.
                    let address_terms = query.from.iter().chain(&query.to).any(|t| t.contains('@'));
                    if query.text.is_empty() && query.ext.is_empty() && !address_terms {
                        outcome.hits.push(MailHit {
                            summary: summary.clone(),
                            snippet: String::new(),
                        });
                        continue;
                    }
                    outcome.scanned += 1;
                    let Ok(entry) = entry_id(store.as_ref(), summary.id) else {
                        outcome.errors += 1;
                        continue;
                    };
                    let Ok(message) = store.open_message(&entry, None) else {
                        outcome.errors += 1;
                        continue;
                    };
                    let full = convert_message(summary.id, message.as_ref());
                    if full.encrypted {
                        outcome.skipped.push(SkippedProtected {
                            path: PathBuf::from(format!(
                                "{} › {} › {}",
                                path.display(),
                                summary.folder_path,
                                summary.subject
                            )),
                            kind: PasswordKind::Mail,
                        });
                        continue;
                    }
                    // Address terms the summary could not decide.
                    let full_from = full.from.to_ascii_lowercase();
                    if !query.from.iter().all(|t| full_from.contains(t)) {
                        continue;
                    }
                    let full_to =
                        format!("{} {}", full.to.join(" "), full.cc.join(" ")).to_ascii_lowercase();
                    if !query.to.iter().all(|t| full_to.contains(t)) {
                        continue;
                    }
                    if !query.ext.is_empty() {
                        let has_ext = full.attachments.iter().any(|a| {
                            let ext = a
                                .name
                                .rsplit_once('.')
                                .map(|(_, e)| e.to_ascii_lowercase())
                                .unwrap_or_default();
                            query.ext.contains(&ext)
                        });
                        if !has_ext {
                            continue;
                        }
                    }
                    if query.text.is_empty() {
                        outcome.hits.push(MailHit {
                            summary: summary.clone(),
                            snippet: String::new(),
                        });
                        continue;
                    }
                    let haystacks: Vec<String> = vec![
                        summary.subject.clone(),
                        summary.from.clone(),
                        full.to.join(" "),
                        full.cc.join(" "),
                        full.body.clone(),
                        full.attachments
                            .iter()
                            .map(|a| a.name.clone())
                            .collect::<Vec<_>>()
                            .join(" "),
                    ];
                    let mut snippet = String::new();
                    let mut all_match = true;
                    for term in &query.text {
                        let mut found = None;
                        for hay in &haystacks {
                            if let Some(line) = snippet_around(hay, term) {
                                found = Some(line);
                                break;
                            }
                        }
                        if found.is_none() && attachment_content {
                            // Inside the attachments, through the content engine.
                            if let Some(matcher) = ContentMatcher::new(term) {
                                for attachment in &full.attachments {
                                    if attachment.embedded || attachment.size == 0 {
                                        continue;
                                    }
                                    match read_attachment(path, summary.id, attachment.node) {
                                        Ok(AttachmentContent::Bytes { name, bytes }) => {
                                            match matcher.find_in_bytes(&name, &bytes, cancel) {
                                                ContentOutcome::Match(line) => {
                                                    found = Some(format!("{name}: {line}"));
                                                    break;
                                                }
                                                ContentOutcome::Protected(kind) => {
                                                    outcome.skipped.push(SkippedProtected {
                                                        path: PathBuf::from(format!(
                                                            "{} › {} › {}",
                                                            path.display(),
                                                            summary.subject,
                                                            name
                                                        )),
                                                        kind,
                                                    });
                                                }
                                                ContentOutcome::NoMatch => {}
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        match found {
                            Some(line) => {
                                if snippet.is_empty() {
                                    snippet = line;
                                }
                            }
                            None => {
                                all_match = false;
                                break;
                            }
                        }
                    }
                    if all_match {
                        outcome.hits.push(MailHit {
                            summary: summary.clone(),
                            snippet,
                        });
                    }
                }
                progress(total.min(outcome.scanned + outcome.hits.len()), total);
                Ok(outcome)
            }

            /// Every attachment in the archive (the vault's source, Feature 14).
            /// Opens each message that has attachments; progress (done, total),
            /// cancel between messages. Returns (items, errors, cancelled).
            pub(super) fn collect_attachments(
                path: &Path,
                summaries: &[MailSummary],
                cancel: &AtomicBool,
                progress: &mut dyn FnMut(usize, usize),
            ) -> Result<(Vec<VaultItem>, usize, bool), MailError> {
                let opened = open(path)?;
                let store = opened.kind.store();
                let with_attachments: Vec<&MailSummary> =
                    summaries.iter().filter(|s| s.has_attachments).collect();
                let total = with_attachments.len();
                let mut items = Vec::new();
                let mut errors = 0usize;
                let mut cancelled = false;
                for (index, summary) in with_attachments.iter().enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        cancelled = true;
                        break;
                    }
                    if index % 25 == 0 {
                        progress(index, total);
                    }
                    let Ok(entry) = entry_id(store.as_ref(), summary.id) else {
                        errors += 1;
                        continue;
                    };
                    let Ok(message) = store.open_message(&entry, None) else {
                        errors += 1;
                        continue;
                    };
                    let code_page = prop_int(message.properties().get(P_MESSAGE_CODEPAGE))
                        .map_or(1252, |c| c as u32);
                    for attachment in attachment_list(message.as_ref(), code_page) {
                        items.push(VaultItem {
                            message_id: summary.id,
                            node: attachment.node,
                            name: attachment.name,
                            size: attachment.size,
                            sender: summary.from.clone(),
                            subject: summary.subject.clone(),
                            folder_path: summary.folder_path.clone(),
                            date_unix: summary.date_unix,
                            embedded: attachment.embedded,
                        });
                    }
                }
                progress(total, total);
                Ok((items, errors, cancelled))
            }
        }
    };
}

mail_backend!(backend_pst, pstsmith);
mail_backend!(backend_ost, outlook_pst);

/// The Outlook 2013 OST layout (`wVer` 36) needs the OST backend; every
/// other layout goes to the pstsmith backend.
fn is_ost_2013(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 12];
    file.read_exact(&mut header).is_ok()
        && &header[..4] == b"!BDN"
        && u16::from_le_bytes([header[10], header[11]]) == 36
}

/// Lists the archive's folders and message summaries. `progress` is called
/// with (messages listed so far, folders done) as folders complete; setting
/// `cancel` stops between folders and returns what was listed, marked
/// cancelled. Runs on the caller's thread.
pub fn load_archive(
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<MailArchiveInfo, MailError> {
    if is_ost_2013(path) {
        backend_ost::load_archive(path, cancel, progress)
    } else {
        backend_pst::load_archive(path, cancel, progress)
    }
}

/// Opens one message by node id.
pub fn read_message(path: &Path, id: u32) -> Result<MailMessage, MailError> {
    if is_ost_2013(path) {
        backend_ost::read_message(path, id)
    } else {
        backend_pst::read_message(path, id)
    }
}

/// Reads one attachment of one message: its bytes, or the embedded message
/// for an attached mail.
pub fn read_attachment(
    path: &Path,
    message_id: u32,
    node: u32,
) -> Result<AttachmentContent, MailError> {
    if is_ost_2013(path) {
        backend_ost::read_attachment(path, message_id, node)
    } else {
        backend_pst::read_attachment(path, message_id, node)
    }
}

/// Searches the whole archive (see [`MailQuery`]). With
/// `attachment_content` — the caller passes the global/per-search
/// content-search state — free text also searches inside attachment
/// contents through the content engine, and protected attachments land in
/// the skipped report. Progress is (scanned, total); cancel stops between
/// messages.
pub fn search_archive(
    path: &Path,
    summaries: &[MailSummary],
    query: &MailQuery,
    attachment_content: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<MailSearchOutcome, MailError> {
    if is_ost_2013(path) {
        backend_ost::search_archive(path, summaries, query, attachment_content, cancel, progress)
    } else {
        backend_pst::search_archive(path, summaries, query, attachment_content, cancel, progress)
    }
}

/// Every attachment in the archive (the vault's source, Feature 14).
/// Returns (items, errors, cancelled).
pub fn collect_attachments(
    path: &Path,
    summaries: &[MailSummary],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<(Vec<VaultItem>, usize, bool), MailError> {
    if is_ost_2013(path) {
        backend_ost::collect_attachments(path, summaries, cancel, progress)
    } else {
        backend_pst::collect_attachments(path, summaries, cancel, progress)
    }
}

/// Formats Unix seconds as `YYYY-MM-DD HH:MM` UTC.
pub fn format_date(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let in_day = unix.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        in_day / 3600,
        in_day % 3600 / 60
    )
}

/// Formats Unix seconds as an RFC 2822 date (for .eml headers), UTC.
pub fn format_rfc2822(unix: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = unix.div_euclid(86_400);
    let in_day = unix.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{}, {d:02} {} {y:04} {:02}:{:02}:{:02} +0000",
        DAYS[days.rem_euclid(7) as usize],
        MONTHS[(m - 1) as usize],
        in_day / 3600,
        in_day % 3600 / 60,
        in_day % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pstsmith::{
        UnicodePstAttachedMessage, UnicodePstAttachment, UnicodePstFile, UnicodePstImportance,
        UnicodePstMessage, UnicodePstRecipient, UnicodePstRecipientType, UnicodePstSender,
    };

    fn filetime(unix: i64) -> i64 {
        (unix + 11_644_473_600) * 10_000_000
    }

    fn message<'a>(
        subject: &'a str,
        body: &'a str,
        recipients: &'a [UnicodePstRecipient<'a>],
    ) -> UnicodePstMessage<'a> {
        UnicodePstMessage {
            message_class: "IPM.Note",
            subject,
            sender: Some(UnicodePstSender {
                name: "Alice Example",
                email: "alice@example.com",
                address_type: "SMTP",
            }),
            recipients,
            body,
            html_body: None,
            message_id: Some("<test-1@example.com>"),
            delivery_time: Some(filetime(1_700_000_000)),
            creation_time: filetime(1_700_000_000),
            last_modification_time: filetime(1_700_000_000),
            unsent: false,
            properties: &[],
            named_properties: &[],
            search_key: None,
            is_read: true,
            importance: UnicodePstImportance::Normal,
            client_submit_time: Some(filetime(1_700_000_000)),
            categories: &[],
            transport_headers: None,
        }
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.pst");
        let recipients = [UnicodePstRecipient {
            name: "Bob Example",
            email: "bob@example.com",
            recipient_type: UnicodePstRecipientType::To,
            properties: &[],
        }];
        let inner = message("Inner subject", "Inner body text.", &recipients);
        let attachments = [
            UnicodePstAttachment {
                filename: "notes.txt",
                mime_type: "text/plain",
                content_id: None,
                data: b"attachment needle inside the file",
                stream: None,
                hidden: false,
                attached_message: None,
            },
            UnicodePstAttachment {
                filename: "inner.msg",
                mime_type: "message/rfc822",
                content_id: None,
                data: b"",
                stream: None,
                hidden: false,
                attached_message: Some(Box::new(UnicodePstAttachedMessage {
                    message: inner,
                    attachments: Vec::new(),
                })),
            },
        ];
        let outer = message(
            "Quarterly report",
            "Hello Bob,\nThe quarterly numbers are attached.\n",
            &recipients,
        );
        UnicodePstFile::create_in_folder_with_attachments(
            &path,
            &["Projects", "2026"],
            &outer,
            &attachments,
        )
        .unwrap();
        (dir, path)
    }

    #[test]
    fn lists_reads_and_searches_a_real_pst() {
        let (_dir, path) = fixture();
        let cancel = AtomicBool::new(false);
        let info = load_archive(&path, &cancel, &mut |_, _| {}).unwrap();
        assert_eq!(info.messages.len(), 1, "folders: {:?}", info.folders);
        let summary = &info.messages[0];
        assert_eq!(summary.subject, "Quarterly report");
        assert!(summary.from.contains("Alice"), "{}", summary.from);
        assert_eq!(summary.folder_path, "Projects/2026");
        assert!(summary.has_attachments);
        assert_eq!(summary.date_unix, Some(1_700_000_000));

        let full = read_message(&path, summary.id).unwrap();
        assert!(full.body.contains("quarterly numbers"));
        assert_eq!(full.attachments.len(), 2);
        assert!(full.to.iter().any(|t| t.contains("bob@example.com")));
        assert!(full.from.contains("alice@example.com"), "{}", full.from);

        let text = full
            .attachments
            .iter()
            .find(|a| a.name == "notes.txt")
            .unwrap();
        match read_attachment(&path, summary.id, text.node).unwrap() {
            AttachmentContent::Bytes { bytes, .. } => {
                assert_eq!(bytes, b"attachment needle inside the file");
            }
            AttachmentContent::Embedded(_) => panic!("notes.txt is not embedded"),
        }
        let embedded = full
            .attachments
            .iter()
            .find(|a| a.embedded)
            .expect("embedded message listed");
        match read_attachment(&path, summary.id, embedded.node).unwrap() {
            AttachmentContent::Embedded(inner) => {
                assert_eq!(inner.subject, "Inner subject");
                assert!(inner.body.contains("Inner body"));
            }
            AttachmentContent::Bytes { .. } => panic!("expected embedded message"),
        }

        // Operators + free text + attachment content.
        let query = MailQuery::parse(
            "from:alice@example.com subject:quarterly has:attachment ext:txt type:mail after:2023-01-01 before:2024-01-01 numbers",
        );
        let outcome = search_archive(
            &path,
            &info.messages,
            &query,
            false,
            &cancel,
            &mut |_, _| {},
        )
        .unwrap();
        assert_eq!(outcome.hits.len(), 1);
        assert!(outcome.hits[0].snippet.contains("quarterly"));

        let query = MailQuery::parse("needle");
        let without = search_archive(
            &path,
            &info.messages,
            &query,
            false,
            &cancel,
            &mut |_, _| {},
        )
        .unwrap();
        assert!(without.hits.is_empty(), "attachment content off");
        let with =
            search_archive(&path, &info.messages, &query, true, &cancel, &mut |_, _| {}).unwrap();
        assert_eq!(with.hits.len(), 1, "attachment content on");
        assert!(with.hits[0].snippet.contains("notes.txt"));

        let (vault, errors, cancelled) =
            collect_attachments(&path, &info.messages, &cancel, &mut |_, _| {}).unwrap();
        assert_eq!(vault.len(), 2);
        assert_eq!(errors, 0);
        assert!(!cancelled);
    }

    #[test]
    fn query_parsing() {
        let query = MailQuery::parse("from:\"Alice Example\" ext:.PDF has:attachment hello world");
        assert_eq!(query.from, ["alice example"]);
        assert_eq!(query.ext, ["pdf"]);
        assert!(query.has_attachment);
        assert_eq!(query.text, ["hello", "world"]);
        assert_eq!(
            MailQuery::parse("after:1970-01-02").after_unix,
            Some(86_400)
        );
        assert!(MailQuery::parse("").is_empty());
    }

    #[test]
    fn html_and_dates() {
        assert_eq!(
            html_to_text("<p>Hello &amp; <b>welcome</b></p><p>Second&nbsp;line</p>"),
            "Hello & welcome\n\nSecond line"
        );
        assert_eq!(format_date(0), "1970-01-01 00:00");
        assert_eq!(format_rfc2822(0), "Thu, 01 Jan 1970 00:00:00 +0000");
    }

    #[test]
    fn exports_have_the_right_shapes() {
        let message = MailMessage {
            id: 7,
            subject: "Réunion — Q3".to_string(),
            from: "Alice <alice@example.com>".to_string(),
            to: vec!["Bob <bob@example.com>".to_string()],
            date_unix: Some(1_700_000_000),
            body: "Body line one.\nBody line two.".to_string(),
            message_id: Some("<abc@example.com>".to_string()),
            attachments: vec![MailAttachment {
                name: "notes.txt".to_string(),
                ..MailAttachment::default()
            }],
            ..MailMessage::default()
        };
        let attachments = [export::ExportAttachment {
            name: "notes.txt".to_string(),
            mime: Some("text/plain".to_string()),
            bytes: b"hello attachment".to_vec(),
            embedded_eml: false,
        }];
        let eml = String::from_utf8(export::eml(&message, &attachments)).unwrap();
        assert!(eml.contains("Subject: =?UTF-8?B?"));
        assert!(eml.contains("multipart/mixed"));
        assert!(eml.contains("filename=\"notes.txt\""));

        let msg = export::msg(&message, &attachments);
        assert_eq!(&msg[..8], &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        let msg_text: String = msg
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .filter_map(|unit| char::from_u32(u32::from(unit)))
            .collect();
        assert!(msg_text.contains("__properties_version1.0"));
        assert!(msg_text.contains("__attach_version1.0_#00000000"));
        assert!(msg_text.contains("notes.txt"));

        let pdf = export::pdf_bundle(std::slice::from_ref(&message));
        assert!(pdf.starts_with(b"%PDF-1.4"));
        assert!(pdf.windows(5).any(|w| w == b"%%EOF"));

        let rows = [export::RegisterRow {
            folder: "Inbox".to_string(),
            subject: "Réunion".to_string(),
            from: message.from.clone(),
            to: "Bob".to_string(),
            date: format_date(1_700_000_000),
            size: 1234,
            attachments: "notes.txt".to_string(),
        }];
        let xlsx = export::xlsx_register(&rows);
        assert_eq!(&xlsx[..2], b"PK");
        let xlsx_text = String::from_utf8_lossy(&xlsx);
        assert!(xlsx_text.contains("xl/worksheets/sheet1.xml"));
        assert!(xlsx_text.contains("Mail register"));
        let csv = String::from_utf8(export::csv_register(&rows)).unwrap();
        assert!(csv.contains("\"Subject\""));
        assert!(csv.contains("Réunion"));
    }
}
