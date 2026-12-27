// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! List display preferences (Sort and view settings): short or full dates, visible columns, their
//! widths and their order, the width the preview pane was dragged to, and the column view's
//! column widths.
//!
//! App-wide like theme and accent: the values are stored here, and rows read them while drawing
//! (without `cx`), so tabs don't each keep a copy. Every change goes through a setter that takes
//! `cx` and bumps [`Revision`], which the views drawing columns or the preview follow
//! (`redraw::Stores::PREFS`): they redraw in every window, also while a column is dragged in
//! another.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use gpui::{App, Global, Pixels, px};
use parking_lot::RwLock;

use crate::settings::Settings;
use crate::theme;

static FULL_DATES: AtomicBool = AtomicBool::new(false);
static SHOW_MODIFIED: AtomicBool = AtomicBool::new(true);
static SHOW_CREATED: AtomicBool = AtomicBool::new(false);
static SHOW_TYPE: AtomicBool = AtomicBool::new(true);
static SHOW_SIZE: AtomicBool = AtomicBool::new(true);
static SHOW_EXTENSION: AtomicBool = AtomicBool::new(false);
static SHOW_ATTRIBUTES: AtomicBool = AtomicBool::new(false);
static SHOW_LINK_TARGET: AtomicBool = AtomicBool::new(false);
static SHOW_DIMENSIONS: AtomicBool = AtomicBool::new(false);
static SHOW_LENGTH: AtomicBool = AtomicBool::new(false);
static SHOW_AGE: AtomicBool = AtomicBool::new(true);
static SHOW_TAGS: AtomicBool = AtomicBool::new(false);
static MARK_RECENT: AtomicBool = AtomicBool::new(true);
/// Recent-files bar colour as 0xrrggbb (0 = the red default).
static RECENT_COLOR: AtomicU32 = AtomicU32::new(0);
static AGE_GRADIENT: AtomicBool = AtomicBool::new(true);
static AGE_SATURATION: AtomicU32 = AtomicU32::new(AGE_SATURATION_DEFAULT as u32);
static AGE_LIGHTNESS: AtomicU32 = AtomicU32::new(AGE_LIGHTNESS_DEFAULT as u32);
static DATE_FORMAT: AtomicU32 = AtomicU32::new(0);
static TIME_FORMAT: AtomicU32 = AtomicU32::new(0);
static BIG_SIZE_COLOR: AtomicBool = AtomicBool::new(false);
static FOCUS_STYLE: AtomicU32 = AtomicU32::new(0);
static ITEM_SELECTED_COLOR: AtomicU32 = AtomicU32::new(0);
static ITEM_HOVER_COLOR: AtomicU32 = AtomicU32::new(0);
static DRIVE_TITLE_FORMAT: AtomicU32 = AtomicU32::new(1);
static ROOT_ALIASES: std::sync::RwLock<Option<std::collections::BTreeMap<String, String>>> =
    std::sync::RwLock::new(None);
static SHOW_BITRATE: AtomicBool = AtomicBool::new(false);
static SINGLE_CLICK: AtomicBool = AtomicBool::new(false);
static POINT_TO_SELECT: AtomicBool = AtomicBool::new(true);
static ARCHIVES_AS_FOLDERS: AtomicBool = AtomicBool::new(false);
/// Dragged column widths (px, 0 = default), in [`Col`] order
static WIDTHS: [AtomicU32; Col::ALL.len()] = [const { AtomicU32::new(0) }; Col::ALL.len()];
/// Dragged preview pane width (px, 0 = automatic).
static PREVIEW_W: AtomicU32 = AtomicU32::new(0);
/// The room the preview pane had when it was dragged to [`PREVIEW_W`] (0: not known).
static PREVIEW_ROOM: AtomicU32 = AtomicU32::new(0);
/// Dragged share of the preview pane's height for its content (thousandths, 0 = automatic).
static PREVIEW_SPLIT: AtomicU32 = AtomicU32::new(0);
/// The preview pane's details are folded away, so the preview takes their room (#180).
static PREVIEW_INFO_HIDDEN: AtomicBool = AtomicBool::new(false);
/// Dragged width of Quick Look's card (px, 0 = automatic, from the window).
static LOOK_W: AtomicU32 = AtomicU32::new(0);
/// Dragged height of Quick Look's card (px, 0 = automatic).
static LOOK_H: AtomicU32 = AtomicU32::new(0);
/// Column view widths (px, 0 = default), in [`ViewColumn`] order.
static VIEW_COLUMN_W: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
/// The columns after Name, left to right.
static ORDER: RwLock<[Col; Col::MOVABLE.len()]> = RwLock::new(Col::MOVABLE);

/// Changes whenever a preference here does. The views that draw from these follow it
/// (`redraw::Stores::PREFS`); the values stay in the statics above.
#[derive(Default)]
pub(crate) struct Revision(u64);

impl Global for Revision {}

/// Tells the views drawing from these preferences that one changed.
fn note_change(cx: &mut App) {
    let next = cx
        .try_global::<Revision>()
        .map_or(1, |r| r.0.wrapping_add(1));
    cx.set_global(Revision(next));
}

/// Columns in Details view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Col {
    /// The name column, always first. Its width covers the checkbox, the tree indent and the icon
    /// too; until the user sizes it, it follows the pane (see `explorer_layout::columns`).
    Name,
    Modified,
    /// Time since last modified as a colour badge ("2 h 42'", "3 d", "2 M"), coloured by
    /// the File age gradient (Settings › Browsing › File age / relative date).
    Age,
    Created,
    Type,
    Size,
    /// The extension alone ("jpg"), for when Type names it in words.
    Extension,
    /// R/H/S/A letters.
    Attributes,
    /// Where a symlink or junction points.
    LinkTarget,
    /// A picture's width and height ("4000 × 3000"), read from its header in the background.
    Dimensions,
    /// A video's or audio file's length ("3:07"), read from the file in the background.
    Length,
    /// NAVIX tags for the item, from NAVIX's own tags file (looked up by
    /// path for the folder being drawn; nothing is indexed).
    Tags,
    /// A video's or audio file's bitrate ("320 kbps"), read with the length.
    Bitrate,
    /// The folder a search hit is in. Only search results have it: it isn't toggled or moved,
    /// but it is sized like the others.
    Location,
    /// The size a file has inside the zip shown, and what compressing it saves. Only zips have
    /// them, as in File Explorer: after the others, and like Location sized but neither toggled
    /// nor moved.
    Packed,
    Ratio,
}

impl Col {
    /// The columns only a zip has, after the others.
    pub(crate) const OF_ZIP: [Self; 2] = [Self::Packed, Self::Ratio];

