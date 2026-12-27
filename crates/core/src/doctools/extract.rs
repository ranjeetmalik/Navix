// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX Feature 9: extract text and tables from PDF/DOCX/XLSX/PPTX/CSV
//! and plain text. See the module docs of [`super`] for the honest
//! limits (preview-reader caps for tables, PDF table heuristic).

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::office::{Block, OfficeKind, office_kind};

use super::Table;

/// Most characters of extracted text kept for one file.
pub const MAX_TEXT_CHARS: usize = 10_000_000;

/// What extracting one file came to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extracted {
    /// The file's text, line by line.
    pub text: String,
    /// Tables found (document tables, workbook sheets, CSV, PDF column
    /// groups).
    pub tables: Vec<Table>,
    /// A reader cap cut something (see module docs); the UI says so.
    pub truncated: bool,
    /// A note worth showing (e.g. how PDF tables were guessed).
    pub note: Option<String>,
}

impl Extracted {
    /// Text as lines (for compare and convert).
    pub fn lines(&self) -> Vec<String> {
        self.text.lines().map(str::to_string).collect()
    }
}

/// Whether [`extract`] can read this file name.
pub fn extractable(name: &str) -> bool {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    office_kind(name).is_some()
        || matches!(
            ext.as_str(),
            "pdf"
                | "csv"
                | "tsv"
                | "txt"
                | "md"
                | "markdown"
                | "log"
                | "json"
                | "xml"
                | "html"
                | "htm"
                | "rtf"
        )
}

/// Extracts text and tables from one file's bytes. Images are not read
/// here (OCR is Feature 4; the dialog routes them there when it is on).
pub fn extract(name: &str, bytes: &[u8], cancel: &AtomicBool) -> Result<Extracted, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".to_string());
    }
    if bytes.len() as u64 > crate::content::MAX_DOCUMENT_FILE {
        return Err(format!("{name} is too large to extract"));
    }
    if !extractable(name) {
        return Err(format!(
            "{name} does not look like a document NAVIX can extract"
        ));
    }
    if crate::ocr::is_pdf(name) {
        return extract_pdf(bytes, cancel);
    }
    match office_kind(name) {
        Some(OfficeKind::Document) => extract_document(bytes, cancel),
        Some(OfficeKind::Workbook) => extract_workbook(bytes, cancel),
        Some(OfficeKind::Presentation) => {
            let text = office_text(bytes, OfficeKind::Presentation, cancel)?;
            Ok(Extracted {
                text,
                ..Extracted::default()
            })
        }
        None => extract_plain(name, bytes),
    }
}

fn extract_pdf(bytes: &[u8], cancel: &AtomicBool) -> Result<Extracted, String> {
    let mut lines: Vec<String> = Vec::new();
    let mut chars = 0usize;
    let mut stop = || cancel.load(Ordering::Relaxed);
    let mut collect = |line: &str| -> Option<()> {
        chars += line.len() + 1;
        if chars > MAX_TEXT_CHARS {
            return Some(());
        }
        lines.push(line.to_string());
        None
    };
    match crate::pdf_text::search_text_outcome(
        io::Cursor::new(bytes.to_vec()),
        None,
        &mut stop,
        &mut collect,
    ) {
        crate::pdf_text::PdfSearch::Protected => Err("the PDF is password-protected".to_string()),
        _ => {
            let tables = pdf_tables(&lines);
            let note = (!tables.is_empty()).then(|| {
                "PDF tables are guessed from column spacing in the extracted \
                 text; check them before use."
                    .to_string()
            });
            Ok(Extracted {
                text: lines.join("\n"),
                tables,
                truncated: chars > MAX_TEXT_CHARS,
                note,
            })
        }
    }
}

/// Groups consecutive lines that split into the same number (≥2) of
/// columns on tabs or runs of 2+ spaces into tables. A group needs at
/// least two lines; single column-ish lines stay plain text.
pub fn pdf_tables(lines: &[String]) -> Vec<Table> {
    fn split_columns(line: &str) -> Vec<String> {
        let mut cols = Vec::new();
        let mut current = String::new();
        let mut spaces = 0usize;
        for c in line.chars() {
            if c == '\t' {
                cols.push(current.trim().to_string());
                current = String::new();
                spaces = 0;
            } else if c == ' ' {
                spaces += 1;
                if spaces == 2 {
                    cols.push(current.trim().to_string());
                    current = String::new();
                } else if spaces > 2 {
                    // Still in the gap.
                } else {
                    current.push(c);
                }
            } else {
                spaces = 0;
                current.push(c);
            }
        }
        cols.push(current.trim().to_string());
        cols.into_iter().filter(|c| !c.is_empty()).collect()
    }

    let mut tables = Vec::new();
    let mut group: Vec<Vec<String>> = Vec::new();
    let flush = |group: &mut Vec<Vec<String>>, tables: &mut Vec<Table>| {
        if group.len() >= 2 {
            tables.push(Table {
                name: format!("Table {}", tables.len() + 1),
                rows: std::mem::take(group),
            });
        } else {
            group.clear();
        }
    };
    for line in lines {
        let cols = split_columns(line);
        if cols.len() >= 2 && group.first().is_none_or(|first| first.len() == cols.len()) {
            group.push(cols);
        } else {
            flush(&mut group, &mut tables);
            if cols.len() >= 2 {
                group.push(cols);
            }
        }
    }
    flush(&mut group, &mut tables);
    tables
}

