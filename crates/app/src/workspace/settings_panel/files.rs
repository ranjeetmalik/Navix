// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The rows about files and folders: what the list shows and how clicking and moving around
//! behave (Browsing), copying, moving and deleting (File operations), and the external copy and
//! preview programs (Integration). The page's own state here is those programs' command lines.

use std::borrow::Cow;

use gpui::{AnyElement, ClickEvent, Context, Entity, Focusable as _, Window, div, prelude::*};
use rust_i18n::t;

use super::rows::{
    card, choice, command_field, readable, set, sub_row, sub_row_with, switch, text_button,
    two_controls, under_title,
};
use super::{Page, SettingsPanel};
use crate::assets::Icon;
use crate::explorer::drop_policy::DragDefault;
use crate::settings::{NavScope, Settings, SettingsStore};
use crate::text_input::{InputEvent, TextInput};
use crate::theme;

/// A row with a switch for one on/off setting.
macro_rules! on_off_row {
    ($name:ident, $icon:expr, $title:expr, $desc:expr, $id:literal, $field:ident) => {
        pub(super) fn $name(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
            card(
                $icon,
                $title,
                $desc,
                switch($id, p.s.$field, |st| st.$field = !st.$field),
            )
        }
    };
}

/// A line of the card above, with a switch for one on/off setting.
macro_rules! on_off_line {
    ($name:ident, $title:expr, $desc:expr, $id:literal, $field:ident) => {
        pub(super) fn $name(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
            sub_row_with(
                $title,
                $desc,
                switch($id, p.s.$field, |st| st.$field = !st.$field),
            )
        }
    };
}

// Browsing › Shown items: hidden items with what else counts as hidden, then the rest.
on_off_row!(
    show_hidden,
    Icon::EyeOff,
    t!("settings.show_hidden"),
    None,
    "show-hidden",
    show_hidden
);
on_off_line!(
    hide_dotfiles,
    t!("settings.hide_dotfiles"),
    Some(t!("settings.hide_dotfiles_desc")),
    "hide-dotfiles",
    hide_dotfiles
);
on_off_line!(
    show_protected,
    t!("settings.show_protected"),
    Some(t!("settings.show_protected_desc")),
    "show-protected",
    show_protected
);
on_off_row!(
    show_extensions,
    Icon::FileExt,
    t!("settings.show_extensions"),
    None,
    "show-extensions",
    show_extensions
);
on_off_line!(
    network_thumbnails,
    t!("settings.network_thumbnails"),
    Some(t!("settings.network_thumbnails_desc")),
    "network-thumbnails",
    network_thumbnails
);
on_off_row!(
    status_marks,
    Icon::VersionModified,
    t!("settings.status_marks"),
    Some(t!("settings.status_marks_desc")),
    "status-marks",
    status_marks
);
on_off_row!(
    tags,
    Icon::Tag,
    t!("tag.list"),
    Some(t!("tag.setting_desc")),
    "tags",
    tags_on
);
on_off_row!(
    folder_sizes,
    Icon::Drive,
    t!("settings.folder_sizes"),
    Some(t!("settings.folder_sizes_desc")),
    "folder-sizes",
    folder_sizes
);

/// "Show thumbnails"; network locations have a line of their own under it.
pub(super) fn thumbnails(p: &Page<'_>, cx: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Image,
        t!("settings.show_thumbnails"),
        Some(t!("settings.show_thumbnails_desc")),
        thumbnail_controls(p.s, cx),
    )
}

/// "Show thumbnails": the switch, with "Clear cache (size)" beside it while the cache holds
/// anything (the size is counted at startup, off the UI thread).
fn thumbnail_controls(s: &Settings, cx: &mut Context<SettingsPanel>) -> AnyElement {
    let toggle = switch("show-thumbnails", s.show_thumbnails, |st| {
        st.show_thumbnails = !st.show_thumbnails;
    });
    let Some(bytes) = crate::media::thumb_cache()
        .counted_disk_bytes()
        .filter(|&b| b > 0)
    else {
        return toggle;
    };
    let size = arke_core::format::format_size_base(bytes, s.decimal_sizes);
    let clear = text_button(
        "clear-thumbnail-cache",
        t!("settings.clear_thumbnail_cache", size = size),
        cx.listener(|_, _: &ClickEvent, _, cx| SettingsPanel::clear_thumbnail_cache(cx)),
    );
    two_controls(clear, theme::s_12(), toggle)
}

