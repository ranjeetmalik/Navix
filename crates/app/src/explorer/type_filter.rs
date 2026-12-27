//! OneCommander-style type-to-filter: typing in the file list narrows it live to
//! the items whose name contains the typed text (NAVIX: or whose tag,
//! colour label or note does), instead of File Explorer's
//! type-ahead jump (`selection.rs` keeps the keys; Settings › Browsing ›
//! Type to filter turns it off and the jump comes back).
//!
//! The state lives on the tab (`Explorer`), so each pane and tab filters on its
//! own. It is a plain substring match on the name as shown, case-insensitive,
//! applied in `Explorer::view` over the folder's entries, so the rows, arrows,
//! Enter, Delete, Ctrl+A and every other command only ever see the matches.
//! Backspace widens it, Esc (or the indicator's ×) clears it, and navigating
//! to another folder or page drops it (`reset_filter`, `enter_page`). It never
//! stacks with the search box's filter or a subfolder search: typing starts it
//! only while neither is on, and starting either drops it.
//!
//! Space is Quick Look while no filter is being typed; once one is, Space is a
//! letter of it, since names contain spaces (`space_preview_action` lets the
//! key through to the list then). Ctrl/Alt/Win combinations, F-keys, arrows,
//! Delete and the rest keep their commands: only unmodified typed text, and
//! Backspace/Esc while a filter is active, are taken here.

use std::cell::RefCell;
use std::sync::Arc;

use arke_core::{Entry, Gen};
use gpui::{
    AnyElement, App, ClickEvent, Context, ScrollStrategy, SharedString, div, prelude::*, svg,
};
use rust_i18n::t;

use super::Explorer;
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::theme;

/// The typed text and the matches it last made. The matches are cached against
/// the listing they came from (its generation and version, which change with
/// the entries), because `view` is asked for them several times a frame.
#[derive(Default)]
pub(super) struct TypeFilter {
    text: String,
    cache: RefCell<Option<Cached>>,
}

struct Cached {
    generation: Gen,
    version: u64,
    text: String,
    /// The tags revision the matches were made against: tagging an item
    /// re-runs an active filter.
    tags_revision: u64,
    entries: Arc<Vec<Entry>>,
}

impl TypeFilter {
    pub(super) fn is_active(&self) -> bool {
        !self.text.is_empty()
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    fn clear(&mut self) {
        self.text.clear();
        *self.cache.borrow_mut() = None;
    }

    /// The entries of the listing (`generation`, `version`) whose shown
    /// name contains the typed text — or whose NAVIX tag, colour label or
    /// note does (`tags`, looked up by path for this folder's entries
    /// only) — in the listing's order.
    fn filtered(
        &self,
        generation: Gen,
        version: u64,
        dir: &std::path::Path,
        tags: &crate::navix_tags::Snapshot,
        tags_revision: u64,
        entries: &[Entry],
    ) -> Arc<Vec<Entry>> {
        if let Some(cached) = self.cache.borrow().as_ref()
            && cached.generation == generation
            && cached.version == version
            && cached.text == self.text
            && cached.tags_revision == tags_revision
        {
            return Arc::clone(&cached.entries);
        }
        let needle = self.text.to_lowercase();
        let found: Arc<Vec<Entry>> = Arc::new(
            entries
                .iter()
                .filter(|entry| {
                    entry.shown_key().contains(needle.as_str())
                        || crate::navix_tags::entry_of(tags, &dir.join(&*entry.name))
                            .is_some_and(|tag| tag.matches(&needle))
                })
                .cloned()
                .collect(),
        );
        *self.cache.borrow_mut() = Some(Cached {
            generation,
            version,
            text: self.text.clone(),
            tags_revision,
            entries: Arc::clone(&found),
        });
        found
    }
}

impl Explorer {
    /// Whether typing filters the list (Settings › Browsing › Type to filter).
    pub(super) fn type_to_filter_on(&self, cx: &App) -> bool {
        crate::settings::SettingsStore::try_global(cx)
            .is_none_or(|s| {
                let settings = &s.read(cx).settings;
                settings.type_to_filter && settings.feature("type_to_filter")
            })
    }

    pub(super) fn type_filter_active(&self) -> bool {
        self.type_filter.is_active()
    }

    /// The matches of the typed text over the folder's entries; `None` while no
    /// filter is being typed or no folder is listed. The Details tree is left
    /// aside while filtering, as the search box's filter leaves it.
    pub(super) fn type_filtered(&self) -> Option<Arc<Vec<Entry>>> {
        if !self.type_filter.is_active() {
            return None;
        }
        let model = self.model.as_ref()?;
        Some(self.type_filter.filtered(
            model.generation,
            model.version,
            &model.path,
            &self.tags_snapshot,
            self.tags_revision,
            &model.entries,
        ))
    }

