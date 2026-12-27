// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX Features 3, 14 and 15: the mail view. Double-clicking a `.pst` or
//! `.ost` (Feature 3 on in Settings > Features) opens it read-only in this
//! pane: folders | mail list | reading pane, with an operator search bar
//! (`from: to: subject: has:attachment ext: before: after: type:mail`),
//! attachment chips (open / extract / copy / Basket), embedded mail, and
//! Back to files. The folder under it stays loaded.
//!
//! Everything heavy runs on a background thread only when clicked —
//! listing, searching, the attachment vault (Feature 14), export
//! (Feature 15) and building the global-search index — with progress and
//! Cancel. Nothing scans, indexes or watches in the background. The index
//! is a JSON file per archive in the settings folder
//! (`navix-mail-index/`), built and removed only from here; unified search
//! (Feature 5) reads those files when Include mail is on.
//!
//! Attachment contents are searched only while content search is on
//! globally (Feature 1) and the per-search box here is ticked; protected
//! attachments and password-protected archives are reported through the
//! Feature 2 skipped report, never prompted for mid-scan.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arke_core::content::{PasswordKind, SkippedProtected};
use arke_core::mail::export::{ExportAttachment, RegisterRow};
use arke_core::mail::{
    AttachmentContent, MailArchiveInfo, MailHit, MailMessage, MailQuery, MailSummary, VaultItem,
    format_date,
};
use gpui::{AnyElement, ClickEvent, Context, Entity, Subscription, Window, div, prelude::*};
use serde::{Deserialize, Serialize};

use super::{Explorer, spawn_thread};
use crate::components::{Button, ButtonVariant, Checkbox};
use crate::net_dialog::field;
use crate::shell::ClipboardFiles;
use crate::text_input::{InputEvent, TextInput};
use crate::theme;

/// Rows drawn at once in the mail list (the rest are one search away).
const MAX_ROWS: usize = 600;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Mail,
    Vault,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VaultGroup {
    Type,
    Sender,
    Year,
}

struct Job {
    label: String,
    done: usize,
    total: usize,
    cancel: Arc<AtomicBool>,
}

enum Msg {
    Progress {
        generation: u64,
        done: usize,
        total: usize,
    },
    Loaded {
        generation: u64,
        result: Result<MailArchiveInfo, String>,
        select: Option<u32>,
    },
    Message {
        id: u32,
        result: Result<MailMessage, String>,
    },
    Searched {
        generation: u64,
        result: Result<arke_core::mail::MailSearchOutcome, String>,
    },
    Vault {
        generation: u64,
        result: Result<(Vec<VaultItem>, usize, bool), String>,
    },
    /// A finished file action: status text, and a file to open/copy/basket.
    Action {
        status: String,
        open: Option<PathBuf>,
        copy: Option<PathBuf>,
        basket: Option<PathBuf>,
    },
    Indexed {
        generation: u64,
        status: String,
        skipped: Vec<SkippedProtected>,
    },
}

/// The mail view's state, held by the pane while a PST/OST is open.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent view toggles (attachment contents, index text, mode flags)"
)]
pub(super) struct MailView {
    path: PathBuf,
    info: Option<Arc<MailArchiveInfo>>,
    error: Option<String>,
    job: Option<Job>,
    generation: u64,
    mode: Mode,
    /// Selected folder id; `None` is All mail.
    folder_id: Option<u32>,
    /// Search hits while a search is showing; `None` is the folder list.
    hits: Option<Vec<MailHit>>,
    selected: Option<u32>,
    message: Option<MailMessage>,
    /// Embedded messages opened from attachments, innermost last.
    embedded: Vec<MailMessage>,
    /// Checked message ids for export.
    checked: HashSet<u32>,
    search_input: Entity<TextInput>,
    search_attachments: bool,
    status: String,
    vault_items: Vec<VaultItem>,
    vault_group: VaultGroup,
    vault_checked: HashSet<(u32, u32)>,
    vault_loaded: bool,
    index_attachment_text: bool,
    _subscriptions: Vec<Subscription>,
}

impl Explorer {
    /// Opens `path` as a mail archive in this pane (Feature 3), selecting
    /// `select` once listed (from a unified-search mail hit).
    pub(crate) fn open_mail_archive(
        &mut self,
        path: PathBuf,
        select: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if !self.display.pst_ost_mail {
            self.notice.text = Some(
                "PST/OST mail search is off. Turn on Feature 3 in Settings > Features.".to_string(),
            );
            cx.notify();
            return;
        }
        let search_input = cx.new(|cx| {
            TextInput::new(
                "Search mail: from: to: subject: has:attachment ext:pdf before:2024-01-01 …"
                    .to_string(),
                cx,
            )
            .key_stop()
        });
        // Enter in the search box runs the search. The subscription needs a
        // window; the input is created here and subscribed on first render
        // through `mail_search_subscribed` below.
        self.mail = Some(Box::new(MailView {
            path: path.clone(),
            info: None,
            error: None,
            job: None,
            generation: 0,
            mode: Mode::Mail,
            folder_id: None,
            hits: None,
            selected: None,
            message: None,
            embedded: Vec::new(),
            checked: HashSet::new(),
            search_input,
            search_attachments: self.display.content_search,
            status: format!("Opening {} read-only…", path.display()),
            vault_items: Vec::new(),
            vault_group: VaultGroup::Type,
            vault_checked: HashSet::new(),
            vault_loaded: false,
            index_attachment_text: false,
            _subscriptions: Vec::new(),
        }));
        self.mail_load(select, cx);
        cx.notify();
    }

