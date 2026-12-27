// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX document tools: Compare (Feature 7), Batch convert (Feature 8)
//! and Extract text/tables (Feature 9), one dialog with three modes,
//! from the context menu and the command palette.
//!
//! Nothing runs until the user presses Start. The work then runs on one
//! background thread with per-file progress and cancel (between files,
//! and inside OCR/folder walks). Outputs are never written over a
//! source file; an existing output gets a free `name (1).ext` unless
//! the user ticks overwrite, which keeps a `.bak` of what it replaces.
//! Every output is written to a temporary file beside its destination
//! and renamed into place, so a failure or cancel never leaves a
//! half-written file.
//!
//! Honest limits, also stated in the dialog: document-to-PDF keeps the
//! text, not the exact layout; merged/split PDFs keep page content but
//! not outlines or form fields; folder compare is by path, size and
//! modified time (contents are not hashed); PDF tables are guessed
//! from column spacing; very large documents/sheets are capped by the
//! preview reader and the dialog says when.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use arke_core::doctools::convert::{ConvertOp, merge_pdfs, parse_page_range, pdf_page_count};
use arke_core::doctools::diff::{DiffKind, FileCompare, FolderDiff, TextDiff};
use arke_core::doctools::extract::{extract, extractable};
use arke_core::doctools::{table_to_csv, tables_to_tsv, tables_to_xlsx};
use gpui::{
    App, ClickEvent, Context, Entity, FocusHandle, KeyBinding, Window, actions, anchored, deferred,
    div, point, prelude::*, px, relative,
};

use super::{Explorer, spawn_thread};
use crate::components::{Button, Checkbox, Dialog, DialogButtons, DialogWidth};
use crate::net_dialog::{field, label};
use crate::text_input::TextInput;
use crate::theme;

actions!(doc_tools, [DocToolsCancel]);

const CONTEXT: &str = "DocTools";

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", DocToolsCancel, Some(CONTEXT))]);
}

/// Largest input read into memory for convert/extract/compare.
const MAX_INPUT: u64 = 50 * 1024 * 1024;
const CANCELLED: &str = "cancelled";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Compare,
    Convert,
    Extract,
}

impl Mode {
    fn title(self) -> &'static str {
        match self {
            Self::Compare => "Compare",
            Self::Convert => "Batch convert",
            Self::Extract => "Extract text/tables",
        }
    }
    fn feature(self) -> &'static str {
        match self {
            Self::Compare => "compare",
            Self::Convert => "batch_convert",
            Self::Extract => "extract_text_tables",
        }
    }
}

/// Whether the context menu offers Compare for `targets`: one item
/// (compared with the other pane / a typed path) or two items.
pub(super) fn offers_compare(targets: &[(PathBuf, bool)]) -> bool {
    (1..=2).contains(&targets.len())
}

/// Whether Batch convert can take at least one of `targets`.
pub(super) fn offers_convert(targets: &[(PathBuf, bool)]) -> bool {
    targets.iter().any(|(path, is_dir)| {
        !is_dir
            && (ConvertOp::ToPdf.accepts(&file_name(path))
                || arke_core::ocr::is_pdf(&file_name(path)))
    })
}

