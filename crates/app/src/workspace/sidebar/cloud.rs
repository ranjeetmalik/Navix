//! The sidebar's Cloud section, OneCommander-style: every detected cloud account
//! (OneDrive personal and business, Google Drive mounted or mirrored, Dropbox,
//! Box, iCloud, and any other registered provider) as a row that opens in the
//! active pane, with a hover split icon for the left/right pane.
//!
//! Only connected (detected) providers are shown by default: a provider with
//! no detected folder gets no row at all, unless the user explicitly adds it
//! with the heading's "+" picker — then it shows as a "not connected" row
//! (with that provider's icon) until its client registers a folder, and a
//! "×" on the row removes it again. The picker also re-shows a detected
//! provider that was hidden. Settings > Sidebar and Home has a master
//! switch for the section and a show/hide toggle per provider; hiding a
//! provider hides its sidebar row only (the folder stays under This PC).
//! Every row wears its provider's own icon (`cloud_places::provider_icon`).
//!
//! The rows come from the places the active pane already loaded
//! (`Shell::load_places`, a background thread): detection reads provider
//! registrations only, once when the places load. Nothing here scans, probes the
//! network, or polls; the heading's refresh button reloads the places on demand,
//! which is the one way a newly signed-in account appears. The section hides
//! itself when no cloud folder is detected, and Settings › Sidebar and Home can
//! turn it off. The same folders also stay under This PC, as before.

use std::path::PathBuf;

use gpui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, SharedString, div, prelude::*,
    svg,
};
use rust_i18n::t;

use super::{Sidebar, SidebarAction, SidebarEvent, row};
use crate::assets::Icon;
use crate::settings::SettingsStore;
use crate::shell::PlaceKind;
use crate::theme;

