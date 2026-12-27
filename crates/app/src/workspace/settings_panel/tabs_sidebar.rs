// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Settings › Tabs and windows › Tabs, and Sidebar and Home: where the tabs go and what opening
//! and closing them does, and how the sidebar behaves. Sidebar and Home has two groups,
//! Sidebar and Home, drawn the same way: a "Sections" card heading the section switches,
//! each labelled with just the section's name under its group heading. The two are
//! independent, so hiding Favorites or Network in the sidebar leaves it on Home, and
//! the other way round. The sections' order is arranged in the sidebar itself
//! (`layout.rs`, R-10), and a section hidden here comes back here or from the sidebar's
//! menus (#323). The Recycle Bin among the favorites is also changed from the sidebar's
//! own menus (#308); this is a second place for the same setting.

use std::borrow::Cow;

use gpui::{Focusable as _, div, prelude::*};

use crate::theme;

/// Root/special folders that can be given a display alias, by settings id and
/// their usual name (the input's placeholder).
pub(super) const ROOT_ALIASES: [(&str, &str); 11] = [
    ("this_pc", "This PC"),
    ("home", "Home"),
    ("favorites", "Favorites"),
    ("network", "Network"),
    ("recycle_bin", "Recycle Bin"),
    ("shelf", "Shelf"),
    ("cloud", "Cloud"),
    ("search_collections", "Search collections"),
    ("search_builtin", "Built-in"),
    ("search_saved", "Saved searches"),
    ("recent", "Recent"),
];

/// Display aliases for root folders, one row like the drive title below: pick
/// the root, type its display name (e.g. "My Computer" for This PC); it
/// applies as typed, empty (or the reset button) brings the usual name back.
/// Each root keeps its own input, so switching the dropdown loses nothing.
/// Display only: the folders themselves are not renamed.
pub(super) fn root_aliases(p: &Page<'_>, cx: &mut Context<SettingsPanel>) -> AnyElement {
    let selected = p.panel.alias_selected.min(ROOT_ALIASES.len() - 1);
    let (id, usual) = ROOT_ALIASES[selected];
    let options: Vec<(usize, Cow<'static, str>)> = ROOT_ALIASES
        .iter()
        .enumerate()
        .map(|(ix, (_, usual))| (ix, Cow::Borrowed(*usual)))
        .collect();
    let view = p.ui.view.clone();
    let pick_root = choice_with(
        "root-alias-root",
        &options,
        selected,
        move |ix, cx| {
            let _ = view.update(cx, |this, cx| {
                this.alias_selected = ix;
                cx.notify();
            });
        },
        None,
        p.ui,
    );
    let input = p.panel.alias_inputs[selected].clone();
    let focused = input.read(cx).focus_handle(cx).is_focused(p.window);
    let field = crate::components::field_frame(focused)
        .w(theme::scaled_px(180.))
        .max_w_full()
        .child(input.clone())
        .into_any_element();
    let has_alias = p.s.root_aliases.contains_key(id);
    let label = t!("settings.reset_row", name = usual).into_owned();
    let reset =
        crate::components::IconButton::new("root-alias-reset", Icon::Restore, label.clone())
            .size(crate::components::IconButtonSize::Medium)
            .quiet()
            .key_stop()
            .disabled(!has_alias)
            .selector("root-alias-reset")
            .tooltip(crate::workspace::tooltip(label))
            .on_click(cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                let ix = this.alias_selected.min(ROOT_ALIASES.len() - 1);
                let id = ROOT_ALIASES[ix].0;
                this.alias_inputs[ix].update(cx, |input, cx| input.set_text("", cx));
                set(cx, |s| {
                    s.root_aliases.remove(id);
                });
                cx.notify();
            }))
            .into_any_element();
    let control = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(theme::s_8())
        .child(pick_root)
        .child(field)
        .child(reset)
        .into_any_element();
    card(
        Icon::Sidebar,
        t!("settings.root_aliases"),
        Some(t!("settings.root_aliases_desc")),
        control,
    )
}

pub(super) fn drive_title_options() -> [(u8, Cow<'static, str>); 4] {
    [
        (0, Cow::Borrowed("C:")),
        (1, Cow::Borrowed("Name (C:)")),
        (2, Cow::Borrowed("[Name] C:")),
        (3, Cow::Borrowed("C: [Name]")),
    ]
}

/// Drive pane title display format.
pub(super) fn drive_title(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Drive,
        t!("settings.drive_title"),
        None,
        choice(
            "drive-title",
            &drive_title_options(),
            p.s.drive_title_format,
            |st, v| st.drive_title_format = v,
            p.ui,
        ),
    )
}

use gpui::{AnyElement, Context};
use rust_i18n::t;