// Browsing › Clicking and navigating.
on_off_row!(
    single_click,
    Icon::ArrowRight,
    t!("settings.single_click"),
    Some(t!("settings.single_click_desc")),
    "single-click",
    single_click
);

/// While single clicks open (`registry.rs`), whether resting the pointer selects (#46).
pub(super) fn point_to_select(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    sub_row(
        t!("settings.point_to_select"),
        switch("point-to-select", p.s.point_to_select, |st| {
            st.point_to_select = !st.point_to_select;
        }),
    )
}

on_off_row!(
    archives_as_folders,
    Icon::Zip,
    t!("settings.archives_as_folders"),
    Some(t!("settings.archives_as_folders_desc")),
    "archives-as-folders",
    archives_as_folders
);

// What the list shows of the selection: the check boxes, and under them the item count with the
// selection's summary in the status row under the list (#528).
on_off_row!(
    selection_boxes,
    Icon::Check,
    t!("settings.checkboxes"),
    Some(t!("settings.checkboxes_desc")),
    "show-checkboxes",
    show_checkboxes
);
// A row of its own: as a line under "Show check boxes" it read like an option of them.
on_off_row!(
    status_chip,
    Icon::Info,
    t!("settings.status_chip"),
    None,
    "status-chip",
    status_chip
);
on_off_row!(
    double_click_up,
    Icon::ArrowUp,
    t!("settings.double_click_up"),
    None,
    "double-click-up",
    double_click_up
);

/// What back and forward move through.
pub(super) fn nav_scope_options() -> [(NavScope, Cow<'static, str>); 2] {
    [
        (NavScope::AcrossTabs, t!("settings.nav_scope_across")),
        (NavScope::WithinTab, t!("settings.nav_scope_within")),
    ]
}

pub(super) fn nav_scope(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::ArrowLeft,
        t!("settings.nav_scope"),
        Some(t!("settings.nav_scope_desc")),
        choice(
            "nav-scope",
            &nav_scope_options(),
            p.s.nav_scope,
            |st, v| st.nav_scope = v,
            p.ui,
        ),
    )
}

on_off_line!(
    swipe_nav,
    t!("settings.swipe_nav"),
    Some(t!("settings.swipe_nav_desc")),
    "swipe-nav",
    swipe_nav
);
on_off_line!(
    preview_auto_hide,
    t!("settings.preview_auto_hide"),
    Some(t!("settings.preview_auto_hide_desc")),
    "preview-auto-hide",
    preview_auto_hide
);
on_off_row!(
    preview_pane,
    Icon::Preview,
    t!("settings.preview"),
    Some(t!("settings.preview_desc")),
    "preview",
    preview_pane
);

// File operations › Copy and move.

/// What a drag with no key held does.
pub(super) fn drag_default_options() -> [(DragDefault, Cow<'static, str>); 2] {
    [
        (DragDefault::Explorer, t!("settings.drag_default_explorer")),
        (DragDefault::Copy, t!("settings.drag_default_copy")),
    ]
}

/// The onboarding's Total / Double Commander preset sets this too; here it can be changed back
/// without redoing the setup.
pub(super) fn drag_default(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Copy,
        t!("settings.drag_default"),
        None,
        choice(
            "drag-default",
            &drag_default_options(),
            p.s.drag_default,
            |st, v| st.drag_default = v,
            p.ui,
        ),
    )
}

on_off_row!(
    fast_copy,
    Icon::Bolt,
    t!("settings.fast_copy"),
    Some(t!("settings.fast_copy_desc")),
    "fast-copy",
    fast_copy
);
on_off_row!(
    queue_same_drive,
    Icon::Drive,
    t!("settings.queue_same_drive"),
    Some(t!("settings.queue_same_drive_desc")),
    "queue-same-drive",
    queue_same_drive
);
on_off_row!(
    verify_copies,
    Icon::Check,
    t!("settings.verify_copies"),
    Some(t!("settings.verify_copies_desc")),
    "verify-copies",
    verify_copies
);

