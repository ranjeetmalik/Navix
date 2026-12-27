//! NAVIX image tools: resize, convert, rotate/flip and strip metadata for the
//! selected images, from the context menu.
//!
//! Nothing runs until the user presses Start in the dialog. The batch then
//! works through the selected files one at a time on a single background
//! thread, reporting progress per file, and can be cancelled between files
//! (and before a file is written). Originals are never silently destroyed:
//! the default output is a copy with a suffix, an existing destination is
//! never overwritten in copy modes (a free `name (1).ext` is used instead),
//! and overwrite mode needs an explicit confirmation tick and keeps a
//! `.bak` backup of every file it replaces. Every file is written to a
//! temporary file beside its destination first and renamed into place, so a
//! failure or cancel never leaves a half-written image.
//!
//! Re-encoding decoded pixels drops EXIF and other metadata, which is how
//! "strip metadata" works; with stripping off and nothing else to change,
//! the file is copied byte for byte so its metadata survives. Animated
//! images (GIF/WebP) become their first frame when re-encoded.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use gpui::{
    App, ClickEvent, Context, Entity, FocusHandle, KeyBinding, Window, actions, anchored, deferred,
    div, point, prelude::*, px, relative,
};
use rust_i18n::t;

use super::{Explorer, spawn_thread};
use crate::components::{Button, Checkbox, Dialog, DialogButtons, DialogWidth};
use crate::net_dialog::{field, label};
use crate::op_center::OpCenter;
use crate::shell::OpProgress;
use crate::text_input::TextInput;
use crate::theme;

actions!(image_tools, [ImageToolsCancel]);

const CONTEXT: &str = "ImageTools";

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", ImageToolsCancel, Some(CONTEXT))]);
}

/// Extensions the bundled `image` decoders can read (and mostly write).
const SUPPORTED: [&str; 9] = [
    "jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff", "ico",
];

/// Whether the context menu offers Image tools for `targets`: files only,
/// at least one of them a supported image. Anything else in the selection
/// is reported as failed per file rather than silently skipped.
pub(super) fn offers(targets: &[(PathBuf, bool)]) -> bool {
    !targets.is_empty()
        && targets.iter().all(|(_, is_dir)| !is_dir)
        && targets.iter().any(|(path, _)| supported(path))
}

fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            SUPPORTED
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Resize {
    #[default]
    None,
    Percent25,
    Percent50,
    Percent75,
    Fit1920,
    Fit1280,
    Fit800,
    CustomPx,
    CustomPercent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum OutFormat {
    #[default]
    Keep,
    Jpeg,
    Png,
    WebP,
    Bmp,
}

impl OutFormat {
    fn extension(self) -> Option<&'static str> {
        match self {
            Self::Keep => None,
            Self::Jpeg => Some("jpg"),
            Self::Png => Some("png"),
            Self::WebP => Some("webp"),
            Self::Bmp => Some("bmp"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Transform {
    #[default]
    None,
    Rotate90,
    Rotate270,
    Rotate180,
    FlipH,
    FlipV,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Output {
    #[default]
    Suffix,
    Folder,
    Overwrite,
}

/// The settings one batch runs with, snapshotted from the dialog on Start.
#[derive(Clone, Debug)]
struct Settings {
    resize: Resize,
    custom_w: Option<u32>,
    custom_h: Option<u32>,
    custom_percent: Option<f32>,
    format: OutFormat,
    transform: Transform,
    strip: bool,
    output: Output,
    suffix: String,
    folder: Option<PathBuf>,
}

/// One file's outcome: its name, and the written file's name or why not.
type FileResult = (String, Result<String, String>);

enum Msg {
    Started(String),
    Done(FileResult),
    Finished { cancelled: bool },
}

enum Phase {
    Editing,
    Running {
        done: usize,
        current: String,
        results: Vec<FileResult>,
        cancel: Arc<AtomicBool>,
        /// Its row in the operations queue (id + progress).
        op: (u64, Arc<OpProgress>),
    },
    Done {
        results: Vec<FileResult>,
        cancelled: bool,
    },
}

/// The dialog's state, held by the pane while it is open.
pub(super) struct ImageTools {
    targets: Vec<PathBuf>,
    resize: Resize,
    format: OutFormat,
    transform: Transform,
    strip: bool,
    output: Output,
    overwrite_ok: bool,
    width: Entity<TextInput>,
    height: Entity<TextInput>,
    percent: Entity<TextInput>,
    suffix: Entity<TextInput>,
    folder: Entity<TextInput>,
    focus: FocusHandle,
    resize_focus: FocusHandle,
    format_focus: FocusHandle,
    transform_focus: FocusHandle,
    output_focus: FocusHandle,
    error: Option<String>,
    phase: Phase,
}

impl Explorer {
    /// Context menu › Image tools: opens the dialog for the menu's targets.
    pub(crate) fn open_image_tools(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("preview_tools")
        {
            return;
        }
        let input = |placeholder: &str, text: &str, cx: &mut Context<Self>| {
            let text = text.to_owned();
            cx.new(|cx| {
                let mut input = TextInput::new(placeholder.to_owned(), cx).key_stop();
                if !text.is_empty() {
                    input.set_text(text, cx);
                }
                input
            })
        };
        let resize_focus = cx.focus_handle();
        window.focus(&resize_focus, cx);
        self.image_tools = Some(ImageTools {
            targets: targets.iter().map(|(path, _)| path.clone()).collect(),
            resize: Resize::None,
            format: OutFormat::Keep,
            transform: Transform::None,
            strip: true,
            output: Output::Suffix,
            overwrite_ok: false,
            width: input("1920", "", cx),
            height: input("1080", "", cx),
            percent: input("50", "50", cx),
            suffix: input("_edited", "_edited", cx),
            folder: input(&t!("image_tools.folder_hint").into_owned(), "", cx),
            focus: cx.focus_handle(),
            resize_focus,
            format_focus: cx.focus_handle(),
            transform_focus: cx.focus_handle(),
            output_focus: cx.focus_handle(),
            error: None,
            phase: Phase::Editing,
        });
        cx.notify();
    }

    fn close_image_tools(&mut self, cx: &mut Context<Self>) {
        // While running, closing the dialog cancels the batch first: the
        // thread checks the flag between files and before writing.
        if let Some(tools) = &self.image_tools
            && let Phase::Running { cancel, op, .. } = &tools.phase
        {
            cancel.store(true, Ordering::Relaxed);
            op.1.request_cancel();
            crate::op_queue::wake();
        }
        self.image_tools = None;
        cx.notify();
    }

    fn cancel_image_tools(&mut self, cx: &mut Context<Self>) {
        if let Some(tools) = &mut self.image_tools
            && let Phase::Running { cancel, op, .. } = &tools.phase
        {
            cancel.store(true, Ordering::Relaxed);
            op.1.request_cancel();
            crate::op_queue::wake();
            cx.notify();
            return;
        }
        self.close_image_tools(cx);
    }

    /// Start: validate the fields, then run the batch on one background
    /// thread, taking its per-file progress back on a task.
    #[expect(
        clippy::too_many_lines,
        reason = "settings, queue registration and the batch thread, in order"
    )]
    fn start_image_tools(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &mut self.image_tools else {
            return;
        };
        let settings = match tools.settings(cx) {
            Ok(settings) => settings,
            Err(error) => {
                tools.error = Some(error);
                cx.notify();
                return;
            }
        };
        let targets = tools.targets.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        // The batch runs as a job in the operations queue: sequential
        // with large transfers on the same drive, pausable and
        // cancellable from the queue panel as well as here.
        let subject = targets.first().map(|path| (file_name(path), targets.len()));
        let (op_id, progress) = OpCenter::begin(cx, "op.image_tools", subject);
        progress.set_work_total(targets.len() as u64, false);
        let serialize = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .queue_same_drive;
        let shell = Arc::clone(&self.services.shell);
        tools.error = None;
        tools.phase = Phase::Running {
            done: 0,
            current: String::new(),
            results: Vec::new(),
            cancel: Arc::clone(&cancel),
            op: (op_id, Arc::clone(&progress)),
        };
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("image-tools", move || {
            let turn = crate::op_queue::enter_paths(
                &*shell,
                &targets,
                crate::op_queue::Load::Sized,
                serialize,
                &progress,
                || {
                    targets
                        .iter()
                        .map(|path| std::fs::metadata(path).map_or(u64::MAX, |m| m.len()))
                        .sum::<u64>()
                        <= crate::op_queue::SMALL_TRANSFER
                },
            );
            let mut cancelled = turn.is_none();
            if turn.is_some() {
                for (ix, path) in targets.iter().enumerate() {
                    progress.wait_if_paused();
                    if cancel.load(Ordering::Relaxed) || progress.cancel.load(Ordering::Relaxed) {
                        cancelled = true;
                        break;
                    }
                    let name = file_name(path);
                    progress.set_current(name.clone(), 0);
                    let _ = tx.send(Msg::Started(name.clone()));
                    let result = process_one(path, &settings, &cancel).map(|dest| file_name(&dest));
                    if (cancel.load(Ordering::Relaxed) || progress.cancel.load(Ordering::Relaxed))
                        && result.as_ref().is_err_and(|e| e == CANCELLED)
                    {
                        cancelled = true;
                        break;
                    }
                    progress.done.store((ix + 1) as u64, Ordering::Relaxed);
                    progress.add_work_done(1);
                    let _ = tx.send(Msg::Done((name, result)));
                }
            }
            if cancel.load(Ordering::Relaxed) || progress.cancel.load(Ordering::Relaxed) {
                cancelled = true;
            }
            progress.clear_current();
            let _ = tx.send(Msg::Finished { cancelled });
        });
        cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv_async().await {
                let live = this
                    .update(cx, |this, cx| {
                        let Some(tools) = &mut this.image_tools else {
                            return false;
                        };
                        match msg {
                            Msg::Started(name) => {
                                if let Phase::Running { current, .. } = &mut tools.phase {
                                    *current = name;
                                }
                            }
                            Msg::Done(result) => {
                                if let Phase::Running { done, results, .. } = &mut tools.phase {
                                    *done += 1;
                                    results.push(result);
                                }
                            }
                            Msg::Finished { cancelled } => {
                                let (results, op) =
                                    match std::mem::replace(&mut tools.phase, Phase::Editing) {
                                        Phase::Running { results, op, .. } => (results, Some(op.0)),
                                        _ => (Vec::new(), None),
                                    };
                                if let Some(id) = op {
                                    let failures: Vec<&String> = results
                                        .iter()
                                        .filter_map(|(_, result)| result.as_ref().err())
                                        .collect();
                                    OpCenter::finish_external(
                                        cx,
                                        id,
                                        "op.image_tools",
                                        cancelled,
                                        failures.len(),
                                        failures.first().map(|e| (*e).clone()),
                                    );
                                }
                                tools.phase = Phase::Done { results, cancelled };
                            }
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !live {
                    return;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// The dialog over the window, while it is open.
    pub(super) fn render_image_tools(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let tools = self.image_tools.as_ref()?;
        let viewport = window.viewport_size();
        let running = matches!(tools.phase, Phase::Running { .. });
        let done = matches!(tools.phase, Phase::Done { .. });
        let dialog = Dialog::new(
            "image-tools",
            t!("image_tools.title", count = tools.targets.len()).into_owned(),
        )
        .width(DialogWidth::Form)
        .viewport(viewport)
        .key_context(CONTEXT)
        .focus_scope(&tools.focus)
        .on_action(cx.listener(|this, _: &ImageToolsCancel, _, cx| {
            this.cancel_image_tools(cx);
        }))
        .on_dismiss(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
            this.close_image_tools(cx);
        }))
        .child(
            div()
                .id("image-tools-body")
                .max_h(theme::scaled_px(560.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(theme::s_12())
                .children(tools.body(window, cx)),
        )
        .buttons(DialogButtons::new(
            Button::new(
                "image-tools-cancel",
                if running {
                    t!("image_tools.cancel_batch").into_owned()
                } else if done {
                    t!("image_tools.close").into_owned()
                } else {
                    t!("confirm.cancel").into_owned()
                },
            )
            .key_stop()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.cancel_image_tools(cx);
            })),
            Button::new(
                "image-tools-start",
                if done {
                    t!("image_tools.close").into_owned()
                } else {
                    t!("image_tools.start").into_owned()
                },
            )
            .variant(crate::components::ButtonVariant::Primary)
            .disabled(running)
            .key_stop()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if matches!(
                    this.image_tools.as_ref().map(|t| &t.phase),
                    Some(Phase::Done { .. })
                ) {
                    this.close_image_tools(cx);
                } else {
                    this.start_image_tools(cx);
                }
            })),
        ));
        Some(
            deferred(anchored().position(point(px(0.), px(0.))).child(dialog))
                .with_priority(2)
                .into_any_element(),
        )
    }
}

impl ImageTools {
    /// The dialog fields as a batch settings snapshot, or what to fix.
    fn settings(&self, cx: &App) -> Result<Settings, String> {
        let parse_u32 = |input: &Entity<TextInput>| -> Option<u32> {
            input.read(cx).text().trim().parse().ok().filter(|n| *n > 0)
        };
        let (custom_w, custom_h, custom_percent) = match self.resize {
            Resize::CustomPx => {
                let (w, h) = (parse_u32(&self.width), parse_u32(&self.height));
                if w.is_none() && h.is_none() {
                    return Err(t!("image_tools.need_size").into_owned());
                }
                (w, h, None)
            }
            Resize::CustomPercent => {
                let percent: Option<f32> = self
                    .percent
                    .read(cx)
                    .text()
                    .trim()
                    .trim_end_matches('%')
                    .parse()
                    .ok()
                    .filter(|p| *p > 0. && *p <= 1000.);
                match percent {
                    Some(p) => (None, None, Some(p)),
                    None => return Err(t!("image_tools.need_percent").into_owned()),
                }
            }
            _ => (None, None, None),
        };
        let folder = match self.output {
            Output::Folder => {
                let text = self.folder.read(cx).text().trim().to_owned();
                if text.is_empty() {
                    return Err(t!("image_tools.need_folder").into_owned());
                }
                Some(PathBuf::from(text))
            }
            _ => None,
        };
        if self.output == Output::Overwrite && !self.overwrite_ok {
            return Err(t!("image_tools.need_overwrite_ok").into_owned());
        }
        Ok(Settings {
            resize: self.resize,
            custom_w,
            custom_h,
            custom_percent,
            format: self.format,
            transform: self.transform,
            strip: self.strip,
            output: self.output,
            suffix: self.suffix.read(cx).text().trim().to_owned(),
            folder,
        })
    }

    fn body(&self, window: &Window, cx: &mut Context<Explorer>) -> Vec<gpui::AnyElement> {
        match &self.phase {
            Phase::Running {
                done,
                current,
                results,
                ..
            } => vec![
                progress_line(*done, self.targets.len(), current),
                results_list(results),
            ],
            Phase::Done { results, cancelled } => {
                let ok = results.iter().filter(|(_, r)| r.is_ok()).count();
                vec![
                    div()
                        .text_color(theme::text())
                        .child(if *cancelled {
                            t!(
                                "image_tools.summary_cancelled",
                                ok = ok,
                                total = self.targets.len()
                            )
                            .into_owned()
                        } else {
                            t!("image_tools.summary", ok = ok, total = self.targets.len())
                                .into_owned()
                        })
                        .into_any_element(),
                    results_list(results),
                ]
            }
            Phase::Editing => self.editing(window, cx),
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the dialog's sections in the order they are drawn"
    )]
    fn editing(&self, window: &Window, cx: &mut Context<Explorer>) -> Vec<gpui::AnyElement> {
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        rows.push(section(
            t!("image_tools.resize").into_owned(),
            choice_row(
                cx,
                "image-tools-resize",
                &self.resize_focus,
                &[
                    (Resize::None, t!("image_tools.original").into_owned()),
                    (Resize::Percent25, "25%".into()),
                    (Resize::Percent50, "50%".into()),
                    (Resize::Percent75, "75%".into()),
                    (Resize::Fit1920, "1920 × 1080".into()),
                    (Resize::Fit1280, "1280 × 720".into()),
                    (Resize::Fit800, "800 × 600".into()),
                    (Resize::CustomPx, t!("image_tools.custom_px").into_owned()),
                    (
                        Resize::CustomPercent,
                        t!("image_tools.custom_percent").into_owned(),
                    ),
                ],
                self.resize,
                |tools, value| tools.resize = value,
            ),
        ));
        if self.resize == Resize::CustomPx {
            rows.push(
                div()
                    .flex()
                    .items_end()
                    .gap(theme::s_8())
                    .child(labeled_input(
                        t!("image_tools.width").into_owned(),
                        &self.width,
                        window,
                        cx,
                    ))
                    .child(div().pb(theme::s_8()).child("×"))
                    .child(labeled_input(
                        t!("image_tools.height").into_owned(),
                        &self.height,
                        window,
                        cx,
                    ))
                    .child(
                        div()
                            .pb(theme::s_8())
                            .text_size(theme::fs_12())
                            .text_color(theme::text_muted())
                            .child(t!("image_tools.fit_note").into_owned()),
                    )
                    .into_any_element(),
            );
        }
        if self.resize == Resize::CustomPercent {
            rows.push(
                div()
                    .flex()
                    .items_end()
                    .gap(theme::s_8())
                    .child(labeled_input(
                        t!("image_tools.percent").into_owned(),
                        &self.percent,
                        window,
                        cx,
                    ))
                    .child(div().pb(theme::s_8()).child("%"))
                    .into_any_element(),
            );
        }
        rows.push(section(
            t!("image_tools.convert").into_owned(),
            choice_row(
                cx,
                "image-tools-format",
                &self.format_focus,
                &[
                    (OutFormat::Keep, t!("image_tools.keep_format").into_owned()),
                    (OutFormat::Jpeg, "JPG".into()),
                    (OutFormat::Png, "PNG".into()),
                    (OutFormat::WebP, "WebP".into()),
                    (OutFormat::Bmp, "BMP".into()),
                ],
                self.format,
                |tools, value| tools.format = value,
            ),
        ));
        rows.push(section(
            t!("image_tools.rotate_flip").into_owned(),
            choice_row(
                cx,
                "image-tools-transform",
                &self.transform_focus,
                &[
                    (Transform::None, t!("image_tools.none").into_owned()),
                    (
                        Transform::Rotate90,
                        t!("image_tools.rotate_90").into_owned(),
                    ),
                    (
                        Transform::Rotate270,
                        t!("image_tools.rotate_270").into_owned(),
                    ),
                    (
                        Transform::Rotate180,
                        t!("image_tools.rotate_180").into_owned(),
                    ),
                    (Transform::FlipH, t!("image_tools.flip_h").into_owned()),
                    (Transform::FlipV, t!("image_tools.flip_v").into_owned()),
                ],
                self.transform,
                |tools, value| tools.transform = value,
            ),
        ));
        let this = cx.weak_entity();
        rows.push(
            Checkbox::new(
                "image-tools-strip",
                t!("image_tools.strip").into_owned(),
                self.strip,
            )
            .key_stop()
            .on_toggle(move |want, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(tools) = &mut this.image_tools {
                        tools.strip = want;
                    }
                    cx.notify();
                });
            })
            .into_any_element(),
        );
        rows.push(section(
            t!("image_tools.output").into_owned(),
            choice_row(
                cx,
                "image-tools-output",
                &self.output_focus,
                &[
                    (Output::Suffix, t!("image_tools.out_suffix").into_owned()),
                    (Output::Folder, t!("image_tools.out_folder").into_owned()),
                    (
                        Output::Overwrite,
                        t!("image_tools.out_overwrite").into_owned(),
                    ),
                ],
                self.output,
                |tools, value| tools.output = value,
            ),
        ));
        match self.output {
            Output::Suffix => rows.push(labeled_input(
                t!("image_tools.suffix").into_owned(),
                &self.suffix,
                window,
                cx,
            )),
            Output::Folder => rows.push(labeled_input(
                t!("image_tools.folder").into_owned(),
                &self.folder,
                window,
                cx,
            )),
            Output::Overwrite => {
                let this = cx.weak_entity();
                rows.push(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme::s_4())
                        .child(
                            Checkbox::new(
                                "image-tools-overwrite-ok",
                                t!("image_tools.overwrite_ok").into_owned(),
                                self.overwrite_ok,
                            )
                            .key_stop()
                            .on_toggle(move |want, _, cx| {
                                let _ = this.update(cx, |this, cx| {
                                    if let Some(tools) = &mut this.image_tools {
                                        tools.overwrite_ok = want;
                                    }
                                    cx.notify();
                                });
                            }),
                        )
                        .child(
                            div()
                                .text_size(theme::fs_12())
                                .text_color(theme::text_muted())
                                .child(t!("image_tools.overwrite_note").into_owned()),
                        )
                        .into_any_element(),
                );
            }
        }
        rows.push(
            div()
                .text_size(theme::fs_12())
                .text_color(theme::text_muted())
                .child(t!("image_tools.note").into_owned())
                .into_any_element(),
        );
        if let Some(error) = &self.error {
            rows.push(crate::components::error_line(error.clone()).into_any_element());
        }
        rows
    }
}