use super::rows::{card, choice, choice_with, needs, set, sub_row, switch};
use super::startup::{folder_row, unless_folder};
use super::{Browse, Page, SettingsPanel};
use crate::assets::Icon;
use crate::settings::{HomePart, LastTabAction, NewTabAction, SidebarSection, TabLayout};

/// Side or top.
pub(super) fn tab_layout_options() -> [(TabLayout, Cow<'static, str>); 2] {
    [
        (TabLayout::Vertical, t!("settings.tabs_side")),
        (TabLayout::Horizontal, t!("settings.tabs_top")),
    ]
}

pub(super) fn tab_layout(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::TabsSide,
        t!("settings.tabs"),
        None,
        choice(
            "tabs",
            &tab_layout_options(),
            p.s.tab_layout,
            |st, v| st.tab_layout = v,
            p.ui,
        ),
    )
}

/// Under the Tabs card: a double click on a tab closes it, but for a pinned one (#471). Off at
/// first, so a double click only shows the tab, as before.
pub(super) fn tab_double_click(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    sub_row(
        t!("settings.double_click_closes_tab"),
        switch(
            "double-click-closes-tab",
            p.s.double_click_closes_tab,
            |st| {
                st.double_click_closes_tab = !st.double_click_closes_tab;
            },
        ),
    )
}

pub(super) fn one_tab_per_folder(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::TabOpen,
        t!("settings.one_tab_per_folder"),
        None,
        switch("one-tab-per-folder", p.s.one_tab_per_folder, |st| {
            st.one_tab_per_folder = !st.one_tab_per_folder;
        }),
    )
}

/// `name` for a choice that opens Home, or what opens instead while Home is off (`home`).
fn opens_home(home: bool, name: Cow<'static, str>) -> Cow<'static, str> {
    if home {
        name
    } else {
        t!("settings.start_home")
    }
}

/// What Ctrl+T does (#90). `home`: there is a Home.
pub(super) fn new_tab_options(home: bool) -> [(NewTabAction, Cow<'static, str>); 4] {
    [
        (NewTabAction::GoToFolder, t!("settings.new_tab_box")),
        (
            NewTabAction::Home,
            opens_home(home, t!("settings.new_tab_home")),
        ),
        (NewTabAction::CurrentFolder, t!("cmd.new_tab")),
        (NewTabAction::Folder, t!("settings.chosen_folder")),
    ]
}

pub(super) fn new_tab(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::TabNew,
        t!("settings.new_tab"),
        None,
        choice_with(
            "new-tab",
            &new_tab_options(p.s.home_on()),
            p.s.new_tab,
            unless_folder(
                (NewTabAction::Folder, p.s.new_tab_folder.is_some()),
                Browse::NewTabFolder,
                |st, v| st.new_tab = v,
                p.ui,
            ),
            None,
            p.ui,
        ),
    )
}

pub(super) fn new_tab_folder(p: &Page<'_>, cx: &mut Context<SettingsPanel>) -> AnyElement {
    folder_row(
        "new-tab-folder",
        p.s.new_tab_folder.as_deref(),
        Browse::NewTabFolder,
        cx,
    )
}

/// What closing the last tab does (#253, #255). `home`: there is a Home.
pub(super) fn last_tab_options(home: bool) -> [(LastTabAction, Cow<'static, str>); 2] {
    [
        (LastTabAction::CloseWindow, t!("settings.last_tab_close")),
        (
            LastTabAction::Home,
            opens_home(home, t!("settings.last_tab_home")),
        ),
    ]
}

pub(super) fn last_tab(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Close,
        t!("settings.last_tab"),
        None,
        choice(
            "last-tab",
            &last_tab_options(p.s.home_on()),
            p.s.last_tab,
            |st, v| st.last_tab = v,
            p.ui,
        ),
    )
}

/// Also on the right-click menu of the collapsed sidebar; off by default.
pub(super) fn sidebar_peek(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Sidebar,
        t!("settings.sidebar_peek"),
        None,
        switch("sidebar-peek", p.s.sidebar_peek, |st| {
            st.sidebar_peek = !st.sidebar_peek;
        }),
    )
}

pub(super) fn sidebar_follow(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Subfolders,
        t!("settings.sidebar_follow"),
        None,
        switch("sidebar-follow", p.s.sidebar_follow, |st| {
            st.sidebar_follow = !st.sidebar_follow;
        }),
    )
}

