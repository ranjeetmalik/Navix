// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Dual pane: splitting a tab and merging two, the panes' layout, and drawing the area under the
//! title row with the divider between the panes and their shared preview.

use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui::{
    AnyElement, Context, Entity, MouseDownEvent, MouseMoveEvent, Window, div, prelude::*, px,
};
use rust_i18n::t;

use super::sides::Spot;
use super::{DraggedTab, Tab, Workspace};
use crate::explorer::{Explorer, PaneInfo};
use crate::splitter::{DragEnd, Splitter};
use crate::theme;

/// Minimum width of each side in dual pane.
fn pane_min() -> gpui::Pixels {
    crate::theme::scaled_px(420.)
}

/// The line under a pane's tab strip: the accent colour for the pane with the
/// keyboard, a muted line for the other. Three segments -- a fade in from
/// transparent, a solid middle, a fade back out -- with fully rounded outer
/// ends, inset to the strip's padding so it stays inside its own pane. The
/// gradient endpoints meet the solid middle at exactly its colour, so there
/// is no visible seam; on a narrow pane the fades shrink first.
fn pane_accent_line(pane_active: bool) -> AnyElement {
    let solid: gpui::Hsla = if pane_active {
        theme::signal()
    } else {
        theme::line()
    }
    .into();
    let clear = gpui::Hsla { a: 0., ..solid };
    let fade = crate::theme::scaled_px(64.);
    div()
        .mx(theme::s_8())
        .h(crate::theme::scaled_px(3.))
        .flex()
        .min_w_0()
        .child(
            div()
                .w(fade)
                .min_w_0()
                .h_full()
                .rounded_l(theme::R_FULL)
                .bg(gpui::linear_gradient(
                    90.,
                    gpui::linear_color_stop(clear, 0.),
                    gpui::linear_color_stop(solid, 1.),
                )),
        )
        .child(div().flex_1().min_w_0().h_full().bg(solid))
        .child(
            div()
                .w(fade)
                .min_w_0()
                .h_full()
                .rounded_r(theme::R_FULL)
                .bg(gpui::linear_gradient(
                    90.,
                    gpui::linear_color_stop(solid, 0.),
                    gpui::linear_color_stop(clear, 1.),
                )),
        )
        .into_any_element()
}

/// A split tab put together by dragging a tab onto another (`merge_tabs`): what the dragged tab
/// had of its own, so closing the split gives both tabs back (#1300).
pub(super) struct Merged {
    /// The dragged tab's id and its side.
    id: u64,
    side: gpui::EntityId,
    pinned: bool,
    name: Option<String>,
    /// The split tab took its pin from the dragged tab.
    carried: bool,
}

impl Merged {
    /// What `tab`, about to become the right side of a split tab, has of its own.
    pub(super) fn of(tab: &Tab, carried: bool) -> Self {
        Self {
            id: tab.id,
            side: tab.view().entity_id(),
            pinned: tab.pinned,
            name: tab.name.clone(),
            carried,
        }
    }

    /// The side (its view) that was a tab of its own.
    pub(super) const fn side(&self) -> gpui::EntityId {
        self.side
    }

    /// Makes `tab`, that side alone, the tab it was. Returns whether the other side had its pin
    /// from it, and loses it now.
    pub(super) fn give_back(self, tab: &mut Tab) -> bool {
        tab.id = self.id;
        tab.pinned = self.pinned;
        tab.name = self.name;
        self.carried
    }

    /// The split tab was pinned or unpinned since: that is the choice for the tab left after
    /// closing the split, and the dragged tab comes back without a pin.
    pub(super) fn repinned(&mut self) {
        self.pinned = false;
        self.name = None;
        self.carried = false;
    }
}

/// A tab dragged within/between the per-pane tab strips (persistent dual pane).
#[derive(Clone)]
struct DraggedPaneTab {
    id: u64,
    title: gpui::SharedString,
}

impl gpui::Render for DraggedPaneTab {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl gpui::IntoElement {
        div()
            .px(theme::s_8())
            .py(theme::s_4())
            .rounded(theme::r_paper())
            .bg(theme::overlay())
            .shadow(theme::elev_float())
            .text_color(theme::text())
            .child(self.title.clone())
    }
}

impl Workspace {
    /// Persistent dual pane is on and both sides can be shown: the independent
    /// per-side tab sets are in effect.