    pub(crate) const ALL: [Self; 16] = [
        Self::Name,
        Self::Modified,
        Self::Age,
        Self::Created,
        Self::Type,
        Self::Size,
        Self::Extension,
        Self::Attributes,
        Self::LinkTarget,
        Self::Dimensions,
        Self::Length,
        Self::Tags,
        Self::Bitrate,
        Self::Location,
        Self::Packed,
        Self::Ratio,
    ];

    /// The columns after Name in their default order. Size comes last, where it has always been;
    /// the newer ones sit between Type and Size.
    pub(crate) const MOVABLE: [Self; 12] = [
        Self::Modified,
        Self::Age,
        Self::Created,
        Self::Type,
        Self::Extension,
        Self::Attributes,
        Self::LinkTarget,
        Self::Dimensions,
        Self::Length,
        Self::Tags,
        Self::Bitrate,
        Self::Size,
    ];

    fn slot(self) -> &'static AtomicU32 {
        &WIDTHS[self as usize]
    }

    /// Key in `settings.json` (`column_order`).
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Modified => "modified",
            Self::Age => "age",
            Self::Created => "created",
            Self::Type => "type",
            Self::Size => "size",
            Self::Extension => "extension",
            Self::Attributes => "attributes",
            Self::LinkTarget => "link_target",
            Self::Dimensions => "dimensions",
            Self::Length => "length",
            Self::Tags => "tags",
            Self::Bitrate => "bitrate",
            Self::Location => "location",
            Self::Packed => "packed",
            Self::Ratio => "ratio",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == key)
    }

    /// Header label.
    pub(crate) fn label(self) -> std::borrow::Cow<'static, str> {
        use rust_i18n::t;
        match self {
            Self::Name => t!("col.name"),
            Self::Modified => t!("col.modified"),
            Self::Age => t!("col.age"),
            Self::Created => t!("col.created"),
            Self::Type => t!("col.type"),
            Self::Size => t!("col.size"),
            Self::Extension => t!("col.extension"),
            Self::Attributes => attributes_title(),
            Self::LinkTarget => t!("col.link_target"),
            Self::Dimensions => t!("col.dimensions"),
            // The preview's "Length" row names it already.
            Self::Length => t!("preview.duration"),
            Self::Tags => t!("col.tags"),
            Self::Bitrate => t!("preview.bitrate"),
            Self::Location => t!("col.location"),
            Self::Packed => t!("col.packed"),
            Self::Ratio => t!("col.ratio"),
        }
    }

    /// The sort order this column's header picks; `None` for Link target (its values are read in
    /// the background, so there's nothing to sort the listing by yet). Dimensions, Length and
    /// Bitrate sort once every file has been read (`explorer/reads.rs`).
    pub(crate) const fn sort_column(self) -> Option<arke_core::SortColumn> {
        use arke_core::SortColumn as S;
        Some(match self {
            Self::Name => S::Name,
            Self::Modified | Self::Age => S::Modified,
            Self::Created => S::Created,
            Self::Type => S::Type,
            Self::Size => S::Size,
            Self::Extension => S::Extension,
            Self::Attributes => S::Attributes,
            Self::Dimensions => S::Dimensions,
            Self::Length => S::Length,
            Self::LinkTarget | Self::Tags | Self::Location | Self::Packed | Self::Ratio => {
                return None;
            }
            Self::Bitrate => S::Bitrate,
        })
    }

    /// Whether the column is switched on (Settings or the header menu). Name always is.
    pub(crate) fn shown(self) -> bool {
        match self {
            Self::Name => true,
            Self::Modified => show_modified(),
            Self::Age => SHOW_AGE.load(Ordering::Relaxed),
            Self::Created => show_created(),
            Self::Type => show_type(),
            Self::Size => show_size(),
            Self::Extension => SHOW_EXTENSION.load(Ordering::Relaxed),
            Self::Attributes => SHOW_ATTRIBUTES.load(Ordering::Relaxed),
            Self::LinkTarget => SHOW_LINK_TARGET.load(Ordering::Relaxed),
            Self::Dimensions => SHOW_DIMENSIONS.load(Ordering::Relaxed),
            Self::Length => SHOW_LENGTH.load(Ordering::Relaxed),
            Self::Tags => SHOW_TAGS.load(Ordering::Relaxed),
            Self::Bitrate => SHOW_BITRATE.load(Ordering::Relaxed),
            Self::Location | Self::Packed | Self::Ratio => false,
        }
    }

    /// Whether `settings` switch the column on (what [`Self::shown`] reads once applied).
    pub(crate) const fn enabled_in(self, settings: &Settings) -> bool {
        match self {
            Self::Name => true,
            Self::Modified => settings.show_modified,
            Self::Age => settings.show_age,
            Self::Created => settings.show_created,
            Self::Type => settings.show_type,
            Self::Size => settings.show_size,
            Self::Extension => settings.show_extension,
            Self::Attributes => settings.show_attributes,
            Self::LinkTarget => settings.show_link_target,
            Self::Dimensions => settings.show_dimensions,
            Self::Length => settings.show_length,
            Self::Tags => settings.show_tags,
            Self::Bitrate => settings.show_bitrate,
            Self::Location | Self::Packed | Self::Ratio => false,
        }
    }

    /// The setting behind [`Self::shown`]; `None` for Name, which can't be hidden.
    pub(crate) const fn setting(self, settings: &mut Settings) -> Option<&mut bool> {
        Some(match self {
            Self::Name | Self::Location | Self::Packed | Self::Ratio => return None,
            Self::Modified => &mut settings.show_modified,
            Self::Age => &mut settings.show_age,
            Self::Created => &mut settings.show_created,
            Self::Type => &mut settings.show_type,
            Self::Size => &mut settings.show_size,
            Self::Extension => &mut settings.show_extension,
            Self::Attributes => &mut settings.show_attributes,
            Self::LinkTarget => &mut settings.show_link_target,
            Self::Dimensions => &mut settings.show_dimensions,
            Self::Length => &mut settings.show_length,
            Self::Tags => &mut settings.show_tags,
            Self::Bitrate => &mut settings.show_bitrate,
        })
    }

    fn default_width(self) -> Pixels {
        match self {
            Self::Name => theme::col_name_max(),
            // Full date-times are longer.
            // Scaled like every other column: at 150 % a fixed width was too narrow (#1304).
            Self::Modified | Self::Created if full_dates() => theme::width_for_text(180.),
            Self::Modified | Self::Created => theme::col_modified(),
            Self::Age => theme::col_age(),
            Self::Type => theme::col_type(),
            Self::Size => theme::col_size(),
            Self::Extension => theme::col_extension(),
            // `rwxr-xr-x` is longer than Windows' few letters.
            Self::Attributes if cfg!(unix) => theme::col_permissions(),
            Self::Attributes => theme::col_attributes(),
            Self::LinkTarget => theme::col_link_target(),
            Self::Dimensions => theme::col_dimensions(),
            Self::Length => theme::col_length(),
            Self::Tags => theme::scaled_px(140.),
            Self::Bitrate => theme::col_bitrate(),
            Self::Location => theme::col_location(),
            Self::Packed => theme::col_packed(),
            Self::Ratio => theme::col_ratio(),
        }
    }

    /// Allowed width range
    pub(crate) fn clamp(self, width: Pixels) -> Pixels {
        let (min, max) = match self {
            Self::Name => (160., 1600.),
            Self::Location => (56., 800.),
            _ => (56., 480.),
        };
        width.clamp(px(min), px(max))
    }
}