/// The card heading the sidebar's own section switches ("Sections"
/// under the Sidebar heading): Home, Favorites, This PC and Network,
/// one switch each under it, each labelled with just the section's
/// name — the heading already says where they apply, so no row
/// repeats "in the sidebar". The same hiding the sections' own menus
/// do (#323), in Settings where it can be found again. Cloud, Search
/// collections and the custom groups have their cards below, also
/// under their plain names; what Home shows is under Home, likewise
/// plain. (The rows' names in Settings search and the reset words
/// stay qualified — "Favorites in the sidebar" beside "Favorites on
/// Home" — through their registry titles and the search's group
/// context.)
pub(super) fn sidebar_sections(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    let _ = p;
    card(
        Icon::Sidebar,
        t!("settings.sidebar_sections"),
        Some(t!("settings.sidebar_sections_desc")),
        div().into_any_element(),
    )
}

/// One sidebar section's switch under [`sidebar_sections`], labelled
/// with just the section's own name (its alias, when it has one).
fn sidebar_section(
    section: SidebarSection,
    alias_id: &'static str,
    usual: Cow<'static, str>,
    id: &'static str,
    p: &Page<'_>,
) -> AnyElement {
    let name = crate::prefs::root_name(alias_id, usual);
    sub_row(
        Cow::Owned(name),
        switch(id, !p.s.is_hidden(section), move |st| {
            let hidden = st.is_hidden(section);
            st.set_hidden(section, !hidden);
        }),
    )
}

/// Home, under [`sidebar_sections`]: the same as hiding it from the
/// sidebar's menu, and off turns Home off everywhere
/// (`Settings::home_on`). Turning it back on restores Home's
/// sections if all were off.
pub(super) fn sidebar_home(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    let name = crate::prefs::root_name("home", t!("home.title"));
    super::rows::sub_row_with(
        Cow::Owned(name),
        Some(t!("settings.sidebar_home_desc")),
        switch("sidebar-home", p.s.home_on(), |st| {
            let on = st.home_on();
            st.set_hidden(SidebarSection::Home, on);
        }),
    )
}

pub(super) fn sidebar_favorites(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    sidebar_section(
        SidebarSection::Favorites,
        "favorites",
        t!("sidebar.favorites"),
        "sidebar-favorites",
        p,
    )
}

pub(super) fn sidebar_this_pc(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    sidebar_section(
        SidebarSection::ThisPc,
        "this_pc",
        t!("sidebar.this_pc"),
        "sidebar-this-pc",
        p,
    )
}

pub(super) fn sidebar_network(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    sidebar_section(
        SidebarSection::Network,
        "network",
        t!("sidebar.network"),
        "sidebar-network",
        p,
    )
}

/// Search collections, under the Sidebar heading (its alias, when it
/// has one, as in the sidebar itself): off hides the whole section,
/// whatever the saved-search features say.
pub(super) fn sidebar_search_collections(
    p: &Page<'_>,
    _: &mut Context<SettingsPanel>,
) -> AnyElement {
    card(
        Icon::Search,
        crate::prefs::root_name(
            "search_collections",
            t!("settings.sidebar_search_collections"),
        ),
        Some(t!("settings.sidebar_search_collections_desc")),
        switch(
            "sidebar-search-collections",
            p.s.sidebar_search_collections,
            |st| {
                st.sidebar_search_collections = !st.sidebar_search_collections;
            },
        ),
    )
}

/// The custom groups, under the Sidebar heading: one switch for
/// each group the user added, under the card. Off hides that group;
/// the group and its folders are kept, and it comes back here.
pub(super) fn sidebar_custom_groups(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    let master = card(
        Icon::Folder,
        t!("settings.sidebar_custom_groups"),
        Some(t!("settings.sidebar_custom_groups_desc")),
        div().into_any_element(),
    );
    let mut rows = vec![master];
    if p.s.sidebar_groups.is_empty() {
        rows.push(super::rows::sub_row_with(
            t!("settings.sidebar_custom_groups_none"),
            None,
            div().into_any_element(),
        ));
    }
    for (ix, group) in p.s.sidebar_groups.iter().enumerate() {
        let id: &'static str = Box::leak(format!("sidebar-custom-group-{ix}").into_boxed_str());
        rows.push(sub_row(
            Cow::Owned(group.name.clone()),
            switch(id, !group.hidden, move |st| {
                if let Some(group) = st.sidebar_groups.get_mut(ix) {
                    group.hidden = !group.hidden;
                }
            }),
        ));
    }
    div().flex().flex_col().children(rows).into_any_element()
}