    fn mail_load(&mut self, select: Option<u32>, cx: &mut Context<Self>) {
        let Some(mail) = &mut self.mail else { return };
        mail.generation += 1;
        let generation = mail.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        mail.job = Some(Job {
            label: "Listing mail".to_string(),
            done: 0,
            total: 0,
            cancel: Arc::clone(&cancel),
        });
        let path = mail.path.clone();
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("mail-load", move || {
            let tx2 = tx.clone();
            let result = arke_core::mail::load_archive(&path, &cancel, &mut |done, folders| {
                let _ = tx2.send(Msg::Progress {
                    generation,
                    done,
                    total: folders,
                });
            })
            .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Loaded {
                generation,
                result,
                select,
            });
        });
        self.mail_listen(rx, cx);
    }

    fn mail_listen(&mut self, rx: flume::Receiver<Msg>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv_async().await {
                let done = matches!(
                    msg,
                    Msg::Loaded { .. }
                        | Msg::Searched { .. }
                        | Msg::Vault { .. }
                        | Msg::Indexed { .. }
                );
                let _ = this.update(cx, |this, cx| this.mail_on_msg(msg, cx));
                if done {
                    break;
                }
            }
        })
        .detach();
    }

    fn mail_on_msg(&mut self, msg: Msg, cx: &mut Context<Self>) {
        match msg {
            Msg::Progress {
                generation,
                done,
                total,
            } => {
                if let Some(mail) = &mut self.mail
                    && mail.generation == generation
                    && let Some(job) = &mut mail.job
                {
                    job.done = done;
                    job.total = total;
                }
            }
            Msg::Loaded {
                generation,
                result,
                select,
            } => {
                let Some(mail) = &mut self.mail else { return };
                if mail.generation != generation {
                    return;
                }
                mail.job = None;
                match result {
                    Ok(info) => {
                        let count = info.messages.len();
                        let mut status = format!(
                            "{} · {} · {count} message(s) in {} folder(s), read-only.",
                            if info.display_name.is_empty() {
                                mail.path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            } else {
                                info.display_name.clone()
                            },
                            info.format,
                            info.folders.len()
                        );
                        if info.password_protected {
                            status.push_str(
                                " An Outlook password is set; it does not encrypt the file, \
                                 so NAVIX opened it read-only. It will be skipped by global \
                                 indexing (password-skipped report).",
                            );
                        }
                        if info.truncated {
                            status.push_str(" Listing truncated at the safety cap.");
                        }
                        if info.cancelled {
                            status.push_str(" Listing cancelled; partial list shown.");
                        }
                        if !info.errors.is_empty() {
                            status.push_str(&format!(
                                " {} folder(s) could not be listed.",
                                info.errors.len()
                            ));
                        }
                        mail.status = status;
                        mail.info = Some(Arc::new(info));
                        if let Some(id) = select {
                            self.mail_select(id, cx);
                        }
                    }
                    Err(error) => {
                        mail.error = Some(error.clone());
                        mail.status = format!("Could not open this mail archive: {error}");
                    }
                }
            }
            Msg::Message { id, result } => {
                let Some(mail) = &mut self.mail else { return };
                if mail.selected != Some(id) {
                    return;
                }
                match result {
                    Ok(message) => mail.message = Some(message),
                    Err(error) => mail.status = format!("Could not open message: {error}"),
                }
            }
            Msg::Searched { generation, result } => {
                let Some(mail) = &mut self.mail else { return };
                if mail.generation != generation {
                    return;
                }
                mail.job = None;
                match result {
                    Ok(outcome) => {
                        let mut status = format!(
                            "{} match(es){}.",
                            outcome.hits.len(),
                            if outcome.cancelled {
                                " (search cancelled, partial)"
                            } else {
                                ""
                            }
                        );
                        if outcome.errors > 0 {
                            status.push_str(&format!(
                                " {} message(s) could not be opened.",
                                outcome.errors
                            ));
                        }
                        mail.status = status;
                        mail.hits = Some(outcome.hits);
                        if !outcome.skipped.is_empty() {
                            let count = outcome.skipped.len();
                            self.note_skipped(
                                outcome.skipped,
                                "",
                                format!("mail-search-{generation}"),
                                cx,
                            );
                            if let Some(mail) = &mut self.mail {
                                mail.status.push_str(&format!(
                                    " {count} password-protected item(s) skipped (see report)."
                                ));
                            }
                        }
                    }
                    Err(error) => mail.status = format!("Search failed: {error}"),
                }
            }
            Msg::Vault { generation, result } => {
                let Some(mail) = &mut self.mail else { return };
                if mail.generation != generation {
                    return;
                }
                mail.job = None;
                match result {
                    Ok((items, errors, cancelled)) => {
                        mail.status = format!(
                            "Attachment vault: {} attachment(s){}{}.",
                            items.len(),
                            if cancelled {
                                " (cancelled, partial)"
                            } else {
                                ""
                            },
                            if errors > 0 {
                                format!(", {errors} message(s) unreadable")
                            } else {
                                String::new()
                            }
                        );
                        mail.vault_items = items;
                        mail.vault_loaded = true;
                    }
                    Err(error) => mail.status = format!("Vault failed: {error}"),
                }
            }
            Msg::Action {
                status,
                open,
                copy,
                basket,
            } => {
                if let Some(mail) = &mut self.mail {
                    mail.status = status;
                }
                if let Some(path) = open {
                    self.open_file(path, cx);
                }
                if let Some(path) = copy {
                    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
                    let names = path
                        .file_name()
                        .map(|n| {
                            [Arc::from(n.to_string_lossy().as_ref())]
                                .into_iter()
                                .collect()
                        })
                        .unwrap_or_default();
                    self.set_clipboard(
                        ClipboardFiles {
                            paths: vec![path],
                            cut: false,
                        },
                        parent,
                        names,
                        cx,
                    );
                }
                if let Some(path) = basket {
                    self.mail_add_to_basket(path, cx);
                }
            }
            Msg::Indexed {
                generation,
                status,
                skipped,
            } => {
                let Some(mail) = &mut self.mail else { return };
                if mail.generation != generation {
                    return;
                }
                mail.job = None;
                mail.status = status;
                if !skipped.is_empty() {
                    self.note_skipped(skipped, "", format!("mail-index-{generation}"), cx);
                }
            }
        }
        cx.notify();
    }

    fn mail_add_to_basket(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("basket")
        {
            if let Some(mail) = &mut self.mail {
                mail.status = "Basket is off in Settings > Features.".to_string();
            }
            return;
        }
        let mut added = false;
        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
            store.update(
                |s| {
                    if !s.navix_basket.iter().any(|i| i.path == path) {
                        s.navix_basket.push(crate::navix::basket_item(path.clone()));
                        added = true;
                    }
                },
                cx,
            );
        });
        if let Some(mail) = &mut self.mail {
            mail.status = if added {
                format!("Added to Basket: {}", path.display())
            } else {
                "Already in the Basket.".to_string()
            };
        }
    }

    fn mail_close(&mut self, cx: &mut Context<Self>) {
        if let Some(mail) = &self.mail
            && let Some(job) = &mail.job
        {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.mail = None;
        cx.notify();
    }

    fn mail_cancel_job(&mut self, cx: &mut Context<Self>) {
        if let Some(mail) = &mut self.mail
            && let Some(job) = &mail.job
        {
            job.cancel.store(true, Ordering::Relaxed);
            mail.status = format!("Cancelling {}…", job.label.to_ascii_lowercase());
        }
        cx.notify();
    }

    fn mail_select(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(mail) = &mut self.mail else { return };
        mail.selected = Some(id);
        mail.message = None;
        mail.embedded.clear();
        let path = mail.path.clone();
        let (tx, rx) = flume::bounded::<Msg>(1);
        spawn_thread("mail-read", move || {
            let result = arke_core::mail::read_message(&path, id).map_err(|e| e.to_string());
            let _ = tx.send(Msg::Message { id, result });
        });
        self.mail_listen(rx, cx);
        cx.notify();
    }

    fn mail_search(&mut self, cx: &mut Context<Self>) {
        let Some(mail) = &mut self.mail else { return };
        let Some(info) = mail.info.clone() else {
            return;
        };
        let text = mail.search_input.read(cx).text().to_string();
        let query = MailQuery::parse(&text);
        if query.is_empty() {
            mail.hits = None;
            mail.status = "Search cleared.".to_string();
            cx.notify();
            return;
        }
        // Attachment contents only while content search is on globally
        // (Feature 1) and ticked for this search.
        let attachment_content = self.display.content_search && mail.search_attachments;
        mail.generation += 1;
        let generation = mail.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        mail.job = Some(Job {
            label: "Searching mail".to_string(),
            done: 0,
            total: info.messages.len(),
            cancel: Arc::clone(&cancel),
        });
        mail.status = if attachment_content {
            "Searching mail and attachment contents…".to_string()
        } else {
            "Searching mail…".to_string()
        };
        let path = mail.path.clone();
        let summaries = info.messages.clone();
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("mail-search", move || {
            let tx2 = tx.clone();
            let result = arke_core::mail::search_archive(
                &path,
                &summaries,
                &query,
                attachment_content,
                &cancel,
                &mut |done, total| {
                    let _ = tx2.send(Msg::Progress {
                        generation,
                        done,
                        total,
                    });
                },
            )
            .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Searched { generation, result });
        });
        self.mail_listen(rx, cx);
        cx.notify();
    }

    fn mail_open_vault(&mut self, cx: &mut Context<Self>) {
        if !self.display.attachment_vault {
            if let Some(mail) = &mut self.mail {
                mail.status = "Attachment vault is off. Turn on Feature 14 in Settings > Features."
                    .to_string();
            }
            cx.notify();
            return;
        }
        let Some(mail) = &mut self.mail else { return };
        mail.mode = Mode::Vault;
        if mail.vault_loaded || mail.job.is_some() {
            cx.notify();
            return;
        }
        let Some(info) = mail.info.clone() else {
            return;
        };
        mail.generation += 1;
        let generation = mail.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        mail.job = Some(Job {
            label: "Collecting attachments".to_string(),
            done: 0,
            total: 0,
            cancel: Arc::clone(&cancel),
        });
        mail.status = "Collecting attachments…".to_string();
        let path = mail.path.clone();
        let summaries = info.messages.clone();
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("mail-vault", move || {
            let tx2 = tx.clone();
            let result = arke_core::mail::collect_attachments(
                &path,
                &summaries,
                &cancel,
                &mut |done, total| {
                    let _ = tx2.send(Msg::Progress {
                        generation,
                        done,
                        total,
                    });
                },
            )
            .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Vault { generation, result });
        });
        self.mail_listen(rx, cx);
        cx.notify();
    }

    /// Message ids an export acts on: checked, else the selected message,
    /// else every listed message (for the register).
    fn mail_export_ids(&self, all_listed: bool) -> Vec<u32> {
        let Some(mail) = &self.mail else {
            return Vec::new();
        };
        if !mail.checked.is_empty() {
            return mail.checked.iter().copied().collect();
        }
        if let Some(id) = mail.selected {
            return vec![id];
        }
        if all_listed && let Some(info) = &mail.info {
            return info.messages.iter().map(|m| m.id).collect();
        }
        Vec::new()
    }

    fn mail_export(&mut self, kind: ExportKind, window: &mut Window, cx: &mut Context<Self>) {
        if !self.display.mail_export {
            if let Some(mail) = &mut self.mail {
                mail.status =
                    "Mail export is off. Turn on Feature 15 in Settings > Features.".to_string();
            }
            cx.notify();
            return;
        }
        let all_listed = matches!(kind, ExportKind::Xlsx | ExportKind::Csv);
        let ids = self.mail_export_ids(all_listed);
        if ids.is_empty() {
            if let Some(mail) = &mut self.mail {
                mail.status = "Select or tick a message to export first.".to_string();
            }
            cx.notify();
            return;
        }
        let Some(mail) = &self.mail else { return };
        let path = mail.path.clone();
        let summaries: Vec<MailSummary> = mail
            .info
            .as_ref()
            .map(|info| {
                info.messages
                    .iter()
                    .filter(|m| ids.contains(&m.id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        // Pick the destination folder, then write in the background.
        let request = crate::shell::PickRequest {
            title: "Export mail to folder".to_string(),
            filter_name: String::new(),
            patterns: String::new(),
            folder: self.current_path().map(Path::to_path_buf),
            folders: true,
        };
        let shell = Arc::clone(&self.services.shell);
        let owner = Self::owner_from(window);
        let (tx, rx) = flume::bounded::<Msg>(1);
        spawn_thread("mail-export-pick", move || {
            let Some(folder) = shell.pick_file(&request, owner).ok().flatten() else {
                let _ = tx.send(Msg::Action {
                    status: "Export cancelled.".to_string(),
                    open: None,
                    copy: None,
                    basket: None,
                });
                return;
            };
            let status = export_to(&path, &summaries, kind, &folder);
            let _ = tx.send(Msg::Action {
                status,
                open: None,
                copy: None,
                basket: None,
            });
        });
        self.mail_listen(rx, cx);
        if let Some(mail) = &mut self.mail {
            mail.status = "Choose the export folder…".to_string();
        }
        cx.notify();
    }

    fn mail_attachment_action(
        &mut self,
        message_id: u32,
        node: u32,
        name: String,
        action: AttachAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mail) = &self.mail else { return };
        let path = mail.path.clone();
        match action {
            AttachAction::Embedded => {
                let (tx, rx) = flume::bounded::<Result<MailMessage, String>>(1);
                spawn_thread("mail-embedded-read", move || {
                    let result = arke_core::mail::read_attachment(&path, message_id, node)
                        .and_then(|content| match content {
                            AttachmentContent::Embedded(message) => Ok(*message),
                            AttachmentContent::Bytes { .. } => {
                                Err(arke_core::mail::MailError::Unsupported(
                                    "not an embedded message".to_string(),
                                ))
                            }
                        })
                        .map_err(|e| e.to_string());
                    let _ = tx.send(result);
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(result) = rx.recv_async().await {
                        let _ = this.update(cx, |this, cx| {
                            if let Some(mail) = &mut this.mail {
                                match result {
                                    Ok(message) => {
                                        mail.status = format!("Attached mail: {}", message.subject);
                                        mail.embedded.push(message);
                                    }
                                    Err(error) => {
                                        mail.status =
                                            format!("Could not open attached mail: {error}");
                                    }
                                }
                            }
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            AttachAction::Extract => {
                let request = crate::shell::PickRequest {
                    title: "Extract attachment to folder".to_string(),
                    filter_name: String::new(),
                    patterns: String::new(),
                    folder: self.current_path().map(Path::to_path_buf),
                    folders: true,
                };
                let shell = Arc::clone(&self.services.shell);
                let owner = Self::owner_from(window);
                let (tx, rx) = flume::bounded::<Msg>(1);
                spawn_thread("mail-extract", move || {
                    let Some(folder) = shell.pick_file(&request, owner).ok().flatten() else {
                        let _ = tx.send(Msg::Action {
                            status: "Extract cancelled.".to_string(),
                            open: None,
                            copy: None,
                            basket: None,
                        });
                        return;
                    };
                    let status = match extract_attachment(&path, message_id, node, &folder) {
                        Ok(written) => format!("Extracted {}", written.display()),
                        Err(error) => format!("Extract failed: {error}"),
                    };
                    let _ = tx.send(Msg::Action {
                        status,
                        open: None,
                        copy: None,
                        basket: None,
                    });
                });
                self.mail_listen(rx, cx);
            }
            AttachAction::Open | AttachAction::Copy | AttachAction::Basket => {
                let basket = action == AttachAction::Basket;
                let (tx, rx) = flume::bounded::<Msg>(1);
                spawn_thread("mail-attachment", move || {
                    let dir = if basket {
                        crate::paths::roaming_file("navix-mail-basket")
                            .unwrap_or_else(|| std::env::temp_dir().join("navix-mail"))
                    } else {
                        std::env::temp_dir().join("navix-mail")
                    };
                    match extract_attachment(&path, message_id, node, &dir) {
                        Ok(written) => {
                            let _ = tx.send(Msg::Action {
                                status: match action {
                                    AttachAction::Open => {
                                        format!("Opening {}", written.display())
                                    }
                                    AttachAction::Copy => {
                                        format!("Copied {} to the clipboard.", name)
                                    }
                                    _ => format!("Extracted for Basket: {}", written.display()),
                                },
                                open: (action == AttachAction::Open).then(|| written.clone()),
                                copy: (action == AttachAction::Copy).then(|| written.clone()),
                                basket: basket.then_some(written),
                            });
                        }
                        Err(error) => {
                            let _ = tx.send(Msg::Action {
                                status: format!("Attachment failed: {error}"),
                                open: None,
                                copy: None,
                                basket: None,
                            });
                        }
                    }
                });
                self.mail_listen(rx, cx);
            }
        }
        cx.notify();
    }

    fn mail_extract_vault_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mail) = &self.mail else { return };
        if mail.vault_checked.is_empty() {
            if let Some(mail) = &mut self.mail {
                mail.status = "Tick attachments in the vault to extract them.".to_string();
            }
            cx.notify();
            return;
        }
        let path = mail.path.clone();
        let selected: Vec<(u32, u32)> = mail.vault_checked.iter().copied().collect();
        let request = crate::shell::PickRequest {
            title: "Extract attachments to folder".to_string(),
            filter_name: String::new(),
            patterns: String::new(),
            folder: self.current_path().map(Path::to_path_buf),
            folders: true,
        };
        let shell = Arc::clone(&self.services.shell);
        let owner = Self::owner_from(window);
        let (tx, rx) = flume::bounded::<Msg>(1);
        spawn_thread("mail-vault-extract", move || {
            let Some(folder) = shell.pick_file(&request, owner).ok().flatten() else {
                let _ = tx.send(Msg::Action {
                    status: "Extract cancelled.".to_string(),
                    open: None,
                    copy: None,
                    basket: None,
                });
                return;
            };
            let mut written = 0usize;
            let mut failed = 0usize;
            for (message_id, node) in &selected {
                match extract_attachment(&path, *message_id, *node, &folder) {
                    Ok(_) => written += 1,
                    Err(_) => failed += 1,
                }
            }
            let _ = tx.send(Msg::Action {
                status: format!(
                    "Extracted {written} attachment(s) to {}{}.",
                    folder.display(),
                    if failed > 0 {
                        format!(", {failed} failed")
                    } else {
                        String::new()
                    }
                ),
                open: None,
                copy: None,
                basket: None,
            });
        });
        self.mail_listen(rx, cx);
        cx.notify();
    }

    fn mail_build_index(&mut self, cx: &mut Context<Self>) {
        let Some(mail) = &mut self.mail else { return };
        let Some(info) = mail.info.clone() else {
            return;
        };
        if info.password_protected {
            // Feature 2 integration: skipped, reported, never indexed.
            let skipped = vec![SkippedProtected {
                path: mail.path.clone(),
                kind: PasswordKind::Mail,
            }];
            mail.status = "This archive has an Outlook password, so it was skipped by indexing \
                 (see the password-skipped report). Remove the password in Outlook to index it."
                .to_string();
            self.note_skipped(skipped, "", "mail-index-password".to_string(), cx);
            cx.notify();
            return;
        }
        let attachment_text = self.display.content_search && mail.index_attachment_text;
        mail.generation += 1;
        let generation = mail.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        mail.job = Some(Job {
            label: "Indexing mail".to_string(),
            done: 0,
            total: info.messages.len(),
            cancel: Arc::clone(&cancel),
        });
        mail.status = "Indexing for global search (Include mail)…".to_string();
        let path = mail.path.clone();
        let summaries = info.messages.clone();
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("mail-index", move || {
            let tx2 = tx.clone();
            let (status, skipped) = build_index(
                &path,
                &summaries,
                attachment_text,
                &cancel,
                &mut |done, total| {
                    let _ = tx2.send(Msg::Progress {
                        generation,
                        done,
                        total,
                    });
                },
            );
            let _ = tx.send(Msg::Indexed {
                generation,
                status,
                skipped,
            });
        });
        self.mail_listen(rx, cx);
        cx.notify();
    }

    fn mail_remove_index(&mut self, cx: &mut Context<Self>) {
        let Some(mail) = &mut self.mail else { return };
        let path = mail.path.clone();
        mail.status = match index_file(&path) {
            Some(file) => match std::fs::remove_file(&file) {
                Ok(()) => "Mail index removed; this archive no longer appears in Include mail."
                    .to_string(),
                Err(_) => "No index exists for this archive.".to_string(),
            },
            None => "No settings folder for the mail index.".to_string(),
        };
        cx.notify();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportKind {
    Eml,
    Msg,
    Pdf,
    Xlsx,
    Csv,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AttachAction {
    Open,
    Extract,
    Copy,
    Basket,
    Embedded,
}

fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                || (c as u32) < 0x20
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_end_matches('.').to_string();
    if cleaned.is_empty() {
        "message".to_string()
    } else {
        cleaned.chars().take(120).collect()
    }
}

fn unique_path(folder: &Path, name: &str) -> PathBuf {
    let candidate = folder.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) => (stem.to_string(), format!(".{ext}")),
        None => (name.to_string(), String::new()),
    };
    for n in 2..1000 {
        let candidate = folder.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    folder.join(name)
}

/// Extracts one attachment into `folder`; embedded mail becomes `.eml`.
fn extract_attachment(
    path: &Path,
    message_id: u32,
    node: u32,
    folder: &Path,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    match arke_core::mail::read_attachment(path, message_id, node).map_err(|e| e.to_string())? {
        AttachmentContent::Bytes { name, bytes } => {
            let written = unique_path(folder, &sanitize_file_name(&name));
            std::fs::write(&written, bytes).map_err(|e| e.to_string())?;
            Ok(written)
        }
        AttachmentContent::Embedded(message) => {
            let name = format!("{}.eml", sanitize_file_name(&message.subject));
            let written = unique_path(folder, &name);
            std::fs::write(&written, arke_core::mail::export::eml(&message, &[]))
                .map_err(|e| e.to_string())?;
            Ok(written)
        }
    }
}

fn export_attachments(path: &Path, message: &MailMessage) -> Vec<ExportAttachment> {
    let mut out = Vec::new();
    for attachment in &message.attachments {
        match arke_core::mail::read_attachment(path, message.id, attachment.node) {
            Ok(AttachmentContent::Bytes { name, bytes }) => out.push(ExportAttachment {
                name,
                mime: attachment.mime.clone(),
                bytes,
                embedded_eml: false,
            }),
            Ok(AttachmentContent::Embedded(inner)) => out.push(ExportAttachment {
                name: format!("{}.eml", sanitize_file_name(&inner.subject)),
                mime: Some("message/rfc822".to_string()),
                bytes: arke_core::mail::export::eml(&inner, &[]),
                embedded_eml: true,
            }),
            Err(_) => {}
        }
    }
    out
}

fn export_to(path: &Path, summaries: &[MailSummary], kind: ExportKind, folder: &Path) -> String {
    if let Err(error) = std::fs::create_dir_all(folder) {
        return format!("Export failed: {error}");
    }
    let mut messages: Vec<MailMessage> = Vec::new();
    let mut errors = 0usize;
    for summary in summaries {
        match arke_core::mail::read_message(path, summary.id) {
            Ok(message) => messages.push(message),
            Err(_) => errors += 1,
        }
    }
    let result: Result<String, String> = (|| match kind {
        ExportKind::Eml | ExportKind::Msg => {
            let ext = if kind == ExportKind::Eml {
                "eml"
            } else {
                "msg"
            };
            let mut written = 0usize;
            for message in &messages {
                let attachments = export_attachments(path, message);
                let bytes = if kind == ExportKind::Eml {
                    arke_core::mail::export::eml(message, &attachments)
                } else {
                    arke_core::mail::export::msg(message, &attachments)
                };
                let name = format!(
                    "{}-{}.{}",
                    sanitize_file_name(&message.subject),
                    message.id,
                    ext
                );
                std::fs::write(unique_path(folder, &name), bytes).map_err(|e| e.to_string())?;
                written += 1;
            }
            Ok(format!(
                "Exported {written} .{ext} file(s) to {}.{}",
                folder.display(),
                if kind == ExportKind::Msg {
                    " (.msg is partial: headers, body, recipients and file attachments; \
                         embedded mail becomes .eml attachments.)"
                } else {
                    ""
                }
            ))
        }
        ExportKind::Pdf => {
            let name = format!(
                "{}-mail.pdf",
                sanitize_file_name(
                    path.file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default()
                        .as_str()
                )
            );
            let written = unique_path(folder, &name);
            std::fs::write(&written, arke_core::mail::export::pdf_bundle(&messages))
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Exported PDF bundle ({} message(s)) to {}.",
                messages.len(),
                written.display()
            ))
        }
        ExportKind::Xlsx | ExportKind::Csv => {
            let rows: Vec<RegisterRow> = summaries
                .iter()
                .zip(messages.iter())
                .map(|(summary, message)| RegisterRow {
                    folder: summary.folder_path.clone(),
                    subject: summary.subject.clone(),
                    from: if message.from.is_empty() {
                        summary.from.clone()
                    } else {
                        message.from.clone()
                    },
                    to: message.to.join("; "),
                    date: summary.date_unix.map(format_date).unwrap_or_default(),
                    size: summary.size,
                    attachments: message
                        .attachments
                        .iter()
                        .map(|a| a.name.clone())
                        .collect::<Vec<_>>()
                        .join("; "),
                })
                .collect();
            let (name, bytes) = if kind == ExportKind::Xlsx {
                (
                    "mail-register.xlsx",
                    arke_core::mail::export::xlsx_register(&rows),
                )
            } else {
                (
                    "mail-register.csv",
                    arke_core::mail::export::csv_register(&rows),
                )
            };
            let written = unique_path(folder, name);
            std::fs::write(&written, bytes).map_err(|e| e.to_string())?;
            Ok(format!(
                "Exported register ({} row(s)) to {}.",
                rows.len(),
                written.display()
            ))
        }
    })();
    match result {
        Ok(status) => {
            if errors > 0 {
                format!("{status} {errors} message(s) could not be read.")
            } else {
                status
            }
        }
        Err(error) => format!("Export failed: {error}"),
    }
}

// ── Global-search mail index (Feature 5) ─────────────────────────────────

/// One indexed message, as stored in the JSON index.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct MailIndexEntry {
    /// Source PST/OST path.
    pub source: String,
    /// Message node id in the source.
    pub message_id: u32,
    /// Folder path.
    pub folder: String,
    /// Subject.
    pub subject: String,
    /// Sender display.
    pub from: String,
    /// Recipients display.
    pub to: String,
    /// Date, Unix seconds.
    pub date_unix: Option<i64>,
    /// Body text (truncated).
    pub text: String,
    /// Attachment names.
    pub attachments: Vec<String>,
    /// Extracted attachment text (only when indexed with it on).
    pub attachment_text: String,
}

#[derive(Serialize, Deserialize)]
struct MailIndexFile {
    source: String,
    source_size: u64,
    entries: Vec<MailIndexEntry>,
}

/// The index file for one archive, in the settings folder.
pub(crate) fn index_file(source: &Path) -> Option<PathBuf> {
    let dir = crate::paths::roaming_file("navix-mail-index")?;
    // FNV-1a of the source path: stable, no dependency.
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in source.to_string_lossy().to_ascii_lowercase().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Some(dir.join(format!("{hash:016x}.json")))
}

fn build_index(
    path: &Path,
    summaries: &[MailSummary],
    attachment_text: bool,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> (String, Vec<SkippedProtected>) {
    let Some(file) = index_file(path) else {
        return (
            "No settings folder for the mail index.".to_string(),
            Vec::new(),
        );
    };
    let mut entries = Vec::new();
    let mut skipped = Vec::new();
    let mut errors = 0usize;
    for (index, summary) in summaries.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return (
                format!(
                    "Indexing cancelled after {} of {} message(s); no index written.",
                    index,
                    summaries.len()
                ),
                skipped,
            );
        }
        if index % 25 == 0 {
            progress(index, summaries.len());
        }
        let Ok(message) = arke_core::mail::read_message(path, summary.id) else {
            errors += 1;
            continue;
        };
        if message.encrypted {
            skipped.push(SkippedProtected {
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
        let mut attach_text = String::new();
        if attachment_text {
            for attachment in &message.attachments {
                if attachment.embedded {
                    continue;
                }
                if let Ok(AttachmentContent::Bytes { name, bytes }) =
                    arke_core::mail::read_attachment(path, summary.id, attachment.node)
                {
                    match arke_core::content::extract_text(&name, &bytes, 16_384, cancel) {
                        Ok(Some(text)) => {
                            attach_text.push_str(&name);
                            attach_text.push_str(": ");
                            attach_text.push_str(&text);
                            attach_text.push('\n');
                        }
                        Ok(None) => {}
                        Err(kind) => skipped.push(SkippedProtected {
                            path: PathBuf::from(format!(
                                "{} › {} › {}",
                                path.display(),
                                summary.subject,
                                name
                            )),
                            kind,
                        }),
                    }
                }
            }
        }
        entries.push(MailIndexEntry {
            source: path.to_string_lossy().into_owned(),
            message_id: summary.id,
            folder: summary.folder_path.clone(),
            subject: summary.subject.clone(),
            from: if message.from.is_empty() {
                summary.from.clone()
            } else {
                message.from.clone()
            },
            to: message.to.join("; "),
            date_unix: summary.date_unix,
            text: message.body.chars().take(16_384).collect(),
            attachments: message.attachments.iter().map(|a| a.name.clone()).collect(),
            attachment_text: attach_text.chars().take(32_768).collect(),
        });
    }
    progress(summaries.len(), summaries.len());
    let index = MailIndexFile {
        source: path.to_string_lossy().into_owned(),
        source_size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        entries,
    };
    let count = index.entries.len();
    let written = (|| -> Result<(), String> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string(&index).map_err(|e| e.to_string())?;
        std::fs::write(&file, json).map_err(|e| e.to_string())
    })();
    match written {
        Ok(()) => (
            format!(
                "Indexed {count} message(s) for global search (Include mail).{}{}",
                if errors > 0 {
                    format!(" {errors} unreadable.")
                } else {
                    String::new()
                },
                if skipped.is_empty() {
                    String::new()
                } else {
                    format!(" {} password-protected item(s) skipped.", skipped.len())
                }
            ),
            skipped,
        ),
        Err(error) => (format!("Index failed: {error}"), skipped),
    }
}

/// Searches every mail index for `query` (unified search, Feature 5).
/// Background thread; returns (hits with snippets, archives searched).
pub(crate) fn search_indexes(query: &str, cancel: &AtomicBool) -> Vec<(MailIndexEntry, String)> {
    let terms: Vec<String> = query
        .split_whitespace()
        .filter(|t| !t.contains(':'))
        .map(|t| t.trim_matches('"').to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let Some(dir) = crate::paths::roaming_file("navix-mail-index") else {
        return Vec::new();
    };
    let mut hits = Vec::new();
    let Ok(read) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    for entry in read.flatten() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if entry.path().extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        let Ok(index) = serde_json::from_slice::<MailIndexFile>(&bytes) else {
            continue;
        };
        // A stale index (source changed size) is left out rather than
        // pointing at messages that may have moved.
        let source = Path::new(&index.source);
        if std::fs::metadata(source).map(|m| m.len()).unwrap_or(0) != index.source_size {
            continue;
        }
        for item in index.entries {
            let haystack = format!(
                "{} {} {} {} {} {}",
                item.subject,
                item.from,
                item.to,
                item.text,
                item.attachments.join(" "),
                item.attachment_text
            )
            .to_ascii_lowercase();
            if terms.iter().all(|t| haystack.contains(t)) {
                let snippet = terms
                    .first()
                    .and_then(|term| {
                        item.text
                            .lines()
                            .chain(item.attachment_text.lines())
                            .find(|line| line.to_ascii_lowercase().contains(term))
                            .map(|line| line.trim().chars().take(140).collect::<String>())
                    })
                    .unwrap_or_default();
                hits.push((item, snippet));
                if hits.len() >= 200 {
                    return hits;
                }
            }
        }
    }
    hits
}

// ── Rendering ────────────────────────────────────────────────────────────

impl Explorer {
    pub(super) fn render_mail_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Subscribe the search box once (Enter runs the search).
        let needs_sub = self
            .mail
            .as_ref()
            .is_some_and(|m| m._subscriptions.is_empty());
        if needs_sub && let Some(mail) = &self.mail {
            let input = mail.search_input.clone();
            let sub = cx.subscribe_in(
                &input,
                window,
                |this: &mut Self, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Confirm) {
                        this.mail_search(cx);
                    }
                },
            );
            if let Some(mail) = &mut self.mail {
                mail._subscriptions.push(sub);
            }
        }
        let Some(mail) = &self.mail else {
            return div().into_any_element();
        };
        let title = mail
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| mail.path.display().to_string());
        let mut root = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(theme::s_8())
            .p(theme::s_12())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .flex_wrap()
                    .child(
                        Button::new("mail-back", "← Back to files")
                            .key_stop()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.mail_close(cx);
                            })),
                    )
                    .child(
                        div()
                            .text_size(theme::fs_14())
                            .text_color(theme::text())
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(theme::fs_12())
                            .text_color(theme::text_subtle())
                            .child(mail.path.display().to_string()),
                    ),
            );
        // Toolbar: index, vault, export (each behind its toggle).
        let mut toolbar = div().flex().items_center().gap(theme::s_8()).flex_wrap();
        toolbar = toolbar
            .child(
                Button::new("mail-index", "Index for global search")
                    .key_stop()
                    .disabled(mail.info.is_none() || mail.job.is_some())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.mail_build_index(cx);
                    })),
            )
            .child(
                Button::new("mail-index-remove", "Remove index")
                    .key_stop()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.mail_remove_index(cx);
                    })),
            )
            .child(
                Checkbox::new(
                    "mail-index-attach-text",
                    "Include attachment text in index",
                    mail.index_attachment_text,
                )
                .key_stop()
                .disabled(!self.display.content_search)
                .on_toggle({
                    let this = cx.entity();
                    move |checked, _, cx| {
                        let _ = this.update(cx, |this, cx| {
                            if let Some(mail) = &mut this.mail {
                                mail.index_attachment_text = checked;
                            }
                            cx.notify();
                        });
                    }
                }),
            );
        if self.display.attachment_vault {
            toolbar = toolbar.child(
                Button::new(
                    "mail-vault-toggle",
                    if mail.mode == Mode::Vault {
                        "Back to mail"
                    } else {
                        "Attachment vault"
                    },
                )
                .key_stop()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    let to_vault = this.mail.as_ref().is_some_and(|m| m.mode == Mode::Mail);
                    if to_vault {
                        this.mail_open_vault(cx);
                    } else if let Some(mail) = &mut this.mail {
                        mail.mode = Mode::Mail;
                        cx.notify();
                    }
                })),
            );
        }
        if self.display.mail_export {
            for (id, label, kind) in [
                ("mail-export-eml", "Export .eml", ExportKind::Eml),
                ("mail-export-msg", "Export .msg (partial)", ExportKind::Msg),
                ("mail-export-pdf", "PDF bundle", ExportKind::Pdf),
                ("mail-export-xlsx", "Excel register", ExportKind::Xlsx),
                ("mail-export-csv", "CSV register", ExportKind::Csv),
            ] {
                toolbar = toolbar.child(Button::new(id, label).key_stop().on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        this.mail_export(kind, window, cx);
                    },
                )));
            }
        }
        root = root.child(toolbar);
        // Search bar.
        root = root.child(
            div()
                .flex()
                .items_center()
                .gap(theme::s_8())
                .flex_wrap()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(field(&mail.search_input, window, cx)),
                )
                .child(
                    Button::new("mail-search", "Search")
                        .variant(ButtonVariant::Primary)
                        .key_stop()
                        .disabled(mail.info.is_none() || mail.job.is_some())
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.mail_search(cx);
                        })),
                )
                .child(
                    Button::new("mail-search-clear", "Clear")
                        .key_stop()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if let Some(mail) = &mut this.mail {
                                mail.hits = None;
                                mail.status = "Search cleared.".to_string();
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Checkbox::new(
                        "mail-search-attachments",
                        "Search attachment contents",
                        mail.search_attachments,
                    )
                    .key_stop()
                    .disabled(!self.display.content_search)
                    .on_toggle({
                        let this = cx.entity();
                        move |checked, _, cx| {
                            let _ = this.update(cx, |this, cx| {
                                if let Some(mail) = &mut this.mail {
                                    mail.search_attachments = checked;
                                }
                                cx.notify();
                            });
                        }
                    }),
                ),
        );
        if !self.display.content_search {
            root = root.child(
                div()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_subtle())
                    .child(
                        "Attachment contents are not searched: content search (Feature 1) is off \
                         in Settings > Features.",
                    ),
            );
        }
        // Progress + cancel.
        if let Some(job) = &mail.job {
            root = root.child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .text_size(theme::fs_12())
                            .text_color(theme::text_muted())
                            .child(if job.total > 0 {
                                format!("{}… {}/{}", job.label, job.done, job.total)
                            } else {
                                format!("{}… {}", job.label, job.done)
                            }),
                    )
                    .child(
                        Button::new("mail-job-cancel", "Cancel")
                            .key_stop()
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.mail_cancel_job(cx);
                            })),
                    ),
            );
        }
        root = root.child(
            div()
                .text_size(theme::fs_12())
                .text_color(theme::text_muted())
                .child(mail.status.clone()),
        );
        if mail.mode == Mode::Vault {
            root = root.child(self.render_mail_vault(cx));
        } else {
            root = root.child(self.render_mail_columns(cx));
        }
        root.into_any_element()
    }

    fn render_mail_columns(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(mail) = &self.mail else {
            return div().into_any_element();
        };
        let Some(info) = mail.info.clone() else {
            return div()
                .text_size(theme::fs_13())
                .text_color(theme::text_muted())
                .child(if mail.error.is_some() {
                    "This archive could not be opened (see above). It is untouched."
                } else {
                    "Listing folders and messages…"
                })
                .into_any_element();
        };
        // Folders.
        let mut folders = div()
            .id("mail-folders")
            .flex()
            .flex_col()
            .w(theme::s_12() * 18.0)
            .min_w_0()
            .overflow_y_scroll();
        folders = folders.child(self.mail_folder_row(None, "All mail", info.messages.len(), 0, cx));
        for folder in &info.folders {
            folders = folders.child(self.mail_folder_row(
                Some(folder.id),
                &folder.name,
                folder.count,
                folder.depth,
                cx,
            ));
        }
        // Mail list.
        let rows: Vec<(MailSummary, Option<String>)> = if let Some(hits) = &mail.hits {
            hits.iter()
                .filter_map(|hit| {
                    info.messages
                        .iter()
                        .find(|m| m.id == hit.summary.id)
                        .map(|m| (m.clone(), Some(hit.snippet.clone())))
                })
                .collect()
        } else {
            info.messages
                .iter()
                .filter(|m| mail.folder_id.is_none_or(|id| m.folder_id == id))
                .map(|m| (m.clone(), None))
                .collect()
        };
        let total_rows = rows.len();
        let mut list = div()
            .id("mail-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .overflow_y_scroll();
        if total_rows > MAX_ROWS {
            list = list.child(
                div()
                    .p(theme::s_8())
                    .text_size(theme::fs_12())
                    .text_color(theme::text_subtle())
                    .child(format!(
                        "Showing first {MAX_ROWS} of {total_rows}; search to narrow."
                    )),
            );
        }
        for (summary, snippet) in rows.into_iter().take(MAX_ROWS) {
            list = list.child(self.mail_row(summary, snippet, cx));
        }
        if total_rows == 0 {
            list = list.child(
                div()
                    .p(theme::s_8())
                    .text_size(theme::fs_13())
                    .text_color(theme::text_muted())
                    .child("No messages here."),
            );
        }
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .gap(theme::s_8())
            .child(
                div()
                    .flex()
                    .min_h_0()
                    .rounded(theme::r_8())
                    .border_1()
                    .border_color(theme::line())
                    .child(folders),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .rounded(theme::r_8())
                    .border_1()
                    .border_color(theme::line())
                    .child(list),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .rounded(theme::r_8())
                    .border_1()
                    .border_color(theme::line())
                    .child(self.render_mail_reading(cx)),
            )
            .into_any_element()
    }

    fn mail_folder_row(
        &self,
        id: Option<u32>,
        name: &str,
        count: usize,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self
            .mail
            .as_ref()
            .is_some_and(|m| m.folder_id == id && m.hits.is_none());
        div()
            .id(gpui::ElementId::Name(
                format!("mail-folder-{}", id.unwrap_or(0)).into(),
            ))
            .flex()
            .items_center()
            .gap(theme::s_4())
            .px(theme::s_8())
            .py(theme::s_4())
            .pl(theme::s_8() + theme::s_12() * depth as f32)
            .when(selected, |d| d.bg(theme::signal_wash()))
            .hover(|d| d.bg(theme::wash()))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(mail) = &mut this.mail {
                    mail.folder_id = id;
                    mail.hits = None;
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs_13())
                    .text_color(theme::text())
                    .child(name.to_string()),
            )
            .child(
                div()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_subtle())
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    fn mail_row(
        &self,
        summary: MailSummary,
        snippet: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = summary.id;
        let selected = self.mail.as_ref().is_some_and(|m| m.selected == Some(id));
        let checked = self.mail.as_ref().is_some_and(|m| m.checked.contains(&id));
        let subject = if summary.subject.is_empty() {
            "(no subject)".to_string()
        } else {
            summary.subject.clone()
        };
        let meta = format!(
            "{}{}{}",
            summary.from,
            summary
                .date_unix
                .map(|d| format!(" · {}", format_date(d)))
                .unwrap_or_default(),
            if summary.has_attachments {
                " · 📎"
            } else {
                ""
            }
        );
        let mut row = div()
            .id(gpui::ElementId::Name(format!("mail-row-{id}").into()))
            .flex()
            .flex_col()
            .gap(theme::s_4())
            .px(theme::s_8())
            .py(theme::s_4())
            .when(selected, |d| d.bg(theme::signal_wash()))
            .hover(|d| d.bg(theme::wash()))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mail_select(id, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .child(
                        Checkbox::new(
                            gpui::ElementId::Name(format!("mail-check-{id}").into()),
                            "Export",
                            checked,
                        )
                        .key_stop()
                        .on_toggle({
                            let this = cx.entity();
                            move |on, _, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    if let Some(mail) = &mut this.mail {
                                        if on {
                                            mail.checked.insert(id);
                                        } else {
                                            mail.checked.remove(&id);
                                        }
                                    }
                                    cx.notify();
                                });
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
                            .child(subject),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_muted())
                    .child(meta),
            );
        if let Some(snippet) = snippet.filter(|s| !s.is_empty()) {
            row = row.child(
                div()
                    .truncate()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_subtle())
                    .child(snippet),
            );
        }
        row.into_any_element()
    }

    fn render_mail_reading(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(mail) = &self.mail else {
            return div().into_any_element();
        };
        let embedded_depth = mail.embedded.len();
        let message = mail.embedded.last().or(mail.message.as_ref());
        let Some(message) = message else {
            return div()
                .p(theme::s_12())
                .text_size(theme::fs_13())
                .text_color(theme::text_muted())
                .child(if mail.selected.is_some() {
                    "Opening message…"
                } else {
                    "Select a message to read it."
                })
                .into_any_element();
        };
        let message_id = mail.selected.unwrap_or(0);
        let mut pane = div()
            .id("mail-reading")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(theme::s_4())
            .p(theme::s_12())
            .overflow_y_scroll();
        if embedded_depth > 0 {
            pane = pane.child(
                Button::new("mail-embedded-back", "← Back to parent message")
                    .key_stop()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(mail) = &mut this.mail {
                            mail.embedded.pop();
                        }
                        cx.notify();
                    })),
            );
        }
        pane = pane
            .child(
                div()
                    .text_size(theme::fs_14())
                    .text_color(theme::text())
                    .child(if message.subject.is_empty() {
                        "(no subject)".to_string()
                    } else {
                        message.subject.clone()
                    }),
            )
            .child(mail_meta_line("From", &message.from))
            .child(mail_meta_line("To", &message.to.join("; ")));
        if !message.cc.is_empty() {
            pane = pane.child(mail_meta_line("Cc", &message.cc.join("; ")));
        }
        if let Some(date) = message.date_unix {
            pane = pane.child(mail_meta_line(
                "Date",
                &format!("{} UTC", format_date(date)),
            ));
        }
        if message.encrypted {
            pane = pane.child(
                div()
                    .text_size(theme::fs_13())
                    .text_color(theme::text_muted())
                    .child(
                        "This message is encrypted or rights-protected (S/MIME/IRM); NAVIX \
                         cannot read its body without the key.",
                    ),
            );
        }
        // Attachment chips.
        for attachment in &message.attachments {
            let node = attachment.node;
            let name = attachment.name.clone();
            let label = format!(
                "📎 {} ({}){}",
                name,
                human_size(attachment.size),
                if attachment.embedded {
                    " · attached mail"
                } else {
                    ""
                }
            );
            let mut chip = div()
                .flex()
                .items_center()
                .gap(theme::s_4())
                .flex_wrap()
                .px(theme::s_8())
                .py(theme::s_4())
                .rounded(theme::r_8())
                .bg(theme::wash())
                .child(
                    div()
                        .text_size(theme::fs_12())
                        .text_color(theme::text())
                        .child(label),
                );
            if embedded_depth == 0 {
                if attachment.embedded {
                    chip = chip.child(
                        Button::new(
                            gpui::ElementId::Name(format!("mail-att-open-{node}").into()),
                            "Open mail",
                        )
                        .key_stop()
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                this.mail_attachment_action(
                                    message_id,
                                    node,
                                    String::new(),
                                    AttachAction::Embedded,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    );
                } else {
                    let open_name = name.clone();
                    chip = chip.child(
                        Button::new(
                            gpui::ElementId::Name(format!("mail-att-open-{node}").into()),
                            "Open",
                        )
                        .key_stop()
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                this.mail_attachment_action(
                                    message_id,
                                    node,
                                    open_name.clone(),
                                    AttachAction::Open,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    );
                }
                for (suffix, label, action) in [
                    ("extract", "Extract", AttachAction::Extract),
                    ("copy", "Copy", AttachAction::Copy),
                    ("basket", "Basket", AttachAction::Basket),
                ] {
                    let action_name = name.clone();
                    chip = chip.child(
                        Button::new(
                            gpui::ElementId::Name(format!("mail-att-{suffix}-{node}").into()),
                            label,
                        )
                        .key_stop()
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                this.mail_attachment_action(
                                    message_id,
                                    node,
                                    action_name.clone(),
                                    action,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    );
                }
            }
            pane = pane.child(chip);
        }
        let body: String = message.body.chars().take(200_000).collect();
        pane = pane.child(
            div()
                .mt(theme::s_8())
                .text_size(theme::fs_13())
                .text_color(theme::text())
                .child(body),
        );
        pane.into_any_element()
    }

    fn render_mail_vault(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(mail) = &self.mail else {
            return div().into_any_element();
        };
        let mut root = div().flex().flex_col().flex_1().min_h_0().gap(theme::s_8());
        let mut groups = div().flex().items_center().gap(theme::s_8()).flex_wrap();
        for (id, label, group) in [
            ("mail-vault-type", "By type", VaultGroup::Type),
            ("mail-vault-sender", "By sender", VaultGroup::Sender),
            ("mail-vault-year", "By year", VaultGroup::Year),
        ] {
            groups = groups.child(
                Button::new(id, label)
                    .variant(if mail.vault_group == group {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Standard
                    })
                    .key_stop()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(mail) = &mut this.mail {
                            mail.vault_group = group;
                        }
                        cx.notify();
                    })),
            );
        }
        groups = groups.child(
            Button::new("mail-vault-extract", "Extract selected")
                .key_stop()
                .disabled(mail.vault_checked.is_empty())
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.mail_extract_vault_selected(window, cx);
                })),
        );
        root = root.child(groups);
        let mut grouped: BTreeMap<String, Vec<VaultItem>> = BTreeMap::new();
        for item in &mail.vault_items {
            let key = match mail.vault_group {
                VaultGroup::Type => item
                    .name
                    .rsplit_once('.')
                    .map(|(_, ext)| ext.to_ascii_lowercase())
                    .filter(|ext| !ext.is_empty() && ext.len() <= 10)
                    .unwrap_or_else(|| "(no extension)".to_string()),
                VaultGroup::Sender => {
                    if item.sender.is_empty() {
                        "(unknown sender)".to_string()
                    } else {
                        item.sender.clone()
                    }
                }
                VaultGroup::Year => item
                    .date_unix
                    .map(|d| format_date(d)[..4].to_string())
                    .unwrap_or_else(|| "(no date)".to_string()),
            };
            grouped.entry(key).or_default().push(item.clone());
        }
        let mut list = div()
            .id("mail-vault-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .rounded(theme::r_8())
            .border_1()
            .border_color(theme::line());
        if mail.vault_items.is_empty() {
            list = list.child(
                div()
                    .p(theme::s_12())
                    .text_size(theme::fs_13())
                    .text_color(theme::text_muted())
                    .child(if mail.vault_loaded {
                        "No attachments in this archive."
                    } else {
                        "Collecting attachments…"
                    }),
            );
        }
        let mut shown = 0usize;
        for (group, items) in grouped {
            list = list.child(
                div()
                    .px(theme::s_8())
                    .py(theme::s_4())
                    .bg(theme::wash_strong())
                    .text_size(theme::fs_13())
                    .text_color(theme::text())
                    .child(format!("{group} · {}", items.len())),
            );
            for item in items {
                if shown >= MAX_ROWS {
                    break;
                }
                shown += 1;
                let key = (item.message_id, item.node);
                let checked = mail.vault_checked.contains(&key);
                let label = format!(
                    "{} ({}) — {} · {}",
                    item.name,
                    human_size(item.size),
                    item.subject,
                    item.sender
                );
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme::s_8())
                        .px(theme::s_8())
                        .py(theme::s_4())
                        .child(
                            Checkbox::new(
                                gpui::ElementId::Name(
                                    format!("mail-vault-{}-{}", item.message_id, item.node).into(),
                                ),
                                label.clone(),
                                checked,
                            )
                            .key_stop()
                            .on_toggle({
                                let this = cx.entity();
                                move |on, _, cx| {
                                    let _ = this.update(cx, |this, cx| {
                                        if let Some(mail) = &mut this.mail {
                                            if on {
                                                mail.vault_checked.insert(key);
                                            } else {
                                                mail.vault_checked.remove(&key);
                                            }
                                        }
                                        cx.notify();
                                    });
                                }
                            }),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(theme::fs_12())
                                .text_color(theme::text_muted())
                                .child(item.folder_path.clone()),
                        ),
                );
            }
        }
        root.child(list).into_any_element()
    }
}

