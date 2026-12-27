//! NAVIX bulk rename: rename the selected files and folders with patterns,
//! from the context menu.
//!
//! Only the selected items are renamed. Subfolders are included only when
//! the user ticks that box, which starts a scan of the selected folders
//! alone — on a background thread, with a live count and Cancel — and the
//! preview then lists everything it found. Nothing is scanned, hashed or
//! indexed in the background at any other time.
//!
//! The preview is live: every keystroke recomputes the new names (name
//! work only, no file system), flags invalid names, duplicates within the
//! batch and — checked on a background thread, since the UI thread does not
//! touch the disk — names that already exist where they would land. Apply
//! stays disabled while any row has a problem, so a batch never half-lands
//! on a name the preview already knew was wrong.
//!
//! Applying runs on one background thread with progress and Cancel, and
//! reports every file. Items are renamed deepest-folder first (so a folder
//! and its contents can be renamed in one batch) and, within one folder,
//! through temporary names first (so swaps and chains like `a→b, b→c`
//! work). Cancelling or a failure rolls the not-yet-landed items of the
//! folder being worked on back to their original names where it can.
//!
//! Undo is persisted: before the first rename, the batch (new path →
//! original path for every item) is written to
//! `%APPDATA%\Arke\navix-bulk-rename-undo.json`, then rewritten with only
//! what actually landed. The dialog's Undo button — in the report, and as
//! a banner when the dialog is reopened, even after restarting NAVIX —
//! restores the original names with the same engine and per-file report.
//! Tags, labels and notes follow the renames (and follow them back on
//! undo) through the usual rename-following path.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, ClickEvent, Context, Entity, FocusHandle, KeyBinding, Subscription, Window, actions,
    anchored, deferred, div, point, prelude::*, px, relative,
};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

use super::{Explorer, spawn_thread};
use crate::components::{Button, Checkbox, Dialog, DialogButtons, DialogWidth};
use crate::net_dialog::{field, label};
use crate::op_center::OpCenter;
use crate::shell::OpProgress;
use crate::text_input::{InputEvent, TextInput};
use crate::theme;

actions!(bulk_rename, [BulkRenameCancel]);

const CONTEXT: &str = "BulkRename";

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", BulkRenameCancel, Some(CONTEXT))]);
}

/// Case change for the stem.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Case {
    #[default]
    Keep,
    Lower,
    Upper,
    Title,
}

/// Where the number goes in the stem.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum NumberAt {
    #[default]
    End,
    Start,
}

/// The pattern fields as plain values, snapshotted for one preview or run.
#[derive(Clone, Debug, Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is an independent pattern option in the dialog"
)]
struct Rules {
    find: String,
    replace: String,
    regex: bool,
    case_sensitive: bool,
    remove_chars: String,
    remove_spaces: bool,
    case: Case,
    prefix: String,
    suffix: String,
    numbering: bool,
    number_start: i64,
    number_step: i64,
    number_padding: usize,
    number_at: NumberAt,
    number_separator: String,
    extension: String,
    remove_extension: bool,
}

impl Rules {
    /// The compiled find pattern, or why it doesn't compile. `None` when
    /// there is nothing to find.
    fn pattern(&self) -> Result<Option<regex::Regex>, String> {
        if self.find.is_empty() {
            return Ok(None);
        }
        let body = if self.regex {
            self.find.clone()
        } else {
            regex::escape(&self.find)
        };
        let body = if self.case_sensitive {
            body
        } else {
            format!("(?i){body}")
        };
        regex::Regex::new(&body)
            .map(Some)
            .map_err(|err| t!("bulk_rename.bad_regex", error = err.to_string()).into_owned())
    }

    /// The replacement text as the regex engine reads it: in literal mode
    /// `$` is just a dollar sign; in regex mode `$1` is a capture group.
    fn replacement(&self) -> String {
        if self.regex {
            self.replace.clone()
        } else {
            self.replace.replace('$', "$$")
        }
    }
}

/// One item's new name under `rules`, as its `index`th row (numbering
/// counts every row of the preview, in preview order). Folders keep their
/// whole name as the stem and never gain an extension.
fn new_name(
    name: &str,
    is_dir: bool,
    index: usize,
    rules: &Rules,
    pattern: Option<&regex::Regex>,
) -> String {
    let (stem, ext) = split_name(name, is_dir);
    let mut stem = stem.to_owned();
    if let Some(pattern) = pattern {
        stem = pattern
            .replace_all(&stem, rules.replacement().as_str())
            .into_owned();
    }
    if !rules.remove_chars.is_empty() || rules.remove_spaces {
        stem = stem
            .chars()
            .filter(|c| !(rules.remove_chars.contains(*c) || (rules.remove_spaces && *c == ' ')))
            .collect();
    }
    stem = match rules.case {
        Case::Keep => stem,
        Case::Lower => stem.to_lowercase(),
        Case::Upper => stem.to_uppercase(),
        Case::Title => title_case(&stem),
    };
    stem = format!("{}{stem}{}", rules.prefix, rules.suffix);
    if rules.numbering {
        let number =
            rules.number_start + i64::try_from(index).unwrap_or(i64::MAX) * rules.number_step;
        let text = format!("{number:0width$}", width = rules.number_padding);
        stem = match rules.number_at {
            NumberAt::End => format!("{stem}{}{text}", rules.number_separator),
            NumberAt::Start => format!("{text}{}{stem}", rules.number_separator),
        };
    }
    let ext = if is_dir {
        ext.to_owned()
    } else if rules.remove_extension {
        String::new()
    } else if rules.extension.trim().trim_start_matches('.').is_empty() {
        ext.to_owned()
    } else {
        rules.extension.trim().trim_start_matches('.').to_owned()
    };
    if ext.is_empty() {
        stem
    } else {
        format!("{stem}.{ext}")
    }
}

/// `photo.tar.gz` → (`photo.tar`, `gz`); a folder or a dotfile keeps its
/// whole name as the stem.
fn split_name(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem, ext),
        _ => (name, ""),
    }
}

/// Each word's first letter up, the rest down; words end at spaces,
/// underscores and hyphens, which stay.
fn title_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word_start = true;
    for c in text.chars() {
        if matches!(c, ' ' | '_' | '-') {
            word_start = true;
            out.push(c);
        } else if word_start {
            out.extend(c.to_uppercase());
            word_start = false;
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// Why `name` can't be a Windows file name, if it can't.
fn invalid_reason(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return Some(t!("bulk_rename.invalid_empty").into_owned());
    }
    if name.chars().count() > 255 {
        return Some(t!("bulk_rename.invalid_long").into_owned());
    }
    if name.chars().any(|c| {
        matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control()
    }) {
        return Some(t!("bulk_rename.invalid_chars").into_owned());
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Some(t!("bulk_rename.invalid_ending").into_owned());
    }
    let stem = split_name(name, false).0.to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved {
        return Some(t!("bulk_rename.invalid_reserved").into_owned());
    }
    None
}

/// A preview row's problem, shown highlighted in the table.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Problem {
    Invalid(String),
    Duplicate,
    Exists,
    Missing,
}

impl Problem {
    fn text(&self) -> String {
        match self {
            Self::Invalid(why) => why.clone(),
            Self::Duplicate => t!("bulk_rename.duplicate").into_owned(),
            Self::Exists => t!("bulk_rename.exists").into_owned(),
            Self::Missing => t!("bulk_rename.missing").into_owned(),
        }
    }
}

/// One row of the preview: an item and the name it would get.
#[derive(Clone, Debug)]
struct Row {
    path: PathBuf,
    /// The name as shown: relative to the folder the selection was in, so
    /// subfolder items say where they are.
    shown_old: String,
    new_name: String,
    problem: Option<Problem>,
}

impl Row {
    fn old_name(&self) -> String {
        file_name(&self.path)
    }

    fn changed(&self) -> bool {
        self.new_name != self.old_name()
    }

