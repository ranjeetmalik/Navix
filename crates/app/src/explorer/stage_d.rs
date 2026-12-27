//! NAVIX Stage D tools (Features 12, 13, 16, 18): Smart rename by
//! content, Watch-folder rules, Clipboard snippets and Backup/sync
//! pairs, one dialog with four modes, from the context menu and the
//! command palette. (Features 10/11 enhance the folder-tools dialog;
//! Feature 17 enhances the LAN share dialog.)
//!
//! Speed rule: nothing scans, watches or copies in the background by
//! itself. Smart rename reads documents only from its Scan button,
//! backup diffs only from Preview, and both run with progress and
//! cancel. The two exceptions are exactly the ones the user switches
//! on: a watch rule that is explicitly enabled (and the Watch rules
//! feature on) is polled while enabled, and a backup pair with a
//! schedule set (and the Backup/sync feature on) runs when due.
//! Turning the feature or the rule/pair schedule off stops the
//! service thread; scheduled backups never delete extras, and manual
//! extras are deleted only from a preview the user confirmed.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use arke_core::stage_d::{
    BackupPair, MirrorAction, MirrorEntry, MirrorRow, Snippet, WatchLogEntry, WatchRule,
    doc_fields, mirror_plan, proposed_name, unique_name,
};
use gpui::{
    App, ClickEvent, Context, Entity, FocusHandle, KeyBinding, Window, actions, anchored, deferred,
    div, point, prelude::*, px, relative,
};

use super::{Explorer, spawn_thread};
use crate::components::{Button, Checkbox, Dialog, DialogButtons, DialogWidth};
use crate::net_dialog::{field, label};
use crate::text_input::TextInput;
use crate::theme;

actions!(stage_d, [StageDCancel]);

const CONTEXT: &str = "StageD";
const MAX_ROWS: usize = 300;
const MAX_DOC: u64 = 50 * 1024 * 1024;

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", StageDCancel, Some(CONTEXT))]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    SmartRename,
    WatchRules,
    Snippets,
    BackupSync,
}

impl Mode {
    fn title(self) -> &'static str {
        match self {
            Self::SmartRename => "Smart rename by content",
            Self::WatchRules => "Watch folder rules",
            Self::Snippets => "Clipboard snippets",
            Self::BackupSync => "Backup / sync pairs",
        }
    }
    fn feature(self) -> &'static str {
        match self {
            Self::SmartRename => "smart_rename",
            Self::WatchRules => "watch_rules",
            Self::Snippets => "clipboard_snippets",
            Self::BackupSync => "backup_sync",
        }
    }
}

/// Whether Smart rename is offered for `targets`: at least one
/// PDF/DOCX/XLSX file.
pub(super) fn offers_smart_rename(targets: &[(PathBuf, bool)]) -> bool {
    targets.iter().any(|(path, is_dir)| {
        !is_dir
            && matches!(
                path.extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .as_deref(),
                Some("pdf" | "docx" | "xlsx")
            )
    })
}

struct Job {
    label: String,
    done: usize,
    total: Option<usize>,
    cancel: Arc<AtomicBool>,
}

struct RenameRow {
    path: PathBuf,
    original: String,
    proposed: Entity<TextInput>,
    include: bool,
    note: String,
}

enum Msg {
    Progress {
        done: usize,
        total: Option<usize>,
    },
    RenameScanned(Vec<(PathBuf, String, String)>),
    RenameApplied {
        pairs: Vec<(PathBuf, PathBuf)>,
        results: Vec<String>,
        cancelled: bool,
    },
    WatchRan(String),
    BackupPreview {
        pair: BackupPair,
        rows: Vec<MirrorRow>,
        note: String,
    },
    BackupRan {
        pair: BackupPair,
        results: Vec<String>,
        extras: Vec<PathBuf>,
        cancelled: bool,
    },
}

/// The dialog's state, held by the pane while it is open.
pub(super) struct StageD {
    mode: Mode,
    targets: Vec<PathBuf>,
    focus: FocusHandle,
    job: Option<Job>,
    note: Option<String>,
    // Smart rename.
    rename_rows: Vec<RenameRow>,
    rename_scanned: bool,
    // Watch rules form.
    rule_folder: Entity<TextInput>,
    rule_dest: Entity<TextInput>,
    rule_ext: Entity<TextInput>,
    rule_contains: Entity<TextInput>,
    rule_min_age: Entity<TextInput>,
    rule_max_age: Entity<TextInput>,
    // Snippets.
    snippet_search: Entity<TextInput>,
    snippet_name: Entity<TextInput>,
    snippet_text: Entity<TextInput>,
    // Backup form + preview.
    pair_source: Entity<TextInput>,
    pair_dest: Entity<TextInput>,
    pair_schedule: Entity<TextInput>,
    preview_pair: Option<BackupPair>,
    preview_rows: Vec<MirrorRow>,
    delete_extras: bool,
    confirm_delete: bool,
    results: Vec<String>,
}

fn feature_on(cx: &mut App, id: &str) -> bool {
    crate::settings::SettingsStore::global(cx)
        .read(cx)
        .settings
        .feature(id)
}

fn update_settings(cx: &mut App, change: impl FnOnce(&mut crate::settings::Settings)) {
    crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
        store.update(change, cx);
    });
}