/// Streams an Office file's text lines (paragraphs, cells, slides,
/// headers/footers) without the preview caps.
fn office_text(bytes: &[u8], kind: OfficeKind, cancel: &AtomicBool) -> Result<String, String> {
    let mut lines: Vec<String> = Vec::new();
    let mut chars = 0usize;
    let mut stop = || cancel.load(Ordering::Relaxed);
    let mut collect = |line: &str| -> Option<()> {
        chars += line.len() + 1;
        if chars > MAX_TEXT_CHARS {
            return Some(());
        }
        lines.push(line.to_string());
        None
    };
    let reader = io::Cursor::new(bytes.to_vec());
    match crate::office::search_text(reader, kind, &mut stop, &mut collect) {
        Ok(_) => Ok(lines.join("\n")),
        Err(crate::office::OfficeError::Protected) => {
            Err("the document is password-protected".to_string())
        }
        Err(e) => Err(format!("can't read the document: {e}")),
    }
}

fn extract_document(bytes: &[u8], cancel: &AtomicBool) -> Result<Extracted, String> {
    let text = office_text(bytes, OfficeKind::Document, cancel)?;
    // Tables come from the preview reader (first 800 blocks).
    let doc = crate::office::read_document(io::Cursor::new(bytes.to_vec()))
        .map_err(|e| format!("can't read the document: {e}"))?;
    let mut tables = Vec::new();
    for block in &doc.blocks {
        if let Block::Table(rows) = block {
            tables.push(Table {
                name: format!("Table {}", tables.len() + 1),
                rows: rows.clone(),
            });
        }
    }
    Ok(Extracted {
        text,
        tables,
        truncated: doc.truncated,
        note: doc.truncated.then(|| {
            "Tables were read from the first part of the document only \
             (preview reader limit); the extracted text is complete."
                .to_string()
        }),
    })
}

fn extract_workbook(bytes: &[u8], cancel: &AtomicBool) -> Result<Extracted, String> {
    // Sheet names first, then each sheet (200 rows × 40 cols each).
    let first = crate::office::read_workbook(io::Cursor::new(bytes.to_vec()), 0)
        .map_err(|e| format!("can't read the workbook: {e}"))?;
    let names = if first.names.is_empty() {
        vec!["Sheet1".to_string()]
    } else {
        first.names.clone()
    };
    let mut tables = Vec::new();
    let mut text_lines: Vec<String> = Vec::new();
    let mut truncated = false;
    for (index, name) in names.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        let book = if index == 0 {
            first.clone()
        } else {
            crate::office::read_workbook(io::Cursor::new(bytes.to_vec()), index)
                .map_err(|e| format!("can't read the workbook: {e}"))?
        };
        truncated |= book.sheet.more_rows || book.sheet.more_cols || book.sheet.truncated;
        let rows: Vec<Vec<String>> = book
            .sheet
            .rows
            .iter()
            .map(|row| {
                let mut cells: Vec<String> = row.iter().map(|cell| cell.text.clone()).collect();
                while cells.last().is_some_and(|c| c.is_empty()) {
                    cells.pop();
                }
                cells
            })
            .collect();
        if names.len() > 1 {
            text_lines.push(format!("[{name}]"));
        }
        for row in &rows {
            text_lines.push(row.join("\t"));
        }
        tables.push(Table {
            name: name.clone(),
            rows,
        });
    }
    Ok(Extracted {
        text: text_lines.join("\n"),
        tables,
        truncated,
        note: truncated.then(|| {
            "Sheets were read up to 200 rows × 40 columns each \
             (preview reader limit)."
                .to_string()
        }),
    })
}

