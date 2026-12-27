//! NAVIX productivity features: picker lists (frecency jump, undo history,
//! saved searches, folder templates, clipboard history, tab groups, macros,
//! basket) built on the palette, and the dispatch of their rows.
//!
//! Speed rule: every list is built from state already in memory when the user
//! presses the key; nothing here scans, hashes, indexes or watches in the
//! background. File work runs through the existing operation queue
//! (progress + cancel + conflicts) when the user picks an action.

use std::path::PathBuf;

use arke_core::NavKind;
use gpui::{Context, Window, prelude::*};

use super::{
    AddToBasket, BackupSync, Basket, BasketPersistToggle, BatchConvert, ClipboardHistory,
    ClipboardSnippets, CloseTabGroup, CompareSelection, CopyMarkdownLink, DeleteFolderTemplate,
    DeleteMacro, DeleteSavedSearch, DeleteTabGroup, DuplicateFinderAdvanced, ExtractTextTables,
    FolderTemplates, FolderTreemap, FrecencyJump, MacroRecordStart, MacroRecordStop, Macros,
    NewSearchCollection, OpenInVsCode, OrganizeSavedSearches, RenameWithDate, SaveCurrentSearch,
    SaveTabGroup, SavedSearches, SelectByExtension, ShareLan, ShareStatus, SmartRename, TabGroups,
    TemplateFromCurrentFolder, UndoHistoryList, WatchRules, Workspace,
};

/// The LAN share dialog/state. Sharing always opens this dialog
/// directly (QR + link + expiry/password + copy + stop); closing the
/// dialog keeps the share running behind a status indicator that
/// reopens it. Only Stop (or expiry) ends the share. Before the
/// server starts, with Feature 17 on, the dialog is the setup form
/// (expiry minutes + optional password).
pub(crate) struct ShareState {
    share: Option<crate::navix::LanShare>,
    qr: Option<std::sync::Arc<gpui::Image>>,
    dialog_open: bool,
    pending_paths: Vec<PathBuf>,
    expiry: gpui::Entity<crate::text_input::TextInput>,
    password: gpui::Entity<crate::text_input::TextInput>,
    error: Option<String>,
}
use crate::palette::{Candidate, LocationPalette, Source, Target};

/// One picker row: what it says, and the encoded action choosing it runs.
pub(super) struct PickRow {
    pub(super) label: String,
    pub(super) action: String,
}

impl PickRow {
    pub(super) fn new(label: impl Into<String>, action: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            action: action.into(),
        }
    }
}

impl Workspace {
    /// Shows a NAVIX picker over the window. `keep_order` keeps the rows'
    /// own order (frecency, history) while typing only filters them.
    pub(super) fn show_navix_picker(
        &mut self,
        title: &str,
        rows: Vec<PickRow>,
        keep_order: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.open.is_some() {
            return;
        }
        let candidates = rows
            .into_iter()
            .map(|row| Candidate {
                label: row.label,
                icon: None,
                target: Target::Navix(row.action),
                source: Source::Navix,
            })
            .collect();
        let shell = std::sync::Arc::clone(&self.services.shell);
        let title = title.to_owned();
        let palette = cx.new(|cx| {
            LocationPalette::new_picker(title, candidates, keep_order, shell, window, cx)
        });
        let subscription = cx.subscribe_in(&palette, window, Self::on_palette_event);
        self.palette.open = Some((palette, subscription));
        cx.notify();
    }

    /// A notice in the active pane (the toast the file operations use).
    pub(super) fn navix_notice(&mut self, text: String, cx: &mut Context<Self>) {
        let view = self.active_view().clone();
        view.update(cx, |e, cx| {
            e.notice.text = Some(text);
            cx.notify();
        });
    }

    /// Whether feature `id` is off, saying so once (Settings > Features).
    /// Handlers check this first so a disabled feature's shortcut, menu row
    /// or palette command does nothing.
    pub(super) fn feature_off(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let on = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature(id);
        if !on {
            let title = crate::features::FEATURES
                .iter()
                .find(|d| d.id == id)
                .map_or(id, |d| d.title);
            self.navix_notice(format!("{title} is turned off in Settings > Features."), cx);
        }
        !on
    }

    /// Ctrl+J: jump to a folder by frecency — most-used first, learned from
    /// navigation (`search_history.rs` records every folder landed in; no
    /// indexing). Recent folders fill in behind the frecent ones. Enter
    /// navigates the active pane; Shift+Enter opens it in the other pane.
    pub(super) fn frecency_jump(
        &mut self,
        _: &FrecencyJump,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("frecency_jump", cx) {
            return;
        }
        let current = self.current_dir(cx);
        let mut seen: Vec<PathBuf> = Vec::new();
        let mut rows: Vec<PickRow> = Vec::new();
        let mut push = |path: PathBuf, rows: &mut Vec<PickRow>| {
            if path != current && !seen.contains(&path) {
                seen.push(path.clone());
                rows.push(PickRow::new(
                    arke_core::path::shown_text(&path),
                    format!("jump:{}", path.display()),
                ));
            }
        };
        for path in crate::search_history::SearchHistory::frecent_folders(cx) {
            push(path, &mut rows);
        }
        let recent = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .state
            .get()
            .recent
            .clone();
        for path in recent {
            push(path, &mut rows);
        }
        if rows.is_empty() {
            self.navix_notice(
                "No folders remembered yet — browse a few folders, then Ctrl+J jumps to them."
                    .into(),
                cx,
            );
            return;
        }
        self.show_navix_picker("Jump to folder (most used first)", rows, true, window, cx);
    }

    /// Undo history (Ctrl+Alt+Z, or palette "Undo history"): every undoable
    /// file operation, newest first; Enter undoes that one (move, rename,
    /// delete-to-recycle, copy, extract...). Ctrl+Z still undoes the latest.
    pub(super) fn undo_history_list(
        &mut self,
        _: &UndoHistoryList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("undo_history", cx) {
            return;
        }
        let entries = crate::explorer::Explorer::undo_history_list(cx);
        if entries.is_empty() {
            self.navix_notice("Nothing to undo yet.".into(), cx);
            return;
        }
        let rows = entries
            .into_iter()
            .map(|(id, label, blocked)| {
                let label = if blocked {
                    format!("{label} (cannot be undone)")
                } else {
                    label
                };
                PickRow::new(label, format!("undo:{id}"))
            })
            .collect();
        self.show_navix_picker("Undo history — Enter undoes", rows, true, window, cx);
    }