/// The Details columns one folder has of its own (#732, #1020): which are shown, in what order
/// and how wide. With "Remember view for each folder" on, changing the columns in a folder gives
/// it these, started from the app-wide ones; a folder without them shows the app-wide ones, which
/// stay the defaults Settings changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FolderColumns {
    /// Switched on, by `Col as usize` (Name always is).
    shown: [bool; Col::ALL.len()],
    /// The columns after Name, left to right.
    order: [Col; Col::MOVABLE.len()],
    /// Widths the user gave, by `Col as usize`, in px (0: the column's default).
    widths: [u16; Col::ALL.len()],
}

impl FolderColumns {
    /// The app-wide columns as they are now: where a folder's own start.
    pub(crate) fn current() -> Self {
        Self {
            shown: Col::ALL.map(Col::shown),
            order: order(),
            widths: Col::ALL.map(|col| stored_width(col).unwrap_or(0)),
        }
    }

    /// Whether `col` is switched on. Name always is; Location only exists in search results, and
    /// a zip's columns only in one.
    pub(crate) const fn shown(&self, col: Col) -> bool {
        match col {
            Col::Name => true,
            Col::Location | Col::Packed | Col::Ratio => false,
            _ => self.shown[col as usize],
        }
    }

    /// Switches `col` on or off (those that aren't toggled stay as they are).
    pub(crate) const fn set_shown(&mut self, col: Col, on: bool) {
        if !matches!(col, Col::Name | Col::Location | Col::Packed | Col::Ratio) {
            self.shown[col as usize] = on;
        }
    }

    /// The columns after Name, left to right (shown or not).
    pub(crate) const fn order(&self) -> [Col; Col::MOVABLE.len()] {
        self.order
    }

    pub(crate) const fn set_order(&mut self, order: [Col; Col::MOVABLE.len()]) {
        self.order = order;
    }

    /// The width the user gave `col` here (`None`: its default).
    pub(crate) fn user_width(&self, col: Col) -> Option<Pixels> {
        match self.widths[col as usize] {
            0 => None,
            w => Some(px(f32::from(w))),
        }
    }

    /// `col`'s width here: the one the user gave it, or its default.
    pub(crate) fn width(&self, col: Col) -> Pixels {
        self.user_width(col).unwrap_or_else(|| col.default_width())
    }

    /// Sizes `col` (`None`: back to its default), within its range.
    pub(crate) fn set_width(&mut self, col: Col, width: Option<Pixels>) {
        self.widths[col as usize] = width.map_or(0, |w| {
            f32::from(col.clamp(w))
                .round()
                .clamp(1., f32::from(u16::MAX)) as u16
        });
    }

    /// For the folder views file: the keys of the columns shown, the order's keys, and the
    /// widths given by key.
    pub(crate) fn to_keys(self) -> (Vec<String>, Vec<String>, Vec<(String, u16)>) {
        let shown = Col::MOVABLE
            .into_iter()
            .filter(|col| self.shown(*col))
            .map(|col| col.key().to_owned())
            .collect();
        let widths = Col::ALL
            .into_iter()
            .filter(|col| self.widths[*col as usize] != 0)
            .map(|col| (col.key().to_owned(), self.widths[col as usize]))
            .collect();
        (shown, order_keys(&self.order), widths)
    }

    /// Back from [`Self::to_keys`]'s form. Unknown keys are ignored; a column the list doesn't
    /// name is hidden, and the order takes the columns it lacks as [`parse_order`] does.
    pub(crate) fn from_keys(shown: &[String], order: &[String], widths: &[(String, u16)]) -> Self {
        let mut out = Self {
            shown: [false; Col::ALL.len()],
            order: parse_order(order),
            widths: [0; Col::ALL.len()],
        };
        for col in shown.iter().filter_map(|k| Col::from_key(k)) {
            out.set_shown(col, true);
        }
        for (key, width) in widths {
            if let Some(col) = Col::from_key(key) {
                out.set_width(col, (*width != 0).then(|| px(f32::from(*width))));
            }
        }
        out
    }
}

/// The Attributes column's name: on Unix it shows the permissions
/// ([`arke_core::Entry::attributes_shown`]).
pub(crate) fn attributes_title() -> std::borrow::Cow<'static, str> {
    if cfg!(unix) {
        rust_i18n::t!("col.permissions")
    } else {
        rust_i18n::t!("col.attributes")
    }
}

/// Column width (dragged value or default; Name's real default depends on the pane, see
/// [`user_width`]).
pub(crate) fn width(col: Col) -> Pixels {
    user_width(col).unwrap_or_else(|| col.default_width())
}

/// The width the user gave `col` (`None`: its default). Name has no fixed default, so layout
/// reads it from here.
pub(crate) fn user_width(col: Col) -> Option<Pixels> {
    match col.slot().load(Ordering::Relaxed) {
        0 => None,
        w => Some(px(w as f32)),
    }
}

/// Set a width while dragging (`None` resets); the lists in every window redraw on change. Saving
/// is up to the caller (on release).
pub(crate) fn set_width(col: Col, width: Option<Pixels>, cx: &mut App) {
    let value = width.map_or(0, |w| f32::from(col.clamp(w)).round() as u32);
    if col.slot().swap(value, Ordering::Relaxed) != value {
        note_change(cx);
    }
}

/// Current width for saving (`None` if never dragged).
pub(crate) fn stored_width(col: Col) -> Option<u16> {
    u16::try_from(col.slot().load(Ordering::Relaxed))
        .ok()
        .filter(|&w| w != 0)
}

/// Saves every column's width to settings, which all windows share (after one was dragged, in the
/// Details view, the search results or the Recycle Bin).
pub(crate) fn save_widths(cx: &mut App) {
    crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
        store.update(
            |st| {
                for col in Col::ALL {
                    st.column_widths.set(col, stored_width(col));
                }
            },
            cx,
        );
    });
}