fn extract_plain(name: &str, bytes: &[u8]) -> Result<Extracted, String> {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    let text = decode_text(bytes)
        .ok_or_else(|| format!("{name} does not look like a document NAVIX can extract"))?;
    let tables = match ext.as_str() {
        "csv" => vec![Table {
            name: "Table 1".to_string(),
            rows: parse_delimited(&text, ','),
        }],
        "tsv" => vec![Table {
            name: "Table 1".to_string(),
            rows: parse_delimited(&text, '\t'),
        }],
        _ => Vec::new(),
    };
    Ok(Extracted {
        text: text.chars().take(MAX_TEXT_CHARS).collect(),
        tables,
        truncated: text.chars().count() > MAX_TEXT_CHARS,
        note: None,
    })
}

/// UTF-8 / UTF-16-with-BOM text; `None` for binary-looking bytes.
fn decode_text(bytes: &[u8]) -> Option<String> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|p| u16::from_be_bytes([p[0], p[1]]))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// Delimited text with `"…"` quoting (doubled quotes inside).
pub fn parse_delimited(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
        } else if c == '"' && field.is_empty() {
            quoted = true;
        } else if c == delimiter {
            row.push(std::mem::take(&mut field));
        } else if c == '\n' {
            row.push(std::mem::take(&mut field));
            rows.push(std::mem::take(&mut row));
        } else if c != '\r' {
            field.push(c);
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cancel() -> AtomicBool {
        AtomicBool::new(false)
    }

    #[test]
    fn pdf_table_heuristic_groups_columns() {
        let lines: Vec<String> = [
            "Invoice 42",
            "Item    Qty   Price",
            "Widget  2     10",
            "Gadget  5     25",
            "Thank you",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let tables = pdf_tables(&lines);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].rows.len(), 3);
        assert_eq!(tables[0].rows[1], ["Widget", "2", "10"]);
        // One column-ish line alone is not a table.
        assert!(pdf_tables(&["a  b".to_string()]).is_empty());
    }

    #[test]
    fn csv_extracts_a_table() {
        let out = extract(
            "data.csv",
            b"name,qty\n\"Wid,get\",2\nGadget,5\n",
            &cancel(),
        )
        .unwrap();
        assert_eq!(out.tables.len(), 1);
        assert_eq!(out.tables[0].rows[1], ["Wid,get", "2"]);
        assert!(out.text.contains("Gadget"));
    }

    #[test]
    fn plain_text_and_binary() {
        let out = extract("notes.txt", "héllo\nworld".as_bytes(), &cancel()).unwrap();
        assert_eq!(out.text, "héllo\nworld");
        assert!(extract("blob.bin", &[0, 1, 2, 0, 3], &cancel()).is_err());
        assert!(extractable("a.docx") && extractable("a.pdf") && !extractable("a.png"));
    }

    #[test]
    fn docx_text_and_tables() {
        // Minimal DOCX via the formats test fixtures.
        let body = "<w:p><w:r><w:t>Hello extract</w:t></w:r></w:p>\
                    <w:tbl><w:tr><w:tc><w:p><w:r><w:t>A1</w:t></w:r></w:p></w:tc>\
                    <w:tc><w:p><w:r><w:t>B1</w:t></w:r></w:p></w:tc></w:tr>\
                    <w:tr><w:tc><w:p><w:r><w:t>A2</w:t></w:r></w:p></w:tc>\
                    <w:tc><w:p><w:r><w:t>B2</w:t></w:r></w:p></w:tc></w:tr></w:tbl>";
        let bytes = crate::office::fixtures::docx(body);
        let out = extract("letter.docx", &bytes, &cancel()).unwrap();
        assert!(out.text.contains("Hello extract"), "{}", out.text);
        assert_eq!(out.tables.len(), 1, "{:?}", out.tables);
        assert_eq!(out.tables[0].rows[0], ["A1", "B1"]);
        assert_eq!(out.tables[0].rows[1], ["A2", "B2"]);
    }

    #[test]
    fn xlsx_sheets_become_tables() {
        let sheet = "<sheetData><row r=\"1\"><c r=\"A1\" t=\"s\"><v>0</v></c>\
                     <c r=\"B1\"><v>42</v></c></row></sheetData>";
        let bytes = crate::office::fixtures::xlsx(&[("Sales", sheet)], &["Widget"], "");
        let out = extract("book.xlsx", &bytes, &cancel()).unwrap();
        assert_eq!(out.tables.len(), 1);
        assert_eq!(out.tables[0].name, "Sales");
        assert_eq!(out.tables[0].rows[0][0], "Widget");
        assert!(out.text.contains("Widget"));
    }

    #[test]
    fn pdf_text_extracts() {
        let bytes = crate::pdf_text::fixtures::pdf(&[&["Hello PDF", "Second line"]], false);
        let out = extract("doc.pdf", &bytes, &cancel()).unwrap();
        assert!(out.text.contains("Hello PDF"), "{}", out.text);
    }
}
