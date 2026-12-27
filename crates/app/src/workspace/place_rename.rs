// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Renaming a mapped network drive, network place or saved remote location in place, in the
//! sidebar or on Home. The name is kept in Arke's settings (`place_names.rs`) and nothing in
//! Windows changes.
//!
//! A folder of the sidebar's tree is renamed in the same box, in its row, but it is the folder
//! that gets the name, as by a rename in the file list.

use std::path::{Path, PathBuf};

use gpui::{AppContext as _, Context, Entity, Focusable as _, Subscription, Window};

use super::Workspace;
use crate::settings::{SettingsStore, SidebarSection};
use crate::text_input::{InputEvent, TextInput};

/// The place being renamed and the box it is typed in.
pub(super) struct PlaceRename {
    pub(super) path: PathBuf,
    /// It is a folder of the tree, which is renamed itself.
    pub(super) folder: bool,
    /// Started from a card on Home: the box is drawn in that card, not in
    /// the sidebar row. A sidebar-started rename keeps its box in the
    /// sidebar even while Home is open in one or both panes.
    pub(super) on_home: bool,
    /// The name without a custom one; typing it (or nothing) brings it back.
    default: String,
    pub(super) input: Entity<TextInput>,
    _subscriptions: [Subscription; 2],
}

impl Workspace {
    /// Starts renaming `path` if it is a place that can be (mapped drive, network place, saved
    /// remote location); anything else is left alone.
    pub(super) fn start_place_rename(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_place_rename_at(path, false, window, cx);
    }

    /// [`Self::start_place_rename`] from a card on Home (`on_home`): the box
    /// is drawn in the card. From the sidebar the box stays in the sidebar
    /// row whatever the panes show — Home in both panes included, which is
    /// exactly where it used to vanish.
    pub(super) fn start_place_rename_at(
        &mut self,
        path: &Path,
        on_home: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One box at a time, in place: any rename already open is kept
        // (as a click away keeps it) before this one starts.
        self.finish_sidebar_renames(window, cx);
        let (default, text, section, is_cloud) = {
            let store = SettingsStore::global(cx).read(cx);
            let settings = &store.settings;
            let places = std::sync::Arc::clone(&self.active_view().read(cx).places);
            let shares = store.state.get().net_places.clone();
            let Some(default) =
                super::sidebar::place_default_name(settings, &shares, &places, path)
            else {
                return;
            };
            // A root-alias entry keyed by path (older builds) shows as the
            // current alias, so editing it edits what is shown.
            let text = settings
                .place_name(path)
                .map(str::to_owned)
                .or_else(|| crate::prefs::root_alias(&crate::place_names::key(path)))
                .unwrap_or_else(|| default.clone());
            // Which section's row draws the box, so only that one is opened.
            let key = crate::place_names::key(path);
            let section = if places.iter().any(|pl| {
                crate::place_names::key(&pl.path) == key
                    && matches!(pl.kind, crate::shell::PlaceKind::Drive { remote: true, .. })
            }) || shares.iter().any(|p| crate::place_names::key(p) == key)
                || settings
                    .remote_places
                    .iter()
                    .any(|p| crate::place_names::key(&p.url) == key)
            {
                Some(SidebarSection::Network)
            } else if places
                .iter()
                .any(|pl| crate::place_names::key(&pl.path) == key)
            {
                Some(SidebarSection::ThisPc)
            } else {
                None
            };
            let is_cloud = places.iter().any(|pl| {
                crate::place_names::key(&pl.path) == key
                    && pl.kind == crate::shell::PlaceKind::Cloud
            });
            (default, text, section, is_cloud)
        };
        if !on_home {
            // The box is drawn in the sidebar row: bring that row into view.
            // A collapsed sidebar opens over the content for the rename (as
            // a favorite's does), and a collapsed/hidden section or group
            // holding the row opens, so the box is never typed into blind.
            if self.sidebar_is_rail() {
                self.rename_peek(cx);
            }
            let path = path.to_path_buf();
            SettingsStore::global(cx).update(cx, |s, cx| {
                s.update(
                    |st| {
                        if let Some(section) = section {
                            st.collapsed_sections.retain(|c| *c != section);
                            st.set_hidden(section, false);
                        }
                        // A cloud row draws the box too; open Cloud as well
                        // (it has no hidden-section entry of its own here).
                        if is_cloud {
                            st.sidebar_cloud_collapsed = false;
                        }
                        for group in &mut st.sidebar_groups {
                            if group.items.iter().any(|p| {
                                crate::place_names::key(p) == crate::place_names::key(&path)
                            }) {
                                group.collapsed = false;
                                group.hidden = false;
                            }
                        }
                    },
                    cx,
                );
            });
        }
        self.open_place_box(path, default, text, false, on_home, window, cx);
    }

