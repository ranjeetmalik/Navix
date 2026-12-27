// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX 1.1.4 Stage D pure engines (Features 10-13, 16-18): duplicate
//! keep rules, smart-rename heuristics over extracted document text,
//! watch-folder rule matching, one-way mirror (backup/sync) diffing,
//! snippet search and LAN-share access checks.
//!
//! Everything here is pure: no disk, no threads, no watching. The app
//! runs these only on the user's click (or, for watch rules and a
//! scheduled backup, only while the user has explicitly enabled that
//! rule/pair), with progress and cancel around the file work.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

// ---------- Feature 10: duplicate keep rules ----------

/// Which copy of a duplicate group stays when a keep rule is applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeepRule {
    /// The first copy in path order (the pre-Stage-D default).
    #[default]
    First,
    /// The most recently modified copy.
    Newest,
    /// The least recently modified copy.
    Oldest,
    /// A copy inside the chosen folder when the group has one there,
    /// else the first copy.
    InFolder,
}

/// Index of the copy `rule` keeps. `files` is (path, modified) in the
/// order shown; ties keep the earliest in that order, and a missing
/// modified time counts as the oldest possible.
pub fn keep_index(
    files: &[(PathBuf, Option<SystemTime>)],
    rule: KeepRule,
    keep_folder: Option<&Path>,
) -> usize {
    if files.is_empty() {
        return 0;
    }
    match rule {
        KeepRule::First => 0,
        KeepRule::Newest => files
            .iter()
            .enumerate()
            .max_by_key(|(_, (_, modified))| *modified)
            .map_or(0, |(ix, _)| ix),
        KeepRule::Oldest => files
            .iter()
            .enumerate()
            .min_by_key(|(_, (_, modified))| *modified)
            .map_or(0, |(ix, _)| ix),
        KeepRule::InFolder => keep_folder
            .and_then(|folder| {
                files
                    .iter()
                    .position(|(path, _)| path.parent() == Some(folder) || path.starts_with(folder))
            })
            .unwrap_or(0),
    }
}

// ---------- Feature 12: smart rename from content ----------

/// What the heuristics found in a document's extracted text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocFields {
    /// `YYYY-MM-DD`, when a plausible date was found.
    pub date: Option<String>,
    /// The other party: a company/person named after From/To/Vendor/
    /// Customer/Bill to/Issued by, or a `... Pvt Ltd` style line.
    pub party: Option<String>,
    /// A title: an explicit Title/Subject line, else the first
    /// substantial heading-like line.
    pub title: Option<String>,
}

const MONTHS: [(&str, u32); 24] = [
    ("january", 1),
    ("jan", 1),
    ("february", 2),
    ("feb", 2),
    ("march", 3),
    ("mar", 3),
    ("april", 4),
    ("apr", 4),
    ("may", 5),
    ("june", 6),
    ("jun", 6),
    ("july", 7),
    ("jul", 7),
    ("august", 8),
    ("aug", 8),
    ("september", 9),
    ("sep", 9),
    ("sept", 9),
    ("october", 10),
    ("oct", 10),
    ("november", 11),
    ("nov", 11),
    ("december", 12),
    ("dec", 12),
];

fn plausible(year: u32, month: u32, day: u32) -> bool {
    (1990..=2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day)
}

fn iso(year: u32, month: u32, day: u32) -> Option<String> {
    plausible(year, month, day).then(|| format!("{year:04}-{month:02}-{day:02}"))
}