    /// Where the item lands, by its current parent (the final path may
    /// differ above it when a parent folder is renamed too; see
    /// [`planned_paths`]).
    fn dest(&self) -> PathBuf {
        self.path
            .parent()
            .map_or_else(|| PathBuf::from(&self.new_name), |p| p.join(&self.new_name))
    }
}

/// The preview for `items` under `rules`: new names, invalid names and
/// duplicates within the batch. Whether a destination already exists on
/// disk is filled in afterwards from a background check.
fn preview(items: &[(PathBuf, bool, String)], rules: &Rules) -> Result<Vec<Row>, String> {
    let pattern = rules.pattern()?;
    let mut rows: Vec<Row> = items
        .iter()
        .enumerate()
        .map(|(index, (path, is_dir, shown_old))| {
            let name = file_name(path);
            let new_name = new_name(&name, *is_dir, index, rules, pattern.as_ref());
            let problem = invalid_reason(&new_name).map(Problem::Invalid);
            Row {
                path: path.clone(),
                shown_old: shown_old.clone(),
                new_name,
                problem,
            }
        })
        .collect();
    // Duplicates: two rows landing on the same path (case-insensitively,
    // as Windows sees it). An unchanged row in the group is the name the
    // other one collides with, so it is flagged too.
    let mut counts: HashMap<String, usize> = HashMap::new();
    for row in &rows {
        *counts.entry(arke_core::path::key(&row.dest())).or_default() += 1;
    }
    for row in &mut rows {
        if row.problem.is_none() && counts[&arke_core::path::key(&row.dest())] > 1 {
            row.problem = Some(Problem::Duplicate);
        }
    }
    Ok(rows)
}

/// Each changed row's final full path once the whole batch has landed:
/// ancestors that are themselves renamed contribute their new names, so
/// tags, favorites and tabs follow to where the item really ends up.
fn planned_paths(rows: &[Row]) -> Vec<(PathBuf, PathBuf)> {
    let renamed: HashMap<String, &Row> = rows
        .iter()
        .filter(|row| row.changed())
        .map(|row| (arke_core::path::key(&row.path), row))
        .collect();
    rows.iter()
        .filter(|row| row.changed())
        .map(|row| {
            let mut parts: Vec<String> = vec![row.new_name.clone()];
            let mut ancestor = row.path.parent();
            while let Some(dir) = ancestor {
                if let Some(parent_row) = renamed.get(&arke_core::path::key(dir)) {
                    parts.push(parent_row.new_name.clone());
                    ancestor = dir.parent();
                } else {
                    parts.push(dir.to_string_lossy().into_owned());
                    break;
                }
            }
            parts.reverse();
            let mut planned = PathBuf::from(&parts[0]);
            for part in &parts[1..] {
                planned.push(part);
            }
            (row.path.clone(), planned)
        })
        .collect()
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

// ───────────────────────── Persisted undo ─────────────────────────

/// One landed rename, as the undo file keeps it: where the item is now and
/// the full path it had before the batch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct UndoPair {
    current: PathBuf,
    original: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct UndoFile {
    version: u32,
    pairs: Vec<UndoPair>,
}

/// `%APPDATA%\Arke\navix-bulk-rename-undo.json` (string work only).
fn undo_path() -> Option<PathBuf> {
    crate::paths::roaming_file("navix-bulk-rename-undo.json")
}

/// Writes the undo entry (an empty batch removes the file). Background
/// thread only.
fn write_undo(pairs: &[UndoPair]) {
    let Some(path) = undo_path() else { return };
    if pairs.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let Ok(json) = serde_json::to_vec_pretty(&UndoFile {
        version: 1,
        pairs: pairs.to_vec(),
    }) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if let Err(err) = arke_core::fs::replace_file(&path, &tmp, json) {
        log::warn!("could not write {}: {err}", path.display());
    }
}

/// The persisted undo entry, if there is one. Background thread only.
fn read_undo() -> Vec<UndoPair> {
    let Some(path) = undo_path() else {
        return Vec::new();
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    serde_json::from_slice::<UndoFile>(&bytes).map_or_default(|file| file.pairs)
}

// ───────────────────────── The rename engine ─────────────────────────

/// One rename to do: `from` gets the name `to_name` in its own folder.
/// (Bulk rename never moves an item to another folder, which is what makes
/// undoing a folder-and-contents batch a matter of names only.)
#[derive(Clone, Debug)]
struct Job {
    from: PathBuf,
    to_name: String,
    shown_old: String,
}

/// One file's outcome: old and new names as shown, and why not if it failed.
type FileResult = (String, String, Result<(), String>);

enum Msg {
    /// The persisted undo entry, read when the dialog opened.
    UndoLoaded(Vec<UndoPair>),
    /// The subfolder scan found this many items so far.
    ScanProgress(usize),
    /// The subfolder scan ended: what it found, how many folders it
    /// couldn't read, and whether it was cancelled.
    ScanDone {
        found: Vec<(PathBuf, bool)>,
        unreadable: usize,
        cancelled: bool,
    },
    /// The destination-exists check for preview generation `generation`:
    /// (source exists, destination exists) per row.
    Checked {
        generation: u64,
        states: Vec<(bool, bool)>,
    },
    Done(FileResult),
    Finished {
        cancelled: bool,
        /// (old path, planned new path) of what landed, for following.
        landed: Vec<(PathBuf, PathBuf)>,
    },
}

/// Runs `jobs` (see the module docs for the order and the temporary
/// names), reporting each file. Returns what landed as (old path, planned
/// new path) pairs — `planned` gives each job's final full path, which
/// for a child of a renamed folder is not `from`'s parent plus the name.
#[expect(
    clippy::too_many_lines,
    reason = "the two rename phases and their rollback, in order"
)]
fn run_jobs(
    jobs: &[Job],
    planned: &[(PathBuf, PathBuf)],
    cancel: &AtomicBool,
    tx: &flume::Sender<Msg>,
    progress: Option<&OpProgress>,
) -> (bool, Vec<(PathBuf, PathBuf)>) {
    // Cancelled from the dialog or from the operations queue alike.
    let stopped = || {
        cancel.load(Ordering::Relaxed) || progress.is_some_and(|p| p.cancel.load(Ordering::Relaxed))
    };
    let mut reported_count = 0u64;
    let mut report = |tx: &flume::Sender<Msg>, result: FileResult| {
        reported_count += 1;
        if let Some(progress) = progress {
            progress.done.store(reported_count, Ordering::Relaxed);
            progress.add_work_done(1);
        }
        let _ = tx.send(Msg::Done(result));
    };
    // Group by folder, deepest folder first: contents land before the
    // folder holding them is renamed, so every path stays valid.
    let mut groups: Vec<(PathBuf, Vec<usize>)> = Vec::new();
    for (ix, job) in jobs.iter().enumerate() {
        let parent = job
            .from
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf);
        match groups.iter_mut().find(|(dir, _)| *dir == parent) {
            Some((_, members)) => members.push(ix),
            None => groups.push((parent, vec![ix])),
        }
    }
    groups.sort_by_key(|(dir, _)| std::cmp::Reverse(dir.components().count()));
    let planned_of: HashMap<&Path, &Path> = planned
        .iter()
        .map(|(from, to)| (from.as_path(), to.as_path()))
        .collect();
    let mut landed: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut reported: HashSet<usize> = HashSet::new();
    let mut cancelled = false;
    'groups: for (dir, members) in &groups {
        // Phase one: everything in this folder to a temporary name, so
        // swaps and chains have somewhere to stand.
        let mut staged: Vec<(usize, PathBuf)> = Vec::new();
        for &ix in members {
            if let Some(progress) = progress {
                progress.wait_if_paused();
                progress.set_current(jobs[ix].shown_old.clone(), 0);
            }
            if stopped() {
                cancelled = true;
                break;
            }
            let job = &jobs[ix];
            let temp = temp_name(dir, ix);
            match std::fs::rename(&job.from, &temp) {
                Ok(()) => staged.push((ix, temp)),
                Err(err) => {
                    reported.insert(ix);
                    report(
                        tx,
                        (
                            job.shown_old.clone(),
                            job.to_name.clone(),
                            Err(err.to_string()),
                        ),
                    );
                }
            }
        }
        // Phase two: temporary names to the final names. Whatever is left
        // staged after a cancel goes back to its original name.
        for (ix, temp) in staged {
            let job = &jobs[ix];
            if cancelled || stopped() {
                cancelled = true;
                let back = dir.join(file_name(&job.from));
                let _ = std::fs::rename(&temp, &back);
                reported.insert(ix);
                report(
                    tx,
                    (
                        job.shown_old.clone(),
                        job.to_name.clone(),
                        Err(t!("bulk_rename.cancelled_one").into_owned()),
                    ),
                );
                continue;
            }
            let dest = dir.join(&job.to_name);
            match std::fs::rename(&temp, &dest) {
                Ok(()) => {
                    if let Some(planned) = planned_of.get(job.from.as_path()) {
                        landed.push((job.from.clone(), planned.to_path_buf()));
                    }
                    reported.insert(ix);
                    report(tx, (job.shown_old.clone(), job.to_name.clone(), Ok(())));
                }
                Err(err) => {
                    // Back to the original name if it is free, so a failed
                    // item is where it started rather than a .tmp name.
                    let back = dir.join(file_name(&job.from));
                    if !back.exists() {
                        let _ = std::fs::rename(&temp, &back);
                    }
                    reported.insert(ix);
                    report(
                        tx,
                        (
                            job.shown_old.clone(),
                            job.to_name.clone(),
                            Err(err.to_string()),
                        ),
                    );
                }
            }
        }
        if cancelled {
            break 'groups;
        }
    }
    if cancelled {
        // Whatever was never reached: reported, not renamed.
        for (ix, job) in jobs.iter().enumerate() {
            if !reported.contains(&ix) {
                report(
                    tx,
                    (
                        job.shown_old.clone(),
                        job.to_name.clone(),
                        Err(t!("bulk_rename.cancelled_one").into_owned()),
                    ),
                );
            }
        }
    }
    (cancelled, landed)
}

