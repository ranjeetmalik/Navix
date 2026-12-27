// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX custom folder icons (cosmetic, per folder): the built-in glyph
//! set and how a chosen icon is drawn wherever a folder is shown — list
//! rows and tiles, the Miller columns, sidebar, breadcrumb and tab (the
//! last three through `assets::place_visual`). The choice itself lives in
//! the tags store (`crate::navix_tags::FolderIcon`), keyed by path; there is no
//! icon pack and nothing is scanned or watched in the background. A picked
//! `.ico`/`.png` file is decoded by GPUI only when a surface showing that
//! folder is drawn, and a file that can't be read simply draws nothing
//! over the fallback the caller would have used — so callers keep their
//! own icon under it.

use gpui::{
    AnyElement, IntoElement, ObjectFit, ParentElement, Pixels, Styled, StyledImage, div, svg,
};

use crate::assets::Icon;
use std::path::Path;

use crate::navix_tags::FolderIcon as NavixFolderIcon;
use crate::theme;

/// The built-in glyphs a folder can wear: key (stored), glyph, and the
/// name the picker announces. Emoji-free line glyphs from the app's own
/// icon set, drawn in the colour the user picks beside them.
pub(crate) const BUILTINS: &[(&str, Icon, &str)] = &[
    ("folder", Icon::Folder, "Folder"),
    ("home", Icon::KfHome, "Home"),
    ("desktop", Icon::KfDesktop, "Desktop"),
    ("download", Icon::KfDownload, "Downloads"),
    ("documents", Icon::KfDocuments, "Documents"),
    ("pictures", Icon::KfPictures, "Pictures"),
    ("music", Icon::KfMusic, "Music"),
    ("videos", Icon::KfVideos, "Videos"),
    ("pin", Icon::Pin, "Pin"),
    ("lock", Icon::Lock, "Lock"),
    ("cloud", Icon::Cloud, "Cloud"),
    ("image", Icon::Image, "Image"),
    ("camera", Icon::Camera, "Camera"),
    ("calendar", Icon::Calendar, "Calendar"),
    ("clock", Icon::Clock, "Clock"),
    ("globe", Icon::Globe, "Globe"),
    ("bolt", Icon::Bolt, "Bolt"),
    ("archive", Icon::FtArchive, "Archive"),
    ("terminal", Icon::Terminal, "Terminal"),
    ("settings", Icon::Settings, "Settings"),
    ("workspaces", Icon::Workspaces, "Workspaces"),
    ("compare", Icon::Compare, "Compare"),
];

/// The glyph stored under `key`; an unknown key (a hand-edited file, a
/// glyph a later version dropped) falls back to the plain folder.
pub(crate) fn glyph_of(key: &str) -> Icon {
    BUILTINS
        .iter()
        .find(|(k, _, _)| *k == key)
        .map_or(Icon::Folder, |(_, icon, _)| *icon)
}

/// Draw `icon` at `size`. A glyph is drawn in its colour over a soft
/// tinted disc of the same colour, so it reads as the folder's own mark
/// at row size and at tile size alike; the plain folder glyph in no
/// colour is just the folder, as everywhere else. A picked image file
/// fills the same box, contained.
pub(crate) fn render(icon: &NavixFolderIcon, size: Pixels) -> AnyElement {
    match icon {
        NavixFolderIcon::File { path } => gpui::img(path.clone())
            .size(size)
            .flex_none()
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        NavixFolderIcon::Glyph { glyph, color } => {
            let icon = glyph_of(glyph);
            match color {
                None if icon == Icon::Folder => crate::assets::tinted(icon, size, theme::text()),
                None => crate::assets::tinted(icon, size, theme::text_muted()),
                Some(label) => {
                    let rgb = label.rgb();
                    div()
                        .relative()
                        .size(size)
                        .flex_none()
                        .rounded(theme::R_FULL)
                        .bg(gpui::rgba((rgb << 8) | 0x2e))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(icon.path())
                                .size(size * 0.72)
                                .flex_none()
                                .text_color(gpui::rgb(rgb)),
                        )
                        .into_any_element()
                }
            }
        }
    }
}

