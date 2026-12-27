// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX Feature 4: OCR for content search — recognise text in scanned
//! PDFs and images, on click only (a content search the user started),
//! never in the background.
//!
//! Engine choice: Windows' own `Windows.Media.Ocr` through the `windows`
//! crate that is already a dependency. It needs no bundled model, no
//! download and no extra licence: the recogniser languages are the ones
//! installed with Windows / the user's profile. The alternatives were
//! weighed and rejected for this stage:
//!
//! - Tesseract (Apache-2.0) would mean shipping a native library plus
//!   per-language `traineddata` files (several MB each, ~15 MB for English
//!   alone at best quality), a C build in the cross-compile, and language
//!   data management in the installer. Too much weight for a feature that
//!   defaults off.
//! - Pure-Rust OCR crates are either wrappers around Tesseract or small
//!   research models with poor accuracy and their own model downloads.
//!
//! So: on Windows the OS engine is used when a recogniser language is
//! installed; everywhere else — and on Windows without one — the honest
//! state is [`OcrStatus::Missing`] and no text is invented. Callers show
//! that state instead of pretending a scan happened.
//!
//! What gets recognised:
//! - Image files (PNG/JPEG/WebP/BMP/GIF/TIFF) decoded with the `image`
//!   crate already in the build, downscaled to the engine's maximum
//!   dimension when needed.
//! - Scanned PDFs: the embedded page images (the largest image of each
//!   page). JPEG (`DCTDecode`) streams decode directly; raw
//!   `FlateDecode` grey/RGB pixels are read as stored. `JPXDecode`
//!   (JPEG 2000), `CCITTFaxDecode` and `JBIG2Decode` images are counted
//!   as unsupported and reported, not silently skipped. A PDF page that
//!   is a vector drawing with no embedded raster has nothing to OCR here;
//!   rendering pages would need a PDF renderer, which NAVIX does not
//!   bundle.
//!
//! Caps keep one file from eating a search: at most [`MAX_PAGES`] pages
//! and [`MAX_PIXELS`] per image, and the caller polls `cancel` between
//! pages/images. Results are not cached on disk; a repeated search
//! recognises again (the search itself is the user's click).

use std::sync::atomic::{AtomicBool, Ordering};

/// Most PDF pages recognised for one file.
pub const MAX_PAGES: usize = 50;
/// Most pixels in one recognised image (larger images are downscaled).
pub const MAX_PIXELS: u64 = 40_000_000;
/// Largest image file read for OCR.
pub const MAX_IMAGE_FILE: u64 = 50 * 1024 * 1024;

/// Whether an OCR engine can run here, and which one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OcrStatus {
    /// Windows.Media.Ocr with these recogniser language tags installed.
    Windows { languages: Vec<String> },
    /// No engine: not Windows, or no recogniser language installed.
    /// `reason` is shown to the user as-is.
    Missing { reason: String },
}

impl OcrStatus {
    /// An engine can recognise text.
    pub const fn available(&self) -> bool {
        matches!(self, Self::Windows { .. })
    }

    /// One line for the UI: what will (or won't) happen.
    pub fn describe(&self) -> String {
        match self {
            Self::Windows { languages } if languages.is_empty() => {
                "Windows OCR (profile languages)".to_string()
            }
            Self::Windows { languages } => {
                format!("Windows OCR ({})", languages.join(", "))
            }
            Self::Missing { reason } => format!("OCR unavailable: {reason}"),
        }
    }
}

/// The OCR engine's state on this machine. Cheap: it asks the OS, it does
/// not recognise anything.
pub fn status() -> OcrStatus {
    #[cfg(windows)]
    {
        win::status()
    }
    #[cfg(not(windows))]
    {
        OcrStatus::Missing {
            reason: "NAVIX OCR uses Windows' built-in recogniser \
                     (Windows.Media.Ocr), which this system does not have. \
                     No OCR text is produced here."
                .to_string(),
        }
    }
}

/// Why recognising one file produced no text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OcrError {
    /// No engine (see [`status`]); nothing was recognised.
    Missing(String),
    /// The file could not be decoded as an image / scanned PDF.
    Unreadable(String),
    /// The caller cancelled.
    Cancelled,
}