fn input_text(input: &Entity<TextInput>, cx: &App) -> String {
    input.read(cx).text().trim().to_owned()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Explorer {
    pub(crate) fn open_smart_rename(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_stage_d(Mode::SmartRename, targets, window, cx);
    }

    pub(crate) fn open_watch_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.current_path().map(|p| vec![(p.to_path_buf(), true)]);
        self.open_stage_d(
            Mode::WatchRules,
            targets.as_deref().unwrap_or(&[]),
            window,
            cx,
        );
    }

    pub(crate) fn open_snippets(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_stage_d(Mode::Snippets, targets, window, cx);
    }

    pub(crate) fn open_backup_sync(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_stage_d(Mode::BackupSync, targets, window, cx);
    }

    /// Palette entry: selection, else the current folder.
    pub(crate) fn open_stage_d_from_palette(
        &mut self,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut targets: Vec<(PathBuf, bool)> = self
            .selected_paths()
            .into_iter()
            .map(|path| {
                let is_dir = path.is_dir();
                (path, is_dir)
            })
            .collect();
        if targets.is_empty()
            && let Some(here) = self.current_path()
        {
            targets.push((here.to_path_buf(), true));
        }
        self.open_stage_d(mode, &targets, window, cx);
    }

    fn open_stage_d(
        &mut self,
        mode: Mode,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !feature_on(cx, mode.feature()) {
            return;
        }
        refresh_services(cx);
        let here = self
            .current_path()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let first_dir = targets
            .iter()
            .find(|(_, is_dir)| *is_dir)
            .map(|(p, _)| p.display().to_string())
            .unwrap_or_else(|| here.clone());
        let make = |placeholder: &str, text: &str, cx: &mut Context<Self>| {
            let text = text.to_owned();
            cx.new(|cx| {
                let mut input = TextInput::new(placeholder.to_owned(), cx).key_stop();
                if !text.is_empty() {
                    input.set_text(text, cx);
                }
                input
            })
        };
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.stage_d = Some(StageD {
            mode,
            targets: targets.iter().map(|(p, _)| p.clone()).collect(),
            focus,
            job: None,
            note: None,
            rename_rows: Vec::new(),
            rename_scanned: false,
            rule_folder: make("Folder to watch (top level)", &first_dir, cx),
            rule_dest: make("Destination folder", "", cx),
            rule_ext: make("Extensions, e.g. pdf, docx (blank = any)", "", cx),
            rule_contains: make("Name contains (blank = any)", "", cx),
            rule_min_age: make("Min age days (blank = any)", "", cx),
            rule_max_age: make("Max age days (blank = any)", "", cx),
            snippet_search: make("Search snippets", "", cx),
            snippet_name: make("Snippet name", "", cx),
            snippet_text: make("Snippet text", "", cx),
            pair_source: make("Source folder", &first_dir, cx),
            pair_dest: make("Destination folder", "", cx),
            pair_schedule: make("Schedule minutes (0 = manual only)", "0", cx),
            preview_pair: None,
            preview_rows: Vec::new(),
            delete_extras: false,
            confirm_delete: false,
            results: Vec::new(),
        });
        cx.notify();
    }

    fn close_stage_d(&mut self, cx: &mut Context<Self>) {
        if let Some(tools) = &self.stage_d
            && let Some(job) = &tools.job
        {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.stage_d = None;
        cx.notify();
    }

    fn cancel_stage_d(&mut self, cx: &mut Context<Self>) {
        if let Some(tools) = &self.stage_d
            && let Some(job) = &tools.job
        {
            job.cancel.store(true, Ordering::Relaxed);
            cx.notify();
            return;
        }
        self.close_stage_d(cx);
    }

    fn stage_d_listen(&mut self, rx: flume::Receiver<Msg>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv_async().await {
                let live = this
                    .update(cx, |this, cx| this.stage_d_msg(msg, cx))
                    .unwrap_or(false);
                if !live {
                    return;
                }
            }
        })
        .detach();
    }

    fn stage_d_msg(&mut self, msg: Msg, cx: &mut Context<Self>) -> bool {
        if self.stage_d.is_none() {
            return false;
        }
        match msg {
            Msg::Progress { done, total } => {
                if let Some(job) = self.stage_d.as_mut().and_then(|t| t.job.as_mut()) {
                    job.done = done;
                    if total.is_some() {
                        job.total = total;
                    }
                }
            }
            Msg::RenameScanned(rows) => {
                let built: Vec<RenameRow> = rows
                    .into_iter()
                    .map(|(path, proposed, note)| {
                        let original = path
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        let include = proposed != original;
                        let input = cx.new(|cx| {
                            let mut input = TextInput::new("New name".to_owned(), cx).key_stop();
                            input.set_text(proposed, cx);
                            input
                        });
                        RenameRow {
                            path,
                            original,
                            proposed: input,
                            include,
                            note,
                        }
                    })
                    .collect();
                if let Some(tools) = &mut self.stage_d {
                    tools.job = None;
                    tools.rename_rows = built;
                    tools.rename_scanned = true;
                    tools.note = Some(
                        "Preview: edit any proposed name, untick to skip. \
                         Existing names are never overwritten."
                            .into(),
                    );
                }
            }
            Msg::RenameApplied {
                pairs,
                results,
                cancelled,
            } => {
                if !pairs.is_empty() {
                    let undo = crate::shell::Undo::PutBack(
                        pairs
                            .iter()
                            .map(|(from, to)| crate::shell::PutBack {
                                now: to.display().to_string(),
                                parent: from.parent().map(Path::to_path_buf).unwrap_or_default(),
                                name: from
                                    .file_name()
                                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                            })
                            .collect(),
                    );
                    super::ops::UndoHistory::push(cx, "op.rename", undo, None, true);
                }
                if let Some(tools) = &mut self.stage_d {
                    tools.job = None;
                    tools.results = results;
                    tools.note = Some(if cancelled {
                        "Smart rename cancelled; landed renames can be undone below or with Ctrl+Z."
                            .into()
                    } else {
                        "Smart rename done. Undo below or with Ctrl+Z.".into()
                    });
                    tools.rename_scanned = false;
                    tools.rename_rows.clear();
                }
            }
            Msg::WatchRan(note) => {
                if let Some(tools) = &mut self.stage_d {
                    tools.job = None;
                    tools.note = Some(note);
                }
            }
            Msg::BackupPreview { pair, rows, note } => {
                if let Some(tools) = &mut self.stage_d {
                    tools.job = None;
                    tools.preview_pair = Some(pair);
                    tools.preview_rows = rows;
                    tools.delete_extras = false;
                    tools.confirm_delete = false;
                    tools.results.clear();
                    tools.note = Some(note);
                }
            }
            Msg::BackupRan {
                pair,
                results,
                extras,
                cancelled,
            } => {
                if !extras.is_empty() {
                    // Confirmed extras go through the normal recycle path.
                    self.pending_sync_recycle = extras;
                }
                let ran_at = now_secs();
                update_settings(cx, |s| {
                    if let Some(saved) = s
                        .navix_backup_pairs
                        .iter_mut()
                        .find(|p| p.source == pair.source && p.destination == pair.destination)
                    {
                        saved.last_run = ran_at;
                    }
                });
                if let Some(tools) = &mut self.stage_d {
                    tools.job = None;
                    tools.results = results;
                    tools.preview_rows.clear();
                    tools.preview_pair = None;
                    tools.note = Some(if cancelled {
                        "Backup/sync cancelled; copied files are complete, extras were not deleted."
                            .into()
                    } else {
                        "Backup/sync done.".into()
                    });
                }
                refresh_services(cx);
            }
        }
        cx.notify();
        true
    }

    fn begin_stage_d_job(&mut self, label: &str) -> Option<Arc<AtomicBool>> {
        let tools = self.stage_d.as_mut()?;
        if let Some(job) = &tools.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        tools.job = Some(Job {
            label: label.to_owned(),
            done: 0,
            total: None,
            cancel: Arc::clone(&cancel),
        });
        Some(cancel)
    }

    // ---------- Feature 12: smart rename ----------

    fn scan_smart_rename(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.stage_d else { return };
        let targets: Vec<PathBuf> = tools
            .targets
            .iter()
            .filter(|p| p.is_file())
            .cloned()
            .collect();
        if targets.is_empty() {
            if let Some(tools) = &mut self.stage_d {
                tools.note = Some("Select PDF, DOCX or XLSX files first.".into());
            }
            cx.notify();
            return;
        }
        let Some(cancel) = self.begin_stage_d_job("Reading documents") else {
            return;
        };
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("stage-d-smart-rename-scan", move || {
            let total = targets.len();
            let mut taken: HashMap<PathBuf, HashSet<String>> = HashMap::new();
            let mut rows: Vec<(PathBuf, String, String)> = Vec::new();
            for (done, path) in targets.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let _ = tx.send(Msg::Progress {
                    done,
                    total: Some(total),
                });
                let name = path
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let ext = path
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if !matches!(ext.as_str(), "pdf" | "docx" | "xlsx") {
                    rows.push((path, name, "skipped: only PDF/DOCX/XLSX".into()));
                    continue;
                }
                let read = std::fs::metadata(&path)
                    .ok()
                    .filter(|m| m.len() <= MAX_DOC)
                    .and_then(|_| std::fs::read(&path).ok());
                let Some(bytes) = read else {
                    rows.push((path, name, "skipped: unreadable or over 50 MB".into()));
                    continue;
                };
                let text = match arke_core::doctools::extract::extract(&name, &bytes, &cancel) {
                    Ok(extracted) => extracted.text,
                    Err(why) => {
                        rows.push((path, name, format!("skipped: {why}")));
                        continue;
                    }
                };
                let fields = doc_fields(&text.chars().take(20_000).collect::<String>());
                let found = [
                    fields.date.as_deref().map(|d| format!("date {d}")),
                    fields.party.as_deref().map(|p| format!("party {p}")),
                    fields.title.as_deref().map(|t| format!("title {t}")),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
                let Some(proposed) = proposed_name(&name, &fields) else {
                    rows.push((path, name, "nothing found; name kept".into()));
                    continue;
                };
                let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
                let names = taken.entry(parent.clone()).or_insert_with(|| {
                    std::fs::read_dir(&parent)
                        .map(|entries| {
                            entries
                                .flatten()
                                .map(|e| e.file_name().to_string_lossy().to_lowercase())
                                .collect()
                        })
                        .unwrap_or_default()
                });
                // The file's own name is free for itself.
                names.remove(&name.to_lowercase());
                let proposed = unique_name(&proposed, names);
                names.insert(proposed.to_lowercase());
                rows.push((path, proposed, found));
            }
            let _ = tx.send(Msg::Progress {
                done: total,
                total: Some(total),
            });
            let _ = tx.send(Msg::RenameScanned(rows));
        });
        self.stage_d_listen(rx, cx);
        cx.notify();
    }

    fn apply_smart_rename(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.stage_d else { return };
        let plan: Vec<(PathBuf, String)> = tools
            .rename_rows
            .iter()
            .filter(|row| row.include)
            .map(|row| (row.path.clone(), input_text(&row.proposed, cx)))
            .collect();
        if plan.is_empty() {
            return;
        }
        let Some(cancel) = self.begin_stage_d_job("Renaming") else {
            return;
        };
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("stage-d-smart-rename-apply", move || {
            let total = plan.len();
            let mut pairs: Vec<(PathBuf, PathBuf)> = Vec::new();
            let mut results: Vec<String> = Vec::new();
            let mut cancelled = false;
            for (done, (from, new_name)) in plan.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let _ = tx.send(Msg::Progress {
                    done,
                    total: Some(total),
                });
                let old_name = from
                    .file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                if new_name.is_empty() || new_name.contains(['\\', '/']) || new_name == old_name {
                    results.push(format!("{old_name}: skipped (name unchanged or invalid)"));
                    continue;
                }
                let Some(parent) = from.parent() else {
                    continue;
                };
                let to = parent.join(&new_name);
                // Never overwrite: a name taken since the preview is
                // skipped and reported, not replaced.
                if to.exists() {
                    results.push(format!("{old_name}: skipped, {new_name} already exists"));
                    continue;
                }
                match std::fs::rename(&from, &to) {
                    Ok(()) => {
                        results.push(format!("{old_name} → {new_name}"));
                        pairs.push((from, to));
                    }
                    Err(why) => results.push(format!("{old_name}: failed ({why})")),
                }
            }
            write_rename_undo(&pairs);
            let _ = tx.send(Msg::RenameApplied {
                pairs,
                results,
                cancelled,
            });
        });
        self.stage_d_listen(rx, cx);
        cx.notify();
    }

    fn undo_smart_rename(&mut self, cx: &mut Context<Self>) {
        let pairs = read_rename_undo();
        if pairs.is_empty() {
            if let Some(tools) = &mut self.stage_d {
                tools.note = Some("No smart-rename batch to undo.".into());
            }
            cx.notify();
            return;
        }
        let mut restored = 0usize;
        let mut left: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (from, to) in pairs {
            if to.exists() && !from.exists() && std::fs::rename(&to, &from).is_ok() {
                restored += 1;
            } else {
                left.push((from, to));
            }
        }
        write_rename_undo(&left);
        if let Some(tools) = &mut self.stage_d {
            tools.note = Some(format!(
                "Smart rename undo: {restored} restored, {} could not be (name taken or file moved).",
                left.len()
            ));
        }
        cx.notify();
    }

    // ---------- Feature 13: watch rules ----------

    fn add_watch_rule(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.stage_d else { return };
        let folder = PathBuf::from(input_text(&tools.rule_folder, cx));
        let destination = PathBuf::from(input_text(&tools.rule_dest, cx));
        let parse_days =
            |input: &Entity<TextInput>| input_text(input, cx).parse::<u32>().unwrap_or(0);
        let rule = WatchRule {
            name: folder.file_name().map_or_else(
                || folder.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            ),
            extensions: input_text(&tools.rule_ext, cx),
            name_contains: input_text(&tools.rule_contains, cx),
            min_age_days: parse_days(&tools.rule_min_age),
            max_age_days: parse_days(&tools.rule_max_age),
            folder,
            destination,
            // Explicitly enabled only: a new rule starts off.
            enabled: false,
        };
        let problem = if !rule.folder.is_dir() {
            Some("Watch folder does not exist.")
        } else if !rule.destination.is_dir() {
            Some("Destination folder does not exist.")
        } else if rule.folder == rule.destination {
            Some("Destination must differ from the watched folder.")
        } else {
            None
        };
        if let Some(problem) = problem {
            if let Some(tools) = &mut self.stage_d {
                tools.note = Some(problem.into());
            }
            cx.notify();
            return;
        }
        update_settings(cx, |s| s.navix_watch_rules.push(rule));
        if let Some(tools) = &mut self.stage_d {
            tools.note =
                Some("Rule added, switched OFF. Enable it to start watching that folder.".into());
        }
        refresh_services(cx);
        cx.notify();
    }

    fn run_watch_now(&mut self, cx: &mut Context<Self>) {
        let rules: Vec<WatchRule> = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_watch_rules
            .iter()
            .cloned()
            .filter(|r| r.enabled)
            .collect();
        if rules.is_empty() {
            if let Some(tools) = &mut self.stage_d {
                tools.note = Some("No enabled watch rule to run.".into());
            }
            cx.notify();
            return;
        }
        let Some(cancel) = self.begin_stage_d_job("Running watch rules") else {
            return;
        };
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("stage-d-watch-run", move || {
            let mut moved = 0usize;
            let mut failed = 0usize;
            for rule in &rules {
                let (m, f) = apply_watch_rule(rule, &cancel, None);
                moved += m;
                failed += f;
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
            }
            let _ = tx.send(Msg::WatchRan(format!(
                "Watch rules ran: {moved} file(s) moved, {failed} failed. See the log below."
            )));
        });
        self.stage_d_listen(rx, cx);
        cx.notify();
    }

    // ---------- Feature 18: backup/sync ----------

    fn add_backup_pair(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.stage_d else { return };
        let source = PathBuf::from(input_text(&tools.pair_source, cx));
        let destination = PathBuf::from(input_text(&tools.pair_dest, cx));
        let schedule = input_text(&tools.pair_schedule, cx)
            .parse::<u32>()
            .unwrap_or(0);
        let problem = if !source.is_dir() {
            Some("Source folder does not exist.")
        } else if source == destination {
            Some("Destination must differ from the source.")
        } else if destination.starts_with(&source) || source.starts_with(&destination) {
            Some("Source and destination must not contain each other.")
        } else {
            None
        };
        if let Some(problem) = problem {
            if let Some(tools) = &mut self.stage_d {
                tools.note = Some(problem.into());
            }
            cx.notify();
            return;
        }
        let pair = BackupPair {
            name: source.file_name().map_or_else(
                || source.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            ),
            source,
            destination,
            schedule_minutes: schedule,
            last_run: 0,
        };
        update_settings(cx, |s| {
            s.navix_backup_pairs
                .retain(|p| !(p.source == pair.source && p.destination == pair.destination));
            s.navix_backup_pairs.push(pair);
        });
        if let Some(tools) = &mut self.stage_d {
            tools.note = Some(if schedule > 0 {
                format!(
                    "Pair saved with a {schedule}-minute schedule. Scheduled runs copy/update only, never delete."
                )
            } else {
                "Pair saved (manual only). Preview it to see the diff.".into()
            });
        }
        refresh_services(cx);
        cx.notify();
    }

    fn preview_backup(&mut self, pair: BackupPair, cx: &mut Context<Self>) {
        let Some(cancel) = self.begin_stage_d_job("Scanning folders") else {
            return;
        };
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("stage-d-backup-preview", move || {
            let tx2 = tx.clone();
            let mut progress = |done: usize| {
                let _ = tx2.send(Msg::Progress { done, total: None });
            };
            let (source, source_bad) = scan_mirror(&pair.source, &cancel, &mut progress);
            let (destination, dest_bad) = scan_mirror(&pair.destination, &cancel, &mut progress);
            let rows = mirror_plan(&source, &destination);
            let count = |action: MirrorAction| rows.iter().filter(|r| r.action == action).count();
            let note = format!(
                "Preview (size + modified time, contents not hashed): {} to copy, {} to update, {} extra in destination, {} same.{}",
                count(MirrorAction::Copy),
                count(MirrorAction::Update),
                count(MirrorAction::Extra),
                count(MirrorAction::Same),
                if source_bad + dest_bad > 0 {
                    format!(" {} folder(s) unreadable.", source_bad + dest_bad)
                } else {
                    String::new()
                }
            );
            let _ = tx.send(Msg::BackupPreview { pair, rows, note });
        });
        self.stage_d_listen(rx, cx);
        cx.notify();
    }

    fn run_backup(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.stage_d else { return };
        let Some(pair) = tools.preview_pair.clone() else {
            return;
        };
        let rows = tools.preview_rows.clone();
        let delete_extras = tools.delete_extras && tools.confirm_delete;
        let Some(cancel) = self.begin_stage_d_job("Backing up") else {
            return;
        };
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("stage-d-backup-run", move || {
            let work: Vec<&MirrorRow> = rows
                .iter()
                .filter(|r| matches!(r.action, MirrorAction::Copy | MirrorAction::Update))
                .collect();
            let total = work.len();
            let mut results: Vec<String> = Vec::new();
            let mut cancelled = false;
            for (done, row) in work.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                let _ = tx.send(Msg::Progress {
                    done,
                    total: Some(total),
                });
                let from = pair.source.join(&row.rel);
                let to = pair.destination.join(&row.rel);
                match copy_atomic(&from, &to, &cancel) {
                    Ok(()) => results.push(format!(
                        "{} {}",
                        if row.action == MirrorAction::Copy {
                            "copied"
                        } else {
                            "updated"
                        },
                        row.rel.display()
                    )),
                    Err(why) => {
                        if cancel.load(Ordering::Relaxed) {
                            cancelled = true;
                            break;
                        }
                        results.push(format!("{}: failed ({why})", row.rel.display()));
                    }
                }
            }
            // Extras are deleted only from this confirmed preview, and
            // only when the run itself was not cancelled.
            let extras: Vec<PathBuf> = if delete_extras && !cancelled {
                rows.iter()
                    .filter(|r| r.action == MirrorAction::Extra)
                    .map(|r| pair.destination.join(&r.rel))
                    .collect()
            } else {
                Vec::new()
            };
            if !extras.is_empty() {
                results.push(format!(
                    "{} extra file(s) sent to the Recycle Bin",
                    extras.len()
                ));
            }
            let _ = tx.send(Msg::BackupRan {
                pair,
                results,
                extras,
                cancelled,
            });
        });
        self.stage_d_listen(rx, cx);
        cx.notify();
    }

    fn stage_d_primary(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &self.stage_d else { return };
        if tools.job.is_some() {
            return;
        }
        match tools.mode {
            Mode::SmartRename => {
                if tools.rename_scanned {
                    self.apply_smart_rename(cx);
                } else {
                    self.scan_smart_rename(cx);
                }
            }
            Mode::WatchRules => self.run_watch_now(cx),
            Mode::Snippets => self.close_stage_d(cx),
            Mode::BackupSync => {
                if tools.preview_pair.is_some() {
                    self.run_backup(cx);
                } else if let Some(pair) = crate::settings::SettingsStore::global(cx)
                    .read(cx)
                    .settings
                    .navix_backup_pairs
                    .first()
                    .cloned() {
                    self.preview_backup(pair, cx);
                } else if let Some(tools) = &mut self.stage_d {
                    tools.note = Some("Add a backup pair first.".into());
                    cx.notify();
                }
            }
        }
    }
}