/// Width the preview pane was dragged to (`None`: automatic, follows the window).
pub(crate) fn preview_width() -> Option<Pixels> {
    match PREVIEW_W.load(Ordering::Relaxed) {
        0 => None,
        w => Some(px(w as f32)),
    }
}

/// Set the preview pane width while dragging (`None` goes back to automatic); every window redraws
/// it on change. The caller clamps it and saves it on release.
pub(crate) fn set_preview_width(width: Option<Pixels>, cx: &mut App) {
    let value = width.map_or(0, |w| f32::from(w).round().max(1.) as u32);
    if PREVIEW_W.swap(value, Ordering::Relaxed) != value {
        note_change(cx);
    }
}

/// The room (the pane's width) the preview was dragged in, with its width kept as a share of it
/// (`None`: automatic, or saved without it).
pub(crate) fn preview_room() -> Option<Pixels> {
    match PREVIEW_ROOM.load(Ordering::Relaxed) {
        0 => None,
        w => Some(px(w as f32)),
    }
}

/// Sets the room the preview width was dragged in, together with [`set_preview_width`].
pub(crate) fn set_preview_room(room: Option<Pixels>, cx: &mut App) {
    let value = room.map_or(0, |w| f32::from(w).round().max(1.) as u32);
    if PREVIEW_ROOM.swap(value, Ordering::Relaxed) != value {
        note_change(cx);
    }
}

/// Current room of the dragged preview width for saving (`None` if not known).
pub(crate) fn stored_preview_room() -> Option<u16> {
    u16::try_from(PREVIEW_ROOM.load(Ordering::Relaxed))
        .ok()
        .filter(|&w| w != 0)
}

/// Smallest and largest share (thousandths) of the preview pane's height the content may take
/// when dragged: the name and details below keep room, and the content stays big enough to drag
/// back.
pub(crate) const PREVIEW_SPLIT_RANGE: (u32, u32) = (150, 800);

/// Share of the preview pane's height the preview content takes (`None`: automatic).
pub(crate) fn preview_split() -> Option<f32> {
    match PREVIEW_SPLIT.load(Ordering::Relaxed) {
        0 => None,
        v => Some(v as f32 / 1000.),
    }
}

/// Sets the share (0 to 1) while dragging, kept within [`PREVIEW_SPLIT_RANGE`] (`None` goes back
/// to automatic); every window redraws it on change. Saved on release by the caller.
pub(crate) fn set_preview_split(share: Option<f32>, cx: &mut App) {
    let value = share.map_or(0, |s| {
        ((s * 1000.).round().max(0.) as u32).clamp(PREVIEW_SPLIT_RANGE.0, PREVIEW_SPLIT_RANGE.1)
    });
    if PREVIEW_SPLIT.swap(value, Ordering::Relaxed) != value {
        note_change(cx);
    }
}

/// Whether the preview pane's details are folded away (#180).
pub(crate) fn preview_info_hidden() -> bool {
    PREVIEW_INFO_HIDDEN.load(Ordering::Relaxed)
}

/// Folds the preview pane's details away or brings them back; every window redraws it. Saved by
/// the caller.
pub(crate) fn set_preview_info_hidden(hidden: bool, cx: &mut App) {
    if PREVIEW_INFO_HIDDEN.swap(hidden, Ordering::Relaxed) != hidden {
        note_change(cx);
    }
}

/// Current share for saving (`None` if automatic).
pub(crate) fn stored_preview_split() -> Option<u16> {
    u16::try_from(PREVIEW_SPLIT.load(Ordering::Relaxed))
        .ok()
        .filter(|&v| v != 0)
}

/// Current preview pane width for saving (`None` if automatic).
pub(crate) fn stored_preview_width() -> Option<u16> {
    u16::try_from(PREVIEW_W.load(Ordering::Relaxed))
        .ok()
        .filter(|&w| w != 0)
}

/// The size the user dragged Quick Look's card to: width and height, each `None` while automatic
/// (it follows the window).
pub(crate) fn look_size() -> (Option<Pixels>, Option<Pixels>) {
    let read = |slot: &AtomicU32| match slot.load(Ordering::Relaxed) {
        0 => None,
        v => Some(px(v as f32)),
    };
    (read(&LOOK_W), read(&LOOK_H))
}

/// Sets the card's size while dragging (`None`: automatic again); every window redraws it on
/// change. The caller clamps it and saves it on release.
pub(crate) fn set_look_size(size: (Option<Pixels>, Option<Pixels>), cx: &mut App) {
    let value = |v: Option<Pixels>| v.map_or(0, |v| f32::from(v).round().max(1.) as u32);
    let (w, h) = (value(size.0), value(size.1));
    let changed = LOOK_W.swap(w, Ordering::Relaxed) != w;
    let changed = LOOK_H.swap(h, Ordering::Relaxed) != h || changed;
    if changed {
        note_change(cx);
    }
}

/// Current card size for saving (`None`: automatic).
pub(crate) fn stored_look_size() -> (Option<u16>, Option<u16>) {
    let read = |slot: &AtomicU32| {
        u16::try_from(slot.load(Ordering::Relaxed))
            .ok()
            .filter(|&v| v != 0)
    };
    (read(&LOOK_W), read(&LOOK_H))
}

/// The column view's resizable columns (the third one, the preview, takes what they leave).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewColumn {
    Parent,
    Current,
}

/// Width the user gave a column view column (`None`: its default).
pub(crate) fn view_column_width(col: ViewColumn) -> Option<Pixels> {
    match VIEW_COLUMN_W[col as usize].load(Ordering::Relaxed) {
        0 => None,
        w => Some(px(w as f32)),
    }
}

/// Set a column view width while dragging or fitting (the caller clamps it); every window redraws
/// it on change. Saving is up to the caller.
pub(crate) fn set_view_column_width(col: ViewColumn, width: Option<Pixels>, cx: &mut App) {
    let value = width.map_or(0, |w| f32::from(w).round().max(1.) as u32);
    if VIEW_COLUMN_W[col as usize].swap(value, Ordering::Relaxed) != value {
        note_change(cx);
    }
}

/// Current column view widths for saving.
pub(crate) fn stored_view_column_widths() -> crate::settings::ColumnViewWidths {
    let get = |col: ViewColumn| {
        u16::try_from(VIEW_COLUMN_W[col as usize].load(Ordering::Relaxed))
            .ok()
            .filter(|&w| w != 0)
    };
    crate::settings::ColumnViewWidths {
        parent: get(ViewColumn::Parent),
        current: get(ViewColumn::Current),
        other: serde_json::Map::new(),
    }
}

