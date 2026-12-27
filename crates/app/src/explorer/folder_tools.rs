//! NAVIX folder tools (Stage 4): compare/sync the two panes, duplicate
//! finder, and disk-space view, in one dialog with three tabs.
//!
//! Speed rule, as everywhere in NAVIX: nothing here scans, hashes, indexes
//! or watches in the background. Every walk starts from an explicit click
//! (opening Compare reads the two pane folders' top level only, like the
//! existing compare marks; recursive walks, hashing, duplicate scans and
//! disk scans all start from their own buttons), runs on one background
//! thread with progress and Cancel, and stops when the dialog closes.
//! Hashes are cached in memory by path + size + modified time, so a
//! re-scan of unchanged files does not re-read them.
//!
//! Sync never deletes by default: extra files on the destination are only
//! sent to the Recycle Bin when the user ticks that box in the preview
//! and confirms. Duplicate deletion likewise needs a confirmation step
//! and goes to the Recycle Bin through the normal delete path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime};

use gpui::{
    App, ClickEvent, Context, FocusHandle, KeyBinding, Window, actions, anchored, deferred, div,
    point, prelude::*, px, relative,
};
use rust_i18n::t;
use sha2::{Digest, Sha256};

use super::{Explorer, spawn_thread};
use crate::components::{Button, Checkbox, Dialog, DialogButtons, DialogWidth};
use crate::net_dialog::label;
use crate::op_center::OpCenter;
use crate::shell::OpProgress;
use crate::theme;

actions!(folder_tools, [FolderToolsCancel]);

const CONTEXT: &str = "FolderTools";
/// Rows drawn at once in any list; counts always cover everything found.
const MAX_ROWS: usize = 500;
/// Modified times closer than this count as the same (FAT/exFAT 2s steps),
/// matching `arke_core::compare`.
const TIME_TOLERANCE: Duration = Duration::from_secs(2);

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", FolderToolsCancel, Some(CONTEXT))]);
}

/// Which tab of the dialog is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Compare,
    Duplicates,
    Disk,
}

/// A running background job: progress counts and its cancel flag.
struct Job {
    label: String,
    done: usize,
    total: Option<usize>,
    cancel: Arc<AtomicBool>,
    /// For a sync: its row in the operations queue (id + progress), so it
    /// can be paused, resumed and cancelled there too. Other folder
    /// tools (compare, hash, duplicates, disk) only read, and stay out.
    op: Option<(u64, Arc<OpProgress>)>,
}

/// One side of a compared item.
#[derive(Clone, Debug)]
struct Info {
    size: u64,
    modified: Option<SystemTime>,
    is_dir: bool,
}

/// How a compared item differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    OnlyLeft,
    OnlyRight,
    Same,
    LeftNewer,
    RightNewer,
    DiffSize,
    DiffContent,
    TypeConflict,
}

impl Kind {
    fn text(self) -> String {
        match self {
            Self::OnlyLeft => t!("folder_tools.only_left"),
            Self::OnlyRight => t!("folder_tools.only_right"),
            Self::Same => t!("folder_tools.same"),
            Self::LeftNewer => t!("folder_tools.left_newer"),
            Self::RightNewer => t!("folder_tools.right_newer"),
            Self::DiffSize => t!("folder_tools.diff_size"),
            Self::DiffContent => t!("folder_tools.diff_content"),
            Self::TypeConflict => t!("folder_tools.type_conflict"),
        }
        .into_owned()
    }
    const fn is_diff(self) -> bool {
        !matches!(self, Self::Same)
    }
}

#[derive(Clone, Debug)]
struct CmpRow {
    rel: PathBuf,
    left: Option<Info>,
    right: Option<Info>,
    kind: Kind,
    /// Hash verdict once the user asked for it: `Some(true)` identical.
    hash_same: Option<bool>,
}

/// Which compared rows the list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CmpFilter {
    #[default]
    Differences,
    All,
    OnlyLeft,
    OnlyRight,
    NewerOlder,
    Same,
}

impl CmpFilter {
    fn shows(self, kind: Kind) -> bool {
        match self {
            Self::Differences => kind.is_diff(),
            Self::All => true,
            Self::OnlyLeft => kind == Kind::OnlyLeft,
            Self::OnlyRight => kind == Kind::OnlyRight,
            Self::NewerOlder => matches!(kind, Kind::LeftNewer | Kind::RightNewer),
            Self::Same => kind == Kind::Same,
        }
    }
}

/// Sync direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SyncDir {
    #[default]
    LeftToRight,
    RightToLeft,
    Both,
}

/// One planned sync step, shown in the preview before anything runs.
#[derive(Clone, Debug)]
enum SyncAction {
    Copy {
        from: PathBuf,
        to: PathBuf,
        rel: PathBuf,
        size: u64,
        overwrite: bool,
    },
    CreateDir {
        to: PathBuf,
        rel: PathBuf,
    },
    /// Extra destination file: Recycle Bin, only with tick + confirm.
    RecycleExtra {
        path: PathBuf,
        rel: PathBuf,
    },
    /// Shown in the preview, never run (folder vs file of the same name).
    Conflict {
        rel: PathBuf,
    },
}

impl SyncAction {
    fn describe(&self) -> String {
        match self {
            Self::Copy {
                rel,
                size,
                overwrite,
                ..
            } => {
                let what = if *overwrite {
                    t!("folder_tools.sync_overwrite")
                } else {
                    t!("folder_tools.sync_copy")
                };
                format!(
                    "{what} {} ({})",
                    rel.display(),
                    arke_core::format::format_size(*size)
                )
            }
            Self::CreateDir { rel, .. } => {
                format!("{} {}", t!("folder_tools.sync_mkdir"), rel.display())
            }
            Self::RecycleExtra { rel, .. } => {
                format!("{} {}", t!("folder_tools.sync_recycle"), rel.display())
            }
            Self::Conflict { rel } => {
                format!("{} {}", t!("folder_tools.sync_conflict"), rel.display())
            }
        }
    }
}

#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is an independent option tick in the dialog"
)]
struct CompareState {
    left: Option<PathBuf>,
    right: Option<PathBuf>,
    recursive: bool,
    rows: Vec<CmpRow>,
    compared: bool,
    filter: CmpFilter,
    dir: SyncDir,
    include_missing: bool,
    include_newer: bool,
    include_diff: bool,
    delete_extras: bool,
    confirm_delete: bool,
    preview: Option<Vec<SyncAction>>,
    results: Vec<(String, Result<(), String>)>,
    note: Option<String>,
}

#[derive(Clone, Debug)]
struct DupFile {
    path: PathBuf,
    modified: Option<SystemTime>,
    /// Ticked for the Recycle Bin. One file per group always stays unticked.
    selected: bool,
}

#[derive(Clone, Debug)]
struct DupGroup {
    size: u64,
    hash: String,
    files: Vec<DupFile>,
}

#[derive(Default)]
struct DupState {
    roots: Vec<PathBuf>,
    include_empty: bool,
    groups: Vec<DupGroup>,
    scanned: bool,
    confirming: bool,
    note: Option<String>,
    /// Feature 10 keep rule applied to every group on its button.
    keep_rule: arke_core::stage_d::KeepRule,
    /// Feature 10 keep-in-folder choice (one of the roots).
    keep_folder: Option<PathBuf>,
}

#[derive(Clone, Debug)]
struct DiskEntry {
    path: PathBuf,
    name: String,
    size: u64,
    files: usize,
    is_dir: bool,
}

#[derive(Clone, Debug, Default)]
struct DiskResult {
    entries: Vec<DiskEntry>,
    total: u64,
    files: usize,
    largest: Vec<(PathBuf, u64)>,
    unreadable: usize,
}

#[derive(Default)]
struct DiskState {
    root: Option<PathBuf>,
    /// Drill-down path from the chosen root to the folder shown.
    stack: Vec<PathBuf>,
    result: Option<DiskResult>,
    treemap: bool,
    cache: HashMap<PathBuf, DiskResult>,
    note: Option<String>,
}

/// The dialog's state, held by the pane while it is open.
pub(super) struct FolderTools {
    mode: Mode,
    focus: FocusHandle,
    compare: CompareState,
    duplicates: DupState,
    disk: DiskState,
    job: Option<Job>,
    generation: u64,
}

enum Msg {
    Progress {
        generation: u64,
        done: usize,
        total: Option<usize>,
    },
    CompareDone {
        generation: u64,
        rows: Vec<CmpRow>,
        unreadable: usize,
        cancelled: bool,
    },
    HashDone {
        generation: u64,
        verdicts: Vec<(PathBuf, Option<bool>)>,
        cancelled: bool,
    },
    SyncDone {
        generation: u64,
        results: Vec<(String, Result<(), String>)>,
        recycle: Vec<PathBuf>,
        cancelled: bool,
        /// Failed actions (previewed conflicts skipped don't count) and
        /// the first reason, for the queue row.
        failures: usize,
        first_error: Option<String>,
    },
    DupDone {
        generation: u64,
        groups: Vec<DupGroup>,
        files: usize,
        unreadable: usize,
        cancelled: bool,
    },
    DiskDone {
        generation: u64,
        at: PathBuf,
        result: DiskResult,
        cancelled: bool,
    },
    Picked {
        what: PickWhat,
        path: Option<PathBuf>,
    },
}

#[derive(Clone, Copy)]
enum PickWhat {
    CompareLeft,
    CompareRight,
    DupRoot,
    DiskRoot,
}

// ---------- engine (background threads; pure where it can be) ----------

/// Hash cache for the session: (path, size, modified) → SHA-256 hex.
/// In memory only; nothing is written to disk or indexed.
type HashKey = (PathBuf, u64, i64, u32);
static HASH_CACHE: LazyLock<parking_lot::Mutex<HashMap<HashKey, String>>> =
    LazyLock::new(|| parking_lot::Mutex::new(HashMap::new()));

fn mtime_key(modified: Option<SystemTime>) -> (i64, u32) {
    let Some(t) = modified else { return (0, 0) };
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => (
            i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
            d.subsec_nanos(),
        ),
        Err(e) => {
            let d = e.duration();
            (
                -i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
                d.subsec_nanos(),
            )
        }
    }
}

/// SHA-256 of a file, from the cache when path+size+mtime match.
/// `Ok(None)` when cancelled. Background thread only.
fn hash_cached(
    path: &Path,
    size: u64,
    modified: Option<SystemTime>,
    cancel: &AtomicBool,
) -> std::io::Result<Option<String>> {
    let (secs, nanos) = mtime_key(modified);
    let key = (path.to_path_buf(), size, secs, nanos);
    if let Some(hex) = HASH_CACHE.lock().get(&key) {
        return Ok(Some(hex.clone()));
    }
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let n = std::io::Read::read(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let hex = arke_core::format::hex(&hasher.finalize());
    {
        let mut cache = HASH_CACHE.lock();
        if cache.len() > 100_000 {
            cache.clear();
        }
        cache.insert(key, hex.clone());
    }
    Ok(Some(hex))
}

/// One walked item: path relative to the root, plus its facts.
struct Walked {
    rel: PathBuf,
    info: Info,
}

/// Walks `root` (top level only unless `recursive`). Linked folders are
/// listed as items, never descended into. `progress` gets the running
/// count. Returns items, unreadable-folder count, and whether cancelled.
fn walk(
    root: &Path,
    recursive: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize),
) -> (Vec<Walked>, usize, bool) {
    let mut out: Vec<Walked> = Vec::new();
    let mut unreadable = 0usize;
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return (out, unreadable, true);
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            unreadable += 1;
            continue;
        };
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return (out, unreadable, true);
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let is_dir = kind.is_dir();
            let meta = entry.metadata().ok();
            let info = Info {
                size: if is_dir {
                    0
                } else {
                    meta.as_ref().map_or(0, std::fs::Metadata::len)
                },
                modified: meta.and_then(|m| m.modified().ok()),
                is_dir,
            };
            if is_dir && recursive {
                stack.push(path.clone());
            }
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(Walked {
                    rel: rel.to_path_buf(),
                    info,
                });
                if out.len().is_multiple_of(256) {
                    progress(out.len());
                }
            }
        }
    }
    progress(out.len());
    (out, unreadable, false)
}

