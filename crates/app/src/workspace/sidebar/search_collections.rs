// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX Feature 6: saved search collections in the sidebar. Each saved
//! search is a live folder: clicking it runs its query in the active pane
//! (nothing is stored but the query, nothing runs until clicked).
//! Collections collapse, can be added with "+" and removed with "×"
//! (their searches become ungrouped, never deleted). Built-in searches
//! sit under "Built-in", ungrouped ones under "Saved searches"; both of
//! those headings collapse too (arrow or label), remembered in settings
//! like a user collection's own collapsed state.
//! Gated by both the saved-searches and collections feature switches.

use gpui::{
    AnyElement, ClickEvent, Context, Entity, MouseButton, MouseDownEvent, SharedString, div,
    prelude::*, svg,
};
use rust_i18n::t;

use super::{Sidebar, SidebarAction, SidebarEvent, row};
use crate::assets::Icon;
use crate::navix::SavedSearch;
use crate::settings::SettingsStore;
use crate::theme;

impl Sidebar {
    pub(super) fn render_search_collections(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = &SettingsStore::global(cx).read(cx).settings;
        // Its own switch in Settings > Sidebar and Home > Sidebar
        // hides the whole section; the features gate it as well.
        if !settings.sidebar_search_collections
            || !settings.feature("saved_searches")
            || !settings.feature("saved_search_collections")
        {
            return div().into_any_element();
        }
        let collections = settings.navix_search_collections.clone();
        let mine = settings.navix_saved_searches.clone();
        let builtin_collapsed = settings.navix_search_builtin_collapsed;
        let saved_collapsed = settings.navix_search_saved_collapsed;
        let mut rows: Vec<AnyElement> = Vec::new();
        // Heading with "+" for a new collection.
        rows.push(
            div()
                .mx(theme::s_8())
                .px(theme::s_8())
                .h(theme::h_row_side())
                .flex()
                .items_center()
                .gap(theme::s_4())
                .child(match self.root_rename_box("search_collections") {
                    Some(input) => crate::place_names::rename_box(input),
                    None => div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::fs_14())
                        .font_weight(theme::FW_STRONG)
                        .text_color(theme::text())
                        .child(crate::prefs::root_name(
                            "search_collections",
                            "Search collections".into(),
                        ))
                        .into_any_element(),
                })
                .child(
                    div()
                        .id("search-collection-new")
                        .flex_none()
                        .px(theme::s_4())
                        .cursor_pointer()
                        .text_size(theme::fs_13())
                        .text_color(theme::text_subtle())
                        .hover(|s| s.text_color(theme::text()))
                        .child("+")
                        .tooltip(crate::workspace::tooltip(
                            "New search collection".to_owned(),
                        ))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            SettingsStore::global(cx).update(cx, |store, cx| {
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
                                        s.navix_search_collections.push(
                                            crate::navix::SearchCollection {
                                                name: format!("Collection {n}"),
                                                collapsed: false,
                                            },
                                        );
                                    },
                                    cx,
                                );
                            });
                        })),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|_, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(SidebarEvent::OpenMenu {
                            position: e.position,
                            items: super::sections::root_alias_rows("search_collections", cx),
                        });
                    }),
                )
                .into_any_element(),
        );
        // Built-ins.
        rows.push(collection_header(
            &crate::prefs::root_name("search_builtin", "Built-in".into()),
            builtin_collapsed,
            HeaderKind::BuiltIn,
            self.root_rename_box("search_builtin"),
            cx,
        ));
        if !builtin_collapsed {
            for search in crate::navix::builtin_searches() {
                rows.push(search_row(
                    &search,
                    self.saved_search_rename_box(&search.name),
                    cx,
                ));
            }
        }
        // User collections.
        for (ix, collection) in collections.iter().enumerate() {
            rows.push(collection_header(
                &collection.name,
                collection.collapsed,
                HeaderKind::User(ix),
                self.search_collection_rename_box(ix),
                cx,
            ));
            if !collection.collapsed {
                let mut any = false;
                for search in mine.iter().filter(|s| s.collection == collection.name) {
                    any = true;
                    rows.push(search_row(
                        search,
                        self.saved_search_rename_box(&search.name),
                        cx,
                    ));
                }
                if !any {
                    rows.push(empty_row("Empty — use Organize saved searches to add one."));
                }
            }
        }
        // Ungrouped.
        let ungrouped: Vec<&SavedSearch> =
            mine.iter().filter(|s| s.collection.is_empty()).collect();
        if !ungrouped.is_empty() {
            rows.push(collection_header(
                &crate::prefs::root_name("search_saved", "Saved searches".into()),
                saved_collapsed,
                HeaderKind::Saved,
                self.root_rename_box("search_saved"),
                cx,
            ));
            if !saved_collapsed {
                for search in ungrouped {
                    rows.push(search_row(
                        search,
                        self.saved_search_rename_box(&search.name),
                        cx,
                    ));
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(theme::s_2())
            .children(rows)
            .into_any_element()
    }
}

fn empty_row(text: &'static str) -> AnyElement {
    div()
        .mx(theme::s_8())
        .px(theme::s_8())
        .pl(theme::s_24())
        .text_size(theme::fs_12())
        .text_color(theme::text_subtle())
        .child(text)
        .into_any_element()
}

/// Which collection a heading belongs to: the built-ins, the ungrouped
/// saved searches, or a user collection by index. All three collapse.
#[derive(Clone, Copy)]
enum HeaderKind {
    BuiltIn,
    Saved,
    User(usize),
}

/// A collection heading: the arrow and the label both collapse/expand
/// it (the whole heading is the click target, persisted). A user
/// collection also carries "×" to delete it (searches become ungrouped).
fn collection_header(
    name: &str,
    collapsed: bool,
    kind: HeaderKind,
    renaming: Option<Entity<crate::text_input::TextInput>>,
    cx: &mut Context<Sidebar>,
) -> AnyElement {
    let is_renaming = renaming.is_some();
    let mut header = div()
        .id(SharedString::from(format!(
            "search-collection-header-{name}"
        )))
        .debug_selector({
            let name = name.to_owned();
            move || format!("search-collection-header-{name}")
        })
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
                    if collapsed { 0. } else { 0.25 },
                ))),
        )
        .child(match renaming {
            Some(input) => crate::place_names::rename_box(input),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::fs_13())
                .font_weight(theme::FW_STRONG)
                .text_color(theme::text())
                .child(SharedString::from(name.to_owned()))
                .into_any_element(),
        });
    if let HeaderKind::User(ix) = kind {
        header = header.child(
            div()
                .id(("search-collection-delete", ix))
                .flex_none()
                .px(theme::s_4())
                .cursor_pointer()
                .text_size(theme::fs_13())
                .text_color(theme::text_subtle())
                .hover(|s| s.text_color(theme::text()))
                .child("×")
                .tooltip(crate::workspace::tooltip(
                    "Delete collection (searches become ungrouped)".to_owned(),
                ))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    SettingsStore::global(cx).update(cx, |store, cx| {
                        store.update(
                            |s| {
                                if ix < s.navix_search_collections.len() {
                                    let gone = s.navix_search_collections.remove(ix).name;
                                    for search in &mut s.navix_saved_searches {
                                        if search.collection == gone {
                                            search.collection.clear();
                                        }
                                    }
                                }
                            },
                            cx,
                        );
                    });
                })),
        );
    }
    header
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let items = match kind {
                    HeaderKind::BuiltIn => super::sections::root_alias_rows("search_builtin", cx),
                    HeaderKind::Saved => super::sections::root_alias_rows("search_saved", cx),
                    HeaderKind::User(ix) => vec![row(
                        t!("menu.rename_alias"),
                        SidebarAction::RenameSearchCollection(ix),
                    )],
                };
                cx.emit(SidebarEvent::OpenMenu {
                    position: e.position,
                    items,
                });
            }),
        )
        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
            if is_renaming {
                return;
            }
            SettingsStore::global(cx).update(cx, |store, cx| {
                store.update(
                    |s| match kind {
                        HeaderKind::BuiltIn => {
                            s.navix_search_builtin_collapsed = !s.navix_search_builtin_collapsed;
                        }
                        HeaderKind::Saved => {
                            s.navix_search_saved_collapsed = !s.navix_search_saved_collapsed;
                        }
                        HeaderKind::User(ix) => {
                            if let Some(collection) = s.navix_search_collections.get_mut(ix) {
                                collection.collapsed = !collection.collapsed;
                            }
                        }
                    },
                    cx,
                );
            });
        }))
        .into_any_element()
}