    /// Indices of the tabs belonging to `side`, in strip order.
    pub(crate) fn side_tabs(&self, side: usize) -> Vec<usize> {
        self.tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.side == side)
            .map(|(ix, _)| ix)
            .collect()
    }

    /// Index of the tab shown in `side` (its active tab), if that side has any tab.
    pub(crate) fn displayed(&self, side: usize) -> Option<usize> {
        if let Some(id) = self.side_active[side.min(1)]
            && let Some(ix) = self.tabs.iter().position(|t| t.id == id && t.side == side)
        {
            return Some(ix);
        }
        self.tabs.iter().position(|t| t.side == side)
    }

    /// The two tabs on show in persistent dual pane, left then right.
    pub(crate) fn displayed_pair(&self) -> (Option<usize>, Option<usize>) {
        (self.displayed(0), self.displayed(1))
    }

    /// Records tab `ix` as the one shown in its side (without moving the keyboard).
    pub(super) fn note_displayed(&mut self, ix: usize) {
        if let Some(tab) = self.tabs.get(ix) {
            self.side_active[tab.side.min(1)] = Some(tab.id);
        }
    }

    /// A fresh tab in `side` at `at`, opened where that pane is set to open
    /// (`Settings::pane_start_location`), or at `force` when given (closing a
    /// side's last tab with "Open Home" forces the Home page). Home means
    /// the Home page over the user folder, never the profile folder alone.
    /// The keyboard stays where it was; returns the new tab's index.
    pub(super) fn open_fresh_tab_in_side(
        &mut self,
        side: usize,
        at: usize,
        force: Option<crate::settings::StartLocation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        use crate::settings::{SettingsStore, StartLocation};
        let (location, last) = {
            let store = SettingsStore::global(cx).read(cx);
            (
                force.unwrap_or_else(|| store.settings.pane_start_location(side)),
                store.last_session_folder.clone(),
            )
        };
        let path = match location {
            StartLocation::LastFolder => last.unwrap_or_else(super::home),
            _ => super::home(),
        };
        self.next_tab_side = Some(side);
        let ix = self.insert_tab(path, at, false, window, cx);
        self.note_displayed(ix);
        if location == StartLocation::HomePage {
            let was_active = self.active;
            self.active = ix;
            self.active_side = side.min(1);
            self.open_home_fresh(false, true, window, cx);
            self.active = was_active;
            if let Some(tab) = self.tabs.get(was_active) {
                self.active_side = tab.side.min(1);
            }
            self.focus_active(window, cx);
        }
        ix
    }

    /// Makes persistent dual pane's invariants hold: no legacy split tabs (each becomes
    /// a left tab and a right tab), each side has at least one tab, each side's shown
    /// tab exists, and `active` is a tab of the side with the keyboard. Cheap when
    /// everything already holds, so callers may run it on settings changes.
    pub(crate) fn ensure_dual(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dual_on = Self::persistent_dual_pane(cx);
        if !self.dual_on {
            return;
        }
        // Explode legacy split tabs into one tab per side.
        let mut ix = 0;
        while ix < self.tabs.len() {
            if self.tabs[ix].is_split() {
                let tab = &mut self.tabs[ix];
                let right_pane = tab.panes.remove(1);
                tab.active_pane = 0;
                tab.side = 0;
                let (ratio, synced) = (tab.pair.ratio, tab.pair.synced);
                let compare = tab.pair.compare.take();
                tab.pair.synced = false;
                tab.merged = None;
                let mut right = Tab::new(right_pane);
                right.side = 1;
                // The right side of a pinned split was free to go anywhere; it
                // becomes an ordinary right tab. The left keeps the pin.
                self.dual_ratio = ratio;
                self.dual_synced = synced;
                if compare.is_some() {
                    self.dual_compare = compare;
                }
                let right_id = right.id;
                self.tabs.insert(ix + 1, right);
                if self.side_active[1].is_none() {
                    self.side_active[1] = Some(right_id);
                }
            }
            ix += 1;
        }
        // Each side needs a tab; a missing side opens where that pane is set
        // to open (Settings › Left/Right pane opens to; by default the same
        // as a new window, so Home in both panes, not the user profile).
        for side in 0..2 {
            if self.displayed(side).is_none() {
                let at = self.tabs.len();
                self.open_fresh_tab_in_side(side, at, None, window, cx);
            }
        }
        // Shown tabs must exist and belong to their side.
        for side in 0..2 {
            let shown = self.displayed(side);
            self.side_active[side] = shown.map(|ix| self.tabs[ix].id);
        }
        // The keyboard stays on a shown tab of the active side.
        let active_side = self.tabs.get(self.active).map_or(0, |t| t.side.min(1));
        self.active_side = active_side;
        if self.displayed(active_side) != Some(self.active)
            && let Some(shown) = self.displayed(active_side)
        {
            // Only retarget when `active` isn't shown in its own side at all
            // (e.g. it was closed); a background tab of the active side keeps
            // `active` only while it is the shown one, so this is that fix.
            if self.side_active[active_side] != self.tabs.get(self.active).map(|t| t.id) {
                self.active = shown;
            }
        }
        self.repair_active();
    }

    /// Moves tab `ix` to the other side (dragging it onto the other pane's strip,
    /// or the keyboard command), showing it there and giving it the keyboard.
    /// The side it leaves keeps showing its next tab, or a fresh Home tab when it
    /// was that side's last.
    pub(crate) fn move_tab_to_side(
        &mut self,
        ix: usize,
        side: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let side = side.min(1);
        let Some(tab) = self.tabs.get(ix) else { return };
        if tab.side == side || tab.is_split() {
            return;
        }
        let from = tab.side;
        let was_shown = self.displayed(from) == Some(ix);
        self.tabs[ix].side = side;
        self.note_displayed(ix);
        if was_shown {
            // The side left behind shows its next tab; ensure_dual adds a Home
            // tab if none is left.
            self.side_active[from] = self.tabs.iter().find(|t| t.side == from).map(|t| t.id);
        }
        self.active_side = side;
        self.active = ix;
        self.ensure_dual(window, cx);
        // ensure_dual may have inserted a Home tab before `ix`; refind it.
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.side == side && self.side_active[side] == Some(t.id))
        {
            self.active = ix;
        }
        self.focus_active(window, cx);
        cx.notify();
    }
}

impl Workspace {
    /// Opens `path` beside tab `tab_ix`, on the right, as the side in use: a second pane of the
    /// tab with the tabs in the sidebar, a side of the window with a tab of its own with the
    /// tabs on top (`sides.rs`).
    pub(crate) fn split(
        &mut self,
        tab_ix: usize,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if Self::horizontal_tabs(cx) {
            self.open_sides(tab_ix, path, window, cx);
        } else {
            self.split_tab(tab_ix, path, window, cx);
        }
    }

