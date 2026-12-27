// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX Feature 8: batch convert.
//!
//! - DOCX/XLSX/PPTX/TXT/CSV/images to PDF (text rendering for documents,
//!   picture fitted to A4 for images — see [`super`] for the honest
//!   limits).
//! - PDF merge (several PDFs into one), split (pages out to separate
//!   files, or a page range into one file) and rotate (the `/Rotate`
//!   entry, all pages or a range).
//! - Image resize/compress (percent or longest side, JPEG quality,
//!   keep/JPEG/PNG/WebP/BMP output).
//!
//! The caller owns output paths and the never-overwrite rule; this
//! module only turns bytes into bytes.

use std::sync::atomic::{AtomicBool, Ordering};

use lopdf::{Dictionary, Document, Object, ObjectId};

/// One output file of a conversion: its file name and bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvertedFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// What a batch conversion does to each input (merge is separate: it
/// takes all inputs at once).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConvertOp {
    /// DOCX/XLSX/PPTX/TXT/CSV/image to PDF.
    ToPdf,
    /// PDF pages out: `pages` is 0-based page indexes, `None` for every
    /// page. `one_file` keeps the picked pages in one PDF instead of
    /// one file per page.
    SplitPdf {
        pages: Option<Vec<usize>>,
        one_file: bool,
    },
    /// Rotate PDF pages by `degrees` (90/180/270), all or `pages`.
    RotatePdf {
        degrees: i64,
        pages: Option<Vec<usize>>,
    },
    /// Resize/compress images. `percent` (1–400) or `max_dim` (longest
    /// side in px); neither keeps the size (re-encode/compress only).
    /// `format` is an output extension (`jpg`/`png`/`webp`/`bmp`),
    /// `None` keeps each file's format where the encoder supports it.
    ImageResize {
        percent: Option<u32>,
        max_dim: Option<u32>,
        quality: u8,
        format: Option<String>,
    },
}

impl ConvertOp {
    /// Short label for progress and results.
    pub fn label(&self) -> &'static str {
        match self {
            Self::ToPdf => "Convert to PDF",
            Self::SplitPdf { .. } => "Split PDF",
            Self::RotatePdf { .. } => "Rotate PDF",
            Self::ImageResize { .. } => "Resize/compress image",
        }
    }

    /// Whether this operation can take `name`.
    pub fn accepts(&self, name: &str) -> bool {
        match self {
            Self::ToPdf => {
                (super::extract::extractable(name) && !crate::ocr::is_pdf(name))
                    || crate::ocr::is_ocr_image(name)
            }
            Self::SplitPdf { .. } | Self::RotatePdf { .. } => crate::ocr::is_pdf(name),
            Self::ImageResize { .. } => crate::ocr::is_ocr_image(name),
        }
    }
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// Converts one file. Output names are derived from the input name; the
/// caller places them (and refuses overwrites without confirmation).
pub fn convert_one(
    op: &ConvertOp,
    name: &str,
    bytes: &[u8],
    cancel: &AtomicBool,
) -> Result<Vec<ConvertedFile>, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".to_string());
    }
    match op {
        ConvertOp::ToPdf => Ok(vec![ConvertedFile {
            name: format!("{}.pdf", stem(name)),
            bytes: to_pdf(name, bytes, cancel)?,
        }]),
        ConvertOp::SplitPdf { pages, one_file } => {
            split_pdf(name, bytes, pages.as_deref(), *one_file)
        }
        ConvertOp::RotatePdf { degrees, pages } => Ok(vec![ConvertedFile {
            name: format!("{}-rotated.pdf", stem(name)),
            bytes: rotate_pdf(bytes, *degrees, pages.as_deref())?,
        }]),
        ConvertOp::ImageResize {
            percent,
            max_dim,
            quality,
            format,
        } => Ok(vec![image_resize(
            name,
            bytes,
            *percent,
            *max_dim,
            *quality,
            format.as_deref(),
        )?]),
    }
}