fn section(title: String, content: gpui::AnyElement) -> gpui::AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(theme::s_4())
        .child(label(title))
        .child(content)
        .into_any_element()
}

fn labeled_input(
    title: String,
    input: &Entity<TextInput>,
    window: &Window,
    cx: &App,
) -> gpui::AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(theme::s_4())
        .child(label(title))
        .child(field(input, window, cx))
        .into_any_element()
}

/// Applying a choice value to the dialog state.
type Apply<T> = std::rc::Rc<dyn Fn(T, &mut gpui::App)>;

/// One choice of a [`choice_row`]: a radio button in all but drawing.
fn choice(text: &str, on: bool, pick: impl Fn(&mut gpui::App) + 'static) -> gpui::AnyElement {
    use crate::a11y::A11yExt as _;
    let label = text.to_owned();
    div()
        .id(gpui::ElementId::Name(
            format!("image-tools-choice-{text}").into(),
        ))
        .a11y_lazy(gpui::Role::RadioButton, move || label)
        .aria_toggled(crate::a11y::toggled(on))
        .when(on, gpui::StatefulInteractiveElement::aria_active_descendant)
        .px(theme::s_12())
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
        .text_color(theme::text())
        .cursor_pointer()
        .hover(|s| s.bg(theme::wash_strong()))
        .child(text.to_owned())
        .on_click(move |_: &ClickEvent, _, cx| pick(cx))
        .into_any_element()
}