/// The columns after Name, left to right (shown or not).
pub(crate) fn order() -> [Col; Col::MOVABLE.len()] {
    *ORDER.read()
}

/// Reads `column_order` from settings: known keys in their saved order, then any column the list
/// doesn't mention at its default place (right after the default neighbor that precedes it).
pub(crate) fn parse_order(keys: &[String]) -> [Col; Col::MOVABLE.len()] {
    let mut order: Vec<Col> = Vec::with_capacity(Col::MOVABLE.len());
    for col in keys.iter().filter_map(|k| Col::from_key(k)) {
        if Col::MOVABLE.contains(&col) && !order.contains(&col) {
            order.push(col);
        }
    }
    for (ix, col) in Col::MOVABLE.into_iter().enumerate() {
        if order.contains(&col) {
            continue;
        }
        let after = Col::MOVABLE[..ix]
            .iter()
            .rev()
            .find_map(|prev| order.iter().position(|c| c == prev));
        order.insert(after.map_or(0, |at| at + 1), col);
    }
    let mut out = Col::MOVABLE;
    out.copy_from_slice(&order);
    out
}

/// `order` with `moved` placed where `target` is: before it when moving left, after it when moving
/// right (what dragging a header onto another does). `target` Name means the first place.
pub(crate) fn reordered(
    order: [Col; Col::MOVABLE.len()],
    moved: Col,
    target: Col,
) -> [Col; Col::MOVABLE.len()] {
    let to = if target == Col::Name {
        0
    } else {
        match order.iter().position(|c| *c == target) {
            Some(to) => to,
            None => return order,
        }
    };
    placed(order, moved, to)
}

/// `order` with `moved` at place `to` (from 0, the last place past the end), the others keeping
/// theirs: what every move of a column comes to, the header's drag ([`reordered`]) and the
/// labels' in Settings, by mouse or by key (#2229).
pub(crate) fn placed(
    order: [Col; Col::MOVABLE.len()],
    moved: Col,
    to: usize,
) -> [Col; Col::MOVABLE.len()] {
    let Some(from) = order.iter().position(|c| *c == moved) else {
        return order;
    };
    let mut list = order.to_vec();
    let col = list.remove(from);
    list.insert(to.min(list.len()), col);
    let mut out = order;
    out.copy_from_slice(&list);
    out
}

/// Settings value for `order`.
pub(crate) fn order_keys(order: &[Col]) -> Vec<String> {
    order.iter().map(|c| c.key().to_owned()).collect()
}

/// Apply settings; the views drawing from them redraw on change.
pub(crate) fn apply(settings: &Settings, cx: &mut App) {
    let mut changed = false;
    for (slot, value) in [
        (&FULL_DATES, settings.full_dates),
        (&SHOW_MODIFIED, settings.show_modified),
        (&SHOW_CREATED, settings.show_created),
        (&SHOW_TYPE, settings.show_type),
        (&SHOW_SIZE, settings.show_size),
        (&SHOW_EXTENSION, settings.show_extension),
        (&SHOW_ATTRIBUTES, settings.show_attributes),
        (&SHOW_LINK_TARGET, settings.show_link_target),
        (&SHOW_DIMENSIONS, settings.show_dimensions),
        (&SHOW_LENGTH, settings.show_length),
        (&SHOW_AGE, settings.show_age && settings.feature("age_colours")),
        (&SHOW_TAGS, settings.show_tags && settings.feature("tags_labels_notes")),
        (&SHOW_BITRATE, settings.show_bitrate),
    ] {
        changed |= slot.swap(value, Ordering::Relaxed) != value;
    }
    let mark_recent = settings.mark_recent_files && settings.feature("mark_recent_files");
    changed |= MARK_RECENT.swap(mark_recent, Ordering::Relaxed) != mark_recent;
    let recent = parse_hex_color(&settings.recent_marker_color).unwrap_or(0xe53935);
    changed |= RECENT_COLOR.swap(recent, Ordering::Relaxed) != recent;
    let age_gradient = settings.age_gradient && settings.feature("age_colours");
    changed |= AGE_GRADIENT.swap(age_gradient, Ordering::Relaxed) != age_gradient;
    changed |= AGE_SATURATION.swap(u32::from(settings.age_saturation), Ordering::Relaxed)
        != u32::from(settings.age_saturation);
    changed |= AGE_LIGHTNESS.swap(u32::from(settings.age_lightness), Ordering::Relaxed)
        != u32::from(settings.age_lightness);
    changed |= DATE_FORMAT.swap(u32::from(settings.date_format), Ordering::Relaxed)
        != u32::from(settings.date_format);
    changed |= TIME_FORMAT.swap(u32::from(settings.time_format), Ordering::Relaxed)
        != u32::from(settings.time_format);
    changed |=
        BIG_SIZE_COLOR.swap(settings.big_size_color, Ordering::Relaxed) != settings.big_size_color;
    changed |= arke_core::format::set_size_format(u32::from(settings.size_format));
    // Animated dotted focus (style 2) needs its feature switch too.
    let focus_style = if settings.focus_style == 2 && !settings.feature("animated_focus") {
        0
    } else {
        u32::from(settings.focus_style)
    };
    changed |= FOCUS_STYLE.swap(focus_style, Ordering::Relaxed) != focus_style;
    for (slot, hex) in [
        (&ITEM_SELECTED_COLOR, &settings.item_selected_color),
        (&ITEM_HOVER_COLOR, &settings.item_hover_color),
    ] {
        let value = parse_hex_color(hex).unwrap_or(0);
        changed |= slot.swap(value, Ordering::Relaxed) != value;
    }
    changed |= crate::scrollbar::set_style(u32::from(settings.scrollbar_style));
    let drive_title = if settings.feature("drive_title_format") {
        u32::from(settings.drive_title_format)
    } else {
        1
    };
    changed |= DRIVE_TITLE_FORMAT.swap(drive_title, Ordering::Relaxed) != drive_title;
    let aliases_wanted = if settings.feature("root_aliases") {
        settings.root_aliases.clone()
    } else {
        std::collections::BTreeMap::new()
    };
    if let Ok(mut aliases) = ROOT_ALIASES.write()
        && aliases.as_ref() != Some(&aliases_wanted)
    {
        *aliases = Some(aliases_wanted);
        changed = true;
    }
    SINGLE_CLICK.store(settings.single_click, Ordering::Relaxed);
    POINT_TO_SELECT.store(settings.point_to_select, Ordering::Relaxed);
    ARCHIVES_AS_FOLDERS.store(
        settings.archives_as_folders && settings.feature("archive_as_folder"),
        Ordering::Relaxed,
    );
    crate::platform::sys::set_fast_recycle(settings.fast_recycle);
    crate::platform::sys::set_fast_copy(settings.fast_copy);
    for col in Col::ALL {
        let value = settings.column_widths.get(col).map_or(0, u32::from);
        changed |= col.slot().swap(value, Ordering::Relaxed) != value;
    }
    let preview = settings.preview_width.map_or(0, u32::from);
    changed |= PREVIEW_W.swap(preview, Ordering::Relaxed) != preview;
    let room = settings.preview_room.map_or(0, u32::from);
    changed |= PREVIEW_ROOM.swap(room, Ordering::Relaxed) != room;
    // Clamped like a drag: a hand-edited value can't hide the name and details or the content.
    let split = settings.preview_split.map_or(0, |v| {
        u32::from(v).clamp(PREVIEW_SPLIT_RANGE.0, PREVIEW_SPLIT_RANGE.1)
    });
    changed |= PREVIEW_SPLIT.swap(split, Ordering::Relaxed) != split;
    let info_hidden = settings.preview_info_hidden;
    changed |= PREVIEW_INFO_HIDDEN.swap(info_hidden, Ordering::Relaxed) != info_hidden;
    for (slot, value) in [
        (&LOOK_W, settings.look_width),
        (&LOOK_H, settings.look_height),
    ] {
        let value = value.map_or(0, u32::from);
        changed |= slot.swap(value, Ordering::Relaxed) != value;
    }
    let view_columns = &settings.column_view_widths;
    for (col, width) in [
        (ViewColumn::Parent, view_columns.parent),
        (ViewColumn::Current, view_columns.current),
    ] {
        let value = width.map_or(0, u32::from);
        changed |= VIEW_COLUMN_W[col as usize].swap(value, Ordering::Relaxed) != value;
    }
    let order = parse_order(&settings.column_order);
    if *ORDER.read() != order {
        *ORDER.write() = order;
        changed = true;
    }
    // Size units are set in core, where the formatting lives.
    changed |= arke_core::format::set_decimal_sizes(settings.decimal_sizes);
    changed |= arke_core::format::set_kb_column(settings.kb_sizes);
    if changed {
        // Dates and size units show in more views than the ones following these preferences
        // (Home's drives, Properties): every window repaints in full, as for a new theme
        // (`Workspace::sync_look`).
        theme::touch();
        note_change(cx);
    }
}

