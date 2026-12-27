// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! What the window does when asked: the attribute check boxes, the quick actions, the checksum
//! and closing. Renaming is in `rename.rs`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arke_core::EntryKind;
use arke_core::takeover::Target;
use gpui::{App, Context, Window};

use super::hash::{HashAlgo, hash_file};
use super::{CloseProperties, Counting, HashResult, HashState, Msg, Properties, Tri};
use crate::explorer::{Explorer, spawn_thread};
use crate::settings::SettingsStore;

impl Properties {
    // ───────────────────────────── Attributes ─────────────────────────────

    pub(crate) fn attribute(&self, bit: u32) -> Tri {
        let Some(loaded) = self.loaded.as_ref() else {
            return Tri::Off;
        };
        let have = loaded
            .rows
            .iter()
            .filter(|r| r.entry.attributes & bit != 0)
            .count();
        match have {
            0 => Tri::Off,
            n if n == loaded.rows.len() => Tri::On,
            _ => Tri::Mixed,
        }
    }

    /// A click on a check box: on for all unless it is on for all already. With "apply to items
    /// inside" on, folders pass it on to everything in them.
    pub(super) fn toggle_attribute(&mut self, bit: u32, cx: &mut Context<Self>) {
        let on = self.attribute(bit) != Tri::On;
        let recursive = self.recursive;
        let Some(loaded) = self.loaded.as_mut() else {
            return;
        };
        let before: Vec<u32> = loaded.rows.iter().map(|r| r.entry.attributes).collect();
        let roots: Vec<(PathBuf, bool)> = loaded
            .rows
            .iter()
            .map(|r| (r.path.clone(), r.entry.is_dir_like()))
            .collect();
        for row in &mut loaded.rows {
            if on {
                row.entry.attributes |= bit;
            } else {
                row.entry.attributes &= !bit;
            }
        }
        self.attr_error = None;
        let (set, clear) = if on { (bit, 0) } else { (0, bit) };
        let shell = Arc::clone(&self.services.shell);
        let fs = Arc::clone(&self.services.fs);
        let tx = self.tx.clone();
        spawn_thread("properties-attributes", move || {
            let mut paths: Vec<PathBuf> = roots.iter().map(|(p, _)| p.clone()).collect();
            if recursive {
                for (path, is_dir) in &roots {
                    if *is_dir {
                        paths.extend(descendants(&*fs, path));
                    }
                }
            }
            let result = shell
                .set_attributes(&paths, set, clear)
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Attribute { before, result });
        });
        cx.notify();
    }

    // ───────────────────────────── Actions ─────────────────────────────

    pub(super) fn stop_counting(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.counting = Counting::Stopped;
        cx.notify();
    }

    /// Windows' "Choose another app" dialog (opens the file with the pick); afterwards the name
    /// is read again.
    pub(super) fn change_app(&mut self, window: &Window) {
        let Some(row) = self.single() else {
            return;
        };
        let path = row.path.clone();
        let shell = Arc::clone(&self.services.shell);
        let tx = self.tx.clone();
        let owner = Explorer::owner_from(window);
        spawn_thread("properties-open-with", move || {
            let result = shell
                .choose_app(&path, owner)
                .map(|()| shell.default_app(&path))
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::App(result));
        });
    }

    /// "Change...": Windows' chooser for the default app of this file type, which opens nothing;
    /// afterwards the name is read again.
    pub(super) fn change_default_app(&mut self, window: &Window) {
        let Some(row) = self.single() else {
            return;
        };
        let path = row.path.clone();
        let shell = Arc::clone(&self.services.shell);
        let tx = self.tx.clone();
        let owner = Explorer::owner_from(window);
        spawn_thread("properties-default-app", move || {
            let result = shell
                .set_default_app(&path, owner)
                .map(|()| shell.default_app(&path))
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::App(result));
        });
    }

    /// "Share...": Windows' window for choosing who the folder is shared with on the network;
    /// once it is closed, whether it is shared is read again.
    pub(super) fn share_on_network(&self, window: &Window) {
        let Some(row) = self.single() else {
            return;
        };
        let path = row.path.clone();
        let shell = Arc::clone(&self.services.shell);
        let tx = self.tx.clone();
        let owner = Explorer::owner_from(window);
        spawn_thread("properties-share", move || {
            let result = shell
                .share_on_network(&path, owner)
                .map(|()| shell.network_shared(&path))
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Shared(result));
        });
    }

    pub(super) fn windows_properties(&self, window: &Window) {
        let paths: Vec<PathBuf> = self.targets.iter().map(|(p, _)| p.clone()).collect();
        let shell = Arc::clone(&self.services.shell);
        let tx = self.tx.clone();
        let owner = Explorer::owner_from(window);
        spawn_thread("properties-native", move || {
            let result = shell
                .show_properties(&paths, owner)
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Native(result));
        });
    }

    /// Shows `path` in Arke: its folder in the window used last, with the item selected.
    pub(crate) fn reveal(path: &Path, cx: &mut Context<Self>) {
        let (folder, select) = arke_core::path::folder_and_name(path).map_or_else(
            || (path.to_path_buf(), Vec::new()),
            |(folder, name)| (folder, vec![Arc::from(name)]),
        );
        cx.defer(move |cx| show_in_arke(folder, select, false, cx));
    }

    /// "Open": a file with its program, a folder or drive in Arke.
    pub(crate) fn open_item(&self, cx: &mut Context<Self>) {
        let Some(row) = self.single() else {
            return;
        };
        let path = row.path.clone();
        if row.entry.is_dir_like() {
            cx.defer(move |cx| show_in_arke(path, Vec::new(), false, cx));
            return;
        }
        let shell = Arc::clone(&self.services.shell);
        let tx = self.tx.clone();
        spawn_thread("properties-open", move || {
            let result = shell.open(&path, None).map_err(|e| e.to_string());
            let _ = tx.send(Msg::Action(result));
        });
    }

    /// "Open in new tab": the folder, in a tab of the window used last.
    pub(crate) fn open_in_new_tab(&self, cx: &mut Context<Self>) {
        if let Some(row) = self.single() {
            let path = row.path.clone();
            cx.defer(move |cx| show_in_arke(path, Vec::new(), true, cx));
        }
    }

    /// "Copy path": quoted, one per line, as the menu does.
    pub(crate) fn copy_path(&self) {
        let text = self
            .targets
            .iter()
            .map(|(p, _)| format!("\"{}\"", arke_core::path::shown_text(p)))
            .collect::<Vec<_>>()
            .join("\r\n");
        self.copy_text(text);
    }

    pub(super) fn copy_text(&self, text: String) {
        let shell = Arc::clone(&self.services.shell);
        let tx = self.tx.clone();
        spawn_thread("properties-copy", move || {
            let result = shell.set_clipboard_text(&text).map_err(|e| e.to_string());
            let _ = tx.send(Msg::Action(result));
        });
    }

    /// Pins the folder (or drive) to the favorites, or takes it off them.
    pub(crate) fn toggle_favorite(&self, cx: &mut Context<Self>) {
        let (Some(row), Some(loaded)) = (self.single(), self.loaded.as_ref()) else {
            return;
        };
        let path = row.path.clone();
        let places = loaded.places.clone();
        SettingsStore::global(cx).update(cx, |store, cx| {
            store.update(
                |s| {
                    s.toggle_pin(&path, &places);
                },
                cx,
            );
        });
    }

    pub(super) fn is_favorite(&self, cx: &mut App) -> bool {
        let (Some(row), Some(loaded)) = (self.single(), self.loaded.as_ref()) else {
            return false;
        };
        SettingsStore::global(cx)
            .read(cx)
            .settings
            .is_pinned(&row.path, &loaded.places)
    }

    /// Removes the internet mark.
    pub(crate) fn unblock(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.single() else {
            return;
        };
        let path = row.path.clone();
        let shell = Arc::clone(&self.services.shell);
        let tx = self.tx.clone();
        self.unblock_error = None;
        spawn_thread("properties-unblock", move || {
            let result = shell.unblock(&path).map_err(|e| e.to_string());
            let _ = tx.send(Msg::Unblocked(result));
        });
        cx.notify();
    }

    /// The files a checksum can be made of: the items shown that are files on this
    /// device (never folders, never cloud placeholders, which hashing would download).
    pub(super) fn hashable_files(&self) -> Vec<(PathBuf, String, u64)> {
        self.loaded
            .as_ref()
            .map(|l| {
                l.rows
                    .iter()
                    .filter(|r| !r.entry.is_dir_like() && !r.entry.is_cloud_placeholder())
                    .map(|r| {
                        (
                            r.path.clone(),
                            r.path
                                .file_name()
                                .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                            r.entry.size,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Picks the checksum algorithm; a result for another one is dropped, so what
    /// is shown is always the algorithm named beside it.
    pub(super) fn set_hash_algo(&mut self, algo: HashAlgo, cx: &mut Context<Self>) {
        if self.hash_algo != algo {
            self.hash_algo = algo;
            if !matches!(self.hash, HashState::Running(_)) {
                self.hash = HashState::Idle;
            }
            cx.notify();
        }
    }

    /// Starts the checksum of the file(s) shown, in the background, only because
    /// the user clicked Calculate. Reads in pieces, so it can be cancelled; the
    /// percent is over all the files together.
    pub(crate) fn start_hash(&mut self, cx: &mut Context<Self>) {
        let files = self.hashable_files();
        if files.is_empty() || matches!(self.hash, HashState::Running(_)) {
            return;
        }
        let algo = self.hash_algo;
        let total: u64 = files.iter().map(|(_, _, size)| *size).sum();
        let fs = Arc::clone(&self.services.fs);
        let tx = self.tx.clone();
        self.hash_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.hash_cancel = Arc::clone(&cancel);
        self.hash = HashState::Running(0);
        spawn_thread("properties-hash", move || {
            let mut done_bytes: u64 = 0;
            let mut results = Vec::with_capacity(files.len());
            for (path, name, size) in &files {
                let base = done_bytes;
                let mut shown = u8::MAX;
                let hashed = hash_file(&*fs, path, algo, *size, &cancel, &mut |percent| {
                    let read = base + size * u64::from(percent) / 100;
                    let overall =
                        u8::try_from((read * 100).checked_div(total).unwrap_or(0).min(99))
                            .unwrap_or(99);
                    if overall != shown {
                        shown = overall;
                        let _ = tx.send(Msg::Hash(HashState::Running(overall)));
                    }
                });
                match hashed {
                    Ok(Some(hex)) => results.push(HashResult {
                        name: name.clone(),
                        hex,
                    }),
                    // Cancelled: the window already knows.
                    Ok(None) => return,
                    Err(err) => {
                        let _ = tx.send(Msg::Hash(HashState::Failed(format!("{name}: {err}"))));
                        return;
                    }
                }
                done_bytes += size;
            }
            let _ = tx.send(Msg::Hash(HashState::Done(results)));
        });
        cx.notify();
    }

    pub(crate) fn cancel_hash(&mut self, cx: &mut Context<Self>) {
        self.hash_cancel.store(true, Ordering::Relaxed);
        if matches!(self.hash, HashState::Running(_)) {
            self.hash = HashState::Idle;
        }
        cx.notify();
    }

    pub(super) fn close(
        &mut self,
        _: &CloseProperties,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.close_window(window);
    }

    /// Closes the window; a folder still being counted stops with it.
    pub(super) fn close_window(&self, window: &mut Window) {
        self.cancel.store(true, Ordering::Relaxed);
        self.hash_cancel.store(true, Ordering::Relaxed);
        window.remove_window();
    }
}

/// Brings Arke's window used last to the front on `folder`, with `select` selected; `new_tab`
/// opens it in a tab of its own.
fn show_in_arke(folder: PathBuf, select: Vec<Arc<str>>, new_tab: bool, cx: &mut App) {
    let last = cx
        .try_global::<crate::workspace::LastActiveWindow>()
        .and_then(|l| l.0)
        .and_then(|w| w.downcast::<crate::workspace::Workspace>());
    let window = last.or_else(|| {
        cx.windows()
            .into_iter()
            .rev()
            .find_map(|w| w.downcast::<crate::workspace::Workspace>())
    });
    let Some(window) = window else {
        return;
    };
    let _ = window.update(cx, |workspace, window, cx| {
        if new_tab {
            workspace.open_tab(folder, usize::MAX, true, window, cx);
        } else {
            workspace.open_external(Target::Folder(folder), select, window, cx);
        }
        window.activate_window();
    });
}

/// Every file and folder below `root`, links not followed. Background thread.
fn descendants(fs: &dyn arke_core::Fs, root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs.read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = dir.join(&*entry.name);
            match entry.kind {
                EntryKind::Dir => {
                    stack.push(path.clone());
                    found.push(path);
                }
                EntryKind::File => found.push(path),
                EntryKind::Link { .. } => {}
            }
        }
    }
    found
}