// File operations › Delete and rename.
on_off_row!(
    fast_recycle,
    Icon::Bolt,
    t!("settings.fast_recycle"),
    Some(t!("settings.fast_recycle_desc")),
    "fast-recycle",
    fast_recycle
);
on_off_row!(
    confirm_recycle,
    Icon::Trash,
    t!("settings.confirm_recycle"),
    Some(t!("settings.confirm_recycle_desc")),
    "confirm-recycle",
    confirm_recycle
);
on_off_row!(
    warn_extension,
    Icon::Rename,
    t!("settings.warn_extension"),
    None,
    "warn-extension",
    warn_extension_change
);

// Integration › Preview and file operations (NAVIX 1.1.7): one simple
// card each, OneCommander-style — a dropdown, a status line and a
// download link — instead of the old "Other programs" command fields
// with their worked examples. The command fields themselves stay,
// collapsed under "Advanced: custom commands" at the bottom.

/// What the external copy program's empty field shows: its syntax by example (`external.rs`).
pub(super) const COPY_PLACEHOLDER: &str = if cfg!(windows) {
    "program.exe {op} {sources} {dest}"
} else {
    "program {op} {sources} {dest}"
};
/// The same for the external preview program.
pub(super) const PREVIEW_PLACEHOLDER: &str = if cfg!(windows) {
    "program.exe {file}"
} else {
    "program {file}"
};
/// What the external preview program's empty message field shows: the pipe's line by example.
pub(super) const SWITCH_PLACEHOLDER: &str = "Switch|{file}";

use crate::copy_handler::CopyHandler;
use crate::preview_handler::PreviewHandler;