impl std::fmt::Display for OcrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(reason) => write!(f, "OCR unavailable: {reason}"),
            Self::Unreadable(why) => write!(f, "{why}"),
            Self::Cancelled => write!(f, "cancelled"),
        }
    }
}

/// What recognising one file came to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OcrText {
    /// Recognised lines, in reading order (page by page for a PDF).
    pub lines: Vec<String>,
    /// PDF pages that had an embedded image recognised.
    pub pages: usize,
    /// Embedded images in a codec NAVIX cannot decode (JPEG 2000,
    /// CCITT fax, JBIG2): counted so the UI can say so.
    pub unsupported_images: usize,
}

impl OcrText {
    /// The recognised text as one string.
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

/// Extensions recognised as images for OCR.
pub const IMAGE_EXTS: [&str; 9] = [
    "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "ico",
];

/// Whether a file name is an image OCR can read.
pub fn is_ocr_image(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        IMAGE_EXTS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

/// Whether a file name is a PDF (scanned pages are OCR'd from its
/// embedded images).
pub fn is_pdf(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("pdf"))
}

/// Recognises the text of one image file's bytes.
pub fn recognize_image(bytes: &[u8], cancel: &AtomicBool) -> Result<OcrText, OcrError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(OcrError::Cancelled);
    }
    let image = decode_image(bytes)?;
    let lines = recognize_pixels(&image, cancel)?;
    Ok(OcrText {
        lines,
        pages: 1,
        unsupported_images: 0,
    })
}

/// Recognises the scanned pages of one PDF's bytes: the largest embedded
/// image of each page, up to [`MAX_PAGES`]. `progress` is called with
/// `(pages_done, pages_total)` as pages finish. A password-protected PDF
/// is `Unreadable` (the content search reports it through Feature 2
/// before ever reaching OCR).
pub fn recognize_pdf(
    bytes: &[u8],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<OcrText, OcrError> {
    let pages = pdf_page_images(bytes)?;
    let total = pages.images.len();
    let mut out = OcrText {
        unsupported_images: pages.unsupported,
        ..OcrText::default()
    };
    for (done, image) in pages.images.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(OcrError::Cancelled);
        }
        let lines = recognize_pixels(image, cancel)?;
        out.lines.extend(lines);
        out.pages += 1;
        progress(done + 1, total);
    }
    Ok(out)
}

/// Recognises one file by name: image or PDF. Anything else is
/// `Unreadable`.
pub fn recognize_file(name: &str, bytes: &[u8], cancel: &AtomicBool) -> Result<OcrText, OcrError> {
    if is_ocr_image(name) {
        recognize_image(bytes, cancel)
    } else if is_pdf(name) {
        recognize_pdf(bytes, cancel, &mut |_, _| {})
    } else {
        Err(OcrError::Unreadable(format!(
            "{name} is not an image or PDF OCR can read"
        )))
    }
}

/// One decoded image ready for the engine: BGRA8 pixels.
pub(crate) struct Pixels {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bgra: Vec<u8>,
}

fn decode_image(bytes: &[u8]) -> Result<Pixels, OcrError> {
    let image = image::load_from_memory(bytes)
        .map_err(|e| OcrError::Unreadable(format!("can't decode the image: {e}")))?;
    Ok(to_pixels(image))
}

fn to_pixels(image: image::DynamicImage) -> Pixels {
    let image = downscale(image);
    let (width, height) = (image.width(), image.height());
    let rgba = image.to_rgba8();
    let mut bgra = rgba.into_raw();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        // Flatten transparency onto white: scans are opaque, and a
        // transparent background would read as black text on black.
        let alpha = u32::from(pixel[3]);
        if alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * alpha + 255 * (255 - alpha)) / 255) as u8;
            }
            pixel[3] = 255;
        }
    }
    Pixels {
        width,
        height,
        bgra,
    }
}

