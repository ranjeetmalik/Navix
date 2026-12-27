//! NAVIX tags, colour labels and notes: the edit dialog from the context
//! menu (Properties has the same fields in its own card). What is saved
//! goes to NAVIX's own tags file (`crate::tags`), keyed by path; the files
//! themselves are never modified.

use std::path::PathBuf;

use gpui::{
    ClickEvent, Context, Entity, FocusHandle, KeyBinding, Window, actions, anchored, deferred, div,
    point, prelude::*, px,
};
use rust_i18n::t;

use super::Explorer;
use crate::components::{Button, Dialog, DialogButtons, DialogWidth};
use crate::net_dialog::{field, label};
use crate::navix_tags::{CustomLabel, FolderIcon, Label, NavixTagStore as TagStore, TagEntry, parse_colour, parse_tags};
use crate::text_input::TextInput;
use crate::theme;

actions!(tags_dialog, [TagsDialogCancel]);

const CONTEXT: &str = "TagsDialog";

pub(super) fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([KeyBinding::new("escape", TagsDialogCancel, Some(CONTEXT))]);
}

/// The dialog's state, held by the pane while it is open.
pub(super) struct TagsEdit {
    targets: Vec<PathBuf>,
    /// Which of `targets` are folders (only they take a custom icon).
    folders: Vec<PathBuf>,
    label: Option<Label>,
    icon: Option<FolderIcon>,
    tags: Entity<TextInput>,
    note: Entity<TextInput>,
    label_name: Entity<TextInput>,
    label_hex: Entity<TextInput>,
    editing_label: Option<String>,
    focus: FocusHandle,
}

impl Explorer {
    /// What NAVIX remembers about `entry` in the folder shown, if
    /// anything: one hash lookup in the pane's tags snapshot, for the
    /// items being drawn only.
    pub(super) fn tag_entry(&self, entry: &arke_core::Entry) -> Option<&crate::navix_tags::TagEntry> {
        if self.tags_snapshot.is_empty() {
            return None;
        }
        let dir = self.current_path()?;
        crate::navix_tags::entry_of(&self.tags_snapshot, &dir.join(&*entry.name))
    }

    /// The Tags column's text for `entry`: its tags, and its note after
    /// them when it has one.
    pub(super) fn tags_text(&self, entry: &arke_core::Entry) -> String {
        let Some(tag) = self.tag_entry(entry) else {
            return String::new();
        };
        let tags = tag.tags_text();
        match (tags.is_empty(), tag.note.trim().is_empty()) {
            (false, false) => format!("{tags} · {}", tag.note.trim()),
            (false, true) => tags,
            (true, false) => tag.note.trim().to_owned(),
            (true, true) => String::new(),
        }
    }