/// Case-insensitive relative-path key, as Windows names compare.
fn rel_key(rel: &Path) -> String {
    rel.to_string_lossy().replace('\\', "/").to_lowercase()
}

fn time_order(a: Option<SystemTime>, b: Option<SystemTime>) -> Option<std::cmp::Ordering> {
    let (a, b) = (a?, b?);
    let gap = a.duration_since(b).or_else(|_| b.duration_since(a)).ok()?;
    Some(if gap <= TIME_TOLERANCE {
        std::cmp::Ordering::Equal
    } else {
        a.cmp(&b)
    })
}

/// Builds the comparison rows from two walks. Pure.
fn compare_rows(left: Vec<Walked>, right: Vec<Walked>) -> Vec<CmpRow> {
    let mut right_by_key: HashMap<String, Walked> =
        right.into_iter().map(|w| (rel_key(&w.rel), w)).collect();
    let mut rows: Vec<CmpRow> = Vec::new();
    for l in left {
        match right_by_key.remove(&rel_key(&l.rel)) {
            None => rows.push(CmpRow {
                rel: l.rel,
                left: Some(l.info),
                right: None,
                kind: Kind::OnlyLeft,
                hash_same: None,
            }),
            Some(r) => {
                let kind = match (l.info.is_dir, r.info.is_dir) {
                    (true, true) => Kind::Same,
                    (false, false) => match time_order(l.info.modified, r.info.modified) {
                        Some(std::cmp::Ordering::Greater) => Kind::LeftNewer,
                        Some(std::cmp::Ordering::Less) => Kind::RightNewer,
                        _ if l.info.size != r.info.size => Kind::DiffSize,
                        _ => Kind::Same,
                    },
                    _ => Kind::TypeConflict,
                };
                rows.push(CmpRow {
                    rel: l.rel,
                    left: Some(l.info),
                    right: Some(r.info),
                    kind,
                    hash_same: None,
                });
            }
        }
    }
    for (_, r) in right_by_key {
        rows.push(CmpRow {
            rel: r.rel,
            left: None,
            right: Some(r.info),
            kind: Kind::OnlyRight,
            hash_same: None,
        });
    }
    rows.sort_by_key(|r| rel_key(&r.rel));
    rows
}

/// The sync plan for the preview. Pure: nothing here touches the disk.
/// Deletes appear only when `delete_extras` is ticked (the caller also
/// requires the separate confirmation tick before running), and never
/// in the both-ways direction.
#[expect(
    clippy::too_many_arguments,
    reason = "the preview options, each an independent tick in the dialog"
)]
fn plan_sync(
    rows: &[CmpRow],
    left: &Path,
    right: &Path,
    dir: SyncDir,
    include_missing: bool,
    include_newer: bool,
    include_diff: bool,
    delete_extras: bool,
) -> Vec<SyncAction> {
    let mut out: Vec<SyncAction> = Vec::new();
    let copy = |out: &mut Vec<SyncAction>, row: &CmpRow, from_left: bool, overwrite: bool| {
        let (src_root, dst_root, info) = if from_left {
            (left, right, row.left.as_ref())
        } else {
            (right, left, row.right.as_ref())
        };
        let Some(info) = info else { return };
        if info.is_dir {
            if !overwrite {
                out.push(SyncAction::CreateDir {
                    to: dst_root.join(&row.rel),
                    rel: row.rel.clone(),
                });
            }
        } else {
            out.push(SyncAction::Copy {
                from: src_root.join(&row.rel),
                to: dst_root.join(&row.rel),
                rel: row.rel.clone(),
                size: info.size,
                overwrite,
            });
        }
    };
    for row in rows {
        match row.kind {
            Kind::TypeConflict => out.push(SyncAction::Conflict {
                rel: row.rel.clone(),
            }),
            Kind::OnlyLeft => match dir {
                SyncDir::LeftToRight | SyncDir::Both if include_missing => {
                    copy(&mut out, row, true, false);
                }
                SyncDir::RightToLeft
                    if delete_extras && row.left.as_ref().is_some_and(|i| !i.is_dir) =>
                {
                    out.push(SyncAction::RecycleExtra {
                        path: left.join(&row.rel),
                        rel: row.rel.clone(),
                    });
                }
                _ => {}
            },
            Kind::OnlyRight => match dir {
                SyncDir::RightToLeft | SyncDir::Both if include_missing => {
                    copy(&mut out, row, false, false);
                }
                SyncDir::LeftToRight
                    if delete_extras && row.right.as_ref().is_some_and(|i| !i.is_dir) =>
                {
                    out.push(SyncAction::RecycleExtra {
                        path: right.join(&row.rel),
                        rel: row.rel.clone(),
                    });
                }
                _ => {}
            },
            Kind::LeftNewer if include_newer => match dir {
                SyncDir::LeftToRight | SyncDir::Both => copy(&mut out, row, true, true),
                SyncDir::RightToLeft => {}
            },
            Kind::RightNewer if include_newer => match dir {
                SyncDir::RightToLeft | SyncDir::Both => copy(&mut out, row, false, true),
                SyncDir::LeftToRight => {}
            },
            Kind::DiffSize | Kind::DiffContent if include_diff => match dir {
                SyncDir::LeftToRight => copy(&mut out, row, true, true),
                SyncDir::RightToLeft => copy(&mut out, row, false, true),
                // Both ways with no newer side: no winner, shown as a conflict.
                SyncDir::Both => out.push(SyncAction::Conflict {
                    rel: row.rel.clone(),
                }),
            },
            _ => {}
        }
    }
    out
}

/// Copies one file, creating parent folders, preserving modified time.
/// Written to a temporary name beside the destination first, so a cancel
/// or failure never leaves a half-written file at the destination.
fn copy_file(
    from: &Path,
    to: &Path,
    modified: Option<SystemTime>,
    cancel: &AtomicBool,
    progress: Option<&OpProgress>,
) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = to.with_extension(format!(
        "{}.navix-part",
        to.extension()
            .map_or_else(String::new, |e| e.to_string_lossy().into_owned())
    ));
    let result = (|| -> Result<(), String> {
        let mut src = std::fs::File::open(from).map_err(|e| e.to_string())?;
        let mut dst = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 1024 * 1024];
        let name = to
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let size = src.metadata().map_or(0, |m| m.len());
        let mut written = 0u64;
        if let Some(progress) = progress {
            progress.set_current(name.clone(), size);
        }
        loop {
            if let Some(progress) = progress {
                // Paused from the queue panel: hold between chunks, the
                // temporary file stays as it is until resumed.
                progress.wait_if_paused();
            }
            if cancel.load(Ordering::Relaxed)
                || progress.is_some_and(|p| p.cancel.load(Ordering::Relaxed))
            {
                return Err(t!("folder_tools.cancelled").into_owned());
            }
            let n = std::io::Read::read(&mut src, &mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            std::io::Write::write_all(&mut dst, &buf[..n]).map_err(|e| e.to_string())?;
            written += n as u64;
            if let Some(progress) = progress {
                progress.bytes.fetch_add(n as u64, Ordering::Relaxed);
                progress.add_work_done(n as u64);
                progress.set_current_progress(&name, written, size);
            }
        }
        dst.sync_all().map_err(|e| e.to_string())?;
        if let Some(m) = modified {
            let _ = dst.set_modified(m);
        }
        drop(dst);
        // Replace the destination. On Windows rename cannot overwrite,
        // so the old file goes first (the copy is complete by then).
        if to.exists() {
            std::fs::remove_file(to).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&tmp, to).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Duplicate groups from walked files: group by size, hash only the
/// same-size candidates, group by hash. Background thread only.
fn duplicate_groups(
    files: Vec<(PathBuf, u64, Option<SystemTime>)>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> (Vec<DupGroup>, bool) {
    let mut by_size: HashMap<u64, Vec<(PathBuf, Option<SystemTime>)>> = HashMap::new();
    for (path, size, modified) in files {
        by_size.entry(size).or_default().push((path, modified));
    }
    let candidates: Vec<(u64, PathBuf, Option<SystemTime>)> = by_size
        .into_iter()
        .filter(|(_, v)| v.len() > 1)
        .flat_map(|(size, v)| v.into_iter().map(move |(p, m)| (size, p, m)))
        .collect();
    let total = candidates.len();
    let mut by_hash: HashMap<(u64, String), Vec<DupFile>> = HashMap::new();
    for (done, (size, path, modified)) in candidates.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return (Vec::new(), true);
        }
        progress(done, total);
        if let Ok(Some(hex)) = hash_cached(&path, size, modified, cancel) {
            by_hash.entry((size, hex)).or_default().push(DupFile {
                path,
                modified,
                selected: false,
            });
        }
    }
    progress(total, total);
    let mut groups: Vec<DupGroup> = by_hash
        .into_iter()
        .filter(|(_, v)| v.len() > 1)
        .map(|((size, hash), mut files)| {
            files.sort_by(|a, b| a.path.cmp(&b.path));
            // Keep the first copy; the rest start ticked for the bin.
            for f in files.iter_mut().skip(1) {
                f.selected = true;
            }
            DupGroup { size, hash, files }
        })
        .collect();
    groups.sort_by(|a, b| {
        let wasted = |g: &DupGroup| g.size * (g.files.len() as u64 - 1);
        wasted(b).cmp(&wasted(a))
    });
    (groups, false)
}

/// Disk-space scan of one root: totals per top-level child plus the
/// largest files anywhere under it. Background thread only.
fn disk_scan(
    root: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize),
) -> (DiskResult, bool) {
    let mut result = DiskResult::default();
    let mut by_child: HashMap<PathBuf, DiskEntry> = HashMap::new();
    let mut all_files: Vec<(PathBuf, u64)> = Vec::new();
    let mut seen = 0usize;
    // Stack of (folder, top-level child it belongs to).
    let mut stack: Vec<(PathBuf, Option<PathBuf>)> = vec![(root.to_path_buf(), None)];
    while let Some((dir, child)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return (result, true);
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            result.unreadable += 1;
            continue;
        };
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return (result, true);
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let is_dir = kind.is_dir();
            let top = child.clone().unwrap_or_else(|| path.clone());
            let slot = by_child.entry(top.clone()).or_insert_with(|| DiskEntry {
                name: top.file_name().map_or_else(
                    || top.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                ),
                path: top.clone(),
                size: 0,
                files: 0,
                is_dir: top.is_dir(),
            });
            if is_dir {
                stack.push((path, Some(top)));
            } else {
                let size = entry.metadata().map_or(0, |m| m.len());
                slot.size += size;
                slot.files += 1;
                result.total += size;
                result.files += 1;
                all_files.push((path, size));
                seen += 1;
                if seen.is_multiple_of(512) {
                    progress(seen);
                }
            }
        }
    }
    progress(seen);
    result.entries = by_child.into_values().collect();
    result.entries.sort_by_key(|e| std::cmp::Reverse(e.size));
    all_files.sort_by_key(|f| std::cmp::Reverse(f.1));
    all_files.truncate(50);
    result.largest = all_files;
    (result, false)
}

// ---------- dialog control ----------

impl Explorer {
    fn open_folder_tools(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.folder_tools.is_none() {
            let focus = cx.focus_handle();
            self.folder_tools = Some(FolderTools {
                mode,
                focus,
                compare: CompareState {
                    include_missing: true,
                    include_newer: true,
                    ..CompareState::default()
                },
                duplicates: DupState::default(),
                disk: DiskState::default(),
                job: None,
                generation: 0,
            });
        }
        if let Some(tools) = &mut self.folder_tools {
            tools.mode = mode;
            window.focus(&tools.focus, cx);
        }
        cx.notify();
    }