/// One file to PDF.
pub fn to_pdf(name: &str, bytes: &[u8], cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    if crate::ocr::is_pdf(name) {
        return Err(format!("{name} is already a PDF"));
    }
    if crate::ocr::is_ocr_image(name) {
        return image_pdf(bytes);
    }
    let extracted = super::extract::extract(name, bytes, cancel)?;
    if extracted.text.trim().is_empty() && extracted.tables.is_empty() {
        return Err(format!("no text could be read from {name}"));
    }
    // Workbooks render sheet by sheet with page breaks between them;
    // everything else is its extracted lines.
    let mut lines: Vec<String> = Vec::new();
    if !extracted.tables.is_empty()
        && crate::office::office_kind(name) == Some(crate::office::OfficeKind::Workbook)
    {
        for (index, table) in extracted.tables.iter().enumerate() {
            if index > 0 {
                lines.push("\u{c}".to_string());
            }
            lines.push(table.name.clone());
            lines.push(String::new());
            for row in &table.rows {
                lines.push(row.join("   "));
            }
        }
    } else {
        lines = extracted.lines();
    }
    Ok(super::text_pdf(&lines))
}

/// An image as a one-page A4 PDF, fitted with margins. JPEGs are
/// embedded as stored; other formats are re-encoded as JPEG (quality
/// 90) — transparency flattens onto white.
pub fn image_pdf(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let image =
        image::load_from_memory(bytes).map_err(|e| format!("can't decode the image: {e}"))?;
    let (width, height) = (image.width(), image.height());
    let jpeg = if bytes.starts_with(&[0xFF, 0xD8]) {
        bytes.to_vec()
    } else {
        encode_jpeg(&image, 90)?
    };
    // Fit into A4 (595×842 pt) with 36 pt margins.
    let (page_w, page_h, margin) = (595.0f32, 842.0f32, 36.0f32);
    let scale =
        ((page_w - 2.0 * margin) / width as f32).min((page_h - 2.0 * margin) / height as f32);
    let (draw_w, draw_h) = (width as f32 * scale, height as f32 * scale);
    let (x, y) = ((page_w - draw_w) / 2.0, (page_h - draw_h) / 2.0);
    let content = format!("q {draw_w:.2} 0 0 {draw_h:.2} {x:.2} {y:.2} cm /Im1 Do Q");
    let mut image_obj = format!(
        "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} \
         /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode \
         /Length {} >>\nstream\n",
        jpeg.len()
    )
    .into_bytes();
    image_obj.extend_from_slice(&jpeg);
    image_obj.extend_from_slice(b"\nendstream");
    let objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
          /Resources << /XObject << /Im1 4 0 R >> >> /Contents 5 0 R >>"
            .to_vec(),
        image_obj,
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
        .into_bytes(),
    ];
    Ok(super::assemble_pdf(&objects))
}

fn encode_jpeg(image: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let rgb = flatten_rgb(image);
    let mut bytes = Vec::new();
    let encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality.clamp(1, 100));
    image::ImageEncoder::write_image(
        encoder,
        &rgb,
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgb8,
    )
    .map_err(|e| format!("can't encode JPEG: {e}"))?;
    Ok(bytes)
}

/// RGB pixels with transparency flattened onto white.
fn flatten_rgb(image: &image::DynamicImage) -> Vec<u8> {
    let rgba = image.to_rgba8();
    let mut rgb = Vec::with_capacity((image.width() * image.height() * 3) as usize);
    for pixel in rgba.pixels() {
        let alpha = u32::from(pixel[3]);
        for channel in &pixel.0[..3] {
            rgb.push(((u32::from(*channel) * alpha + 255 * (255 - alpha)) / 255) as u8);
        }
    }
    rgb
}

