// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Every Settings row as data: the page and group it is on, where in the group, how its value is
//! compared with the default and put back, and extra words the search finds it by. The pages are
//! drawn from this table in its order (`draw_page`), the "modified" bar and the resets read and
//! copy the values through it (`reset.rs`), and it says which rows hold the user's own data
//! (favorites, the context menu, shortcuts, search exclusions), which "Reset all" leaves alone.
//!
//! The defaults are one `Settings::default()`, made once per thread ([`with_defaults`]); comparing
//! a row is one field compare, so drawing a page costs microseconds more than before.

use std::borrow::Cow;

use gpui::{AnyElement, Context, div, prelude::*};
use rust_i18n::t;

use super::rows::{self, group_with, needs};
use super::{
    Page, SettingsPanel, about, appearance, arrangement, context_menu, features, files, general,
    own_commands, reset, search, search_page, shortcuts, sorting, startup, tabs_sidebar,
};
use crate::assets::Icon;
use crate::settings::{HomePart, NewTabAction, Settings, StartLocation};
use crate::theme;

use GroupId as G;
use PageId as P;

/// A page of Settings, in the order the category list shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PageId {
    General,
    Appearance,
    Browsing,
    TabsWindows,
    SidebarHome,
    FileOps,
    Search,
    ContextMenu,
    Shortcuts,
    Integration,
    Features,
    About,
}

impl PageId {
    /// Its place in [`PAGES`].
    pub(super) fn ix(self) -> usize {
        PAGES.iter().position(|p| p.id == self).unwrap_or_default()
    }
}

/// A category: its name (a locale key) and icon.
pub(super) struct PageDef {
    pub(super) id: PageId,
    pub(super) title: &'static str,
    pub(super) icon: Icon,
}

/// The categories, in the order the list shows them; a line goes before the last one, which is
/// about Arke rather than a setting.
pub(super) const PAGES: [PageDef; 12] = [
    PageDef {
        id: PageId::General,
        title: "settings.page_general",
        icon: Icon::Settings,
    },
    PageDef {
        id: PageId::Appearance,
        title: "settings.appearance",
        icon: Icon::Theme,
    },
    PageDef {
        id: PageId::Browsing,
        title: "settings.page_browsing",
        icon: Icon::Folder,
    },
    PageDef {
        id: PageId::TabsWindows,
        title: "settings.page_tabs_windows",
        icon: Icon::TabsTop,
    },
    PageDef {
        id: PageId::SidebarHome,
        title: "settings.page_sidebar_home",
        icon: Icon::Sidebar,
    },
    PageDef {
        id: PageId::FileOps,
        title: "settings.page_file_ops",
        icon: Icon::Copy,
    },
    PageDef {
        id: PageId::Search,
        title: "settings.search",
        icon: Icon::Search,
    },
    PageDef {
        id: PageId::ContextMenu,
        title: "settings.context_menu",
        icon: Icon::Menu,
    },
    PageDef {
        id: PageId::Shortcuts,
        title: "settings.shortcuts",
        icon: Icon::Bolt,
    },
    PageDef {
        id: PageId::Integration,
        title: "settings.page_integration",
        icon: Icon::WindowStart,
    },
    PageDef {
        id: PageId::Features,
        title: "settings.page_features",
        icon: Icon::Bolt,
    },
    PageDef {
        id: PageId::About,
        title: "settings.about",
        icon: Icon::Info,
    },
];

/// A group of rows on a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GroupId {
    GeneralNote,
    GeneralTop,
    Startup,
    Data,
    Colors,
    Type,
    Shown,
    Clicking,
    ViewSort,
    Details,
    Tabs,
    Windows,
    Sidebar,
    HomeSections,
    Copy,
    Delete,
    SearchTop,
    Index,
    Scope,
    Network,
    Ranking,
    Menu,
    OwnCommands,
    OpenWith,
    Keys,
    IntegrationNote,
    FeaturesNote,
    FeaturesLayout,
    FeaturesSidebar,
    FeaturesSearch,
    FeaturesMail,
    FeaturesDocuments,
    FeaturesFileOps,
    FeaturesSharing,
    FeaturesAutomation,
    FeaturesAppearance,
    WindowsShell,
    Programs,
    AboutHead,
    AboutRows,
    AboutAdvanced,
}

/// How a group is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Look {
    /// Its rows in one box with hairlines between them, under its heading.
    Boxed,
    /// Its rows as they are, one under the other: one that draws its own boxes (the "Open with"
    /// programs, the shortcuts), a header, a note.
    Bare,
}

/// A group: its page, its heading and note (locale keys), and what it needs to be usable.
pub(super) struct GroupDef {
    pub(super) id: GroupId,
    pub(super) page: PageId,
    pub(super) title: Option<&'static str>,
    /// A heading in plain words, not a locale key (the Features heads).
    pub(super) plain_title: Option<&'static str>,
    pub(super) note: Option<&'static str>,
    pub(super) look: Look,
    /// Dimmed, and clicks don't reach it, unless this says it matters (Search's groups need
    /// "Search this PC").
    pub(super) needs: Option<fn(&Settings) -> bool>,
}

impl GroupDef {
    const fn boxed(id: GroupId, page: PageId, title: Option<&'static str>) -> Self {
        Self {
            id,
            page,
            title,
            plain_title: None,
            note: None,
            look: Look::Boxed,
            needs: None,
        }
    }

    const fn bare(id: GroupId, page: PageId) -> Self {
        Self {
            id,
            page,
            title: None,
            plain_title: None,
            note: None,
            look: Look::Bare,
            needs: None,
        }
    }

    /// A boxed group whose heading is plain words (not a locale key).
    const fn boxed_plain(id: GroupId, page: PageId, title: &'static str) -> Self {
        Self {
            id,
            page,
            title: None,
            plain_title: Some(title),
            note: None,
            look: Look::Boxed,
            needs: None,
        }
    }

    const fn note(mut self, note: &'static str) -> Self {
        self.note = Some(note);
        self
    }

    const fn needs(mut self, needs: fn(&Settings) -> bool) -> Self {
        self.needs = Some(needs);
        self
    }
}

/// Whether "Search this PC" is on: the rest of the Search page only matters then.
fn global_search_on(s: &Settings) -> bool {
    s.global_search
}

/// The groups, page by page, in the order they are drawn.
pub(super) static GROUPS: &[GroupDef] = &[
    GroupDef::bare(GroupId::GeneralNote, PageId::General),
    GroupDef::boxed(GroupId::GeneralTop, PageId::General, None),
    GroupDef::boxed(
        GroupId::Startup,
        PageId::General,
        Some("settings.group_startup"),
    ),
    GroupDef::boxed(GroupId::Data, PageId::General, Some("settings.group_data")),
    GroupDef::boxed(
        GroupId::Colors,
        PageId::Appearance,
        Some("settings.group_colors"),
    ),
    GroupDef::boxed(
        GroupId::Type,
        PageId::Appearance,
        Some("settings.group_type"),
    ),
    GroupDef::boxed(
        GroupId::Shown,
        PageId::Browsing,
        Some("settings.group_shown"),
    ),
    GroupDef::boxed(
        GroupId::Clicking,
        PageId::Browsing,
        Some("settings.group_clicking"),
    ),
    GroupDef::boxed(
        GroupId::ViewSort,
        PageId::Browsing,
        Some("settings.group_view_sort"),
    )
    .note("settings.group_view_sort_note"),
    GroupDef::boxed(
        GroupId::Details,
        PageId::Browsing,
        Some("settings.group_details"),
    ),
    GroupDef::boxed(
        GroupId::Tabs,
        PageId::TabsWindows,
        Some("settings.group_tabs"),
    ),
    GroupDef::boxed(
        GroupId::Windows,
        PageId::TabsWindows,
        Some("settings.group_windows"),
    ),
    GroupDef::boxed(
        GroupId::Sidebar,
        PageId::SidebarHome,
        Some("settings.group_sidebar"),
    ),
    GroupDef::boxed(
        GroupId::HomeSections,
        PageId::SidebarHome,
        Some("home.title"),
    ),
    GroupDef::boxed(
        GroupId::Copy,
        PageId::FileOps,
        Some("settings.group_file_ops"),
    ),
    GroupDef::boxed(
        GroupId::Delete,
        PageId::FileOps,
        Some("settings.group_delete"),
    ),
    GroupDef::boxed(GroupId::SearchTop, PageId::Search, None),
    GroupDef::boxed(
        GroupId::Index,
        PageId::Search,
        Some("settings.search_index"),
    )
    .needs(global_search_on),
    GroupDef::boxed(
        GroupId::Scope,
        PageId::Search,
        Some("settings.search_scope"),
    )
    .needs(global_search_on),
    GroupDef::boxed(
        GroupId::Network,
        PageId::Search,
        Some("settings.search_network"),
    )
    .note("settings.search_network_desc")
    .needs(global_search_on),
    // Not behind "Search this PC": the history is kept, and can be turned off, whether or not
    // the whole-PC search is on (#977).
    GroupDef::boxed(
        GroupId::Ranking,
        PageId::Search,
        Some("settings.search_ranking"),
    ),
    GroupDef::boxed(GroupId::Menu, PageId::ContextMenu, None),
    GroupDef::bare(GroupId::OwnCommands, PageId::ContextMenu),
    GroupDef::bare(GroupId::OpenWith, PageId::ContextMenu),
    GroupDef::bare(GroupId::Keys, PageId::Shortcuts),
    GroupDef::bare(GroupId::IntegrationNote, PageId::Integration),
    GroupDef::boxed(
        GroupId::WindowsShell,
        PageId::Integration,
        // Opening folders and the application menu: Windows' there, the desktop's on Linux.
        Some(if cfg!(windows) {
            "settings.group_windows_shell"
        } else {
            "settings.group_desktop_linux"
        }),
    ),
    GroupDef::boxed_plain(
        GroupId::Programs,
        PageId::Integration,
        "Preview and file operations",
    ),
    GroupDef::bare(GroupId::FeaturesNote, PageId::Features),
    GroupDef::boxed_plain(
        GroupId::FeaturesLayout,
        PageId::Features,
        "Layout and browsing",
    ),
    GroupDef::boxed_plain(
        GroupId::FeaturesSidebar,
        PageId::Features,
        "Sidebar and places",
    ),
    GroupDef::boxed_plain(GroupId::FeaturesSearch, PageId::Features, "Search"),
    GroupDef::boxed_plain(GroupId::FeaturesMail, PageId::Features, "Mail and PST"),
    GroupDef::boxed_plain(GroupId::FeaturesDocuments, PageId::Features, "Documents"),
    GroupDef::boxed_plain(
        GroupId::FeaturesFileOps,
        PageId::Features,
        "File operations",
    ),
    GroupDef::boxed_plain(GroupId::FeaturesSharing, PageId::Features, "Sharing"),
    GroupDef::boxed_plain(GroupId::FeaturesAutomation, PageId::Features, "Automation"),
    GroupDef::boxed_plain(GroupId::FeaturesAppearance, PageId::Features, "Appearance"),
    GroupDef::bare(GroupId::AboutHead, PageId::About),
    GroupDef::boxed(GroupId::AboutRows, PageId::About, None),
    GroupDef::boxed(
        GroupId::AboutAdvanced,
        PageId::About,
        Some("settings.group_advanced"),
    ),
];