/// Downscales to [`MAX_PIXELS`] and to the engine's dimension cap when
/// the platform reports one.
fn downscale(image: image::DynamicImage) -> image::DynamicImage {
    let (w, h) = (image.width(), image.height());
    let mut scale = 1.0f64;
    let pixels = u64::from(w) * u64::from(h);
    if pixels > MAX_PIXELS {
        scale = scale.min((MAX_PIXELS as f64 / pixels as f64).sqrt());
    }
    #[cfg(windows)]
    if let Some(max) = win::max_dimension() {
        let longest = w.max(h);
        if longest > max {
            scale = scale.min(f64::from(max) / f64::from(longest));
        }
    }
    if scale >= 1.0 {
        return image;
    }
    let nw = ((f64::from(w) * scale) as u32).max(1);
    let nh = ((f64::from(h) * scale) as u32).max(1);
    image.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
}

fn recognize_pixels(image: &Pixels, cancel: &AtomicBool) -> Result<Vec<String>, OcrError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(OcrError::Cancelled);
    }
    #[cfg(windows)]
    {
        win::recognize(image)
    }
    #[cfg(not(windows))]
    {
        let _ = image;
        match status() {
            OcrStatus::Missing { reason } => Err(OcrError::Missing(reason)),
            OcrStatus::Windows { .. } => unreachable!("no Windows engine off Windows"),
        }
    }
}

/// The page images of a scanned PDF, decoded.
struct PageImages {
    images: Vec<Pixels>,
    unsupported: usize,
}

fn pdf_page_images(bytes: &[u8]) -> Result<PageImages, OcrError> {
    use lopdf::{Document, LoadOptions};
    if bytes.len() as u64 > crate::pdf_text::MAX_FILE {
        return Err(OcrError::Unreadable(
            "the PDF is too large to OCR".to_string(),
        ));
    }
    let options = LoadOptions {
        max_decompressed_size: Some(64 * 1024 * 1024),
        ..LoadOptions::default()
    };
    let doc = Document::load_mem_with_options(bytes, options)
        .map_err(|_| OcrError::Unreadable("can't read the PDF".to_string()))?;
    if doc.is_encrypted() {
        return Err(OcrError::Unreadable(
            "the PDF is password-protected".to_string(),
        ));
    }
    let mut images = Vec::new();
    let mut unsupported = 0usize;
    for page_id in doc.get_pages().into_values().take(MAX_PAGES) {
        let Ok(page_images) = doc.get_page_images(page_id) else {
            continue;
        };
        // The scanned page is the largest image on it; logos and stamps
        // are smaller. One image per page keeps reading order sane.
        let Some(largest) = page_images
            .iter()
            .max_by_key(|img| img.width.saturating_mul(img.height))
        else {
            continue;
        };
        match decode_pdf_image(largest) {
            Some(pixels) => images.push(pixels),
            None => unsupported += 1,
        }
    }
    Ok(PageImages {
        images,
        unsupported,
    })
}