    /// Splits a tab into two panes, opening `path` on the right as the active side. In a pinned
    /// tab that side isn't pinned: it opens on the tab's own folder, so kept there it could never
    /// show another one (#1366).
    pub(super) fn split_tab(
        &mut self,
        tab_ix: usize,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Persistent dual pane: "split" opens `path` as a new tab in the right
        // pane (the left pane and its tabs stay as they are).
        if Self::persistent_dual_pane(cx) {
            self.open_tab_in_side(1, path, window, cx);
            return;
        }
        if self.tabs.get(tab_ix).is_none_or(Tab::is_split) {
            return;
        }
        let mut pane = self.make_pane(path, None, Instant::now(), window, cx);
        self.slide_in(pane.view.entity_id());
        let tab = &mut self.tabs[tab_ix];
        tab.hold_all();
        pane.free = tab.pinned;
        tab.panes.push(pane);
        tab.active_pane = 1;
        tab.pair = super::sides::Pair::default();
        self.active = tab_ix;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Unsplits, keeping `keep` and closing the other side, as closing a tab does: Ctrl+Shift+T
    /// brings it back as a tab of its own. Splitting and unsplitting over and over doesn't pile
    /// up tabs (#796). A split put together from two tabs comes apart into them instead (#1300).
    /// The window's two sides become one with the tabs of both, tab `tab_ix` staying in front.
    pub(super) fn unsplit(
        &mut self,
        tab_ix: usize,
        keep: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Persistent dual pane stays split; turn it off in Settings to unsplit.
        if Self::persistent_dual_pane(cx) {
            return;
        }
        let Some(tab) = self.tabs.get(tab_ix).filter(|t| t.is_split()) else {
            return;
        };
        if !tab.is_split() {
            self.close_sides(usize::from(tab.right), window, cx);
            return;
        }
        if tab.merged.is_some() {
            self.take_apart(tab_ix, keep, window, cx);
            return;
        }
        self.close_pane(tab_ix, 1 - keep.min(1), window, cx);
    }

    /// The split button and its command, at the pane `spot`: a second folder beside it (the same
    /// one, Home in a tab without a folder), or back to one with that pane staying.
    pub(super) fn toggle_split(&mut self, spot: Spot, window: &mut Window, cx: &mut Context<Self>) {
        if Self::persistent_dual_pane(cx) {
            // Already dual: the toggle moves the keyboard to the other pane.
            if let Some(other) = self.displayed(1 - self.active_side.min(1)) {
                self.activate(other, window, cx);
            }
            return;
        }
        if self.beside(spot).is_some() {
            self.unsplit(spot.tab, spot.pane, window, cx);
            return;
        }
        let path = self
            .view_at(spot)
            .read(cx)
            .display_path()
            .map_or_else(super::home, Path::to_path_buf);
        self.split(spot.tab, path, window, cx);
    }

    /// The split button's command, for the pane in use. A page over the whole width has no button
    /// and nothing to split.
    pub(super) fn toggle_split_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.page_shown() || self.home_open() {
            self.toggle_split(self.spot_in_use(), window, cx);
        }
    }