/// Cloud, under the Sidebar heading (its alias, when it has one, as
/// in the sidebar itself): master switch, plus a show/hide toggle
/// for each service set up on this PC — OneDrive, Google Drive,
/// Dropbox, SugarSync and the rest, but only the ones actually
/// detected (a registered sync root or pinned folder in the places
/// already loaded; no new scan). A service that isn't detected gets
/// no toggle here, even one added with the sidebar's "+" picker (its
/// "not connected" row there carries its own remove) or hidden
/// earlier: a hidden-but-detected service still lists, switched
/// off, and an undetected one's hidden/added state is kept until it
/// is detected again. Hiding a service hides its sidebar row only.
/// The same card style as Custom groups below, empty note included.
pub(super) fn sidebar_cloud(p: &Page<'_>, cx: &mut Context<SettingsPanel>) -> AnyElement {
    let mut providers: Vec<(String, String)> = Vec::new();
    if let Some(workspace) = p.panel.workspace.upgrade() {
        let places = std::sync::Arc::clone(&workspace.read(cx).active_view().read(cx).places);
        for place in places
            .iter()
            .filter(|pl| pl.kind == crate::shell::PlaceKind::Cloud)
        {
            let provider = crate::cloud_places::provider_key(&place.label);
            if !providers.iter().any(|(k, _)| k == &provider.0) {
                providers.push(provider);
            }
        }
    }
    let master = card(
        Icon::Cloud,
        crate::prefs::root_name("cloud", t!("settings.sidebar_cloud")),
        Some(t!("settings.sidebar_cloud_desc")),
        switch("sidebar-cloud", p.s.sidebar_cloud, |st| {
            st.sidebar_cloud = !st.sidebar_cloud;
        }),
    );
    let mut rows = vec![master];
    if providers.is_empty() {
        rows.push(super::rows::sub_row_with(
            t!("settings.sidebar_cloud_none"),
            None,
            div().into_any_element(),
        ));
    }
    for (key, display) in providers {
        let shown = !p.s.sidebar_cloud_hidden_providers.contains(&key);
        let id: &'static str = Box::leak(format!("sidebar-cloud-{key}").into_boxed_str());
        let row = sub_row(
            Cow::Owned(display),
            switch(id, shown, move |st| {
                if let Some(ix) = st
                    .sidebar_cloud_hidden_providers
                    .iter()
                    .position(|h| h == &key)
                {
                    st.sidebar_cloud_hidden_providers.remove(ix);
                } else {
                    st.sidebar_cloud_hidden_providers.push(key.clone());
                }
            }),
        );
        rows.push(needs(p.s.sidebar_cloud, row));
    }
    div().flex().flex_col().children(rows).into_any_element()
}

/// The card heading Home's own section switches ("Sections" under
/// the Home heading), the same card style, heading and description
/// pattern as [`sidebar_sections`] above: Favorites, Drives, Network
/// locations and Recent files, one switch each under it.
pub(super) fn home_sections(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    let _ = p;
    card(
        Icon::KfHome,
        t!("settings.sidebar_sections"),
        Some(t!("settings.home_sections_desc")),
        div().into_any_element(),
    )
}

/// One part of Home, as a switch under [`home_sections`]: labelled
/// with just the part's name, as the sidebar's sections are under
/// Sidebar above. Its switch is Home's alone; the sidebar's section
/// switches don't reach it, and it stays usable while Home is off in
/// the sidebar, so a part can be put back before Home returns.
fn home_part(
    part: HomePart,
    id: &'static str,
    title: Cow<'static, str>,
    desc: Option<Cow<'static, str>>,
    p: &Page<'_>,
) -> AnyElement {
    super::rows::sub_row_with(
        title,
        desc,
        switch(id, p.s.home_shows(part), move |st| {
            let shown = st.home_shows(part);
            st.set_home_shows(part, !shown);
        }),
    )
}

pub(super) fn home_favorites(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    let name = crate::prefs::root_name("favorites", t!("sidebar.favorites"));
    home_part(
        HomePart::Favorites,
        "home-favorites",
        Cow::Owned(name),
        None,
        p,
    )
}

pub(super) fn home_drives(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    home_part(HomePart::Drives, "home-drives", t!("home.drives"), None, p)
}

pub(super) fn home_network(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    home_part(
        HomePart::Network,
        "home-network",
        t!("home.network"),
        None,
        p,
    )
}

/// The id is the one the row had as a card of its own: it is the same stored setting,
/// now a switch under [`home_sections`] like the rest.
/// Windows' own "show recently used files" still turns that list off
/// for every program (#710 #1021).
pub(super) fn home_recent_files(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    home_part(
        HomePart::Recent,
        "home-recent-files",
        t!("home.recent"),
        Some(t!("settings.home_recent_desc")),
        p,
    )
}

/// The Recycle Bin at the end of the favorites, under the Sidebar
/// heading and labelled with just its name (its alias, when it has
/// one); its page's pin button and the sidebar's menus change it
/// too (#308).
pub(super) fn recycle_pinned(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Trash,
        crate::prefs::root_name("recycle_bin", t!("recycle.title")),
        None,
        switch("recycle-pinned", p.s.recycle_pinned, |st| {
            st.recycle_pinned = !st.recycle_pinned;
        }),
    )
}