// ---------- rendering ----------

fn chip(text: String, on: bool, pick: impl Fn(&mut App) + 'static) -> gpui::AnyElement {
    use crate::a11y::A11yExt as _;
    let label = text.clone();
    div()
        .id(gpui::ElementId::Name(format!("stage-d-chip-{text}").into()))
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

fn labeled(title: &str, input: &Entity<TextInput>, window: &Window, cx: &App) -> gpui::AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(theme::s_4())
        .child(label(title.to_owned()))
        .child(field(input, window, cx))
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

fn row_line(text: String) -> gpui::AnyElement {
    div()
        .px(theme::s_8())
        .py(theme::s_4())
        .text_size(theme::fs_13())
        .text_color(theme::text())
        .child(text)
        .into_any_element()
}

impl Explorer {
    pub(super) fn render_stage_d(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let tools = self.stage_d.as_ref()?;
        let viewport = window.viewport_size();
        let running = tools.job.is_some();
        let primary = match tools.mode {
            Mode::SmartRename => {
                if tools.rename_scanned {
                    "Apply renames"
                } else {
                    "Scan contents"
                }
            }
            Mode::WatchRules => "Run enabled rules now",
            Mode::Snippets => "Close",
            Mode::BackupSync => {
                if tools.preview_pair.is_some() {
                    "Run backup/sync"
                } else {
                    "Preview first pair"
                }
            }
        };
        let dialog = Dialog::new("stage-d", tools.mode.title().to_owned())
            .width(DialogWidth::Form)
            .viewport(viewport)
            .key_context(CONTEXT)
            .focus_scope(&tools.focus)
            .on_action(cx.listener(|this, _: &StageDCancel, _, cx| {
                this.cancel_stage_d(cx);
            }))
            .on_dismiss(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.close_stage_d(cx);
            }))
            .child(
                div()
                    .id("stage-d-body")
                    .max_h(theme::scaled_px(620.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(theme::s_12())
                    .children(tools.body(window, cx)),
            )
            .buttons(DialogButtons::new(
                Button::new(
                    "stage-d-cancel",
                    if running { "Cancel job" } else { "Close" }.to_owned(),
                )
                .key_stop()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.cancel_stage_d(cx);
                })),
                Button::new("stage-d-primary", primary.to_owned())
                    .variant(crate::components::ButtonVariant::Primary)
                    .disabled(running)
                    .key_stop()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.stage_d_primary(cx);
                    })),
            ));
        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(dialog))
                .with_priority(2)
                .into_any_element(),
        )
    }
}