/// A date in one line: ISO, `12 Dec 2026`, `Dec 12, 2026`, or a
/// numeric `12/12/2026` / `12-12-2026` read day-first (the order the
/// documents this is aimed at use; a first number over 12 forces it,
/// a second over 12 reads month-first instead).
fn date_in(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    // Word-month forms.
    for (name, month) in MONTHS {
        if let Some(at) = lower.find(name) {
            let before: String = lower[..at]
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit() || c.is_whitespace())
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let after: String = lower[at + name.len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit() || c.is_whitespace() || *c == ',')
                .collect();
            let nums = |s: &str| -> Vec<u32> {
                s.split(|c: char| !c.is_ascii_digit())
                    .filter_map(|p| p.parse().ok())
                    .collect()
            };
            let (b, a) = (nums(&before), nums(&after));
            // 12 Dec 2026
            if let (Some(day), Some(year)) = (b.last(), a.first())
                && let Some(found) = iso(*year, month, *day)
            {
                return Some(found);
            }
            // Dec 12, 2026
            if a.len() >= 2
                && let Some(found) = iso(a[1], month, a[0])
            {
                return Some(found);
            }
        }
    }
    // Numeric forms: three number groups joined by - / or .
    let groups: Vec<(usize, u32)> = {
        let mut out = Vec::new();
        let mut start: Option<usize> = None;
        for (ix, c) in line.char_indices().chain([(line.len(), ' ')]) {
            if c.is_ascii_digit() {
                start.get_or_insert(ix);
            } else if let Some(s) = start.take()
                && let Ok(n) = line[s..ix].parse::<u32>()
            {
                out.push((s, n));
            }
        }
        out
    };
    for trio in groups.windows(3) {
        let (a, b, c) = (trio[0].1, trio[1].1, trio[2].1);
        let between = |x: usize, y: usize| {
            line[x..y]
                .chars()
                .all(|ch| ch.is_ascii_digit() || matches!(ch, '-' | '/' | '.'))
        };
        if !between(trio[0].0, trio[2].0) {
            continue;
        }
        // YYYY-MM-DD first, then day-first, then month-first.
        if let Some(found) = iso(a, b, c)
            .or_else(|| iso(c, b, a))
            .or_else(|| iso(c, a, b))
        {
            return Some(found);
        }
    }
    None
}

fn clean_field(text: &str, max: usize) -> Option<String> {
    let text: String = text
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\'' | ':' | '-' | '|' | ','))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.chars().count() < 3 {
        return None;
    }
    Some(text.chars().take(max).collect::<String>().trim().to_owned())
}

/// Extracts date/party/title from extracted document text. Lines
/// labelled Date/From/To/Title/Subject win; otherwise the first date
/// anywhere, a company-looking line, and the first heading-like line.
/// Heuristics only: the dialog always previews and lets the user edit.
pub fn doc_fields(text: &str) -> DocFields {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(400)
        .collect();
    let labelled = |labels: &[&str]| -> Option<String> {
        for line in &lines {
            let lower = line.to_lowercase();
            for label in labels {
                if let Some(rest) = lower.strip_prefix(label) {
                    let rest = rest.trim_start_matches([':', '-', ' ']);
                    if !rest.is_empty() {
                        // The value in the original casing.
                        let at = line.len() - rest.len();
                        return Some(line[at..].trim().to_owned());
                    }
                }
            }
        }
        None
    };
    let date = labelled(&["date", "dated", "invoice date", "issue date"])
        .and_then(|v| date_in(&v))
        .or_else(|| lines.iter().find_map(|l| date_in(l)));
    let party = labelled(&[
        "from",
        "to",
        "vendor",
        "customer",
        "bill to",
        "billed to",
        "issued by",
        "supplier",
        "party",
        "client",
        "company",
    ])
    .and_then(|v| clean_field(&v, 60))
    .or_else(|| {
        lines.iter().find_map(|line| {
            let lower = line.to_lowercase();
            let company = [
                "pvt. ltd",
                "pvt ltd",
                "private limited",
                " ltd",
                " llp",
                " inc",
                " corp",
                "technologies",
                "solutions",
                "enterprises",
                "industries",
            ]
            .iter()
            .any(|mark| lower.contains(mark));
            (company && line.chars().count() <= 80)
                .then(|| clean_field(line, 60))
                .flatten()
        })
    });
    let title = labelled(&["title", "subject", "re"])
        .and_then(|v| clean_field(&v, 80))
        .or_else(|| {
            lines.iter().find_map(|line| {
                let count = line.chars().count();
                let heading = (8..=90).contains(&count)
                    && !line.ends_with('.')
                    && line.chars().any(|c| c.is_alphabetic())
                    && date_in(line).is_none()
                    && !line.contains('@');
                heading.then(|| clean_field(line, 80)).flatten()
            })
        });
    DocFields { date, party, title }
}