impl Sidebar {
    /// The Cloud section, above the custom groups in the sidebar's footer. Empty
    /// (nothing drawn) while it is turned off or no cloud folder is detected.
    pub(super) fn render_sidebar_cloud(&self, cx: &mut Context<Self>) -> AnyElement {
        let settings = &SettingsStore::global(cx).read(cx).settings;
        if !settings.cloud_section_on() {
            return div().into_any_element();
        }
        let collapsed = settings.sidebar_cloud_collapsed;
        let hidden_providers = settings.sidebar_cloud_hidden_providers.clone();
        let added_providers = settings.sidebar_cloud_added_providers.clone();
        let hidden = settings.hidden_places.clone();
        let Some(view) = &self.props.view else {
            return div().into_any_element();
        };
        let places = std::sync::Arc::clone(&view.read(cx).places);
        let mut seen: Vec<String> = Vec::new();
        let mut cloud: Vec<(String, String, PathBuf)> = Vec::new();
        let mut detected: Vec<String> = Vec::new();
        let mut shown: Vec<String> = Vec::new();
        for place in places.iter().filter(|p| p.kind == PlaceKind::Cloud) {
            let key = arke_core::path::key(&place.path);
            if seen.contains(&key) || hidden.iter().any(|h| arke_core::path::key(h) == key) {
                continue;
            }
            let (provider, _) = crate::cloud_places::provider_key(&place.label);
            if !detected.contains(&provider) {
                detected.push(provider.clone());
            }
            if hidden_providers.iter().any(|h| h == &provider) {
                continue;
            }
            if !shown.contains(&provider) {
                shown.push(provider);
            }
            seen.push(key);
            let label = crate::place_names::place_label(
                &SettingsStore::global(cx).read(cx).settings.place_names,
                place,
            );
            cloud.push((label, place.label.clone(), place.path.clone()));
        }
        // Explicitly added providers with no detected folder: a guidance row
        // each, never auto-added. Detected ones show as their folder above.
        let guidance: Vec<(&'static str, &'static str)> = crate::cloud_places::SUPPORTED_PROVIDERS
            .iter()
            .filter(|(key, _)| {
                added_providers.iter().any(|a| a == key)
                    && !detected.iter().any(|d| d == key)
                    && !hidden_providers.iter().any(|h| h == key)
            })
            .copied()
            .collect();
        if cloud.is_empty() && guidance.is_empty() && detected.is_empty() {
            return div().into_any_element();
        }
        // The "+" picker: supported providers not shown now — hidden ones to
        // show again, the rest to add (guidance row until connected).
        let picker: Vec<super::SidebarRow> = {
            let mut items: Vec<super::SidebarRow> = crate::cloud_places::SUPPORTED_PROVIDERS
                .iter()
                .filter(|(key, _)| !shown.iter().any(|s| s == key))
                .map(|(key, display)| {
                    let label = if detected.iter().any(|d| d == key) {
                        t!("sidebar.cloud_add_hidden", provider = display).into_owned()
                    } else if added_providers.iter().any(|a| a == key) {
                        t!("sidebar.cloud_add_added", provider = display).into_owned()
                    } else {
                        t!("sidebar.cloud_add_not_connected", provider = display).into_owned()
                    };
                    row(label.into(), SidebarAction::CloudAdd((*key).to_owned()))
                })
                .collect();
            if items.is_empty() {
                items.push(row(
                    t!("sidebar.cloud_all_shown"),
                    SidebarAction::CloudAdd(String::new()),
                ));
            }
            items
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        rows.push(
            div()
                .id("sidebar-cloud-header")
                .debug_selector(|| "sidebar-cloud-header".to_owned())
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
                .child(
                    svg()
                        .path(Icon::Cloud.path())
                        .flex_none()
                        .size(theme::icon())
                        .text_color(theme::text_muted()),
                )
                .child(match self.root_rename_box("cloud") {
                    Some(input) => crate::place_names::rename_box(input),
                    None => div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::fs_14())
                        .font_weight(theme::FW_STRONG)
                        .text_color(theme::text())
                        .child(crate::prefs::root_name("cloud", t!("sidebar.cloud")))
                        .into_any_element(),
                })
                .child(
                    div()
                        .id("sidebar-cloud-add")
                        .debug_selector(|| "sidebar-cloud-add".to_owned())
                        .flex_none()
                        .px(theme::s_4())
                        .cursor_pointer()
                        .text_size(theme::fs_13())
                        .text_color(theme::text_subtle())
                        .hover(|s| s.text_color(theme::text()))
                        .child("+")
                        .tooltip(crate::workspace::tooltip(
                            t!("sidebar.cloud_add").into_owned(),
                        ))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                            cx.emit(SidebarEvent::OpenMenu {
                                position: window.mouse_position(),
                                items: picker.clone(),
                            });
                        })),
                )
                .child(
                    div()
                        .id("sidebar-cloud-refresh")
                        .debug_selector(|| "sidebar-cloud-refresh".to_owned())
                        .flex_none()
                        .px(theme::s_4())
                        .cursor_pointer()
                        .text_size(theme::fs_13())
                        .text_color(theme::text_subtle())
                        .hover(|s| s.text_color(theme::text()))
                        .child("⟳")
                        .tooltip(crate::workspace::tooltip(
                            t!("sidebar.cloud_refresh").into_owned(),
                        ))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                            // On demand only: re-read the provider registrations
                            // (background thread, as at startup).
                            crate::workspace::reload_places_everywhere(cx);
                        })),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|_, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(SidebarEvent::OpenMenu {
                            position: e.position,
                            items: super::sections::root_alias_rows("cloud", cx),
                        });
                    }),
                )
                .on_click(cx.listener({
                    let renaming = self.root_rename_box("cloud").is_some();
                    move |_, _: &ClickEvent, _, cx| {
                        if renaming {
                            return;
                        }
                        SettingsStore::global(cx).update(cx, |s, cx| {
                            s.update(
                                |st| st.sidebar_cloud_collapsed = !st.sidebar_cloud_collapsed,
                                cx,
                            );
                        });
                    }
                }))
                .into_any_element(),
        );
        if !collapsed {
            for (ix, (label, real, path)) in cloud.into_iter().enumerate() {
                rows.push(self.cloud_item(ix, label, real, path, cx));
            }
            for (key, display) in guidance {
                rows.push(self.cloud_guidance_item(key, display, cx));
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(theme::s_2())
            .children(rows)
            .into_any_element()
    }

    /// An explicitly added provider that isn't connected yet: its icon, a
    /// "not connected" label, click re-checks (and says what to do), "×"
    /// removes it. No folder is opened and nothing is contacted.
    fn cloud_guidance_item(
        &self,
        key: &'static str,
        display: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view = self.props.view.clone();
        div()
            .id(SharedString::from(format!("sidebar-cloud-guidance-{key}")))
            .debug_selector(move || format!("sidebar-cloud-guidance-{key}"))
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
            .child(crate::assets::tinted(
                crate::cloud_places::provider_icon(display),
                theme::icon(),
                theme::text_muted(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs_13())
                    .text_color(theme::text_muted())
                    .child(SharedString::from(
                        t!("sidebar.cloud_not_connected_row", provider = display).into_owned(),
                    )),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "sidebar-cloud-guidance-remove-{key}"
                    )))
                    .debug_selector(move || format!("sidebar-cloud-guidance-remove-{key}"))
                    .flex_none()
                    .px(theme::s_4())
                    .cursor_pointer()
                    .text_size(theme::fs_13())
                    .text_color(theme::text_subtle())
                    .hover(|s| s.text_color(theme::text()))
                    .child("×")
                    .tooltip(crate::workspace::tooltip(
                        t!("sidebar.cloud_remove_added").into_owned(),
                    ))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        SettingsStore::global(cx).update(cx, |s, cx| {
                            s.update(
                                |st| {
                                    st.sidebar_cloud_added_providers.retain(|a| a != key);
                                },
                                cx,
                            );
                        });
                    })),
            )
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                crate::workspace::reload_places_everywhere(cx);
                if let Some(view) = &view {
                    let notice =
                        t!("sidebar.cloud_not_connected_notice", provider = display).into_owned();
                    view.update(cx, |v, cx| {
                        v.notice.text = Some(notice);
                        cx.notify();
                    });
                }
            }))
            .into_any_element()
    }

    fn cloud_item(
        &self,
        ix: usize,
        label: String,
        real: String,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = SharedString::from(format!("sidebar-cloud-item-{ix}"));
        let open_path = path.clone();
        let middle_path = path.clone();
        let menu_path = path.clone();
        let renaming = self.place_rename_box(&path);
        let tip = crate::place_names::alias_tooltip(
            &SettingsStore::global(cx).read(cx).settings.place_names,
            &path,
            &real,
        );
        div()
            .id(("sidebar-cloud-item", ix))
            .debug_selector(move || format!("sidebar-cloud-item-{ix}"))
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
            .child(crate::assets::place_visual(
                &path,
                crate::cloud_places::provider_icon(&real),
                theme::icon(),
                theme::text_muted(),
            ))
            .child(match renaming {
                Some(input) => crate::place_names::rename_box(input),
                None => div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs_13())
                    .text_color(theme::text())
                    .child(SharedString::from(label))
                    .into_any_element(),
            })
            .when_some(tip, |d, tip| d.tooltip(crate::workspace::tooltip(tip)))
            .child(self.pane_button(group, path, theme::s_4(), cx))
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
}