/// What a row draws.
pub(super) type Draw = fn(&Page<'_>, &mut Context<SettingsPanel>) -> AnyElement;

/// Whether a row is shown here and now (Windows 11's material, the Start menu row of a copy that
/// wasn't installed, the portable copy's note).
pub(super) type Shown = fn(&Page<'_>) -> bool;

/// How a row's setting is compared with its default and put back.
#[derive(Clone, Copy)]
pub(super) struct Value {
    /// Whether the first settings' value differs from the second's (the defaults).
    pub(super) differs: fn(&Settings, &Settings) -> bool,
    /// Copies the value from the second settings into the first (a reset copies the defaults
    /// in; an undo, the settings from before).
    pub(super) copy: fn(&mut Settings, &Settings),
    /// The value in words, as the row shows it ("Off", "1024 bytes"), for "Reset to default".
    pub(super) words: fn(&Settings) -> Cow<'static, str>,
}

/// What a row holds.
#[derive(Clone, Copy)]
pub(super) enum Holds {
    /// Nothing stored: a button, a status, a link.
    Nothing,
    /// A setting: marked while it differs from the default, reset by its "↺", "Reset this page"
    /// and "Reset all".
    Value(Value),
    /// The user's own lists (favorites, the context menu, the shortcuts, search exclusions):
    /// "Reset all" keeps them.
    UserData,
}

/// A row of Settings (see the module docs).
pub(super) struct Row {
    /// Stable name, unique in the table (also its "↺"'s and bar's selectors).
    pub(super) key: &'static str,
    pub(super) page: PageId,
    pub(super) group: GroupId,
    /// Its place in the group; the table is kept in this order.
    pub(super) order: u16,
    /// Drawn under the row before it, in the same card, as one more of its choices.
    pub(super) sub: bool,
    /// Its name (a locale key), for the resets' words.
    pub(super) title: &'static str,
    /// More words the search finds it by, besides its name and second line; one that is a locale
    /// key (`settings.…`) stands for its words in the UI language.
    pub(super) keywords: &'static [&'static str],
    pub(super) holds: Holds,
    /// A Features-page row: the feature id it switches. Its title is the
    /// feature's plain name (not a locale key) and it draws through
    /// `features::feature_row`, so the modified bar wraps this one row.
    pub(super) feature: Option<&'static str>,
    /// Features (Settings > Features) this row's control belongs to:
    /// while any of them is off, the row is greyed out and inert,
    /// with a note naming the feature to enable. The stored value is
    /// kept and the control works again when the feature returns.
    pub(super) depends_on: &'static [&'static str],
    /// Changes Windows itself (registry, shortcuts, what runs at sign-in): "Reset all" leaves it
    /// alone, so resetting the look doesn't hand folders back to File Explorer.
    pub(super) windows: bool,
    /// Shown only while this says so; always without it.
    pub(super) shown: Option<Shown>,
    pub(super) draw: Draw,
}

impl Row {
    const fn new(
        (page, group, order): (PageId, GroupId, u16),
        key: &'static str,
        title: &'static str,
        draw: Draw,
    ) -> Self {
        Self {
            key,
            page,
            group,
            order,
            sub: false,
            title,
            keywords: &[],
            holds: Holds::Nothing,
            feature: None,
            depends_on: &[],
            windows: false,
            shown: None,
            draw,
        }
    }

    const fn windows(mut self) -> Self {
        self.windows = true;
        self
    }

    const fn sub(mut self) -> Self {
        self.sub = true;
        self
    }

    const fn feature(mut self, id: &'static str) -> Self {
        self.feature = Some(id);
        self
    }

    const fn depends_on(mut self, features: &'static [&'static str]) -> Self {
        self.depends_on = features;
        self
    }

    const fn holds(mut self, holds: Holds) -> Self {
        self.holds = holds;
        self
    }

    const fn words(mut self, keywords: &'static [&'static str]) -> Self {
        self.keywords = keywords;
        self
    }

    const fn when(mut self, shown: Shown) -> Self {
        self.shown = Some(shown);
        self
    }

    /// The row's value, when it holds a setting.
    pub(super) const fn value(&self) -> Option<Value> {
        match self.holds {
            Holds::Value(value) => Some(value),
            Holds::Nothing | Holds::UserData => None,
        }
    }

    /// Whether its setting in `s` differs from the default.
    pub(super) fn modified(&self, s: &Settings) -> bool {
        self.value()
            .is_some_and(|v| with_defaults(|d| (v.differs)(s, d)))
    }
}

/// A setting compared and copied as it is, `$words` saying its value.
macro_rules! plain {
    ($field:ident, $words:expr) => {
        Holds::Value(Value {
            differs: |s, d| s.$field != d.$field,
            copy: |to, from| to.$field.clone_from(&from.$field),
            words: $words,
        })
    };
}

/// An on/off setting.
/// One feature switch compared and copied on its own: changing it
/// marks only its row, and its reset puts only it back.
macro_rules! feature_value {
    ($id:literal) => {
        Holds::Value(Value {
            differs: |s, d| s.feature($id) != d.feature($id),
            copy: |to, from| {
                let on = from.feature($id);
                to.navix_features.set($id, on);
            },
            words: |s| Cow::Borrowed(if s.feature($id) { "On" } else { "Off" }),
        })
    };
}

macro_rules! on_off {
    ($field:ident) => {
        plain!($field, |s| on_off(s.$field))
    };
}

/// A part of Home that can be taken off it (#1551): compared with the default and put back on its
/// own, by the user's own choice (`Settings::home_own_hidden`), whatever the sidebar hides.
macro_rules! home_part {
    ($part:expr) => {
        Holds::Value(Value {
            differs: |s, d| s.home_own_hidden($part) != d.home_own_hidden($part),
            copy: |to, from| to.set_home_own_hidden($part, from.home_own_hidden($part)),
            words: |s| on_off(!s.home_own_hidden($part)),
        })
    };
}

/// "On" or "Off".
pub(super) fn on_off(on: bool) -> Cow<'static, str> {
    if on {
        t!("onboarding.on")
    } else {
        t!("onboarding.off")
    }
}

/// The words of `value` among a dropdown's `options`.
pub(super) fn label_of<T: PartialEq>(
    options: &[(T, Cow<'static, str>)],
    value: &T,
) -> Cow<'static, str> {
    options
        .iter()
        .find(|(v, _)| v == value)
        .map_or(Cow::Borrowed(""), |(_, label)| label.clone())
}

/// A command line's words: the line, or "None" while empty.
fn command_words(line: &str) -> Cow<'static, str> {
    if line.is_empty() {
        t!("settings.value_none")
    } else {
        Cow::Owned(line.to_owned())
    }
}