/// A free temporary name in `dir` for job `ix`.
fn temp_name(dir: &Path, ix: usize) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    (0..100_000)
        .map(|n| {
            dir.join(format!(
                ".navix-rename-{}-{nanos}-{ix}-{n}.tmp",
                std::process::id()
            ))
        })
        .find(|path| !path.exists())
        .unwrap_or_else(|| dir.join(format!(".navix-rename-{ix}.tmp")))
}

// ───────────────────────── The dialog ─────────────────────────

enum Phase {
    Editing,
    Running {
        undoing: bool,
        done: usize,
        total: usize,
        results: Vec<FileResult>,
        cancel: Arc<AtomicBool>,
        /// Its row in the operations queue (id + progress).
        op: (u64, Arc<OpProgress>),
    },
    Done {
        undoing: bool,
        results: Vec<FileResult>,
        cancelled: bool,
        /// What landed, for the Undo button (empty after an undo).
        landed: Vec<(PathBuf, PathBuf)>,
    },
}

/// The subfolder scan, while it runs.
struct Scan {
    found: usize,
    cancel: Arc<AtomicBool>,
}

/// The dialog's state, held by the pane while it is open.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is an independent pattern option in the dialog"
)]
pub(super) struct BulkRename {
    /// The folder the selection was in, for shown relative names.
    base_dir: Option<PathBuf>,
    /// The selected items: path, folder?, shown name.
    selected: Vec<(PathBuf, bool, String)>,
    /// Everything the preview covers: the selection, plus the subfolder
    /// scan's finds while that box is ticked.
    items: Vec<(PathBuf, bool, String)>,
    include_subfolders: bool,
    scan: Option<Scan>,
    scan_note: Option<String>,
    find: Entity<TextInput>,
    replace: Entity<TextInput>,
    regex: bool,
    case_sensitive: bool,
    remove_chars: Entity<TextInput>,
    remove_spaces: bool,
    case: Case,
    prefix: Entity<TextInput>,
    suffix: Entity<TextInput>,
    numbering: bool,
    number_start: Entity<TextInput>,
    number_step: Entity<TextInput>,
    number_padding: Entity<TextInput>,
    number_separator: Entity<TextInput>,
    number_at: NumberAt,
    extension: Entity<TextInput>,
    remove_extension: bool,
    /// The live preview, recomputed on every change.
    rows: Vec<Row>,
    /// Why the preview can't be made (a regex that doesn't compile).
    preview_error: Option<String>,
    /// The destination check for the current preview is still running.
    checking: bool,
    check_generation: u64,
    /// The persisted undo entry, once read (and after a batch lands).
    undo_pairs: Vec<UndoPair>,
    focus: FocusHandle,
    case_focus: FocusHandle,
    number_at_focus: FocusHandle,
    phase: Phase,
    _subscriptions: Vec<Subscription>,
}