/// A Windows-safe file-name stem from `text`: invalid characters and
/// runs of separators become single spaces, trailing dots/spaces go,
/// reserved device names get a suffix, length is capped.
pub fn safe_stem(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let c = if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            || (c as u32) < 0x20
        {
            ' '
        } else {
            c
        };
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(c);
        if out.chars().count() >= max {
            break;
        }
    }
    let mut stem = out.trim().trim_end_matches(['.', ' ']).to_owned();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.to_uppercase().as_str()) {
        stem.push_str(" file");
    }
    stem
}

/// The proposed new name for `original` from `fields`:
/// `YYYY-MM-DD Party - Title.ext`, dropping the parts not found.
/// `None` when nothing was found (the file keeps its name).
pub fn proposed_name(original: &str, fields: &DocFields) -> Option<String> {
    let (stem, ext) = match original.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 10 => (stem, Some(ext)),
        _ => (original, None),
    };
    let _ = stem;
    let mut parts: Vec<String> = Vec::new();
    if let Some(date) = &fields.date {
        parts.push(date.clone());
    }
    if let Some(party) = &fields.party {
        parts.push(safe_stem(party, 50));
    }
    if let Some(title) = &fields.title {
        let title = safe_stem(title, 70);
        if !title.is_empty() && !parts.iter().any(|p| p.eq_ignore_ascii_case(&title)) {
            parts.push(title);
        }
    }
    let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return None;
    }
    let joined = if parts.len() > 1 && fields.date.is_some() {
        format!("{} {}", parts[0], parts[1..].join(" - "))
    } else {
        parts.join(" - ")
    };
    let stem = safe_stem(&joined, 140);
    if stem.is_empty() {
        return None;
    }
    Some(match ext {
        Some(ext) => format!("{stem}.{ext}"),
        None => stem,
    })
}

/// `name` made free against `taken` (case-insensitive, as Windows
/// names compare) by adding ` (2)`, ` (3)`... before the extension.
/// Smart rename never overwrites: every proposed name goes through
/// this against the folder's names and the batch's own proposals.
pub fn unique_name(name: &str, taken: &HashSet<String>) -> String {
    let key = |s: &str| s.to_lowercase();
    if !taken.contains(&key(name)) {
        return name.to_owned();
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    };
    for n in 2..10_000 {
        let candidate = match ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        if !taken.contains(&key(&candidate)) {
            return candidate;
        }
    }
    name.to_owned()
}

// ---------- Feature 13: watch-folder rules ----------

/// One watch rule: files arriving in `folder` (top level only) that
/// match move to `destination`. A rule does nothing unless `enabled`
/// and the Watch rules feature is on; both default off.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchRule {
    /// Display name.
    pub name: String,
    /// Folder watched (top level only).
    pub folder: PathBuf,
    /// Folder matches move to.
    pub destination: PathBuf,
    /// Extensions without dots, comma/space separated; empty = any.
    pub extensions: String,
    /// Case-insensitive substring the file name must contain; empty = any.
    pub name_contains: String,
    /// Only files at least this many days old (0 = any age).
    pub min_age_days: u32,
    /// Only files at most this many days old (0 = any age).
    pub max_age_days: u32,
    /// Only an enabled rule ever acts.
    pub enabled: bool,
}