/// Every row, page by page and group by group, in the order drawn.
pub(super) static ROWS: &[Row] = &[
    // General.
    Row::new(
        (P::General, G::GeneralNote, 10),
        "portable-general",
        "settings.portable",
        general::portable_note,
    )
    .when(|_| crate::paths::is_portable()),
    Row::new(
        (P::General, G::GeneralTop, 10),
        "language",
        "settings.language",
        general::language,
    )
    .words(&["locale", "translation"])
    .holds(plain!(language, |s| label_of(
        &general::language_options(),
        &s.language
    ))),
    Row::new(
        (P::General, G::Startup, 10),
        "autostart",
        startup::AUTOSTART_TITLE,
        startup::autostart,
    )
    .windows()
    .holds(on_off!(autostart)),
    Row::new(
        (P::General, G::Startup, 20),
        "tray-icon",
        "settings.tray",
        startup::tray_icon,
    )
    .words(&["notification area", "system tray"])
    .holds(on_off!(tray_icon)),
    Row::new(
        (P::General, G::Startup, 30),
        "keep-running",
        "settings.keep_running",
        startup::keep_running,
    )
    .words(&["background"])
    .windows()
    .holds(on_off!(keep_running)),
    Row::new(
        (P::General, G::Data, 10),
        "backup",
        "backup.title",
        general::backup,
    )
    .words(&["export", "import"]),
    Row::new(
        (P::General, G::Data, 20),
        "reset-all",
        "settings.reset_all",
        reset::reset_all_row,
    )
    .words(&["defaults", "factory"]),
    // Appearance.
    Row::new(
        (P::Appearance, G::Colors, 10),
        "theme",
        "settings.theme",
        appearance::theme,
    )
    .depends_on(&["themes_mica"])
    .words(&["dark mode", "light mode"])
    .holds(plain!(theme, |s| appearance::theme_label(s.theme))),
    Row::new(
        (P::Appearance, G::Colors, 15),
        "app-icon",
        "settings.theme",
        appearance::app_icon,
    )
    .depends_on(&["custom_app_icon"])
    .words(&[
        "app icon",
        "navix icon",
        "taskbar",
        "shortcut",
        "ico",
        "png",
    ]),
    // Which dark theme Dark and System use; a setting of its own, reset on its own.
    Row::new(
        (P::Appearance, G::Colors, 20),
        "dark-style",
        "settings.dark_style",
        appearance::dark_style,
    )
    .depends_on(&["themes_mica"])
    .sub()
    .words(&["dark gray", "pure black", "oled"])
    .holds(plain!(dark_shade, |s| label_of(
        &appearance::dark_style_options(),
        &s.dark_shade
    ))),
    Row::new(
        (P::Appearance, G::Colors, 30),
        "accent",
        "settings.accent",
        appearance::accent,
    )
    .depends_on(&["themes_mica"])
    .words(&["color", "colour", "custom"])
    .holds(plain!(accent, |s| Cow::Owned(appearance::accent_label(
        s.accent
    )))),
    // The window background: the material (Windows 11), and the tint as its line, or the card's
    // own row where there is no material.
    Row::new(
        (P::Appearance, G::Colors, 40),
        "material",
        "settings.material",
        appearance::material,
    )
    .depends_on(&["themes_mica"])
    .when(appearance::material_shown)
    .words(&["mica", "acrylic", "material", "transparency"])
    .holds(plain!(material, |s| label_of(
        &appearance::material_options(),
        &s.material
    ))),
    Row::new(
        (P::Appearance, G::Colors, 50),
        "tint",
        "settings.tint",
        appearance::tint,
    )
    .depends_on(&["themes_mica"])
    .sub()
    .words(&["sidebar color"])
    .holds(plain!(tint, |s| Cow::Owned(appearance::tint_label(s.tint)))),
    Row::new(
        (P::Appearance, G::Colors, 60),
        "background",
        "settings.background",
        appearance::background,
    )
    .words(&["wallpaper", "opacity"])
    .holds(Holds::Value(Value {
        differs: |s, d| {
            s.background_image != d.background_image || s.background_opacity != d.background_opacity
        },
        copy: |to, from| {
            to.background_image.clone_from(&from.background_image);
            to.background_opacity = from.background_opacity;
        },
        words: |s| {
            s.background_image
                .as_ref()
                .and_then(|p| p.file_name())
                .map_or_else(
                    || t!("settings.background_none"),
                    |name| Cow::Owned(name.to_string_lossy().into_owned()),
                )
        },
    })),
    Row::new(
        (P::Appearance, G::Colors, 65),
        "item-states",
        "settings.item_states",
        appearance::item_states,
    )
    .words(&["selected", "hover", "mouse over", "item", "colour"])
    .holds(Holds::Value(Value {
        differs: |s, d| {
            s.item_selected_color != d.item_selected_color
                || s.item_hover_color != d.item_hover_color
        },
        copy: |to, from| {
            to.item_selected_color = from.item_selected_color.clone();
            to.item_hover_color = from.item_hover_color.clone();
        },
        words: |s| Cow::Owned(format!("{} {}", s.item_selected_color, s.item_hover_color)),
    })),
    Row::new(
        (P::Appearance, G::Colors, 70),
        "scrollbar-style",
        "settings.scrollbar_style",
        appearance::scrollbar_style,
    )
    .words(&["scrollbar", "wide", "thin", "arrows"])
    .holds(plain!(scrollbar_style, |s| label_of(
        &appearance::scrollbar_style_options(),
        &s.scrollbar_style
    ))),
    Row::new(
        (P::Appearance, G::Colors, 75),
        "focus-style",
        "settings.focus_style",
        appearance::focus_style,
    )
    .words(&["focus", "keyboard", "dotted", "animated", "outline"])
    .holds(plain!(focus_style, |s| label_of(
        &appearance::focus_style_options(),
        &s.focus_style
    ))),
    Row::new(
        (P::Appearance, G::Colors, 80),
        "file-icons",
        "settings.file_icons",
        appearance::file_icons,
    )
    .words(&["icon theme", "folder icons", "explorer icons", "app icons"])
    .holds(plain!(file_icons, |s| label_of(
        &appearance::file_icons_options(),
        &s.file_icons
    ))),
    Row::new(
        (P::Appearance, G::Type, 10),
        "font",
        "settings.font",
        appearance::font,
    )
    .holds(plain!(font, |s| if s.font.is_empty() {
        t!("settings.font_default")
    } else {
        Cow::Owned(s.font.clone())
    })),
    Row::new(
        (P::Appearance, G::Type, 11),
        "font-weight",
        "settings.font_weight",
        appearance::font_weight,
    )
    .sub()
    .when(appearance::has_text_weights)
    .words(&["bold", "semibold", "light", "thickness"])
    .holds(plain!(font_weight, |s| Cow::Owned(
        s.font_weight.to_string()
    ))),
    Row::new(
        (P::Appearance, G::Type, 12),
        "text-size",
        "settings.text_size",
        appearance::text_size,
    )
    .sub()
    .words(&["font size", "bigger text", "larger"])
    .holds(plain!(text_size, |s| s.text_size.map_or_else(
        || t!(
            "settings.text_size_system",
            percent = theme::system_text_size_pct()
        ),
        |pct| Cow::Owned(format!("{pct}%"))
    ))),
    Row::new(
        (P::Appearance, G::Type, 20),
        "ui-scale",
        "settings.ui_scale",
        appearance::ui_scale,
    )
    .words(&["zoom", "size"])
    .holds(plain!(ui_scale, |s| Cow::Owned(format!("{}%", s.ui_scale)))),
    Row::new(
        (P::Appearance, G::Type, 30),
        "density",
        "settings.list_density",
        appearance::density,
    )
    .sub()
    .holds(plain!(density, |s| label_of(
        &appearance::density_options(),
        &s.density
    ))),
    // Where the layout editor and the way back to the built-in arrangement can always be found,
    // whatever was hidden; the arrangement itself isn't a setting of any row (`layout.rs`).
    Row::new(
        (P::Appearance, G::Type, 40),
        "layout",
        "settings.layout",
        arrangement::layout_row,
    )
    .sub()
    .words(&[
        "edit layout",
        "reset layout",
        "hidden items",
        "arrange",
        "customize",
    ]),
    // Browsing.
    Row::new(
        (P::Browsing, G::Shown, 10),
        "show-hidden",
        "settings.show_hidden",
        files::show_hidden,
    )
    .holds(on_off!(show_hidden)),
    Row::new(
        (P::Browsing, G::Shown, 20),
        "hide-dotfiles",
        "settings.hide_dotfiles",
        files::hide_dotfiles,
    )
    .sub()
    .holds(on_off!(hide_dotfiles)),
    Row::new(
        (P::Browsing, G::Shown, 30),
        "show-protected",
        "settings.show_protected",
        files::show_protected,
    )
    .sub()
    .words(&["system files"])
    .holds(on_off!(show_protected)),
    Row::new(
        (P::Browsing, G::Shown, 40),
        "show-extensions",
        "settings.show_extensions",
        files::show_extensions,
    )
    .holds(on_off!(show_extensions)),
    Row::new(
        (P::Browsing, G::Shown, 50),
        "show-thumbnails",
        "settings.show_thumbnails",
        files::thumbnails,
    )
    .words(&["cache"])
    .holds(on_off!(show_thumbnails)),
    Row::new(
        (P::Browsing, G::Shown, 60),
        "network-thumbnails",
        "settings.network_thumbnails",
        files::network_thumbnails,
    )
    .sub()
    .words(&["settings.network_thumbnails_words"])
    .holds(on_off!(network_thumbnails)),
    Row::new(
        (P::Browsing, G::Shown, 65),
        "status-marks",
        "settings.status_marks",
        files::status_marks,
    )
    .words(&[
        "git",
        "svn",
        "tortoise",
        "version control",
        "overlay",
        "badge",
        "google drive",
    ])
    .holds(on_off!(status_marks)),
    Row::new((P::Browsing, G::Shown, 67), "tags", "tag.list", files::tags)
        .depends_on(&["tags_labels_notes"])
        .words(&["label", "bookmark", "color", "tag.turn_off"])
        .holds(on_off!(tags_on)),
    Row::new(
        (P::Browsing, G::Shown, 70),
        "folder-sizes",
        "settings.folder_sizes",
        files::folder_sizes,
    )
    .holds(on_off!(folder_sizes)),
    Row::new(
        (P::Browsing, G::Clicking, 10),
        "single-click",
        "settings.single_click",
        files::single_click,
    )
    .holds(on_off!(single_click)),
    Row::new(
        (P::Browsing, G::Clicking, 20),
        "point-to-select",
        "settings.point_to_select",
        files::point_to_select,
    )
    .when(|p| p.s.single_click)
    .sub()
    .holds(on_off!(point_to_select)),
    Row::new(
        (P::Browsing, G::Clicking, 25),
        "archives-as-folders",
        "settings.archives_as_folders",
        files::archives_as_folders,
    )
    .depends_on(&["archive_as_folder"])
    .words(&[
        "zip",
        "rar",
        "7z",
        "winrar",
        "double click",
        "default program",
    ])
    .holds(on_off!(archives_as_folders)),
    Row::new(
        (P::Browsing, G::Clicking, 30),
        "show-checkboxes",
        "settings.checkboxes",
        files::selection_boxes,
    )
    .holds(on_off!(show_checkboxes)),
    Row::new(
        (P::Browsing, G::Clicking, 40),
        "status-chip",
        "settings.status_chip",
        files::status_chip,
    )
    .holds(on_off!(status_chip)),
    Row::new(
        (P::Browsing, G::Clicking, 50),
        "double-click-up",
        "settings.double_click_up",
        files::double_click_up,
    )
    .holds(on_off!(double_click_up)),
    Row::new(
        (P::Browsing, G::Clicking, 60),
        "nav-scope",
        "settings.nav_scope",
        files::nav_scope,
    )
    .words(&["back", "forward", "history"])
    .holds(plain!(nav_scope, |s| label_of(
        &files::nav_scope_options(),
        &s.nav_scope
    ))),
    Row::new(
        (P::Browsing, G::Clicking, 70),
        "swipe-nav",
        "settings.swipe_nav",
        files::swipe_nav,
    )
    .sub()
    .words(&["touchpad", "gesture"])
    .holds(on_off!(swipe_nav)),
    Row::new(
        (P::Browsing, G::Clicking, 80),
        "preview",
        "settings.preview",
        files::preview_pane,
    )
    .depends_on(&["preview_tools"])
    .holds(on_off!(preview_pane)),
    Row::new(
        (P::Browsing, G::Clicking, 81),
        "preview-auto-hide",
        "settings.preview_auto_hide",
        files::preview_auto_hide,
    )
    .depends_on(&["preview_tools"])
    .sub()
    .words(&["preview", "hide", "selection"])
    .holds(on_off!(preview_auto_hide)),
    Row::new(
        (P::Browsing, G::ViewSort, 10),
        "default-view",
        "settings.default_view",
        sorting::default_view,
    )
    .words(&[
        "details",
        "list",
        "icons",
        "columns",
        "photos",
        "icon size",
        "picture size",
    ])
    .holds(Holds::Value(Value {
        // The size only counts with icons and photos: Details leaves it where it was.
        differs: |s, d| {
            let view = sorting::DefaultView::of(s);
            view != sorting::DefaultView::of(d)
                || (view.sized() && s.default_icon_size != d.default_icon_size)
        },
        copy: |to, from| {
            to.default_view = from.default_view;
            to.default_icon_size = from.default_icon_size;
        },
        words: |s| {
            let view = sorting::DefaultView::of(s);
            let words = label_of(&sorting::default_view_options(), &view);
            if view.sized() {
                Cow::Owned(format!("{words}, {}", sorting::default_size_label(s)))
            } else {
                words
            }
        },
    })),
    Row::new(
        (P::Browsing, G::ViewSort, 20),
        "sort-by",
        "settings.sort_by",
        sorting::sort_by,
    )
    .holds(plain!(sort_by, |s| label_of(
        &sorting::sort_by_options(),
        &s.sort_by
    ))),
    Row::new(
        (P::Browsing, G::ViewSort, 30),
        "sort-direction",
        "settings.sort_direction",
        sorting::sort_direction,
    )
    .sub()
    .holds(plain!(sort_descending, |s| label_of(
        &sorting::direction_options(),
        &s.sort_descending
    ))),
    Row::new(
        (P::Browsing, G::ViewSort, 40),
        "folders",
        "settings.folders",
        sorting::folder_order,
    )
    .sub()
    .holds(plain!(folders, |s| label_of(
        &sorting::folder_order_options(),
        &s.folders
    ))),
    Row::new(
        (P::Browsing, G::ViewSort, 50),
        "folder-views",
        "settings.folder_views",
        sorting::folder_views,
    )
    .holds(on_off!(remember_folder_views)),
    Row::new(
        (P::Browsing, G::Details, 10),
        "columns",
        "settings.columns",
        sorting::columns,
    )
    // The columns shown and their order, which the row's labels set too (#2229).
    .holds(Holds::Value(Value {
        differs: |s, d| {
            crate::prefs::Col::MOVABLE
                .iter()
                .any(|c| c.enabled_in(s) != c.enabled_in(d))
                || crate::prefs::parse_order(&s.column_order)
                    != crate::prefs::parse_order(&d.column_order)
        },
        copy: |to, from| {
            for col in crate::prefs::Col::MOVABLE {
                let on = col.enabled_in(from);
                if let Some(shown) = col.setting(to) {
                    *shown = on;
                }
            }
            to.column_order.clone_from(&from.column_order);
        },
        words: |s| {
            Cow::Owned(
                crate::prefs::parse_order(&s.column_order)
                    .iter()
                    .filter(|c| c.enabled_in(s))
                    .map(|c| c.label().into_owned())
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        },
    })),
    Row::new(
        (P::Browsing, G::Details, 16),
        "mark-recent-files",
        "settings.mark_recent_files",
        sorting::mark_recent_files,
    )
    .depends_on(&["mark_recent_files"])
    .words(&["recent", "mark", "week", "colour", "color", "indicator"])
    .holds(Holds::Value(Value {
        differs: |s, d| {
            s.mark_recent_files != d.mark_recent_files
                || s.recent_marker_color != d.recent_marker_color
        },
        copy: |to, from| {
            to.mark_recent_files = from.mark_recent_files;
            to.recent_marker_color = from.recent_marker_color.clone();
        },
        words: |s| Cow::Owned(s.recent_marker_color.clone()),
    })),
    Row::new(
        (P::Browsing, G::Details, 17),
        "age-gradient",
        "settings.age_gradient",
        sorting::age_gradient,
    )
    .depends_on(&["age_colours"])
    .words(&["gradient", "saturation", "lightness", "age", "colour"])
    .holds(Holds::Value(Value {
        differs: |s, d| {
            s.age_gradient != d.age_gradient
                || s.age_saturation != d.age_saturation
                || s.age_lightness != d.age_lightness
        },
        copy: |to, from| {
            to.age_gradient = from.age_gradient;
            to.age_saturation = from.age_saturation;
            to.age_lightness = from.age_lightness;
        },
        words: |s| Cow::Owned(format!("S {} L {}", s.age_saturation, s.age_lightness)),
    })),
    Row::new(
        (P::Browsing, G::Details, 18),
        "date-time-format",
        "settings.date_time_format",
        sorting::date_time_format,
    )
    .words(&["date", "time", "format", "24h", "12h"])
    .holds(Holds::Value(Value {
        differs: |s, d| s.date_format != d.date_format || s.time_format != d.time_format,
        copy: |to, from| {
            to.date_format = from.date_format;
            to.time_format = from.time_format;
        },
        words: |s| Cow::Owned(format!("{} {}", s.date_format, s.time_format)),
    })),
    Row::new(
        (P::Browsing, G::Details, 20),
        "dates",
        "settings.dates",
        sorting::dates,
    )
    .holds(plain!(full_dates, |s| label_of(
        &sorting::dates_options(),
        &s.full_dates
    ))),
    Row::new(
        (P::Browsing, G::Details, 30),
        "size-units",
        "settings.size_units",
        sorting::size_units,
    )
    .words(&["kb", "bytes"])
    .holds(plain!(decimal_sizes, |s| label_of(
        &sorting::size_units_options(),
        &s.decimal_sizes
    ))),
    Row::new(
        (P::Browsing, G::Details, 35),
        "kb-sizes",
        "settings.kb_sizes",
        sorting::kb_sizes,
    )
    .words(&["kb", "kilobytes", "explorer"])
    .holds(on_off!(kb_sizes)),
    Row::new(
        (P::Browsing, G::Details, 37),
        "size-format",
        "settings.size_format",
        sorting::size_format,
    )
    .words(&["size", "format", "bytes", "gb", "prominent"])
    .holds(Holds::Value(Value {
        differs: |s, d| s.size_format != d.size_format || s.big_size_color != d.big_size_color,
        copy: |to, from| {
            to.size_format = from.size_format;
            to.big_size_color = from.big_size_color;
        },
        words: |s| Cow::Owned(s.size_format.to_string()),
    })),
    Row::new(
        (P::Browsing, G::Details, 40),
        "group-rows",
        "settings.group_rows",
        sorting::group_rows,
    )
    .holds(Holds::Value(Value {
        // The column only counts while grouped; Off leaves it where it was.
        differs: |s, d| {
            sorting::group_pick_of(s) != sorting::group_pick_of(d)
                || s.group_folders_own != d.group_folders_own
        },
        copy: |to, from| {
            to.group_rows = from.group_rows;
            to.group_by = from.group_by;
            to.group_folders_own = from.group_folders_own;
        },
        words: |s| {
            let mut words = label_of(&sorting::group_options(), &sorting::group_pick_of(s));
            if s.group_folders_own {
                words = Cow::Owned(format!(
                    "{words}, {}",
                    crate::explorer::GroupPick::FoldersOwn.label()
                ));
            }
            words
        },
    })),
    Row::new(
        (P::Browsing, G::Details, 50),
        "details-tree",
        "settings.details_tree",
        sorting::details_tree,
    )
    .words(&["expand", "tree"])
    .holds(on_off!(details_tree)),
    Row::new(
        (P::Browsing, G::Details, 55),
        "arrow-folder-nav",
        "settings.arrow_folder_nav",
        sorting::arrow_folder_nav,
    )
    .depends_on(&["arrow_folder_nav"])
    .words(&["arrow", "left", "right", "onecommander", "parent"])
    .holds(on_off!(arrow_folder_nav)),
    Row::new(
        (P::Browsing, G::Details, 56),
        "type-to-filter",
        "settings.type_to_filter",
        sorting::type_to_filter,
    )
    .depends_on(&["type_to_filter"])
    .words(&["type", "filter", "typing", "onecommander", "narrow"])
    .holds(on_off!(type_to_filter)),
    Row::new(
        (P::Browsing, G::Details, 58),
        "git-badges",
        "settings.git_badges",
        sorting::git_badges,
    )
    .depends_on(&["git_badges"])
    .words(&[
        "git",
        "branch",
        "modified",
        "untracked",
        "repository",
        "status",
    ])
    .holds(on_off!(git_badges)),
    Row::new(
        (P::Browsing, G::Details, 57),
        "tags-cleanup",
        "settings.tags_cleanup",
        sorting::tags_cleanup,
    )
    .depends_on(&["tags_labels_notes"])
    .words(&[
        "tags", "label", "colour", "color", "note", "stale", "cleanup",
    ]),
    Row::new(
        (P::Browsing, G::Details, 59),
        "custom-labels",
        "settings.tags_cleanup",
        sorting::custom_labels,
    )
    .depends_on(&["tags_labels_notes"])
    .words(&["custom", "label", "colour", "color", "create", "hex", "rgb"]),
    // Tabs and windows.
    Row::new(
        (P::TabsWindows, G::Tabs, 10),
        "tabs",
        "settings.tabs",
        tabs_sidebar::tab_layout,
    )
    .words(&["vertical", "horizontal", "top", "side"])
    .holds(plain!(tab_layout, |s| label_of(
        &tabs_sidebar::tab_layout_options(),
        &s.tab_layout
    ))),
    // On the Tabs card (#471).
    Row::new(
        (P::TabsWindows, G::Tabs, 15),
        "double-click-closes-tab",
        "settings.double_click_closes_tab",
        tabs_sidebar::tab_double_click,
    )
    .sub()
    .words(&["close", "double click"])
    .holds(on_off!(double_click_closes_tab)),
    Row::new(
        (P::TabsWindows, G::Tabs, 20),
        "one-tab-per-folder",
        "settings.one_tab_per_folder",
        tabs_sidebar::one_tab_per_folder,
    )
    .holds(on_off!(one_tab_per_folder)),
    Row::new(
        (P::TabsWindows, G::Tabs, 30),
        "new-tab",
        "settings.new_tab",
        tabs_sidebar::new_tab,
    )
    .words(&["ctrl+t"])
    .holds(plain!(new_tab, |s| label_of(
        &tabs_sidebar::new_tab_options(s.home_on()),
        &s.new_tab
    ))),
    Row::new(
        (P::TabsWindows, G::Tabs, 31),
        "new-tab-folder",
        "settings.folder_to_open",
        tabs_sidebar::new_tab_folder,
    )
    .sub()
    // Belongs to the row above, which is what differs from the default and is put back.
    .when(|p| p.s.new_tab == NewTabAction::Folder),
    Row::new(
        (P::TabsWindows, G::Tabs, 40),
        "last-tab",
        "settings.last_tab",
        tabs_sidebar::last_tab,
    )
    .holds(plain!(last_tab, |s| label_of(
        &tabs_sidebar::last_tab_options(s.home_on()),
        &s.last_tab
    ))),
    Row::new(
        (P::TabsWindows, G::Windows, 10),
        "start",
        "settings.start",
        startup::start_location,
    )
    .words(&["startup", "session", "settings.start_words"])
    .holds(plain!(start_location, |s| label_of(
        &startup::start_options(s.home_on()),
        &startup::start_shown(s)
    ))),
    Row::new(
        (P::TabsWindows, G::Windows, 11),
        "left-pane-start",
        "settings.left_pane_start",
        startup::left_pane_start,
    )
    .depends_on(&["dual_pane"])
    .words(&["dual pane", "left pane", "startup", "open to"])
    .holds(plain!(left_pane_start, |s| label_of(
        &startup::pane_start_options(s.home_on()),
        &s.left_pane_start
    ))),
    Row::new(
        (P::TabsWindows, G::Windows, 12),
        "right-pane-start",
        "settings.right_pane_start",
        startup::right_pane_start,
    )
    .depends_on(&["dual_pane"])
    .words(&["dual pane", "right pane", "startup", "open to"])
    .holds(plain!(right_pane_start, |s| label_of(
        &startup::pane_start_options(s.home_on()),
        &s.right_pane_start
    ))),
    Row::new(
        (P::TabsWindows, G::Windows, 15),
        "persistent-dual-pane",
        "settings.persistent_dual_pane",
        startup::persistent_dual_pane,
    )
    .depends_on(&["dual_pane"])
    .words(&["dual pane", "split", "two panes", "session"])
    .holds(on_off!(persistent_dual_pane)),
    Row::new(
        (P::TabsWindows, G::Windows, 16),
        "restore-tabs-on-startup",
        "settings.restore_tabs_on_startup",
        startup::restore_tabs_on_startup,
    )
    .words(&["restore", "previous tabs", "session", "startup"])
    .holds(on_off!(restore_tabs_on_startup)),
    Row::new(
        (P::TabsWindows, G::Windows, 13),
        "start-folder",
        "settings.folder_to_open",
        startup::start_folder,
    )
    .sub()
    .when(|p| p.s.start_location == StartLocation::Folder),
    Row::new(
        (P::TabsWindows, G::Windows, 20),
        "single-window",
        "settings.single_window",
        startup::single_window,
    )
    .holds(on_off!(single_window)),
    // Sidebar and Home.
    Row::new(
        (P::SidebarHome, G::Sidebar, 10),
        "sidebar-peek",
        "settings.sidebar_peek",
        tabs_sidebar::sidebar_peek,
    )
    .holds(on_off!(sidebar_peek)),
    Row::new(
        (P::SidebarHome, G::Sidebar, 20),
        "sidebar-follow",
        "settings.sidebar_follow",
        tabs_sidebar::sidebar_follow,
    )
    .words(&["this pc", "tree"])
    .holds(on_off!(sidebar_follow)),
    // Which sections the sidebar shows: Home, Favorites, This PC and
    // Network as plain-named switches under one "Sections" card, then
    // Cloud, Search collections and the custom groups under their
    // plain names. The built-in sections' hiding is the sidebar's
    // own arrangement (`hidden_sections`, #323), so "Reset all" keeps
    // it as the user's own, as it keeps their order (`layout.rs`,
    // R-10); a hidden one comes back here or from the sidebar's menus.
    Row::new(
        (P::SidebarHome, G::Sidebar, 22),
        "sidebar-sections",
        "settings.sidebar_sections",
        tabs_sidebar::sidebar_sections,
    )
    .words(&["sidebar", "sections", "hide", "show"]),
    Row::new(
        (P::SidebarHome, G::Sidebar, 23),
        "sidebar-home",
        "settings.sidebar_home",
        tabs_sidebar::sidebar_home,
    )
    .sub()
    .words(&["home", "sidebar", "hide", "sections"]),
    Row::new(
        (P::SidebarHome, G::Sidebar, 24),
        "sidebar-favorites",
        "settings.sidebar_favorites",
        tabs_sidebar::sidebar_favorites,
    )
    .sub()
    .words(&["favorites", "sidebar", "hide", "pinned"]),
    Row::new(
        (P::SidebarHome, G::Sidebar, 26),
        "sidebar-this-pc",
        "settings.sidebar_this_pc",
        tabs_sidebar::sidebar_this_pc,
    )
    .sub()
    .words(&["this pc", "my computer", "sidebar", "hide", "drives"]),
    Row::new(
        (P::SidebarHome, G::Sidebar, 28),
        "sidebar-network",
        "settings.sidebar_network",
        tabs_sidebar::sidebar_network,
    )
    .sub()
    .words(&["network", "sidebar", "hide", "shares"]),
    Row::new(
        (P::SidebarHome, G::Sidebar, 30),
        "sidebar-cloud",
        "settings.sidebar_cloud",
        tabs_sidebar::sidebar_cloud,
    )
    .depends_on(&["cloud_section"])
    .words(&[
        "cloud",
        "onedrive",
        "google drive",
        "dropbox",
        "box",
        "icloud",
        "sidebar",
        "hide",
    ])
    .holds(on_off!(sidebar_cloud)),
    Row::new(
        (P::SidebarHome, G::Sidebar, 34),
        "sidebar-search-collections",
        "settings.sidebar_search_collections",
        tabs_sidebar::sidebar_search_collections,
    )
    .depends_on(&["saved_searches", "saved_search_collections"])
    .words(&["search collections", "saved searches", "sidebar", "hide"])
    .holds(on_off!(sidebar_search_collections)),
    Row::new(
        (P::SidebarHome, G::Sidebar, 36),
        "sidebar-custom-groups",
        "settings.sidebar_custom_groups",
        tabs_sidebar::sidebar_custom_groups,
    )
    .depends_on(&["sidebar_custom_groups"])
    .words(&["custom groups", "groups", "sidebar", "hide"]),
    Row::new(
        (P::SidebarHome, G::Sidebar, 40),
        "root-aliases",
        "settings.root_aliases",
        tabs_sidebar::root_aliases,
    )
    .depends_on(&["root_aliases"])
    .words(&["rename", "alias", "this pc", "my computer", "root"])
    .holds(Holds::Value(Value {
        differs: |s, d| s.root_aliases != d.root_aliases,
        copy: |to, from| to.root_aliases = from.root_aliases.clone(),
        words: |s| {
            Cow::Owned(
                s.root_aliases
                    .values()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        },
    })),
    Row::new(
        (P::SidebarHome, G::Sidebar, 42),
        "drive-title",
        "settings.drive_title",
        tabs_sidebar::drive_title,
    )
    .depends_on(&["drive_title_format"])
    .words(&["drive", "title", "letter", "name"])
    .holds(plain!(drive_title_format, |s| label_of(
        &tabs_sidebar::drive_title_options(),
        &s.drive_title_format
    ))),
    Row::new(
        (P::SidebarHome, G::Sidebar, 44),
        "recycle-pinned",
        "settings.recycle_pinned",
        tabs_sidebar::recycle_pinned,
    )
    .words(&["recycle bin", "favorites", "sidebar"])
    .holds(on_off!(recycle_pinned)),
    // Home: which sections it shows (#1551), drawn like the sidebar's
    // above — a "Sections" card heading plain-named switches (the
    // qualified registry titles stay for search context and the reset
    // words). Independent of the sidebar's switches. The recent
    // files' is the switch it always had, with the same stored value.
    Row::new(
        (P::SidebarHome, G::HomeSections, 5),
        "home-sections",
        "settings.sidebar_sections",
        tabs_sidebar::home_sections,
    )
    .words(&["home", "sections", "hide", "show"]),
    Row::new(
        (P::SidebarHome, G::HomeSections, 10),
        "home-favorites",
        "settings.home_favorites",
        tabs_sidebar::home_favorites,
    )
    .sub()
    .words(&["home", "favorites", "hide"])
    .holds(home_part!(HomePart::Favorites)),
    Row::new(
        (P::SidebarHome, G::HomeSections, 20),
        "home-drives",
        "settings.home_drives",
        tabs_sidebar::home_drives,
    )
    .sub()
    .words(&["home", "drives", "hide", "disks"])
    .holds(home_part!(HomePart::Drives)),
    Row::new(
        (P::SidebarHome, G::HomeSections, 30),
        "home-network",
        "settings.home_network",
        tabs_sidebar::home_network,
    )
    .sub()
    .words(&["home", "network", "hide", "shares"])
    .holds(home_part!(HomePart::Network)),
    Row::new(
        (P::SidebarHome, G::HomeSections, 40),
        "home-recent-files",
        "settings.home_recent",
        tabs_sidebar::home_recent_files,
    )
    .sub()
    .words(&["home", "recent", "hide", "history", "privacy"])
    .holds(on_off!(home_recent_files)),
    // File operations.
    Row::new(
        (P::FileOps, G::Copy, 10),
        "drag-default",
        "settings.drag_default",
        files::drag_default,
    )
    .words(&["drag", "drop", "move"])
    .holds(plain!(drag_default, |s| label_of(
        &files::drag_default_options(),
        &s.drag_default
    ))),
    Row::new(
        (P::FileOps, G::Copy, 20),
        "fast-copy",
        "settings.fast_copy",
        files::fast_copy,
    )
    // Windows' own copy engine is what it stands in for; elsewhere Arke always copies itself.
    .when(|_| cfg!(windows))
    .holds(on_off!(fast_copy)),
    Row::new(
        (P::FileOps, G::Copy, 30),
        "queue-same-drive",
        "settings.queue_same_drive",
        files::queue_same_drive,
    )
    .holds(on_off!(queue_same_drive)),
    Row::new(
        (P::FileOps, G::Copy, 40),
        "verify-copies",
        "settings.verify_copies",
        files::verify_copies,
    )
    .holds(on_off!(verify_copies)),
    Row::new(
        (P::FileOps, G::Delete, 10),
        "fast-recycle",
        "settings.fast_recycle",
        files::fast_recycle,
    )
    .words(&["recycle bin", "delete"])
    // Stands in for the Recycle Bin's slow shell path; the desktop trash has none to skip.
    .when(|_| cfg!(windows))
    .holds(on_off!(fast_recycle)),
    Row::new(
        (P::FileOps, G::Delete, 20),
        "confirm-recycle",
        "settings.confirm_recycle",
        files::confirm_recycle,
    )
    .words(&["delete"])
    .holds(on_off!(confirm_recycle)),
    Row::new(
        (P::FileOps, G::Delete, 30),
        "warn-extension",
        "settings.warn_extension",
        files::warn_extension,
    )
    .words(&["rename"])
    .holds(on_off!(warn_extension_change)),
    // Search.
    Row::new(
        (P::Search, G::SearchTop, 10),
        "global-search",
        "settings.global_search",
        search_page::global_search,
    )
    .words(&["index", "this pc"])
    .holds(on_off!(global_search)),
    Row::new(
        (P::Search, G::SearchTop, 20),
        "search-default",
        "settings.search_default",
        search_page::search_default,
    )
    .sub()
    .words(&["ctrl+f"])
    .holds(plain!(search_default, |s| s.search_default.label())),
    Row::new(
        (P::Search, G::Index, 5),
        "index-status",
        "settings.index_status",
        search_page::index_status,
    )
    .words(&["items", "busy", "changes", "folders", "exclude", "hot"]),
    Row::new(
        (P::Search, G::Index, 10),
        "search-skip-build",
        "settings.skip_build_dirs",
        search_page::skip_build,
    )
    .words(&["node_modules", "target"])
    .holds(on_off!(search_skip_build_dirs)),
    Row::new(
        (P::Search, G::Index, 20),
        "search-service",
        "settings.service",
        search_page::service,
    )
    // Windows: a service reading the NTFS journal; Linux: one following the disks with fanotify.
    .when(|_| cfg!(windows) || cfg!(target_os = "linux"))
    .words(&["live updates", "usn", "fanotify"]),
    Row::new(
        (P::Search, G::Scope, 10),
        "search-drives",
        "settings.search_scope",
        search_page::drives,
    )
    .words(&["exclude", "drives", "default", "temp", "cache", "winsxs"])
    .holds(Holds::UserData),
    Row::new(
        (P::Search, G::Network, 10),
        "search-net-auto",
        "settings.search_network_auto",
        search_page::network_auto,
    )
    .holds(on_off!(search_network_auto)),
    Row::new(
        (P::Search, G::Network, 20),
        "search-net-places",
        "settings.search_network",
        search_page::network_places,
    )
    .holds(Holds::UserData),
    Row::new(
        (P::Search, G::Ranking, 10),
        "search-history",
        "settings.search_history",
        search_page::history,
    )
    .holds(on_off!(search_history)),
    // The other kinds of history Arke keeps, each with a switch of its own (#977).
    Row::new(
        (P::Search, G::Ranking, 20),
        "remember-folders",
        "settings.remember_folders",
        search_page::remember_folders,
    )
    .sub()
    .words(&["history", "recent", "privacy"])
    .holds(on_off!(remember_folders)),
    Row::new(
        (P::Search, G::Ranking, 30),
        "remember-commands",
        "settings.remember_commands",
        search_page::remember_commands,
    )
    .depends_on(&["command_palette"])
    .sub()
    .words(&["history", "recent", "palette", "privacy"])
    .holds(on_off!(remember_commands)),
    // Context menu and keyboard shortcuts: the user's own lists.
    Row::new(
        (P::ContextMenu, G::Menu, 5),
        "expand-more-options",
        "settings.expand_more_options",
        context_menu::expand_more,
    )
    .words(&["more options", "show more options", "windows menu", "third party"])
    // Nothing to show in the menu while "More options" is hidden from it.
    .when(|p| !p.s.menu_hidden.iter().any(|k| k == "more_options"))
    .holds(on_off!(expand_more_options)),
    Row::new(
        (P::ContextMenu, G::Menu, 7),
        "copy-path-style",
        "settings.copy_path_style",
        context_menu::copy_path_style,
    )
    .depends_on(&["copy_path_shortcuts"])
    .words(&["copy as path", "quotes", "slash", "backslash"])
    .holds(plain!(copy_path_style, |s| label_of(
        &context_menu::copy_path_options(),
        &s.copy_path_style
    ))),
    // The order of the menus, their lines and what they leave out, arranged on a page of its own
    // (#1431, #823).
    Row::new(
        (P::ContextMenu, G::Menu, 8),
        "menu-order",
        "menuorder.title",
        context_menu::customize,
    )
    .words(&["order", "separator", "hide", "reorder", "icons"])
    .holds(Holds::UserData),
    Row::new(
        (P::ContextMenu, G::OwnCommands, 10),
        "own-commands",
        "owncmd.title",
        own_commands::draw,
    )
    .words(&["script", "program", "run", "arguments", "command line"])
    .holds(Holds::UserData),
    Row::new(
        (P::ContextMenu, G::OpenWith, 10),
        "context-menu",
        "settings.context_menu",
        context_menu::draw,
    )
    .holds(Holds::UserData),
    Row::new(
        (P::Shortcuts, G::Keys, 10),
        "shortcuts",
        "settings.shortcuts",
        shortcuts::draw,
    )
    .holds(Holds::UserData),
    // Integration.
    Row::new(
        (P::Integration, G::IntegrationNote, 10),
        "portable-integration",
        "settings.portable",
        general::portable_note,
    )
    .when(|_| crate::paths::is_portable()),
    Row::new(
        (P::Integration, G::WindowsShell, 10),
        "takeover",
        "settings.takeover",
        startup::takeover,
    )
    .words(&["file explorer", "default"])
    .windows()
    .holds(on_off!(open_folders_in_arke)),
    Row::new(
        (P::Integration, G::WindowsShell, 20),
        "win-e",
        "settings.win_e",
        startup::win_e,
    )
    .sub()
    .windows()
    // A key and an icon only Windows has.
    .when(|_| cfg!(windows))
    .holds(on_off!(win_e_opens_arke)),
    Row::new(
        (P::Integration, G::WindowsShell, 30),
        "start-menu",
        startup::START_MENU_TITLE,
        startup::start_menu,
    )
    // The installer made its own shortcut; Arke's would only duplicate it.
    .when(|_| !crate::update::installed_by_setup())
    .windows()
    .holds(on_off!(start_menu)),
    Row::new(
        (P::Integration, G::Programs, 10),
        "preview-window",
        "Preview window",
        files::preview_window,
    )
    .depends_on(&["preview_tools"])
    .words(&["space", "spacebar", "quick look", "preview", "esc"])
    .holds(on_off!(preview_spacebar)),
    Row::new(
        (P::Integration, G::Programs, 15),
        "preview-handler",
        "Preview with",
        files::preview_handler,
    )
    .depends_on(&["preview_tools"])
    .sub()
    .words(&["space", "quicklook", "seer", "built-in", "download"])
    .holds(plain!(preview_handler, |s| label_of(
        &files::preview_handler_options(),
        &s.preview_handler
    ))),
    Row::new(
        (P::Integration, G::Programs, 16),
        "preview-status",
        "Preview handler status",
        files::preview_status,
    )
    .depends_on(&["preview_tools"])
    .sub()
    .words(&[
        "installed",
        "running",
        "detected",
        "download",
        "quicklook",
        "seer",
    ]),
    Row::new(
        (P::Integration, G::Programs, 20),
        "copy-handler",
        "File operations handler",
        files::copy_handler,
    )
    .words(&[
        "copy",
        "move",
        "teracopy",
        "ultracopier",
        "supercopier",
        "fastcopy",
        "windows explorer",
        "default",
    ])
    .holds(plain!(copy_handler, |s| label_of(
        &files::copy_handler_options(),
        &s.copy_handler
    ))),
    Row::new(
        (P::Integration, G::Programs, 25),
        "copy-status",
        "File operations handler status",
        files::copy_status,
    )
    .sub()
    .words(&["installed", "detected", "download", "diff"]),
    Row::new(
        (P::Integration, G::Programs, 30),
        "external-copy",
        "Advanced: custom commands",
        files::advanced_commands,
    )
    .words(&[
        "external",
        "command",
        "custom",
        "program",
        "pipe",
        "placeholder",
    ])
    .holds(Holds::Value(Value {
        differs: |s, d| {
            s.external_copy != d.external_copy
                || s.external_preview != d.external_preview
                || s.external_preview_switch != d.external_preview_switch
        },
        copy: |to, from| {
            to.external_copy.clone_from(&from.external_copy);
            to.external_preview.clone_from(&from.external_preview);
            to.external_preview_switch
                .clone_from(&from.external_preview_switch);
        },
        words: |s| command_words(&s.external_copy),
    })),
    // Features: the note, then one row per NAVIX feature under its
    // head (features.rs FEATURES, same order). Each row holds only its
    // own switch, so changing one marks only that row.
    Row::new(
        (P::Features, G::FeaturesNote, 10),
        "features-note",
        "settings.page_features",
        features::features_note,
    ),
    Row::new(
        (P::Features, G::FeaturesLayout, 10),
        "feature-dual-pane",
        "Dual pane",
        features::features_note,
    )
    .feature("dual_pane")
    .words(&["layout and browsing", "feature", "toggle", "switch"])
    .holds(feature_value!("dual_pane")),
    Row::new(
        (P::Features, G::FeaturesLayout, 20),
        "feature-miller-columns",
        "Miller columns",
        features::features_note,
    )
    .feature("miller_columns")
    .words(&["layout and browsing", "feature", "toggle", "switch"])
    .holds(feature_value!("miller_columns")),
    Row::new(
        (P::Features, G::FeaturesLayout, 30),
        "feature-arrow-folder-nav",
        "Arrow-key folder navigation",
        features::features_note,
    )
    .feature("arrow_folder_nav")
    .words(&["layout and browsing", "feature", "toggle", "switch"])
    .holds(feature_value!("arrow_folder_nav")),
    Row::new(
        (P::Features, G::FeaturesLayout, 40),
        "feature-type-to-filter",
        "Type-to-filter",
        features::features_note,
    )
    .feature("type_to_filter")
    .words(&["layout and browsing", "feature", "toggle", "switch"])
    .holds(feature_value!("type_to_filter")),
    Row::new(
        (P::Features, G::FeaturesLayout, 50),
        "feature-drive-title-format",
        "Drive title formats",
        features::features_note,
    )
    .feature("drive_title_format")
    .words(&["layout and browsing", "feature", "toggle", "switch"])
    .holds(feature_value!("drive_title_format")),
    Row::new(
        (P::Features, G::FeaturesSidebar, 10),
        "feature-sidebar-custom-groups",
        "Custom sidebar groups",
        features::features_note,
    )
    .feature("sidebar_custom_groups")
    .words(&["sidebar and places", "feature", "toggle", "switch"])
    .holds(feature_value!("sidebar_custom_groups")),
    Row::new(
        (P::Features, G::FeaturesSidebar, 20),
        "feature-cloud-section",
        "Cloud section",
        features::features_note,
    )
    .feature("cloud_section")
    .words(&["sidebar and places", "feature", "toggle", "switch"])
    .holds(feature_value!("cloud_section")),
    Row::new(
        (P::Features, G::FeaturesSidebar, 30),
        "feature-workspaces",
        "Workspaces",
        features::features_note,
    )
    .feature("workspaces")
    .words(&["sidebar and places", "feature", "toggle", "switch"])
    .holds(feature_value!("workspaces")),
    Row::new(
        (P::Features, G::FeaturesSidebar, 40),
        "feature-shelf",
        "Shelf",
        features::features_note,
    )
    .feature("shelf")
    .words(&["sidebar and places", "feature", "toggle", "switch"])
    .holds(feature_value!("shelf")),
    Row::new(
        (P::Features, G::FeaturesSidebar, 50),
        "feature-basket",
        "Basket",
        features::features_note,
    )
    .feature("basket")
    .words(&["sidebar and places", "feature", "toggle", "switch"])
    .holds(feature_value!("basket")),
    Row::new(
        (P::Features, G::FeaturesSidebar, 60),
        "feature-tab-groups",
        "Tab groups",
        features::features_note,
    )
    .feature("tab_groups")
    .words(&["sidebar and places", "feature", "toggle", "switch"])
    .holds(feature_value!("tab_groups")),
    Row::new(
        (P::Features, G::FeaturesSidebar, 70),
        "feature-remote-tabs",
        "FTP / cloud tabs",
        features::features_note,
    )
    .feature("remote_tabs")
    .words(&["sidebar and places", "feature", "toggle", "switch"])
    .holds(feature_value!("remote_tabs")),
    Row::new(
        (P::Features, G::FeaturesSidebar, 80),
        "feature-home-recent-fallback",
        "Home recent files fallback",
        features::features_note,
    )
    .feature("home_recent_fallback")
    .words(&["sidebar and places", "feature", "toggle", "switch"])
    .holds(feature_value!("home_recent_fallback")),
    Row::new(
        (P::Features, G::FeaturesSidebar, 90),
        "feature-archive-as-folder",
        "Archives as folders",
        features::features_note,
    )
    .feature("archive_as_folder")
    .words(&["sidebar and places", "feature", "toggle", "switch"])
    .holds(feature_value!("archive_as_folder")),
    Row::new(
        (P::Features, G::FeaturesSidebar, 100),
        "feature-root-aliases",
        "Root folder names",
        features::features_note,
    )
    .feature("root_aliases")
    .words(&["sidebar and places", "feature", "toggle", "switch"])
    .holds(feature_value!("root_aliases")),
    Row::new(
        (P::Features, G::FeaturesSearch, 10),
        "feature-saved-searches",
        "Saved searches",
        features::features_note,
    )
    .feature("saved_searches")
    .words(&["search", "feature", "toggle", "switch"])
    .holds(feature_value!("saved_searches")),
    Row::new(
        (P::Features, G::FeaturesSearch, 20),
        "feature-search-operators",
        "Search operators",
        features::features_note,
    )
    .feature("search_operators")
    .words(&["search", "feature", "toggle", "switch"])
    .holds(feature_value!("search_operators")),
    Row::new(
        (P::Features, G::FeaturesSearch, 30),
        "feature-frecency-jump",
        "Frecency jump",
        features::features_note,
    )
    .feature("frecency_jump")
    .words(&["search", "feature", "toggle", "switch"])
    .holds(feature_value!("frecency_jump")),
    Row::new(
        (P::Features, G::FeaturesSearch, 40),
        "feature-content-search",
        "Content search",
        features::features_note,
    )
    .feature("content_search")
    .words(&["search", "feature", "toggle", "switch"])
    .holds(feature_value!("content_search")),
    Row::new(
        (P::Features, G::FeaturesSearch, 50),
        "feature-password-skipped-report",
        "Password-skipped report",
        features::features_note,
    )
    .depends_on(&["content_search"])
    .feature("password_skipped_report")
    .words(&["search", "feature", "toggle", "switch"])
    .holds(feature_value!("password_skipped_report")),
    Row::new(
        (P::Features, G::FeaturesSearch, 60),
        "feature-ocr",
        "OCR",
        features::features_note,
    )
    .depends_on(&["content_search"])
    .feature("ocr")
    .words(&["search", "feature", "toggle", "switch"])
    .holds(feature_value!("ocr")),
    Row::new(
        (P::Features, G::FeaturesSearch, 70),
        "feature-unified-search",
        "Unified search",
        features::features_note,
    )
    .feature("unified_search")
    .words(&["search", "feature", "toggle", "switch"])
    .holds(feature_value!("unified_search")),
    Row::new(
        (P::Features, G::FeaturesSearch, 80),
        "feature-saved-search-collections",
        "Saved search collections",
        features::features_note,
    )
    .depends_on(&["saved_searches"])
    .feature("saved_search_collections")
    .words(&["search", "feature", "toggle", "switch"])
    .holds(feature_value!("saved_search_collections")),
    Row::new(
        (P::Features, G::FeaturesMail, 10),
        "feature-pst-ost-mail-search",
        "PST/OST mail search",
        features::features_note,
    )
    .feature("pst_ost_mail_search")
    .words(&["mail and pst", "feature", "toggle", "switch"])
    .holds(feature_value!("pst_ost_mail_search")),
    Row::new(
        (P::Features, G::FeaturesMail, 20),
        "feature-attachment-vault",
        "Attachment vault",
        features::features_note,
    )
    .depends_on(&["pst_ost_mail_search"])
    .feature("attachment_vault")
    .words(&["mail and pst", "feature", "toggle", "switch"])
    .holds(feature_value!("attachment_vault")),
    Row::new(
        (P::Features, G::FeaturesMail, 30),
        "feature-mail-export",
        "Mail export",
        features::features_note,
    )
    .depends_on(&["pst_ost_mail_search"])
    .feature("mail_export")
    .words(&["mail and pst", "feature", "toggle", "switch"])
    .holds(feature_value!("mail_export")),
    Row::new(
        (P::Features, G::FeaturesDocuments, 10),
        "feature-compare",
        "Compare",
        features::features_note,
    )
    .feature("compare")
    .words(&["documents", "feature", "toggle", "switch"])
    .holds(feature_value!("compare")),
    Row::new(
        (P::Features, G::FeaturesDocuments, 20),
        "feature-batch-convert",
        "Batch convert",
        features::features_note,
    )
    .feature("batch_convert")
    .words(&["documents", "feature", "toggle", "switch"])
    .holds(feature_value!("batch_convert")),
    Row::new(
        (P::Features, G::FeaturesDocuments, 30),
        "feature-extract-text-tables",
        "Extract text/tables",
        features::features_note,
    )
    .feature("extract_text_tables")
    .words(&["documents", "feature", "toggle", "switch"])
    .holds(feature_value!("extract_text_tables")),
    Row::new(
        (P::Features, G::FeaturesDocuments, 40),
        "feature-smart-rename",
        "Smart rename",
        features::features_note,
    )
    .feature("smart_rename")
    .words(&["documents", "feature", "toggle", "switch"])
    .holds(feature_value!("smart_rename")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 10),
        "feature-tags-labels-notes",
        "Tags, colour labels and notes",
        features::features_note,
    )
    .feature("tags_labels_notes")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("tags_labels_notes")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 20),
        "feature-preview-tools",
        "Preview and image tools",
        features::features_note,
    )
    .feature("preview_tools")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("preview_tools")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 30),
        "feature-bulk-rename",
        "Bulk rename",
        features::features_note,
    )
    .feature("bulk_rename")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("bulk_rename")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 40),
        "feature-compare-sync",
        "Compare and sync folders",
        features::features_note,
    )
    .feature("compare_sync")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("compare_sync")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 50),
        "feature-duplicate-finder",
        "Duplicate finder",
        features::features_note,
    )
    .feature("duplicate_finder")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("duplicate_finder")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 60),
        "feature-duplicate-finder-advanced",
        "Duplicate finder (advanced)",
        features::features_note,
    )
    .feature("duplicate_finder_advanced")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("duplicate_finder_advanced")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 70),
        "feature-disk-space-view",
        "Disk-space view",
        features::features_note,
    )
    .feature("disk_space_view")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("disk_space_view")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 80),
        "feature-treemap",
        "Treemap",
        features::features_note,
    )
    .feature("treemap")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("treemap")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 90),
        "feature-checksums-attributes",
        "Checksums and attributes",
        features::features_note,
    )
    .feature("checksums_attributes")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("checksums_attributes")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 100),
        "feature-ops-queue",
        "Operations queue",
        features::features_note,
    )
    .feature("ops_queue")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("ops_queue")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 110),
        "feature-git-badges",
        "Git badges",
        features::features_note,
    )
    .feature("git_badges")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("git_badges")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 120),
        "feature-undo-history",
        "Undo history",
        features::features_note,
    )
    .feature("undo_history")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("undo_history")),
    Row::new(
        (P::Features, G::FeaturesFileOps, 130),
        "feature-copy-path-shortcuts",
        "Copy-path shortcuts",
        features::features_note,
    )
    .feature("copy_path_shortcuts")
    .words(&["file operations", "feature", "toggle", "switch"])
    .holds(feature_value!("copy_path_shortcuts")),
    Row::new(
        (P::Features, G::FeaturesSharing, 10),
        "feature-quick-actions-qr",
        "Quick actions and LAN QR share",
        features::features_note,
    )
    .feature("quick_actions_qr")
    .words(&["sharing", "feature", "toggle", "switch"])
    .holds(feature_value!("quick_actions_qr")),
    Row::new(
        (P::Features, G::FeaturesSharing, 20),
        "feature-qr-lan-share-options",
        "QR/LAN expiry/password",
        features::features_note,
    )
    .depends_on(&["quick_actions_qr"])
    .feature("qr_lan_share_options")
    .words(&["sharing", "feature", "toggle", "switch"])
    .holds(feature_value!("qr_lan_share_options")),
    Row::new(
        (P::Features, G::FeaturesAutomation, 10),
        "feature-command-palette",
        "Command palette",
        features::features_note,
    )
    .feature("command_palette")
    .words(&["automation", "feature", "toggle", "switch"])
    .holds(feature_value!("command_palette")),
    Row::new(
        (P::Features, G::FeaturesAutomation, 20),
        "feature-macros",
        "Keyboard macros",
        features::features_note,
    )
    .feature("macros")
    .words(&["automation", "feature", "toggle", "switch"])
    .holds(feature_value!("macros")),
    Row::new(
        (P::Features, G::FeaturesAutomation, 30),
        "feature-folder-templates",
        "Folder templates",
        features::features_note,
    )
    .feature("folder_templates")
    .words(&["automation", "feature", "toggle", "switch"])
    .holds(feature_value!("folder_templates")),
    Row::new(
        (P::Features, G::FeaturesAutomation, 40),
        "feature-watch-rules",
        "Watch rules",
        features::features_note,
    )
    .feature("watch_rules")
    .words(&["automation", "feature", "toggle", "switch"])
    .holds(feature_value!("watch_rules")),
    Row::new(
        (P::Features, G::FeaturesAutomation, 50),
        "feature-backup-sync",
        "Backup/sync",
        features::features_note,
    )
    .feature("backup_sync")
    .words(&["automation", "feature", "toggle", "switch"])
    .holds(feature_value!("backup_sync")),
    Row::new(
        (P::Features, G::FeaturesAutomation, 60),
        "feature-clipboard-history",
        "Clipboard file history",
        features::features_note,
    )
    .feature("clipboard_history")
    .words(&["automation", "feature", "toggle", "switch"])
    .holds(feature_value!("clipboard_history")),
    Row::new(
        (P::Features, G::FeaturesAutomation, 70),
        "feature-clipboard-snippets",
        "Clipboard/snippets",
        features::features_note,
    )
    .feature("clipboard_snippets")
    .words(&["automation", "feature", "toggle", "switch"])
    .holds(feature_value!("clipboard_snippets")),
    Row::new(
        (P::Features, G::FeaturesAppearance, 10),
        "feature-age-colours",
        "File-age colours",
        features::features_note,
    )
    .feature("age_colours")
    .words(&["appearance", "feature", "toggle", "switch"])
    .holds(feature_value!("age_colours")),
    Row::new(
        (P::Features, G::FeaturesAppearance, 20),
        "feature-mark-recent-files",
        "Mark recent files",
        features::features_note,
    )
    .feature("mark_recent_files")
    .words(&["appearance", "feature", "toggle", "switch"])
    .holds(feature_value!("mark_recent_files")),
    Row::new(
        (P::Features, G::FeaturesAppearance, 30),
        "feature-animated-focus",
        "Animated dotted focus",
        features::features_note,
    )
    .feature("animated_focus")
    .words(&["appearance", "feature", "toggle", "switch"])
    .holds(feature_value!("animated_focus")),
    Row::new(
        (P::Features, G::FeaturesAppearance, 40),
        "feature-custom-app-icon",
        "Changeable app icon",
        features::features_note,
    )
    .feature("custom_app_icon")
    .words(&["appearance", "feature", "toggle", "switch"])
    .holds(feature_value!("custom_app_icon")),
    Row::new(
        (P::Features, G::FeaturesAppearance, 50),
        "feature-folder-icons",
        "Custom folder icons",
        features::features_note,
    )
    .feature("folder_icons")
    .words(&["appearance", "feature", "toggle", "switch"])
    .holds(feature_value!("folder_icons")),
    Row::new(
        (P::Features, G::FeaturesAppearance, 60),
        "feature-themes-mica",
        "Themes and Mica",
        features::features_note,
    )
    .feature("themes_mica")
    .words(&["appearance", "feature", "toggle", "switch"])
    .holds(feature_value!("themes_mica")),
    // About and updates.
    Row::new(
        (P::About, G::AboutHead, 10),
        "about-header",
        "settings.about",
        about::header,
    ),
    Row::new(
        (P::About, G::AboutRows, 10),
        "update",
        "update.title",
        about::update,
    ),
    Row::new(
        (P::About, G::AboutRows, 20),
        "whats-new",
        "whats_new.link",
        about::whats_new,
    )
    .sub(),
    Row::new(
        (P::About, G::AboutRows, 30),
        "whats-new-auto",
        "whats_new.auto",
        about::whats_new_auto,
    )
    .sub()
    .holds(on_off!(whats_new_auto)),
    Row::new(
        (P::About, G::AboutRows, 40),
        "setup-guide",
        "onboarding.settings_title",
        about::setup_guide,
    ),
    Row::new(
        (P::About, G::AboutRows, 50),
        "report",
        "report.title",
        about::report,
    ),
    Row::new(
        (P::About, G::AboutAdvanced, 10),
        "update-route",
        "update.route",
        about::update_route,
    )
    // A package manager owns the update (and its route) when the exe lives in its folder;
    // with no update source configured there is no download to route, so the row goes too.
    .when(|_| {
        crate::update::package_manager().is_none() && crate::build_info::update_source().is_some()
    }),
    Row::new(
        (P::About, G::AboutAdvanced, 20),
        "settings-file",
        "settings.settings_file",
        about::settings_file,
    ),
    Row::new(
        (P::About, G::AboutAdvanced, 30),
        "uninstall",
        "uninstall.title",
        about::uninstall,
    )
    // A portable copy has nothing to uninstall: deleting its folder removes it (#345).
    .when(|_| cfg!(windows) && !crate::paths::is_portable()),
];