impl StageD {
    fn body(&self, window: &Window, cx: &mut Context<Explorer>) -> Vec<gpui::AnyElement> {
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        // Mode tabs: switching keeps the dialog (and any job) alive.
        let weak = cx.weak_entity();
        let tab = |mode: Mode| {
            let weak = weak.clone();
            chip(mode.title().to_owned(), self.mode == mode, move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    if feature_on(cx, mode.feature())
                        && let Some(tools) = &mut this.stage_d
                    {
                        tools.mode = mode;
                        tools.note = None;
                    } else if let Some(tools) = &mut this.stage_d {
                        tools.note = Some(format!(
                            "{} is turned off in Settings > Features.",
                            mode.title()
                        ));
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
                .child(tab(Mode::SmartRename))
                .child(tab(Mode::WatchRules))
                .child(tab(Mode::Snippets))
                .child(tab(Mode::BackupSync))
                .into_any_element(),
        );
        if let Some(job) = &self.job {
            let weak = cx.weak_entity();
            let text = match job.total {
                Some(total) => format!("{} {}/{}", job.label, job.done, total),
                None => format!("{} {}", job.label, job.done),
            };
            let fraction = job
                .total
                .filter(|total| *total > 0)
                .map_or(0., |total| job.done as f32 / total as f32);
            rows.push(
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
                                Button::new("stage-d-job-cancel", "Cancel".to_owned())
                                    .key_stop()
                                    .on_click(move |_: &ClickEvent, _, cx| {
                                        let _ = weak.update(cx, Explorer::cancel_stage_d);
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
                    .into_any_element(),
            );
        }
        if let Some(note) = &self.note {
            rows.push(note_line(note.clone()));
        }
        match self.mode {
            Mode::SmartRename => self.smart_rename_body(window, cx, &mut rows),
            Mode::WatchRules => self.watch_body(window, cx, &mut rows),
            Mode::Snippets => self.snippets_body(window, cx, &mut rows),
            Mode::BackupSync => self.backup_body(window, cx, &mut rows),
        }
        if !self.results.is_empty() {
            rows.push(label("Results".to_owned()).into_any_element());
            rows.push(list_box(
                "stage-d-results",
                self.results
                    .iter()
                    .take(MAX_ROWS)
                    .map(|r| row_line(r.clone()))
                    .collect(),
            ));
        }
        rows
    }

    fn smart_rename_body(
        &self,
        _window: &Window,
        cx: &mut Context<Explorer>,
        rows: &mut Vec<gpui::AnyElement>,
    ) {
        rows.push(note_line(
            "Reads the selected PDF/DOCX/XLSX files on Scan and proposes \
             \"YYYY-MM-DD Party - Title\" names from their text (heuristics: \
             check the preview). Nothing is renamed until Apply, existing \
             names are never overwritten, and the batch is undoable."
                .into(),
        ));
        rows.push(row_line(format!("{} file(s) selected", self.targets.len())));
        if self.rename_scanned {
            let mut list: Vec<gpui::AnyElement> = Vec::new();
            for (ix, row) in self.rename_rows.iter().take(MAX_ROWS).enumerate() {
                let weak = cx.weak_entity();
                list.push(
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
                                            format!("stage-d-rename-{ix}").into(),
                                        ))
                                        .flex_none()
                                        .cursor_pointer()
                                        .text_color(theme::text())
                                        .child(if row.include { "☑" } else { "☐" })
                                        .on_click(move |_: &ClickEvent, _, cx| {
                                            let _ = weak.update(cx, |this, cx| {
                                                if let Some(tools) = &mut this.stage_d
                                                    && let Some(row) = tools.rename_rows.get_mut(ix)
                                                {
                                                    row.include = !row.include;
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
                                        .text_color(theme::text_muted())
                                        .child(format!("{}  ({})", row.original, row.note)),
                                ),
                        )
                        .child(field(&row.proposed, _window, cx))
                        .into_any_element(),
                );
            }
            rows.push(list_box("stage-d-rename-list", list));
        }
        let weak = cx.weak_entity();
        rows.push(
            Button::new("stage-d-rename-undo", "Undo last smart rename".to_owned())
                .key_stop()
                .on_click(move |_: &ClickEvent, _, cx| {
                    let _ = weak.update(cx, Explorer::undo_smart_rename);
                })
                .into_any_element(),
        );
    }

    fn watch_body(
        &self,
        window: &Window,
        cx: &mut Context<Explorer>,
        rows: &mut Vec<gpui::AnyElement>,
    ) {
        rows.push(note_line(
            "Only explicitly enabled rules watch anything, and only while \
             Watch rules is on in Settings > Features. Enabled folders are \
             checked every few seconds (top level only); a file moves once \
             it stops changing. New rules start OFF. Every move is logged \
             and undoable below."
                .into(),
        ));
        let rules = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_watch_rules
            .clone();
        if rules.is_empty() {
            rows.push(row_line("No watch rules yet.".into()));
        }
        for (ix, rule) in rules.iter().enumerate() {
            let weak_toggle = cx.weak_entity();
            let weak_delete = cx.weak_entity();
            let summary = format!(
                "{} {} → {} · ext: {} · name: {} · age {}-{}d",
                if rule.enabled { "ON" } else { "OFF" },
                rule.folder.display(),
                rule.destination.display(),
                if rule.extensions.is_empty() {
                    "any"
                } else {
                    &rule.extensions
                },
                if rule.name_contains.is_empty() {
                    "any"
                } else {
                    &rule.name_contains
                },
                rule.min_age_days,
                rule.max_age_days,
            );
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme::fs_13())
                            .text_color(theme::text())
                            .child(summary),
                    )
                    .child(
                        Button::new(
                            gpui::ElementId::Name(format!("stage-d-rule-toggle-{ix}").into()),
                            if rule.enabled { "Disable" } else { "Enable" }.to_owned(),
                        )
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let _ = weak_toggle.update(cx, |this, cx| {
                                update_settings(cx, |s| {
                                    if let Some(rule) = s.navix_watch_rules.get_mut(ix) {
                                        rule.enabled = !rule.enabled;
                                    }
                                });
                                refresh_services(cx);
                                if let Some(tools) = &mut this.stage_d {
                                    tools.note =
                                        Some("Rule updated. Disabled rules watch nothing.".into());
                                }
                                cx.notify();
                            });
                        }),
                    )
                    .child(
                        Button::new(
                            gpui::ElementId::Name(format!("stage-d-rule-delete-{ix}").into()),
                            "Delete".to_owned(),
                        )
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let _ = weak_delete.update(cx, |_this, cx| {
                                update_settings(cx, |s| {
                                    if ix < s.navix_watch_rules.len() {
                                        s.navix_watch_rules.remove(ix);
                                    }
                                });
                                refresh_services(cx);
                                cx.notify();
                            });
                        }),
                    )
                    .into_any_element(),
            );
        }
        rows.push(label("Add a rule (starts OFF)".to_owned()).into_any_element());
        rows.push(labeled("Folder to watch", &self.rule_folder, window, cx));
        rows.push(labeled("Destination folder", &self.rule_dest, window, cx));
        rows.push(labeled("Extensions", &self.rule_ext, window, cx));
        rows.push(labeled("Name contains", &self.rule_contains, window, cx));
        rows.push(
            div()
                .flex()
                .gap(theme::s_8())
                .child(div().flex_1().child(labeled(
                    "Min age (days)",
                    &self.rule_min_age,
                    window,
                    cx,
                )))
                .child(div().flex_1().child(labeled(
                    "Max age (days)",
                    &self.rule_max_age,
                    window,
                    cx,
                )))
                .into_any_element(),
        );
        let weak = cx.weak_entity();
        rows.push(
            Button::new("stage-d-rule-add", "Add rule".to_owned())
                .key_stop()
                .on_click(move |_: &ClickEvent, _, cx| {
                    let _ = weak.update(cx, Explorer::add_watch_rule);
                })
                .into_any_element(),
        );
        let log = read_watch_log();
        if !log.is_empty() {
            rows.push(label("Move log (newest first)".to_owned()).into_any_element());
            let mut list: Vec<gpui::AnyElement> = Vec::new();
            for (ix, entry) in log.iter().enumerate().rev().take(50) {
                let weak = cx.weak_entity();
                let undone = entry.undone;
                list.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme::s_8())
                        .px(theme::s_8())
                        .py(theme::s_4())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(theme::fs_13())
                                .text_color(theme::text())
                                .child(format!(
                                    "[{}] {} → {}{}",
                                    entry.rule,
                                    entry.from.display(),
                                    entry.to.display(),
                                    if undone { " (undone)" } else { "" }
                                )),
                        )
                        .when(!undone, |d| {
                            d.child(
                                Button::new(
                                    gpui::ElementId::Name(
                                        format!("stage-d-watch-undo-{ix}").into(),
                                    ),
                                    "Undo".to_owned(),
                                )
                                .key_stop()
                                .on_click(
                                    move |_: &ClickEvent, _, cx| {
                                        let _ = weak.update(cx, |this, cx| {
                                            let note = undo_watch_entry(ix);
                                            if let Some(tools) = &mut this.stage_d {
                                                tools.note = Some(note);
                                            }
                                            cx.notify();
                                        });
                                    },
                                ),
                            )
                        })
                        .into_any_element(),
                );
            }
            rows.push(list_box("stage-d-watch-log", list));
        }
    }

    fn snippets_body(
        &self,
        window: &Window,
        cx: &mut Context<Explorer>,
        rows: &mut Vec<gpui::AnyElement>,
    ) {
        rows.push(note_line(
            "Pinned text and file sets, beside the clipboard file history. \
             Paste puts a file set into the current folder; text is copied \
             to the clipboard ready for Ctrl+V."
                .into(),
        ));
        rows.push(labeled("Search", &self.snippet_search, window, cx));
        let query = input_text(&self.snippet_search, cx);
        let mut snippets: Vec<(usize, Snippet)> = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_snippets
            .iter()
            .cloned()
            .enumerate()
            .filter(|(_, s)| s.matches(&query))
            .collect();
        snippets.sort_by_key(|(_, s)| !s.pinned);
        if snippets.is_empty() {
            rows.push(row_line("No snippets match.".into()));
        }
        let mut list: Vec<gpui::AnyElement> = Vec::new();
        for (ix, snippet) in snippets.into_iter().take(MAX_ROWS) {
            let weak_paste = cx.weak_entity();
            let weak_pin = cx.weak_entity();
            let weak_delete = cx.weak_entity();
            let detail = if !snippet.paths.is_empty() {
                format!("{} file(s)", snippet.paths.len())
            } else {
                snippet.text.chars().take(60).collect::<String>()
            };
            list.push(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .px(theme::s_8())
                    .py(theme::s_4())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::fs_13())
                            .text_color(theme::text())
                            .child(format!(
                                "{}{} — {}",
                                if snippet.pinned { "📌 " } else { "" },
                                snippet.name,
                                detail
                            )),
                    )
                    .child(
                        Button::new(
                            gpui::ElementId::Name(format!("stage-d-snippet-paste-{ix}").into()),
                            "Paste".to_owned(),
                        )
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let _ = weak_paste.update(cx, |this, cx| {
                                this.paste_snippet(ix, cx);
                            });
                        }),
                    )
                    .child(
                        Button::new(
                            gpui::ElementId::Name(format!("stage-d-snippet-pin-{ix}").into()),
                            if snippet.pinned { "Unpin" } else { "Pin" }.to_owned(),
                        )
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let _ = weak_pin.update(cx, |_this, cx| {
                                update_settings(cx, |s| {
                                    if let Some(snippet) = s.navix_snippets.get_mut(ix) {
                                        snippet.pinned = !snippet.pinned;
                                    }
                                });
                                cx.notify();
                            });
                        }),
                    )
                    .child(
                        Button::new(
                            gpui::ElementId::Name(format!("stage-d-snippet-delete-{ix}").into()),
                            "Delete".to_owned(),
                        )
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let _ = weak_delete.update(cx, |_this, cx| {
                                update_settings(cx, |s| {
                                    if ix < s.navix_snippets.len() {
                                        s.navix_snippets.remove(ix);
                                    }
                                });
                                cx.notify();
                            });
                        }),
                    )
                    .into_any_element(),
            );
        }
        rows.push(list_box("stage-d-snippet-list", list));
        rows.push(label("Add a text snippet".to_owned()).into_any_element());
        rows.push(labeled("Name", &self.snippet_name, window, cx));
        rows.push(labeled("Text", &self.snippet_text, window, cx));
        let weak_add = cx.weak_entity();
        let weak_clip = cx.weak_entity();
        let weak_files = cx.weak_entity();
        rows.push(
            div()
                .flex()
                .flex_wrap()
                .gap(theme::s_8())
                .child(
                    Button::new("stage-d-snippet-add", "Add pinned snippet".to_owned())
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let _ = weak_add.update(cx, |this, cx| {
                                let Some(tools) = &this.stage_d else { return };
                                let name = input_text(&tools.snippet_name, cx);
                                let text = input_text(&tools.snippet_text, cx);
                                if text.is_empty() {
                                    if let Some(tools) = &mut this.stage_d {
                                        tools.note = Some("Give the snippet some text.".into());
                                    }
                                    cx.notify();
                                    return;
                                }
                                let name = if name.is_empty() {
                                    text.chars().take(40).collect::<String>()
                                } else {
                                    name
                                };
                                update_settings(cx, |s| {
                                    s.navix_snippets.push(Snippet {
                                        name,
                                        text,
                                        paths: Vec::new(),
                                        pinned: true,
                                    });
                                });
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new("stage-d-snippet-clip", "Pin clipboard text".to_owned())
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let _ = weak_clip.update(cx, |this, cx| {
                                let text = cx
                                    .read_from_clipboard()
                                    .and_then(|item| item.text())
                                    .unwrap_or_default();
                                if text.trim().is_empty() {
                                    if let Some(tools) = &mut this.stage_d {
                                        tools.note = Some("The clipboard holds no text.".into());
                                    }
                                    cx.notify();
                                    return;
                                }
                                let name = text.trim().chars().take(40).collect::<String>();
                                update_settings(cx, |s| {
                                    s.navix_snippets.push(Snippet {
                                        name,
                                        text,
                                        paths: Vec::new(),
                                        pinned: true,
                                    });
                                });
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new(
                        "stage-d-snippet-files",
                        "Pin selected files as a set".to_owned(),
                    )
                    .key_stop()
                    .on_click(move |_: &ClickEvent, _, cx| {
                        let _ = weak_files.update(cx, |this, cx| {
                            let paths = this.selected_paths();
                            if paths.is_empty() {
                                if let Some(tools) = &mut this.stage_d {
                                    tools.note = Some("Select files first.".into());
                                }
                                cx.notify();
                                return;
                            }
                            let name = paths.first().and_then(|p| p.file_name()).map_or_else(
                                || "File set".to_owned(),
                                |n| n.to_string_lossy().into_owned(),
                            );
                            update_settings(cx, |s| {
                                s.navix_snippets.push(Snippet {
                                    name,
                                    text: String::new(),
                                    paths,
                                    pinned: true,
                                });
                            });
                            cx.notify();
                        });
                    }),
                )
                .into_any_element(),
        );
    }

    fn backup_body(
        &self,
        window: &Window,
        cx: &mut Context<Explorer>,
        rows: &mut Vec<gpui::AnyElement>,
    ) {
        rows.push(note_line(
            "One-way mirror: the destination is made to match the source. \
             Preview shows the diff first; extras are deleted (to the \
             Recycle Bin) only when you tick both boxes under a preview. \
             A schedule runs only while Backup/sync is on, and scheduled \
             runs never delete."
                .into(),
        ));
        let pairs = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_backup_pairs
            .clone();
        if pairs.is_empty() {
            rows.push(row_line("No backup pairs yet.".into()));
        }
        for (ix, pair) in pairs.iter().enumerate() {
            let weak_preview = cx.weak_entity();
            let weak_delete = cx.weak_entity();
            let pair_for_preview = pair.clone();
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme::fs_13())
                            .text_color(theme::text())
                            .child(format!(
                                "{} → {}{}",
                                pair.source.display(),
                                pair.destination.display(),
                                if pair.schedule_minutes > 0 {
                                    format!(" · every {} min", pair.schedule_minutes)
                                } else {
                                    " · manual".to_owned()
                                }
                            )),
                    )
                    .child(
                        Button::new(
                            gpui::ElementId::Name(format!("stage-d-pair-preview-{ix}").into()),
                            "Preview diff".to_owned(),
                        )
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let pair = pair_for_preview.clone();
                            let _ = weak_preview.update(cx, |this, cx| {
                                this.preview_backup(pair, cx);
                            });
                        }),
                    )
                    .child(
                        Button::new(
                            gpui::ElementId::Name(format!("stage-d-pair-delete-{ix}").into()),
                            "Delete".to_owned(),
                        )
                        .key_stop()
                        .on_click(move |_: &ClickEvent, _, cx| {
                            let _ = weak_delete.update(cx, |_this, cx| {
                                update_settings(cx, |s| {
                                    if ix < s.navix_backup_pairs.len() {
                                        s.navix_backup_pairs.remove(ix);
                                    }
                                });
                                refresh_services(cx);
                                cx.notify();
                            });
                        }),
                    )
                    .into_any_element(),
            );
        }
        rows.push(label("Add a pair".to_owned()).into_any_element());
        rows.push(labeled("Source folder", &self.pair_source, window, cx));
        rows.push(labeled("Destination folder", &self.pair_dest, window, cx));
        rows.push(labeled(
            "Schedule (minutes, 0 = manual)",
            &self.pair_schedule,
            window,
            cx,
        ));
        let weak = cx.weak_entity();
        rows.push(
            Button::new("stage-d-pair-add", "Add pair".to_owned())
                .key_stop()
                .on_click(move |_: &ClickEvent, _, cx| {
                    let _ = weak.update(cx, Explorer::add_backup_pair);
                })
                .into_any_element(),
        );
        if self.preview_pair.is_some() {
            let extras = self
                .preview_rows
                .iter()
                .filter(|r| r.action == MirrorAction::Extra)
                .count();
            let list: Vec<gpui::AnyElement> = self
                .preview_rows
                .iter()
                .filter(|r| r.action != MirrorAction::Same)
                .take(MAX_ROWS)
                .map(|row| {
                    row_line(format!(
                        "{} {} ({})",
                        match row.action {
                            MirrorAction::Copy => "copy",
                            MirrorAction::Update => "update",
                            MirrorAction::Extra => "extra",
                            MirrorAction::Same => "same",
                        },
                        row.rel.display(),
                        arke_core::format::format_size(row.size)
                    ))
                })
                .collect();
            rows.push(list_box("stage-d-backup-preview", list));
            if extras > 0 {
                let weak = cx.weak_entity();
                rows.push(
                    Checkbox::new(
                        "stage-d-delete-extras",
                        format!("Delete {extras} extra file(s) from the destination"),
                        self.delete_extras,
                    )
                    .key_stop()
                    .on_toggle(move |want, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if let Some(tools) = &mut this.stage_d {
                                tools.delete_extras = want;
                                if !want {
                                    tools.confirm_delete = false;
                                }
                            }
                            cx.notify();
                        });
                    })
                    .into_any_element(),
                );
                if self.delete_extras {
                    let weak = cx.weak_entity();
                    rows.push(
                        Checkbox::new(
                            "stage-d-confirm-delete",
                            "I confirm: extras go to the Recycle Bin".to_owned(),
                            self.confirm_delete,
                        )
                        .key_stop()
                        .on_toggle(move |want, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                if let Some(tools) = &mut this.stage_d {
                                    tools.confirm_delete = want;
                                }
                                cx.notify();
                            });
                        })
                        .into_any_element(),
                    );
                }
            }
            rows.push(note_line(
                "Press Run backup/sync to apply this preview.".into(),
            ));
        }
    }
}