    /// Context menu › Tags, label and note: opens the dialog for the
    /// menu's targets, starting from what the first of them has (saving
    /// applies the same entry to every target; clearing removes it).
    pub(crate) fn open_tags_edit(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        let store = TagStore::global(cx);
        let current = targets
            .first()
            .and_then(|(path, _)| store.read(cx).entry(path).cloned())
            .unwrap_or_default();
        let input = |placeholder: String, text: String, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut input = TextInput::new(placeholder, cx).key_stop();
                if !text.is_empty() {
                    input.set_text(text, cx);
                }
                input
            })
        };
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.tags_edit = Some(TagsEdit {
            targets: targets.iter().map(|(path, _)| path.clone()).collect(),
            folders: targets
                .iter()
                .filter(|(_, is_dir)| *is_dir)
                .map(|(path, _)| path.clone())
                .collect(),
            label: current.label.clone(),
            icon: current.icon.clone(),
            tags: input(t!("tags.tags_hint").into_owned(), current.tags_text(), cx),
            note: input(t!("tags.note_hint").into_owned(), current.note, cx),
            label_name: input("New label name".to_owned(), String::new(), cx),
            label_hex: input("#RRGGBB or R,G,B".to_owned(), "#E03A3A".to_owned(), cx),
            editing_label: None,
            focus,
        });
        cx.notify();
    }

    /// The custom folder icon picker: no icon (reset), the built-in
    /// glyphs, a colour for the glyph, or an image file (.ico/.png).
    /// Cosmetic only — stored by path in the tags file.
    fn folder_icon_picker(&self, edit: &TagsEdit, cx: &mut Context<Self>) -> gpui::AnyElement {
        use crate::a11y::A11yExt as _;
        let current_glyph = match &edit.icon {
            Some(FolderIcon::Glyph { glyph, .. }) => Some(glyph.clone()),
            _ => None,
        };
        let current_color = match &edit.icon {
            Some(FolderIcon::Glyph { color, .. }) => color.clone(),
            _ => None,
        };
        let chip = |id: String, on: bool| {
            div()
                .id(gpui::ElementId::Name(id.into()))
                .flex()
                .items_center()
                .gap(theme::s_4())
                .px(theme::s_8())
                .py(theme::s_4())
                .rounded(theme::R_FULL)
                .border_1()
                .border_color(if on {
                    theme::line_strong()
                } else {
                    theme::line()
                })
                .bg(if on {
                    theme::wash_strong()
                } else {
                    theme::wash()
                })
                .cursor_pointer()
                .hover(|s| s.bg(theme::wash_strong()))
        };
        let mut glyphs = div().flex().flex_wrap().items_center().gap(theme::s_8());
        // No icon: the folder's ordinary icon (also the reset).
        glyphs = glyphs.child(
            chip("tags-icon-none".to_owned(), edit.icon.is_none())
                .a11y_lazy(gpui::Role::RadioButton, || {
                    t!("tags.icon_none").into_owned()
                })
                .aria_toggled(crate::a11y::toggled(edit.icon.is_none()))
                .child(
                    div()
                        .text_size(theme::fs_13())
                        .text_color(theme::text())
                        .child(t!("tags.icon_none").into_owned()),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(edit) = &mut this.tags_edit {
                        edit.icon = None;
                    }
                    cx.notify();
                })),
        );
        for (key, _icon, name) in crate::folder_icon::BUILTINS {
            let on = current_glyph.as_deref() == Some(*key);
            let key = (*key).to_owned();
            let name = (*name).to_owned();
            let preview = crate::folder_icon::render(
                &FolderIcon::Glyph {
                    glyph: key.clone(),
                    color: current_color.clone(),
                },
                theme::icon(),
            );
            glyphs = glyphs.child(
                chip(format!("tags-icon-{key}"), on)
                    .a11y_lazy(gpui::Role::RadioButton, move || name)
                    .aria_toggled(crate::a11y::toggled(on))
                    .child(preview)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(edit) = &mut this.tags_edit {
                            let color = match &edit.icon {
                                Some(FolderIcon::Glyph { color, .. }) => color.clone(),
                                _ => None,
                            };
                            edit.icon = Some(FolderIcon::Glyph {
                                glyph: key.clone(),
                                color,
                            });
                        }
                        cx.notify();
                    })),
            );
        }
        // Colour for the glyph: none (theme folder colour) or a label colour.
        let mut colours = div().flex().flex_wrap().items_center().gap(theme::s_8());
        colours = colours.child(
            chip("tags-icon-colour-none".to_owned(), current_color.is_none())
                .child(
                    div()
                        .text_size(theme::fs_13())
                        .text_color(theme::text())
                        .child(t!("tags.label_none").into_owned()),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if let Some(edit) = &mut this.tags_edit
                        && let Some(FolderIcon::Glyph { color, .. }) = &mut edit.icon
                    {
                        *color = None;
                    }
                    cx.notify();
                })),
        );
        for label in Label::ALL {
            let on = current_color.as_ref() == Some(&label);
            colours = colours.child(
                chip(format!("tags-icon-colour-{}", label.name()), on)
                    .child(
                        div()
                            .flex_none()
                            .size(theme::scaled_px(12.))
                            .rounded(theme::R_FULL)
                            .bg(gpui::rgb(label.rgb())),
                    )
                    .child(
                        div()
                            .text_size(theme::fs_13())
                            .text_color(theme::text())
                            .child(label.name().into_owned()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(edit) = &mut this.tags_edit {
                            match &mut edit.icon {
                                Some(FolderIcon::Glyph { color, .. }) => {
                                    *color = Some(label.clone())
                                }
                                _ => {
                                    edit.icon = Some(FolderIcon::Glyph {
                                        glyph: "folder".to_owned(),
                                        color: Some(label.clone()),
                                    });
                                }
                            }
                        }
                        cx.notify();
                    })),
            );
        }
        let file_row = div()
            .flex()
            .items_center()
            .gap(theme::s_8())
            .child(
                chip(
                    "tags-icon-file".to_owned(),
                    matches!(edit.icon, Some(FolderIcon::File { .. })),
                )
                .child(
                    div()
                        .text_size(theme::fs_13())
                        .text_color(theme::text())
                        .child(t!("tags.icon_file").into_owned()),
                )
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.pick_folder_icon_file(window, cx);
                })),
            )
            .children(match &edit.icon {
                Some(FolderIcon::File { path }) => Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(theme::s_8())
                        .child(crate::folder_icon::render(
                            &FolderIcon::File { path: path.clone() },
                            theme::icon(),
                        ))
                        .child(
                            div()
                                .text_size(theme::fs_12())
                                .text_color(theme::text_muted())
                                .child(path.display().to_string()),
                        ),
                ),
                _ => None,
            });
        div()
            .flex()
            .flex_col()
            .gap(theme::s_8())
            .child(glyphs)
            .child(colours)
            .child(file_row)
            .into_any_element()
    }

    /// "Choose image…": the system file dialog (.ico/.png) on a
    /// background thread, like the other pickers; the pick lands in the
    /// dialog's icon and is saved with Save.
    fn pick_folder_icon_file(&mut self, window: &Window, cx: &mut Context<Self>) {
        let request = crate::shell::PickRequest {
            title: t!("tags.icon_file_title").into_owned(),
            filter_name: t!("tags.icon_file_filter").into_owned(),
            patterns: "*.ico;*.png".to_owned(),
            folder: self.current_path().map(PathBuf::from),
            folders: false,
        };
        let shell = std::sync::Arc::clone(&self.services.shell);
        let owner = Self::owner_from(window);
        let (tx, rx) = flume::bounded(1);
        super::spawn_thread("pick-folder-icon", move || {
            let _ = tx.send(shell.pick_file(&request, owner).ok().flatten());
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Some(path)) = rx.recv_async().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(edit) = &mut this.tags_edit {
                        edit.icon = Some(FolderIcon::File { path });
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Create / edit / delete own colour labels (unlimited): name +
    /// hex/RGB colour, with preset dots as a quick picker.
    fn custom_label_editor(
        &self,
        edit: &TagsEdit,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let labels = TagStore::global(cx).read(cx).labels().to_vec();
        let mut col = div().flex().flex_col().gap(theme::s_4());
        for custom in &labels {
            let id_edit = custom.id.clone();
            let id_del = custom.id.clone();
            let name = custom.name.clone();
            let hex = format!("#{:06X}", custom.rgb);
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex_none()
                            .size(theme::scaled_px(12.))
                            .rounded(theme::R_FULL)
                            .bg(gpui::rgb(custom.rgb)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme::fs_13())
                            .text_color(theme::text())
                            .child(format!("{} {}", custom.name, hex)),
                    )
                    .child(
                        div()
                            .id(gpui::ElementId::Name(
                                format!("label-edit-{id_edit}").into(),
                            ))
                            .cursor_pointer()
                            .px(theme::s_8())
                            .py(theme::s_4())
                            .rounded(theme::R_FULL)
                            .border_1()
                            .border_color(theme::line())
                            .text_size(theme::fs_12())
                            .text_color(theme::text())
                            .child("Edit")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(edit) = &mut this.tags_edit {
                                    edit.editing_label = Some(id_edit.clone());
                                    edit.label_name
                                        .update(cx, |i, cx| i.set_text(name.clone(), cx));
                                    edit.label_hex
                                        .update(cx, |i, cx| i.set_text(hex.clone(), cx));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id(gpui::ElementId::Name(format!("label-del-{id_del}").into()))
                            .cursor_pointer()
                            .px(theme::s_8())
                            .py(theme::s_4())
                            .rounded(theme::R_FULL)
                            .border_1()
                            .border_color(theme::line())
                            .text_size(theme::fs_12())
                            .text_color(theme::text())
                            .child("Delete")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                TagStore::global(cx)
                                    .update(cx, |store, cx| store.delete_label(&id_del, cx));
                                if let Some(edit) = &mut this.tags_edit
                                    && edit.label.as_ref().is_some_and(|l| l.is_custom(&id_del))
                                {
                                    edit.label = None;
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        let presets = [
            0xE03A3Au32,
            0xE87A1E,
            0xD9A404,
            0x2E9E4F,
            0x2B6CD9,
            0x7C3AED,
            0xEC4899,
            0x14B8A6,
            0x000000,
            0xFFFFFF,
        ];
        let mut dots = div().flex().flex_wrap().gap(theme::s_8());
        for rgb in presets {
            dots = dots.child(
                div()
                    .id(gpui::ElementId::Name(
                        format!("label-preset-{rgb:06X}").into(),
                    ))
                    .size(theme::scaled_px(18.))
                    .rounded(theme::R_FULL)
                    .bg(gpui::rgb(rgb))
                    .border_1()
                    .border_color(theme::line())
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(edit) = &this.tags_edit {
                            edit.label_hex
                                .update(cx, |i, cx| i.set_text(format!("#{rgb:06X}"), cx));
                        }
                        cx.notify();
                    })),
            );
        }
        col.child(
            div()
                .flex()
                .gap(theme::s_8())
                .child(div().flex_1().child(field(&edit.label_name, window, cx)))
                .child(
                    div()
                        .w(theme::scaled_px(150.))
                        .child(field(&edit.label_hex, window, cx)),
                )
                .child(
                    div()
                        .id("label-add")
                        .cursor_pointer()
                        .px(theme::s_12())
                        .py(theme::s_4())
                        .rounded(theme::R_FULL)
                        .bg(theme::wash_strong())
                        .border_1()
                        .border_color(theme::line_strong())
                        .text_size(theme::fs_13())
                        .text_color(theme::text())
                        .child(if edit.editing_label.is_some() {
                            "Save label"
                        } else {
                            "Add label"
                        })
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            let Some(edit) = &this.tags_edit else { return };
                            let name = edit.label_name.read(cx).text().trim().to_owned();
                            let Some(rgb) = parse_colour(edit.label_hex.read(cx).text()) else {
                                return;
                            };
                            if name.is_empty() {
                                return;
                            }
                            let label = CustomLabel {
                                id: edit.editing_label.clone().unwrap_or_default(),
                                name,
                                rgb,
                            };
                            TagStore::global(cx)
                                .update(cx, |store, cx| store.upsert_label(label.clone(), cx));
                            if let Some(edit) = &mut this.tags_edit {
                                // Select the new/edited label (find its stored id).
                                let stored = TagStore::global(cx)
                                    .read(cx)
                                    .labels()
                                    .iter()
                                    .find(|l| l.name == label.name && l.rgb == label.rgb)
                                    .cloned();
                                if let Some(stored) = stored {
                                    edit.label = Some(Label::Custom(stored));
                                }
                                edit.editing_label = None;
                                edit.label_name
                                    .update(cx, |i, cx| i.set_text(String::new(), cx));
                            }
                            cx.notify();
                        })),
                ),
        )
        .child(dots)
        .into_any_element()
    }

    fn close_tags_edit(&mut self, cx: &mut Context<Self>) {
        self.tags_edit = None;
        cx.notify();
    }

    /// Save: the entry as edited, on every target (empty clears them).
    fn save_tags_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &self.tags_edit else {
            return;
        };
        let base = TagEntry {
            label: edit.label.clone(),
            icon: None,
            tags: parse_tags(edit.tags.read(cx).text()),
            note: edit.note.read(cx).text().trim().to_owned(),
        };
        let targets = edit.targets.clone();
        let folders = edit.folders.clone();
        let icon = edit.icon.clone();
        TagStore::global(cx).update(cx, |store, cx| {
            // Files keep no icon; folders take the picked one (or none,
            // which is the reset). Saving with everything cleared removes
            // the entry, icon included.
            let files: Vec<PathBuf> = targets
                .iter()
                .filter(|path| !folders.contains(path))
                .cloned()
                .collect();
            if !files.is_empty() {
                store.set(&files, &base, cx);
            }
            if !folders.is_empty() {
                let entry = TagEntry {
                    icon,
                    ..base.clone()
                };
                store.set(&folders, &entry, cx);
            }
        });
        self.close_tags_edit(cx);
    }

    /// The dialog over the window, while it is open.
    pub(super) fn render_tags_edit(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let edit = self.tags_edit.as_ref()?;
        let viewport = window.viewport_size();
        let dialog = Dialog::new(
            "tags-edit",
            t!("tags.title", count = edit.targets.len()).into_owned(),
        )
        .width(DialogWidth::Form)
        .viewport(viewport)
        .key_context(CONTEXT)
        .focus_scope(&edit.focus)
        .on_action(cx.listener(|this, _: &TagsDialogCancel, _, cx| {
            this.close_tags_edit(cx);
        }))
        .on_dismiss(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.close_tags_edit(cx);
        }))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(theme::s_12())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme::s_4())
                        .child(label(t!("tags.label").into_owned()))
                        .child(label_swatches(edit.label.clone(), cx))
                        .child(self.custom_label_editor(edit, window, cx)),
                )
                .children((!edit.folders.is_empty()).then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme::s_4())
                        .child(label(t!("tags.icon").into_owned()))
                        .child(self.folder_icon_picker(edit, cx))
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme::s_4())
                        .child(label(t!("tags.tags").into_owned()))
                        .child(field(&edit.tags, window, cx)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme::s_4())
                        .child(label(t!("tags.note").into_owned()))
                        .child(field(&edit.note, window, cx)),
                )
                .child(
                    div()
                        .text_size(theme::fs_12())
                        .text_color(theme::text_muted())
                        .child(t!("tags.note_text").into_owned()),
                ),
        )
        .buttons(DialogButtons::new(
            Button::new("tags-edit-cancel", t!("confirm.cancel").into_owned())
                .key_stop()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_tags_edit(cx);
                })),
            Button::new("tags-edit-save", t!("tags.save").into_owned())
                .variant(crate::components::ButtonVariant::Primary)
                .key_stop()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.save_tags_edit(cx);
                })),
        ));
        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(dialog))
                .with_priority(2)
                .into_any_element(),
        )
    }
}