impl WatchRule {
    /// Whether a top-level file matches this rule. `age_days` is the
    /// file's age in whole days when known.
    pub fn matches(&self, file_name: &str, age_days: Option<u32>) -> bool {
        let lower = file_name.to_lowercase();
        if !self.name_contains.trim().is_empty()
            && !lower.contains(&self.name_contains.trim().to_lowercase())
        {
            return false;
        }
        let wanted: Vec<String> = self
            .extensions
            .split([',', ' ', ';'])
            .map(|e| e.trim().trim_start_matches('.').to_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        if !wanted.is_empty() {
            let ext = lower.rsplit_once('.').map_or("", |(_, ext)| ext).to_owned();
            if !wanted.contains(&ext) {
                return false;
            }
        }
        if let Some(age) = age_days {
            if self.min_age_days > 0 && age < self.min_age_days {
                return false;
            }
            if self.max_age_days > 0 && age > self.max_age_days {
                return false;
            }
        }
        true
    }
}

/// One watch-rule move, for the undoable log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchLogEntry {
    /// Unix seconds when the move happened.
    pub when: u64,
    /// Rule name.
    pub rule: String,
    /// Where the file was.
    pub from: PathBuf,
    /// Where the file went.
    pub to: PathBuf,
    /// The move was undone from the log.
    pub undone: bool,
}

// ---------- Feature 18: backup/sync one-way mirror ----------

/// One file in a mirror scan, relative to its root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorEntry {
    /// Path relative to the root.
    pub rel: PathBuf,
    /// File size in bytes.
    pub size: u64,
    /// Modified time as Unix seconds, when known.
    pub modified: Option<i64>,
}

/// What a mirror run would do with one relative path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorAction {
    /// In the source only: copy it over.
    Copy,
    /// In both, but size or modified time differs: replace the copy.
    Update,
    /// In the destination only: an extra. Only ever removed after the
    /// preview shows it and the user confirms the delete tick.
    Extra,
    /// In both and the same size and time (within 2s, FAT steps).
    Same,
}

/// One row of a mirror preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorRow {
    /// Path relative to the root.
    pub rel: PathBuf,
    /// What the mirror would do.
    pub action: MirrorAction,
    /// File size in bytes.
    pub size: u64,
}

/// The one-way mirror diff: source is truth, destination is made to
/// match. Pure; contents are not hashed (size + modified time, as the
/// folder compare does), which the dialog states.
pub fn mirror_plan(source: &[MirrorEntry], destination: &[MirrorEntry]) -> Vec<MirrorRow> {
    let key = |rel: &Path| rel.to_string_lossy().replace('\\', "/").to_lowercase();
    let dest: std::collections::HashMap<String, &MirrorEntry> =
        destination.iter().map(|e| (key(&e.rel), e)).collect();
    let mut rows: Vec<MirrorRow> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entry in source {
        let k = key(&entry.rel);
        seen.insert(k.clone());
        let action = match dest.get(&k) {
            None => MirrorAction::Copy,
            Some(other) => {
                let same_time = match (entry.modified, other.modified) {
                    (Some(a), Some(b)) => (a - b).abs() <= 2,
                    _ => true,
                };
                if entry.size == other.size && same_time {
                    MirrorAction::Same
                } else {
                    MirrorAction::Update
                }
            }
        };
        rows.push(MirrorRow {
            rel: entry.rel.clone(),
            action,
            size: entry.size,
        });
    }
    for entry in destination {
        if !seen.contains(&key(&entry.rel)) {
            rows.push(MirrorRow {
                rel: entry.rel.clone(),
                action: MirrorAction::Extra,
                size: entry.size,
            });
        }
    }
    rows.sort_by_key(|r| key(&r.rel));
    rows
}

/// A saved backup/sync pair. `schedule_minutes` 0 means manual only;
/// a schedule runs only while the Backup/sync feature is on and the
/// pair's schedule is set. Scheduled runs never delete extras.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupPair {
    /// Display name.
    pub name: String,
    /// Source folder (the truth).
    pub source: PathBuf,
    /// Folder matches move to.
    pub destination: PathBuf,
    /// Minutes between scheduled runs; 0 = manual only.
    pub schedule_minutes: u32,
    /// Unix seconds of the last completed run (manual or scheduled).
    pub last_run: u64,
}

// ---------- Feature 16: clipboard snippets ----------

/// A pinned snippet: text, a set of files, or both.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snippet {
    /// Display name.
    pub name: String,
    /// Snippet text (may be empty for a file set).
    pub text: String,
    /// Snippet files (may be empty for text).
    pub paths: Vec<PathBuf>,
    /// Pinned snippets list first.
    pub pinned: bool,
}

