// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX Feature 2: the password-skipped report. A content search collects
//! the password-protected PDFs, Office files and archive entries it had to
//! skip and, once it finishes, says how many there were. Nobody is ever
//! prompted mid-scan. Clicking "View skipped" lists them and asks for a
//! password; re-searching then looks in just those files:
//!
//! - PDFs are decrypted with the password (lopdf) and searched.
//! - Archive entries reuse the existing archive unlock flow: the archive's
//!   password is asked for (and remembered for the session, as elsewhere),
//!   then the entries are searched.
//! - Encrypted Office files cannot be decrypted here (no OOXML decryptor),
//!   so they stay reported as skipped; the dialog says so.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use arke_core::content::{ContentMatcher, ContentOutcome, PasswordKind, SkippedProtected};
use gpui::{AnyElement, Context, Entity, Window, prelude::*};

use super::{Explorer, NoticeAction, spawn_thread};
use crate::archive_password::{ArchivePasswordDialog, ArchivePasswordEvent};

impl Explorer {
    /// Records the skipped files of a finished content search and shows the
    /// "N skipped" notice once per search (`key` tells searches apart).
    pub(super) fn note_skipped(
        &mut self,
        items: Vec<SkippedProtected>,
        needle: &str,
        key: String,
        cx: &mut Context<Self>,
    ) {
        if !self.display.password_skipped_report || !self.display.content_search {
            self.search.skipped.clear();
            return;
        }
        self.search.skipped = items;
        self.search.skipped_needle = needle.to_owned();
        if self.search.skipped.is_empty()
            || self.search.skipped_shown_for.as_deref() == Some(key.as_str())
        {
            return;
        }
        self.search.skipped_shown_for = Some(key);
        let count = self.search.skipped.len();
        let text = format!(
            "{count} password-protected file(s) were skipped by content search."
        );
        let weak = cx.weak_entity();
        self.notice.text = Some(text.clone());
        self.notice.actions = vec![NoticeAction {
            text,
            label: "View skipped".into(),
            run: Rc::new(move |cx| {
                let _ = weak.update(cx, |this, cx| this.open_skipped_dialog(cx));
            }),
        }];
        cx.notify();
    }

    /// The skipped list with a password field, over this pane. The dialog
    /// needs a window for its input focus; it is created on the next frame
    /// through `pending_skipped_dialog` when none is at hand here.
    fn open_skipped_dialog(&mut self, cx: &mut Context<Self>) {
        // The notice action runs without a window; ask the next render,
        // which has one, to open it.
        self.search.skipped_dialog_wanted = true;
        cx.notify();
    }

    /// Opens the skipped dialog when asked for, from render (which has the
    /// window the dialog's password field focuses in).
    pub(super) fn render_skipped_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if std::mem::take(&mut self.search.skipped_dialog_wanted)
            && self.skipped_dialog.is_none()
            && !self.search.skipped.is_empty()
        {
            let office = self
                .search
                .skipped
                .iter()
                .filter(|s| s.kind == PasswordKind::Office)
                .count();
            let mut intro = format!(
                "{} password-protected file(s) were skipped. Enter a password to re-search just these files for \"{}\".",
                self.search.skipped.len(),
                self.search.skipped_needle
            );
            if office > 0 {
                intro.push_str(&format!(
                    " {office} Office file(s) cannot be decrypted here and will stay skipped."
                ));
            }
            let lines: Vec<String> = self
                .search
                .skipped
                .iter()
                .map(|s| format!("[{}] {}", s.kind.label(), s.path.display()))
                .collect();
            let dialog = cx.new(|cx| {
                ArchivePasswordDialog::new("skipped".into(), false, window, cx)
                    .for_skipped(intro, lines)
            });
            let events = cx.subscribe_in(&dialog, window, Self::on_skipped_dialog);
            self.skipped_dialog = Some((dialog, events));
        }
        self.skipped_dialog
            .as_ref()
            .map(|(dialog, _)| dialog.clone().into_any_element())
    }

    fn on_skipped_dialog(
        &mut self,
        _: &Entity<ArchivePasswordDialog>,
        event: &ArchivePasswordEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let password = match event {
            ArchivePasswordEvent::Submit(password) => Some(password.clone()),
            ArchivePasswordEvent::Closed => None,
        };
        self.skipped_dialog = None;
        if let Some(password) = password {
            self.research_skipped(password, cx);
        }
        cx.notify();
    }

    /// Re-searches only the skipped files with `password`, in the
    /// background: PDFs with it directly, archive entries after the
    /// existing unlock flow (which asks for the archive's own password and
    /// remembers it for the session), Office files reported as still
    /// skipped. The password itself is never stored or logged.
    fn research_skipped(&mut self, password: String, cx: &mut Context<Self>) {
        let items = self.search.skipped.clone();
        let needle = self.search.skipped_needle.clone();
        if items.is_empty() || needle.is_empty() {
            return;
        }
        let Some(matcher) = ContentMatcher::new(&needle) else {
            return;
        };
        let fs = Arc::clone(&self.services.fs);
        let shell = Arc::clone(&self.services.shell);
        self.notice.text = Some(format!(
            "Re-searching {} skipped file(s)…",
            items.len()
        ));
        self.notice.actions.clear();
        cx.notify();
        let (tx, rx) = flume::bounded::<String>(1);
        spawn_thread("skipped-research", move || {
            let cancel = AtomicBool::new(false);
            let mut matched: Vec<String> = Vec::new();
            let mut still: Vec<String> = Vec::new();
            for item in &items {
                // Archive entries: unlock through the existing flow first
                // (asks for the archive password, reuses a remembered one).
                if item.kind == PasswordKind::Archive {
                    let _ = shell.unlock_archive(&item.path);
                }
                let outcome = matcher.find_in_outcome(
                    &*fs,
                    &item.path,
                    Some(&password),
                    &cancel,
                );
                match outcome {
                    ContentOutcome::Match(line) => {
                        matched.push(format!("{} — {line}", item.path.display()));
                    }
                    ContentOutcome::Protected(kind) => {
                        still.push(format!(
                            "[{}] {}",
                            kind.label(),
                            item.path.display()
                        ));
                    }
                    ContentOutcome::NoMatch => {}
                }
            }
            let mut text = format!(
                "Skipped re-search: {} match(es), {} still protected, {} searched without a match.",
                matched.len(),
                still.len(),
                items.len() - matched.len() - still.len()
            );
            for line in matched.iter().take(10) {
                text.push_str(&format!("\n{line}"));
            }
            if matched.len() > 10 {
                text.push_str(&format!("\n…and {} more match(es).", matched.len() - 10));
            }
            for line in still.iter().take(5) {
                text.push_str(&format!("\nStill skipped: {line}"));
            }
            let _ = tx.send(text);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(text) = rx.recv_async().await {
                let _ = this.update(cx, |this, cx| {
                    this.notice.text = Some(text);
                    this.notice.actions.clear();
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