impl Explorer {
    /// Context menu › Bulk rename: opens the dialog for the menu's targets.
    pub(crate) fn open_bulk_rename(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("bulk_rename")
        {
            return;
        }
        let input = |placeholder: &str, text: &str, cx: &mut Context<Self>| {
            let text = text.to_owned();
            cx.new(|cx| {
                let mut input = TextInput::new(placeholder.to_owned(), cx).key_stop();
                if !text.is_empty() {
                    input.set_text(text, cx);
                }
                input
            })
        };
        let base_dir = self.current_path().map(Path::to_path_buf);
        let selected: Vec<(PathBuf, bool, String)> = targets
            .iter()
            .map(|(path, is_dir)| (path.clone(), *is_dir, shown_name(base_dir.as_deref(), path)))
            .collect();
        let find = input(&t!("bulk_rename.find_hint").into_owned(), "", cx);
        let replace = input(&t!("bulk_rename.replace_hint").into_owned(), "", cx);
        let remove_chars = input("", "", cx);
        let prefix = input("", "", cx);
        let suffix = input("", "", cx);
        let number_start = input("1", "1", cx);
        let number_step = input("1", "1", cx);
        let number_padding = input("3", "3", cx);
        let number_separator = input("-", "-", cx);
        let extension = input(&t!("bulk_rename.extension_hint").into_owned(), "", cx);
        // Every keystroke in a pattern field recomputes the preview.
        let subscriptions = [
            &find,
            &replace,
            &remove_chars,
            &prefix,
            &suffix,
            &number_start,
            &number_step,
            &number_padding,
            &number_separator,
            &extension,
        ]
        .into_iter()
        .map(|input| {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Changed) {
                    this.refresh_bulk_preview(cx);
                }
            })
        })
        .collect();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.bulk_rename = Some(BulkRename {
            base_dir,
            items: selected.clone(),
            selected,
            include_subfolders: false,
            scan: None,
            scan_note: None,
            find,
            replace,
            regex: false,
            case_sensitive: false,
            remove_chars,
            remove_spaces: false,
            case: Case::Keep,
            prefix,
            suffix,
            numbering: false,
            number_start,
            number_step,
            number_padding,
            number_separator,
            number_at: NumberAt::End,
            extension,
            remove_extension: false,
            rows: Vec::new(),
            preview_error: None,
            checking: false,
            check_generation: 0,
            undo_pairs: Vec::new(),
            focus,
            case_focus: cx.focus_handle(),
            number_at_focus: cx.focus_handle(),
            phase: Phase::Editing,
            _subscriptions: subscriptions,
        });
        self.refresh_bulk_preview(cx);
        // The persisted undo entry, read off the UI thread.
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("bulk-rename-undo-load", move || {
            let _ = tx.send(Msg::UndoLoaded(read_undo()));
        });
        self.bulk_rename_listen(rx, cx);
        cx.notify();
    }

    fn close_bulk_rename(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = &self.bulk_rename {
            if let Phase::Running { cancel, op, .. } = &dialog.phase {
                cancel.store(true, Ordering::Relaxed);
                op.1.request_cancel();
                crate::op_queue::wake();
            }
            if let Some(scan) = &dialog.scan {
                scan.cancel.store(true, Ordering::Relaxed);
            }
        }
        self.bulk_rename = None;
        cx.notify();
    }

    fn cancel_bulk_rename(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.bulk_rename
            && let Phase::Running { cancel, op, .. } = &dialog.phase
        {
            cancel.store(true, Ordering::Relaxed);
            op.1.request_cancel();
            crate::op_queue::wake();
            cx.notify();
            return;
        }
        self.close_bulk_rename(cx);
    }

    /// The pattern fields as values.
    fn bulk_rules(&self, cx: &App) -> Option<Rules> {
        let dialog = self.bulk_rename.as_ref()?;
        let text = |input: &Entity<TextInput>| input.read(cx).text().to_owned();
        let number = |input: &Entity<TextInput>, fallback: i64| {
            text(input).trim().parse().unwrap_or(fallback)
        };
        Some(Rules {
            find: text(&dialog.find),
            replace: text(&dialog.replace),
            regex: dialog.regex,
            case_sensitive: dialog.case_sensitive,
            remove_chars: text(&dialog.remove_chars),
            remove_spaces: dialog.remove_spaces,
            case: dialog.case,
            prefix: text(&dialog.prefix),
            suffix: text(&dialog.suffix),
            numbering: dialog.numbering,
            number_start: number(&dialog.number_start, 1),
            number_step: number(&dialog.number_step, 1),
            number_padding: number(&dialog.number_padding, 0).clamp(0, 12) as usize,
            number_at: dialog.number_at,
            number_separator: text(&dialog.number_separator),
            extension: text(&dialog.extension),
            remove_extension: dialog.remove_extension,
        })
    }

    /// Recomputes the preview from the fields, then checks destinations
    /// against the disk on a background thread.
    fn refresh_bulk_preview(&mut self, cx: &mut Context<Self>) {
        let Some(rules) = self.bulk_rules(cx) else {
            return;
        };
        let Some(dialog) = &mut self.bulk_rename else {
            return;
        };
        match preview(&dialog.items, &rules) {
            Ok(rows) => {
                dialog.rows = rows;
                dialog.preview_error = None;
            }
            Err(error) => {
                dialog.rows = Vec::new();
                dialog.preview_error = Some(error);
            }
        }
        dialog.check_generation += 1;
        let generation = dialog.check_generation;
        let checks: Vec<(PathBuf, PathBuf)> = dialog
            .rows
            .iter()
            .map(|row| (row.path.clone(), row.dest()))
            .collect();
        dialog.checking = !checks.is_empty();
        if checks.is_empty() {
            cx.notify();
            return;
        }
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("bulk-rename-check", move || {
            let states = checks
                .iter()
                .map(|(src, dest)| (src.exists(), dest.exists()))
                .collect();
            let _ = tx.send(Msg::Checked { generation, states });
        });
        self.bulk_rename_listen(rx, cx);
        cx.notify();
    }

    /// The include-subfolders box: ticking scans the selected folders
    /// (background, count and Cancel); unticking drops back to the
    /// selection alone.
    fn set_include_subfolders(&mut self, include: bool, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.bulk_rename else {
            return;
        };
        dialog.include_subfolders = include;
        dialog.scan_note = None;
        if !include {
            if let Some(scan) = &dialog.scan {
                scan.cancel.store(true, Ordering::Relaxed);
            }
            dialog.scan = None;
            dialog.items = dialog.selected.clone();
            self.refresh_bulk_preview(cx);
            return;
        }
        let roots: Vec<PathBuf> = dialog
            .selected
            .iter()
            .filter(|(_, is_dir, _)| *is_dir)
            .map(|(path, _, _)| path.clone())
            .collect();
        if roots.is_empty() {
            self.refresh_bulk_preview(cx);
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        dialog.scan = Some(Scan {
            found: 0,
            cancel: Arc::clone(&cancel),
        });
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("bulk-rename-scan", move || {
            let mut found: Vec<(PathBuf, bool)> = Vec::new();
            let mut unreadable = 0usize;
            let mut cancelled = false;
            let mut stack: Vec<PathBuf> = roots;
            while let Some(dir) = stack.pop() {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    unreadable += 1;
                    continue;
                };
                for entry in entries.flatten() {
                    if cancel.load(Ordering::Relaxed) {
                        cancelled = true;
                        break;
                    }
                    let Ok(kind) = entry.file_type() else {
                        continue;
                    };
                    let is_dir = kind.is_dir();
                    let path = entry.path();
                    if is_dir {
                        // A linked folder is renamed as an item, never
                        // descended into.
                        stack.push(path.clone());
                    }
                    found.push((path, is_dir));
                    if found.len().is_multiple_of(256) {
                        let _ = tx.send(Msg::ScanProgress(found.len()));
                    }
                }
            }
            found.sort();
            let _ = tx.send(Msg::ScanDone {
                found,
                unreadable,
                cancelled,
            });
        });
        self.bulk_rename_listen(rx, cx);
        cx.notify();
    }

    /// Apply: the changed, problem-free rows, on one background thread.
    fn apply_bulk_rename(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &self.bulk_rename else {
            return;
        };
        if !matches!(dialog.phase, Phase::Editing)
            || dialog.scan.is_some()
            || dialog.checking
            || dialog.preview_error.is_some()
            || dialog.rows.iter().any(|row| row.problem.is_some())
        {
            return;
        }
        let planned = planned_paths(&dialog.rows);
        if planned.is_empty() {
            return;
        }
        let jobs: Vec<Job> = dialog
            .rows
            .iter()
            .filter(|row| row.changed())
            .map(|row| Job {
                from: row.path.clone(),
                to_name: row.new_name.clone(),
                shown_old: row.shown_old.clone(),
            })
            .collect();
        // The undo entry as intended, before the first rename; rewritten
        // with what landed when the batch ends.
        let intent: Vec<UndoPair> = planned
            .iter()
            .map(|(from, to)| UndoPair {
                current: to.clone(),
                original: from.clone(),
            })
            .collect();
        self.start_bulk_jobs(jobs, planned, false, Some(intent), cx);
    }

    /// Undo the persisted batch: original names back, same engine.
    fn undo_bulk_rename(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &self.bulk_rename else {
            return;
        };
        if matches!(dialog.phase, Phase::Running { .. }) || dialog.undo_pairs.is_empty() {
            return;
        }
        let base = dialog.base_dir.clone();
        let jobs: Vec<Job> = dialog
            .undo_pairs
            .iter()
            .map(|pair| Job {
                from: pair.current.clone(),
                to_name: file_name(&pair.original),
                shown_old: shown_name(base.as_deref(), &pair.current),
            })
            .collect();
        let planned: Vec<(PathBuf, PathBuf)> = dialog
            .undo_pairs
            .iter()
            .map(|pair| (pair.current.clone(), pair.original.clone()))
            .collect();
        self.start_bulk_jobs(jobs, planned, true, None, cx);
    }

    fn start_bulk_jobs(
        &mut self,
        jobs: Vec<Job>,
        planned: Vec<(PathBuf, PathBuf)>,
        undoing: bool,
        intent: Option<Vec<UndoPair>>,
        cx: &mut Context<Self>,
    ) {
        let total = jobs.len();
        let cancel = Arc::new(AtomicBool::new(false));
        // The batch runs as a job in the operations queue (light: renames
        // don't wait for a drive, but jobs touching these items wait for
        // it, and it can be paused/cancelled from the queue panel).
        let subject = jobs.first().map(|job| (job.shown_old.clone(), total));
        let (op_id, progress) = OpCenter::begin(cx, "op.bulk_rename", subject);
        progress.set_work_total(total as u64, false);
        let serialize = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .queue_same_drive;
        let shell = Arc::clone(&self.services.shell);
        if let Some(dialog) = &mut self.bulk_rename {
            dialog.phase = Phase::Running {
                undoing,
                done: 0,
                total,
                results: Vec::new(),
                cancel: Arc::clone(&cancel),
                op: (op_id, Arc::clone(&progress)),
            };
        }
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("bulk-rename", move || {
            let paths: Vec<PathBuf> = planned
                .iter()
                .flat_map(|(from, to)| [from.clone(), to.clone()])
                .collect();
            let turn = crate::op_queue::enter_paths(
                &*shell,
                &paths,
                crate::op_queue::Load::Light,
                serialize,
                &progress,
                || true,
            );
            if turn.is_none() {
                // Cancelled while waiting: nothing renamed, undo entry
                // left exactly as it was.
                let _ = tx.send(Msg::Finished {
                    cancelled: true,
                    landed: Vec::new(),
                });
                return;
            }
            if let Some(intent) = &intent {
                write_undo(intent);
            }
            let (cancelled, landed) = run_jobs(&jobs, &planned, &cancel, &tx, Some(&progress));
            progress.clear_current();
            // The persisted entry now holds only what an undo can still
            // restore: after an apply, what landed; after an undo, what
            // didn't go back.
            if undoing {
                let back: HashSet<&Path> = landed.iter().map(|(from, _)| from.as_path()).collect();
                let left: Vec<UndoPair> = planned
                    .iter()
                    .filter(|(from, _)| !back.contains(from.as_path()))
                    .map(|(from, to)| UndoPair {
                        current: from.clone(),
                        original: to.clone(),
                    })
                    .collect();
                write_undo(&left);
            } else {
                let pairs: Vec<UndoPair> = landed
                    .iter()
                    .map(|(from, to)| UndoPair {
                        current: to.clone(),
                        original: from.clone(),
                    })
                    .collect();
                write_undo(&pairs);
            }
            let _ = tx.send(Msg::Finished { cancelled, landed });
        });
        self.bulk_rename_listen(rx, cx);
        cx.notify();
    }

    /// Takes the dialog threads' messages back on a task.
    #[expect(
        clippy::unused_self,
        reason = "called on the pane like the dialog's other steps"
    )]
    fn bulk_rename_listen(&mut self, rx: flume::Receiver<Msg>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv_async().await {
                let live = this
                    .update(cx, |this, cx| this.bulk_rename_msg(msg, cx))
                    .unwrap_or(false);
                if !live {
                    return;
                }
            }
        })
        .detach();
    }

    /// One message from a dialog thread; false when the dialog is gone.
    #[expect(
        clippy::too_many_lines,
        reason = "one match over the dialog threads' messages"
    )]
    fn bulk_rename_msg(&mut self, msg: Msg, cx: &mut Context<Self>) -> bool {
        let Some(dialog) = &mut self.bulk_rename else {
            return false;
        };
        match msg {
            Msg::UndoLoaded(pairs) => {
                if matches!(dialog.phase, Phase::Editing) {
                    dialog.undo_pairs = pairs;
                }
            }
            Msg::ScanProgress(found) => {
                if let Some(scan) = &mut dialog.scan {
                    scan.found = found;
                }
            }
            Msg::ScanDone {
                found,
                unreadable,
                cancelled,
            } => {
                dialog.scan = None;
                if cancelled || !dialog.include_subfolders {
                    dialog.include_subfolders = false;
                    dialog.items = dialog.selected.clone();
                    dialog.scan_note =
                        cancelled.then(|| t!("bulk_rename.scan_cancelled").into_owned());
                } else {
                    let base = dialog.base_dir.clone();
                    let mut seen: HashSet<String> = dialog
                        .selected
                        .iter()
                        .map(|(path, _, _)| arke_core::path::key(path))
                        .collect();
                    dialog.items = dialog.selected.clone();
                    for (path, is_dir) in found {
                        if seen.insert(arke_core::path::key(&path)) {
                            let shown = shown_name(base.as_deref(), &path);
                            dialog.items.push((path, is_dir, shown));
                        }
                    }
                    dialog.scan_note = (unreadable > 0).then(|| {
                        t!("bulk_rename.scan_unreadable", count = unreadable).into_owned()
                    });
                }
                self.refresh_bulk_preview(cx);
                return true;
            }
            Msg::Checked { generation, states } => {
                if generation != dialog.check_generation {
                    return true;
                }
                dialog.checking = false;
                // A destination that exists is a conflict unless it is one
                // of the batch's own sources moving away (a swap or chain).
                let moving: HashSet<String> = dialog
                    .rows
                    .iter()
                    .filter(|row| row.changed())
                    .map(|row| arke_core::path::key(&row.path))
                    .collect();
                for (row, (src_exists, dest_exists)) in dialog.rows.iter_mut().zip(states) {
                    if row.problem.is_some() {
                        continue;
                    }
                    if !src_exists {
                        row.problem = Some(Problem::Missing);
                    } else if row.changed()
                        && dest_exists
                        && !moving.contains(&arke_core::path::key(&row.dest()))
                    {
                        row.problem = Some(Problem::Exists);
                    }
                }
            }
            Msg::Done(result) => {
                if let Phase::Running { done, results, .. } = &mut dialog.phase {
                    *done += 1;
                    results.push(result);
                }
            }
            Msg::Finished { cancelled, landed } => {
                let (undoing, results, op) =
                    match std::mem::replace(&mut dialog.phase, Phase::Editing) {
                        Phase::Running {
                            undoing,
                            results,
                            op,
                            ..
                        } => (undoing, results, Some(op.0)),
                        _ => (false, Vec::new(), None),
                    };
                if let Some(id) = op {
                    let failures: Vec<&String> = results
                        .iter()
                        .filter_map(|(_, _, result)| result.as_ref().err())
                        .collect();
                    OpCenter::finish_external(
                        cx,
                        id,
                        "op.bulk_rename",
                        cancelled,
                        failures.len(),
                        failures.first().map(|e| (*e).clone()),
                    );
                }
                dialog.undo_pairs = if undoing {
                    Vec::new()
                } else {
                    landed
                        .iter()
                        .map(|(from, to)| UndoPair {
                            current: to.clone(),
                            original: from.clone(),
                        })
                        .collect()
                };
                dialog.phase = Phase::Done {
                    undoing,
                    results,
                    cancelled,
                    landed: if undoing { Vec::new() } else { landed.clone() },
                };
                if !landed.is_empty() {
                    // Tabs, favorites and tags follow the items to their
                    // new paths (and back, on undo).
                    let pairs = landed;
                    cx.defer(move |cx| crate::workspace::follow_own_renames(&pairs, cx));
                }
                cx.notify();
                return true;
            }
        }
        cx.notify();
        true
    }

    /// The dialog over the window, while it is open.
    pub(super) fn render_bulk_rename(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let dialog = self.bulk_rename.as_ref()?;
        let viewport = window.viewport_size();
        let running = matches!(dialog.phase, Phase::Running { .. });
        let done = matches!(dialog.phase, Phase::Done { .. });
        let can_apply = matches!(dialog.phase, Phase::Editing)
            && dialog.scan.is_none()
            && !dialog.checking
            && dialog.preview_error.is_none()
            && dialog.rows.iter().all(|row| row.problem.is_none())
            && dialog.rows.iter().any(Row::changed);
        let can_undo = matches!(&dialog.phase, Phase::Done { landed, .. } if !landed.is_empty());
        let dialog_el = Dialog::new(
            "bulk-rename",
            t!("bulk_rename.title", count = dialog.items.len()).into_owned(),
        )
        .width(DialogWidth::Form)
        .viewport(viewport)
        .key_context(CONTEXT)
        .focus_scope(&dialog.focus)
        .on_action(cx.listener(|this, _: &BulkRenameCancel, _, cx| {
            this.cancel_bulk_rename(cx);
        }))
        .on_dismiss(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.close_bulk_rename(cx);
        }))
        .child(
            div()
                .id("bulk-rename-body")
                .max_h(theme::scaled_px(600.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(theme::s_12())
                .children(dialog.body(window, cx)),
        )
        .buttons(DialogButtons::new(
            Button::new(
                "bulk-rename-cancel",
                if running {
                    t!("bulk_rename.cancel_batch").into_owned()
                } else if done {
                    t!("bulk_rename.close").into_owned()
                } else {
                    t!("confirm.cancel").into_owned()
                },
            )
            .key_stop()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.cancel_bulk_rename(cx);
            })),
            Button::new(
                "bulk-rename-apply",
                if done && can_undo {
                    t!("bulk_rename.undo").into_owned()
                } else if done {
                    t!("bulk_rename.close").into_owned()
                } else {
                    t!("bulk_rename.apply").into_owned()
                },
            )
            .variant(crate::components::ButtonVariant::Primary)
            .disabled(running || (!done && !can_apply))
            .key_stop()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                match this.bulk_rename.as_ref().map(|d| &d.phase) {
                    Some(Phase::Done { landed, .. }) if !landed.is_empty() => {
                        this.undo_bulk_rename(cx);
                    }
                    Some(Phase::Done { .. }) => this.close_bulk_rename(cx),
                    _ => this.apply_bulk_rename(cx),
                }
            })),
        ));
        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(dialog_el))
                .with_priority(2)
                .into_any_element(),
        )
    }
}