    /// Context/background menu › Compare / sync panes: left and right are
    /// the two pane folders (this pane's side decides which is which);
    /// with no second pane the right side is picked in the dialog. The
    /// top level compares at once; recursive is a tick + Compare again.
    pub(crate) fn open_compare_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("compare_sync")
        {
            return;
        }
        self.open_folder_tools(Mode::Compare, window, cx);
        let here = self.current_path().map(Path::to_path_buf);
        let peer = self.pane.peer.clone();
        let (left, right) = if self.pane.side == 0 {
            (here, peer)
        } else {
            (peer, here)
        };
        let both = left.is_some() && right.is_some();
        if let Some(tools) = &mut self.folder_tools {
            tools.compare.left = left;
            tools.compare.right = right;
            tools.compare.preview = None;
            tools.compare.results.clear();
            tools.compare.note = if both {
                None
            } else {
                Some(t!("folder_tools.need_both").into_owned())
            };
        }
        if both {
            self.start_compare(cx);
        }
        cx.notify();
    }

    /// Menu › Duplicate finder: roots start as the selected folders (or
    /// the current folder); nothing scans until Scan is pressed.
    pub(crate) fn open_duplicates(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("duplicate_finder")
        {
            return;
        }
        self.open_folder_tools(Mode::Duplicates, window, cx);
        let mut roots: Vec<PathBuf> = targets
            .iter()
            .filter(|(_, is_dir)| *is_dir)
            .map(|(path, _)| path.clone())
            .collect();
        if roots.is_empty()
            && let Some(here) = self.current_path()
        {
            roots.push(here.to_path_buf());
        }
        if let Some(tools) = &mut self.folder_tools
            && !tools.duplicates.scanned
        {
            tools.duplicates.roots = roots;
        }
        cx.notify();
    }

    /// Menu › Disk space: the selected folder (or current) scans at once
    /// — opening the tool is the explicit request — with Cancel.
    pub(crate) fn open_disk_space(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("disk_space_view")
        {
            return;
        }
        self.open_folder_tools(Mode::Disk, window, cx);
        let root = targets
            .iter()
            .find(|(_, is_dir)| *is_dir)
            .map(|(path, _)| path.clone())
            .or_else(|| self.current_path().map(Path::to_path_buf));
        let fresh = self
            .folder_tools
            .as_ref()
            .is_some_and(|tools| tools.disk.root != root);
        if let Some(tools) = &mut self.folder_tools
            && fresh
        {
            tools.disk.stack = root.iter().cloned().collect();
            tools.disk.root = root;
            tools.disk.result = None;
            tools.disk.cache.clear();
            tools.disk.note = None;
        }
        if self
            .folder_tools
            .as_ref()
            .is_some_and(|tools| tools.disk.result.is_none() && tools.job.is_none())
        {
            self.start_disk_scan(cx);
        }
        cx.notify();
    }

    /// Palette › Duplicate finder (advanced) (Feature 10): the
    /// duplicates tab with keep rules; roots are the selected folders
    /// or the current folder, hashing only from Scan.
    pub(crate) fn open_duplicates_advanced(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("duplicate_finder_advanced")
        {
            return;
        }
        let targets: Vec<(PathBuf, bool)> = self
            .selected_paths()
            .into_iter()
            .map(|path| {
                let is_dir = path.is_dir();
                (path, is_dir)
            })
            .collect();
        // The basic finder switch may be off while the advanced one is
        // on: open the dialog directly rather than through it.
        self.open_folder_tools(Mode::Duplicates, window, cx);
        let mut roots: Vec<PathBuf> = targets
            .iter()
            .filter(|(_, is_dir)| *is_dir)
            .map(|(path, _)| path.clone())
            .collect();
        if roots.is_empty()
            && let Some(here) = self.current_path()
        {
            roots.push(here.to_path_buf());
        }
        if let Some(tools) = &mut self.folder_tools
            && !tools.duplicates.scanned
        {
            tools.duplicates.roots = roots;
        }
        cx.notify();
    }

    /// Palette/menu › Folder treemap (Feature 11): the disk tab in
    /// treemap view. Nothing scans until Scan is pressed.
    pub(crate) fn open_treemap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("treemap")
        {
            return;
        }
        self.open_folder_tools(Mode::Disk, window, cx);
        let root = self
            .selected_paths()
            .into_iter()
            .find(|p| p.is_dir())
            .or_else(|| self.current_path().map(Path::to_path_buf));
        if let Some(tools) = &mut self.folder_tools {
            if tools.disk.root != root {
                tools.disk.stack = root.iter().cloned().collect();
                tools.disk.root = root;
                tools.disk.result = None;
                tools.disk.cache.clear();
                tools.disk.note = None;
            }
            tools.disk.treemap = true;
        }
        cx.notify();
    }

    /// Feature 10: apply the chosen keep rule to every duplicate
    /// group (preview only; deletion still needs its confirm step).
    fn apply_keep_rule(&mut self, cx: &mut Context<Self>) {
        if let Some(tools) = &mut self.folder_tools {
            let rule = tools.duplicates.keep_rule;
            let keep_folder = tools.duplicates.keep_folder.clone();
            for group in &mut tools.duplicates.groups {
                let files: Vec<(PathBuf, Option<SystemTime>)> = group
                    .files
                    .iter()
                    .map(|f| (f.path.clone(), f.modified))
                    .collect();
                let keep = arke_core::stage_d::keep_index(&files, rule, keep_folder.as_deref());
                for (ix, file) in group.files.iter_mut().enumerate() {
                    file.selected = ix != keep;
                }
            }
            tools.duplicates.confirming = false;
        }
        cx.notify();
    }

    fn close_folder_tools(&mut self, cx: &mut Context<Self>) {
        if let Some(tools) = &self.folder_tools
            && let Some(job) = &tools.job
        {
            job.cancel.store(true, Ordering::Relaxed);
            if let Some((_, progress)) = &job.op {
                progress.request_cancel();
                crate::op_queue::wake();
            }
        }
        self.folder_tools = None;
        cx.notify();
    }

    fn cancel_folder_tools(&mut self, cx: &mut Context<Self>) {
        if let Some(tools) = &self.folder_tools
            && let Some(job) = &tools.job
        {
            job.cancel.store(true, Ordering::Relaxed);
            if let Some((_, progress)) = &job.op {
                progress.request_cancel();
                crate::op_queue::wake();
            }
            cx.notify();
            return;
        }
        self.close_folder_tools(cx);
    }

    /// Starts a job: bumps the generation so stale messages are dropped.
    fn begin_job(&mut self, label: String) -> Option<(u64, Arc<AtomicBool>)> {
        let tools = self.folder_tools.as_mut()?;
        if let Some(job) = &tools.job {
            job.cancel.store(true, Ordering::Relaxed);
            if let Some((_, progress)) = &job.op {
                progress.request_cancel();
                crate::op_queue::wake();
            }
        }
        tools.generation += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        tools.job = Some(Job {
            label,
            done: 0,
            total: None,
            cancel: Arc::clone(&cancel),
            op: None,
        });
        Some((tools.generation, cancel))
    }

    #[expect(
        clippy::unused_self,
        reason = "called on the pane like the dialog's other steps"
    )]
    fn folder_tools_listen(&mut self, rx: flume::Receiver<Msg>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv_async().await {
                let live = this
                    .update(cx, |this, cx| this.folder_tools_msg(msg, cx))
                    .unwrap_or(false);
                if !live {
                    return;
                }
            }
        })
        .detach();
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the dialog section in the order it is drawn / one match over messages"
    )]
    fn folder_tools_msg(&mut self, msg: Msg, cx: &mut Context<Self>) -> bool {
        let mut scan_disk = false;
        let Some(tools) = &mut self.folder_tools else {
            return false;
        };
        match msg {
            Msg::Progress {
                generation,
                done,
                total,
            } => {
                if generation == tools.generation
                    && let Some(job) = &mut tools.job
                {
                    job.done = done;
                    if total.is_some() {
                        job.total = total;
                    }
                }
            }
            Msg::CompareDone {
                generation,
                rows,
                unreadable,
                cancelled,
            } => {
                if generation != tools.generation {
                    return true;
                }
                tools.job = None;
                tools.compare.rows = rows;
                tools.compare.compared = true;
                tools.compare.preview = None;
                tools.compare.note = if cancelled {
                    Some(t!("folder_tools.compare_cancelled").into_owned())
                } else if unreadable > 0 {
                    Some(t!("folder_tools.unreadable", count = unreadable).into_owned())
                } else {
                    None
                };
            }
            Msg::HashDone {
                generation,
                verdicts,
                cancelled,
            } => {
                if generation != tools.generation {
                    return true;
                }
                tools.job = None;
                for (rel, verdict) in verdicts {
                    if let Some(row) = tools.compare.rows.iter_mut().find(|r| r.rel == rel) {
                        row.hash_same = verdict;
                        if verdict == Some(false) && row.kind == Kind::Same {
                            row.kind = Kind::DiffContent;
                        }
                    }
                }
                tools.compare.preview = None;
                tools.compare.note =
                    cancelled.then(|| t!("folder_tools.hash_cancelled").into_owned());
            }
            Msg::SyncDone {
                generation,
                results,
                recycle,
                cancelled,
                failures,
                first_error,
            } => {
                if generation != tools.generation {
                    return true;
                }
                if let Some((id, _)) = tools.job.as_ref().and_then(|job| job.op.clone()) {
                    OpCenter::finish_external(cx, id, "op.sync", cancelled, failures, first_error);
                }
                tools.job = None;
                tools.compare.results = results;
                tools.compare.preview = None;
                tools.compare.confirm_delete = false;
                tools.compare.note = Some(if cancelled {
                    t!("folder_tools.sync_cancelled").into_owned()
                } else {
                    t!("folder_tools.sync_done").into_owned()
                });
                if !recycle.is_empty() {
                    // Extras go through the normal recycle path (with its
                    // own no-Recycle-Bin safeguards), never a raw delete.
                    let window_needed = recycle;
                    self.pending_sync_recycle = window_needed;
                }
            }
            Msg::DupDone {
                generation,
                groups,
                files,
                unreadable,
                cancelled,
            } => {
                if generation != tools.generation {
                    return true;
                }
                tools.job = None;
                tools.duplicates.groups = groups;
                tools.duplicates.scanned = true;
                tools.duplicates.confirming = false;
                tools.duplicates.note = Some(if cancelled {
                    t!("folder_tools.dup_cancelled").into_owned()
                } else if unreadable > 0 {
                    t!(
                        "folder_tools.dup_done_unreadable",
                        files = files,
                        count = unreadable
                    )
                    .into_owned()
                } else {
                    t!("folder_tools.dup_done", files = files).into_owned()
                });
            }
            Msg::DiskDone {
                generation,
                at,
                result,
                cancelled,
            } => {
                if generation != tools.generation {
                    return true;
                }
                tools.job = None;
                if !cancelled {
                    tools.disk.cache.entry(at).or_insert_with(|| result.clone());
                }
                tools.disk.result = Some(result);
                tools.disk.note = cancelled.then(|| t!("folder_tools.disk_cancelled").into_owned());
            }
            Msg::Picked { what, path } => {
                if let Some(path) = path {
                    match what {
                        PickWhat::CompareLeft => {
                            tools.compare.left = Some(path);
                            tools.compare.compared = false;
                        }
                        PickWhat::CompareRight => {
                            tools.compare.right = Some(path);
                            tools.compare.compared = false;
                        }
                        PickWhat::DupRoot => {
                            if !tools.duplicates.roots.contains(&path) {
                                tools.duplicates.roots.push(path);
                            }
                        }
                        PickWhat::DiskRoot => {
                            tools.disk.root = Some(path.clone());
                            tools.disk.stack = vec![path];
                            tools.disk.result = None;
                            tools.disk.cache.clear();
                            scan_disk = true;
                        }
                    }
                }
            }
        }
        if scan_disk {
            self.start_disk_scan(cx);
        }
        cx.notify();
        true
    }

    /// System folder dialog on a background thread, like the sidebar's.
    fn pick_folder_for(&mut self, what: PickWhat, window: &Window, cx: &mut Context<Self>) {
        let folder = self.current_path().map(Path::to_path_buf);
        let request = crate::shell::PickRequest {
            title: t!("folder_tools.pick_title").into_owned(),
            filter_name: String::new(),
            patterns: String::new(),
            folder,
            folders: true,
        };
        let shell = Arc::clone(&self.services.shell);
        let owner = Self::owner_from(window);
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("folder-tools-pick", move || {
            let path = shell.pick_file(&request, owner).ok().flatten();
            let _ = tx.send(Msg::Picked { what, path });
        });
        self.folder_tools_listen(rx, cx);
    }

    fn start_compare(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.folder_tools else {
            return;
        };
        let (Some(left), Some(right)) = (tools.compare.left.clone(), tools.compare.right.clone())
        else {
            return;
        };
        let recursive = tools.compare.recursive;
        let Some((generation, cancel)) = self.begin_job(t!("folder_tools.comparing").into_owned())
        else {
            return;
        };
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("folder-tools-compare", move || {
            let tx2 = tx.clone();
            let (l, lu, lc) = walk(&left, recursive, &cancel, &mut |done| {
                let _ = tx2.send(Msg::Progress {
                    generation,
                    done,
                    total: None,
                });
            });
            if lc {
                let _ = tx.send(Msg::CompareDone {
                    generation,
                    rows: compare_rows(l, Vec::new()),
                    unreadable: lu,
                    cancelled: true,
                });
                return;
            }
            let base = l.len();
            let tx2 = tx.clone();
            let (r, ru, rc) = walk(&right, recursive, &cancel, &mut |done| {
                let _ = tx2.send(Msg::Progress {
                    generation,
                    done: base + done,
                    total: None,
                });
            });
            let _ = tx.send(Msg::CompareDone {
                generation,
                rows: compare_rows(l, r),
                unreadable: lu + ru,
                cancelled: rc,
            });
        });
        self.folder_tools_listen(rx, cx);
        cx.notify();
    }

    /// Hash compare, only for same-size file pairs, only on this click.
    fn start_hash_compare(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.folder_tools else {
            return;
        };
        let (Some(left), Some(right)) = (tools.compare.left.clone(), tools.compare.right.clone())
        else {
            return;
        };
        let candidates: Vec<(PathBuf, u64, Option<SystemTime>, Option<SystemTime>)> = tools
            .compare
            .rows
            .iter()
            .filter_map(|row| {
                let (l, r) = (row.left.as_ref()?, row.right.as_ref()?);
                (!l.is_dir && !r.is_dir && l.size == r.size)
                    .then(|| (row.rel.clone(), l.size, l.modified, r.modified))
            })
            .collect();
        if candidates.is_empty() {
            if let Some(tools) = &mut self.folder_tools {
                tools.compare.note = Some(t!("folder_tools.hash_none").into_owned());
            }
            cx.notify();
            return;
        }
        let Some((generation, cancel)) = self.begin_job(t!("folder_tools.hashing").into_owned())
        else {
            return;
        };
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("folder-tools-hash", move || {
            let total = candidates.len();
            let mut verdicts = Vec::new();
            let mut cancelled = false;
            for (done, (rel, size, lm, rm)) in candidates.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let _ = tx.send(Msg::Progress {
                    generation,
                    done,
                    total: Some(total),
                });
                let lh = hash_cached(&left.join(&rel), size, lm, &cancel);
                let rh = hash_cached(&right.join(&rel), size, rm, &cancel);
                let verdict = match (lh, rh) {
                    (Ok(Some(a)), Ok(Some(b))) => Some(a == b),
                    (Ok(None), _) | (_, Ok(None)) => {
                        cancelled = true;
                        break;
                    }
                    _ => None,
                };
                verdicts.push((rel, verdict));
            }
            let _ = tx.send(Msg::HashDone {
                generation,
                verdicts,
                cancelled,
            });
        });
        self.folder_tools_listen(rx, cx);
        cx.notify();
    }

    fn preview_sync(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &mut self.folder_tools else {
            return;
        };
        let (Some(left), Some(right)) = (tools.compare.left.clone(), tools.compare.right.clone())
        else {
            return;
        };
        let c = &tools.compare;
        let plan = plan_sync(
            &c.rows,
            &left,
            &right,
            c.dir,
            c.include_missing,
            c.include_newer,
            c.include_diff,
            c.delete_extras && c.dir != SyncDir::Both,
        );
        tools.compare.preview = Some(plan);
        tools.compare.confirm_delete = false;
        tools.compare.results.clear();
        cx.notify();
    }

    #[expect(
        clippy::too_many_lines,
        reason = "plan, queue registration and the sync thread, in order"
    )]
    fn run_sync(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.folder_tools else {
            return;
        };
        let Some(plan) = tools.compare.preview.clone() else {
            return;
        };
        let has_recycle = plan
            .iter()
            .any(|a| matches!(a, SyncAction::RecycleExtra { .. }));
        if has_recycle && !tools.compare.confirm_delete {
            return;
        }
        // Modified times to preserve, by destination.
        let modified: HashMap<PathBuf, Option<SystemTime>> =
            tools
                .compare
                .rows
                .iter()
                .flat_map(|row| {
                    [
                        tools.compare.left.as_ref().map(|l| {
                            (l.join(&row.rel), row.left.as_ref().and_then(|i| i.modified))
                        }),
                        tools.compare.right.as_ref().map(|r| {
                            (
                                r.join(&row.rel),
                                row.right.as_ref().and_then(|i| i.modified),
                            )
                        }),
                    ]
                    .into_iter()
                    .flatten()
                })
                .collect();
        let Some((generation, cancel)) = self.begin_job(t!("folder_tools.syncing").into_owned())
        else {
            return;
        };
        // The sync runs as a job in the operations queue: it waits its
        // turn behind a large copy on the same drive, later jobs wait
        // for it, and the queue panel can pause/resume/cancel it.
        let subject = plan.first().map(|action| {
            let name = match action {
                SyncAction::Copy { rel, .. }
                | SyncAction::CreateDir { rel, .. }
                | SyncAction::RecycleExtra { rel, .. }
                | SyncAction::Conflict { rel } => rel.file_name().map_or_else(
                    || rel.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                ),
            };
            (name, plan.len())
        });
        let (op_id, progress) = OpCenter::begin(cx, "op.sync", subject);
        if let Some(job) = self
            .folder_tools
            .as_mut()
            .and_then(|tools| tools.job.as_mut())
        {
            job.op = Some((op_id, Arc::clone(&progress)));
        }
        let serialize = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .queue_same_drive;
        let shell = Arc::clone(&self.services.shell);
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("folder-tools-sync", move || {
            let total = plan.len();
            let total_bytes: u64 = plan
                .iter()
                .map(|action| match action {
                    SyncAction::Copy { size, .. } => *size,
                    _ => 0,
                })
                .sum();
            progress.bytes_total.store(total_bytes, Ordering::Relaxed);
            if total_bytes > 0 {
                progress.set_work_total(total_bytes, true);
            } else {
                progress.set_work_total(total as u64, false);
            }
            let paths: Vec<PathBuf> = plan
                .iter()
                .flat_map(|action| match action {
                    SyncAction::Copy { from, to, .. } => vec![from.clone(), to.clone()],
                    SyncAction::CreateDir { to, .. } => vec![to.clone()],
                    SyncAction::RecycleExtra { path, .. } => vec![path.clone()],
                    SyncAction::Conflict { .. } => Vec::new(),
                })
                .collect();
            let turn = crate::op_queue::enter_paths(
                &*shell,
                &paths,
                crate::op_queue::Load::Sized,
                serialize,
                &progress,
                || total_bytes <= crate::op_queue::SMALL_TRANSFER,
            );
            let mut results: Vec<(String, Result<(), String>)> = Vec::new();
            let mut recycle: Vec<PathBuf> = Vec::new();
            let mut cancelled = turn.is_none();
            let mut failures = 0usize;
            let mut first_error: Option<String> = None;
            if turn.is_some() {
                for (done, action) in plan.iter().enumerate() {
                    progress.wait_if_paused();
                    if cancel.load(Ordering::Relaxed) || progress.cancel.load(Ordering::Relaxed) {
                        cancelled = true;
                        break;
                    }
                    let _ = tx.send(Msg::Progress {
                        generation,
                        done,
                        total: Some(total),
                    });
                    let result = match action {
                        SyncAction::Copy { from, to, .. } => {
                            let m = modified.get(from).copied().flatten();
                            copy_file(from, to, m, &cancel, Some(&progress))
                        }
                        SyncAction::CreateDir { to, .. } => {
                            std::fs::create_dir_all(to).map_err(|e| e.to_string())
                        }
                        SyncAction::RecycleExtra { path, .. } => {
                            recycle.push(path.clone());
                            Ok(())
                        }
                        SyncAction::Conflict { .. } => {
                            Err(t!("folder_tools.sync_skipped").into_owned())
                        }
                    };
                    if let Err(error) = &result
                        && !matches!(action, SyncAction::Conflict { .. })
                        && !cancel.load(Ordering::Relaxed)
                        && !progress.cancel.load(Ordering::Relaxed)
                    {
                        failures += 1;
                        first_error.get_or_insert_with(|| error.clone());
                    }
                    results.push((action.describe(), result));
                    progress.done.store((done + 1) as u64, Ordering::Relaxed);
                    if total_bytes == 0 {
                        progress.add_work_done(1);
                    }
                }
            }
            if cancel.load(Ordering::Relaxed) || progress.cancel.load(Ordering::Relaxed) {
                cancelled = true;
            }
            if cancelled {
                // A cancelled sync recycles nothing.
                recycle.clear();
            }
            progress.clear_current();
            let _ = tx.send(Msg::SyncDone {
                generation,
                results,
                recycle,
                cancelled,
                failures,
                first_error,
            });
        });
        self.folder_tools_listen(rx, cx);
        cx.notify();
    }

    fn start_dup_scan(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.folder_tools else {
            return;
        };
        if tools.duplicates.roots.is_empty() {
            return;
        }
        let roots = tools.duplicates.roots.clone();
        let include_empty = tools.duplicates.include_empty;
        let Some((generation, cancel)) =
            self.begin_job(t!("folder_tools.dup_scanning").into_owned())
        else {
            return;
        };
        if let Some(tools) = &mut self.folder_tools {
            tools.duplicates.confirming = false;
        }
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("folder-tools-duplicates", move || {
            let mut files: Vec<(PathBuf, u64, Option<SystemTime>)> = Vec::new();
            let mut unreadable = 0usize;
            let mut cancelled = false;
            for root in &roots {
                let tx2 = tx.clone();
                let base = files.len();
                let (walked, u, c) = walk(root, true, &cancel, &mut |done| {
                    let _ = tx2.send(Msg::Progress {
                        generation,
                        done: base + done,
                        total: None,
                    });
                });
                unreadable += u;
                cancelled |= c;
                for w in walked {
                    if !w.info.is_dir && (include_empty || w.info.size > 0) {
                        files.push((root.join(&w.rel), w.info.size, w.info.modified));
                    }
                }
                if cancelled {
                    break;
                }
            }
            let count = files.len();
            // Overlapping roots can list a file twice; it is not its own duplicate.
            files.sort();
            files.dedup_by(|a, b| a.0 == b.0);
            let (groups, hash_cancelled) = if cancelled {
                (Vec::new(), false)
            } else {
                let tx2 = tx.clone();
                duplicate_groups(files, &cancel, &mut |done, total| {
                    let _ = tx2.send(Msg::Progress {
                        generation,
                        done,
                        total: Some(total),
                    });
                })
            };
            let _ = tx.send(Msg::DupDone {
                generation,
                groups,
                files: count,
                unreadable,
                cancelled: cancelled || hash_cancelled,
            });
        });
        self.folder_tools_listen(rx, cx);
        cx.notify();
    }

    /// Ticked duplicates to the Recycle Bin, after the confirm step.
    fn delete_duplicates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tools) = &mut self.folder_tools else {
            return;
        };
        if !tools.duplicates.confirming {
            tools.duplicates.confirming = true;
            cx.notify();
            return;
        }
        let paths: Vec<PathBuf> = tools
            .duplicates
            .groups
            .iter()
            .flat_map(|g| {
                g.files
                    .iter()
                    .filter(|f| f.selected)
                    .map(|f| f.path.clone())
            })
            .collect();
        // Never every copy of a group: the toggle guard prevents it, and
        // this re-checks before anything is sent to the bin.
        let all_selected = tools
            .duplicates
            .groups
            .iter()
            .any(|g| g.files.iter().all(|f| f.selected));
        if paths.is_empty() || all_selected {
            tools.duplicates.confirming = false;
            tools.duplicates.note = Some(t!("folder_tools.dup_keep_one").into_owned());
            cx.notify();
            return;
        }
        for group in &mut tools.duplicates.groups {
            group.files.retain(|f| !f.selected);
        }
        tools.duplicates.groups.retain(|g| g.files.len() > 1);
        tools.duplicates.confirming = false;
        tools.duplicates.note = Some(t!("folder_tools.dup_sent", count = paths.len()).into_owned());
        self.delete_paths(paths, true, None, window, cx);
        cx.notify();
    }

    fn start_disk_scan(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.folder_tools else {
            return;
        };
        let Some(at) = tools.disk.stack.last().cloned() else {
            return;
        };
        if let Some(cached) = tools.disk.cache.get(&at).cloned() {
            if let Some(tools) = &mut self.folder_tools {
                tools.disk.result = Some(cached);
                tools.disk.note = None;
            }
            cx.notify();
            return;
        }
        let Some((generation, cancel)) =
            self.begin_job(t!("folder_tools.disk_scanning").into_owned())
        else {
            return;
        };
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("folder-tools-disk", move || {
            let tx2 = tx.clone();
            let (result, cancelled) = disk_scan(&at, &cancel, &mut |done| {
                let _ = tx2.send(Msg::Progress {
                    generation,
                    done,
                    total: None,
                });
            });
            let _ = tx.send(Msg::DiskDone {
                generation,
                at,
                result,
                cancelled,
            });
        });
        self.folder_tools_listen(rx, cx);
        cx.notify();
    }

    fn disk_drill(&mut self, into: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(tools) = &mut self.folder_tools else {
            return;
        };
        match into {
            Some(path) => tools.disk.stack.push(path),
            None => {
                if tools.disk.stack.len() > 1 {
                    tools.disk.stack.pop();
                }
            }
        }
        tools.disk.result = None;
        self.start_disk_scan(cx);
    }

    /// The dialog's main button, per tab and phase.
    fn folder_tools_primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tools) = &self.folder_tools else {
            return;
        };
        if tools.job.is_some() {
            return;
        }
        match tools.mode {
            Mode::Compare => {
                if tools.compare.preview.is_some() {
                    self.run_sync(cx);
                } else if tools.compare.compared {
                    self.preview_sync(cx);
                } else {
                    self.start_compare(cx);
                }
            }
            Mode::Duplicates => self.delete_duplicates(window, cx),
            Mode::Disk => {
                if let Some(tools) = &mut self.folder_tools {
                    // Rescan means a fresh walk, not the cached result.
                    if let Some(at) = tools.disk.stack.last().cloned() {
                        tools.disk.cache.remove(&at);
                    }
                    tools.disk.result = None;
                }
                self.start_disk_scan(cx);
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the dialog section in the order it is drawn / one match over messages"
    )]
    pub(super) fn render_folder_tools(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let tools = self.folder_tools.as_ref()?;
        let viewport = window.viewport_size();
        let title = match tools.mode {
            Mode::Compare => t!("folder_tools.title_compare"),
            Mode::Duplicates => t!("folder_tools.title_duplicates"),
            Mode::Disk => t!("folder_tools.title_disk"),
        }
        .into_owned();
        let running = tools.job.is_some();
        let primary = match tools.mode {
            Mode::Compare => {
                if tools.compare.preview.is_some() {
                    t!("folder_tools.run_sync")
                } else if tools.compare.compared {
                    t!("folder_tools.preview_sync")
                } else {
                    t!("folder_tools.compare_now")
                }
            }
            Mode::Duplicates => {
                if tools.duplicates.confirming {
                    t!("folder_tools.dup_confirm_delete")
                } else {
                    t!("folder_tools.dup_delete")
                }
            }
            Mode::Disk => {
                if tools.disk.result.is_none() {
                    rust_i18n::t!("folder_tools.disk_scan")
                } else {
                    t!("folder_tools.disk_rescan")
                }
            }
        }
        .into_owned();
        let primary_disabled = running
            || match tools.mode {
                Mode::Compare => {
                    tools.compare.left.is_none()
                        || tools.compare.right.is_none()
                        || (tools.compare.preview.as_ref().is_some_and(|plan| {
                            plan.iter()
                                .all(|a| matches!(a, SyncAction::Conflict { .. }))
                                || (plan
                                    .iter()
                                    .any(|a| matches!(a, SyncAction::RecycleExtra { .. }))
                                    && !tools.compare.confirm_delete)
                        }))
                }
                Mode::Duplicates => !tools
                    .duplicates
                    .groups
                    .iter()
                    .any(|g| g.files.iter().any(|f| f.selected)),
                Mode::Disk => tools.disk.stack.is_empty(),
            };
        let dialog = Dialog::new("folder-tools", title)
            .width(DialogWidth::Form)
            .viewport(viewport)
            .key_context(CONTEXT)
            .focus_scope(&tools.focus)
            .on_action(cx.listener(|this, _: &FolderToolsCancel, _, cx| {
                this.cancel_folder_tools(cx);
            }))
            .on_dismiss(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.close_folder_tools(cx);
            }))
            .child(
                div()
                    .id("folder-tools-body")
                    .max_h(theme::scaled_px(620.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(theme::s_12())
                    .child(tabs_row(tools.mode, cx))
                    .children(tools.body(self, cx)),
            )
            .buttons(DialogButtons::new(
                Button::new(
                    "folder-tools-cancel",
                    if running {
                        t!("folder_tools.cancel_job").into_owned()
                    } else {
                        t!("folder_tools.close").into_owned()
                    },
                )
                .key_stop()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.cancel_folder_tools(cx);
                })),
                Button::new("folder-tools-primary", primary)
                    .variant(crate::components::ButtonVariant::Primary)
                    .disabled(primary_disabled)
                    .key_stop()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.folder_tools_primary(window, cx);
                    })),
            ));
        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(dialog))
                .with_priority(2)
                .into_any_element(),
        )
    }
}