/// One saved search as a live folder: click runs it in the active pane.
fn search_row(
    search: &SavedSearch,
    renaming: Option<Entity<crate::text_input::TextInput>>,
    cx: &mut Context<Sidebar>,
) -> AnyElement {
    let query = search.query.clone();
    let subfolders = search.subfolders;
    let is_renaming = renaming.is_some();
    let menu_name = search.name.clone();
    let builtin = crate::navix::builtin_searches()
        .iter()
        .any(|b| b.name == search.name && b.query == search.query);
    div()
        .id(SharedString::from(format!(
            "search-collection-item-{}",
            search.name
        )))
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
                .child(SharedString::from(search.name.clone()))
                .into_any_element(),
        })
        .tooltip(crate::workspace::tooltip(format!(
            "{} — click to run",
            search.query
        )))
        .when(!builtin, |d| {
            d.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SidebarEvent::OpenMenu {
                        position: e.position,
                        items: vec![row(
                            t!("menu.rename_alias"),
                            SidebarAction::RenameSavedSearch(menu_name.clone()),
                        )],
                    });
                }),
            )
        })
        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
            if is_renaming {
                return;
            }
            cx.emit(SidebarEvent::RunSavedSearch {
                query: query.clone(),
                subfolders,
            });
        }))
        .into_any_element()
}