/// Whether Extract can take at least one of `targets`.
pub(super) fn offers_extract(targets: &[(PathBuf, bool)]) -> bool {
    targets.iter().any(|(path, is_dir)| {
        !is_dir && (extractable(&file_name(path)) || arke_core::ocr::is_ocr_image(&file_name(path)))
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ConvertChoice {
    #[default]
    ToPdf,
    MergePdfs,
    SplitPdf,
    RotatePdf,
    ResizeImage,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ExtractChoice {
    #[default]
    Text,
    TablesXlsx,
    TablesCsv,
    CopyTables,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ResizeFormat {
    #[default]
    Keep,
    Jpeg,
    Png,
    WebP,
    Bmp,
}

/// One file's outcome: its name, and the written file's name (or a note)
/// or why not.
type FileResult = (String, Result<String, String>);

/// What a compare run came to, for the summary/side-by-side view.
enum CompareOut {
    Text {
        left_name: String,
        right_name: String,
        diff: TextDiff,
        left_lines: usize,
        right_lines: usize,
        truncated: bool,
        note: Option<String>,
    },
    Binary {
        identical: bool,
        left_size: u64,
        right_size: u64,
    },
    Folder(FolderDiff),
    Note(String),
}

enum Msg {
    Started(String),
    Done(FileResult),
    Compare(Box<CompareOut>),
    CopyReady(String),
    Finished { cancelled: bool },
}

enum Phase {
    Editing,
    Running {
        done: usize,
        total: usize,
        current: String,
        results: Vec<FileResult>,
        cancel: Arc<AtomicBool>,
    },
    Done {
        results: Vec<FileResult>,
        cancelled: bool,
        compare: Option<Box<CompareOut>>,
        copy_tsv: Option<String>,
    },
}

/// The dialog's state, held by the pane while it is open.
pub(super) struct DocTools {
    mode: Mode,
    targets: Vec<PathBuf>,
    /// OCR (Feature 4) was on when the dialog opened: images and
    /// scanned PDFs may extract/compare through it.
    ocr_on: bool,
    convert: ConvertChoice,
    extract_choice: ExtractChoice,
    degrees: i64,
    split_one_file: bool,
    resize_format: ResizeFormat,
    overwrite_ok: bool,
    left: Entity<TextInput>,
    right: Entity<TextInput>,
    pages: Entity<TextInput>,
    percent: Entity<TextInput>,
    max_dim: Entity<TextInput>,
    quality: Entity<TextInput>,
    folder: Entity<TextInput>,
    merge_name: Entity<TextInput>,
    focus: FocusHandle,
    choice_focus: FocusHandle,
    error: Option<String>,
    phase: Phase,
}

impl Explorer {
    /// Context menu / palette: Compare the targets (one or two).
    pub(crate) fn open_doc_compare(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_doc_tools(Mode::Compare, targets, window, cx);
    }

    /// Context menu / palette: Batch convert the targets.
    pub(crate) fn open_batch_convert(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_doc_tools(Mode::Convert, targets, window, cx);
    }

    /// Context menu / palette: Extract text/tables from the targets.
    pub(crate) fn open_extract_text_tables(
        &mut self,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_doc_tools(Mode::Extract, targets, window, cx);
    }

    /// Command palette entry: use the selection; Compare with nothing
    /// selected compares this pane's folder with the other pane's.
    pub(crate) fn open_doc_tools_from_palette(
        &mut self,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut targets: Vec<(PathBuf, bool)> = self
            .selected_paths()
            .into_iter()
            .map(|path| {
                let is_dir = path.is_dir();
                (path, is_dir)
            })
            .collect();
        if targets.is_empty() && mode == Mode::Compare {
            if let Some(here) = self.current_path().map(Path::to_path_buf) {
                targets.push((here, true));
            }
            if let Some(peer) = self.pane.peer.clone() {
                targets.push((peer, true));
            }
        }
        if targets.is_empty() {
            self.notice.text = Some(match mode {
                Mode::Compare => "Select one or two files or folders to compare.".to_string(),
                Mode::Convert => "Select files to convert first.".to_string(),
                Mode::Extract => "Select files to extract from first.".to_string(),
            });
            cx.notify();
            return;
        }
        self.open_doc_tools(mode, &targets, window, cx);
    }

    fn open_doc_tools(
        &mut self,
        mode: Mode,
        targets: &[(PathBuf, bool)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature(mode.feature())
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
        // Compare sides: the two targets, or one target and the same
        // name in the other pane (falling back to the other pane's
        // folder, then empty for the user to type/paste).
        let (left_text, right_text) = match targets {
            [(a, _), (b, _), ..] => (a.display().to_string(), b.display().to_string()),
            [(a, _)] => {
                let peer_side = self.pane.peer.as_ref().and_then(|peer| {
                    let same_name = a.file_name().map(|name| peer.join(name));
                    match same_name {
                        Some(candidate) if candidate.exists() => Some(candidate),
                        _ => Some(peer.clone()),
                    }
                });
                (
                    a.display().to_string(),
                    peer_side.map_or_else(String::new, |p| p.display().to_string()),
                )
            }
            [] => (String::new(), String::new()),
        };
        let choice_focus = cx.focus_handle();
        window.focus(&choice_focus, cx);
        self.doc_tools = Some(DocTools {
            mode,
            targets: targets.iter().map(|(path, _)| path.clone()).collect(),
            ocr_on: self.display.ocr,
            convert: ConvertChoice::default(),
            extract_choice: ExtractChoice::default(),
            degrees: 90,
            split_one_file: false,
            resize_format: ResizeFormat::default(),
            overwrite_ok: false,
            left: input("Left file or folder path", &left_text, cx),
            right: input("Right file or folder path", &right_text, cx),
            pages: input("All pages, or e.g. 1-3,5", "", cx),
            percent: input("50", "50", cx),
            max_dim: input("Longest side in px (blank = use %)", "", cx),
            quality: input("85", "85", cx),
            folder: input("Output folder (blank = beside each file)", "", cx),
            merge_name: input("merged.pdf", "merged.pdf", cx),
            focus: cx.focus_handle(),
            choice_focus,
            error: None,
            phase: Phase::Editing,
        });
        cx.notify();
    }

    fn close_doc_tools(&mut self, cx: &mut Context<Self>) {
        if let Some(tools) = &self.doc_tools
            && let Phase::Running { cancel, .. } = &tools.phase
        {
            cancel.store(true, Ordering::Relaxed);
        }
        self.doc_tools = None;
        cx.notify();
    }

    fn cancel_doc_tools(&mut self, cx: &mut Context<Self>) {
        if let Some(tools) = &mut self.doc_tools
            && let Phase::Running { cancel, .. } = &tools.phase
        {
            cancel.store(true, Ordering::Relaxed);
            cx.notify();
            return;
        }
        self.close_doc_tools(cx);
    }

    /// Start: snapshot the fields, run on one background thread.
    fn start_doc_tools(&mut self, cx: &mut Context<Self>) {
        let Some(tools) = &mut self.doc_tools else {
            return;
        };
        let job = match tools.job(cx) {
            Ok(job) => job,
            Err(error) => {
                tools.error = Some(error);
                cx.notify();
                return;
            }
        };
        let total = job.total();
        let cancel = Arc::new(AtomicBool::new(false));
        tools.error = None;
        tools.phase = Phase::Running {
            done: 0,
            total,
            current: String::new(),
            results: Vec::new(),
            cancel: Arc::clone(&cancel),
        };
        let (tx, rx) = flume::unbounded::<Msg>();
        spawn_thread("doc-tools", move || job.run(&cancel, &tx));
        cx.spawn(async move |this, cx| {
            let mut compare: Option<Box<CompareOut>> = None;
            let mut copy_tsv: Option<String> = None;
            while let Ok(msg) = rx.recv_async().await {
                let live = this
                    .update(cx, |this, cx| {
                        let Some(tools) = &mut this.doc_tools else {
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
                            Msg::Compare(out) => compare = Some(out),
                            Msg::CopyReady(tsv) => copy_tsv = Some(tsv),
                            Msg::Finished { cancelled } => {
                                let results =
                                    match std::mem::replace(&mut tools.phase, Phase::Editing) {
                                        Phase::Running { results, .. } => results,
                                        _ => Vec::new(),
                                    };
                                tools.phase = Phase::Done {
                                    results,
                                    cancelled,
                                    compare: compare.take(),
                                    copy_tsv: copy_tsv.take(),
                                };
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
    pub(super) fn render_doc_tools(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let tools = self.doc_tools.as_ref()?;
        let viewport = window.viewport_size();
        let running = matches!(tools.phase, Phase::Running { .. });
        let done = matches!(tools.phase, Phase::Done { .. });
        let title = match tools.mode {
            Mode::Compare => "Compare".to_string(),
            Mode::Convert => format!("Batch convert ({} files)", tools.targets.len()),
            Mode::Extract => format!("Extract text/tables ({} files)", tools.targets.len()),
        };
        let dialog = Dialog::new("doc-tools", title)
            .width(DialogWidth::Form)
            .viewport(viewport)
            .key_context(CONTEXT)
            .focus_scope(&tools.focus)
            .on_action(cx.listener(|this, _: &DocToolsCancel, _, cx| {
                this.cancel_doc_tools(cx);
            }))
            .on_dismiss(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.close_doc_tools(cx);
            }))
            .child(
                div()
                    .id("doc-tools-body")
                    .max_h(theme::scaled_px(560.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(theme::s_12())
                    .children(tools.body(window, cx)),
            )
            .buttons(DialogButtons::new(
                Button::new(
                    "doc-tools-cancel",
                    if running {
                        "Cancel batch".to_string()
                    } else if done {
                        "Close".to_string()
                    } else {
                        "Cancel".to_string()
                    },
                )
                .key_stop()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.cancel_doc_tools(cx);
                })),
                Button::new(
                    "doc-tools-start",
                    if done {
                        "Close".to_string()
                    } else {
                        "Start".to_string()
                    },
                )
                .variant(crate::components::ButtonVariant::Primary)
                .disabled(running)
                .key_stop()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    if matches!(
                        this.doc_tools.as_ref().map(|t| &t.phase),
                        Some(Phase::Done { .. })
                    ) {
                        this.close_doc_tools(cx);
                    } else {
                        this.start_doc_tools(cx);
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

/// The work one Start runs, snapshotted from the dialog.
enum Job {
    Compare {
        left: PathBuf,
        right: PathBuf,
        ocr_on: bool,
    },
    Convert {
        targets: Vec<PathBuf>,
        choice: ConvertChoice,
        degrees: i64,
        split_one_file: bool,
        pages_text: String,
        percent: Option<u32>,
        max_dim: Option<u32>,
        quality: u8,
        format: Option<String>,
        folder: Option<PathBuf>,
        merge_name: String,
        overwrite_ok: bool,
    },
    Extract {
        targets: Vec<PathBuf>,
        choice: ExtractChoice,
        folder: Option<PathBuf>,
        overwrite_ok: bool,
        ocr_on: bool,
    },
}

impl Job {
    fn total(&self) -> usize {
        match self {
            Self::Compare { .. } => 1,
            Self::Convert {
                targets, choice, ..
            } => {
                if *choice == ConvertChoice::MergePdfs {
                    1
                } else {
                    targets.len()
                }
            }
            Self::Extract { targets, .. } => targets.len(),
        }
    }

    fn run(self, cancel: &AtomicBool, tx: &flume::Sender<Msg>) {
        let cancelled = match self {
            Self::Compare {
                left,
                right,
                ocr_on,
            } => {
                let _ = tx.send(Msg::Started(format!(
                    "{} ↔ {}",
                    file_name(&left),
                    file_name(&right)
                )));
                let out = run_compare(&left, &right, ocr_on, cancel);
                let _ = tx.send(Msg::Compare(Box::new(out)));
                let _ = tx.send(Msg::Done(("Compare".to_string(), Ok("done".to_string()))));
                cancel.load(Ordering::Relaxed)
            }
            Self::Convert { .. } => run_convert(self, cancel, tx),
            Self::Extract { .. } => run_extract(self, cancel, tx),
        };
        let _ = tx.send(Msg::Finished { cancelled });
    }
}

impl DocTools {
    /// The dialog fields as a job snapshot, or what to fix.
    fn job(&self, cx: &App) -> Result<Job, String> {
        let text = |input: &Entity<TextInput>| input.read(cx).text().trim().to_owned();
        let folder = {
            let value = text(&self.folder);
            if value.is_empty() {
                None
            } else {
                let path = PathBuf::from(&value);
                if !path.is_dir() {
                    return Err(format!("Output folder does not exist: {value}"));
                }
                Some(path)
            }
        };
        match self.mode {
            Mode::Compare => {
                let (left, right) = (text(&self.left), text(&self.right));
                if left.is_empty() || right.is_empty() {
                    return Err("Give both sides to compare (type or paste paths).".into());
                }
                Ok(Job::Compare {
                    left: PathBuf::from(left),
                    right: PathBuf::from(right),
                    ocr_on: self.ocr_on,
                })
            }
            Mode::Convert => {
                let parse_u32 = |input: &Entity<TextInput>| -> Option<u32> {
                    text(input)
                        .trim_end_matches('%')
                        .parse()
                        .ok()
                        .filter(|n| *n > 0)
                };
                let (percent, max_dim) = if self.convert == ConvertChoice::ResizeImage {
                    let max_dim = parse_u32(&self.max_dim);
                    let percent = if max_dim.is_some() {
                        None
                    } else {
                        Some(
                            parse_u32(&self.percent)
                                .ok_or("Give a resize percent, or a longest side in px.")?,
                        )
                    };
                    if percent.is_some_and(|p| p > 400) {
                        return Err("Resize percent must be 1–400.".into());
                    }
                    (percent, max_dim)
                } else {
                    (None, None)
                };
                let quality = parse_u32(&self.quality)
                    .map(|q| q.min(100) as u8)
                    .unwrap_or(85);
                let merge_name = {
                    let name = text(&self.merge_name);
                    if name.is_empty() {
                        "merged.pdf".to_string()
                    } else if name.to_ascii_lowercase().ends_with(".pdf") {
                        name
                    } else {
                        format!("{name}.pdf")
                    }
                };
                if self.convert == ConvertChoice::MergePdfs
                    && self
                        .targets
                        .iter()
                        .filter(|p| arke_core::ocr::is_pdf(&file_name(p)))
                        .count()
                        < 2
                {
                    return Err("Merge PDFs needs at least two PDFs selected.".into());
                }
                Ok(Job::Convert {
                    targets: self.targets.clone(),
                    choice: self.convert,
                    degrees: self.degrees,
                    split_one_file: self.split_one_file,
                    pages_text: text(&self.pages),
                    percent,
                    max_dim,
                    quality,
                    format: match self.resize_format {
                        ResizeFormat::Keep => None,
                        ResizeFormat::Jpeg => Some("jpg".to_string()),
                        ResizeFormat::Png => Some("png".to_string()),
                        ResizeFormat::WebP => Some("webp".to_string()),
                        ResizeFormat::Bmp => Some("bmp".to_string()),
                    },
                    folder,
                    merge_name,
                    overwrite_ok: self.overwrite_ok,
                })
            }
            Mode::Extract => {
                if self.extract_choice == ExtractChoice::CopyTables && self.targets.len() != 1 {
                    return Err("Copy tables works on one file at a time.".into());
                }
                Ok(Job::Extract {
                    targets: self.targets.clone(),
                    choice: self.extract_choice,
                    folder,
                    overwrite_ok: self.overwrite_ok,
                    ocr_on: self.ocr_on,
                })
            }
        }
    }

    fn body(&self, window: &Window, cx: &mut Context<Explorer>) -> Vec<gpui::AnyElement> {
        match &self.phase {
            Phase::Running {
                done,
                total,
                current,
                results,
                ..
            } => vec![progress_line(*done, *total, current), results_list(results)],
            Phase::Done {
                results,
                cancelled,
                compare,
                copy_tsv,
            } => {
                let mut rows = Vec::new();
                if let Some(compare) = compare {
                    rows.extend(compare_body(compare));
                } else {
                    let ok = results.iter().filter(|(_, r)| r.is_ok()).count();
                    rows.push(
                        div()
                            .text_color(theme::text())
                            .child(if *cancelled {
                                format!("Cancelled. {ok} of {} done.", results.len())
                            } else {
                                format!("{ok} of {} done.", results.len())
                            })
                            .into_any_element(),
                    );
                    rows.push(results_list(results));
                }
                if let Some(tsv) = copy_tsv {
                    let tsv = tsv.clone();
                    rows.push(
                        Button::new("doc-tools-copy-tables", "Copy tables (tab-separated)")
                            .key_stop()
                            .on_click(move |_: &ClickEvent, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(tsv.clone()));
                            })
                            .into_any_element(),
                    );
                    rows.push(
                        div()
                            .id("doc-tools-tsv")
                            .max_h(theme::scaled_px(180.))
                            .overflow_y_scroll()
                            .text_size(theme::fs_12())
                            .text_color(theme::text_muted())
                            .child(copy_tsv.clone().unwrap_or_default())
                            .into_any_element(),
                    );
                }
                rows
            }
            Phase::Editing => self.editing(window, cx),
        }
    }

    fn editing(&self, window: &Window, cx: &mut Context<Explorer>) -> Vec<gpui::AnyElement> {
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        match self.mode {
            Mode::Compare => {
                rows.push(labeled_input("Left".into(), &self.left, window, cx));
                rows.push(labeled_input("Right".into(), &self.right, window, cx));
                rows.push(note(
                    "Files: PDF/Office/text compare by extracted text (added, removed \
                     and changed lines); other files by size and bytes. Folders compare \
                     recursively by path, size and modified time — contents are not \
                     hashed, so same size and time counts as same.",
                ));
                if self.ocr_on {
                    rows.push(note(
                        "OCR is on: two images compare by their recognised text.",
                    ));
                }
            }
            Mode::Convert => {
                rows.push(section(
                    "Convert".into(),
                    choice_row(
                        cx,
                        "doc-tools-convert",
                        &self.choice_focus,
                        &[
                            (ConvertChoice::ToPdf, "To PDF".into()),
                            (ConvertChoice::MergePdfs, "Merge PDFs".into()),
                            (ConvertChoice::SplitPdf, "Split PDF".into()),
                            (ConvertChoice::RotatePdf, "Rotate PDF".into()),
                            (ConvertChoice::ResizeImage, "Resize/compress image".into()),
                        ],
                        self.convert,
                        |tools, value| tools.convert = value,
                    ),
                ));
                match self.convert {
                    ConvertChoice::ToPdf => rows.push(note(
                        "DOCX/XLSX/PPTX/text/CSV keep their text in the PDF, not the \
                         exact layout. Images are fitted to an A4 page.",
                    )),
                    ConvertChoice::MergePdfs => {
                        rows.push(labeled_input(
                            "Merged file name".into(),
                            &self.merge_name,
                            window,
                            cx,
                        ));
                        rows.push(note(
                            "Page content and annotations carry over; outlines and \
                             form fields do not. Password-protected PDFs are refused.",
                        ));
                    }
                    ConvertChoice::SplitPdf => {
                        rows.push(labeled_input(
                            "Pages (blank = all)".into(),
                            &self.pages,
                            window,
                            cx,
                        ));
                        rows.push(checkbox(
                            cx,
                            "doc-tools-split-one",
                            "Picked pages in one PDF (otherwise one file per page)",
                            self.split_one_file,
                            |tools, want| tools.split_one_file = want,
                        ));
                    }
                    ConvertChoice::RotatePdf => {
                        rows.push(section(
                            "Rotate by".into(),
                            choice_row(
                                cx,
                                "doc-tools-degrees",
                                &self.choice_focus,
                                &[
                                    (90_i64, "90°".into()),
                                    (180_i64, "180°".into()),
                                    (270_i64, "270°".into()),
                                ],
                                self.degrees,
                                |tools, value| tools.degrees = value,
                            ),
                        ));
                        rows.push(labeled_input(
                            "Pages (blank = all)".into(),
                            &self.pages,
                            window,
                            cx,
                        ));
                    }
                    ConvertChoice::ResizeImage => {
                        rows.push(
                            div()
                                .flex()
                                .items_end()
                                .gap(theme::s_8())
                                .child(labeled_input("Percent".into(), &self.percent, window, cx))
                                .child(labeled_input(
                                    "Or longest side (px)".into(),
                                    &self.max_dim,
                                    window,
                                    cx,
                                ))
                                .child(labeled_input(
                                    "JPEG quality".into(),
                                    &self.quality,
                                    window,
                                    cx,
                                ))
                                .into_any_element(),
                        );
                        rows.push(section(
                            "Format".into(),
                            choice_row(
                                cx,
                                "doc-tools-format",
                                &self.choice_focus,
                                &[
                                    (ResizeFormat::Keep, "Keep".into()),
                                    (ResizeFormat::Jpeg, "JPG".into()),
                                    (ResizeFormat::Png, "PNG".into()),
                                    (ResizeFormat::WebP, "WebP".into()),
                                    (ResizeFormat::Bmp, "BMP".into()),
                                ],
                                self.resize_format,
                                |tools, value| tools.resize_format = value,
                            ),
                        ));
                    }
                }
                rows.extend(self.output_rows(window, cx));
            }
            Mode::Extract => {
                rows.push(section(
                    "Extract".into(),
                    choice_row(
                        cx,
                        "doc-tools-extract",
                        &self.choice_focus,
                        &[
                            (ExtractChoice::Text, "Text (.txt)".into()),
                            (ExtractChoice::TablesXlsx, "Tables to Excel (.xlsx)".into()),
                            (ExtractChoice::TablesCsv, "Tables to CSV".into()),
                            (ExtractChoice::CopyTables, "Copy tables".into()),
                        ],
                        self.extract_choice,
                        |tools, value| tools.extract_choice = value,
                    ),
                ));
                rows.push(note(
                    "PDF tables are guessed from column spacing — check them. Very \
                     large documents and sheets are capped (200 rows × 40 columns per \
                     sheet) and the result says when.",
                ));
                if self.ocr_on {
                    rows.push(note(
                        "OCR is on: images and scanned PDFs extract their recognised text.",
                    ));
                }
                if self.extract_choice != ExtractChoice::CopyTables {
                    rows.extend(self.output_rows(window, cx));
                }
            }
        }
        if let Some(error) = &self.error {
            rows.push(crate::components::error_line(error.clone()).into_any_element());
        }
        rows
    }

    fn output_rows(&self, window: &Window, cx: &mut Context<Explorer>) -> Vec<gpui::AnyElement> {
        vec![
            labeled_input("Output folder".into(), &self.folder, window, cx),
            checkbox(
                cx,
                "doc-tools-overwrite",
                "Overwrite existing outputs (keeps a .bak; sources are never overwritten)",
                self.overwrite_ok,
                |tools, want| tools.overwrite_ok = want,
            ),
            note(
                "Without overwrite, an existing output gets a free \"name (1)\" instead. \
                 Unsupported files are reported per file, not skipped silently.",
            ),
        ]
    }
}

// ── Workers (background thread) ─────────────────────────────────────

fn read_capped(path: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", file_name(path)))?;
    if meta.is_dir() {
        return Err(format!("{} is a folder", file_name(path)));
    }
    if meta.len() > MAX_INPUT {
        return Err(format!(
            "{} is larger than {} MB",
            file_name(path),
            MAX_INPUT / (1024 * 1024)
        ));
    }
    std::fs::read(path).map_err(|e| format!("{}: {e}", file_name(path)))
}

fn run_compare(left: &Path, right: &Path, ocr_on: bool, cancel: &AtomicBool) -> CompareOut {
    let (left_meta, right_meta) = (std::fs::metadata(left), std::fs::metadata(right));
    let (Ok(lm), Ok(rm)) = (left_meta, right_meta) else {
        return CompareOut::Note("One of the sides does not exist or cannot be read.".to_string());
    };
    match (lm.is_dir(), rm.is_dir()) {
        (true, true) => {
            match arke_core::doctools::diff::compare_folders(left, right, cancel, &mut |_| {}) {
                Ok(diff) => CompareOut::Folder(diff),
                Err(error) => CompareOut::Note(error),
            }
        }
        (true, false) | (false, true) => CompareOut::Note(format!(
            "One side is a folder and the other is a file ({} bytes).",
            if lm.is_dir() { rm.len() } else { lm.len() }
        )),
        (false, false) => {
            let (Ok(left_bytes), Ok(right_bytes)) = (read_capped(left), read_capped(right)) else {
                return CompareOut::Note(
                    "One of the files could not be read (missing, or over 50 MB).".to_string(),
                );
            };
            let (left_name, right_name) = (file_name(left), file_name(right));
            // Two images with OCR on compare by recognised text.
            if ocr_on
                && arke_core::ocr::is_ocr_image(&left_name)
                && arke_core::ocr::is_ocr_image(&right_name)
            {
                let l = arke_core::ocr::recognize_image(&left_bytes, cancel);
                let r = arke_core::ocr::recognize_image(&right_bytes, cancel);
                return match (l, r) {
                    (Ok(l), Ok(r)) => CompareOut::Text {
                        diff: arke_core::doctools::diff::diff_lines(&l.lines, &r.lines),
                        left_lines: l.lines.len(),
                        right_lines: r.lines.len(),
                        truncated: false,
                        note: Some("Compared by OCR-recognised text.".to_string()),
                        left_name,
                        right_name,
                    },
                    (Err(e), _) | (_, Err(e)) => {
                        CompareOut::Note(format!("OCR compare failed: {e}"))
                    }
                };
            }
            match arke_core::doctools::diff::compare_files(
                &left_name,
                &left_bytes,
                &right_name,
                &right_bytes,
                cancel,
            ) {
                FileCompare::Text {
                    diff,
                    left_lines,
                    right_lines,
                    truncated,
                } => CompareOut::Text {
                    left_name,
                    right_name,
                    diff,
                    left_lines,
                    right_lines,
                    truncated,
                    note: None,
                },
                FileCompare::Binary {
                    identical,
                    left_size,
                    right_size,
                } => CompareOut::Binary {
                    identical,
                    left_size,
                    right_size,
                },
            }
        }
    }
}

fn run_convert(job: Job, cancel: &AtomicBool, tx: &flume::Sender<Msg>) -> bool {
    let Job::Convert {
        targets,
        choice,
        degrees,
        split_one_file,
        pages_text,
        percent,
        max_dim,
        quality,
        format,
        folder,
        merge_name,
        overwrite_ok,
    } = job
    else {
        return false;
    };
    if choice == ConvertChoice::MergePdfs {
        let pdfs: Vec<PathBuf> = targets
            .iter()
            .filter(|p| arke_core::ocr::is_pdf(&file_name(p)))
            .cloned()
            .collect();
        let skipped = targets.len() - pdfs.len();
        let _ = tx.send(Msg::Started(format!("Merging {} PDFs", pdfs.len())));
        let result = (|| -> Result<String, String> {
            let mut inputs = Vec::new();
            for path in &pdfs {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CANCELLED.into());
                }
                inputs.push((file_name(path), read_capped(path)?));
            }
            let bytes = merge_pdfs(&inputs, cancel)?;
            let dir = folder
                .clone()
                .or_else(|| pdfs.first().and_then(|p| p.parent().map(Path::to_path_buf)))
                .ok_or("no output folder")?;
            let written = write_output(&dir, &merge_name, &bytes, overwrite_ok, &pdfs)?;
            Ok(if skipped > 0 {
                format!("{written} ({skipped} non-PDF skipped)")
            } else {
                written
            })
        })();
        let _ = tx.send(Msg::Done(("Merge PDFs".to_string(), result)));
        return cancel.load(Ordering::Relaxed);
    }
    let mut cancelled = false;
    for path in &targets {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let name = file_name(path);
        let _ = tx.send(Msg::Started(name.clone()));
        let result = convert_one_file(
            path,
            choice,
            degrees,
            split_one_file,
            &pages_text,
            percent,
            max_dim,
            quality,
            format.clone(),
            folder.as_deref(),
            overwrite_ok,
            cancel,
        );
        if result.as_ref().is_err_and(|e| e == CANCELLED) {
            cancelled = true;
            break;
        }
        let _ = tx.send(Msg::Done((name, result)));
    }
    cancelled
}

#[expect(
    clippy::too_many_arguments,
    reason = "one file's conversion settings, snapshotted from the dialog"
)]
fn convert_one_file(
    path: &Path,
    choice: ConvertChoice,
    degrees: i64,
    split_one_file: bool,
    pages_text: &str,
    percent: Option<u32>,
    max_dim: Option<u32>,
    quality: u8,
    format: Option<String>,
    folder: Option<&Path>,
    overwrite_ok: bool,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let name = file_name(path);
    let bytes = read_capped(path)?;
    let op = match choice {
        ConvertChoice::ToPdf => ConvertOp::ToPdf,
        ConvertChoice::SplitPdf => {
            let total = pdf_page_count(&bytes)?;
            ConvertOp::SplitPdf {
                pages: parse_page_range(pages_text, total)?,
                one_file: split_one_file,
            }
        }
        ConvertChoice::RotatePdf => {
            let total = pdf_page_count(&bytes)?;
            ConvertOp::RotatePdf {
                degrees,
                pages: parse_page_range(pages_text, total)?,
            }
        }
        ConvertChoice::ResizeImage => ConvertOp::ImageResize {
            percent,
            max_dim,
            quality,
            format,
        },
        ConvertChoice::MergePdfs => unreachable!("merge handled by caller"),
    };
    if !op.accepts(&name) {
        return Err(format!("{} cannot take {name}", op.label()));
    }
    let outputs = arke_core::doctools::convert::convert_one(&op, &name, &bytes, cancel)?;
    let dir = folder
        .map(Path::to_path_buf)
        .or_else(|| path.parent().map(Path::to_path_buf))
        .ok_or("no output folder")?;
    let mut written = Vec::new();
    for output in &outputs {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        written.push(write_output(
            &dir,
            &output.name,
            &output.bytes,
            overwrite_ok,
            std::slice::from_ref(&path.to_path_buf()),
        )?);
    }
    Ok(written.join(", "))
}

fn run_extract(job: Job, cancel: &AtomicBool, tx: &flume::Sender<Msg>) -> bool {
    let Job::Extract {
        targets,
        choice,
        folder,
        overwrite_ok,
        ocr_on,
    } = job
    else {
        return false;
    };
    let mut cancelled = false;
    for path in &targets {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        let name = file_name(path);
        let _ = tx.send(Msg::Started(name.clone()));
        let result = extract_one_file(
            path,
            choice,
            folder.as_deref(),
            overwrite_ok,
            ocr_on,
            cancel,
            tx,
        );
        if result.as_ref().is_err_and(|e| e == CANCELLED) {
            cancelled = true;
            break;
        }
        let _ = tx.send(Msg::Done((name, result)));
    }
    cancelled
}

fn extract_one_file(
    path: &Path,
    choice: ExtractChoice,
    folder: Option<&Path>,
    overwrite_ok: bool,
    ocr_on: bool,
    cancel: &AtomicBool,
    tx: &flume::Sender<Msg>,
) -> Result<String, String> {
    let name = file_name(path);
    let bytes = read_capped(path)?;
    let stem = name
        .rsplit_once('.')
        .map_or(name.as_str(), |(stem, _)| stem)
        .to_string();
    // Images extract through OCR when Feature 4 is on; without it the
    // honest answer is an error, never invented text.
    if arke_core::ocr::is_ocr_image(&name) {
        if choice != ExtractChoice::Text {
            return Err("images have no tables; extract text (OCR) instead".into());
        }
        if !ocr_on {
            return Err(
                "OCR is off (Settings > Features > OCR), so image text cannot be read".into(),
            );
        }
        let recognized =
            arke_core::ocr::recognize_image(&bytes, cancel).map_err(|e| e.to_string())?;
        let dir = output_dir(path, folder)?;
        return write_output(
            &dir,
            &format!("{stem}.txt"),
            recognized.text().as_bytes(),
            overwrite_ok,
            std::slice::from_ref(&path.to_path_buf()),
        );
    }
    if !extractable(&name) {
        return Err(format!("cannot extract text/tables from {name}"));
    }
    let mut extracted = extract(&name, &bytes, cancel)?;
    // Scanned PDF with no embedded text: OCR fallback when on.
    if extracted.text.trim().is_empty() && arke_core::ocr::is_pdf(&name) {
        if ocr_on {
            match arke_core::ocr::recognize_pdf(&bytes, cancel, &mut |_, _| {}) {
                Ok(recognized) if !recognized.lines.is_empty() => {
                    extracted.text = recognized.text();
                    extracted.note = Some(format!(
                        "Text recognised by OCR from {} scanned page(s){}.",
                        recognized.pages,
                        if recognized.unsupported_images > 0 {
                            format!(
                                "; {} page image(s) in an unsupported codec were skipped",
                                recognized.unsupported_images
                            )
                        } else {
                            String::new()
                        }
                    ));
                }
                Ok(_) => {}
                Err(e) => return Err(e.to_string()),
            }
        } else if choice == ExtractChoice::Text {
            return Err(
                "no embedded text (scanned PDF?); turn on OCR (Feature 4) to read it".into(),
            );
        }
    }
    let note_suffix = |written: String| -> String {
        let mut out = written;
        if extracted.truncated {
            out.push_str(" (capped: see dialog note)");
        }
        if let Some(note) = &extracted.note {
            out.push_str(&format!(" — {note}"));
        }
        out
    };
    let dir = output_dir(path, folder)?;
    let source = path.to_path_buf();
    let sources = std::slice::from_ref(&source);
    match choice {
        ExtractChoice::Text => {
            if extracted.text.trim().is_empty() {
                return Err(format!("no text could be read from {name}"));
            }
            write_output(
                &dir,
                &format!("{stem}.txt"),
                extracted.text.as_bytes(),
                overwrite_ok,
                sources,
            )
            .map(note_suffix)
        }
        ExtractChoice::TablesXlsx => {
            if extracted.tables.is_empty() {
                return Err(format!("no tables found in {name}"));
            }
            write_output(
                &dir,
                &format!("{stem}-tables.xlsx"),
                &tables_to_xlsx(&extracted.tables),
                overwrite_ok,
                sources,
            )
            .map(|w| note_suffix(format!("{w} ({} table(s))", extracted.tables.len())))
        }
        ExtractChoice::TablesCsv => {
            if extracted.tables.is_empty() {
                return Err(format!("no tables found in {name}"));
            }
            let mut written = Vec::new();
            for (index, table) in extracted.tables.iter().enumerate() {
                let file = if extracted.tables.len() == 1 {
                    format!("{stem}.csv")
                } else {
                    format!("{stem}-{}.csv", sanitize(&table.name, index))
                };
                written.push(write_output(
                    &dir,
                    &file,
                    &table_to_csv(table),
                    overwrite_ok,
                    sources,
                )?);
            }
            Ok(note_suffix(written.join(", ")))
        }
        ExtractChoice::CopyTables => {
            if extracted.tables.is_empty() {
                return Err(format!("no tables found in {name}"));
            }
            let rows: usize = extracted.tables.iter().map(|t| t.rows.len()).sum();
            let _ = tx.send(Msg::CopyReady(tables_to_tsv(&extracted.tables)));
            Ok(note_suffix(format!(
                "{} table(s), {rows} row(s) ready to copy",
                extracted.tables.len()
            )))
        }
    }
}

fn output_dir(path: &Path, folder: Option<&Path>) -> Result<PathBuf, String> {
    folder
        .map(Path::to_path_buf)
        .or_else(|| path.parent().map(Path::to_path_buf))
        .ok_or_else(|| "no output folder".to_string())
}

fn sanitize(name: &str, index: usize) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('-');
    if cleaned.is_empty() {
        format!("table-{}", index + 1)
    } else {
        cleaned.to_string()
    }
}

/// Writes one output with the never-overwrite-a-source rule. Returns
/// the written file's name.
fn write_output(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    overwrite_ok: bool,
    sources: &[PathBuf],
) -> Result<String, String> {
    if !dir.is_dir() {
        return Err(format!("output folder does not exist: {}", dir.display()));
    }
    let mut dest = dir.join(name);
    let same_as_source = |candidate: &Path| {
        sources.iter().any(|source| {
            candidate == source
                || (candidate.exists()
                    && source.exists()
                    && std::fs::canonicalize(candidate).ok() == std::fs::canonicalize(source).ok())
        })
    };
    if same_as_source(&dest) {
        return Err(format!(
            "{name} would overwrite a source file; choose another output folder or name"
        ));
    }
    if dest.exists() && !overwrite_ok {
        dest = unique_dest(&dest);
    }
    if dest.exists() && overwrite_ok {
        // Keep a .bak of what is replaced.
        let bak = unique_dest(&dest.with_extension(format!(
            "{}.bak",
            dest.extension().map_or_else(String::new, |e| e.to_string_lossy().into_owned())
        )));
        std::fs::copy(&dest, &bak)
            .map_err(|e| format!("could not back up {}: {e}", file_name(&dest)))?;
    }
    let temp = dir.join(format!(".navix-doc-{}-{name}.tmp", std::process::id()));
    std::fs::write(&temp, bytes).map_err(|e| format!("could not write {name}: {e}"))?;
    if let Err(e) = std::fs::rename(&temp, &dest) {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("could not write {name}: {e}"));
    }
    Ok(file_name(&dest))
}

fn unique_dest(dest: &Path) -> PathBuf {
    if !dest.exists() {
        return dest.to_path_buf();
    }
    let stem = dest
        .file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
    let ext = dest
        .extension()
        .map_or_else(String::new, |e| format!(".{}", e.to_string_lossy()));
    let parent = dest
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    for n in 1..10_000 {
        let candidate = parent.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dest.to_path_buf()
}

// ── Rendering helpers ───────────────────────────────────────────────

fn compare_body(compare: &CompareOut) -> Vec<gpui::AnyElement> {
    let mut rows = Vec::new();
    match compare {
        CompareOut::Note(text) => rows.push(note(text)),
        CompareOut::Binary {
            identical,
            left_size,
            right_size,
        } => {
            rows.push(
                div()
                    .text_color(theme::text())
                    .child(if *identical {
                        format!("Identical files ({left_size} bytes).")
                    } else {
                        format!(
                            "Different files: left {left_size} bytes, right {right_size} bytes. \
                             (No extractable text on at least one side.)"
                        )
                    })
                    .into_any_element(),
            );
        }
        CompareOut::Folder(diff) => {
            rows.push(
                div()
                    .text_color(theme::text())
                    .child(diff.summary())
                    .into_any_element(),
            );
            rows.push(note(
                "By path, size and modified time; contents are not hashed.",
            ));
            if diff.errors > 0 {
                rows.push(note(&format!("{} entries could not be read.", diff.errors)));
            }
            for (title, list) in [
                ("Only in left", &diff.only_left),
                ("Only in right", &diff.only_right),
                ("Differ", &diff.differ),
            ] {
                if !list.is_empty() {
                    rows.push(section(title.into(), path_list(list)));
                }
            }
        }
        CompareOut::Text {
            left_name,
            right_name,
            diff,
            left_lines,
            right_lines,
            truncated,
            note: extra,
        } => {
            rows.push(
                div()
                    .text_color(theme::text())
                    .child(format!(
                        "{} ({left_lines} lines) ↔ {} ({right_lines} lines): {}",
                        left_name,
                        right_name,
                        diff.summary()
                    ))
                    .into_any_element(),
            );
            if *truncated {
                rows.push(note(
                    "One side was capped by the document reader; the diff covers what was read.",
                ));
            }
            if diff.truncated {
                rows.push(note("Diff rows were capped; counts are exact."));
            }
            if let Some(extra) = extra {
                rows.push(note(extra));
            }
            rows.push(diff_rows(diff));
        }
    }
    rows
}

fn path_list(list: &[String]) -> gpui::AnyElement {
    const SHOW: usize = 200;
    div()
        .id(gpui::ElementId::Name(
            format!("doc-tools-paths-{}", list.len()).into(),
        ))
        .max_h(theme::scaled_px(160.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(theme::s_2())
        .children(list.iter().take(SHOW).map(|path| {
            div()
                .text_size(theme::fs_12())
                .text_color(theme::text())
                .child(path.clone())
        }))
        .when(list.len() > SHOW, |d| {
            d.child(
                div()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_muted())
                    .child(format!("… and {} more", list.len() - SHOW)),
            )
        })
        .into_any_element()
}

/// Side-by-side diff rows: left column, right column, kind tint.
fn diff_rows(diff: &TextDiff) -> gpui::AnyElement {
    const SHOW: usize = 500;
    div()
        .id("doc-tools-diff")
        .max_h(theme::scaled_px(360.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .children(diff.rows.iter().take(SHOW).map(|row| {
            let (mark, bg) = match row.kind {
                DiffKind::Same => (" ", theme::wash()),
                DiffKind::Added => ("+", theme::wash_strong()),
                DiffKind::Removed => ("−", theme::wash_strong()),
                DiffKind::Changed => ("±", theme::wash_strong()),
            };
            div()
                .flex()
                .gap(theme::s_8())
                .px(theme::s_4())
                .bg(bg)
                .text_size(theme::fs_12())
                .child(div().flex_none().w(theme::s_12()).child(mark))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme::text())
                        .child(row.left.clone().unwrap_or_default()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(theme::text())
                        .child(row.right.clone().unwrap_or_default()),
                )
        }))
        .when(diff.rows.len() > SHOW, |d| {
            d.child(
                div()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_muted())
                    .child(format!("… and {} more rows", diff.rows.len() - SHOW)),
            )
        })
        .into_any_element()
}

fn note(text: &str) -> gpui::AnyElement {
    div()
        .text_size(theme::fs_12())
        .text_color(theme::text_muted())
        .child(text.to_string())
        .into_any_element()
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

fn checkbox(
    cx: &mut Context<Explorer>,
    id: &'static str,
    text: &str,
    on: bool,
    pick: impl Fn(&mut DocTools, bool) + Copy + 'static,
) -> gpui::AnyElement {
    let weak = cx.weak_entity();
    Checkbox::new(id, text.to_string(), on)
        .key_stop()
        .on_toggle(move |want, _, cx| {
            let _ = weak.update(cx, |this, cx| {
                if let Some(tools) = &mut this.doc_tools {
                    pick(tools, want);
                }
                cx.notify();
            });
        })
        .into_any_element()
}

type Apply<T> = std::rc::Rc<dyn Fn(T, &mut gpui::App)>;

fn choice(text: &str, on: bool, pick: impl Fn(&mut gpui::App) + 'static) -> gpui::AnyElement {
    use crate::a11y::A11yExt as _;
    let label = text.to_owned();
    div()
        .id(gpui::ElementId::Name(
            format!("doc-tools-choice-{text}").into(),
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

fn choice_row<T: Copy + PartialEq + 'static>(
    cx: &mut Context<Explorer>,
    id: &'static str,
    focus: &FocusHandle,
    choices: &[(T, String)],
    current: T,
    pick: impl Fn(&mut DocTools, T) + Copy + 'static,
) -> gpui::AnyElement {
    use crate::a11y::A11yExt as _;
    use crate::keynav::KeyStop as _;
    let weak = cx.weak_entity();
    let apply: Apply<T> = std::rc::Rc::new(move |value: T, cx: &mut gpui::App| {
        let _ = weak.update(cx, |this, cx| {
            if let Some(tools) = &mut this.doc_tools {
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
            div()
                .text_color(theme::text())
                .child(format!("{done} of {total} — {current}")),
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
        .id("doc-tools-results")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_follow_the_selection() {
        let docx = vec![(PathBuf::from("a.docx"), false)];
        assert!(offers_convert(&docx));
        assert!(offers_extract(&docx));
        assert!(offers_compare(&docx));
        let pdf = vec![(PathBuf::from("a.pdf"), false)];
        assert!(offers_convert(&pdf), "split/rotate/merge take PDFs");
        assert!(offers_extract(&pdf));
        let bin = vec![(PathBuf::from("a.bin"), false)];
        assert!(!offers_convert(&bin));
        assert!(!offers_extract(&bin));
        let folder = vec![(PathBuf::from("a"), true)];
        assert!(!offers_convert(&folder));
        assert!(!offers_extract(&folder));
        assert!(offers_compare(&folder));
        let three = vec![
            (PathBuf::from("a"), true),
            (PathBuf::from("b"), true),
            (PathBuf::from("c"), true),
        ];
        assert!(!offers_compare(&three));
    }

    #[test]
    fn write_output_never_overwrites_a_source() {
        let dir = std::env::temp_dir().join(format!("navix-doc-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("a.txt");
        std::fs::write(&source, b"original").unwrap();
        // Same name as the source: refused even with overwrite ticked.
        let err =
            write_output(&dir, "a.txt", b"new", true, std::slice::from_ref(&source)).unwrap_err();
        assert!(err.contains("overwrite a source"), "{err}");
        assert_eq!(std::fs::read(&source).unwrap(), b"original");
        // Existing non-source output without overwrite: unique name.
        std::fs::write(dir.join("b.txt"), b"old").unwrap();
        let written = write_output(&dir, "b.txt", b"new", false, &[]).unwrap();
        assert_eq!(written, "b (1).txt");
        assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"old");
        // With overwrite: replaced, .bak kept.
        let written = write_output(&dir, "b.txt", b"newer", true, &[]).unwrap();
        assert_eq!(written, "b.txt");
        assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"newer");
        assert_eq!(std::fs::read(dir.join("b.txt.bak")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