/// `path` as shown in the preview: relative to `base` when it is under it.
fn shown_name(base: Option<&Path>, path: &Path) -> String {
    base.and_then(|base| path.strip_prefix(base).ok())
        .filter(|rel| !rel.as_os_str().is_empty())
        .map_or_else(|| file_name(path), |rel| rel.to_string_lossy().into_owned())
}

impl BulkRename {
    fn body(&self, window: &Window, cx: &mut Context<Explorer>) -> Vec<gpui::AnyElement> {
        match &self.phase {
            Phase::Running {
                undoing,
                done,
                total,
                results,
                ..
            } => vec![
                progress_line(*undoing, *done, *total),
                results_list(results),
            ],
            Phase::Done {
                undoing,
                results,
                cancelled,
                ..
            } => {
                let ok = results.iter().filter(|(_, _, r)| r.is_ok()).count();
                vec![
                    div()
                        .text_color(theme::text())
                        .child(
                            if *cancelled {
                                t!(
                                    "bulk_rename.summary_cancelled",
                                    ok = ok,
                                    total = results.len()
                                )
                            } else if *undoing {
                                t!("bulk_rename.summary_undone", ok = ok, total = results.len())
                            } else {
                                t!("bulk_rename.summary", ok = ok, total = results.len())
                            }
                            .into_owned(),
                        )
                        .into_any_element(),
                    results_list(results),
                ]
            }
            Phase::Editing => self.editing(window, cx),
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the dialog's sections in the order they are drawn"
    )]
    fn editing(&self, window: &Window, cx: &mut Context<Explorer>) -> Vec<gpui::AnyElement> {
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        // A persisted undo from an earlier batch (even a previous run).
        if !self.undo_pairs.is_empty() {
            let this = cx.weak_entity();
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme::s_8())
                    .px(theme::s_12())
                    .py(theme::s_8())
                    .rounded(theme::r_8())
                    .bg(theme::wash())
                    .child(
                        div()
                            .text_size(theme::fs_13())
                            .text_color(theme::text())
                            .child(
                                t!("bulk_rename.undo_banner", count = self.undo_pairs.len())
                                    .into_owned(),
                            ),
                    )
                    .child(
                        Button::new(
                            "bulk-rename-undo-banner",
                            t!("bulk_rename.undo").into_owned(),
                        )
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let _ = this.update(cx, Explorer::undo_bulk_rename);
                        }),
                    )
                    .into_any_element(),
            );
        }
        let has_folder = self.selected.iter().any(|(_, is_dir, _)| *is_dir);
        if has_folder {
            rows.push(checkbox_row(
                cx,
                "bulk-rename-subfolders",
                t!("bulk_rename.include_subfolders").into_owned(),
                self.include_subfolders,
                |dialog, want| dialog.include_subfolders = want,
                Explorer::set_include_subfolders,
            ));
            if let Some(scan) = &self.scan {
                let this = cx.weak_entity();
                rows.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme::s_8())
                        .child(
                            div()
                                .text_size(theme::fs_13())
                                .text_color(theme::text_muted())
                                .child(t!("bulk_rename.scanning", count = scan.found).into_owned()),
                        )
                        .child(
                            Button::new(
                                "bulk-rename-scan-cancel",
                                t!("bulk_rename.cancel_scan").into_owned(),
                            )
                            .key_stop()
                            .on_click(move |_: &ClickEvent, _, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    if let Some(dialog) = &this.bulk_rename
                                        && let Some(scan) = &dialog.scan
                                    {
                                        scan.cancel.store(true, Ordering::Relaxed);
                                    }
                                    cx.notify();
                                });
                            }),
                        )
                        .into_any_element(),
                );
            }
            if let Some(note) = &self.scan_note {
                rows.push(note_line(note.clone()));
            }
        }
        // Find and replace.
        rows.push(
            div()
                .flex()
                .gap(theme::s_8())
                .child(div().flex_1().min_w_0().child(labeled_input(
                    t!("bulk_rename.find").into_owned(),
                    &self.find,
                    window,
                    cx,
                )))
                .child(div().flex_1().min_w_0().child(labeled_input(
                    t!("bulk_rename.replace").into_owned(),
                    &self.replace,
                    window,
                    cx,
                )))
                .into_any_element(),
        );
        rows.push(
            div()
                .flex()
                .flex_wrap()
                .gap(theme::s_16())
                .child(checkbox_row(
                    cx,
                    "bulk-rename-regex",
                    t!("bulk_rename.regex").into_owned(),
                    self.regex,
                    |dialog, want| dialog.regex = want,
                    |this, _, cx| this.refresh_bulk_preview(cx),
                ))
                .child(checkbox_row(
                    cx,
                    "bulk-rename-case-sensitive",
                    t!("bulk_rename.case_sensitive").into_owned(),
                    self.case_sensitive,
                    |dialog, want| dialog.case_sensitive = want,
                    |this, _, cx| this.refresh_bulk_preview(cx),
                ))
                .into_any_element(),
        );
        // Remove, prefix/suffix.
        rows.push(
            div()
                .flex()
                .items_end()
                .gap(theme::s_8())
                .child(div().flex_1().min_w_0().child(labeled_input(
                    t!("bulk_rename.remove_chars").into_owned(),
                    &self.remove_chars,
                    window,
                    cx,
                )))
                .child(div().pb(theme::s_4()).child(checkbox_row(
                    cx,
                    "bulk-rename-remove-spaces",
                    t!("bulk_rename.remove_spaces").into_owned(),
                    self.remove_spaces,
                    |dialog, want| dialog.remove_spaces = want,
                    |this, _, cx| this.refresh_bulk_preview(cx),
                )))
                .into_any_element(),
        );
        rows.push(
            div()
                .flex()
                .gap(theme::s_8())
                .child(div().flex_1().min_w_0().child(labeled_input(
                    t!("bulk_rename.prefix").into_owned(),
                    &self.prefix,
                    window,
                    cx,
                )))
                .child(div().flex_1().min_w_0().child(labeled_input(
                    t!("bulk_rename.suffix").into_owned(),
                    &self.suffix,
                    window,
                    cx,
                )))
                .into_any_element(),
        );
        // Case.
        rows.push(section(
            t!("bulk_rename.case").into_owned(),
            choice_row(
                cx,
                "bulk-rename-case",
                &self.case_focus,
                &[
                    (Case::Keep, t!("bulk_rename.case_keep").into_owned()),
                    (Case::Lower, t!("bulk_rename.case_lower").into_owned()),
                    (Case::Upper, t!("bulk_rename.case_upper").into_owned()),
                    (Case::Title, t!("bulk_rename.case_title").into_owned()),
                ],
                self.case,
                |dialog, value| dialog.case = value,
            ),
        ));
        // Numbering.
        rows.push(checkbox_row(
            cx,
            "bulk-rename-numbering",
            t!("bulk_rename.numbering").into_owned(),
            self.numbering,
            |dialog, want| dialog.numbering = want,
            |this, _, cx| this.refresh_bulk_preview(cx),
        ));
        if self.numbering {
            rows.push(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap(theme::s_8())
                    .child(small_input(
                        t!("bulk_rename.number_start").into_owned(),
                        &self.number_start,
                        window,
                        cx,
                    ))
                    .child(small_input(
                        t!("bulk_rename.number_step").into_owned(),
                        &self.number_step,
                        window,
                        cx,
                    ))
                    .child(small_input(
                        t!("bulk_rename.number_padding").into_owned(),
                        &self.number_padding,
                        window,
                        cx,
                    ))
                    .child(small_input(
                        t!("bulk_rename.number_separator").into_owned(),
                        &self.number_separator,
                        window,
                        cx,
                    ))
                    .child(choice_row(
                        cx,
                        "bulk-rename-number-at",
                        &self.number_at_focus,
                        &[
                            (NumberAt::End, t!("bulk_rename.number_at_end").into_owned()),
                            (
                                NumberAt::Start,
                                t!("bulk_rename.number_at_start").into_owned(),
                            ),
                        ],
                        self.number_at,
                        |dialog, value| dialog.number_at = value,
                    ))
                    .into_any_element(),
            );
        }
        // Extension.
        rows.push(
            div()
                .flex()
                .items_end()
                .gap(theme::s_8())
                .child(div().flex_1().min_w_0().child(labeled_input(
                    t!("bulk_rename.extension").into_owned(),
                    &self.extension,
                    window,
                    cx,
                )))
                .child(div().pb(theme::s_4()).child(checkbox_row(
                    cx,
                    "bulk-rename-remove-extension",
                    t!("bulk_rename.remove_extension").into_owned(),
                    self.remove_extension,
                    |dialog, want| dialog.remove_extension = want,
                    |this, _, cx| this.refresh_bulk_preview(cx),
                )))
                .into_any_element(),
        );
        rows.push(note_line(t!("bulk_rename.note").into_owned()));
        if let Some(error) = &self.preview_error {
            rows.push(crate::components::error_line(error.clone()).into_any_element());
        }
        rows.push(self.preview_table());
        rows
    }

    /// The live preview table: old name → new name, problems highlighted.
    fn preview_table(&self) -> gpui::AnyElement {
        let changed = self.rows.iter().filter(|row| row.changed()).count();
        let problems = self.rows.iter().filter(|row| row.problem.is_some()).count();
        let mut table = div()
            .flex()
            .flex_col()
            .gap(theme::s_4())
            .child(label(if self.checking {
                t!("bulk_rename.preview_checking", changed = changed).into_owned()
            } else if problems > 0 {
                t!(
                    "bulk_rename.preview_problems",
                    changed = changed,
                    problems = problems
                )
                .into_owned()
            } else {
                t!("bulk_rename.preview", changed = changed).into_owned()
            }));
        let list = div()
            .id("bulk-rename-preview")
            .max_h(theme::scaled_px(240.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .rounded(theme::r_8())
            .border_1()
            .border_color(theme::line())
            .children(self.rows.iter().map(|row| {
                let problem = row.problem.as_ref();
                let unchanged = !row.changed() && problem.is_none();
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .px(theme::s_8())
                    .py(theme::s_4())
                    .when(problem.is_some(), |d| d.bg(theme::wash_strong()))
                    .text_size(theme::fs_13())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if unchanged {
                                theme::text_muted()
                            } else {
                                theme::text()
                            })
                            .child(row.shown_old.clone()),
                    )
                    .child(div().flex_none().text_color(theme::text_muted()).child("→"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if problem.is_some() {
                                theme::danger()
                            } else if unchanged {
                                theme::text_muted()
                            } else {
                                theme::text()
                            })
                            .child(row.new_name.clone()),
                    )
                    .children(problem.map(|problem| {
                        div()
                            .flex_none()
                            .text_size(theme::fs_12())
                            .text_color(theme::danger())
                            .child(problem.text())
                    }))
            }));
        table = table.child(list);
        table.into_any_element()
    }
}