    /// The other pane goes to the folder of the one in use, which stays in use; with one pane,
    /// it opens beside it.
    pub(super) fn same_folder_beside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page_shown() {
            return;
        }
        let here = self.active_view().clone();
        let folder = here.read(cx).display_path().map(Path::to_path_buf);
        let Some(folder) = folder else {
            return;
        };
        let spot = self.spot_in_use();
        self.open_in_split(spot.tab, spot.pane, folder, window, cx);
        if let Some((tab, pane)) = self.locate(&here) {
            self.activate_pane(tab, pane, window, cx);
        }
    }

    /// Splits tab `tab_ix`, put together from two tabs (`merge_tabs`), into them again: the side
    /// that came from the dragged tab is that tab once more, right after this one, with its id,
    /// pin and name. Side `keep` is the one shown after.
    fn take_apart(
        &mut self,
        tab_ix: usize,
        keep: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = self.tabs.remove(tab_ix);
        let shown = tab.panes[keep.min(1)].view.entity_id();
        let (left, right, pair) = tab.part();
        if let Some(compare) = pair.compare {
            compare.end(cx);
        }
        // A new tab takes its share again.
        self.release_tab_widths();
        self.tabs.splice(tab_ix..tab_ix, [left, right]);
        self.sort_tabs();
        self.active = self
            .tabs
            .iter()
            .position(|t| t.panes.iter().any(|p| p.view.entity_id() == shown))
            .unwrap_or(0);
        self.sync_locks(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Drops tab `from` on the right half of the content area: merges it with tab `into` as a split, `from` on the right.
    /// A pinned `from` keeps its pin: the merged tab is pinned too, in the place `from` had, so
    /// closing a side later doesn't leave the pinned folder behind as an ordinary tab (#1300).
    pub(crate) fn merge_tabs(
        &mut self,
        from: usize,
        into: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from == into
            || from >= self.tabs.len()
            || into >= self.tabs.len()
            || self.tabs[from].is_split()
            || self.tabs[into].is_split()
        {
            return;
        }
        // Persistent dual pane: dropping a tab on the other half moves it to
        // the right pane as its shown tab; `into` stays shown on the left.
        if Self::persistent_dual_pane(cx) {
            self.note_displayed(into);
            self.move_tab_to_side(from, 1, window, cx);
            return;
        }
        let moved = self.tabs.remove(from);
        let mut into = if from < into { into - 1 } else { into };
        let carries_pin = moved.pinned && !self.tabs[into].pinned;
        let mut tab = self
            .tabs
            .remove(into)
            .join(moved, super::sides::Pair::default());
        tab.hold_all();
        tab.active_pane = 1;
        if carries_pin {
            // Back among the pinned tabs, where `from` was (they are always a prefix).
            into = from.min(self.tabs.iter().filter(|t| t.pinned).count());
        }
        self.tabs.insert(into, tab);
        self.sync_locks(cx);
        self.active = into;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Before paint, gives each pane its layout info (split, active, the other side's folder).
    pub(super) fn sync_panes(&mut self, cx: &mut Context<Self>) {
        self.dual_on = Self::persistent_dual_pane(cx);
        if self.dual_on {
            self.sync_dual_panes(cx);
            return;
        }
        let shown = self.shown();
        let beside = shown.is_two();
        let split = self.drawn().is_two();
        let in_use = shown.active();
        let views: Vec<Entity<Explorer>> = shown
            .spots()
            .map(|spot| self.view_at(spot).clone())
            .collect();
        // A side showing Home (#1031), or another page, has no folder in sight to preview or to
        // send items to.
        let covered = |i: usize| {
            views
                .get(i)
                .is_some_and(|view| self.page_icon(view.entity_id()).is_some())
        };
        let ratio = self.drawn_ratio();
        let syncable = self.pair_syncable();
        let pair = self.pair();
        let (synced, comparing) = (
            syncable && pair.is_some_and(|p| p.synced),
            pair.is_some_and(|p| p.compare.is_some()),
        );
        // Split view shows one preview for the tab, at its right end, following the active side.
        // A side in the column view previews in its own last column instead, so none is drawn
        // then: it would only say so, in a panel taking room from the columns (#806).
        let active = self.active_view().read(cx);
        let shared =
            if split && !covered(in_use) && active.preview_wanted() && !active.columns_active()
            {
                let mins = [0, 1].map(|i| views[i].read(cx).bare_list_width());
                let wants = [0, 1].map(|i| views[i].read(cx).comfy_list_width());
                crate::explorer::shared_preview(
                    self.last_viewport_width,
                    self.panes_width_hint(),
                    ratio,
                    mins,
                    wants,
                    crate::prefs::preview_width(),
                    crate::prefs::preview_room(),
                )
            } else {
                None
            };
        let reserve = shared.map_or(px(0.), crate::explorer::SharedPreview::reserve);
        let paths: Vec<Option<PathBuf>> = views
            .iter()
            .map(|view| view.read(cx).current_path().map(Path::to_path_buf))
            .collect();
        let last = views.len() - 1;
        for (i, view) in views.iter().enumerate() {
            let info = PaneInfo {
                split,
                beside,
                active: i == in_use,
                side: i.min(1),
                peer: if beside && !covered(1 - i.min(1)) {
                    paths[1 - i.min(1)].clone()
                } else {
                    None
                },
                synced,
                syncable,
                comparing,
                pair_toggles: beside && i == if split { last } else { in_use },
                share: match (split, i) {
                    (false, _) => 1.,
                    (true, 0) => ratio,
                    (true, _) => 1. - ratio,
                },
                reserve,
                trailing: shared.is_some() && i == last,
                preview_host: shared.filter(|_| i == in_use),
            };
            view.update(cx, |e, cx| e.set_pane_info(info, cx));
        }
        self.shared_preview = shared;
        self.note_panes_drawn(cx);
    }


    /// The left pane's share of the width: the divider's place, but with room for both panes in
    /// a window that got narrower since.
    pub(super) fn drawn_ratio(&self) -> f32 {
        let ratio = self.pair().map_or(0.5, |pair| pair.ratio);
        let least = (super::sides::side_min() / self.panes_width_hint()).clamp(0., 0.5);
        ratio.clamp(least, 1. - least)
    }

    /// How far from the content's left edge the two panes meet: the ratio applies to what the
    /// shared preview leaves.
    pub(super) fn divider_at(&self) -> gpui::Pixels {
        let reserve = self
            .shared_preview
            .map_or(px(0.), crate::explorer::SharedPreview::reserve);
        (self.panes_width_hint() - reserve) * self.drawn_ratio()
    }

    /// Tells the panes that came to the front since the last frame, and the ones now behind
    /// another tab, so what those keep up to date waits until they are back. One that went to
    /// another window hears from that one.
    fn note_panes_drawn(&mut self, cx: &mut Context<Self>) {
        let drawn = self.drawn();
        let same = drawn.spots().count() == self.panes_drawn.len()
            && drawn
                .spots()
                .zip(&self.panes_drawn)
                .all(|(spot, drawn)| self.view_at(spot).entity_id() == drawn.entity_id());
        if same {
            return;
        }
        let now: Vec<Entity<Explorer>> = drawn
            .spots()
            .map(|spot| self.view_at(spot).clone())
            .collect();
        let before = std::mem::replace(
            &mut self.panes_drawn,
            now.iter().map(Entity::downgrade).collect(),
        );
        for view in before.iter().filter_map(gpui::WeakEntity::upgrade) {
            if !now.contains(&view) && self.locate(&view).is_some() {
                view.update(cx, |e, cx| e.set_tab_behind(true, cx));
            }
        }
        for view in now {
            view.update(cx, |e, cx| e.set_tab_behind(false, cx));
        }
    }

    /// Persistent dual pane: layout info for the two shown tabs (one per side).
    /// Peer, sync, compare and the shared preview all follow the shown pair,
    /// whichever tabs those currently are.
    fn sync_dual_panes(&mut self, cx: &mut Context<Self>) {
        let (left_ix, right_ix) = self.displayed_pair();
        let shown = [left_ix, right_ix];
        let home = |this: &Self, ix: Option<usize>| {
            ix.is_some_and(|ix| this.home_of(this.tabs[ix].view().entity_id()).is_some())
        };
        let active_ix = self.active;
        let active = self.tabs[active_ix].view().read(cx);
        let both = left_ix.is_some() && right_ix.is_some();
        let shared = if both
            && !home(self, Some(active_ix))
            && active.preview_wanted()
            && !active.columns_active()
        {
            let mins = shown.map(|ix| {
                ix.map_or(gpui::px(0.), |ix| {
                    self.tabs[ix].view().read(cx).bare_list_width()
                })
            });
            let wants = shown.map(|ix| {
                ix.map_or(gpui::px(0.), |ix| {
                    self.tabs[ix].view().read(cx).comfy_list_width()
                })
            });
            crate::explorer::shared_preview(
                self.last_viewport_width,
                self.panes_width_hint(),
                self.dual_ratio,
                mins,
                wants,
                crate::prefs::preview_width(),
                crate::prefs::preview_room(),
            )
        } else {
            None
        };
        let reserve = shared.map_or(px(0.), crate::explorer::SharedPreview::reserve);
        let paths: [Option<PathBuf>; 2] = shown.map(|ix| {
            ix.and_then(|ix| {
                self.tabs[ix]
                    .view()
                    .read(cx)
                    .current_path()
                    .map(Path::to_path_buf)
            })
        });
        let pinned = shown.map(|ix| ix.is_some_and(|ix| self.tabs[ix].pinned));
        for side in 0..2 {
            let Some(ix) = shown[side] else { continue };
            let info = PaneInfo {
                split: both,
                beside: both,
                active: ix == active_ix,
                peer: if both && !home(self, shown[1 - side]) {
                    paths[1 - side].clone()
                } else {
                    None
                },
                side,
                synced: both && self.dual_synced && !pinned[0] && !pinned[1],
                syncable: both && !pinned[0] && !pinned[1],
                comparing: both && self.dual_compare.is_some(),
                pair_toggles: both && side == 1,
                share: if side == 0 {
                    self.dual_ratio
                } else {
                    1. - self.dual_ratio
                },
                reserve,
                trailing: shared.is_some() && side == 1,
                preview_host: shared.filter(|_| ix == active_ix),
            };
            let view = self.tabs[ix].view().clone();
            view.update(cx, |e, cx| e.set_pane_info(info, cx));
        }
        self.shared_preview = shared;
    }

    /// The divider between the panes moved: they share what the tab's preview leaves at that
    /// ratio, each keeping at least `pane_min()` so the top bar and columns don't get crushed.
    pub(super) fn set_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        if Self::persistent_dual_pane(cx) {
            self.dual_ratio = ratio.clamp(0.2, 0.8);
        } else if let Some(pair) = self.pair_mut() {
            pair.ratio = ratio.clamp(0.2, 0.8);
        }
        cx.notify();
    }

    fn drag_pane_gutter(&mut self, x: gpui::Pixels, window: &Window, cx: &mut Context<Self>) {
        let reserve = self
            .shared_preview
            .map_or(px(0.), crate::explorer::SharedPreview::reserve);
        self.sidebar_is_rail();
        let width = window.viewport_size().width - theme::sidebar_width() - reserve;
        let ratio = (x - theme::sidebar_width()) / width;
        let min = (pane_min() / width).min(0.5);
        if Self::persistent_dual_pane(cx) {
            self.dual_ratio = ratio.clamp(min, 1. - min);
        } else {
            self.tabs[self.active].pair.ratio = ratio.clamp(min, 1. - min);
        }
        cx.notify();
    }

    /// The title row (search box, window buttons) over the tab's panes. The active pane draws it,
    /// with its own search box; it spans both panes of a split, so splitting doesn't move it.
    /// With the tabs in the title bar the window draws the title row (`title_bar.rs`), and the
    /// search is in each pane's path box.
    /// A side showing Home has Home's title row while it is the active one (#1031).
    pub(super) fn render_panes(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let home_row = self.home_title_row(window, cx);
        let title_row = home_row.or_else(|| {
            if Self::tabs_in_title(cx) {
                return None;
            }
            let view = self.active_view().clone();
            let title = self.title_layout.clone();
            let row = view.update(cx, |e, cx| e.render_title_row(&title, window, cx));
            // The active pane's folder/page name at the start of the title
            // bar, as Home's row shows "Home" (a folder showed no name).
            let row = div()
                .flex()
                .flex_none()
                .items_center()
                .child(self.active_title_label(cx))
                .child(div().flex_1().min_w_0().child(row))
                .into_any_element();
            // Without the sidebar's column (`theme::sidebar_gone`), the row starts with what its
            // top row had: the mark and Settings.
            if !theme::sidebar_gone() {
                return Some(row);
            }
            Some(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .child(Self::window_lead(cx))
                    .child(div().flex_1().min_w_0().child(row))
                    .into_any_element(),
            )
        });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(title_row)
            .children(self.tab_strip_under_bar(window, cx))
            .child(self.render_pane_area(window, cx))
            .into_any_element()
    }

    /// OneCommander-style per-pane tab strip: only this side's tabs, each its
    /// own folder/history/view. This is the ONLY tab strip in dual pane (the
    /// global strip and the sidebar tab list are hidden then), so the layout
    /// reads as two symmetric panes, each: tabs, then breadcrumb/toolbar,
    /// then files. A tab's label always matches what its pane shows: a page
    /// over the pane (Home, Recycle Bin, Settings...) names the tab, not the
    /// folder underneath it. Click shows the tab in this pane and gives the
    /// pane the keyboard; "x" (or middle click) closes only that tab; "+"
    /// opens a new tab in this pane. Tabs drag to reorder within the strip or
    /// onto the other pane's strip to move there.
    fn pane_tab_strip(&self, side: usize, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.displayed(side);
        let pane_active = shown == Some(self.active);
        let mut row = div()
            .id(gpui::ElementId::Name(format!("pane-tab-strip-{side}").into()))
            .flex()
            .flex_none()
            .w_full()
            .min_w_0()
            .items_end()
            .gap(theme::s_4())
            .px(theme::s_8())
            .pt(theme::s_4())
            .pb(theme::s_4())
            .overflow_x_scroll()
            // The other pane's strip is muted, so the keyboard's pane is
            // clear at a glance; its accent line is drawn under the strip
            // below, inset to the pane, not as a full-width border.
            .when(!pane_active, |d| d.opacity(0.75))
            // Clicking the strip's empty space gives this pane the keyboard.
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(ix) = this.displayed(side)
                    && this.active != ix
                {
                    this.activate(ix, window, cx);
                }
            }))
            // Dropping a tab on the strip's empty space moves it to this side.
            .on_drop(cx.listener(move |this, dragged: &DraggedPaneTab, window, cx| {
                if let Some(ix) = this.tabs.iter().position(|t| t.id == dragged.id) {
                    this.move_tab_to_side(ix, side, window, cx);
                }
            }));
        for ix in self.side_tabs(side) {
            let tab = &self.tabs[ix];
            let id = tab.id;
            // Label = what the pane shows: page name over folder name, and a
            // pinned tab's own name over both (as the global strip did).
            let page = self.page_title(tab.view().entity_id());
            let (title, icon) = match &page {
                Some((title, icon)) => (title.clone(), *icon),
                None => (
                    Self::own_name(tab)
                        .map(str::to_owned)
                        .unwrap_or_else(|| tab.view().read(cx).tab_title().to_string()),
                    crate::assets::Icon::Folder,
                ),
            };
            let is_shown = shown == Some(ix);
            let focused = is_shown && self.active == ix;
            let pinned = tab.pinned;
            row = row.child(
                div()
                    .id(gpui::ElementId::Name(
                        format!("pane-tab-{side}-{id}").into(),
                    ))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(theme::s_4())
                    .px(theme::s_8())
                    .py(theme::s_4())
                    .max_w(crate::theme::scaled_px(220.))
                    .rounded(theme::r_paper())
                    .when(is_shown, |d| d.bg(theme::signal_wash()))
                    .when(focused, |d| d.border_1().border_color(theme::signal_line()))
                    .when(!is_shown, |d| {
                        d.text_color(theme::text_muted())
                            .hover(|s| s.bg(theme::wash_strong()))
                    })
                    .cursor_pointer()
                    .child(
                        gpui::svg()
                            .path(icon.path())
                            .size(theme::icon())
                            .flex_none()
                            .text_color(if focused {
                                theme::signal()
                            } else {
                                theme::text_muted()
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(title.clone()),
                    )
                    .when(pinned, |d| {
                        d.child(
                            gpui::svg()
                                .path(crate::assets::Icon::Pin.path())
                                .size(theme::icon())
                                .flex_none()
                                .text_color(theme::text_muted()),
                        )
                    })
                    .when(!pinned, |d| {
                        d.child(
                            div()
                                .id(gpui::ElementId::Name(
                                    format!("pane-tab-close-{side}-{id}").into(),
                                ))
                                .px(theme::s_4())
                                .flex_none()
                                .cursor_pointer()
                                .child("×")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(ix) = this.tabs.iter().position(|t| t.id == id) {
                                        this.close_tab(ix, window, cx);
                                    }
                                })),
                        )
                    })
                    .on_mouse_down(
                        gpui::MouseButton::Middle,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            if let Some(ix) = this.tabs.iter().position(|t| t.id == id)
                                && !this.tabs[ix].pinned
                            {
                                this.close_tab(ix, window, cx);
                            }
                        }),
                    )
                    .on_drag(
                        DraggedPaneTab {
                            id,
                            title: title.into(),
                        },
                        |dragged, _, _, cx| cx.new(|_| dragged.clone()),
                    )
                    .on_drop(
                        cx.listener(move |this, dragged: &DraggedPaneTab, window, cx| {
                            let (Some(from), Some(to)) = (
                                this.tabs.iter().position(|t| t.id == dragged.id),
                                this.tabs.iter().position(|t| t.id == id),
                            ) else {
                                return;
                            };
                            if from == to {
                                return;
                            }
                            if this.tabs[from].side != side {
                                // From the other pane: it moves here, shown.
                                this.move_tab_to_side(from, side, window, cx);
                                // ...and lands where it was dropped.
                                if let (Some(from), Some(to)) = (
                                    this.tabs.iter().position(|t| t.id == dragged.id),
                                    this.tabs.iter().position(|t| t.id == id),
                                ) {
                                    let to = this.move_tab(from, to, cx);
                                    this.activate(to, window, cx);
                                }
                            } else {
                                // Reorder within this side only.
                                let to = this.move_tab(from, to, cx);
                                this.activate(to, window, cx);
                            }
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(ix) = this.tabs.iter().position(|t| t.id == id) {
                            this.activate(ix, window, cx);
                        }
                    })),
            );
        }
        row = row.child(
            div()
                .id(gpui::ElementId::Name(format!("pane-tab-new-{side}").into()))
                .px(theme::s_8())
                .py(theme::s_4())
                .flex_none()
                .rounded(theme::r_paper())
                .cursor_pointer()
                .text_color(theme::text_muted())
                .hover(|s| s.bg(theme::wash_strong()))
                .child("+")
                .on_click(cx.listener(move |this, _, window, cx| {
                    // New tab in this pane, on the folder this pane shows.
                    // A pane showing Home gets a Home tab, not the user
                    // profile folder under Home.
                    let shown = this.displayed(side);
                    let on_home = shown
                        .is_some_and(|ix| this.home_of(this.tabs[ix].view().entity_id()).is_some());
                    if on_home {
                        let at = this.tabs.len();
                        let ix = this.open_fresh_tab_in_side(
                            side,
                            at,
                            Some(crate::settings::StartLocation::HomePage),
                            window,
                            cx,
                        );
                        this.activate(ix, window, cx);
                        return;
                    }
                    let path = shown
                        .and_then(|ix| {
                            this.tabs[ix]
                                .view()
                                .read(cx)
                                .display_path()
                                .map(Path::to_path_buf)
                        })
                        .unwrap_or_else(super::home);
                    this.open_tab_in_side(side, path, window, cx);
                })),
        );
        // Active pane accent line: confined to this pane's width, inset to
        // align with the tab strip's padding and the pane paper below --
        // never bleeding into the gutter or the other pane (a border on the
        // scrolling row ran past the paper's edge). Its ends are rounded and
        // fade gradually to transparent, so it reads as a soft underline
        // rather than a hard rule cut off square at both ends.
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .child(row)
            .child(pane_accent_line(pane_active))
            .into_any_element()
    }

    fn render_pane_area_sides(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let drawn = self.drawn();
        // While the layout editor is open a split tab shows both panes, the other one faded
        // (`edit_layout.rs`): one pane bar is arranged for both, and both draw it.
        let (Some(left_at), Some(right_at)) = (drawn.get(0), drawn.get(1)) else {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(self.active_view().clone())
                .into_any_element();
        };
        // Zero-width divider; the hit area extends left into the gap between the two papers,
        // centered on it.
        let gap = theme::paper_gap();
        let hit = div()
            .absolute()
            .top_0()
            .bottom(gap)
            .left(-gap / 2. - theme::s_6())
            .w(theme::s_12())
            .flex()
            .items_center()
            .justify_center();
        let pill = div()
            .w(crate::theme::scaled_px(3.))
            .h(theme::s_32() + theme::s_8())
            .rounded(theme::R_FULL)
            .bg(theme::line_strong());
        let handle = Splitter::new("pane-gutter", gpui::CursorStyle::ResizeColumn)
            .round(true)
            .dragging(self.dividers.panes)
            .on_start(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.dividers.panes = true;
                cx.notify();
            }))
            // Double click resets to 50/50.
            .on_double_click(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.set_ratio(0.5, cx);
            }))
            .on_drag(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                this.drag_pane_gutter(e.position.x, window, cx);
            }))
            .on_end(cx.listener(|this, _: &DragEnd, _, cx| {
                if std::mem::take(&mut this.dividers.panes) {
                    cx.notify();
                }
            }))
            .render(hit, pill);
        let gutter = div().relative().w(px(0.)).h_full().child(handle);
        // The right pane's box runs on under the preview, and the preview sits on top of it.
        let shared = self.shared_preview.and_then(|shared| {
            let host = self.active_view().clone();
            let preview = host.update(cx, |e, cx| e.render_shared_preview(window, cx))?;
            Some(
                div()
                    .absolute()
                    .top_0()
                    .bottom(gap)
                    .right(gap)
                    .w(shared.width)
                    .child(preview),
            )
        });
        // A side showing Home draws it in its place; the other side stays (#1031).
        let [left, right] = [(0, left_at), (1, right_at)].map(|(side, spot)| {
            self.render_home_side(side, spot, window, cx)
                .unwrap_or_else(|| self.view_at(spot).clone().into_any_element())
        });
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(div().h_full().w(self.divider_at()).flex_none().child(left))
            .child(gutter)
            .child(self.render_split_right(Some(self.view_at(right_at).entity_id()), right, window))
            .children(shared)
            .into_any_element()
    }


    fn render_pane_area(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // NAVIX persistent dual pane keeps its own columns and per-pane tab
        // strips; with it off, Arke 0.15's sides draw the panes.
        if !Self::persistent_dual_pane(cx) {
            return self.render_pane_area_sides(window, cx);
        }
        let dual = true;
        let tab = &self.tabs[self.active];
        // While the layout editor is open a split tab shows both panes, the other one faded
        // (`edit_layout.rs`): one pane bar is arranged for both, and both draw it.
        if !dual && !tab.is_split() {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(self.active_view().clone())
                .into_any_element();
        }
        // The two columns: in dual pane the shown tab of each side (independent
        // tab sets); otherwise the split tab's two panes.
        let (left_ix, right_ix) = if dual {
            self.displayed_pair()
        } else {
            (Some(self.active), Some(self.active))
        };
        let ratio = if dual { self.dual_ratio } else { tab.pair.ratio };
        // Zero-width divider; the hit area extends left into the gap between the two papers,
        // centered on it.
        let gap = theme::paper_gap();
        let hit = div()
            .absolute()
            .top_0()
            .bottom(gap)
            .left(-gap / 2. - theme::s_6())
            .w(theme::s_12())
            .flex()
            .items_center()
            .justify_center();
        let pill = div()
            .w(crate::theme::scaled_px(3.))
            .h(theme::s_32() + theme::s_8())
            .rounded(theme::R_FULL)
            .bg(theme::line_strong());
        let handle = Splitter::new("pane-gutter", gpui::CursorStyle::ResizeColumn)
            .round(true)
            .dragging(self.dividers.panes)
            .on_start(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.dividers.panes = true;
                cx.notify();
            }))
            // Double click resets to 50/50.
            .on_double_click(cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                if Self::persistent_dual_pane(cx) {
                    this.dual_ratio = 0.5;
                } else {
                    this.tabs[this.active].pair.ratio = 0.5;
                }
                cx.notify();
            }))
            .on_drag(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                this.drag_pane_gutter(e.position.x, window, cx);
            }))
            .on_end(cx.listener(|this, _: &DragEnd, _, cx| {
                if std::mem::take(&mut this.dividers.panes) {
                    cx.notify();
                }
            }))
            .render(hit, pill);
        let gutter = div().relative().w(px(0.)).h_full().child(handle);
        // The right pane's box runs on under the preview, and the preview sits on top of it.
        let shared = self.shared_preview.and_then(|shared| {
            let host = self.active_view().clone();
            let preview = host.update(cx, |e, cx| e.render_shared_preview(window, cx))?;
            Some(
                div()
                    .absolute()
                    // Aligned with the file pane's paper: below the tab
                    // strip in dual pane, flush in a split tab.
                    .top(if dual {
                        crate::theme::scaled_px(40.)
                    } else {
                        px(0.)
                    })
                    .bottom(gap)
                    .right(gap)
                    .w(shared.width)
                    .child(preview),
            )
        });
        let reserve = self.shared_preview.map_or(px(0.), crate::explorer::SharedPreview::reserve);
        // A side showing Home draws it in its place; the other side stays (#1031).
        let mut column = |side: usize, ix: Option<usize>, cx: &mut Context<Self>| {
            let inner = match ix {
                Some(ix) => self.render_home_side(side, super::sides::Spot { tab: ix, pane: 0 }, window, cx).unwrap_or_else(|| {
                    if dual {
                        self.tabs[ix].view().clone().into_any_element()
                    } else {
                        self.tabs[ix].panes[side].view.clone().into_any_element()
                    }
                }),
                None => div().flex_1().into_any_element(),
            };
            if dual {
                div()
                    .flex()
                    .flex_col()
                    .h_full()
                    .w_full()
                    // Right strip (and its accent line) ends where the file
                    // pane ends; the preview column is not part of it.
                    .child(
                        div()
                            .when(side == 1, |d| d.pr(reserve))
                            .child(self.pane_tab_strip(side, cx)),
                    )
                    .child(div().flex_1().min_h_0().child(inner))
                    .into_any_element()
            } else {
                inner
            }
        };
        let left = column(0, left_ix, cx);
        let right = column(1, right_ix, cx);
        let right_id = right_ix.map(|ix| {
            if dual {
                self.tabs[ix].view().entity_id()
            } else {
                self.tabs[ix].panes[1].view.entity_id()
            }
        });
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div()
                    .h_full()
                    .w((self.panes_width_hint() - reserve) * ratio)
                    .flex_none()
                    .child(left),
            )
            .child(gutter)
            .child(self.render_split_right(right_id, right, window))
            .children(shared)
            .into_any_element()
    }

    /// The right pane of a split tab, `right` drawn. Just split, it slides in from the right as
    /// it fades in, already laid out (the left pane has its new width at once) and taking clicks.
    fn render_split_right(
        &self,
        id: Option<gpui::EntityId>,
        right: AnyElement,
        window: &Window,
    ) -> gpui::Div {
        let pane = div().h_full().flex_1().min_w_0().child(right);
        if id.is_some() && self.split_cue.0 == id {
            let ease = crate::motion::ease_out;
            self.split_cue
                .1
                .slide(pane, window, ease, crate::motion::SLIDE_LG, 0.)
        } else {
            pane
        }
    }

    /// While dragging a tab over the content area, the right half is a drop zone for split view
    /// (Arc's split gesture). With the tabs on top and the window split, the side the tab isn't
    /// on is. None where the split would show nothing of it: in a window too narrow for two
    /// folders, or with a page that takes the whole width.
    pub(super) fn render_split_drop_zone(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let from = self.tab_drag.tab?;
        let into = self.active;
        let on_top = Self::horizontal_tabs(cx);
        if self.too_narrow()
            || self.tabs.get(from).is_none_or(Tab::is_split)
            || (!Self::persistent_dual_pane(cx) && self.tabs[into].is_split())
        {
            return None;
        }
        if on_top {
            // The last tab of the window has nothing to go beside.
            if self.tabs.len() < 2 {
                return None;
            }
        } else if from == into || self.tabs[into].is_split() {
            return None;
        }
        let room = self.panes_width_hint() - theme::paper_gap();
        let to_right = self.sides.is_none() || !self.is_right(from);
        let width = if self.sides.is_none() {
            room / 2.
        } else if to_right {
            room * (1. - self.drawn_ratio())
        } else {
            room * self.drawn_ratio() - theme::paper_gap()
        };
        let title = self.tabs[from].view().read(cx).tab_title();
        Some(
            div()
                .id("split-drop-zone")
                .debug_selector(|| "split-drop-zone".into())
                .absolute()
                .top(Self::top_rows_height(cx))
                .bottom(theme::paper_gap())
                .map(|zone| {
                    if to_right {
                        zone.right(theme::paper_gap())
                    } else {
                        zone.left(theme::sidebar_width())
                    }
                })
                .w(width)
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::r_paper())
                .border_2()
                .border_color(theme::signal_line())
                .bg(theme::signal_wash())
                .text_color(theme::text())
                .font_weight(theme::FW_STRONG)
                .child(t!("split.drop_here", name = title).to_string())
                .drag_over::<DraggedTab>(|s, _, _, _| s.border_color(theme::signal()))
                .on_drop(cx.listener(move |this, dragged: &DraggedTab, window, cx| {
                    // The tab may already have moved during the drag; use its current index.
                    let from = this.tab_drag.tab.take().unwrap_or(dragged.ix);
                    if on_top {
                        this.move_to_side(from, to_right, None, cx);
                        this.focus_active(window, cx);
                    } else {
                        this.merge_tabs(from, into, window, cx);
                    }
                }))
                .into_any_element(),
        )
    }

    /// Content area width (right of the sidebar), from the last painted viewport width.
    pub(super) fn panes_width_hint(&self) -> gpui::Pixels {
        self.sidebar_is_rail();
        self.last_viewport_width - theme::sidebar_width()
    }
}