/// Resizes/compresses one image.
pub fn image_resize(
    name: &str,
    bytes: &[u8],
    percent: Option<u32>,
    max_dim: Option<u32>,
    quality: u8,
    format: Option<&str>,
) -> Result<ConvertedFile, String> {
    let image = image::load_from_memory(bytes).map_err(|e| format!("can't decode {name}: {e}"))?;
    let (w, h) = (image.width(), image.height());
    let (mut nw, mut nh) = (w, h);
    if let Some(percent) = percent.filter(|p| *p > 0) {
        nw = ((u64::from(w) * u64::from(percent)) / 100).max(1) as u32;
        nh = ((u64::from(h) * u64::from(percent)) / 100).max(1) as u32;
    }
    if let Some(max_dim) = max_dim.filter(|m| *m > 0) {
        let longest = nw.max(nh);
        if longest > max_dim {
            let scale = f64::from(max_dim) / f64::from(longest);
            nw = ((f64::from(nw) * scale) as u32).max(1);
            nh = ((f64::from(nh) * scale) as u32).max(1);
        }
    }
    let image = if (nw, nh) == (w, h) {
        image
    } else {
        image.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3)
    };
    let ext = format.map(str::to_ascii_lowercase).unwrap_or_else(|| {
        name.rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_else(|| "jpg".to_string())
    });
    let (ext, bytes) = match ext.as_str() {
        "jpg" | "jpeg" => ("jpg", encode_jpeg(&image, quality)?),
        "png" => ("png", encode_with(&image, image::ImageFormat::Png)?),
        "webp" => ("webp", encode_with(&image, image::ImageFormat::WebP)?),
        "bmp" => ("bmp", encode_with(&image, image::ImageFormat::Bmp)?),
        "gif" => ("gif", encode_with(&image, image::ImageFormat::Gif)?),
        // TIFF/ICO and anything else re-encode as JPEG, said by the name.
        _ => ("jpg", encode_jpeg(&image, quality)?),
    };
    Ok(ConvertedFile {
        name: format!("{}-resized.{ext}", stem(name)),
        bytes,
    })
}

fn encode_with(image: &image::DynamicImage, format: image::ImageFormat) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut bytes), format)
        .map_err(|e| format!("can't encode the image: {e}"))?;
    Ok(bytes)
}

// ── PDF page operations (lopdf) ──────────────────────────────────────────

fn load_pdf(bytes: &[u8]) -> Result<Document, String> {
    if bytes.len() as u64 > crate::pdf_text::MAX_FILE {
        return Err("the PDF is too large".to_string());
    }
    let doc = Document::load_mem(bytes).map_err(|_| "can't read the PDF".to_string())?;
    if doc.is_encrypted() {
        return Err("the PDF is password-protected".to_string());
    }
    Ok(doc)
}

/// Pages in a PDF.
pub fn pdf_page_count(bytes: &[u8]) -> Result<usize, String> {
    Ok(load_pdf(bytes)?.get_pages().len())
}

/// Parses a page range like `1-3, 5, 8-` (1-based, as typed) into
/// 0-based page indexes. Empty text is `None` (all pages).
pub fn parse_page_range(text: &str, total: usize) -> Result<Option<Vec<usize>>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let mut pages: Vec<usize> = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (from, to) = match part.split_once('-') {
            Some((a, b)) => {
                let from: usize = a
                    .trim()
                    .parse()
                    .map_err(|_| format!("not a page range: {part}"))?;
                let to = if b.trim().is_empty() {
                    total
                } else {
                    b.trim()
                        .parse()
                        .map_err(|_| format!("not a page range: {part}"))?
                };
                (from, to)
            }
            None => {
                let page: usize = part
                    .parse()
                    .map_err(|_| format!("not a page number: {part}"))?;
                (page, page)
            }
        };
        if from == 0 || from > total || to < from {
            return Err(format!("pages {part} are outside 1–{total}"));
        }
        for page in from..=to.min(total) {
            if !pages.contains(&(page - 1)) {
                pages.push(page - 1);
            }
        }
    }
    if pages.is_empty() {
        return Err("no pages picked".to_string());
    }
    pages.sort_unstable();
    Ok(Some(pages))
}

