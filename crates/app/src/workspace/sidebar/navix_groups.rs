// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Custom sidebar groups, OneCommander-style: the "New group" button at the foot of
//! the sidebar makes a user-named group; its `+` adds a folder to the group (the
//! folder in the active pane, or one picked in the system dialog), and the group
//! itself can be renamed (✎, typed in place), collapsed, moved up/down and deleted.
//! An item opens in the active pane on a click, in the left or right pane from its hover
//! split icon, and is moved up/down or removed (×) from the same hover row.
//! Groups and their items, in their order, persist in settings (`sidebar_groups`),
//! so they survive restarts; Favorites are untouched by any of this. The built-in
//! sections (Drives/This PC with capacity bars, Network, Favorites, Cloud, Recycle
//! Bin, Shelf) keep their own collapse/hide/reorder as before.

use std::path::PathBuf;

use gpui::{
    AnyElement, ClickEvent, Context, Entity, Focusable, MouseButton, MouseDownEvent, SharedString,
    Subscription, Window, div, prelude::*, svg,
};
use rust_i18n::t;

use super::{Sidebar, SidebarAction, SidebarEvent, row};
use crate::assets::Icon;
use crate::settings::{SettingsStore, SidebarGroup};
use crate::text_input::{InputEvent, TextInput};
use crate::theme;

/// A group being renamed in place.
pub(super) struct GroupRename {
    ix: usize,
    input: Entity<TextInput>,
    _subscriptions: [Subscription; 2],
}