impl Explorer {
    fn paste_snippet(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(snippet) = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_snippets
            .get(ix)
            .cloned()
        else {
            return;
        };
        if !snippet.paths.is_empty() {
            let paths = snippet.paths.clone();
            self.paste_paths(paths, false, cx);
            if let Some(tools) = &mut self.stage_d {
                tools.note = Some(format!("Pasting '{}' here.", snippet.name));
            }
        } else {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(snippet.text.clone()));
            if let Some(tools) = &mut self.stage_d {
                tools.note = Some(format!(
                    "'{}' copied to the clipboard — Ctrl+V pastes it.",
                    snippet.name
                ));
            }
        }
        cx.notify();
    }
}

// ---------- file engines (background threads) ----------

fn rename_undo_path() -> Option<PathBuf> {
    crate::paths::roaming_file("navix-smart-rename-undo.json")
}

fn write_rename_undo(pairs: &[(PathBuf, PathBuf)]) {
    let Some(path) = rename_undo_path() else {
        return;
    };
    if pairs.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    if let Ok(json) = serde_json::to_vec_pretty(&pairs)
        && let Some(dir) = path.parent()
    {
        let _ = std::fs::create_dir_all(dir);
        let tmp = path.with_extension("json.tmp");
        let _ = arke_core::fs::replace_file(&path, &tmp, json);
    }
}