fn mail_meta_line(label: &str, value: &str) -> AnyElement {
    div()
        .flex()
        .gap(theme::s_8())
        .child(
            div()
                .w(theme::s_12() * 4.0)
                .text_size(theme::fs_12())
                .text_color(theme::text_subtle())
                .child(label.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(theme::fs_12())
                .text_color(theme::text_muted())
                .child(value.to_string()),
        )
        .into_any_element()
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

// ── Unified search (Feature 5) ───────────────────────────────────────────

impl Explorer {
    /// The Include mail switch in the search panel.
    pub(super) fn toggle_include_mail(&mut self, cx: &mut Context<Self>) {
        if !self.display.unified_search || !self.display.pst_ost_mail {
            return;
        }
        self.search.include_mail = !self.search.include_mail;
        self.update_mail_search(cx);
        cx.notify();
    }

    /// Searches the mail indexes for the current query, in the background.
    /// Called on query change and on the Include mail toggle; stale
    /// generations drop. Nothing runs while the switch or either feature
    /// is off.
    pub(super) fn update_mail_search(&mut self, cx: &mut Context<Self>) {
        self.search.mail_generation += 1;
        let generation = self.search.mail_generation;
        if !self.search.include_mail
            || !self.display.unified_search
            || !self.display.pst_ost_mail
            || !self.search.mode
            || self.query.trim().is_empty()
        {
            self.search.mail_results.clear();
            return;
        }
        let query = self.query.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = flume::bounded::<Vec<(MailIndexEntry, String)>>(1);
        spawn_thread("mail-index-search", move || {
            let _ = tx.send(search_indexes(&query, &cancel));
        });
        cx.spawn(async move |this, cx| {
            if let Ok(hits) = rx.recv_async().await {
                let _ = this.update(cx, |this, cx| {
                    if this.search.mail_generation == generation {
                        this.search.mail_results = hits;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// The grouped Mail results above the file/archive results (unified
    /// search). A click opens the archive at that message.
    pub(super) fn render_mail_results(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.search.mode
            || !self.search.include_mail
            || !self.display.unified_search
            || !self.display.pst_ost_mail
            || self.search.mail_results.is_empty()
        {
            return None;
        }
        let hits = self.search.mail_results.clone();
        let mut group = div()
            .flex()
            .flex_col()
            .mx(theme::s_8())
            .mt(theme::s_8())
            .rounded(theme::r_8())
            .border_1()
            .border_color(theme::line())
            .child(
                div()
                    .px(theme::s_8())
                    .py(theme::s_4())
                    .bg(theme::wash_strong())
                    .text_size(theme::fs_13())
                    .text_color(theme::text())
                    .child(format!("Mail · {} (files & archives below)", hits.len())),
            );
        for (index, (entry, snippet)) in hits.into_iter().take(50).enumerate() {
            let source = PathBuf::from(&entry.source);
            let message_id = entry.message_id;
            let archive = source
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let meta = format!(
                "{} · {} › {}{}",
                entry.from,
                archive,
                entry.folder,
                entry
                    .date_unix
                    .map(|d| format!(" · {}", format_date(d)))
                    .unwrap_or_default()
            );
            let mut row = div()
                .id(gpui::ElementId::Name(format!("mail-result-{index}").into()))
                .flex()
                .flex_col()
                .gap(theme::s_4())
                .px(theme::s_8())
                .py(theme::s_4())
                .hover(|d| d.bg(theme::wash()))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_mail_archive(source.clone(), Some(message_id), cx);
                }))
                .child(
                    div()
                        .truncate()
                        .text_size(theme::fs_13())
                        .text_color(theme::text())
                        .child(if entry.subject.is_empty() {
                            "(no subject)".to_string()
                        } else {
                            entry.subject.clone()
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(theme::fs_12())
                        .text_color(theme::text_muted())
                        .child(meta),
                );
            if !snippet.is_empty() {
                row = row.child(
                    div()
                        .truncate()
                        .text_size(theme::fs_12())
                        .text_color(theme::text_subtle())
                        .child(snippet),
                );
            }
            group = group.child(row);
        }
        Some(group.into_any_element())
    }
}