/// Materialises inherited page attributes (MediaBox, CropBox, Resources,
/// Rotate) onto each page, so pages keep working under a new Pages
/// node. Returns the page ids in order.
fn materialise_pages(doc: &mut Document) -> Vec<ObjectId> {
    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();
    for page_id in &page_ids {
        let mut inherited: Vec<(&'static [u8], Object)> = Vec::new();
        let mut node = *page_id;
        let mut depth = 0;
        while depth < 32 {
            depth += 1;
            let Ok(dict) = doc.get_dictionary(node) else {
                break;
            };
            for key in [&b"MediaBox"[..], b"CropBox", b"Resources", b"Rotate"] {
                if node != *page_id
                    && !inherited.iter().any(|(k, _)| *k == key)
                    && let Ok(value) = dict.get(key)
                {
                    inherited.push((key, value.clone()));
                }
            }
            match dict.get(b"Parent") {
                Ok(Object::Reference(parent)) => node = *parent,
                _ => break,
            }
        }
        if let Ok(dict) = doc.get_dictionary_mut(*page_id) {
            for (key, value) in inherited {
                if dict.get(key).is_err() {
                    dict.set(key, value);
                }
            }
        }
    }
    page_ids
}

/// Builds a new PDF from `docs`, keeping `keep` pages of each (0-based
/// indexes; `None` keeps all). This is merge and split in one: outlines
/// and form fields of the sources do not carry over (their objects are
/// pruned), page content and annotations do.
fn assemble_pages(docs: Vec<Document>, keep: &[Option<Vec<usize>>]) -> Result<Vec<u8>, String> {
    let mut out = Document::new();
    out.version = "1.7".to_string();
    let pages_id = out.add_object(Dictionary::new());
    let catalog_id = out.add_object(Dictionary::new());
    let mut kids: Vec<Object> = Vec::new();
    for (index, mut doc) in docs.into_iter().enumerate() {
        let page_ids = materialise_pages(&mut doc);
        let keep_pages: Vec<usize> = match keep.get(index) {
            Some(Some(pages)) => pages.clone(),
            _ => (0..page_ids.len()).collect(),
        };
        // Renumber this document's objects above everything already in
        // the output, then move them over.
        let offset = out.max_id + 1;
        doc.renumber_objects_with(offset);
        let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();
        for page_index in keep_pages {
            let Some(page_id) = page_ids.get(page_index) else {
                return Err(format!("page {} does not exist", page_index + 1));
            };
            kids.push(Object::Reference(*page_id));
        }
        for (id, object) in doc.objects {
            out.objects.insert(id, object);
            out.max_id = out.max_id.max(id.0);
        }
    }
    if kids.is_empty() {
        return Err("no pages to write".to_string());
    }
    // Point every kept page at the new Pages node.
    let kid_ids: Vec<ObjectId> = kids
        .iter()
        .filter_map(|kid| match kid {
            Object::Reference(id) => Some(*id),
            _ => None,
        })
        .collect();
    for page_id in kid_ids {
        if let Ok(dict) = out.get_dictionary_mut(page_id) {
            dict.set("Parent", Object::Reference(pages_id));
        }
    }
    let count = kids.len() as i64;
    if let Ok(dict) = out.get_dictionary_mut(pages_id) {
        dict.set("Type", Object::Name(b"Pages".to_vec()));
        dict.set("Kids", Object::Array(kids));
        dict.set("Count", Object::Integer(count));
    }
    if let Ok(dict) = out.get_dictionary_mut(catalog_id) {
        dict.set("Type", Object::Name(b"Catalog".to_vec()));
        dict.set("Pages", Object::Reference(pages_id));
    }
    out.trailer.set("Root", Object::Reference(catalog_id));
    out.prune_objects();
    out.renumber_objects();
    let mut bytes = Vec::new();
    out.save_to(&mut bytes)
        .map_err(|e| format!("can't write the PDF: {e}"))?;
    Ok(bytes)
}

/// Merges PDFs into one, in the order given.
pub fn merge_pdfs(inputs: &[(String, Vec<u8>)], cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    if inputs.len() < 2 {
        return Err("pick at least two PDFs to merge".to_string());
    }
    let mut docs = Vec::new();
    for (name, bytes) in inputs {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        docs.push(load_pdf(bytes).map_err(|e| format!("{name}: {e}"))?);
    }
    let keep = vec![None; docs.len()];
    assemble_pages(docs, &keep)
}

/// Splits a PDF: one file per picked page, or the picked pages in one
/// file (`one_file`).
pub fn split_pdf(
    name: &str,
    bytes: &[u8],
    pages: Option<&[usize]>,
    one_file: bool,
) -> Result<Vec<ConvertedFile>, String> {
    let total = pdf_page_count(bytes)?;
    let picked: Vec<usize> = match pages {
        Some(pages) => pages.to_vec(),
        None => (0..total).collect(),
    };
    if picked.is_empty() {
        return Err("no pages picked".to_string());
    }
    if one_file {
        let doc = load_pdf(bytes)?;
        let bytes = assemble_pages(vec![doc], &[Some(picked.clone())])?;
        let label = if picked.len() == 1 {
            format!("page-{}", picked[0] + 1)
        } else {
            format!("pages-{}-{}", picked[0] + 1, picked[picked.len() - 1] + 1)
        };
        return Ok(vec![ConvertedFile {
            name: format!("{}-{label}.pdf", stem(name)),
            bytes,
        }]);
    }
    let mut out = Vec::new();
    for page in picked {
        let doc = load_pdf(bytes)?;
        let bytes = assemble_pages(vec![doc], &[Some(vec![page])])?;
        out.push(ConvertedFile {
            name: format!("{}-page-{}.pdf", stem(name), page + 1),
            bytes,
        });
    }
    Ok(out)
}

/// Rotates PDF pages (all, or the picked ones) by `degrees`.
pub fn rotate_pdf(bytes: &[u8], degrees: i64, pages: Option<&[usize]>) -> Result<Vec<u8>, String> {
    let mut doc = load_pdf(bytes)?;
    let page_ids = materialise_pages(&mut doc);
    let picked: Vec<usize> = match pages {
        Some(pages) => pages.to_vec(),
        None => (0..page_ids.len()).collect(),
    };
    for page in picked {
        let Some(page_id) = page_ids.get(page) else {
            return Err(format!("page {} does not exist", page + 1));
        };
        let current = doc
            .get_dictionary(*page_id)
            .ok()
            .and_then(|dict| dict.get(b"Rotate").ok())
            .and_then(|value| match value {
                Object::Integer(n) => Some(*n),
                Object::Real(n) => Some(*n as i64),
                _ => None,
            })
            .unwrap_or(0);
        let rotated = (current + degrees).rem_euclid(360);
        if let Ok(dict) = doc.get_dictionary_mut(*page_id) {
            dict.set("Rotate", Object::Integer(rotated));
        }
    }
    let mut out = Vec::new();
    doc.save_to(&mut out)
        .map_err(|e| format!("can't write the PDF: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cancel() -> AtomicBool {
        AtomicBool::new(false)
    }

    fn two_page_pdf() -> Vec<u8> {
        crate::pdf_text::fixtures::pdf(&[&["Page one"], &["Page two"]], false)
    }

    #[test]
    fn page_ranges_parse() {
        assert_eq!(parse_page_range("", 5).unwrap(), None);
        assert_eq!(
            parse_page_range("1-3,5", 5).unwrap(),
            Some(vec![0, 1, 2, 4])
        );
        assert_eq!(parse_page_range("3-", 5).unwrap(), Some(vec![2, 3, 4]));
        assert!(parse_page_range("6", 5).is_err());
        assert!(parse_page_range("x", 5).is_err());
        assert!(parse_page_range("3-2", 5).is_err());
    }

    #[test]
    fn merge_split_rotate_round_trip() {
        let a = two_page_pdf();
        let b = crate::pdf_text::fixtures::pdf(&[&["Third"]], false);
        let merged = merge_pdfs(
            &[("a.pdf".into(), a.clone()), ("b.pdf".into(), b)],
            &cancel(),
        )
        .unwrap();
        assert_eq!(pdf_page_count(&merged).unwrap(), 3);
        // Merged text survives.
        let out = super::super::extract::extract("merged.pdf", &merged, &cancel()).unwrap();
        assert!(out.text.contains("Page one"), "{}", out.text);
        assert!(out.text.contains("Third"), "{}", out.text);

        let split = split_pdf("a.pdf", &a, None, false).unwrap();
        assert_eq!(split.len(), 2);
        assert_eq!(split[0].name, "a-page-1.pdf");
        assert_eq!(pdf_page_count(&split[1].bytes).unwrap(), 1);
        let one = split_pdf("a.pdf", &a, Some(&[1]), true).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].name, "a-page-2.pdf");

        let rotated = rotate_pdf(&a, 90, Some(&[0])).unwrap();
        let doc = Document::load_mem(&rotated).unwrap();
        let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
        let rotate_of = |id: ObjectId| {
            doc.get_dictionary(id)
                .ok()
                .and_then(|d| d.get(b"Rotate").ok())
                .and_then(|v| match v {
                    Object::Integer(n) => Some(*n),
                    _ => None,
                })
        };
        assert_eq!(rotate_of(pages[0]), Some(90));
        assert_eq!(rotate_of(pages[1]), None);
        // Rotating again accumulates.
        let rotated = rotate_pdf(&rotated, 90, Some(&[0])).unwrap();
        let doc = Document::load_mem(&rotated).unwrap();
        let pages: Vec<ObjectId> = doc.get_pages().into_values().collect();
        let rotate_of = |id: ObjectId| {
            doc.get_dictionary(id)
                .ok()
                .and_then(|d| d.get(b"Rotate").ok())
                .and_then(|v| match v {
                    Object::Integer(n) => Some(*n),
                    _ => None,
                })
        };
        assert_eq!(rotate_of(pages[0]), Some(180));
    }

    #[test]
    fn docx_and_image_to_pdf() {
        let docx = crate::office::fixtures::docx("<w:p><w:r><w:t>Convert me</w:t></w:r></w:p>");
        let pdf = to_pdf("letter.docx", &docx, &cancel()).unwrap();
        assert!(pdf.starts_with(b"%PDF"));
        let out = super::super::extract::extract("letter.pdf", &pdf, &cancel()).unwrap();
        assert!(out.text.contains("Convert me"), "{}", out.text);
        assert!(to_pdf("already.pdf", &pdf, &cancel()).is_err());

        let image = image::RgbaImage::from_pixel(40, 20, image::Rgba([200, 30, 30, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let pdf = to_pdf("photo.png", &png, &cancel()).unwrap();
        assert_eq!(pdf_page_count(&pdf).unwrap(), 1);
    }

    #[test]
    fn image_resize_percent_and_format() {
        let image = image::RgbaImage::from_pixel(100, 50, image::Rgba([10, 20, 30, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let out = image_resize("photo.png", &png, Some(50), None, 80, Some("jpg")).unwrap();
        assert_eq!(out.name, "photo-resized.jpg");
        let decoded = image::load_from_memory(&out.bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (50, 25));
        let out = image_resize("photo.png", &png, None, Some(40), 80, None).unwrap();
        assert_eq!(out.name, "photo-resized.png");
        let decoded = image::load_from_memory(&out.bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (40, 20));
    }
}