/// Show full date-times for Modified (instead of short forms like "Today 07:49").
/// The name of the short (`full` false) or full date format, with the time now written that way
/// as the file list writes it on this PC (D#620: a fixed example didn't match the regional
/// format).
pub(crate) fn dates_label(full: bool) -> std::borrow::Cow<'static, str> {
    use crate::shell::Shell as _;
    let (shell, now) = (crate::platform::SystemShell, std::time::SystemTime::now());
    if full {
        rust_i18n::t!("settings.dates_full", example = shell.format_time(now))
    } else {
        rust_i18n::t!(
            "settings.dates_short",
            example = shell.format_time_short(now)
        )
    }
}

pub(crate) fn full_dates() -> bool {
    FULL_DATES.load(Ordering::Relaxed)
}

pub(crate) fn show_modified() -> bool {
    SHOW_MODIFIED.load(Ordering::Relaxed)
}

pub(crate) fn show_created() -> bool {
    SHOW_CREATED.load(Ordering::Relaxed)
}

pub(crate) fn show_type() -> bool {
    SHOW_TYPE.load(Ordering::Relaxed)
}

pub(crate) fn show_size() -> bool {
    SHOW_SIZE.load(Ordering::Relaxed)
}

/// Open on single click (on release; select with Ctrl/Shift click, marquee or keyboard).
pub(crate) fn single_click() -> bool {
    SINGLE_CLICK.load(Ordering::Relaxed)
}

/// Single-click mode selects the item the pointer rests on (#46).
pub(crate) fn point_to_select() -> bool {
    single_click() && POINT_TO_SELECT.load(Ordering::Relaxed)
}

/// Archives open as folders whatever program is set for their type (#2069).
pub(crate) fn archives_as_folders() -> bool {
    ARCHIVES_AS_FOLDERS.load(Ordering::Relaxed)
}

/// Modified column width: dragged value or default (full date-times are longer).
pub(crate) fn modified_width() -> Pixels {
    width(Col::Modified)
}

pub(crate) fn size_width() -> Pixels {
    width(Col::Size)
}

/// File age gradient saturation/lightness defaults (0-100): saturated like
/// OneCommander's age badges, not pastel. The Settings reset restores these,
/// and the version-5 settings migration moves maxed/washed saved values (and
/// the old 70/45 default pair) to them once.
pub(crate) const AGE_SATURATION_DEFAULT: u8 = 90;
pub(crate) const AGE_LIGHTNESS_DEFAULT: u8 = 55;

/// Colours Settings offers for a swatch (recent-files bar, file item colours);
/// clicking a swatch steps to the next.
pub(crate) const SWATCH_PALETTE: [u32; 12] = [
    0xe67e22, 0xd4ac0d, 0xa3b86b, 0x229954, 0x17a589, 0x2471a3, 0x7d3c98, 0xc0392b, 0xd81b60,
    0x00838f, 0x5d4037, 0x616a6b,
];