fn read_rename_undo() -> Vec<(PathBuf, PathBuf)> {
    let Some(path) = rename_undo_path() else {
        return Vec::new();
    };
    std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn watch_log_path() -> Option<PathBuf> {
    crate::paths::roaming_file("navix-watch-log.json")
}

fn read_watch_log() -> Vec<WatchLogEntry> {
    let Some(path) = watch_log_path() else {
        return Vec::new();
    };
    std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_watch_log(entries: &[WatchLogEntry]) {
    let Some(path) = watch_log_path() else { return };
    if let Ok(json) = serde_json::to_vec_pretty(&entries)
        && let Some(dir) = path.parent()
    {
        let _ = std::fs::create_dir_all(dir);
        let tmp = path.with_extension("json.tmp");
        let _ = arke_core::fs::replace_file(&path, &tmp, json);
    }
}

fn append_watch_log(entry: WatchLogEntry) {
    let mut entries = read_watch_log();
    entries.push(entry);
    if entries.len() > 200 {
        entries.drain(..entries.len() - 200);
    }
    write_watch_log(&entries);
}

/// Undoes one log entry by index: moves the file back when its
/// original name is free; never overwrites.
fn undo_watch_entry(ix: usize) -> String {
    let mut entries = read_watch_log();
    let Some(entry) = entries.get_mut(ix) else {
        return "That log entry is gone.".into();
    };
    if entry.undone {
        return "Already undone.".into();
    }
    if !entry.to.exists() {
        return "The moved file is no longer at its destination.".into();
    }
    if entry.from.exists() {
        return "The original name is taken again; not overwritten.".into();
    }
    if let Some(parent) = entry.from.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::rename(&entry.to, &entry.from) {
        Ok(()) => {
            entry.undone = true;
            write_watch_log(&entries);
            "Watch move undone.".into()
        }
        Err(why) => format!("Undo failed: {why}"),
    }
}

/// Applies one watch rule to the top level of its folder. When
/// `stable` is given (the polling service), a file must be seen
/// unchanged on two consecutive checks before it moves, so a file
/// still being copied in is left alone. Returns (moved, failed).
fn apply_watch_rule(
    rule: &WatchRule,
    cancel: &AtomicBool,
    stable: Option<&mut HashMap<PathBuf, (u64, SystemTime)>>,
) -> (usize, usize) {
    let (mut moved, mut failed) = (0usize, 0usize);
    if !rule.enabled || rule.folder == rule.destination {
        return (0, 0);
    }
    let Ok(entries) = std::fs::read_dir(&rule.folder) else {
        return (0, 0);
    };
    let mut stable = stable;
    for entry in entries.flatten() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let path = entry.path();
        if !path.is_file() || path.parent() == Some(rule.destination.as_path()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata().ok();
        let age_days = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .map(|age| u32::try_from(age.as_secs() / 86_400).unwrap_or(u32::MAX));
        if !rule.matches(&name, age_days) {
            continue;
        }
        if let Some(seen) = stable.as_deref_mut() {
            let stamp = (
                meta.as_ref().map_or(0, std::fs::Metadata::len),
                meta.as_ref()
                    .and_then(|m| m.modified().ok())
                    .unwrap_or(SystemTime::UNIX_EPOCH),
            );
            if seen.get(&path) != Some(&stamp) {
                seen.insert(path.clone(), stamp);
                continue;
            }
            seen.remove(&path);
        }
        if std::fs::create_dir_all(&rule.destination).is_err() {
            failed += 1;
            continue;
        }
        let taken: HashSet<String> = std::fs::read_dir(&rule.destination)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let to = rule.destination.join(unique_name(&name, &taken));
        match std::fs::rename(&path, &to).or_else(|_| {
            // Across drives rename fails: copy, then remove the source.
            copy_atomic(&path, &to, cancel)
                .and_then(|()| std::fs::remove_file(&path).map_err(|e| e.to_string()))
        }) {
            Ok(()) => {
                moved += 1;
                append_watch_log(WatchLogEntry {
                    when: now_secs(),
                    rule: rule.name.clone(),
                    from: path,
                    to,
                    undone: false,
                });
            }
            Err(_) => failed += 1,
        }
    }
    (moved, failed)
}

/// Recursive mirror scan of one root (files only; linked folders are
/// not descended into). Returns entries and unreadable-folder count.
fn scan_mirror(
    root: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize),
) -> (Vec<MirrorEntry>, usize) {
    let mut out: Vec<MirrorEntry> = Vec::new();
    let mut unreadable = 0usize;
    if !root.is_dir() {
        return (out, 0);
    }
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            unreadable += 1;
            continue;
        };
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                let meta = entry.metadata().ok();
                out.push(MirrorEntry {
                    rel: rel.to_path_buf(),
                    size: meta.as_ref().map_or(0, std::fs::Metadata::len),
                    modified: meta
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX)),
                });
                if out.len().is_multiple_of(256) {
                    progress(out.len());
                }
            }
        }
    }
    progress(out.len());
    (out, unreadable)
}