    /// Typed text (`selection.rs`, `list_ime.rs`) goes into the filter. False
    /// when it doesn't: the setting is off and no filter is under way, a page
    /// (Home, Recycle Bin) covers the pane, the search box's filter or a
    /// subfolder search owns the list, or a rename or dialog owns the keys.
    /// A filter already under way keeps taking text even if the setting was
    /// turned off meanwhile, so it can always be finished or cleared.
    pub(super) fn type_filter_input(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if self.model.is_none()
            || self.page.is_some()
            || self.search.mode
            || self.is_filtering()
            || self.renaming.is_some()
            || self.context_menu.open.is_some()
            || self.confirm_dialog.is_open()
            // NAVIX: typing behind Quick Look or the image-tools dialog
            // must not start a filter there (K/F are Quick Look's keys, and
            // Space must stay its close key, not a filter letter).
            || self.quick_look.open
            || self.image_tools.is_some()
            || self.bulk_rename.is_some()
            || self.tags_edit.is_some()
            || (!self.type_filter.is_active() && !self.type_to_filter_on(cx))
        {
            return false;
        }
        self.type_filter.text.push_str(text);
        self.type_filter_changed(cx);
        true
    }

    /// Backspace while a filter is active: one character back, widening the
    /// matches; the last one clears the filter and the full list returns.
    /// False with no filter, where Backspace keeps its command (Go up).
    pub(super) fn type_filter_backspace(&mut self, cx: &mut Context<Self>) -> bool {
        if self.type_filter.text.pop().is_none() {
            return false;
        }
        if self.type_filter.is_active() {
            self.type_filter_changed(cx);
        } else {
            self.type_filter_cleared(cx);
        }
        true
    }

    /// Esc or the indicator's ×: the full list returns, the cursor staying on
    /// the item it was on. False with no filter to clear.
    pub(super) fn clear_type_filter(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.type_filter.is_active() {
            return false;
        }
        self.type_filter.clear();
        self.type_filter_cleared(cx);
        true
    }

    /// Drops the filter without touching the selection or repainting: the
    /// caller is navigating, opening a page or starting a search, and does
    /// both itself.
    pub(super) fn drop_type_filter(&mut self) {
        self.type_filter.clear();
    }

    /// The typed text changed: items it now hides leave the selection, and the
    /// cursor stays on its item while that still matches, else lands on the
    /// first match so Enter and the arrows have somewhere to start.
    fn type_filter_changed(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.view() else {
            cx.notify();
            return;
        };
        self.selection.retain_visible(&view);
        self.resolve_cursor();
        match self.cursor {
            Some(ix) => self.scroll_to_index(ix, ScrollStrategy::Nearest),
            None if !view.is_empty() => {
                self.scroll_to_top();
                self.select_index(0, cx);
            }
            None => {}
        }
        cx.notify();
    }

    /// The filter is gone: the cursor is found again in the full list and
    /// brought into view.
    fn type_filter_cleared(&mut self, cx: &mut Context<Self>) {
        self.resolve_cursor();
        if let Some(ix) = self.cursor {
            self.scroll_to_index(ix, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// The indicator over the list's bottom left while a filter is being
    /// typed: the text, how many of the folder's items match, and a × that
    /// clears it. Drawn in the pane the filter belongs to, active or not, so
    /// a filtered pane never looks like a folder with items missing.
    pub(super) fn render_type_filter(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.type_filter.is_active() || self.page.is_some() || self.search.mode {
            return None;
        }
        let model = self.model.as_ref()?;
        let shown = self.view().map_or(0, |view| view.len());
        let label = t!(
            "list.type_filter",
            text = self.type_filter.text(),
            shown = arke_core::format::format_count(shown),
            total = arke_core::format::format_count(model.entries.len())
        )
        .into_owned();
        Some(
            div()
                .id("type-filter")
                .debug_selector(|| "type-filter".to_owned())
                .a11y(gpui::Role::Status, label.clone())
                .absolute()
                .left(theme::list_inset())
                .bottom(theme::s_12())
                .max_w(gpui::relative(0.92))
                .flex()
                .items_center()
                .gap(theme::s_8())
                .pl(theme::s_12())
                .pr(theme::s_4())
                .py(theme::s_4())
                .rounded(theme::s_16())
                .bg(theme::overlay())
                .border_1()
                .border_color(theme::signal_line())
                .shadow(theme::elev_tooltip())
                .text_size(theme::fs_12())
                .text_color(theme::text())
                .child(
                    svg()
                        .path(Icon::Search.path())
                        .size(theme::icon())
                        .flex_none()
                        .text_color(theme::signal()),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .whitespace_nowrap()
                        .child(SharedString::from(label)),
                )
                .child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(theme::text_muted())
                        .child(t!("list.type_filter_hint")),
                )
                .child(
                    crate::components::IconButton::new(
                        "type-filter-clear",
                        Icon::Close,
                        t!("a11y.clear_filter"),
                    )
                    .size(crate::components::IconButtonSize::Small)
                    .into_div()
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| {
                            this.clear_type_filter(cx);
                            window.focus(&this.list_focus, cx);
                        },
                    )),
                )
                .into_any_element(),
        )
    }
}