fn tabs_row(mode: Mode, cx: &mut Context<Explorer>) -> gpui::AnyElement {
    let weak = cx.weak_entity();
    let tab = |label: String, value: Mode| {
        let weak = weak.clone();
        chip(label, mode == value, move |cx| {
            let _ = weak.update(cx, |this, cx| {
                if let Some(tools) = &mut this.folder_tools {
                    tools.mode = value;
                }
                cx.notify();
            });
        })
    };
    div()
        .flex()
        .flex_wrap()
        .gap(theme::s_4())
        .child(tab(
            t!("folder_tools.tab_compare").into_owned(),
            Mode::Compare,
        ))
        .child(tab(
            t!("folder_tools.tab_duplicates").into_owned(),
            Mode::Duplicates,
        ))
        .child(tab(t!("folder_tools.tab_disk").into_owned(), Mode::Disk))
        .into_any_element()
}

fn chip(text: String, on: bool, pick: impl Fn(&mut App) + 'static) -> gpui::AnyElement {
    use crate::a11y::A11yExt as _;
    let label = text.clone();
    div()
        .id(gpui::ElementId::Name(
            format!("folder-tools-chip-{text}").into(),
        ))
        .a11y_lazy(gpui::Role::RadioButton, move || label)
        .aria_toggled(crate::a11y::toggled(on))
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
        .text_size(theme::fs_13())
        .text_color(theme::text())
        .cursor_pointer()
        .hover(|s| s.bg(theme::wash_strong()))
        .child(text)
        .on_click(move |_: &ClickEvent, _, cx| pick(cx))
        .into_any_element()
}