/// Decodes one embedded PDF image: JPEG streams as stored, raw
/// grey/RGB/CMYK pixels after `FlateDecode`. `None` for codecs NAVIX
/// does not decode (JPEG 2000, CCITT, JBIG2) or shapes it cannot trust.
fn decode_pdf_image(img: &lopdf::xobject::PdfImage<'_>) -> Option<Pixels> {
    let filters: Vec<&str> = img
        .filters
        .as_ref()
        .map(|f| f.iter().map(String::as_str).collect())
        .unwrap_or_default();
    if filters.iter().any(|f| *f == "DCTDecode") {
        // The stored content is the JPEG itself.
        return decode_image(img.content).ok();
    }
    if filters
        .iter()
        .any(|f| matches!(*f, "JPXDecode" | "CCITTFaxDecode" | "JBIG2Decode"))
    {
        return None;
    }
    // Raw samples, possibly Flate-compressed. lopdf hands back the stored
    // stream content, so inflate it here when the filter says so.
    let raw: Vec<u8>;
    let samples: &[u8] = if filters.iter().any(|f| *f == "FlateDecode") {
        use std::io::Read as _;
        let mut inflated = Vec::new();
        flate2::read::ZlibDecoder::new(img.content)
            .take(256 * 1024 * 1024)
            .read_to_end(&mut inflated)
            .ok()?;
        raw = inflated;
        &raw
    } else if filters.is_empty() {
        img.content
    } else {
        return None;
    };
    let width = u32::try_from(img.width).ok().filter(|w| *w > 0)?;
    let height = u32::try_from(img.height).ok().filter(|h| *h > 0)?;
    if u64::from(width) * u64::from(height) > MAX_PIXELS * 4 {
        return None;
    }
    let bpc = img.bits_per_component.unwrap_or(8);
    if bpc != 8 {
        // 1/2/4-bit scans (often CCITT anyway) and 16-bit are not read
        // here; counted unsupported by the caller.
        return None;
    }
    let components = match img.color_space.as_deref() {
        Some("DeviceGray" | "CalGray" | "G") => 1usize,
        Some("DeviceRGB" | "CalRGB" | "RGB") => 3,
        Some("DeviceCMYK" | "CMYK") => 4,
        _ => return None,
    };
    let stride = width as usize * components;
    if samples.len() < stride * height as usize {
        return None;
    }
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for row in 0..height as usize {
        let line = &samples[row * stride..(row + 1) * stride];
        for pixel in line.chunks_exact(components) {
            let (r, g, b) = match components {
                1 => (pixel[0], pixel[0], pixel[0]),
                3 => (pixel[0], pixel[1], pixel[2]),
                _ => {
                    // CMYK -> RGB, the plain conversion.
                    let (c, m, y, k) = (
                        u32::from(pixel[0]),
                        u32::from(pixel[1]),
                        u32::from(pixel[2]),
                        u32::from(pixel[3]),
                    );
                    (
                        ((255 - c) * (255 - k) / 255) as u8,
                        ((255 - m) * (255 - k) / 255) as u8,
                        ((255 - y) * (255 - k) / 255) as u8,
                    )
                }
            };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    Some(to_pixels(image::DynamicImage::ImageRgba8(
        image::RgbaImage::from_raw(width, height, rgba)?,
    )))
}

#[cfg(windows)]
mod win {
    //! Windows.Media.Ocr: the OS recogniser, profile languages first.

    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Security::Cryptography::CryptographicBuffer;
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};

    use super::{OcrError, OcrStatus, Pixels};

    /// Joins the multithreaded apartment once per worker thread. A thread
    /// already in a single-threaded apartment (the UI thread) keeps it:
    /// `RPC_E_CHANGED_MODE` is not a failure here.
    fn ensure_apartment() {
        // SAFETY: RoInitialize is safe to call repeatedly on a thread; the
        // apartment lives for the thread's life, which is what a worker
        // recognising pages wants. The result is deliberately ignored:
        // already-initialised (S_FALSE / RPC_E_CHANGED_MODE) still works.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    }

    pub(super) fn status() -> OcrStatus {
        ensure_apartment();
        match OcrEngine::TryCreateFromUserProfileLanguages() {
            Ok(_) => {
                let languages = OcrEngine::AvailableRecognizerLanguages()
                    .map(|langs| {
                        langs
                            .into_iter()
                            .filter_map(|lang| lang.LanguageTag().ok())
                            .map(|tag| tag.to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                OcrStatus::Windows { languages }
            }
            Err(_) => OcrStatus::Missing {
                reason: "Windows has no OCR recogniser language installed for \
                         your profile (Settings > Time & language > Language & \
                         region). No OCR text is produced until one is added."
                    .to_string(),
            },
        }
    }

    pub(super) fn max_dimension() -> Option<u32> {
        ensure_apartment();
        OcrEngine::MaxImageDimension().ok().filter(|max| *max > 0)
    }

    pub(super) fn recognize(image: &Pixels) -> Result<Vec<String>, OcrError> {
        ensure_apartment();
        let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| {
            OcrError::Missing(
                "Windows has no OCR recogniser language installed for your profile".to_string(),
            )
        })?;
        let buffer = CryptographicBuffer::CreateFromByteArray(&image.bgra)
            .map_err(|e| OcrError::Unreadable(format!("OCR buffer failed: {e}")))?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            i32::try_from(image.width).unwrap_or(i32::MAX),
            i32::try_from(image.height).unwrap_or(i32::MAX),
        )
        .map_err(|e| OcrError::Unreadable(format!("OCR bitmap failed: {e}")))?;
        let result = engine
            .RecognizeAsync(&bitmap)
            .and_then(|op| op.join())
            .map_err(|e| OcrError::Unreadable(format!("OCR failed: {e}")))?;
        let mut lines = Vec::new();
        if let Ok(result_lines) = result.Lines() {
            for line in result_lines {
                if let Ok(text) = line.Text() {
                    let text = text.to_string();
                    if !text.trim().is_empty() {
                        lines.push(text);
                    }
                }
            }
        }
        if lines.is_empty()
            && let Ok(text) = result.Text()
        {
            let text = text.to_string();
            lines = text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect();
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([255, 255, 255, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    #[test]
    fn status_is_honest_on_this_system() {
        let status = status();
        if cfg!(windows) {
            // Either state is possible on a Windows box; both describe
            // themselves without claiming text was recognised.
            assert!(!status.describe().is_empty());
        } else {
            assert!(!status.available());
            assert!(status.describe().contains("unavailable"));
        }
    }

    #[test]
    fn missing_engine_never_invents_text() {
        if status().available() {
            return; // A real engine may read the blank page as empty.
        }
        let cancel = AtomicBool::new(false);
        let err = recognize_image(&png_bytes(64, 64), &cancel).unwrap_err();
        assert!(matches!(err, OcrError::Missing(_)), "{err}");
    }

    #[test]
    fn cancel_and_bad_files_are_reported() {
        let cancel = AtomicBool::new(true);
        assert_eq!(
            recognize_image(&png_bytes(8, 8), &cancel),
            Err(OcrError::Cancelled)
        );
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            recognize_image(b"not an image", &cancel),
            Err(OcrError::Unreadable(_))
        ));
        assert!(matches!(
            recognize_file("notes.txt", b"hello", &cancel),
            Err(OcrError::Unreadable(_))
        ));
    }

    #[test]
    fn names_are_classified() {
        assert!(is_ocr_image("scan.JPG"));
        assert!(is_ocr_image("a.tiff"));
        assert!(!is_ocr_image("a.pdf"));
        assert!(is_pdf("Scan.PDF"));
        assert!(!is_pdf("a.png"));
    }

    /// A scanned PDF built by hand: one page, one FlateDecode grey image.
    fn scanned_pdf() -> Vec<u8> {
        use std::io::Write as _;
        let (w, h) = (16u32, 8u32);
        let pixels = vec![200u8; (w * h) as usize];
        let mut compressed = Vec::new();
        flate2::write::ZlibEncoder::new(&mut compressed, flate2::Compression::fast())
            .write_all(&pixels)
            .unwrap();
        let objects: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
              /Resources << /XObject << /Im1 4 0 R >> >> /Contents 5 0 R >>"
                .to_vec(),
            {
                let mut obj = format!(
                    "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} \
                     /ColorSpace /DeviceGray /BitsPerComponent 8 \
                     /Filter /FlateDecode /Length {} >>\nstream\n",
                    compressed.len()
                )
                .into_bytes();
                obj.extend_from_slice(&compressed);
                obj.extend_from_slice(b"\nendstream");
                obj
            },
            b"<< /Length 31 >>\nstream\nq 595 0 0 842 0 0 cm /Im1 Do Q\nendstream".to_vec(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(object);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    #[test]
    fn scanned_pdf_page_images_decode() {
        let pages = pdf_page_images(&scanned_pdf()).unwrap();
        assert_eq!(pages.images.len(), 1);
        assert_eq!(pages.unsupported, 0);
        assert_eq!((pages.images[0].width, pages.images[0].height), (16, 8));
        // Grey 200 on every pixel, BGRA.
        assert_eq!(&pages.images[0].bgra[..4], &[200, 200, 200, 255]);
    }

    #[test]
    fn scanned_pdf_without_engine_is_missing_not_empty() {
        if status().available() {
            return;
        }
        let cancel = AtomicBool::new(false);
        let err = recognize_pdf(&scanned_pdf(), &cancel, &mut |_, _| {}).unwrap_err();
        assert!(matches!(err, OcrError::Missing(_)), "{err}");
    }
}