fn section(title: String, content: gpui::AnyElement) -> gpui::AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(theme::s_4())
        .child(label(title))
        .child(content)
        .into_any_element()
}

fn labeled_input(
    title: String,
    input: &Entity<TextInput>,
    window: &Window,
    cx: &App,
) -> gpui::AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(theme::s_4())
        .child(label(title))
        .child(field(input, window, cx))
        .into_any_element()
}

fn small_input(
    title: String,
    input: &Entity<TextInput>,
    window: &Window,
    cx: &App,
) -> gpui::AnyElement {
    div()
        .w(theme::scaled_px(84.))
        .flex_none()
        .child(labeled_input(title, input, window, cx))
        .into_any_element()
}

fn note_line(text: String) -> gpui::AnyElement {
    div()
        .text_size(theme::fs_12())
        .text_color(theme::text_muted())
        .child(text)
        .into_any_element()
}

/// A check box that sets a dialog field, then runs `after` (recompute the
/// preview, or start/stop the subfolder scan).
fn checkbox_row(
    cx: &mut Context<Explorer>,
    id: &'static str,
    text: String,
    on: bool,
    set: impl Fn(&mut BulkRename, bool) + 'static,
    after: impl Fn(&mut Explorer, bool, &mut Context<Explorer>) + 'static,
) -> gpui::AnyElement {
    let this = cx.weak_entity();
    Checkbox::new(id, text, on)
        .key_stop()
        .on_toggle(move |want, _, cx| {
            let _ = this.update(cx, |this, cx| {
                if let Some(dialog) = &mut this.bulk_rename {
                    set(dialog, want);
                }
                after(this, want, cx);
            });
        })
        .into_any_element()
}