thread_local! {
    /// `Settings::default()`, made once: every row compares with it and resets to it.
    static DEFAULTS: Settings = Settings::default();
}

/// Runs `f` with the default settings.
pub(super) fn with_defaults<R>(f: impl FnOnce(&Settings) -> R) -> R {
    DEFAULTS.with(f)
}

/// The row named `key`.
pub(super) fn find(key: &str) -> Option<&'static Row> {
    ROWS.iter().find(|r| r.key == key)
}

/// The rows whose setting in `s` differs from the default: on `page`, or on every page but
/// those that change Windows itself ("Reset all" leaves them, [`Row::windows`]).
pub(super) fn changed(s: &Settings, page: Option<PageId>) -> Vec<&'static Row> {
    with_defaults(|d| {
        ROWS.iter()
            .filter(|r| page.map_or(!r.windows, |p| r.page == p))
            .filter(|r| r.value().is_some_and(|v| (v.differs)(s, d)))
            .collect()
    })
}

/// Copies the settings of `rows` from `from` into `to`.
pub(super) fn copy_rows(rows: &[&'static Row], to: &mut Settings, from: &Settings) {
    for row in rows {
        if let Some(value) = row.value() {
            (value.copy)(to, from);
        }
    }
}

/// A group's rows put in cards, from each row's sub-row mark and what it drew (`None`: not shown
/// here). A sub-row joins the card of the row before it, unless that row isn't shown: then it
/// starts a card of its own (the tint, on Windows 10 where there is no material), and the
/// sub-rows after it join that.
fn into_cards<T>(rows: impl IntoIterator<Item = (bool, Option<T>)>) -> Vec<Vec<T>> {
    let mut cards: Vec<Vec<T>> = Vec::new();
    // Whether the last card is the one a sub-row here belongs to.
    let mut joins = false;
    for (sub, drawn) in rows {
        let Some(drawn) = drawn else {
            if !sub {
                joins = false;
            }
            continue;
        };
        match cards.last_mut() {
            Some(card) if sub && joins => card.push(drawn),
            _ => cards.push(vec![drawn]),
        }
        joins = true;
    }
    cards
}

/// Draws page `page`: each of its groups with its rows, in their declared order. A row marked as
/// a sub-row joins the card of the row before it ([`into_cards`]).
pub(super) fn draw_page(
    page: PageId,
    p: &Page<'_>,
    cx: &mut Context<SettingsPanel>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    for group in GROUPS.iter().filter(|g| g.page == page) {
        // The search notes each row under its group's heading, so
        // same-named rows in different groups stay apart ("Favorites"
        // under Sidebar and under Home).
        let heading = group
            .plain_title
            .map(Cow::Borrowed)
            .or_else(|| group.title.map(|k| t!(k)));
        search::group(
            heading
                .as_ref()
                .map(|t| gpui::SharedString::from(t.clone().into_owned())),
        );
        let mut members: Vec<&'static Row> = ROWS.iter().filter(|r| r.group == group.id).collect();
        members.sort_by_key(|r| r.order);
        let cards = into_cards(
            members
                .into_iter()
                .map(|row| (row.sub, draw_row(row, p, cx))),
        );
        if cards.is_empty() {
            continue;
        }
        let rows: Vec<AnyElement> = cards
            .into_iter()
            .map(|parts| div().flex().flex_col().children(parts).into_any_element())
            .collect();
        let section = match group.look {
            Look::Boxed => group_with(heading, group.note.map(|k| t!(k)), rows),
            Look::Bare => div()
                .flex()
                .flex_col()
                .gap(theme::s_8())
                .children(rows)
                .into_any_element(),
        };
        out.push(match group.needs {
            Some(on) => needs(on(p.s), section),
            None => section,
        });
    }
    search::group(None);
    out
}

/// Draws one row, unless it isn't shown here: the search notes it with its words, and one holding
/// a setting gets its "modified" bar, its "↺" and its menu (`reset.rs`).
fn draw_row(
    row: &'static Row,
    p: &Page<'_>,
    cx: &mut Context<SettingsPanel>,
) -> Option<AnyElement> {
    if row.shown.is_some_and(|shown| !shown(p)) {
        return None;
    }
    let mark = row
        .value()
        .map(|_| reset::Mark::new(row, row.modified(p.s), p.panel, cx));
    // A control of a feature that is off in Settings > Features is
    // greyed out and inert, with the feature named; its stored value
    // is kept and enabling the feature restores it as it was.
    let off: Vec<&'static str> = row
        .depends_on
        .iter()
        .copied()
        .filter(|id| !p.s.feature(id))
        .collect();
    search::keywords(row.keywords);
    reset::begin(mark.clone());
    rows::begin_texts(row.key);
    let drawn = match row.feature {
        Some(id) => features::feature_row(id, p),
        None => (row.draw)(p, cx),
    };
    let note = (!off.is_empty()).then(|| {
        let names: Vec<&str> = off
            .iter()
            .map(|id| crate::features::def(id).map_or(*id, |def| def.title))
            .collect();
        let text = format!("Enable {} in Settings > Features", names.join(" and "));
        div()
            .debug_selector(move || format!("depends-on-{}", row.key))
            .pl(rows::under_title())
            .pr(theme::s_16())
            .pb(theme::s_12())
            .text_size(theme::fs_12())
            .text_color(theme::text_subtle())
            .child(rows::readable(text))
            .into_any_element()
    });
    rows::end_texts();
    reset::end();
    search::keywords(&[]);
    let drawn = match mark {
        Some(mark) => reset::wrap(drawn, &mark, p.panel, cx),
        None => drawn,
    };
    Some(match note {
        Some(note) => div()
            .flex()
            .flex_col()
            .child(needs(false, drawn))
            .child(note)
            .into_any_element(),
        None => drawn,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every feature switch is its own Features row, exactly once,
    /// under the head its definition names — so changing one marks
    /// only that row and Settings search finds each by name and head.
    #[test]
    fn every_feature_is_one_row_under_its_head() {
        let mut seen: Vec<&str> = Vec::new();
        for row in ROWS.iter().filter(|r| r.page == PageId::Features) {
            let Some(id) = row.feature else { continue };
            assert!(!seen.contains(&id), "{id} twice");
            seen.push(id);
            let def = crate::features::def(id).expect("a real feature");
            assert_eq!(row.title, def.title, "{id}");
            assert_eq!(
                group_of(row.group).plain_title,
                Some(def.group),
                "{id} under the wrong head"
            );
            assert!(row.value().is_some(), "{id} holds its switch");
        }
        assert_eq!(seen.len(), crate::features::FEATURES.len());
        for def in crate::features::FEATURES {
            assert!(seen.contains(&def.id), "{} missing", def.id);
        }
    }

    /// A row that depends on a feature names a real one, never
    /// itself, and the controls the user reported (the File-age
    /// colours and Mark recent colour bars in Browsing > Details
    /// view) are among them, so turning the feature off greys them.
    #[test]
    fn dependent_rows_name_real_features() {
        for row in ROWS {
            for id in row.depends_on {
                assert!(crate::features::def(id).is_some(), "{}: {id}", row.key);
                assert_ne!(row.feature, Some(*id), "{} depends on itself", row.key);
            }
        }
        let depends = |key: &str| find(key).expect("the row exists").depends_on;
        assert_eq!(depends("age-gradient"), ["age_colours"]);
        assert_eq!(depends("mark-recent-files"), ["mark_recent_files"]);
        assert_eq!(depends("sidebar-cloud"), ["cloud_section"]);
        assert_eq!(
            depends("sidebar-search-collections"),
            ["saved_searches", "saved_search_collections"]
        );
        assert_eq!(depends("sidebar-custom-groups"), ["sidebar_custom_groups"]);
        assert_eq!(depends("feature-ocr"), ["content_search"]);
        assert_eq!(depends("persistent-dual-pane"), ["dual_pane"]);
        assert_eq!(depends("theme"), ["themes_mica"]);
        assert_eq!(depends("app-icon"), ["custom_app_icon"]);
        // The Preview window card greys out with its feature.
        assert_eq!(depends("preview-window"), ["preview_tools"]);
        assert_eq!(depends("preview-handler"), ["preview_tools"]);
        assert_eq!(depends("preview-status"), ["preview_tools"]);
    }

    fn group_of(id: GroupId) -> &'static GroupDef {
        GROUPS
            .iter()
            .find(|g| g.id == id)
            .expect("every group is listed")
    }

    /// The pages are listed in the order of [`PageId`], so `ix` is the place in the list.
    #[test]
    fn pages_are_in_their_order() {
        for (ix, page) in PAGES.iter().enumerate() {
            assert_eq!(page.id.ix(), ix);
        }
        assert_eq!(PAGES[PAGES.len() - 1].id, PageId::About);
    }

    /// Each row is on the page of its group, the table runs page by page and group by group in
    /// the order the groups are listed, with the orders rising in a group, and no key is used
    /// twice.
    #[test]
    fn rows_are_declared_in_the_order_drawn() {
        let group_at = |id: GroupId| GROUPS.iter().position(|g| g.id == id).unwrap_or(usize::MAX);
        let mut keys = std::collections::HashSet::new();
        let mut last: Option<(usize, usize, u16)> = None;
        for row in ROWS {
            assert!(keys.insert(row.key), "{} is used twice", row.key);
            let group = group_of(row.group);
            assert_eq!(group.page, row.page, "{} is on its group's page", row.key);
            let at = (row.page.ix(), group_at(row.group), row.order);
            if let Some(before) = last {
                assert!(before < at, "{} comes after the row before it", row.key);
            }
            last = Some(at);
        }
        // Every group of a page comes before the next page's.
        let pages: Vec<usize> = GROUPS.iter().map(|g| g.page.ix()).collect();
        assert!(pages.is_sorted(), "{pages:?}");
    }

    /// The status bar is a row of its own, not a line under "Show check boxes"; What's new hangs
    /// under the update card, and the route, the settings file and removal are plain rows of
    /// their own group.
    #[test]
    fn rows_that_read_as_options_of_another_are_placed_on_purpose() {
        let by_key = |key: &str| find(key).expect("the row exists");
        assert!(!by_key("status-chip").sub);
        assert_eq!(by_key("status-chip").group, by_key("show-checkboxes").group);
        assert!(by_key("whats-new").sub && by_key("whats-new-auto").sub);
        assert_eq!(by_key("whats-new").group, by_key("update").group);
        for key in ["update-route", "settings-file", "uninstall"] {
            assert_eq!(by_key(key).group, GroupId::AboutAdvanced, "{key}");
            assert!(!by_key(key).sub, "{key}");
        }
    }

    /// Nothing differs from the defaults in the defaults, and copying the defaults into changed
    /// settings makes each row equal again.
    #[test]
    fn a_reset_puts_every_value_back() {
        let defaults = Settings::default();
        assert!(changed(&defaults, None).is_empty());
        let mut s = Settings {
            show_hidden: true,
            sort_by: crate::settings::SortBy::Size,
            theme: crate::settings::ThemeMode::Dark,
            show_created: true,
            external_copy: "copy.exe".to_owned(),
            ..Settings::default()
        };
        let rows = changed(&s, None);
        let keys: Vec<&str> = rows.iter().map(|r| r.key).collect();
        assert_eq!(
            keys,
            [
                "theme",
                "show-hidden",
                "sort-by",
                "columns",
                "external-copy"
            ]
        );
        assert_eq!(
            changed(&s, Some(PageId::Browsing))
                .iter()
                .map(|r| r.key)
                .collect::<Vec<_>>(),
            ["show-hidden", "sort-by", "columns"]
        );
        copy_rows(&rows, &mut s, &defaults);
        assert!(changed(&s, None).is_empty());
    }

    /// The theme and the dark style are rows of their own: each is marked and reset on its own,
    /// and resetting one leaves the other.
    #[test]
    fn theme_and_dark_style_reset_apart() {
        use crate::settings::{DarkShade, ThemeMode};
        let defaults = Settings::default();
        let mut s = Settings {
            theme: ThemeMode::Dark,
            dark_shade: DarkShade::Gray,
            ..Settings::default()
        };
        let keys = |s: &Settings| {
            changed(s, Some(PageId::Appearance))
                .iter()
                .map(|r| r.key)
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&s), ["theme", "dark-style"]);
        let dark_style = find("dark-style").expect("the dark style is a row");
        copy_rows(&[dark_style], &mut s, &defaults);
        assert_eq!(s.theme, ThemeMode::Dark, "the theme stays");
        assert_eq!(s.dark_shade, DarkShade::Black);
        assert_eq!(keys(&s), ["theme"]);
    }

    /// The parts of Home are marked and reset one by one (#1551), by the user's own choice: what
    /// the sidebar hides isn't a change in Home's rows, and the recent files keep their switch.
    #[test]
    fn home_parts_reset_on_their_own() {
        let defaults = Settings::default();
        let mut s = Settings::default();
        s.set_home_shows(HomePart::Drives, false);
        s.set_home_shows(HomePart::Recent, false);
        s.set_hidden(crate::settings::SidebarSection::Favorites, true);
        let keys = |s: &Settings| {
            changed(s, Some(PageId::SidebarHome))
                .iter()
                .map(|r| r.key)
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&s), ["home-drives", "home-recent-files"]);
        let drives = find("home-drives").expect("a row");
        copy_rows(&[drives], &mut s, &defaults);
        assert!(s.home_shows(HomePart::Drives));
        assert!(!s.home_recent_files, "the recent files stay off");
        assert_eq!(keys(&s), ["home-recent-files"]);
        // The sidebar's sections and Home's are two groups; the
        // sidebar's switches sit under their card, Home's are cards.
        let heading = find("sidebar-sections").expect("a row");
        assert!(!heading.sub && find("sidebar-home").is_some_and(|r| r.sub));
        assert!(find("home-favorites").is_some_and(|r| !r.sub));
        assert_eq!(
            find("sidebar-favorites").expect("a row").group,
            GroupId::Sidebar
        );
        assert_eq!(
            find("home-favorites").expect("a row").group,
            GroupId::HomeSections
        );
    }

    /// A sub-row joins the card of the row before it; when that row isn't shown it starts a card
    /// of its own, which the sub-rows after it join (the tint on Windows 10, with no material).
    #[test]
    fn a_sub_row_of_a_hidden_row_starts_a_card() {
        assert_eq!(
            into_cards([(false, Some(1)), (true, Some(2)), (false, Some(3))]),
            [vec![1, 2], vec![3]]
        );
        assert_eq!(
            into_cards([
                (false, Some(1)),
                (false, None),
                (true, Some(2)),
                (true, Some(3))
            ]),
            [vec![1], vec![2, 3]]
        );
        // A sub-row not shown changes nothing for the next one.
        assert_eq!(
            into_cards([(false, Some(1)), (true, None), (true, Some(2))]),
            [vec![1, 2]]
        );
    }

    /// "Reset all" leaves what changes Windows (opening folders in Arke, Win+E, the Start menu,
    /// starting at sign-in, running in the background); "Reset this page" on their page doesn't.
    #[test]
    fn reset_all_leaves_windows_integration() {
        let defaults = Settings::default();
        let s = Settings {
            open_folders_in_arke: !defaults.open_folders_in_arke,
            win_e_opens_arke: !defaults.win_e_opens_arke,
            start_menu: !defaults.start_menu,
            autostart: !defaults.autostart,
            keep_running: !defaults.keep_running,
            show_hidden: !defaults.show_hidden,
            ..Settings::default()
        };
        let keys = |rows: Vec<&'static Row>| rows.iter().map(|r| r.key).collect::<Vec<_>>();
        assert_eq!(keys(changed(&s, None)), ["show-hidden"]);
        assert_eq!(
            keys(changed(&s, Some(PageId::Integration))),
            ["takeover", "win-e", "start-menu"]
        );
    }

    /// "Reset all" leaves the user's own data: the favorites, the context menu, the shortcuts,
    /// the search exclusions, the window's place and the regions as arranged (the sections, the
    /// pane bar's and the navigation group's buttons, `layout.rs`) aren't settings of any row.
    #[test]
    fn user_data_is_no_setting() {
        let defaults = Settings::default();
        let mut s = Settings {
            favorites: Some(vec![std::path::PathBuf::from(r"C:\w")]),
            menu_hidden: vec!["copy-path".to_owned()],
            search_excluded: vec![std::path::PathBuf::from(r"C:\big")],
            show_hidden: true,
            hidden_sections: vec![crate::settings::SidebarSection::Network],
            sidebar_order: vec!["tabs".to_owned()],
            pane_bar_order: vec!["delete".to_owned()],
            pane_bar_hidden: vec!["cut".to_owned()],
            nav_hidden: vec!["refresh".to_owned()],
            ..Settings::default()
        };
        s.shortcuts
            .insert("go_up".to_owned(), vec!["alt-u".to_owned()]);
        let before = s.clone();
        copy_rows(&changed(&s, None), &mut s, &defaults);
        assert!(!s.show_hidden);
        assert_eq!(s.favorites, before.favorites);
        assert_eq!(s.menu_hidden, before.menu_hidden);
        assert_eq!(s.shortcuts, before.shortcuts);
        assert_eq!(s.search_excluded, before.search_excluded);
        assert_eq!(s.hidden_sections, before.hidden_sections);
        assert_eq!(s.sidebar_order, before.sidebar_order);
        assert_eq!(s.pane_bar_order, before.pane_bar_order);
        assert_eq!(s.pane_bar_hidden, before.pane_bar_hidden);
        assert_eq!(s.nav_hidden, before.nav_hidden);
    }

    /// Every value says its words, so "Reset to default" names the default.
    #[test]
    fn every_default_has_words() {
        with_defaults(|d| {
            for row in ROWS {
                if let Some(value) = row.value() {
                    let words = (value.words)(d);
                    // The columns' and a background image's defaults are a list and "None".
                    assert!(
                        !words.is_empty(),
                        "{} has no words for its default",
                        row.key
                    );
                }
            }
        });
    }
}