/// "#rrggbb" (or "rrggbb") as 0xrrggbb; `None` for anything else.
pub(crate) fn parse_hex_color(hex: &str) -> Option<u32> {
    let hex = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    (hex.len() == 6)
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

/// The Age column's words for an age in seconds, as OneCommander writes them:
/// "42'", "2 h 42'", "3 d", "17 d", "2 M", "1 y".
pub(crate) fn age_label(age_secs: u64) -> String {
    const MIN: u64 = 60;
    const HOUR: u64 = 3600;
    const DAY: u64 = 24 * HOUR;
    match age_secs {
        0..MIN => "now".to_owned(),
        _ if age_secs < HOUR => format!("{}'", age_secs / MIN),
        _ if age_secs < DAY => {
            let (h, m) = (age_secs / HOUR, (age_secs % HOUR) / MIN);
            if m == 0 {
                format!("{h} h")
            } else {
                format!("{h} h {m}'")
            }
        }
        _ if age_secs < 30 * DAY => format!("{} d", age_secs / DAY),
        _ if age_secs < 365 * DAY => format!("{} M", age_secs / (30 * DAY)),
        _ => format!("{} y", age_secs / (365 * DAY)),
    }
}

/// The Age column's badge for `modified`: its words and gradient colour, or
/// `None` without a modified time. The colour is `None` (plain text, no badge
/// background) while the File age "Color" checkbox is off; there is no other
/// age colour system. A time in the future reads as "now".
pub(crate) fn age_badge(
    modified: Option<std::time::SystemTime>,
    now: std::time::SystemTime,
) -> Option<(String, Option<u32>)> {
    let modified = modified?;
    let age = now.duration_since(modified).map_or(0, |d| d.as_secs());
    let color = AGE_GRADIENT
        .load(Ordering::Relaxed)
        .then(|| age_gradient_color(age));
    Some((age_label(age), color))
}

/// The File age gradient's hue stops, youngest first: (age in seconds, hue).
/// The badges interpolate between them on a log age scale and the Settings
/// gradient bar spreads the same stops evenly, so a badge at a stop age has
/// exactly the bar's colour at that stop (same HSL computation).
const AGE_GRADIENT_STOPS: [(f32, f32); 5] = [
    (3600.0, 0.0),
    (86400.0, 55.0),
    (604800.0, 130.0),
    (2592000.0, 205.0),
    (31536000.0, 275.0),
];

/// Gradient badge colour for an age: hue runs red (under an hour) through yellow
/// (a day), green (a week) and cyan/blue (a month) to purple (a year), interpolated
/// on a log age scale, at the saturation/lightness from Settings.
pub(crate) fn age_gradient_color(age_secs: u64) -> u32 {
    const STOPS: [(f32, f32); 5] = AGE_GRADIENT_STOPS;
    let age = (age_secs as f32).max(1.0);
    let hue = if age <= STOPS[0].0 {
        STOPS[0].1
    } else if age >= STOPS[4].0 {
        STOPS[4].1
    } else {
        let mut hue = STOPS[4].1;
        for pair in STOPS.windows(2) {
            if age <= pair[1].0 {
                let t = (age.ln() - pair[0].0.ln()) / (pair[1].0.ln() - pair[0].0.ln());
                hue = pair[0].1 + t * (pair[1].1 - pair[0].1);
                break;
            }
        }
        hue
    };
    let s = AGE_SATURATION.load(Ordering::Relaxed).min(100) as f32 / 100.0;
    let l = AGE_LIGHTNESS.load(Ordering::Relaxed).min(100) as f32 / 100.0;
    hsl_to_rgb(hue, s, l)
}

/// The Settings gradient bar's colour at `fraction` (0 = under an hour, 1 = a year
/// and over): the same hue stops as [`age_gradient_color`], spread evenly across the
/// bar as OneCommander draws it, at the given saturation/lightness (0-100) so the
/// bar follows the S and L sliders while they are dragged.
pub(crate) fn age_gradient_bar_color(fraction: f32, saturation: u8, lightness: u8) -> u32 {
    const HUES: [f32; 5] = [
        AGE_GRADIENT_STOPS[0].1,
        AGE_GRADIENT_STOPS[1].1,
        AGE_GRADIENT_STOPS[2].1,
        AGE_GRADIENT_STOPS[3].1,
        AGE_GRADIENT_STOPS[4].1,
    ];
    let at = fraction.clamp(0.0, 1.0) * (HUES.len() - 1) as f32;
    let ix = (at.floor() as usize).min(HUES.len() - 2);
    let hue = HUES[ix] + (HUES[ix + 1] - HUES[ix]) * (at - ix as f32);
    hsl_to_rgb(
        hue,
        f32::from(saturation.min(100)) / 100.0,
        f32::from(lightness.min(100)) / 100.0,
    )
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> u32 {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let byte = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    (byte(r) << 16) | (byte(g) << 8) | byte(b)
}

/// Whether sizes over 1 GB get the prominent colour.
pub(crate) fn big_size_color() -> bool {
    BIG_SIZE_COLOR.load(Ordering::Relaxed)
}

/// The chosen date/time formats as (date, time) codes, for cache keys.
pub(crate) fn date_time_formats() -> (u32, u32) {
    (
        DATE_FORMAT.load(Ordering::Relaxed),
        TIME_FORMAT.load(Ordering::Relaxed),
    )
}

/// A local date-time in the chosen formats, or `None` while both are "system"
/// (the caller then uses the system's own spelling). `parts` is
/// [year, month, day, hour, minute, second] local time.
pub(crate) fn format_date_time(parts: [u16; 6]) -> Option<String> {
    let (date_format, time_format) = date_time_formats();
    if date_format == 0 && time_format == 0 {
        return None;
    }
    let [y, mo, d, h, mi, sec] = parts;
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let date = match date_format {
        2 => format!("{mo:02}/{d:02}/{y}"),
        3 => format!("{y}-{mo:02}-{d:02}"),
        4 => format!(
            "{d:02} {} {y}",
            MONTHS.get(usize::from(mo).saturating_sub(1)).unwrap_or(&"")
        ),
        _ => format!("{d:02}/{mo:02}/{y}"),
    };
    let time = match time_format {
        2 => {
            let (hour12, suffix) = match h {
                0 => (12, "AM"),
                1..=11 => (h, "AM"),
                12 => (12, "PM"),
                _ => (h - 12, "PM"),
            };
            format!("{hour12:02}:{mi:02}:{sec:02} {suffix}")
        }
        _ => format!("{h:02}:{mi:02}:{sec:02}"),
    };
    Some(format!("{date} {time}"))
}

/// Keyboard-focused item display style (0 outline, 1 filled, 2 marching ants).
pub(crate) fn focus_style() -> u32 {
    FOCUS_STYLE.load(Ordering::Relaxed)
}

/// Custom file-item colours (selected, hover); `None` keeps the theme's.
pub(crate) fn item_colors() -> (Option<u32>, Option<u32>) {
    let get = |slot: &AtomicU32| match slot.load(Ordering::Relaxed) {
        0 => None,
        color => Some(color),
    };
    (get(&ITEM_SELECTED_COLOR), get(&ITEM_HOVER_COLOR))
}

/// Drive pane title display format (0-3, see Settings).
pub(crate) fn drive_title_format() -> u32 {
    DRIVE_TITLE_FORMAT.load(Ordering::Relaxed)
}

/// The name to show for a root/special folder: its display alias when set,
/// else `fallback` (the usual, translated name). Every surface that names a
/// root — sidebar, tab and window titles, breadcrumb, pane headers, menus —
/// goes through this, so renaming Home/Recycle Bin/Shelf works everywhere,
/// not only where a folder path happens to match.
pub(crate) fn root_name(id: &str, fallback: std::borrow::Cow<'_, str>) -> String {
    match ROOT_ALIASES.read().ok().and_then(|a| a.clone()) {
        Some(aliases) => root_name_from(&aliases, id, &fallback),
        None => fallback.into_owned(),
    }
}

/// [`root_name`] against an explicit alias map (the testable core).
fn root_name_from(
    aliases: &std::collections::BTreeMap<String, String>,
    id: &str,
    fallback: &str,
) -> String {
    aliases
        .get(id)
        .filter(|alias| !alias.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| fallback.to_owned())
}

/// The display alias for a root/special folder id or place path key, if set.
pub(crate) fn root_alias(id: &str) -> Option<String> {
    ROOT_ALIASES
        .read()
        .ok()?
        .as_ref()?
        .get(id)
        .filter(|alias| !alias.trim().is_empty())
        .cloned()
}

/// The recent-files bar colour for `modified`, when "Mark recent files" is on and the
/// file was modified within the current and last week (the last 14 days).
pub(crate) fn recent_marker(
    modified: Option<std::time::SystemTime>,
    now: std::time::SystemTime,
) -> Option<u32> {
    if !MARK_RECENT.load(Ordering::Relaxed) {
        return None;
    }
    let age = now.duration_since(modified?).map_or(0, |d| d.as_secs());
    (age < 14 * 24 * 3600).then(|| match RECENT_COLOR.load(Ordering::Relaxed) {
        0 => 0xe53935,
        color => color,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All six root aliases resolve, including the page roots (Home, Recycle
    /// Bin, Shelf) that have no folder path to match on.
    #[test]
    fn every_root_alias_resolves() {
        let aliases: std::collections::BTreeMap<String, String> = [
            ("this_pc", "My Computer"),
            ("home", "Start"),
            ("favorites", "Pins"),
            ("network", "LAN"),
            ("recycle_bin", "Trash"),
            ("shelf", "Tray"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        for (id, want) in [
            ("this_pc", "My Computer"),
            ("home", "Start"),
            ("favorites", "Pins"),
            ("network", "LAN"),
            ("recycle_bin", "Trash"),
            ("shelf", "Tray"),
        ] {
            assert_eq!(root_name_from(&aliases, id, "Usual"), want, "{id}");
        }
        assert_eq!(
            root_name_from(&aliases, "documents", "Documents"),
            "Documents"
        );
        let blank = [("home".to_owned(), "  ".to_owned())].into_iter().collect();
        assert_eq!(root_name_from(&blank, "home", "Home"), "Home");
    }

    #[test]
    fn age_labels() {
        assert_eq!(age_label(30), "now");
        assert_eq!(age_label(42 * 60), "42'");
        assert_eq!(age_label(2 * 3600 + 42 * 60), "2 h 42'");
        assert_eq!(age_label(6 * 3600 + 3 * 60), "6 h 3'");
        assert_eq!(age_label(3 * 86400), "3 d");
        assert_eq!(age_label(17 * 86400), "17 d");
        assert_eq!(age_label(60 * 86400), "2 M");
        assert_eq!(age_label(400 * 86400), "1 y");
        assert_eq!(parse_hex_color("#e67e22"), Some(0xe67e22));
        assert_eq!(parse_hex_color("nope"), None);
    }

    /// The badge colour and the Settings gradient bar are one computation: at
    /// each stop age the badge has the bar's colour at that stop, at the
    /// default S/L and at other S/L alike.
    #[test]
    fn age_badges_match_the_gradient_bar_at_the_stops() {
        AGE_SATURATION.store(u32::from(AGE_SATURATION_DEFAULT), Ordering::Relaxed);
        AGE_LIGHTNESS.store(u32::from(AGE_LIGHTNESS_DEFAULT), Ordering::Relaxed);
        for (ix, &(age, _)) in AGE_GRADIENT_STOPS.iter().enumerate() {
            assert_eq!(
                age_gradient_color(age as u64),
                age_gradient_bar_color(
                    ix as f32 / (AGE_GRADIENT_STOPS.len() - 1) as f32,
                    AGE_SATURATION_DEFAULT,
                    AGE_LIGHTNESS_DEFAULT,
                ),
                "stop {ix}"
            );
        }
        // Saturated, not pastel: the youngest stop is a strong red.
        let red = age_gradient_color(60);
        let (r, g, b) = (red >> 16, (red >> 8) & 0xff, red & 0xff);
        assert!(r > 220 && g < 80 && b < 80, "#{red:06x}");
    }

    fn keys(cols: &[&str]) -> Vec<String> {
        cols.iter().map(|&k| k.to_owned()).collect()
    }

    /// Saved orders load as saved; unknown keys, Name and repeats are dropped, and columns the file
    /// doesn't know yet appear at their default place.
    #[test]
    fn column_order_loads_leniently() {
        assert_eq!(parse_order(&[]), Col::MOVABLE);
        let order = parse_order(&keys(&[
            "size", "type", "name", "hologram", "type", "modified",
        ]));
        assert_eq!(
            order,
            [
                Col::Size,
                Col::Type,
                Col::Extension,
                Col::Attributes,
                Col::LinkTarget,
                Col::Dimensions,
                Col::Length,
                Col::Tags,
                Col::Bitrate,
                Col::Modified,
                Col::Age,
                Col::Created,
            ]
        );
        let all = order_keys(&order);
        assert_eq!(parse_order(&all), order, "round trip");
    }

    /// Dragging right lands after the target, dragging left before it, onto Name goes first.
    #[test]
    fn reordering_moves_one_column() {
        let start = Col::MOVABLE;
        let right = reordered(start, Col::Modified, Col::Type);
        assert_eq!(&right[..3], &[Col::Created, Col::Type, Col::Modified]);
        let left = reordered(start, Col::Size, Col::Created);
        assert_eq!(&left[..3], &[Col::Modified, Col::Size, Col::Created]);
        let first = reordered(start, Col::LinkTarget, Col::Name);
        assert_eq!(first[0], Col::LinkTarget);
        assert_eq!(reordered(start, Col::Type, Col::Type), start);
    }

    /// A column put at a place takes it, the others keep their order; past the end is the last
    /// place (#2229).
    #[test]
    fn a_column_is_placed() {
        let start = Col::MOVABLE;
        let first = placed(start, Col::Size, 0);
        assert_eq!(&first[..3], &[Col::Size, Col::Modified, Col::Created]);
        let second = placed(start, Col::Modified, 1);
        assert_eq!(&second[..3], &[Col::Created, Col::Modified, Col::Type]);
        let last = placed(start, Col::Modified, start.len() + 4);
        assert_eq!(last[start.len() - 1], Col::Modified);
        assert_eq!(placed(start, Col::Type, 2), start, "where it is");
    }
}