/// The colour label picker: a "none" swatch and one dot per label, the
/// picked one ringed. Shared with Properties' card through
/// [`label_swatches_with`].
pub(crate) fn label_swatches(
    current: Option<Label>,
    cx: &mut Context<Explorer>,
) -> gpui::AnyElement {
    let weak = cx.weak_entity();
    let custom = TagStore::global(cx).read(cx).labels().to_vec();
    label_swatches_with(current, &custom, move |picked, cx| {
        let _ = weak.update(cx, |this, cx| {
            if let Some(edit) = &mut this.tags_edit {
                edit.label = picked;
            }
            cx.notify();
        });
    })
}

/// [`label_swatches`] with the pick handed to `pick`.
pub(crate) fn label_swatches_with(
    current: Option<Label>,
    custom: &[CustomLabel],
    pick: impl Fn(Option<Label>, &mut gpui::App) + Clone + 'static,
) -> gpui::AnyElement {
    use crate::a11y::A11yExt as _;
    let mut row = div().flex().flex_wrap().items_center().gap(theme::s_8());
    // No label: a hollow swatch with a slash of text beside it.
    let pick_none = pick.clone();
    row = row.child(
        div()
            .id("tags-label-none")
            .a11y_lazy(gpui::Role::RadioButton, || {
                t!("tags.label_none").into_owned()
            })
            .aria_toggled(crate::a11y::toggled(current.is_none()))
            .px(theme::s_12())
            .py(theme::s_4())
            .rounded(theme::R_FULL)
            .border_1()
            .border_color(if current.is_none() {
                theme::line_strong()
            } else {
                theme::line()
            })
            .bg(if current.is_none() {
                theme::wash_strong()
            } else {
                theme::wash()
            })
            .text_color(theme::text())
            .cursor_pointer()
            .hover(|s| s.bg(theme::wash_strong()))
            .child(t!("tags.label_none").into_owned())
            .on_click(move |_: &ClickEvent, _, cx| pick_none(None, cx)),
    );
    let all: Vec<Label> = Label::ALL
        .into_iter()
        .chain(custom.iter().cloned().map(Label::Custom))
        .collect();
    for label in all {
        let on = current.as_ref() == Some(&label);
        let pick = pick.clone();
        let name = label.name().into_owned();
        row = row.child(
            div()
                .id(gpui::ElementId::Name(format!("tags-label-{name}").into()))
                .a11y_lazy(gpui::Role::RadioButton, move || name)
                .aria_toggled(crate::a11y::toggled(on))
                .flex()
                .items_center()
                .gap(theme::s_4())
                .px(theme::s_8())
                .py(theme::s_4())
                .rounded(theme::R_FULL)
                .border_1()
                .border_color(if on {
                    theme::line_strong()
                } else {
                    theme::line()
                })
                .bg(if on {
                    theme::wash_strong()
                } else {
                    theme::wash()
                })
                .cursor_pointer()
                .hover(|s| s.bg(theme::wash_strong()))
                .child(
                    div()
                        .flex_none()
                        .size(theme::scaled_px(12.))
                        .rounded(theme::R_FULL)
                        .bg(gpui::rgb(label.rgb())),
                )
                .child(
                    div()
                        .text_size(theme::fs_13())
                        .text_color(theme::text())
                        .child(label.name().into_owned()),
                )
                .on_click(move |_: &ClickEvent, _, cx| pick(Some(label.clone()), cx)),
        );
    }
    row.into_any_element()
}