/// A wrapping row of choices as a radio group: one Tab stop, Left/Right
/// (and Up/Down, Home, End) pick, a screen reader reads the picked choice
/// as focused and toggled. The picked choice is filled.
fn choice_row<T: Copy + PartialEq + 'static>(
    cx: &mut Context<Explorer>,
    id: &'static str,
    focus: &FocusHandle,
    choices: &[(T, String)],
    current: T,
    pick: impl Fn(&mut ImageTools, T) + Copy + 'static,
) -> gpui::AnyElement {
    use crate::a11y::A11yExt as _;
    use crate::keynav::KeyStop as _;
    let weak = cx.weak_entity();
    let apply: Apply<T> = std::rc::Rc::new(move |value: T, cx: &mut gpui::App| {
        let _ = weak.update(cx, |this, cx| {
            if let Some(tools) = &mut this.image_tools {
                pick(tools, value);
                tools.error = None;
            }
            cx.notify();
        });
    });
    let values: Vec<T> = choices.iter().map(|(value, _)| *value).collect();
    let selected = values.iter().position(|value| *value == current);
    let count = values.len();
    let tiles: Vec<gpui::AnyElement> = choices
        .iter()
        .map(|(value, text)| {
            let value = *value;
            let apply = std::rc::Rc::clone(&apply);
            choice(text, value == current, move |cx| apply(value, cx))
        })
        .collect();
    div()
        .id(id)
        .a11y(gpui::Role::RadioGroup, id.to_owned())
        .track_focus(focus)
        .key_stop()
        .on_key_down(move |event: &gpui::KeyDownEvent, _, cx| {
            if event.keystroke.modifiers.modified() || count == 0 {
                return;
            }
            let at = selected.unwrap_or(0);
            let to = match event.keystroke.key.as_str() {
                "left" | "up" => (at + count - 1) % count,
                "right" | "down" => (at + 1) % count,
                "home" => 0,
                "end" => count - 1,
                _ => return,
            };
            cx.stop_propagation();
            apply(values[to], cx);
        })
        .flex()
        .flex_wrap()
        .gap(theme::s_4())
        .children(tiles)
        .into_any_element()
}