fn note_line(text: String) -> gpui::AnyElement {
    div()
        .text_size(theme::fs_12())
        .text_color(theme::text_muted())
        .child(text)
        .into_any_element()
}

fn tools_checkbox(
    cx: &mut Context<Explorer>,
    id: &'static str,
    text: String,
    on: bool,
    set: impl Fn(&mut FolderTools, bool) + 'static,
) -> gpui::AnyElement {
    let this = cx.weak_entity();
    Checkbox::new(id, text, on)
        .key_stop()
        .on_toggle(move |want, _, cx| {
            let _ = this.update(cx, |this, cx| {
                if let Some(tools) = &mut this.folder_tools {
                    set(tools, want);
                }
                cx.notify();
            });
        })
        .into_any_element()
}

fn job_line(job: &Job, cx: &mut Context<Explorer>) -> gpui::AnyElement {
    let this = cx.weak_entity();
    let text = match job.total {
        Some(total) => format!("{} {}/{}", job.label, job.done, total),
        None => format!("{} {}", job.label, job.done),
    };
    let fraction = job
        .total
        .filter(|total| *total > 0)
        .map_or(0., |total| job.done as f32 / total as f32);
    div()
        .flex()
        .flex_col()
        .gap(theme::s_4())
        .child(
            div()
                .flex()
                .items_center()
                .gap(theme::s_8())
                .child(
                    div()
                        .flex_1()
                        .text_size(theme::fs_13())
                        .text_color(theme::text())
                        .child(text),
                )
                .child(
                    Button::new(
                        "folder-tools-job-cancel",
                        t!("folder_tools.cancel_job").into_owned(),
                    )
                    .key_stop()
                    .on_click(move |_: &ClickEvent, _, cx| {
                        let _ = this.update(cx, Explorer::cancel_folder_tools);
                    }),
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

fn list_box(id: &'static str, rows: Vec<gpui::AnyElement>) -> gpui::AnyElement {
    div()
        .id(id)
        .max_h(theme::scaled_px(300.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .rounded(theme::r_8())
        .border_1()
        .border_color(theme::line())
        .children(rows)
        .into_any_element()
}

fn more_line(total: usize) -> Option<gpui::AnyElement> {
    (total > MAX_ROWS)
        .then(|| note_line(t!("folder_tools.more_rows", count = total - MAX_ROWS).into_owned()))
}

impl FolderTools {
    fn body(&self, explorer: &Explorer, cx: &mut Context<Explorer>) -> Vec<gpui::AnyElement> {
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        if let Some(job) = &self.job {
            rows.push(job_line(job, cx));
        }
        match self.mode {
            Mode::Compare => self.compare_body(explorer, cx, &mut rows),
            Mode::Duplicates => self.duplicates_body(explorer, cx, &mut rows),
            Mode::Disk => self.disk_body(cx, &mut rows),
        }
        rows
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the dialog section in the order it is drawn / one match over messages"
    )]
    fn compare_body(
        &self,
        explorer: &Explorer,
        cx: &mut Context<Explorer>,
        rows: &mut Vec<gpui::AnyElement>,
    ) {
        let c = &self.compare;
        let weak = cx.weak_entity();
        let path_row = |title: String, path: &Option<PathBuf>, what: PickWhat| {
            let weak = weak.clone();
            div()
                .flex()
                .items_center()
                .gap(theme::s_8())
                .child(
                    div()
                        .w(theme::scaled_px(64.))
                        .flex_none()
                        .text_size(theme::fs_13())
                        .text_color(theme::text_muted())
                        .child(title.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::fs_13())
                        .text_color(theme::text())
                        .child(
                            path.as_ref()
                                .map_or_else(|| "—".to_owned(), |p| p.display().to_string()),
                        ),
                )
                .child(
                    Button::new(
                        gpui::ElementId::Name(format!("folder-tools-pick-{title}").into()),
                        t!("folder_tools.change").into_owned(),
                    )
                    .key_stop()
                    .on_click(move |_: &ClickEvent, window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.pick_folder_for(what, window, cx);
                        });
                    }),
                )
                .into_any_element()
        };
        rows.push(path_row(
            t!("folder_tools.left").into_owned(),
            &c.left,
            PickWhat::CompareLeft,
        ));
        rows.push(path_row(
            t!("folder_tools.right").into_owned(),
            &c.right,
            PickWhat::CompareRight,
        ));
        rows.push(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(theme::s_16())
                .child(tools_checkbox(
                    cx,
                    "folder-tools-recursive",
                    t!("folder_tools.recursive").into_owned(),
                    c.recursive,
                    |tools, want| {
                        tools.compare.recursive = want;
                        tools.compare.compared = false;
                        tools.compare.preview = None;
                    },
                ))
                .child({
                    let weak = cx.weak_entity();
                    Button::new(
                        "folder-tools-compare-now",
                        t!("folder_tools.compare_now").into_owned(),
                    )
                    .key_stop()
                    .disabled(c.left.is_none() || c.right.is_none() || self.job.is_some())
                    .on_click(move |_: &ClickEvent, _, cx| {
                        let _ = weak.update(cx, Explorer::start_compare);
                    })
                })
                .child({
                    let weak = cx.weak_entity();
                    Button::new(
                        "folder-tools-hash-now",
                        t!("folder_tools.hash_compare").into_owned(),
                    )
                    .key_stop()
                    .disabled(!c.compared || self.job.is_some())
                    .on_click(move |_: &ClickEvent, _, cx| {
                        let _ = weak.update(cx, Explorer::start_hash_compare);
                    })
                })
                .into_any_element(),
        );
        rows.push(note_line(t!("folder_tools.compare_note").into_owned()));
        if let Some(note) = &c.note {
            rows.push(note_line(note.clone()));
        }
        if c.compared {
            let count = |kind: Kind| c.rows.iter().filter(|r| r.kind == kind).count();
            rows.push(
                div()
                    .text_size(theme::fs_13())
                    .text_color(theme::text())
                    .child(
                        t!(
                            "folder_tools.compare_summary",
                            only_left = count(Kind::OnlyLeft),
                            only_right = count(Kind::OnlyRight),
                            newer = count(Kind::LeftNewer) + count(Kind::RightNewer),
                            diff = count(Kind::DiffSize)
                                + count(Kind::DiffContent)
                                + count(Kind::TypeConflict),
                            same = count(Kind::Same)
                        )
                        .into_owned(),
                    )
                    .into_any_element(),
            );
            // Filter chips.
            let weak = cx.weak_entity();
            let filter_chip = |text: String, value: CmpFilter| {
                let weak = weak.clone();
                chip(text, c.filter == value, move |cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if let Some(tools) = &mut this.folder_tools {
                            tools.compare.filter = value;
                        }
                        cx.notify();
                    });
                })
            };
            rows.push(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(theme::s_4())
                    .child(filter_chip(
                        t!("folder_tools.filter_diff").into_owned(),
                        CmpFilter::Differences,
                    ))
                    .child(filter_chip(
                        t!("folder_tools.filter_all").into_owned(),
                        CmpFilter::All,
                    ))
                    .child(filter_chip(
                        t!("folder_tools.only_left").into_owned(),
                        CmpFilter::OnlyLeft,
                    ))
                    .child(filter_chip(
                        t!("folder_tools.only_right").into_owned(),
                        CmpFilter::OnlyRight,
                    ))
                    .child(filter_chip(
                        t!("folder_tools.filter_newer").into_owned(),
                        CmpFilter::NewerOlder,
                    ))
                    .child(filter_chip(
                        t!("folder_tools.same").into_owned(),
                        CmpFilter::Same,
                    ))
                    .into_any_element(),
            );
            let shown: Vec<&CmpRow> = c.rows.iter().filter(|r| c.filter.shows(r.kind)).collect();
            let side = |info: &Option<Info>| match info {
                None => "—".to_owned(),
                Some(i) if i.is_dir => t!("folder_tools.folder").into_owned(),
                Some(i) => format!(
                    "{} · {}",
                    arke_core::format::format_size(i.size),
                    explorer.date_text(i.modified, true)
                ),
            };
            let list: Vec<gpui::AnyElement> = shown
                .iter()
                .take(MAX_ROWS)
                .map(|row| {
                    div()
                        .flex()
                        .items_center()
                        .gap(theme::s_8())
                        .px(theme::s_8())
                        .py(theme::s_4())
                        .text_size(theme::fs_13())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::text())
                                .child(row.rel.display().to_string()),
                        )
                        .child(
                            div()
                                .w(theme::scaled_px(170.))
                                .flex_none()
                                .truncate()
                                .text_color(theme::text_muted())
                                .child(side(&row.left)),
                        )
                        .child(
                            div()
                                .w(theme::scaled_px(170.))
                                .flex_none()
                                .truncate()
                                .text_color(theme::text_muted())
                                .child(side(&row.right)),
                        )
                        .child(
                            div()
                                .w(theme::scaled_px(110.))
                                .flex_none()
                                .text_color(if row.kind.is_diff() {
                                    theme::danger()
                                } else {
                                    theme::text_muted()
                                })
                                .child(match row.hash_same {
                                    Some(true) => format!(
                                        "{} · {}",
                                        row.kind.text(),
                                        t!("folder_tools.hash_same")
                                    ),
                                    Some(false) => format!(
                                        "{} · {}",
                                        row.kind.text(),
                                        t!("folder_tools.hash_diff")
                                    ),
                                    None => row.kind.text(),
                                }),
                        )
                        .into_any_element()
                })
                .collect();
            rows.push(list_box("folder-tools-compare-list", list));
            if let Some(more) = more_line(shown.len()) {
                rows.push(more);
            }
            self.sync_controls(cx, rows);
        }
        if !c.results.is_empty() {
            rows.push(label(t!("folder_tools.sync_report").into_owned()).into_any_element());
            let list: Vec<gpui::AnyElement> = c
                .results
                .iter()
                .take(MAX_ROWS)
                .map(|(what, result)| {
                    let (mark, detail) = match result {
                        Ok(()) => ("✓", what.clone()),
                        Err(e) => ("✗", format!("{what}: {e}")),
                    };
                    div()
                        .flex()
                        .gap(theme::s_8())
                        .px(theme::s_8())
                        .py(theme::s_4())
                        .text_size(theme::fs_13())
                        .child(div().flex_none().child(mark))
                        .child(div().min_w_0().truncate().child(detail))
                        .into_any_element()
                })
                .collect();
            rows.push(list_box("folder-tools-sync-results", list));
            if let Some(more) = more_line(c.results.len()) {
                rows.push(more);
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the dialog section in the order it is drawn / one match over messages"
    )]
    fn sync_controls(&self, cx: &mut Context<Explorer>, rows: &mut Vec<gpui::AnyElement>) {
        let c = &self.compare;
        rows.push(label(t!("folder_tools.sync_title").into_owned()).into_any_element());
        let weak = cx.weak_entity();
        let dir_chip = |text: String, value: SyncDir| {
            let weak = weak.clone();
            chip(text, c.dir == value, move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(tools) = &mut this.folder_tools {
                        tools.compare.dir = value;
                        tools.compare.preview = None;
                    }
                    cx.notify();
                });
            })
        };
        rows.push(
            div()
                .flex()
                .flex_wrap()
                .gap(theme::s_4())
                .child(dir_chip(
                    t!("folder_tools.dir_lr").into_owned(),
                    SyncDir::LeftToRight,
                ))
                .child(dir_chip(
                    t!("folder_tools.dir_rl").into_owned(),
                    SyncDir::RightToLeft,
                ))
                .child(dir_chip(
                    t!("folder_tools.dir_both").into_owned(),
                    SyncDir::Both,
                ))
                .into_any_element(),
        );
        rows.push(
            div()
                .flex()
                .flex_wrap()
                .gap(theme::s_16())
                .child(tools_checkbox(
                    cx,
                    "folder-tools-inc-missing",
                    t!("folder_tools.inc_missing").into_owned(),
                    c.include_missing,
                    |tools, want| {
                        tools.compare.include_missing = want;
                        tools.compare.preview = None;
                    },
                ))
                .child(tools_checkbox(
                    cx,
                    "folder-tools-inc-newer",
                    t!("folder_tools.inc_newer").into_owned(),
                    c.include_newer,
                    |tools, want| {
                        tools.compare.include_newer = want;
                        tools.compare.preview = None;
                    },
                ))
                .child(tools_checkbox(
                    cx,
                    "folder-tools-inc-diff",
                    t!("folder_tools.inc_diff").into_owned(),
                    c.include_diff,
                    |tools, want| {
                        tools.compare.include_diff = want;
                        tools.compare.preview = None;
                    },
                ))
                .into_any_element(),
        );
        if c.dir != SyncDir::Both {
            rows.push(tools_checkbox(
                cx,
                "folder-tools-delete-extras",
                t!("folder_tools.delete_extras").into_owned(),
                c.delete_extras,
                |tools, want| {
                    tools.compare.delete_extras = want;
                    tools.compare.preview = None;
                    tools.compare.confirm_delete = false;
                },
            ));
        } else {
            rows.push(note_line(t!("folder_tools.both_no_delete").into_owned()));
        }
        if let Some(plan) = &c.preview {
            let copies = plan
                .iter()
                .filter(|a| matches!(a, SyncAction::Copy { .. } | SyncAction::CreateDir { .. }))
                .count();
            let bytes: u64 = plan
                .iter()
                .map(|a| match a {
                    SyncAction::Copy { size, .. } => *size,
                    _ => 0,
                })
                .sum();
            let recycles = plan
                .iter()
                .filter(|a| matches!(a, SyncAction::RecycleExtra { .. }))
                .count();
            let conflicts = plan
                .iter()
                .filter(|a| matches!(a, SyncAction::Conflict { .. }))
                .count();
            rows.push(
                div()
                    .text_size(theme::fs_13())
                    .text_color(theme::text())
                    .child(
                        t!(
                            "folder_tools.preview_summary",
                            copies = copies,
                            size = arke_core::format::format_size(bytes),
                            recycles = recycles,
                            conflicts = conflicts
                        )
                        .into_owned(),
                    )
                    .into_any_element(),
            );
            let list: Vec<gpui::AnyElement> = plan
                .iter()
                .take(MAX_ROWS)
                .map(|action| {
                    div()
                        .px(theme::s_8())
                        .py(theme::s_4())
                        .text_size(theme::fs_13())
                        .text_color(match action {
                            SyncAction::Conflict { .. } | SyncAction::RecycleExtra { .. } => {
                                theme::danger()
                            }
                            _ => theme::text(),
                        })
                        .child(action.describe())
                        .into_any_element()
                })
                .collect();
            rows.push(list_box("folder-tools-sync-preview", list));
            if let Some(more) = more_line(plan.len()) {
                rows.push(more);
            }
            if recycles > 0 {
                rows.push(tools_checkbox(
                    cx,
                    "folder-tools-confirm-delete",
                    t!("folder_tools.confirm_delete", count = recycles).into_owned(),
                    c.confirm_delete,
                    |tools, want| tools.compare.confirm_delete = want,
                ));
            }
            rows.push(note_line(t!("folder_tools.run_sync_note").into_owned()));
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the dialog section in the order it is drawn / one match over messages"
    )]
    fn duplicates_body(
        &self,
        explorer: &Explorer,
        cx: &mut Context<Explorer>,
        rows: &mut Vec<gpui::AnyElement>,
    ) {
        let d = &self.duplicates;
        rows.push(label(t!("folder_tools.dup_roots").into_owned()).into_any_element());
        for (ix, root) in d.roots.iter().enumerate() {
            let weak = cx.weak_entity();
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::fs_13())
                            .text_color(theme::text())
                            .child(root.display().to_string()),
                    )
                    .child(
                        Button::new(
                            gpui::ElementId::Name(format!("folder-tools-root-x-{ix}").into()),
                            "×",
                        )
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                if let Some(tools) = &mut this.folder_tools
                                    && ix < tools.duplicates.roots.len()
                                {
                                    tools.duplicates.roots.remove(ix);
                                }
                                cx.notify();
                            });
                        }),
                    )
                    .into_any_element(),
            );
        }
        rows.push(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(theme::s_16())
                .child({
                    let weak = cx.weak_entity();
                    Button::new(
                        "folder-tools-add-root",
                        t!("folder_tools.add_folder").into_owned(),
                    )
                    .key_stop()
                    .on_click(move |_: &ClickEvent, window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.pick_folder_for(PickWhat::DupRoot, window, cx);
                        });
                    })
                })
                .child(tools_checkbox(
                    cx,
                    "folder-tools-include-empty",
                    t!("folder_tools.include_empty").into_owned(),
                    d.include_empty,
                    |tools, want| tools.duplicates.include_empty = want,
                ))
                .child({
                    let weak = cx.weak_entity();
                    Button::new(
                        "folder-tools-dup-scan",
                        t!("folder_tools.dup_scan").into_owned(),
                    )
                    .key_stop()
                    .disabled(d.roots.is_empty() || self.job.is_some())
                    .on_click(move |_: &ClickEvent, _, cx| {
                        let _ = weak.update(cx, Explorer::start_dup_scan);
                    })
                })
                .into_any_element(),
        );
        rows.push(note_line(t!("folder_tools.dup_note").into_owned()));
        // Feature 10: keep rules, only while the advanced switch is on.
        if crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("duplicate_finder_advanced")
        {
            use arke_core::stage_d::KeepRule;
            let weak = cx.weak_entity();
            let rule_chip = |text: &str, rule: KeepRule| {
                let weak = weak.clone();
                chip(text.to_owned(), d.keep_rule == rule, move |cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if let Some(tools) = &mut this.folder_tools {
                            tools.duplicates.keep_rule = rule;
                        }
                        cx.notify();
                    });
                })
            };
            rows.push(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(theme::s_4())
                    .child(note_line("Keep rule:".to_owned()))
                    .child(rule_chip("First copy", KeepRule::First))
                    .child(rule_chip("Newest", KeepRule::Newest))
                    .child(rule_chip("Oldest", KeepRule::Oldest))
                    .child(rule_chip("In folder", KeepRule::InFolder))
                    .child({
                        let weak = cx.weak_entity();
                        Button::new("folder-tools-apply-keep", "Apply to all groups".to_owned())
                            .key_stop()
                            .disabled(d.groups.is_empty())
                            .on_click(move |_: &ClickEvent, _, cx| {
                                let _ = weak.update(cx, Explorer::apply_keep_rule);
                            })
                    })
                    .into_any_element(),
            );
            if d.keep_rule == KeepRule::InFolder {
                let weak = cx.weak_entity();
                let mut folder_row = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(theme::s_4())
                    .child(note_line("Keep the copy in:".to_owned()));
                for root in &d.roots {
                    let weak = weak.clone();
                    let root = root.clone();
                    let on = d.keep_folder.as_ref() == Some(&root);
                    folder_row =
                        folder_row.child(chip(root.display().to_string(), on, move |cx| {
                            let root = root.clone();
                            let _ = weak.update(cx, |this, cx| {
                                if let Some(tools) = &mut this.folder_tools {
                                    tools.duplicates.keep_folder = Some(root);
                                }
                                cx.notify();
                            });
                        }));
                }
                rows.push(folder_row.into_any_element());
            }
        }
        if let Some(note) = &d.note {
            rows.push(note_line(note.clone()));
        }
        if d.scanned {
            let selected: Vec<&DupFile> = d
                .groups
                .iter()
                .flat_map(|g| g.files.iter().filter(|f| f.selected))
                .collect();
            let reclaim: u64 = d
                .groups
                .iter()
                .map(|g| g.size * g.files.iter().filter(|f| f.selected).count() as u64)
                .sum();
            rows.push(
                div()
                    .text_size(theme::fs_13())
                    .text_color(theme::text())
                    .child(
                        t!(
                            "folder_tools.dup_summary",
                            groups = d.groups.len(),
                            selected = selected.len(),
                            size = arke_core::format::format_size(reclaim)
                        )
                        .into_owned(),
                    )
                    .into_any_element(),
            );
            if d.confirming {
                rows.push(
                    div()
                        .px(theme::s_12())
                        .py(theme::s_8())
                        .rounded(theme::r_8())
                        .bg(theme::wash_strong())
                        .text_size(theme::fs_13())
                        .text_color(theme::danger())
                        .child(
                            t!(
                                "folder_tools.dup_confirm_text",
                                count = selected.len(),
                                size = arke_core::format::format_size(reclaim)
                            )
                            .into_owned(),
                        )
                        .into_any_element(),
                );
            }
            let mut list: Vec<gpui::AnyElement> = Vec::new();
            let mut shown = 0usize;
            for (gi, group) in d.groups.iter().enumerate() {
                if shown >= MAX_ROWS {
                    break;
                }
                list.push(
                    div()
                        .px(theme::s_8())
                        .py(theme::s_4())
                        .bg(theme::wash())
                        .text_size(theme::fs_13())
                        .text_color(theme::text())
                        .child(
                            t!(
                                "folder_tools.dup_group",
                                count = group.files.len(),
                                size = arke_core::format::format_size(group.size),
                                hash = &group.hash[..group.hash.len().min(12)]
                            )
                            .into_owned(),
                        )
                        .into_any_element(),
                );
                shown += 1;
                for (fi, file) in group.files.iter().enumerate() {
                    if shown >= MAX_ROWS {
                        break;
                    }
                    shown += 1;
                    let weak = cx.weak_entity();
                    let weak_keep = cx.weak_entity();
                    list.push(
                        div()
                            .flex()
                            .items_center()
                            .gap(theme::s_8())
                            .px(theme::s_8())
                            .py(theme::s_4())
                            .text_size(theme::fs_13())
                            .child(
                                div()
                                    .id(gpui::ElementId::Name(
                                        format!("folder-tools-dup-{gi}-{fi}").into(),
                                    ))
                                    .flex_none()
                                    .cursor_pointer()
                                    .text_color(theme::text())
                                    .child(if file.selected { "☑" } else { "☐" })
                                    .on_click(move |_: &ClickEvent, _, cx| {
                                        let _ = weak.update(cx, |this, cx| {
                                            if let Some(tools) = &mut this.folder_tools
                                                && let Some(group) =
                                                    tools.duplicates.groups.get_mut(gi)
                                            {
                                                // Keep-one guard: never tick the
                                                // last unticked copy.
                                                let unticked = group
                                                    .files
                                                    .iter()
                                                    .filter(|x| !x.selected)
                                                    .count();
                                                if let Some(f) = group.files.get_mut(fi)
                                                    && (f.selected || unticked > 1)
                                                {
                                                    f.selected = !f.selected;
                                                    tools.duplicates.confirming = false;
                                                }
                                            }
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if file.selected {
                                        theme::danger()
                                    } else {
                                        theme::text()
                                    })
                                    .child(file.path.display().to_string()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme::text_muted())
                                    .child(explorer.date_text(file.modified, true).to_string()),
                            )
                            .child(
                                Button::new(
                                    gpui::ElementId::Name(
                                        format!("folder-tools-keep-{gi}-{fi}").into(),
                                    ),
                                    t!("folder_tools.keep").into_owned(),
                                )
                                .key_stop()
                                .on_click(
                                    move |_: &ClickEvent, _, cx| {
                                        let _ = weak_keep.update(cx, |this, cx| {
                                            if let Some(tools) = &mut this.folder_tools
                                                && let Some(group) =
                                                    tools.duplicates.groups.get_mut(gi)
                                            {
                                                for (i, f) in group.files.iter_mut().enumerate() {
                                                    f.selected = i != fi;
                                                }
                                                tools.duplicates.confirming = false;
                                            }
                                            cx.notify();
                                        });
                                    },
                                ),
                            )
                            .into_any_element(),
                    );
                }
            }
            let total_rows: usize = d.groups.iter().map(|g| g.files.len() + 1).sum();
            rows.push(list_box("folder-tools-dup-list", list));
            if let Some(more) = more_line(total_rows) {
                rows.push(more);
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the dialog section in the order it is drawn / one match over messages"
    )]
    fn disk_body(&self, cx: &mut Context<Explorer>, rows: &mut Vec<gpui::AnyElement>) {
        let d = &self.disk;
        let crumbs = d
            .stack
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("  ›  ");
        rows.push(
            div()
                .flex()
                .items_center()
                .gap(theme::s_8())
                .child(
                    Button::new(
                        "folder-tools-disk-up",
                        t!("folder_tools.disk_up").into_owned(),
                    )
                    .key_stop()
                    .disabled(d.stack.len() <= 1 || self.job.is_some())
                    .on_click({
                        let weak = cx.weak_entity();
                        move |_: &ClickEvent, _, cx| {
                            let _ = weak.update(cx, |this, cx| this.disk_drill(None, cx));
                        }
                    }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::fs_13())
                        .text_color(theme::text())
                        .child(crumbs),
                )
                .child(
                    Button::new(
                        "folder-tools-disk-change",
                        t!("folder_tools.change").into_owned(),
                    )
                    .key_stop()
                    .on_click({
                        let weak = cx.weak_entity();
                        move |_: &ClickEvent, window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.pick_folder_for(PickWhat::DiskRoot, window, cx);
                            });
                        }
                    }),
                )
                .into_any_element(),
        );
        rows.push(note_line(t!("folder_tools.disk_note").into_owned()));
        if let Some(note) = &d.note {
            rows.push(note_line(note.clone()));
        }
        let Some(result) = &d.result else {
            if self.job.is_none() {
                rows.push(note_line(t!("folder_tools.disk_press_scan").into_owned()));
            }
            return;
        };
        rows.push(
            div()
                .text_size(theme::fs_13())
                .text_color(theme::text())
                .child(
                    t!(
                        "folder_tools.disk_summary",
                        size = arke_core::format::format_size(result.total),
                        files = result.files,
                        unreadable = result.unreadable
                    )
                    .into_owned(),
                )
                .into_any_element(),
        );
        let weak = cx.weak_entity();
        let view_chip = |text: String, treemap: bool| {
            let weak = weak.clone();
            chip(text, d.treemap == treemap, move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(tools) = &mut this.folder_tools {
                        tools.disk.treemap = treemap;
                    }
                    cx.notify();
                });
            })
        };
        let treemap_on = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("treemap");
        if treemap_on {
            rows.push(
                div()
                    .flex()
                    .gap(theme::s_4())
                    .child(view_chip(t!("folder_tools.disk_list").into_owned(), false))
                    .child(view_chip(
                        t!("folder_tools.disk_treemap").into_owned(),
                        true,
                    ))
                    .into_any_element(),
            );
        }
        if d.treemap && treemap_on {
            rows.push(treemap(result, cx));
        } else {
            let total = result.total.max(1) as f32;
            let list: Vec<gpui::AnyElement> = result
                .entries
                .iter()
                .take(MAX_ROWS)
                .enumerate()
                .map(|(ix, entry)| {
                    let weak = cx.weak_entity();
                    let path = entry.path.clone();
                    let is_dir = entry.is_dir;
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme::s_2())
                        .px(theme::s_8())
                        .py(theme::s_4())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme::s_8())
                                .text_size(theme::fs_13())
                                .child(
                                    div()
                                        .id(gpui::ElementId::Name(
                                            format!("folder-tools-disk-{ix}").into(),
                                        ))
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(theme::text())
                                        .when(is_dir, |d| d.cursor_pointer())
                                        .child(if is_dir {
                                            format!("{} ›", entry.name)
                                        } else {
                                            entry.name.clone()
                                        })
                                        .on_click(move |_: &ClickEvent, _, cx| {
                                            if is_dir {
                                                let path = path.clone();
                                                let _ = weak.update(cx, |this, cx| {
                                                    this.disk_drill(Some(path), cx);
                                                });
                                            }
                                        }),
                                )
                                .child(div().flex_none().text_color(theme::text_muted()).child(
                                    format!(
                                        "{} · {:.1}% · {}",
                                        arke_core::format::format_size(entry.size),
                                        entry.size as f32 * 100. / total,
                                        t!("folder_tools.files_count", count = entry.files)
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(theme::s_4())
                                .rounded(theme::R_FULL)
                                .bg(theme::wash())
                                .child(
                                    div()
                                        .w(relative((entry.size as f32 / total).clamp(0., 1.)))
                                        .h_full()
                                        .rounded(theme::R_FULL)
                                        .bg(theme::wash_strong()),
                                ),
                        )
                        .into_any_element()
                })
                .collect();
            rows.push(list_box("folder-tools-disk-list", list));
            if let Some(more) = more_line(result.entries.len()) {
                rows.push(more);
            }
        }
        if !result.largest.is_empty() {
            rows.push(label(t!("folder_tools.largest_files").into_owned()).into_any_element());
            let list: Vec<gpui::AnyElement> = result
                .largest
                .iter()
                .map(|(path, size)| {
                    div()
                        .flex()
                        .gap(theme::s_8())
                        .px(theme::s_8())
                        .py(theme::s_4())
                        .text_size(theme::fs_13())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::text())
                                .child(path.display().to_string()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_color(theme::text_muted())
                                .child(arke_core::format::format_size(*size)),
                        )
                        .into_any_element()
                })
                .collect();
            rows.push(list_box("folder-tools-largest", list));
        }
    }
}