/// The preview handlers as the dropdown lists them.
pub(super) fn preview_handler_options() -> [(PreviewHandler, Cow<'static, str>); 3] {
    [
        (PreviewHandler::Builtin, Cow::Borrowed("Built-in")),
        (PreviewHandler::QuickLook, Cow::Borrowed("QuickLook")),
        (PreviewHandler::Seer, Cow::Borrowed("Seer")),
    ]
}

/// The file-operations handlers as the dropdown lists them.
pub(super) fn copy_handler_options() -> [(CopyHandler, Cow<'static, str>); 6] {
    [
        (CopyHandler::NavixDefault, Cow::Borrowed("Default NAVIX")),
        (
            CopyHandler::WindowsExplorer,
            Cow::Borrowed("Default Windows"),
        ),
        (CopyHandler::TeraCopy, Cow::Borrowed("TeraCopy")),
        (CopyHandler::Ultracopier, Cow::Borrowed("Ultracopier")),
        (CopyHandler::FastCopy, Cow::Borrowed("FastCopy")),
        (CopyHandler::Custom, Cow::Borrowed("Custom (advanced)")),
    ]
}

/// A "Download from source" link to `url`, or nothing without one.
/// It only opens the program's own page; NAVIX installs nothing.
fn download_link(id: &'static str, url: Option<&'static str>) -> AnyElement {
    match url {
        Some(url) => crate::components::Link::new(id, "Download from source".to_owned())
            .key_stop()
            .text_size(theme::fs_12())
            .on_click(move |_, _, cx| {
                super::super::update_page::open_url(url, cx);
            })
            .into_any_element(),
        None => div().into_any_element(),
    }
}

/// One status line under a handler dropdown: what detection found
/// (background, `check_handlers`), the download link for a separate
/// program, and "Check again" to re-detect after installing one.
fn status_line(text: String, download: AnyElement, cx: &mut Context<SettingsPanel>) -> AnyElement {
    div()
        .pl(under_title())
        .pr(theme::s_16())
        .pb(theme::s_12())
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(theme::s_12())
        .gap_y(theme::s_4())
        .child(
            div()
                .text_size(theme::fs_12())
                .text_color(theme::text_subtle())
                .child(readable(text)),
        )
        .child(download)
        .child(text_button(
            "handlers-check-again",
            "Check again",
            cx.listener(|this, _: &ClickEvent, _, cx| this.check_handlers(cx)),
        ))
        .into_any_element()
}

/// "Preview window": the Spacebar switch. Esc or Space again closes
/// the preview, whichever handler shows it.
pub(super) fn preview_window(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    card(
        Icon::Preview,
        "Preview window",
        Some(Cow::Borrowed(
            "Spacebar previews the selected item. Esc or Space again closes it.",
        )),
        switch("preview-spacebar", p.s.preview_spacebar, |st| {
            st.preview_spacebar = !st.preview_spacebar;
        }),
    )
}

/// Which program Space previews with.
pub(super) fn preview_handler(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    sub_row_with(
        Cow::Borrowed("Preview with"),
        Some(Cow::Borrowed(
            "QuickLook and Seer must be installed and running \
             (Space starts them if they are installed but not running).",
        )),
        choice(
            "preview-handler",
            &preview_handler_options(),
            p.s.preview_handler,
            |st, v| st.preview_handler = v,
            p.ui,
        ),
    )
}

/// The chosen preview handler's status: detected or not, its licence,
/// and where to download it.
pub(super) fn preview_status(p: &Page<'_>, cx: &mut Context<SettingsPanel>) -> AnyElement {
    let handler = p.s.preview_handler;
    let text = match &p.panel.preview_statuses {
        None => "Checking what is installed…".to_owned(),
        Some(statuses) => match statuses.iter().find(|s| s.handler == handler) {
            Some(status) => format!(
                "{}: {} {}",
                handler.title(),
                status.detail,
                handler.licence_note()
            ),
            None => format!("{}: not checked yet.", handler.title()),
        },
    };
    let id = match handler {
        PreviewHandler::Builtin => "preview-download-builtin",
        PreviewHandler::QuickLook => "preview-download-quicklook",
        PreviewHandler::Seer => "preview-download-seer",
    };
    status_line(text, download_link(id, handler.download_url()), cx)
}

/// "File operations handler": which engine copies and moves go to.
/// Choosing Custom opens the advanced command fields below.
pub(super) fn copy_handler(p: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    let view = p.ui.view.clone();
    card(
        Icon::Copy,
        "File operations handler",
        Some(Cow::Borrowed(
            "Copies and moves go to this handler. A chosen program \
             that is not installed copies nothing and says so — \
             there is no silent fallback.",
        )),
        super::rows::choice_with(
            "copy-handler",
            &copy_handler_options(),
            p.s.copy_handler,
            move |value, cx| {
                set(cx, move |st| st.copy_handler = value);
                if value == CopyHandler::Custom {
                    let _ = view.update(cx, |this, cx| {
                        this.expanded.insert("advanced-commands");
                        cx.notify();
                    });
                }
            },
            None,
            p.ui,
        ),
    )
}

/// The chosen copy handler's status, its download link, and — for
/// FastCopy — what its diff copy means.
pub(super) fn copy_status(p: &Page<'_>, cx: &mut Context<SettingsPanel>) -> AnyElement {
    let handler = p.s.copy_handler;
    let mut text = if handler == CopyHandler::Custom {
        // The custom line is only parsed, never detected: cheap
        // enough to read as typed.
        crate::copy_handler::status(handler, &p.s.external_copy).describe(handler)
    } else {
        match &p.panel.copy_statuses {
            None => "Checking what is installed…".to_owned(),
            Some(statuses) => match statuses.iter().find(|(h, _)| *h == handler) {
                Some((_, status)) => status.describe(handler),
                None => format!("{}: not checked yet.", handler.label()),
            },
        }
    };
    if handler == CopyHandler::FastCopy {
        text.push_str(
            " FastCopy copies with /cmd=diff: only new or changed files are copied, \
             so a same-size, same-date file at the destination is not overwritten. \
             Moves use /cmd=move.",
        );
    }
    let id = match handler {
        CopyHandler::TeraCopy => "copy-download-teracopy",
        CopyHandler::Ultracopier => "copy-download-ultracopier",
        CopyHandler::FastCopy => "copy-download-fastcopy",
        _ => "copy-download-none",
    };
    status_line(text, download_link(id, handler.download_url()), cx)
}

/// "Advanced: custom commands", collapsed: the old external preview
/// and copy command fields, kept for a generic program of your own.
/// A generic preview command still wins over the Built-in handler;
/// the copy command is what the Custom handler runs.
pub(super) fn advanced_commands(p: &Page<'_>, cx: &mut Context<SettingsPanel>) -> AnyElement {
    let open = p.panel.expanded.contains("advanced-commands");
    let preview_focused = p.panel.preview_input.focus_handle(cx).is_focused(p.window);
    let switch_focused = p.panel.switch_input.focus_handle(cx).is_focused(p.window);
    let copy_focused = p.panel.copy_input.focus_handle(cx).is_focused(p.window);
    let body = div()
        .flex()
        .flex_col()
        .gap(theme::s_12())
        .child(
            div()
                .text_size(theme::fs_12())
                .text_color(theme::text_subtle())
                .child(readable(
                    "Only for your own program. A preview command here is used instead of \
                     the Built-in preview (QuickLook/Seer above take over from it); the \
                     copy command runs when the handler above is Custom. Placeholders: \
                     {file} for preview; {op}, {sources}, {dest} and {list} for copy. \
                     Empty: off."
                        .to_owned(),
                )),
        )
        .child(sub_row_with(
            t!("settings.external_preview"),
            cfg!(windows).then(|| t!("settings.external_preview_desc")),
            command_field((&p.panel.preview_input, preview_focused)),
        ))
        .child(sub_row_with(
            t!("settings.external_preview_switch"),
            Some(t!("settings.external_preview_switch_desc")),
            command_field((&p.panel.switch_input, switch_focused)),
        ))
        .child(sub_row_with(
            t!("settings.external_copy"),
            None,
            command_field((&p.panel.copy_input, copy_focused)),
        ))
        .into_any_element();
    super::rows::expander(
        "advanced-commands",
        Icon::Settings,
        "Advanced: custom commands",
        Cow::Borrowed("Your own preview and copy program command lines."),
        div().into_any_element(),
        open,
        body,
        cx,
    )
}

impl SettingsPanel {
    /// Detect the preview and copy handlers in the background (disk,
    /// registry, process list, Seer's pipe) and redraw with the
    /// result. Run when Integration is shown and on "Check again";
    /// never on a timer and never while a copy or preview runs.
    pub(super) fn check_handlers(&mut self, cx: &mut Context<Self>) {
        if self.handlers_checking {
            return;
        }
        self.handlers_checking = true;
        let custom = SettingsStore::global(cx)
            .read(cx)
            .settings
            .external_copy
            .clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    (
                        crate::preview_handler::statuses(),
                        crate::copy_handler::all_statuses(&custom),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.preview_statuses = Some(found.0);
                this.copy_statuses = Some(found.1);
                this.handlers_checking = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// An external program's command line: saved as typed (it is only read when a copy starts or
    /// Space is pressed); Enter and Esc return to the page.
    pub(super) fn on_command_input(
        &mut self,
        input: &Entity<TextInput>,
        event: &InputEvent,
        field: fn(&mut Settings) -> &mut String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.read(cx).committed_text().trim().to_owned();
        set(cx, move |s| {
            let line = field(s);
            if *line != text {
                *line = text;
            }
        });
        if matches!(event, InputEvent::Confirm | InputEvent::Cancel) {
            window.focus(&self.focus, cx);
        }
    }

    /// The command lines, the download route and the root-folder aliases follow the
    /// settings changed elsewhere (a reset, its undo, an import), while they don't
    /// have the keyboard.
    pub(super) fn sync_text_boxes(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (copy, preview, switch, route, aliases) = {
            let s = &SettingsStore::global(cx).read(cx).settings;
            (
                s.external_copy.clone(),
                s.external_preview.clone(),
                s.external_preview_switch.clone(),
                s.update_route.clone(),
                super::tabs_sidebar::ROOT_ALIASES
                    .iter()
                    .map(|(id, _)| s.root_aliases.get(*id).cloned().unwrap_or_default())
                    .collect::<Vec<_>>(),
            )
        };
        let mut boxes = vec![
            (self.copy_input.clone(), copy),
            (self.preview_input.clone(), preview),
            (self.switch_input.clone(), switch),
            (self.route_input.clone(), route),
        ];
        boxes.extend(self.alias_inputs.iter().cloned().zip(aliases));
        for (input, text) in boxes {
            if input.focus_handle(cx).is_focused(window) {
                continue;
            }
            input.update(cx, |input, cx| {
                if input.text() != text {
                    input.set_text(text, cx);
                }
            });
        }
    }

    pub(super) fn clear_thumbnail_cache(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let cleared = cx
                .background_spawn(async { crate::media::thumb_cache().clear() })
                .await;
            if let Err(err) = cleared {
                log::warn!("clearing the thumbnail cache: {err}");
            }
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }
}