/// Copies one file via a temporary name beside the destination,
/// preserving modified time; a cancel never leaves a half file.
fn copy_atomic(from: &Path, to: &Path, cancel: &AtomicBool) -> Result<(), String> {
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
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            let n = std::io::Read::read(&mut src, &mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            std::io::Write::write_all(&mut dst, &buf[..n]).map_err(|e| e.to_string())?;
        }
        dst.sync_all().map_err(|e| e.to_string())?;
        if let Ok(modified) = src.metadata().and_then(|m| m.modified()) {
            let _ = dst.set_modified(modified);
        }
        drop(dst);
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

// ---------- enabled-only services (watch polling, backup schedule) ----------

static WATCH_RULES: LazyLock<Mutex<Vec<WatchRule>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static WATCH_RUNNING: AtomicBool = AtomicBool::new(false);
static BACKUP_PAIRS: LazyLock<Mutex<Vec<BackupPair>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static BACKUP_RUNNING: AtomicBool = AtomicBool::new(false);

/// Re-reads the enabled watch rules and scheduled backup pairs from
/// settings and starts/stops their service threads to match. Called
/// when the dialog opens, when a rule/pair changes, and at window
/// start. With the feature off, or nothing enabled/scheduled, the
/// config is empty and the thread exits: nothing watches or copies.
pub(crate) fn refresh_services(cx: &mut App) {
    let (watch_on, backup_on, all_rules, all_pairs) = {
        let store = crate::settings::SettingsStore::global(cx);
        let settings = &store.read(cx).settings;
        (
            settings.feature("watch_rules"),
            settings.feature("backup_sync"),
            settings.navix_watch_rules.clone(),
            settings.navix_backup_pairs.clone(),
        )
    };
    let rules: Vec<WatchRule> = if watch_on {
        all_rules.into_iter().filter(|r| r.enabled).collect()
    } else {
        Vec::new()
    };
    let pairs: Vec<BackupPair> = if backup_on {
        all_pairs
            .into_iter()
            .filter(|p| p.schedule_minutes > 0)
            .collect()
    } else {
        Vec::new()
    };
    if let Ok(mut slot) = WATCH_RULES.lock() {
        *slot = rules;
    }
    if let Ok(mut slot) = BACKUP_PAIRS.lock() {
        // Keep the service's own last-run stamps across refreshes.
        let mut pairs = pairs;
        for pair in &mut pairs {
            if let Some(old) = slot
                .iter()
                .find(|p| p.source == pair.source && p.destination == pair.destination)
            {
                pair.last_run = pair.last_run.max(old.last_run);
            }
            pair.last_run = pair.last_run.max(scheduled_last_run(pair));
        }
        *slot = pairs;
    }
    start_watch_service();
    start_backup_service();
}

fn start_watch_service() {
    let has_rules = WATCH_RULES.lock().is_ok_and(|r| !r.is_empty());
    if !has_rules || WATCH_RUNNING.swap(true, Ordering::Relaxed) {
        return;
    }
    spawn_thread("navix-watch-rules", move || {
        let cancel = AtomicBool::new(false);
        let mut stable: HashMap<PathBuf, (u64, SystemTime)> = HashMap::new();
        loop {
            let rules = WATCH_RULES.lock().map(|r| r.clone()).unwrap_or_default();
            if rules.is_empty() {
                break;
            }
            for rule in &rules {
                apply_watch_rule(rule, &cancel, Some(&mut stable));
            }
            std::thread::sleep(Duration::from_secs(3));
        }
        WATCH_RUNNING.store(false, Ordering::Relaxed);
    });
}

fn scheduled_last_run(pair: &BackupPair) -> u64 {
    let Some(path) = crate::paths::roaming_file("navix-backup-last-run.json") else {
        return 0;
    };
    let map: HashMap<String, u64> = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    map.get(&format!(
        "{}=>{}",
        pair.source.display(),
        pair.destination.display()
    ))
    .copied()
    .unwrap_or(0)
}

fn record_scheduled_run(pair: &BackupPair, when: u64) {
    let Some(path) = crate::paths::roaming_file("navix-backup-last-run.json") else {
        return;
    };
    let mut map: HashMap<String, u64> = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    map.insert(
        format!("{}=>{}", pair.source.display(), pair.destination.display()),
        when,
    );
    if let Ok(json) = serde_json::to_vec_pretty(&map)
        && let Some(dir) = path.parent()
    {
        let _ = std::fs::create_dir_all(dir);
        let tmp = path.with_extension("json.tmp");
        let _ = arke_core::fs::replace_file(&path, &tmp, json);
    }
}

fn start_backup_service() {
    let has_pairs = BACKUP_PAIRS.lock().is_ok_and(|p| !p.is_empty());
    if !has_pairs || BACKUP_RUNNING.swap(true, Ordering::Relaxed) {
        return;
    }
    spawn_thread("navix-backup-schedule", move || {
        let cancel = AtomicBool::new(false);
        loop {
            let pairs = BACKUP_PAIRS.lock().map(|p| p.clone()).unwrap_or_default();
            if pairs.is_empty() {
                break;
            }
            for pair in &pairs {
                let due = now_secs()
                    >= pair
                        .last_run
                        .saturating_add(u64::from(pair.schedule_minutes) * 60);
                if !due || !pair.source.is_dir() {
                    continue;
                }
                // Scheduled runs copy/update only: extras are never
                // deleted without a preview the user confirmed.
                let (source, _) = scan_mirror(&pair.source, &cancel, &mut |_| {});
                let (destination, _) = scan_mirror(&pair.destination, &cancel, &mut |_| {});
                for row in mirror_plan(&source, &destination) {
                    if matches!(row.action, MirrorAction::Copy | MirrorAction::Update) {
                        let _ = copy_atomic(
                            &pair.source.join(&row.rel),
                            &pair.destination.join(&row.rel),
                            &cancel,
                        );
                    }
                }
                let when = now_secs();
                record_scheduled_run(pair, when);
                if let Ok(mut slot) = BACKUP_PAIRS.lock()
                    && let Some(saved) = slot
                        .iter_mut()
                        .find(|p| p.source == pair.source && p.destination == pair.destination)
                {
                    saved.last_run = when;
                }
            }
            std::thread::sleep(Duration::from_secs(20));
        }
        BACKUP_RUNNING.store(false, Ordering::Relaxed);
    });
}