impl Snippet {
    /// Whether the snippet matches a search query (name, text or any
    /// path contains it, case-insensitive). Empty query matches all.
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        self.name.to_lowercase().contains(&query)
            || self.text.to_lowercase().contains(&query)
            || self
                .paths
                .iter()
                .any(|p| p.to_string_lossy().to_lowercase().contains(&query))
    }
}

// ---------- Feature 17: QR/LAN share expiry and password ----------

/// Whether a share request may proceed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareAccess {
    /// The request may proceed.
    Allowed,
    /// The expiry passed: the share is over, password or not.
    Expired,
    /// A password is set and this request did not present it.
    NeedsPassword,
}

/// `expires_at`/`now` are Unix seconds (`None` expiry = until stopped).
/// `presented` is the password the request carried, if any.
pub fn share_access(
    expires_at: Option<u64>,
    password: Option<&str>,
    presented: Option<&str>,
    now: u64,
) -> ShareAccess {
    if expires_at.is_some_and(|at| now >= at) {
        return ShareAccess::Expired;
    }
    match password {
        Some(wanted) if !wanted.is_empty() => {
            // Compare without an early exit on the first difference.
            let got = presented.unwrap_or("");
            let mut diff = wanted.len() ^ got.len();
            for (a, b) in wanted.bytes().zip(got.bytes()) {
                diff |= usize::from(a ^ b);
            }
            if diff == 0 {
                ShareAccess::Allowed
            } else {
                ShareAccess::NeedsPassword
            }
        }
        _ => ShareAccess::Allowed,
    }
}