/// Applying a choice value to the dialog state.
type Apply<T> = std::rc::Rc<dyn Fn(T, &mut App)>;

fn choice(text: &str, on: bool, pick: impl Fn(&mut App) + 'static) -> gpui::AnyElement {
    use crate::a11y::A11yExt as _;
    let label = text.to_owned();
    div()
        .id(gpui::ElementId::Name(
            format!("bulk-rename-choice-{text}").into(),
        ))
        .a11y_lazy(gpui::Role::RadioButton, move || label)
        .aria_toggled(crate::a11y::toggled(on))
        .when(on, gpui::StatefulInteractiveElement::aria_active_descendant)
        .px(theme::s_12())
        .py(theme::s_4())
        .rounded(theme::R_FULL)
        .border_1()
        .border_color(if on {
            theme::line_strong()
        } else {
            theme::line()
        })
        .bg(if on {
            theme::wash_strong()
        } else {
            theme::wash()
        })
        .text_color(theme::text())
        .cursor_pointer()
        .hover(|s| s.bg(theme::wash_strong()))
        .child(text.to_owned())
        .on_click(move |_: &ClickEvent, _, cx| pick(cx))
        .into_any_element()
}

/// A wrapping row of choices as a radio group, like the image tools'.
fn choice_row<T: Copy + PartialEq + 'static>(
    cx: &mut Context<Explorer>,
    id: &'static str,
    focus: &FocusHandle,
    choices: &[(T, String)],
    current: T,
    pick: impl Fn(&mut BulkRename, T) + Copy + 'static,
) -> gpui::AnyElement {
    use crate::a11y::A11yExt as _;
    use crate::keynav::KeyStop as _;
    let weak = cx.weak_entity();
    let apply: Apply<T> = std::rc::Rc::new(move |value: T, cx: &mut App| {
        let _ = weak.update(cx, |this, cx| {
            if let Some(dialog) = &mut this.bulk_rename {
                pick(dialog, value);
            }
            this.refresh_bulk_preview(cx);
        });
    });
    let values: Vec<T> = choices.iter().map(|(value, _)| *value).collect();
    let selected = values.iter().position(|value| *value == current);
    let count = values.len();
    let tiles: Vec<gpui::AnyElement> = choices
        .iter()
        .map(|(value, text)| {
            let value = *value;
            let apply = std::rc::Rc::clone(&apply);
            choice(text, value == current, move |cx| apply(value, cx))
        })
        .collect();
    div()
        .id(id)
        .a11y(gpui::Role::RadioGroup, id.to_owned())
        .track_focus(focus)
        .key_stop()
        .on_key_down(move |event: &gpui::KeyDownEvent, _, cx| {
            if event.keystroke.modifiers.modified() || count == 0 {
                return;
            }
            let at = selected.unwrap_or(0);
            let to = match event.keystroke.key.as_str() {
                "left" | "up" => (at + count - 1) % count,
                "right" | "down" => (at + 1) % count,
                "home" => 0,
                "end" => count - 1,
                _ => return,
            };
            cx.stop_propagation();
            apply(values[to], cx);
        })
        .flex()
        .flex_wrap()
        .gap(theme::s_4())
        .children(tiles)
        .into_any_element()
}