impl Sidebar {
    /// The custom groups and the "New group" button, above Settings in the footer.
    pub(super) fn render_sidebar_groups(&self, cx: &mut Context<Self>) -> AnyElement {
        if !SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("sidebar_custom_groups")
        {
            return div().into_any_element();
        }
        let groups = SettingsStore::global(cx)
            .read(cx)
            .settings
            .sidebar_groups
            .clone();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (ix, group) in groups.iter().enumerate() {
            // Hidden by its switch in Settings > Sidebar and Home >
            // Sidebar: not drawn, data kept, shown again from there.
            if group.hidden {
                continue;
            }
            // Move up/down swap with the nearest shown group, so a
            // hidden group between two shown ones doesn't swallow a
            // click with no visible change.
            let up = (0..ix).rev().find(|&at| !groups[at].hidden);
            let down = (ix + 1..groups.len()).find(|&at| !groups[at].hidden);
            rows.push(self.group_header(ix, group, up, down, cx));
            if !group.collapsed {
                for (at, path) in group.items.iter().enumerate() {
                    rows.push(self.group_item(ix, at, group.items.len(), path.clone(), cx));
                }
                if group.items.is_empty() {
                    rows.push(
                        div()
                            .mx(theme::s_8())
                            .px(theme::s_8())
                            .text_size(theme::fs_12())
                            .text_color(theme::text_subtle())
                            .child(t!("sidebar.navix_group_empty").into_owned())
                            .into_any_element(),
                    );
                }
            }
        }
        rows.push(
            div()
                .id("sidebar-new-group")
                .debug_selector(|| "sidebar-new-group".to_owned())
                .mx(theme::s_8())
                .px(theme::s_8())
                .h(theme::h_row_side())
                .flex()
                .items_center()
                .gap(theme::s_8())
                .rounded(theme::r_8())
                .cursor_pointer()
                .text_size(theme::fs_13())
                .text_color(theme::text_muted())
                .hover(|s| s.bg(theme::wash()))
                .child(
                    svg()
                        .path(Icon::Plus.path())
                        .flex_none()
                        .size(theme::icon())
                        .text_color(theme::text_muted()),
                )
                .child(t!("sidebar.navix_new_group").into_owned())
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.new_group(window, cx);
                }))
                .into_any_element(),
        );
        div()
            .flex()
            .flex_col()
            .gap(theme::s_2())
            .children(rows)
            .into_any_element()
    }

    fn group_header(
        &self,
        ix: usize,
        group: &SidebarGroup,
        up: Option<usize>,
        down: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let renaming = self.group_rename.as_ref().filter(|r| r.ix == ix);
        let title: AnyElement = match renaming {
            // The shared box: a press anywhere else keeps what was typed,
            // as every other in-place rename does.
            Some(rename) => crate::place_names::rename_box(rename.input.clone()),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::fs_14())
                .font_weight(theme::FW_STRONG)
                .text_color(theme::text())
                .child(SharedString::from(group.name.clone()))
                .into_any_element(),
        };
        let button = |id: &'static str, label: &'static str, tip: String| {
            div()
                .id((id, ix))
                .flex_none()
                .px(theme::s_4())
                .cursor_pointer()
                .text_size(theme::fs_13())
                .text_color(theme::text_subtle())
                .hover(|s| s.text_color(theme::text()))
                .child(label)
                .tooltip(crate::workspace::tooltip(tip))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        div()
            .id(("sidebar-group", ix))
            .debug_selector(move || format!("sidebar-group-{ix}"))
            .mx(theme::s_8())
            .px(theme::s_8())
            .h(theme::h_row_side())
            .flex()
            .items_center()
            .gap(theme::s_4())
            .rounded(theme::r_8())
            .cursor_pointer()
            .hover(|s| s.bg(theme::wash()))
            .child(
                svg()
                    .path(Icon::ChevronRight.path())
                    .flex_none()
                    .size(theme::icon_sm())
                    .text_color(theme::text_subtle())
                    .with_transformation(gpui::Transformation::rotate(gpui::percentage(
                        if group.collapsed { 0. } else { 0.25 },
                    ))),
            )
            .child(title)
            // "+ add folder to group": the current folder, or one picked in the
            // system folder dialog.
            .child(
                button(
                    "group-add",
                    "+",
                    t!("sidebar.group_add_current").into_owned(),
                )
                .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    cx.emit(SidebarEvent::OpenMenu {
                        position: window.mouse_position(),
                        items: vec![
                            row(
                                t!("sidebar.group_add_current"),
                                SidebarAction::GroupAddCurrent(ix),
                            ),
                            row(
                                t!("sidebar.group_add_pick"),
                                SidebarAction::GroupPickFolder(ix),
                            ),
                        ],
                    });
                })),
            )
            .child(
                button(
                    "group-rename",
                    "✎",
                    t!("sidebar.group_rename").into_owned(),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.start_group_rename(ix, window, cx)
                })),
            )
            .when_some(up, |d, up| {
                d.child(
                    button(
                        "group-up",
                        "↑",
                        t!("sidebar.group_move_up").into_owned(),
                    )
                    .on_click(
                        cx.listener(move |_, _: &ClickEvent, _, cx| move_group(ix, up, cx)),
                    ),
                )
            })
            .when_some(down, |d, down| {
                d.child(
                    button(
                        "group-down",
                        "↓",
                        t!("sidebar.group_move_down").into_owned(),
                    )
                    .on_click(
                        cx.listener(move |_, _: &ClickEvent, _, cx| move_group(ix, down, cx)),
                    ),
                )
            })
            .child(
                button(
                    "group-delete",
                    "×",
                    t!("sidebar.group_delete").into_owned(),
                )
                .on_click(cx.listener(
                move |_, _: &ClickEvent, _, cx| {
                    SettingsStore::global(cx).update(cx, |s, cx| {
                        s.update(
                            |st| {
                                if ix < st.sidebar_groups.len() {
                                    st.sidebar_groups.remove(ix);
                                }
                            },
                            cx,
                        );
                    });
                },
                )),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SidebarEvent::OpenMenu {
                        position: e.position,
                        items: vec![row(
                            t!("menu.rename_alias"),
                            SidebarAction::RenameCustomGroup(ix),
                        )],
                    });
                }),
            )
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                SettingsStore::global(cx).update(cx, |s, cx| {
                    s.update(
                        |st| {
                            if let Some(group) = st.sidebar_groups.get_mut(ix) {
                                group.collapsed = !group.collapsed;
                            }
                        },
                        cx,
                    );
                });
            }))
            .into_any_element()
    }

    fn group_item(
        &self,
        ix: usize,
        at: usize,
        count: usize,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let real = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| path.display().to_string());
        let settings = &SettingsStore::global(cx).read(cx).settings;
        let name = crate::place_names::shown_name(&settings.place_names, &path)
            .unwrap_or_else(|| real.clone());
        let tip = crate::place_names::alias_tooltip(&settings.place_names, &path, &real);
        let renaming = self.place_rename_box(&path);
        let menu_path = path.clone();
        let group = SharedString::from(format!("sidebar-group-item-{ix}-{at}"));
        let open_path = path.clone();
        let middle_path = path.clone();
        // The hover row's small buttons: move the item up/down in its group, or
        // remove it. The order persists in settings, as the group's own does.
        let small = |id: &'static str, label: &'static str, tip: String| {
            div()
                .id((id, ix * 1000 + at))
                .flex_none()
                .px(theme::s_4())
                .cursor_pointer()
                .text_size(theme::fs_13())
                .text_color(theme::text_subtle())
                .hover(|s| s.text_color(theme::text()))
                .child(label)
                .tooltip(crate::workspace::tooltip(tip))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        };
        div()
            .id(("sidebar-group-item", ix * 1000 + at))
            .group(group.clone())
            .relative()
            .mx(theme::s_8())
            .pl(theme::s_24())
            .pr(theme::s_8())
            .h(theme::h_row_side())
            .flex()
            .items_center()
            .gap(theme::s_8())
            .rounded(theme::r_8())
            .cursor_pointer()
            .hover(|s| s.bg(theme::wash()))
            .child(
                svg()
                    .path(Icon::Folder.path())
                    .flex_none()
                    .size(theme::icon())
                    .text_color(theme::text_muted()),
            )
            .child(match renaming {
                Some(input) => crate::place_names::rename_box(input),
                None => div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs_13())
                    .text_color(theme::text())
                    .child(SharedString::from(name))
                    .into_any_element(),
            })
            .when_some(tip, |d, tip| d.tooltip(crate::workspace::tooltip(tip)))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .invisible()
                    .group_hover(group.clone(), gpui::Styled::visible)
                    .when(at > 0, |d| {
                        d.child(
                            small(
                                "group-item-up",
                                "↑",
                                t!("sidebar.group_item_move_up").into_owned(),
                            )
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                move_group_item(ix, at, -1, cx);
                            })),
                        )
                    })
                    .when(at + 1 < count, |d| {
                        d.child(
                            small(
                                "group-item-down",
                                "↓",
                                t!("sidebar.group_item_move_down").into_owned(),
                            )
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                move_group_item(ix, at, 1, cx);
                            })),
                        )
                    })
                    .child(
                        small(
                            "group-item-remove",
                            "×",
                            t!("sidebar.group_item_remove").into_owned(),
                        )
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                            SettingsStore::global(cx).update(cx, |s, cx| {
                                s.update(
                                    |st| {
                                        if let Some(group) = st.sidebar_groups.get_mut(ix)
                                            && at < group.items.len()
                                        {
                                            group.items.remove(at);
                                        }
                                    },
                                    cx,
                                );
                            });
                        })),
                    ),
            )
            // The hover split icon, at the row's right edge over the
            // move/remove buttons' left: open in the left or right
            // pane. It sits left of those buttons by their width, so
            // nothing overlaps.
            .child(self.pane_button(group, path, theme::scaled_px(64.), cx))
            .on_click(cx.listener(move |_, e: &ClickEvent, _, cx| {
                cx.emit(SidebarEvent::Open {
                    path: open_path.clone(),
                    modifiers: e.modifiers(),
                });
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                    cx.emit(SidebarEvent::OpenMiddle {
                        path: middle_path.clone(),
                        modifiers: e.modifiers,
                    });
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SidebarEvent::FolderMenu {
                        path: menu_path.clone(),
                        depth: 0,
                        favorite: false,
                        position: e.position,
                    });
                }),
            )
            .into_any_element()
    }

    /// "New group": adds a group (named "Group N") and starts renaming it, so the
    /// user names it right away, as OneCommander does.
    fn new_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ix = SettingsStore::global(cx)
            .read(cx)
            .settings
            .sidebar_groups
            .len();
        SettingsStore::global(cx).update(cx, |s, cx| {
            s.update(
                |st| {
                    st.sidebar_groups.push(SidebarGroup {
                        name: format!("Group {}", ix + 1),
                        collapsed: false,
                        hidden: false,
                        items: Vec::new(),
                        other: serde_json::Map::new(),
                    });
                },
                cx,
            );
        });
        self.start_group_rename(ix, window, cx);
    }

    pub(super) fn start_group_rename(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_group_rename(cx);
        let Some(name) = SettingsStore::global(cx)
            .read(cx)
            .settings
            .sidebar_groups
            .get(ix)
            .map(|g| g.name.clone())
        else {
            return;
        };
        let input = cx.new(|cx| {
            let mut input = TextInput::new("", cx);
            input.set_text(name, cx);
            input.select_all_text(cx);
            input
        });
        let focus = input.read(cx).focus_handle(cx);
        let subscriptions = [
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Confirm => this.commit_group_rename(cx),
                    InputEvent::Cancel => {
                        this.group_rename = None;
                        cx.notify();
                    }
                    InputEvent::Changed => {}
                },
            ),
            cx.on_blur(&focus, window, |this, _, cx| this.commit_group_rename(cx)),
        ];
        self.group_rename = Some(GroupRename {
            ix,
            input,
            _subscriptions: subscriptions,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(in crate::workspace) fn commit_group_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.group_rename.take() else {
            return;
        };
        let typed = rename.input.read(cx).committed_text().trim().to_owned();
        if !typed.is_empty() {
            SettingsStore::global(cx).update(cx, |s, cx| {
                s.update(
                    |st| {
                        if let Some(group) = st.sidebar_groups.get_mut(rename.ix) {
                            group.name = typed.clone();
                        }
                    },
                    cx,
                );
            });
        }
        cx.notify();
    }
}

/// Swaps group `ix` with group `to` (its nearest shown neighbour);
/// the order persists.
fn move_group(ix: usize, to: usize, cx: &mut gpui::App) {
    SettingsStore::global(cx).update(cx, |s, cx| {
        s.update(
            |st| {
                if ix < st.sidebar_groups.len() && to < st.sidebar_groups.len() {
                    st.sidebar_groups.swap(ix, to);
                }
            },
            cx,
        );
    });
}

/// Moves item `at` of group `ix` one place up (`by` -1) or down (+1); the order
/// persists, as the group's own order does.
fn move_group_item(ix: usize, at: usize, by: isize, cx: &mut gpui::App) {
    SettingsStore::global(cx).update(cx, |s, cx| {
        s.update(
            |st| {
                if let Some(group) = st.sidebar_groups.get_mut(ix) {
                    let to = at as isize + by;
                    if at < group.items.len() && to >= 0 && (to as usize) < group.items.len() {
                        group.items.swap(at, to as usize);
                    }
                }
            },
            cx,
        );
    });
}