    /// Saved searches / smart filters (Ctrl+Alt+F): built-ins first, then the
    /// user's own. Enter runs it in the active pane, on open only.
    pub(super) fn saved_searches(
        &mut self,
        _: &SavedSearches,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("saved_searches", cx) {
            return;
        }
        let mut rows: Vec<PickRow> = crate::navix::builtin_searches()
            .iter()
            .enumerate()
            .map(|(ix, s)| {
                PickRow::new(
                    format!("[Built-in] {} — {}", s.name, s.query),
                    format!("search:b{ix}"),
                )
            })
            .collect();
        let mine = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_saved_searches
            .clone();
        for (ix, s) in mine.iter().enumerate() {
            let group = if s.collection.is_empty() {
                "Saved searches".to_owned()
            } else {
                s.collection.clone()
            };
            rows.push(PickRow::new(
                format!("[{group}] {} — {}", s.name, s.query),
                format!("search:{ix}"),
            ));
        }
        self.show_navix_picker("Saved searches — Enter runs", rows, false, window, cx);
    }

    /// Saves the search box's current query as a smart filter.
    pub(super) fn save_current_search(
        &mut self,
        _: &SaveCurrentSearch,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("saved_searches", cx) {
            return;
        }
        let (query, subfolders) = self.active_view().read(cx).current_search();
        if query.trim().is_empty() {
            self.navix_notice(
                "Type a search first (e.g. ext:pdf size:>10mb date:week), then save it.".into(),
                cx,
            );
            return;
        }
        let name = query.clone();
        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
            store.update(
                |s| {
                    // Re-saving a query keeps the collection it was put in.
                    let collection = s
                        .navix_saved_searches
                        .iter()
                        .find(|x| x.query == query)
                        .map_or_else(String::new, |x| x.collection.clone());
                    s.navix_saved_searches.retain(|x| x.query != query);
                    s.navix_saved_searches.push(crate::navix::SavedSearch {
                        name: name.clone(),
                        query: query.clone(),
                        subfolders,
                        collection,
                    });
                },
                cx,
            );
        });
        self.navix_notice(format!("Saved search: {query}"), cx);
    }

    pub(super) fn delete_saved_search(
        &mut self,
        _: &DeleteSavedSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("saved_searches", cx) {
            return;
        }
        let mine = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_saved_searches
            .clone();
        if mine.is_empty() {
            self.navix_notice("No saved searches of your own yet.".into(), cx);
            return;
        }
        let rows = mine
            .iter()
            .enumerate()
            .map(|(ix, s)| PickRow::new(format!("Delete: {}", s.name), format!("delsearch:{ix}")))
            .collect();
        self.show_navix_picker("Delete saved search", rows, false, window, cx);
    }

    /// Feature 6: pick a saved search, then the collection it goes in.
    pub(super) fn organize_saved_searches(
        &mut self,
        _: &OrganizeSavedSearches,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("saved_searches", cx)
            || self.feature_off("saved_search_collections", cx)
        {
            return;
        }
        let mine = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_saved_searches
            .clone();
        if mine.is_empty() {
            self.navix_notice(
                "No saved searches of your own yet — save one first, then organize it.".into(),
                cx,
            );
            return;
        }
        let rows = mine
            .iter()
            .enumerate()
            .map(|(ix, s)| {
                let group = if s.collection.is_empty() {
                    "ungrouped"
                } else {
                    &s.collection
                };
                PickRow::new(
                    format!("{} (now: {group})", s.name),
                    format!("organize:{ix}"),
                )
            })
            .collect();
        self.show_navix_picker(
            "Organize saved searches — pick a search",
            rows,
            false,
            window,
            cx,
        );
    }

    /// Feature 6: make a new collection (named Collection N; rename is not
    /// offered in this stage).
    pub(super) fn new_search_collection(
        &mut self,
        _: &NewSearchCollection,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("saved_searches", cx)
            || self.feature_off("saved_search_collections", cx)
        {
            return;
        }
        let mut name = String::new();
        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
            store.update(
                |s| {
                    let mut n = s.navix_search_collections.len() + 1;
                    while s
                        .navix_search_collections
                        .iter()
                        .any(|c| c.name == format!("Collection {n}"))
                    {
                        n += 1;
                    }
                    name = format!("Collection {n}");
                    s.navix_search_collections
                        .push(crate::navix::SearchCollection {
                            name: name.clone(),
                            collapsed: false,
                        });
                },
                cx,
            );
        });
        self.navix_notice(
            format!(
                "Search collection created: {name}. Use Organize saved searches to add searches."
            ),
            cx,
        );
    }

    /// Folder templates: Enter creates the structure in the current folder.
    pub(super) fn folder_templates(
        &mut self,
        _: &FolderTemplates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("folder_templates", cx) {
            return;
        }
        let mut rows: Vec<PickRow> = crate::navix::builtin_templates()
            .iter()
            .enumerate()
            .map(|(ix, t)| {
                PickRow::new(
                    format!("{} — {} folders", t.name, t.folders.len()),
                    format!("template:b{ix}"),
                )
            })
            .collect();
        let mine = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_folder_templates
            .clone();
        for (ix, t) in mine.iter().enumerate() {
            rows.push(PickRow::new(
                format!("{} — {} folders", t.name, t.folders.len()),
                format!("template:{ix}"),
            ));
        }
        self.show_navix_picker(
            "Folder template — Enter creates here",
            rows,
            false,
            window,
            cx,
        );
    }

    /// Captures the current folder's subfolder structure as a template.
    pub(super) fn template_from_current_folder(
        &mut self,
        _: &TemplateFromCurrentFolder,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("folder_templates", cx) {
            return;
        }
        let base = self.current_dir(cx);
        let folders = crate::navix::capture_template(&base);
        if folders.is_empty() {
            self.navix_notice("This folder has no subfolders to capture.".into(), cx);
            return;
        }
        let name = base.file_name().map_or_else(
            || base.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let count = folders.len();
        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
            store.update(
                |s| {
                    s.navix_folder_templates.retain(|t| t.name != name);
                    s.navix_folder_templates.push(crate::navix::FolderTemplate {
                        name: name.clone(),
                        folders: folders.clone(),
                    });
                },
                cx,
            );
        });
        self.navix_notice(format!("Template '{name}' saved ({count} folders)."), cx);
    }

    pub(super) fn delete_folder_template(
        &mut self,
        _: &DeleteFolderTemplate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("folder_templates", cx) {
            return;
        }
        let mine = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_folder_templates
            .clone();
        if mine.is_empty() {
            self.navix_notice("No folder templates of your own yet.".into(), cx);
            return;
        }
        let rows = mine
            .iter()
            .enumerate()
            .map(|(ix, t)| PickRow::new(format!("Delete: {}", t.name), format!("deltemplate:{ix}")))
            .collect();
        self.show_navix_picker("Delete folder template", rows, false, window, cx);
    }

    /// Quick action: copy the selection as Markdown link(s).
    pub(super) fn copy_markdown_link(
        &mut self,
        _: &CopyMarkdownLink,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("quick_actions_qr", cx) {
            return;
        }
        let paths = self.active_view().read(cx).selected_paths();
        if paths.is_empty() {
            self.navix_notice("Select a file or folder first.".into(), cx);
            return;
        }
        let text = paths
            .iter()
            .map(|p| crate::navix::markdown_link(p))
            .collect::<Vec<_>>()
            .join("\n");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.navix_notice("Copied as Markdown link.".into(), cx);
    }

    /// Quick action: open the selected folder (else current folder) in VS Code.
    pub(super) fn open_in_vscode(
        &mut self,
        _: &OpenInVsCode,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("quick_actions_qr", cx) {
            return;
        }
        let selected = self.active_view().read(cx).selected_paths();
        let folder = selected
            .iter()
            .find(|p| p.is_dir())
            .cloned()
            .unwrap_or_else(|| self.current_dir(cx));
        if let Err(why) = crate::navix::open_in_vscode(&folder) {
            self.navix_notice(why, cx);
        }
    }

    /// Quick action / palette: share the selection on the LAN. The QR
    /// dialog opens directly; a toast alone is never the result.
    pub(super) fn share_lan(&mut self, _: &ShareLan, window: &mut Window, cx: &mut Context<Self>) {
        if self.feature_off("quick_actions_qr", cx) {
            return;
        }
        if self.navix_share.is_some() {
            // Already sharing (or setting up): show the dialog again.
            if let Some(state) = &mut self.navix_share {
                state.dialog_open = true;
            }
            cx.notify();
            return;
        }
        let paths = self.active_view().read(cx).selected_paths();
        self.share_lan_paths(paths, window, cx);
    }

    /// Context menu / palette share of `paths`: opens the QR dialog
    /// directly (setup form first when Feature 17 is on).
    pub(super) fn share_lan_paths(
        &mut self,
        paths: Vec<PathBuf>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("quick_actions_qr", cx) {
            return;
        }
        if self.navix_share.is_some() {
            if let Some(state) = &mut self.navix_share {
                state.dialog_open = true;
            }
            cx.notify();
            return;
        }
        if paths.is_empty() {
            self.navix_notice("Select a file or folder to share first.".into(), cx);
            return;
        }
        let options_on = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("qr_lan_share_options");
        let make = |placeholder: &str, text: &str, cx: &mut Context<Self>| {
            let text = text.to_owned();
            cx.new(|cx| {
                let mut input =
                    crate::text_input::TextInput::new(placeholder.to_owned(), cx).key_stop();
                if !text.is_empty() {
                    input.set_text(text, cx);
                }
                input
            })
        };
        self.navix_share = Some(ShareState {
            share: None,
            qr: None,
            dialog_open: true,
            pending_paths: paths,
            expiry: make("0 = until stopped", "30", cx),
            password: make("Optional password", "", cx),
            error: None,
        });
        if !options_on {
            self.start_share(cx);
        }
        cx.notify();
    }

    /// Starts the pending share with the dialog's expiry/password
    /// (Feature 17), or plain when the feature is off.
    fn start_share(&mut self, cx: &mut Context<Self>) {
        let Some(state) = &self.navix_share else {
            return;
        };
        let options_on = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("qr_lan_share_options");
        let (expiry, password) = if options_on {
            let expiry = state
                .expiry
                .read(cx)
                .text()
                .trim()
                .parse::<u64>()
                .unwrap_or(0);
            let password = state.password.read(cx).text().trim().to_owned();
            (expiry, (!password.is_empty()).then_some(password))
        } else {
            (0, None)
        };
        let paths = state.pending_paths.clone();
        match crate::navix::start_lan_share_with(&paths, expiry, password.as_deref()) {
            Ok(share) => {
                let qr = crate::navix::qr_png(&share.url).map(|png| {
                    std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png))
                });
                if let Some(state) = &mut self.navix_share {
                    state.share = Some(share);
                    state.qr = qr;
                    state.dialog_open = true;
                    state.error = None;
                }
            }
            Err(why) => {
                if let Some(state) = &mut self.navix_share {
                    state.error = Some(why);
                    state.dialog_open = true;
                }
            }
        }
        cx.notify();
    }

    pub(super) fn stop_share(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.navix_share.take()
            && let Some(share) = &state.share
        {
            share.stop();
        }
        cx.notify();
    }

    /// Palette "Show LAN share (QR)": reopen the dialog, or say there
    /// is no share. The status indicator does the same on click.
    pub(super) fn share_status(
        &mut self,
        _: &ShareStatus,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.navix_share.is_some() {
            if let Some(state) = &mut self.navix_share {
                state.dialog_open = true;
            }
            cx.notify();
        } else {
            self.navix_notice(
                "No LAN share is running. Select files and use Share via LAN (QR).".into(),
                cx,
            );
        }
    }

    /// The share status indicator: shown while sharing with the dialog
    /// closed; clicking it reopens the QR dialog.
    pub(super) fn render_share_indicator(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        use gpui::{ClickEvent, IntoElement as _, ParentElement as _, Styled as _, div};
        let state = self.navix_share.as_ref()?;
        let share = state.share.as_ref()?;
        if state.dialog_open {
            return None;
        }
        let text = if share.expired() {
            format!("LAN share expired: {} — show QR", share.label)
        } else {
            format!("Sharing on LAN: {} — show QR", share.label)
        };
        Some(
            div()
                .id("navix-share-indicator")
                .absolute()
                .bottom(crate::theme::s_16())
                .right(crate::theme::s_16())
                .px(crate::theme::s_12())
                .py(crate::theme::s_8())
                .rounded(crate::theme::r_8())
                .bg(crate::theme::overlay())
                .border_1()
                .border_color(crate::theme::line_strong())
                .text_size(crate::theme::fs_13())
                .text_color(crate::theme::text())
                .cursor_pointer()
                .child(text)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(state) = &mut this.navix_share {
                        state.dialog_open = true;
                    }
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    /// The LAN share dialog: setup (expiry/password) before starting,
    /// then QR + link + expiry/password state + copy + stop. Close
    /// keeps sharing behind the indicator; Stop ends it.
    pub(super) fn render_navix_share(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        use crate::components::{Button, Dialog, DialogButtons};
        use gpui::{ClickEvent, IntoElement as _, ParentElement as _, Styled as _, div, img};
        let state = self.navix_share.as_ref()?;
        if !state.dialog_open {
            return None;
        }
        let error = state.error.clone();
        // Setup phase: no server yet.
        if state.share.is_none() {
            let expiry = state.expiry.clone();
            let password = state.password.clone();
            let count = state.pending_paths.len();
            return Some(
                Dialog::new("navix-share-setup", "Share on this network".to_owned())
                    .message(format!(
                        "Share {count} item(s) on this LAN. Set an expiry and/or a password, then Start — the QR code and link appear here."
                    ))
                    .on_dismiss(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                        this.navix_share = None;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(crate::theme::s_12())
                            .children(error.map(|e| {
                                div()
                                    .text_size(crate::theme::fs_13())
                                    .text_color(crate::theme::danger())
                                    .child(e)
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(crate::theme::s_4())
                                    .child(crate::net_dialog::label(
                                        "Expiry (minutes, 0 = until stopped)".to_owned(),
                                    ))
                                    .child(crate::net_dialog::field(&expiry, window, cx)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(crate::theme::s_4())
                                    .child(crate::net_dialog::label(
                                        "Password (optional; the phone browser asks for it)"
                                            .to_owned(),
                                    ))
                                    .child(crate::net_dialog::field(&password, window, cx)),
                            ),
                    )
                    .buttons(DialogButtons::new(
                        Button::new("navix-share-cancel", "Cancel".to_owned()).on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.navix_share = None;
                                cx.notify();
                            }),
                        ),
                        Button::new("navix-share-start", "Start sharing".to_owned())
                            .variant(crate::components::ButtonVariant::Primary)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.start_share(cx);
                            })),
                    ))
                    .into_any_element(),
            );
        }
        let share = state.share.as_ref()?;
        let url = share.url.clone();
        let label = share.label.clone();
        let qr = state.qr.clone();
        let url_for_copy = url.clone();
        let expiry_text = match share.expires_at {
            None => "No expiry: runs until you stop it.".to_owned(),
            Some(at) => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                if now >= at {
                    "Expired: the link no longer works. Stop and share again.".to_owned()
                } else {
                    format!("Expires in {} minute(s).", (at - now).div_ceil(60))
                }
            }
        };
        let password_text = if share.password_set {
            "Password set: the phone browser will ask for it (any user name)."
        } else {
            "No password: anyone on this LAN with the link can download."
        };
        Some(
            Dialog::new("navix-share", "Share on this network".to_owned())
                .message(format!(
                    "{label} — scan with a phone on the same Wi-Fi/LAN. {expiry_text} {password_text}"
                ))
                .on_dismiss(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                    if let Some(state) = &mut this.navix_share {
                        state.dialog_open = false;
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(crate::theme::s_8())
                        .children(qr.map(|qr| img(qr).size(crate::theme::scaled_px(220.))))
                        .child(
                            div()
                                .text_size(crate::theme::fs_12())
                                .text_color(crate::theme::text_muted())
                                .child(url),
                        )
                        .child(
                            Button::new(
                                "navix-share-close",
                                "Close (keep sharing)".to_owned(),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if let Some(state) = &mut this.navix_share {
                                    state.dialog_open = false;
                                }
                                cx.notify();
                            })),
                        ),
                )
                .buttons(DialogButtons::new(
                    Button::new("navix-share-copy", "Copy link".to_owned()).on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                url_for_copy.clone(),
                            ));
                        },
                    )),
                    Button::new("navix-share-stop", "Stop sharing".to_owned()).on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.stop_share(cx)),
                    ),
                ))
                .into_any_element(),
        )
    }

    /// Clipboard file history (Ctrl+Alt+V): last copied/cut sets; Enter
    /// pastes that set into the current folder again.
    pub(super) fn clipboard_history(
        &mut self,
        _: &ClipboardHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("clipboard_history", cx) {
            return;
        }
        let sets = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_clipboard_history
            .clone();
        // Feature 16: pinned snippets sit above the history (typing
        // searches both); Enter pastes the snippet/set here.
        let snippets_on = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("clipboard_snippets");
        let mut rows: Vec<PickRow> = Vec::new();
        if snippets_on {
            for (ix, snippet) in crate::settings::SettingsStore::global(cx)
                .read(cx)
                .settings
                .navix_snippets
                .iter()
                .enumerate()
                .filter(|(_, s)| s.pinned)
            {
                rows.push(PickRow::new(
                    format!("📌 Snippet: {}", snippet.name),
                    format!("snippet:{ix}"),
                ));
            }
        }
        if sets.is_empty() && rows.is_empty() {
            self.navix_notice(
                "No copied/cut file sets yet — copy or cut something first.".into(),
                cx,
            );
            return;
        }
        rows.extend(sets.iter().enumerate().map(|(ix, set)| {
            let first = set
                .paths
                .first()
                .map_or_else(String::new, |p| arke_core::path::shown_text(p));
            let more = if set.paths.len() > 1 {
                format!(" and {} more", set.paths.len() - 1)
            } else {
                String::new()
            };
            PickRow::new(
                format!("{}: {first}{more}", if set.cut { "Cut" } else { "Copy" }),
                format!("clip:{ix}"),
            )
        }));
        self.show_navix_picker(
            "Clipboard history — Enter pastes here",
            rows,
            true,
            window,
            cx,
        );
    }

    /// Tab groups: save every open tab's folder (both panes) as a group.
    pub(super) fn save_tab_group(
        &mut self,
        _: &SaveTabGroup,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("tab_groups", cx) {
            return;
        }
        let folders: Vec<PathBuf> = self
            .tabs
            .iter()
            .filter_map(|tab| tab.view().read(cx).display_path().map(PathBuf::from))
            .collect();
        if folders.is_empty() {
            self.navix_notice("No folder tabs to save as a group.".into(), cx);
            return;
        }
        let first = folders[0].file_name().map_or_else(
            || folders[0].display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let name = format!("{first} +{} tabs", folders.len().saturating_sub(1));
        let count = folders.len();
        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
            store.update(
                |s| {
                    s.navix_tab_groups.retain(|g| g.name != name);
                    s.navix_tab_groups.push(crate::navix::TabGroup {
                        name: name.clone(),
                        folders: folders.clone(),
                    });
                },
                cx,
            );
        });
        self.navix_notice(format!("Tab group '{name}' saved ({count} tabs)."), cx);
    }

    fn tab_group_rows(&self, verb: &str, kind: &str, cx: &mut Context<Self>) -> Vec<PickRow> {
        crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_tab_groups
            .iter()
            .enumerate()
            .map(|(ix, g)| {
                PickRow::new(
                    format!("{verb}: {} — {} tabs", g.name, g.folders.len()),
                    format!("{kind}:{ix}"),
                )
            })
            .collect()
    }

    pub(super) fn tab_groups(
        &mut self,
        _: &TabGroups,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("tab_groups", cx) {
            return;
        }
        let rows = self.tab_group_rows("Open group", "group", cx);
        if rows.is_empty() {
            self.navix_notice("No tab groups yet — save one from the palette.".into(), cx);
            return;
        }
        self.show_navix_picker("Tab groups — Enter opens", rows, false, window, cx);
    }

    pub(super) fn close_tab_group(
        &mut self,
        _: &CloseTabGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("tab_groups", cx) {
            return;
        }
        let rows = self.tab_group_rows("Close group tabs", "closegroup", cx);
        if rows.is_empty() {
            self.navix_notice("No tab groups yet.".into(), cx);
            return;
        }
        self.show_navix_picker("Close tab group", rows, false, window, cx);
    }

    pub(super) fn delete_tab_group(
        &mut self,
        _: &DeleteTabGroup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("tab_groups", cx) {
            return;
        }
        let rows = self.tab_group_rows("Delete group", "delgroup", cx);
        if rows.is_empty() {
            self.navix_notice("No tab groups yet.".into(), cx);
            return;
        }
        self.show_navix_picker("Delete tab group", rows, false, window, cx);
    }

    /// Macros: start recording. Palette commands and NAVIX steps run from
    /// now are recorded until "Stop recording macro".
    pub(super) fn macro_record_start(
        &mut self,
        _: &MacroRecordStart,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("macros", cx) {
            return;
        }
        crate::navix::macro_record_start();
        self.navix_notice(
            "Recording macro — run commands from the palette (Ctrl+Shift+P), then 'Stop recording macro'.".into(),
            cx,
        );
    }

    pub(super) fn macro_record_stop(
        &mut self,
        _: &MacroRecordStop,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("macros", cx) {
            return;
        }
        let steps = crate::navix::macro_record_stop();
        if steps.is_empty() {
            self.navix_notice("Macro not saved: no steps recorded.".into(), cx);
            return;
        }
        let name = format!("Macro: {}", steps.join(" → "));
        let count = steps.len();
        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
            store.update(
                |s| {
                    s.navix_macros.retain(|m| m.name != name);
                    s.navix_macros.push(crate::navix::Macro {
                        name: name.clone(),
                        steps: steps.clone(),
                    });
                },
                cx,
            );
        });
        self.navix_notice(format!("Macro saved ({count} steps): {name}"), cx);
    }

    pub(super) fn macros(&mut self, _: &Macros, window: &mut Window, cx: &mut Context<Self>) {
        if self.feature_off("macros", cx) {
            return;
        }
        let mine = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_macros
            .clone();
        if mine.is_empty() {
            self.navix_notice(
                "No macros yet — 'Start recording macro' in the palette.".into(),
                cx,
            );
            return;
        }
        let rows = mine
            .iter()
            .enumerate()
            .map(|(ix, m)| PickRow::new(m.name.clone(), format!("macro:{ix}")))
            .collect();
        self.show_navix_picker("Macros — Enter replays", rows, false, window, cx);
    }

    pub(super) fn delete_macro(
        &mut self,
        _: &DeleteMacro,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("macros", cx) {
            return;
        }
        let mine = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_macros
            .clone();
        if mine.is_empty() {
            self.navix_notice("No macros yet.".into(), cx);
            return;
        }
        let rows = mine
            .iter()
            .enumerate()
            .map(|(ix, m)| PickRow::new(format!("Delete: {}", m.name), format!("delmacro:{ix}")))
            .collect();
        self.show_navix_picker("Delete macro", rows, false, window, cx);
    }

    /// Macro step: select files by extension (picker of what's here).
    pub(super) fn select_by_extension(
        &mut self,
        _: &SelectByExtension,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("quick_actions_qr", cx) {
            return;
        }
        let exts = self.active_view().read(cx).extensions_present();
        if exts.is_empty() {
            self.navix_notice("No files with extensions in this folder.".into(), cx);
            return;
        }
        let rows = exts
            .into_iter()
            .map(|(ext, count)| {
                PickRow::new(
                    format!(".{ext} — {count} files"),
                    format!("selectext:{ext}"),
                )
            })
            .collect();
        self.show_navix_picker("Select by extension", rows, false, window, cx);
    }

    /// Macro step: rename the selection with today's date.
    pub(super) fn rename_with_date(
        &mut self,
        _: &RenameWithDate,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("quick_actions_qr", cx) {
            return;
        }
        crate::navix::macro_record_step("rename_date");
        let view = self.active_view().clone();
        view.update(cx, |e, cx| e.rename_selected_with_date(cx));
    }

    /// Replays macro steps in order. Destructive macros were confirmed in
    /// the picker before this runs.
    fn replay_macro(&mut self, steps: &[String], window: &mut Window, cx: &mut Context<Self>) {
        for step in steps {
            if let Some(ext) = step.strip_prefix("select_ext:") {
                let view = self.active_view().clone();
                let ext = ext.to_owned();
                view.update(cx, |e, cx| {
                    e.select_extension(&ext, cx);
                });
            } else if step == "rename_date" {
                let view = self.active_view().clone();
                view.update(cx, |e, cx| e.rename_selected_with_date(cx));
            } else if let Some(command) = crate::commands::find(step) {
                let action = command.action();
                window.dispatch_action(action, cx);
            }
        }
    }

    /// Basket: if persistence is off, the basket from the last run is
    /// cleared on first use after start. Also drops items that no longer
    /// exist (moved by Move All, deleted) — checked on open only.
    fn basket_prune(&mut self, cx: &mut Context<Self>) {
        static CLEARED: std::sync::Once = std::sync::Once::new();
        let persist = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_basket_persist;
        let mut clear = false;
        CLEARED.call_once(|| clear = !persist);
        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
            store.update(
                |s| {
                    if clear {
                        s.navix_basket.clear();
                    }
                    s.navix_basket.retain(|item| item.path.exists());
                },
                cx,
            );
        });
    }

    /// Add selection to the basket (Ctrl+Alt+B / right-click).
    pub(super) fn add_to_basket(
        &mut self,
        _: &AddToBasket,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("basket", cx) {
            return;
        }
        self.basket_prune(cx);
        let paths = self.active_view().read(cx).selected_paths();
        if paths.is_empty() {
            self.navix_notice("Select files/folders to add to the basket.".into(), cx);
            return;
        }
        let mut added = 0;
        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
            store.update(
                |s| {
                    for path in &paths {
                        if !s.navix_basket.iter().any(|i| &i.path == path) {
                            s.navix_basket.push(crate::navix::basket_item(path.clone()));
                            added += 1;
                        }
                    }
                },
                cx,
            );
        });
        let total = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_basket
            .len();
        self.navix_notice(
            format!("Basket: {added} added, {total} item(s) queued (Ctrl+Alt+Shift+B)."),
            cx,
        );
    }

    /// Basket panel (Ctrl+Alt+Shift+B): items with source + size, then
    /// Copy All / Move All here or to the other pane, remove, clear.
    /// Basket is a copy/move queue; the Shelf is long-term staging.
    pub(super) fn basket(&mut self, _: &Basket, window: &mut Window, cx: &mut Context<Self>) {
        if self.feature_off("basket", cx) {
            return;
        }
        self.basket_prune(cx);
        let items = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_basket
            .clone();
        if items.is_empty() {
            self.navix_notice(
                "Basket is empty — select files anywhere and press Ctrl+Alt+B.                  (Basket = copy/move queue; Shelf = long-term staging.)"
                    .into(),
                cx,
            );
            return;
        }
        let mut rows = vec![
            PickRow::new("▶ Copy All to this folder", "basket:copy_here"),
            PickRow::new("▶ Move All to this folder", "basket:move_here"),
            PickRow::new("▶ Copy All to other pane", "basket:copy_peer"),
            PickRow::new("▶ Move All to other pane", "basket:move_peer"),
            PickRow::new("▶ Clear basket", "basket:clear"),
        ];
        for (ix, item) in items.iter().enumerate() {
            let size = item.size.map_or_else(
                || {
                    if item.is_dir {
                        "folder".into()
                    } else {
                        "?".into()
                    }
                },
                crate::navix::human_size,
            );
            rows.push(PickRow::new(
                format!(
                    "✕ {} — {size} — {}",
                    arke_core::path::shown_text(&item.path),
                    "Enter removes"
                ),
                format!("basket:remove:{ix}"),
            ));
        }
        self.show_navix_picker(
            &format!("Basket ({}) — copy/move queue", items.len()),
            rows,
            true,
            window,
            cx,
        );
    }

    pub(super) fn basket_persist_toggle(
        &mut self,
        _: &BasketPersistToggle,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("basket", cx) {
            return;
        }
        let mut now_on = false;
        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
            store.update(
                |s| {
                    s.navix_basket_persist = !s.navix_basket_persist;
                    now_on = s.navix_basket_persist;
                },
                cx,
            );
        });
        self.navix_notice(
            if now_on {
                "Basket will be kept across restarts.".into()
            } else {
                "Basket will be cleared on next start.".into()
            },
            cx,
        );
    }

    /// Compare (Feature 7) from the palette: the selection, or the two
    /// pane folders when nothing is selected.
    pub(super) fn compare_selection(
        &mut self,
        _: &CompareSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("compare", cx) {
            return;
        }
        let view = self.active_view().clone();
        view.update(cx, |e, cx| {
            e.open_doc_tools_from_palette(crate::explorer::DocToolsMode::Compare, window, cx)
        });
    }

    /// Batch convert (Feature 8) from the palette, on the selection.
    pub(super) fn batch_convert(
        &mut self,
        _: &BatchConvert,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("batch_convert", cx) {
            return;
        }
        let view = self.active_view().clone();
        view.update(cx, |e, cx| {
            e.open_doc_tools_from_palette(crate::explorer::DocToolsMode::Convert, window, cx)
        });
    }

    /// Extract text/tables (Feature 9) from the palette, on the selection.
    pub(super) fn extract_text_tables(
        &mut self,
        _: &ExtractTextTables,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("extract_text_tables", cx) {
            return;
        }
        let view = self.active_view().clone();
        view.update(cx, |e, cx| {
            e.open_doc_tools_from_palette(crate::explorer::DocToolsMode::Extract, window, cx)
        });
    }

    /// Duplicate finder advanced (Feature 10) from the palette: the
    /// folder-tools duplicates tab with keep rules, on the selection.
    pub(super) fn duplicate_finder_advanced(
        &mut self,
        _: &DuplicateFinderAdvanced,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("duplicate_finder_advanced", cx) {
            return;
        }
        let view = self.active_view().clone();
        view.update(cx, |e, cx| e.open_duplicates_advanced(window, cx));
    }

    /// Folder treemap (Feature 11) from the palette: scan on click in
    /// the dialog, then drill down.
    pub(super) fn folder_treemap(
        &mut self,
        _: &FolderTreemap,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("treemap", cx) {
            return;
        }
        let view = self.active_view().clone();
        view.update(cx, |e, cx| e.open_treemap(window, cx));
    }

    /// Smart rename (Feature 12) from the palette, on the selection.
    pub(super) fn smart_rename(
        &mut self,
        _: &SmartRename,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("smart_rename", cx) {
            return;
        }
        let view = self.active_view().clone();
        view.update(cx, |e, cx| {
            e.open_stage_d_from_palette(crate::explorer::StageDMode::SmartRename, window, cx)
        });
    }

    /// Watch folder rules (Feature 13) from the palette.
    pub(super) fn watch_rules(
        &mut self,
        _: &WatchRules,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("watch_rules", cx) {
            return;
        }
        let view = self.active_view().clone();
        view.update(cx, |e, cx| e.open_watch_rules(window, cx));
    }

    /// Clipboard snippets (Feature 16) from the palette.
    pub(super) fn clipboard_snippets(
        &mut self,
        _: &ClipboardSnippets,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("clipboard_snippets", cx) {
            return;
        }
        let view = self.active_view().clone();
        view.update(cx, |e, cx| {
            e.open_stage_d_from_palette(crate::explorer::StageDMode::Snippets, window, cx)
        });
    }

    /// Backup/sync pairs (Feature 18) from the palette.
    pub(super) fn backup_sync(
        &mut self,
        _: &BackupSync,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feature_off("backup_sync", cx) {
            return;
        }
        let view = self.active_view().clone();
        view.update(cx, |e, cx| {
            e.open_stage_d_from_palette(crate::explorer::StageDMode::BackupSync, window, cx)
        });
    }

    fn basket_transfer(&mut self, is_move: bool, to_peer: bool, cx: &mut Context<Self>) {
        let items = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .navix_basket
            .clone();
        let dest = if to_peer {
            let side = self.tabs[self.active].side.min(1);
            self.displayed(1 - side).and_then(|ix| {
                self.tabs[ix]
                    .view()
                    .read(cx)
                    .current_path()
                    .map(PathBuf::from)
            })
        } else {
            Some(self.current_dir(cx))
        };
        let Some(dest) = dest else {
            self.navix_notice("No other pane folder — open dual pane first.".into(), cx);
            return;
        };
        let sources: Vec<PathBuf> = items
            .iter()
            .map(|i| i.path.clone())
            .filter(|p| p.parent() != Some(dest.as_path()) && !dest.starts_with(p))
            .collect();
        if sources.is_empty() {
            self.navix_notice("Basket items are already in that folder.".into(), cx);
            return;
        }
        // One queued operation: conflicts, progress and cancel as usual.
        // Moved items leave the basket next time it opens (their source is
        // gone); copies stay until cleared.
        let view = self.active_view().clone();
        view.update(cx, |e, cx| e.run_transfer(sources, dest, is_move, cx));
    }

    /// Runs a chosen picker row (`kind:payload`). Returns false for an
    /// unknown kind so the caller can ignore it.
    pub(super) fn navix_dispatch(
        &mut self,
        action: &str,
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((kind, payload)) = action.split_once(':') else {
            return false;
        };
        match kind {
            "jump" => {
                let path = PathBuf::from(payload);
                if split {
                    let tab_ix = self.active;
                    let from_pane = self.tabs[tab_ix].active_pane;
                    self.open_in_split(tab_ix, from_pane, path, window, cx);
                } else {
                    let view = self.active_view().clone();
                    view.update(cx, |e, cx| e.navigate(path, NavKind::New, cx));
                    self.focus_active(window, cx);
                }
                true
            }
            "undo" => {
                if let Ok(id) = payload.parse::<u64>() {
                    let view = self.active_view().clone();
                    view.update(cx, |e, cx| e.undo_op(id, cx));
                }
                true
            }
            "search" => {
                let found = if let Some(ix) = payload.strip_prefix('b') {
                    ix.parse::<usize>()
                        .ok()
                        .and_then(|ix| crate::navix::builtin_searches().into_iter().nth(ix))
                } else {
                    payload.parse::<usize>().ok().and_then(|ix| {
                        crate::settings::SettingsStore::global(cx)
                            .read(cx)
                            .settings
                            .navix_saved_searches
                            .get(ix)
                            .cloned()
                    })
                };
                if let Some(search) = found {
                    let view = self.active_view().clone();
                    view.update(cx, |e, cx| {
                        e.run_saved_search(&search.query, search.subfolders, cx);
                    });
                    self.focus_active(window, cx);
                }
                true
            }
            "delsearch" => {
                if let Ok(ix) = payload.parse::<usize>() {
                    crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
                        store.update(
                            |s| {
                                if ix < s.navix_saved_searches.len() {
                                    s.navix_saved_searches.remove(ix);
                                }
                            },
                            cx,
                        );
                    });
                    self.navix_notice("Saved search deleted.".into(), cx);
                }
                true
            }
            "organize" => {
                // Pick the collection for search `payload`.
                if let Ok(ix) = payload.parse::<usize>() {
                    let settings = &crate::settings::SettingsStore::global(cx).read(cx).settings;
                    let mut rows: Vec<PickRow> = settings
                        .navix_search_collections
                        .iter()
                        .enumerate()
                        .map(|(cix, c)| {
                            PickRow::new(
                                format!("Move to: {}", c.name),
                                format!("organizeto:{ix}:{cix}"),
                            )
                        })
                        .collect();
                    rows.push(PickRow::new(
                        "Move to: (ungrouped)".to_owned(),
                        format!("organizeto:{ix}:-1"),
                    ));
                    if rows.len() == 1 {
                        self.navix_notice(
                            "No collections yet — create one with New saved search collection or the sidebar +.".into(),
                            cx,
                        );
                    } else {
                        self.show_navix_picker(
                            "Organize saved searches — pick a collection",
                            rows,
                            false,
                            window,
                            cx,
                        );
                    }
                }
                true
            }
            "organizeto" => {
                let mut parts = payload.split(':');
                let ix = parts.next().and_then(|p| p.parse::<usize>().ok());
                let cix = parts.next().and_then(|p| p.parse::<i64>().ok());
                if let (Some(ix), Some(cix)) = (ix, cix) {
                    let mut moved = String::new();
                    crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
                        store.update(
                            |s| {
                                let target = if cix < 0 {
                                    String::new()
                                } else {
                                    s.navix_search_collections
                                        .get(cix as usize)
                                        .map_or_else(String::new, |c| c.name.clone())
                                };
                                if let Some(search) = s.navix_saved_searches.get_mut(ix) {
                                    search.collection = target.clone();
                                    moved = if target.is_empty() {
                                        format!("{} is now ungrouped.", search.name)
                                    } else {
                                        format!("{} moved to {target}.", search.name)
                                    };
                                }
                            },
                            cx,
                        );
                    });
                    if !moved.is_empty() {
                        self.navix_notice(moved, cx);
                    }
                }
                true
            }
            "template" => {
                let found = if let Some(ix) = payload.strip_prefix('b') {
                    ix.parse::<usize>()
                        .ok()
                        .and_then(|ix| crate::navix::builtin_templates().into_iter().nth(ix))
                } else {
                    payload.parse::<usize>().ok().and_then(|ix| {
                        crate::settings::SettingsStore::global(cx)
                            .read(cx)
                            .settings
                            .navix_folder_templates
                            .get(ix)
                            .cloned()
                    })
                };
                if let Some(template) = found {
                    let base = self.current_dir(cx);
                    let (created, existing) = crate::navix::apply_template(&base, &template);
                    self.navix_notice(
                        format!(
                            "Template '{}': {created} folders created, {existing} already there.",
                            template.name
                        ),
                        cx,
                    );
                    let view = self.active_view().clone();
                    view.update(cx, |e, cx| e.navigate(base, NavKind::Refresh, cx));
                }
                true
            }
            "deltemplate" => {
                if let Ok(ix) = payload.parse::<usize>() {
                    crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
                        store.update(
                            |s| {
                                if ix < s.navix_folder_templates.len() {
                                    s.navix_folder_templates.remove(ix);
                                }
                            },
                            cx,
                        );
                    });
                    self.navix_notice("Folder template deleted.".into(), cx);
                }
                true
            }
            "clip" => {
                if let Ok(ix) = payload.parse::<usize>()
                    && let Some(set) = crate::settings::SettingsStore::global(cx)
                        .read(cx)
                        .settings
                        .navix_clipboard_history
                        .get(ix)
                        .cloned()
                {
                    let view = self.active_view().clone();
                    view.update(cx, |e, cx| e.paste_paths(set.paths, set.cut, cx));
                }
                true
            }
            "snippet" => {
                if let Ok(ix) = payload.parse::<usize>()
                    && let Some(snippet) = crate::settings::SettingsStore::global(cx)
                        .read(cx)
                        .settings
                        .navix_snippets
                        .get(ix)
                        .cloned()
                {
                    if !snippet.paths.is_empty() {
                        let view = self.active_view().clone();
                        view.update(cx, |e, cx| e.paste_paths(snippet.paths, false, cx));
                    } else {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(snippet.text));
                        self.navix_notice(
                            format!("'{}' copied — Ctrl+V pastes it.", snippet.name),
                            cx,
                        );
                    }
                }
                true
            }
            "group" | "closegroup" | "delgroup" => {
                let Ok(ix) = payload.parse::<usize>() else {
                    return true;
                };
                let group = crate::settings::SettingsStore::global(cx)
                    .read(cx)
                    .settings
                    .navix_tab_groups
                    .get(ix)
                    .cloned();
                let Some(group) = group else { return true };
                match kind {
                    "group" => {
                        let open: Vec<PathBuf> = self
                            .tabs
                            .iter()
                            .filter_map(|t| t.view().read(cx).display_path().map(PathBuf::from))
                            .collect();
                        for folder in &group.folders {
                            if !open.contains(folder) {
                                let at = self.tabs.len();
                                self.open_folder_tab(folder.clone(), at, false, window, cx);
                            }
                        }
                        self.navix_notice(format!("Tab group '{}' opened.", group.name), cx);
                    }
                    "closegroup" => {
                        // Close from the end so indices stay valid; keep at
                        // least one tab.
                        let mut closed = 0;
                        for tab_ix in (0..self.tabs.len()).rev() {
                            if self.tabs.len() <= 1 {
                                break;
                            }
                            let path = self.tabs[tab_ix]
                                .view()
                                .read(cx)
                                .display_path()
                                .map(PathBuf::from);
                            if path.is_some_and(|p| group.folders.contains(&p)) {
                                self.close_tab(tab_ix, window, cx);
                                closed += 1;
                            }
                        }
                        self.navix_notice(
                            format!("Closed {closed} tab(s) of '{}'.", group.name),
                            cx,
                        );
                    }
                    _ => {
                        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
                            store.update(
                                |s| {
                                    if ix < s.navix_tab_groups.len() {
                                        s.navix_tab_groups.remove(ix);
                                    }
                                },
                                cx,
                            );
                        });
                        self.navix_notice("Tab group deleted.".into(), cx);
                    }
                }
                true
            }
            "selectext" => {
                crate::navix::macro_record_step(&format!("select_ext:{payload}"));
                let view = self.active_view().clone();
                let ext = payload.to_owned();
                let count = view.update(cx, |e, cx| e.select_extension(&ext, cx));
                self.navix_notice(format!("Selected {count} .{payload} file(s)."), cx);
                self.focus_active(window, cx);
                true
            }
            "macro" => {
                let Ok(ix) = payload.parse::<usize>() else {
                    return true;
                };
                let found = crate::settings::SettingsStore::global(cx)
                    .read(cx)
                    .settings
                    .navix_macros
                    .get(ix)
                    .cloned();
                if let Some(m) = found {
                    if crate::navix::macro_is_destructive(&m.steps) {
                        // Confirm destructive steps before replaying.
                        let rows = vec![
                            PickRow::new(
                                format!("Run it: {}", m.steps.join(" → ")),
                                format!("runmacro:{ix}"),
                            ),
                            PickRow::new("Cancel".to_string(), "cancel:".to_string()),
                        ];
                        self.show_navix_picker(
                            "This macro changes files — run it?",
                            rows,
                            true,
                            window,
                            cx,
                        );
                    } else {
                        self.replay_macro(&m.steps, window, cx);
                        self.navix_notice(format!("Macro done: {}", m.name), cx);
                    }
                }
                true
            }
            "runmacro" => {
                if let Ok(ix) = payload.parse::<usize>()
                    && let Some(m) = crate::settings::SettingsStore::global(cx)
                        .read(cx)
                        .settings
                        .navix_macros
                        .get(ix)
                        .cloned()
                {
                    self.replay_macro(&m.steps, window, cx);
                    self.navix_notice(format!("Macro done: {}", m.name), cx);
                }
                true
            }
            "delmacro" => {
                if let Ok(ix) = payload.parse::<usize>() {
                    crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
                        store.update(
                            |s| {
                                if ix < s.navix_macros.len() {
                                    s.navix_macros.remove(ix);
                                }
                            },
                            cx,
                        );
                    });
                    self.navix_notice("Macro deleted.".into(), cx);
                }
                true
            }
            "cancel" => true,
            "basket" => {
                match payload {
                    "copy_here" => self.basket_transfer(false, false, cx),
                    "move_here" => self.basket_transfer(true, false, cx),
                    "copy_peer" => self.basket_transfer(false, true, cx),
                    "move_peer" => self.basket_transfer(true, true, cx),
                    "clear" => {
                        crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
                            store.update(|s| s.navix_basket.clear(), cx);
                        });
                        self.navix_notice("Basket cleared.".into(), cx);
                    }
                    other => {
                        if let Some(ix) = other
                            .strip_prefix("remove:")
                            .and_then(|n| n.parse::<usize>().ok())
                        {
                            crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
                                store.update(
                                    |s| {
                                        if ix < s.navix_basket.len() {
                                            s.navix_basket.remove(ix);
                                        }
                                    },
                                    cx,
                                );
                            });
                            self.navix_notice("Removed from basket.".into(), cx);
                        }
                    }
                }
                true
            }
            _ => false,
        }
    }
}