/// Decodes an HTTP Basic `Authorization` value to its password part
/// (the user name is ignored; NAVIX shares use any user name).
pub fn basic_password(authorization: &str) -> Option<String> {
    let encoded = authorization
        .strip_prefix("Basic ")
        .or_else(|| authorization.strip_prefix("basic "))?;
    let decoded = base64_decode(encoded.trim())?;
    let text = String::from_utf8_lossy(&decoded);
    text.split_once(':')
        .map(|(_, password)| password.to_owned())
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for c in input.bytes() {
        if c == b'=' {
            break;
        }
        let value = TABLE.iter().position(|t| *t == c)? as u32;
        acc = (acc << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> Option<SystemTime> {
        Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs))
    }

    #[test]
    fn keep_rules_pick_the_right_copy() {
        let files = vec![
            (PathBuf::from("/a/x.pdf"), at(100)),
            (PathBuf::from("/b/x.pdf"), at(300)),
            (PathBuf::from("/keep/x.pdf"), at(200)),
        ];
        assert_eq!(keep_index(&files, KeepRule::First, None), 0);
        assert_eq!(keep_index(&files, KeepRule::Newest, None), 1);
        assert_eq!(keep_index(&files, KeepRule::Oldest, None), 0);
        assert_eq!(
            keep_index(&files, KeepRule::InFolder, Some(Path::new("/keep"))),
            2
        );
        // No copy in the folder: falls back to the first.
        assert_eq!(
            keep_index(&files, KeepRule::InFolder, Some(Path::new("/else"))),
            0
        );
    }

    #[test]
    fn doc_fields_find_date_party_title() {
        let text = "Tax Invoice\nInvoice Date: 12 Dec 2026\nBill To: Acme Traders\n\
                    From: eVenture Softsol Pvt Ltd\nSubject: BVMS maintenance Q3\nTotal 100";
        let fields = doc_fields(text);
        assert_eq!(fields.date.as_deref(), Some("2026-12-12"));
        assert_eq!(fields.party.as_deref(), Some("Acme Traders"));
        assert_eq!(fields.title.as_deref(), Some("BVMS maintenance Q3"));
        assert_eq!(
            proposed_name("scan001.pdf", &fields).as_deref(),
            Some("2026-12-12 Acme Traders - BVMS maintenance Q3.pdf")
        );
        // Numeric day-first and month-name forms.
        assert_eq!(
            doc_fields("Dated 03/04/2026\nHello there world")
                .date
                .as_deref(),
            Some("2026-04-03")
        );
        assert_eq!(
            doc_fields("December 5, 2026\nHello there world")
                .date
                .as_deref(),
            Some("2026-12-05")
        );
        assert_eq!(
            doc_fields("2026-01-31\nHello there world").date.as_deref(),
            Some("2026-01-31")
        );
        // Nothing found: no proposal, the name stays.
        assert_eq!(proposed_name("x.pdf", &DocFields::default()), None);
    }

    #[test]
    fn unique_name_never_collides() {
        let taken: HashSet<String> = ["report.pdf".into(), "report (2).pdf".into()]
            .into_iter()
            .collect();
        assert_eq!(unique_name("Report.pdf", &taken), "Report (3).pdf");
        assert_eq!(unique_name("other.pdf", &taken), "other.pdf");
        assert_eq!(safe_stem("a/b:c*?d", 50), "a b c d");
        assert_eq!(safe_stem("CON", 50), "CON file");
    }

    #[test]
    fn watch_rule_matches_type_date_name() {
        let rule = WatchRule {
            extensions: "pdf, docx".into(),
            name_contains: "invoice".into(),
            min_age_days: 1,
            max_age_days: 30,
            enabled: true,
            ..WatchRule::default()
        };
        assert!(rule.matches("Invoice-9.PDF", Some(5)));
        assert!(!rule.matches("Invoice-9.xlsx", Some(5)));
        assert!(!rule.matches("receipt.pdf", Some(5)));
        assert!(!rule.matches("Invoice-9.pdf", Some(0)));
        assert!(!rule.matches("Invoice-9.pdf", Some(31)));
        assert!(WatchRule::default().matches("anything.bin", None));
    }

    #[test]
    fn mirror_plan_copies_updates_and_marks_extras() {
        let entry = |rel: &str, size: u64, modified: i64| MirrorEntry {
            rel: PathBuf::from(rel),
            size,
            modified: Some(modified),
        };
        let rows = mirror_plan(
            &[
                entry("same.txt", 5, 100),
                entry("changed.txt", 9, 200),
                entry("new.txt", 1, 300),
            ],
            &[
                entry("same.txt", 5, 101),
                entry("changed.txt", 9, 100),
                entry("extra.txt", 2, 100),
            ],
        );
        let action = |rel: &str| {
            rows.iter()
                .find(|r| r.rel == Path::new(rel))
                .map(|r| r.action)
        };
        assert_eq!(action("same.txt"), Some(MirrorAction::Same));
        assert_eq!(action("changed.txt"), Some(MirrorAction::Update));
        assert_eq!(action("new.txt"), Some(MirrorAction::Copy));
        assert_eq!(action("extra.txt"), Some(MirrorAction::Extra));
    }

    #[test]
    fn snippet_search_and_share_access() {
        let snippet = Snippet {
            name: "GST number".into(),
            text: "07ABCDE1234F1Z5".into(),
            paths: vec![PathBuf::from("/docs/invoice.pdf")],
            pinned: true,
        };
        assert!(snippet.matches("gst"));
        assert!(snippet.matches("invoice"));
        assert!(snippet.matches(""));
        assert!(!snippet.matches("bank"));

        assert_eq!(share_access(None, None, None, 100), ShareAccess::Allowed);
        assert_eq!(
            share_access(Some(50), None, None, 100),
            ShareAccess::Expired
        );
        assert_eq!(
            share_access(None, Some("pw"), Some("pw"), 100),
            ShareAccess::Allowed
        );
        assert_eq!(
            share_access(None, Some("pw"), Some("no"), 100),
            ShareAccess::NeedsPassword
        );
        assert_eq!(
            share_access(None, Some("pw"), None, 100),
            ShareAccess::NeedsPassword
        );
        // "navix:pw" in base64.
        assert_eq!(basic_password("Basic bmF2aXg6cHc=").as_deref(), Some("pw"));
        assert_eq!(basic_password("Bearer x"), None);
    }
}