/// Squarified treemap of the top entries: area ∝ size, click a folder
/// block to drill into it.
fn treemap(result: &DiskResult, cx: &mut Context<Explorer>) -> gpui::AnyElement {
    let items: Vec<&DiskEntry> = result
        .entries
        .iter()
        .filter(|e| e.size > 0)
        .take(40)
        .collect();
    let total: u64 = items.iter().map(|e| e.size).sum();
    if total == 0 {
        return note_line(t!("folder_tools.disk_empty").into_owned());
    }
    let mut rects: Vec<(f32, f32, f32, f32, usize)> = Vec::new();
    squarify(
        &items
            .iter()
            .map(|e| e.size as f32 / total as f32)
            .collect::<Vec<_>>(),
        0.,
        0.,
        1.,
        1.,
        0,
        &mut rects,
    );
    let palette = [
        gpui::rgb(0x4e79a7),
        gpui::rgb(0xf28e2b),
        gpui::rgb(0xe15759),
        gpui::rgb(0x76b7b2),
        gpui::rgb(0x59a14f),
        gpui::rgb(0xedc948),
        gpui::rgb(0xb07aa1),
        gpui::rgb(0xff9da7),
    ];
    div()
        .relative()
        .w_full()
        .h(theme::scaled_px(280.))
        .rounded(theme::r_8())
        .border_1()
        .border_color(theme::line())
        .overflow_hidden()
        .children(rects.into_iter().map(|(x, y, w, h, ix)| {
            let entry = items[ix];
            let weak = cx.weak_entity();
            let path = entry.path.clone();
            let is_dir = entry.is_dir;
            div()
                .id(gpui::ElementId::Name(
                    format!("folder-tools-tile-{ix}").into(),
                ))
                .absolute()
                .left(relative(x))
                .top(relative(y))
                .w(relative(w))
                .h(relative(h))
                .bg(palette[ix % palette.len()])
                .border_1()
                .border_color(theme::line())
                .overflow_hidden()
                .px(theme::s_4())
                .py(theme::s_2())
                .text_size(theme::fs_12())
                .text_color(gpui::rgb(0xffffff))
                .when(is_dir, |d| d.cursor_pointer())
                .child(format!(
                    "{} {}",
                    entry.name,
                    arke_core::format::format_size(entry.size)
                ))
                .on_click(move |_: &ClickEvent, _, cx| {
                    if is_dir {
                        let path = path.clone();
                        let _ = weak.update(cx, |this, cx| this.disk_drill(Some(path), cx));
                    }
                })
        }))
        .into_any_element()
}