fn progress_line(undoing: bool, done: usize, total: usize) -> gpui::AnyElement {
    let fraction = if total == 0 {
        0.
    } else {
        done as f32 / total as f32
    };
    div()
        .flex()
        .flex_col()
        .gap(theme::s_8())
        .child(
            div().text_color(theme::text()).child(
                if undoing {
                    t!("bulk_rename.progress_undo", done = done, total = total)
                } else {
                    t!("bulk_rename.progress", done = done, total = total)
                }
                .into_owned(),
            ),
        )
        .child(
            div()
                .w_full()
                .h(theme::s_8())
                .rounded(theme::R_FULL)
                .bg(theme::wash())
                .child(
                    div()
                        .w(relative(fraction.clamp(0., 1.)))
                        .h_full()
                        .rounded(theme::R_FULL)
                        .bg(theme::wash_strong()),
                ),
        )
        .into_any_element()
}

fn results_list(results: &[FileResult]) -> gpui::AnyElement {
    div()
        .id("bulk-rename-results")
        .max_h(theme::scaled_px(300.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(theme::s_2())
        .children(results.iter().map(|(old, new, result)| {
            let (mark, detail) = match result {
                Ok(()) => ("✓", format!("{old} → {new}")),
                Err(error) => ("✗", format!("{old} → {new}: {error}")),
            };
            div()
                .flex()
                .gap(theme::s_8())
                .text_size(theme::fs_13())
                .child(div().flex_none().child(mark))
                .child(div().min_w_0().child(detail))
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            number_start: 1,
            number_step: 1,
            number_padding: 3,
            number_separator: "-".into(),
            ..Rules::default()
        }
    }

    fn renamed(name: &str, is_dir: bool, index: usize, rules: &Rules) -> String {
        let pattern = rules.pattern().unwrap();
        new_name(name, is_dir, index, rules, pattern.as_ref())
    }

    #[test]
    fn literal_and_regex_find_replace() {
        let mut r = rules();
        r.find = "IMG".into();
        r.replace = "photo".into();
        assert_eq!(renamed("IMG_1.jpg", false, 0, &r), "photo_1.jpg");
        // Literal mode: $ is a dollar sign, and case is ignored by default.
        r.find = "img".into();
        r.replace = "$1".into();
        assert_eq!(renamed("IMG_1.jpg", false, 0, &r), "$1_1.jpg");
        // Regex mode: capture groups work.
        r.regex = true;
        r.find = r"IMG_(\d+)".into();
        r.replace = "photo-$1".into();
        assert_eq!(renamed("IMG_42.jpg", false, 0, &r), "photo-42.jpg");
        r.find = "(".into();
        assert!(r.pattern().is_err());
    }

    #[test]
    fn prefix_suffix_numbering_case_and_extension() {
        let mut r = rules();
        r.prefix = "2026-".into();
        r.suffix = "-final".into();
        r.numbering = true;
        r.number_start = 5;
        r.number_step = 5;
        assert_eq!(
            renamed("report.docx", false, 2, &r),
            "2026-report-final-015.docx"
        );
        r.number_at = NumberAt::Start;
        assert_eq!(
            renamed("report.docx", false, 0, &r),
            "005-2026-report-final.docx"
        );
        let mut r = rules();
        r.case = Case::Title;
        r.remove_spaces = true;
        assert_eq!(
            renamed("my holiday photo.jpg", false, 0, &r),
            "MyHolidayPhoto.jpg"
        );
        r.case = Case::Lower;
        r.remove_spaces = false;
        r.extension = "png".into();
        assert_eq!(renamed("Photo.JPG", false, 0, &r), "photo.png");
        r.remove_extension = true;
        assert_eq!(renamed("Photo.JPG", false, 0, &r), "photo");
        // Folders never gain an extension.
        assert_eq!(renamed("My Folder", true, 0, &r), "my folder");
    }

    #[test]
    fn preview_flags_duplicates_and_invalid_names() {
        let items = vec![
            (PathBuf::from(r"C:\a\one.txt"), false, "one.txt".into()),
            (PathBuf::from(r"C:\a\two.txt"), false, "two.txt".into()),
            (PathBuf::from(r"C:\a\CON.txt"), false, "CON.txt".into()),
        ];
        let mut r = rules();
        r.find = "one".into();
        r.replace = "two".into();
        let rows = preview(&items, &r).unwrap();
        assert_eq!(rows[0].problem, Some(Problem::Duplicate));
        assert_eq!(rows[1].problem, Some(Problem::Duplicate));
        assert!(matches!(rows[2].problem, Some(Problem::Invalid(_))));
    }

    #[test]
    fn batch_renames_swaps_and_folder_contents_then_undoes() {
        let dir =
            std::env::temp_dir().join(format!("navix-bulk-rename-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        std::fs::write(dir.join("b.txt"), "b").unwrap();
        std::fs::write(dir.join("sub").join("c.txt"), "c").unwrap();
        // a<->b swap, sub->renamed, sub/c->d in one batch.
        let items = vec![
            (dir.join("a.txt"), false, "a.txt".into()),
            (dir.join("b.txt"), false, "b.txt".into()),
            (dir.join("sub"), true, "sub".into()),
            (dir.join("sub").join("c.txt"), false, "sub/c.txt".into()),
        ];
        let mut rows = preview(&items, &rules()).unwrap();
        rows[0].new_name = "b.txt".into();
        rows[1].new_name = "a.txt".into();
        rows[2].new_name = "renamed".into();
        rows[3].new_name = "d.txt".into();
        let planned = planned_paths(&rows);
        assert_eq!(planned[3].1, dir.join("renamed").join("d.txt"));
        let jobs: Vec<Job> = rows
            .iter()
            .map(|row| Job {
                from: row.path.clone(),
                to_name: row.new_name.clone(),
                shown_old: row.shown_old.clone(),
            })
            .collect();
        let (tx, rx) = flume::unbounded::<Msg>();
        let (cancelled, landed) = run_jobs(&jobs, &planned, &AtomicBool::new(false), &tx, None);
        drop(tx);
        assert!(!cancelled);
        assert_eq!(landed.len(), 4);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "b");
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "a");
        assert_eq!(
            std::fs::read_to_string(dir.join("renamed").join("d.txt")).unwrap(),
            "c"
        );
        assert_eq!(rx.try_iter().count(), 4);
        // Undo: names back, folder and contents together.
        let undo_jobs: Vec<Job> = planned
            .iter()
            .map(|(from, to)| Job {
                from: to.clone(),
                to_name: file_name(from),
                shown_old: file_name(to),
            })
            .collect();
        let undo_planned: Vec<(PathBuf, PathBuf)> = planned
            .iter()
            .map(|(from, to)| (to.clone(), from.clone()))
            .collect();
        let (tx, _rx) = flume::unbounded::<Msg>();
        let (cancelled, landed) = run_jobs(
            &undo_jobs,
            &undo_planned,
            &AtomicBool::new(false),
            &tx,
            None,
        );
        assert!(!cancelled);
        assert_eq!(landed.len(), 4);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a");
        assert_eq!(
            std::fs::read_to_string(dir.join("sub").join("c.txt")).unwrap(),
            "c"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