    /// Starts renaming the folder `path` of the tree, in its row.
    pub(super) fn start_folder_rename(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_sidebar_renames(window, cx);
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return;
        };
        // The tree is drawn in the full sidebar, which is open over the content while it is
        // collapsed: it stays until the name is in.
        if self.sidebar_is_rail() {
            self.rename_peek(cx);
        }
        self.open_place_box(path, name.clone(), name, true, false, window, cx);
    }

    /// Opens the box for `path` (`folder`: [`PlaceRename::folder`]) with `text` in it, selected.
    fn open_place_box(
        &mut self,
        path: &Path,
        default: String,
        text: String,
        folder: bool,
        on_home: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            let mut input = TextInput::new("", cx);
            if folder {
                input.set_max_len(arke_core::path::NAME_MAX);
            }
            input.set_text(text, cx);
            input.select_all_text(cx);
            input
        });
        let focus = input.read(cx).focus_handle(cx);
        let subscriptions =
            [
                cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::Confirm => this.commit_place_rename(window, cx),
                        InputEvent::Cancel => this.cancel_place_rename(window, cx),
                        InputEvent::Changed => {}
                    }
                }),
                // Clicking elsewhere keeps what was typed, like renaming a file.
                cx.on_blur(&focus, window, |this, window, cx| {
                    this.commit_place_rename(window, cx);
                }),
            ];
        self.sidebar.update(cx, |s, _| {
            s.place_rename = Some(PlaceRename {
                path: path.to_path_buf(),
                folder,
                on_home,
                default,
                input,
                _subscriptions: subscriptions,
            });
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    fn commit_place_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_place_rename_inner(window, cx, true);
    }

    /// Ends every in-place rename in the sidebar (place/folder, favorite,
    /// group, root, search collection, saved search, pinned tab, custom
    /// group), keeping what was typed as a click away does. Called before
    /// the view changes -- Home, Settings, a folder, another tab or pane --
    /// and before another rename starts, so a box never stays open across
    /// views or beside another box, and the alias applies everywhere at
    /// once. A folder name that can't be taken is dropped here (the notice
    /// still says why) instead of the box being restored over the new
    /// view; Enter, Esc and click-away in place are unchanged. Idempotent:
    /// each commit takes its state first, so a blur or deferred click-away
    /// confirm arriving afterwards is a no-op. Focus goes to what is shown
    /// now; the navigation that follows focuses its destination.
    pub(super) fn finish_sidebar_renames(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_place_rename_inner(window, cx, false);
        self.commit_favorite_rename(window, cx);
        self.commit_tab_rename(window, cx);
        self.sidebar.update(cx, |s, cx| s.commit_group_rename(cx));
    }

    fn commit_place_rename_inner(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        keep_box_on_error: bool,
    ) {
        let Some(rename) = self.sidebar.update(cx, |s, _| s.place_rename.take()) else {
            return;
        };
        if rename.folder {
            self.commit_folder_rename(rename, window, cx, keep_box_on_error);
            return;
        }
        let typed = rename.input.read(cx).committed_text();
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.rename_place(&rename.path, &typed, &rename.default);
                    // The place alias is the one shown now; a path-keyed
                    // root alias from an older build must not shadow it
                    // (or survive an empty/reset rename).
                    st.root_aliases
                        .remove(&crate::place_names::key(&rename.path));
                },
                cx,
            );
        });
        self.end_rename_peek(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Renames the folder to what was typed. With a name it can't have the box stays, to put it
    /// right, as in the list, and a notice says why.
    fn commit_folder_rename(
        &mut self,
        rename: PlaceRename,
        window: &mut Window,
        cx: &mut Context<Self>,
        keep_box_on_error: bool,
    ) {
        let typed = rename.input.read(cx).text().to_owned();
        let view = self.active_view().clone();
        let renamed = view.update(cx, |view, cx| {
            let renamed = view.rename_folder(&rename.path, &typed, cx);
            if let Err(problem) = &renamed {
                view.notice.text = Some(problem.to_string());
                cx.notify();
            }
            renamed
        });
        if renamed.is_ok() || !keep_box_on_error {
            // Leaving the view (`keep_box_on_error` false): a name that
            // can't be taken is dropped, not restored over the new view.
            self.end_rename_peek(cx);
            self.focus_active(window, cx);
        } else {
            window.focus(&rename.input.read(cx).focus_handle(cx), cx);
            self.sidebar
                .update(cx, |s, _| s.place_rename = Some(rename));
        }
        cx.notify();
    }

    fn cancel_place_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .sidebar
            .update(cx, |s, _| s.place_rename.take().is_some())
        {
            self.end_rename_peek(cx);
            self.focus_active(window, cx);
            cx.notify();
        }
    }
}