/// The custom icon of the folder at `path`, drawn at `size`, if the user
/// gave it one.
pub(crate) fn render_for(path: &std::path::Path, size: Pixels) -> Option<AnyElement> {
    crate::navix_tags::icon_for(path).map(|icon| render(&icon, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_keys_are_unique_and_unknown_falls_back() {
        let mut keys: Vec<&str> = BUILTINS.iter().map(|(k, _, _)| *k).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), BUILTINS.len());
        assert_eq!(glyph_of("music"), Icon::KfMusic);
        assert_eq!(glyph_of("no-such-glyph"), Icon::Folder);
    }
}

// ---- Upstream folder's own icon (desktop.ini / system), used when no NAVIX custom icon is set ----
use std::rc::Rc;
use arke_core::filetype::FileKind;
use gpui::{App, Bounds, Element, ElementId, Entity, EntityId, GlobalElementId, InspectorElementId, LayoutId, Style, Window, prelude::*};
use crate::explorer::{file_icon, kind_icon, known_folder_icon};
use crate::media::{Favorite, MediaStore, icon_source_px};
use crate::shell::SystemIcon;
use crate::system_look;

pub(crate) fn folder_icon(
    media: &Entity<MediaStore>,
    path: impl Into<Rc<Path>>,
    size: Pixels,
) -> FolderIcon {
    FolderIcon {
        media: media.clone(),
        path: path.into(),
        size,
        asker: None,
    }
}

/// [`folder_icon`] as an element: whether it is on screen is only known once it is laid out.
pub(crate) struct FolderIcon {
    media: Entity<MediaStore>,
    path: Rc<Path>,
    size: Pixels,
    asker: Option<EntityId>,
}

impl FolderIcon {
    /// Asks for the icon as `asker` instead of the view that draws it. What one asks for in a
    /// frame replaces what it asked for before, so a popup window, which is a new view each time
    /// it opens, asks under one that stays.
    pub(crate) const fn asked_as(mut self, asker: EntityId) -> Self {
        self.asker = Some(asker);
        self
    }

    /// The icon as it is known now, having asked for it.
    fn shown(&self, window: &Window, cx: &mut App) -> AnyElement {
        let size = self.size;
        if let Some(custom) = render_for(&self.path, size) {
            return custom;
        }
        let path: &Path = &self.path;
        let asker = self.asker.unwrap_or_else(|| window.current_view());
        let px = icon_source_px(f32::from(size), window.scale_factor());
        let (own, known) = self.media.update(cx, |media, cx| {
            // A server, a phone or an archive has no desktop.ini to read.
            if arke_core::site::off_disk(path) {
                return (None, None);
            }
            let item = Favorite {
                path,
                file: false,
                chose: None,
            };
            let own = media.own_icons(asker, &[item], px, cx).pop().flatten();
            (own, media.known_folder(path))
        });
        if let Some(own) = own {
            let path = Rc::clone(&self.path);
            return div()
                .flex_none()
                .debug_selector(move || {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    format!("folder-icon own {name}")
                })
                .child(file_icon(own, size))
                .into_any_element();
        }
        let Some(kind) = known else {
            return kind_icon(FileKind::Folder, size);
        };
        // One of Windows' own folders, drawn as the file list draws it.
        system_look::icon(
            || SystemIcon::Known(kind),
            size,
            move || {
                known_folder_icon(kind, size).map_or_else(
                    || kind_icon(FileKind::Folder, size),
                    IntoElement::into_any_element,
                )
            },
        )
    }
}

impl Element for FolderIcon {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = self.size.into();
        style.size.height = self.size.into();
        style.flex_shrink = 0.;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if !window.content_mask().bounds.intersects(&bounds) {
            return None;
        }
        let mut icon = self.shown(window, cx);
        icon.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
        Some(icon)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(icon) = prepaint {
            icon.paint(window, cx);
        }
    }
}