fn progress_line(done: usize, total: usize, current: &str) -> gpui::AnyElement {
    let fraction = if total == 0 {
        0.
    } else {
        done as f32 / total as f32
    };
    div()
        .flex()
        .flex_col()
        .gap(theme::s_8())
        .child(
            div().text_color(theme::text()).child(
                t!(
                    "image_tools.progress",
                    done = done,
                    total = total,
                    name = current
                )
                .into_owned(),
            ),
        )
        .child(
            div()
                .w_full()
                .h(theme::s_8())
                .rounded(theme::R_FULL)
                .bg(theme::wash())
                .child(
                    div()
                        .w(relative(fraction.clamp(0., 1.)))
                        .h_full()
                        .rounded(theme::R_FULL)
                        .bg(theme::wash_strong()),
                ),
        )
        .into_any_element()
}

fn results_list(results: &[FileResult]) -> gpui::AnyElement {
    div()
        .id("image-tools-results")
        .max_h(theme::scaled_px(300.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(theme::s_2())
        .children(results.iter().map(|(name, result)| {
            let (mark, detail) = match result {
                Ok(dest) => ("✓", format!("{name} → {dest}")),
                Err(error) => ("✗", format!("{name}: {error}")),
            };
            div()
                .flex()
                .gap(theme::s_8())
                .text_size(theme::fs_13())
                .child(div().flex_none().child(mark))
                .child(div().min_w_0().child(detail))
        }))
        .into_any_element()
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

const CANCELLED: &str = "cancelled";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Processes one image; returns where it was written.
fn process_one(src: &Path, settings: &Settings, cancel: &AtomicBool) -> Result<PathBuf, String> {
    use image::ImageDecoder as _;
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    if !supported(src) {
        return Err(t!("image_tools.unsupported").into_owned());
    }
    let parent = src.parent().unwrap_or_else(|| Path::new("."));
    let stem = src
        .file_stem()
        .map_or_else(|| "image".into(), |s| s.to_string_lossy().into_owned());
    let src_ext = src
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let out_ext = settings
        .format
        .extension()
        .map_or(src_ext.as_str(), |ext| ext)
        .to_owned();
    let format_changed =
        out_ext != src_ext && !(matches!(src_ext.as_str(), "jpg" | "jpeg") && out_ext == "jpg");
    let dest_dir = match settings.output {
        Output::Folder => settings
            .folder
            .clone()
            .ok_or_else(|| t!("image_tools.need_folder").into_owned())?,
        _ => parent.to_path_buf(),
    };
    if settings.output == Output::Folder {
        std::fs::create_dir_all(&dest_dir).map_err(|e| format!("{}: {e}", dest_dir.display()))?;
    }
    let dest = match settings.output {
        Output::Overwrite => dest_dir.join(format!("{stem}.{out_ext}")),
        Output::Suffix => unique_path(&dest_dir, &format!("{stem}{}", settings.suffix), &out_ext),
        Output::Folder => unique_path(&dest_dir, &stem, &out_ext),
    };

    // Nothing to change and metadata kept: copy the bytes as they are.
    let verbatim = settings.resize == Resize::None
        && settings.transform == Transform::None
        && !format_changed
        && !settings.strip;
    if verbatim {
        if dest == src {
            return Ok(dest);
        }
        std::fs::copy(src, &dest).map_err(|e| e.to_string())?;
        return Ok(dest);
    }

    // Decode only this file, honouring its EXIF orientation so a rotated
    // photo stays the way it looked (the orientation tag itself is dropped
    // with the rest of the metadata on re-encode).
    let reader = image::ImageReader::open(src).map_err(|e| e.to_string())?;
    let reader = reader.with_guessed_format().map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    img = match settings.transform {
        Transform::None => img,
        Transform::Rotate90 => img.rotate90(),
        Transform::Rotate270 => img.rotate270(),
        Transform::Rotate180 => img.rotate180(),
        Transform::FlipH => img.fliph(),
        Transform::FlipV => img.flipv(),
    };
    if let Some((w, h)) = target_size(img.width(), img.height(), settings)
        && (w, h) != (img.width(), img.height())
    {
        img = img.resize_exact(w, h, image::imageops::FilterType::CatmullRom);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }

    // Encode to a temporary file beside the destination, then rename.
    let temp = dest_dir.join(format!(
        ".navix-image-{}-{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let encoded = encode(&img, &out_ext, &temp);
    if let Err(error) = encoded {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&temp);
        return Err(CANCELLED.into());
    }
    // Overwrite: keep a `.bak` of whatever is being replaced first.
    if settings.output == Output::Overwrite && dest.exists() {
        let backup = unique_backup(&dest);
        if let Err(e) = std::fs::copy(&dest, &backup) {
            let _ = std::fs::remove_file(&temp);
            return Err(format!("backup {}: {e}", backup.display()));
        }
    }
    std::fs::rename(&temp, &dest).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        e.to_string()
    })?;
    Ok(dest)
}

fn encode(img: &image::DynamicImage, ext: &str, temp: &Path) -> Result<(), String> {
    use image::ImageEncoder as _;
    let mut file = std::fs::File::create(temp).map_err(|e| e.to_string())?;
    let result = match ext {
        "jpg" | "jpeg" => {
            let rgb = flatten(img);
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 90).write_image(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
        }
        "bmp" => {
            let rgb = flatten(img);
            image::codecs::bmp::BmpEncoder::new(&mut file).write_image(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
        }
        "png" => {
            let rgba = img.to_rgba8();
            image::codecs::png::PngEncoder::new(&mut file).write_image(
                rgba.as_raw(),
                rgba.width(),
                rgba.height(),
                image::ExtendedColorType::Rgba8,
            )
        }
        "webp" => {
            let rgba = img.to_rgba8();
            image::codecs::webp::WebPEncoder::new_lossless(&mut file).write_image(
                rgba.as_raw(),
                rgba.width(),
                rgba.height(),
                image::ExtendedColorType::Rgba8,
            )
        }
        "gif" => {
            let rgba = img.to_rgba8();
            image::codecs::gif::GifEncoder::new(&mut file).encode(
                rgba.as_raw(),
                rgba.width(),
                rgba.height(),
                image::ExtendedColorType::Rgba8,
            )
        }
        "tif" | "tiff" => {
            let rgba = img.to_rgba8();
            image::codecs::tiff::TiffEncoder::new(&mut file).write_image(
                rgba.as_raw(),
                rgba.width(),
                rgba.height(),
                image::ExtendedColorType::Rgba8,
            )
        }
        "ico" => {
            let rgba = img.to_rgba8();
            image::codecs::ico::IcoEncoder::new(&mut file).write_image(
                rgba.as_raw(),
                rgba.width(),
                rgba.height(),
                image::ExtendedColorType::Rgba8,
            )
        }
        other => return Err(format!("unsupported output format: {other}")),
    };
    result.map_err(|e| e.to_string())
}

/// The image over white, for formats without transparency.
fn flatten(img: &image::DynamicImage) -> image::RgbImage {
    let rgba = img.to_rgba8();
    image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let a = u32::from(a);
        let over = |c: u8| ((u32::from(c) * a + 255 * (255 - a)) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

/// The size to resize to, aspect kept; `None` keeps the original size.
/// Fit presets only shrink; percentages and custom sizes are exact targets
/// (a single custom side scales the other with it).
fn target_size(width: u32, height: u32, settings: &Settings) -> Option<(u32, u32)> {
    let scaled = |factor: f32| {
        Some((
            ((width as f32 * factor).round() as u32).max(1),
            ((height as f32 * factor).round() as u32).max(1),
        ))
    };
    let fit = |box_w: u32, box_h: u32| {
        if width <= box_w && height <= box_h {
            return None;
        }
        let factor = (box_w as f32 / width as f32).min(box_h as f32 / height as f32);
        scaled(factor)
    };
    match settings.resize {
        Resize::None => None,
        Resize::Percent25 => scaled(0.25),
        Resize::Percent50 => scaled(0.5),
        Resize::Percent75 => scaled(0.75),
        Resize::Fit1920 => fit(1920, 1080),
        Resize::Fit1280 => fit(1280, 720),
        Resize::Fit800 => fit(800, 600),
        Resize::CustomPercent => settings.custom_percent.and_then(|p| scaled(p / 100.)),
        Resize::CustomPx => match (settings.custom_w, settings.custom_h) {
            (Some(w), Some(h)) => fit(w, h).or_else(|| Some((width.min(w), height.min(h)))),
            (Some(w), None) => scaled(w as f32 / width as f32),
            (None, Some(h)) => scaled(h as f32 / height as f32),
            (None, None) => None,
        },
    }
}

/// `dir/stem.ext`, or the first free `stem (1).ext`, `stem (2).ext`, …
fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    (1..=100_000)
        .map(|n| dir.join(format!("{stem} ({n}).{ext}")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

/// A free backup name beside `dest`: `name.ext.bak`, then `name.ext (1).bak`.
fn unique_backup(dest: &Path) -> PathBuf {
    let name = file_name(dest);
    let dir = dest.parent().unwrap_or_else(|| Path::new("."));
    let first = dir.join(format!("{name}.bak"));
    if !first.exists() {
        return first;
    }
    (1..=100_000)
        .map(|n| dir.join(format!("{name} ({n}).bak")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(resize: Resize) -> Settings {
        Settings {
            resize,
            custom_w: None,
            custom_h: None,
            custom_percent: None,
            format: OutFormat::Keep,
            transform: Transform::None,
            strip: true,
            output: Output::Suffix,
            suffix: "_edited".into(),
            folder: None,
        }
    }

    #[test]
    fn fit_presets_only_shrink_and_keep_aspect() {
        assert_eq!(
            target_size(4000, 3000, &settings(Resize::Fit1920)),
            Some((1440, 1080))
        );
        assert_eq!(target_size(800, 600, &settings(Resize::Fit1920)), None);
        assert_eq!(
            target_size(1000, 500, &settings(Resize::Percent50)),
            Some((500, 250))
        );
    }

    #[test]
    fn custom_width_scales_height() {
        let mut s = settings(Resize::CustomPx);
        s.custom_w = Some(250);
        assert_eq!(target_size(1000, 500, &s), Some((250, 125)));
    }

    #[test]
    fn batch_copy_never_overwrites_and_strips_by_reencoding() {
        let dir =
            std::env::temp_dir().join(format!("navix-image-tools-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("photo.png");
        image::RgbaImage::from_pixel(8, 4, image::Rgba([255, 0, 0, 255]))
            .save(&src)
            .unwrap();
        let cancel = AtomicBool::new(false);
        let mut s = settings(Resize::Percent50);
        s.format = OutFormat::Jpeg;
        let dest = process_one(&src, &s, &cancel).unwrap();
        assert_eq!(file_name(&dest), "photo_edited.jpg");
        // Second run takes a free name instead of overwriting the first copy.
        let dest2 = process_one(&src, &s, &cancel).unwrap();
        assert_eq!(file_name(&dest2), "photo_edited (1).jpg");
        let decoded = image::open(&dest).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (4, 2));
        // The original is untouched.
        assert_eq!(image::open(&src).unwrap().width(), 8);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