/// Classic squarify: lay `areas` (fractions summing to w*h) into the
/// rectangle, keeping blocks as square as possible.
fn squarify(
    areas: &[f32],
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    start: usize,
    out: &mut Vec<(f32, f32, f32, f32, usize)>,
) {
    if areas.is_empty() || w <= 0. || h <= 0. {
        return;
    }
    if areas.len() == 1 {
        out.push((x, y, w, h, start));
        return;
    }
    // Grow the first row while it improves the worst aspect ratio.
    let side = w.min(h);
    let worst = |row: &[f32]| {
        let sum: f32 = row.iter().sum();
        let thickness = sum / side;
        row.iter()
            .map(|a| {
                let len = a / thickness;
                (thickness / len).max(len / thickness)
            })
            .fold(0f32, f32::max)
    };
    let mut row_len = 1;
    while row_len < areas.len() && worst(&areas[..=row_len]) <= worst(&areas[..row_len]) {
        row_len += 1;
    }
    let row = &areas[..row_len];
    let sum: f32 = row.iter().sum();
    if w >= h {
        let thickness = sum / h;
        let mut cy = y;
        for (i, a) in row.iter().enumerate() {
            let len = a / thickness;
            out.push((x, cy, thickness, len, start + i));
            cy += len;
        }
        squarify(
            &areas[row_len..],
            x + thickness,
            y,
            w - thickness,
            h,
            start + row_len,
            out,
        );
    } else {
        let thickness = sum / w;
        let mut cx = x;
        for (i, a) in row.iter().enumerate() {
            let len = a / thickness;
            out.push((cx, y, len, thickness, start + i));
            cx += len;
        }
        squarify(
            &areas[row_len..],
            x,
            y + thickness,
            w,
            h - thickness,
            start + row_len,
            out,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walked(rel: &str, size: u64, secs: u64, is_dir: bool) -> Walked {
        Walked {
            rel: PathBuf::from(rel),
            info: Info {
                size,
                modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
                is_dir,
            },
        }
    }

    #[test]
    fn compare_kinds_cover_the_diff_view() {
        let rows = compare_rows(
            vec![
                walked("only-left.txt", 1, 100, false),
                walked("same.txt", 5, 100, false),
                walked("newer.txt", 5, 200, false),
                walked("older.txt", 5, 100, false),
                walked("sized.txt", 5, 100, false),
                walked("clash", 0, 100, true),
                walked("Case.txt", 5, 100, false),
            ],
            vec![
                walked("only-right.txt", 1, 100, false),
                walked("same.txt", 5, 101, false), // within 2s tolerance
                walked("newer.txt", 5, 100, false),
                walked("older.txt", 5, 200, false),
                walked("sized.txt", 9, 100, false),
                walked("clash", 5, 100, false),
                walked("case.txt", 5, 100, false),
            ],
        );
        let kind = |rel: &str| {
            rows.iter()
                .find(|r| r.rel == Path::new(rel))
                .map(|r| r.kind)
        };
        assert_eq!(kind("only-left.txt"), Some(Kind::OnlyLeft));
        assert_eq!(kind("only-right.txt"), Some(Kind::OnlyRight));
        assert_eq!(kind("same.txt"), Some(Kind::Same));
        assert_eq!(kind("newer.txt"), Some(Kind::LeftNewer));
        assert_eq!(kind("older.txt"), Some(Kind::RightNewer));
        assert_eq!(kind("sized.txt"), Some(Kind::DiffSize));
        assert_eq!(kind("clash"), Some(Kind::TypeConflict));
        assert_eq!(kind("Case.txt"), Some(Kind::Same));
    }

    #[test]
    fn sync_plan_never_deletes_without_the_tick() {
        let rows = compare_rows(
            vec![
                walked("keep.txt", 1, 100, false),
                walked("newer.txt", 5, 200, false),
            ],
            vec![
                walked("extra.txt", 1, 100, false),
                walked("newer.txt", 5, 100, false),
            ],
        );
        let (l, r) = (Path::new("/l"), Path::new("/r"));
        let plan = plan_sync(&rows, l, r, SyncDir::LeftToRight, true, true, false, false);
        assert_eq!(plan.len(), 2); // copy missing + overwrite newer
        assert!(
            !plan
                .iter()
                .any(|a| matches!(a, SyncAction::RecycleExtra { .. }))
        );
        let plan = plan_sync(&rows, l, r, SyncDir::LeftToRight, true, true, false, true);
        assert_eq!(
            plan.iter()
                .filter(|a| matches!(a, SyncAction::RecycleExtra { .. }))
                .count(),
            1
        );
        // Both ways: missing copied both ways, newer wins, no deletes.
        let plan = plan_sync(&rows, l, r, SyncDir::Both, true, true, false, true);
        assert_eq!(plan.len(), 3);
        assert!(
            !plan
                .iter()
                .any(|a| matches!(a, SyncAction::RecycleExtra { .. }))
        );
    }

    #[test]
    fn duplicates_hash_only_same_size_and_keep_one() {
        let dir = std::env::temp_dir().join(format!("navix-dup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin"), b"same-content").unwrap();
        std::fs::write(dir.join("b.bin"), b"same-content").unwrap();
        std::fs::write(dir.join("c.bin"), b"diff-content").unwrap(); // same size, other hash
        std::fs::write(dir.join("d.bin"), b"x").unwrap(); // unique size
        let files: Vec<(PathBuf, u64, Option<SystemTime>)> = ["a.bin", "b.bin", "c.bin", "d.bin"]
            .iter()
            .map(|name| {
                let path = dir.join(name);
                let meta = std::fs::metadata(&path).unwrap();
                (path, meta.len(), meta.modified().ok())
            })
            .collect();
        let (groups, cancelled) = duplicate_groups(files, &AtomicBool::new(false), &mut |_, _| {});
        assert!(!cancelled);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].files.len(), 2);
        assert_eq!(groups[0].files.iter().filter(|f| f.selected).count(), 1);
        assert_eq!(groups[0].files.iter().filter(|f| !f.selected).count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_scan_totals_and_largest() {
        let dir = std::env::temp_dir().join(format!("navix-disk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("big.bin"), vec![0u8; 1000]).unwrap();
        std::fs::write(dir.join("sub").join("small.bin"), vec![0u8; 10]).unwrap();
        let (result, cancelled) = disk_scan(&dir, &AtomicBool::new(false), &mut |_| {});
        assert!(!cancelled);
        assert_eq!(result.total, 1010);
        assert_eq!(result.files, 2);
        assert_eq!(result.entries[0].name, "big.bin");
        assert_eq!(result.largest[0].1, 1000);
        let sub = result.entries.iter().find(|e| e.name == "sub").unwrap();
        assert!(sub.is_dir);
        assert_eq!(sub.size, 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn treemap_areas_fill_the_square() {
        let areas = vec![0.5, 0.25, 0.125, 0.125];
        let mut rects = Vec::new();
        squarify(&areas, 0., 0., 1., 1., 0, &mut rects);
        assert_eq!(rects.len(), 4);
        let covered: f32 = rects.iter().map(|(_, _, w, h, _)| w * h).sum();
        assert!((covered - 1.).abs() < 0.001);
        for (_, _, w, h, _) in &rects {
            assert!(*w > 0. && *h > 0.);
        }
    }

    #[test]
    fn copy_file_preserves_content_and_time() {
        let dir = std::env::temp_dir().join(format!("navix-copy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("from.txt");
        let to = dir.join("deep").join("to.txt");
        std::fs::write(&from, b"payload").unwrap();
        let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        copy_file(&from, &to, Some(when), &AtomicBool::new(false), None).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"payload");
        let got = std::fs::metadata(&to).unwrap().modified().unwrap();
        assert_eq!(got, when);
        // Overwrite path.
        std::fs::write(&from, b"new").unwrap();
        copy_file(&from, &to, None, &AtomicBool::new(false), None).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
