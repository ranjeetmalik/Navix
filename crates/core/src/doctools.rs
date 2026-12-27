// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX Features 7, 8 and 9: compare, batch convert, extract
//! text/tables — the document work behind the dialogs in
//! `explorer/doc_tools.rs`.
//!
//! Everything here is pure and click-driven: the caller hands over file
//! bytes (or two folder paths for a folder diff) and a cancel flag, and
//! gets bytes/text back. Nothing scans, indexes or watches in the
//! background, and nothing writes files — the dialog decides where
//! outputs go and never overwrites an original without the user's
//! explicit tick.
//!
//! Honest limits, said in the UI as well:
//! - Office reading reuses the preview readers (`arke-formats::office`):
//!   a document's tables come from its first 800 blocks and a sheet's
//!   cells from its first 200 rows × 40 columns. `truncated` says when
//!   that cut something. Plain text extraction streams the whole file
//!   (paragraphs, cells, slides) and is not cut that way.
//! - PDF text follows the content-search extractor (first 300 pages);
//!   PDF tables are a column heuristic over the extracted lines, not a
//!   layout analysis.
//! - DOCX/XLSX to PDF is a text rendering (Helvetica, WinAnsi —
//!   characters outside WinAnsi become `?`), not a faithful layout
//!   conversion. Images to PDF embed the picture fitted to A4.
//! - The old binary Office formats (.doc/.xls/.ppt) and encrypted
//!   documents are reported, not read.

pub mod convert;
pub mod diff;
pub mod extract;

/// One extracted table: a name (sheet name, `Table 1`, …) and its rows
/// of cell text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    /// Sheet or table name, for the Excel sheet tab / CSV file name.
    pub name: String,
    /// Rows of cells; rows may be shorter than the widest.
    pub rows: Vec<Vec<String>>,
}

impl Table {
    /// Widest row, in cells.
    pub fn columns(&self) -> usize {
        self.rows.iter().map(Vec::len).max().unwrap_or(0)
    }
}

/// Tables as tab-separated text (what "Copy table" puts on the
/// clipboard, so it pastes into Excel/Sheets as cells). Several tables
/// are separated by a blank line and their name.
pub fn tables_to_tsv(tables: &[Table]) -> String {
    let mut out = String::new();
    for (index, table) in tables.iter().enumerate() {
        if index > 0 {
            out.push_str("\n\n");
            if !table.name.is_empty() {
                out.push_str(&table.name);
                out.push('\n');
            }
        }
        for (row_index, row) in table.rows.iter().enumerate() {
            if row_index > 0 {
                out.push('\n');
            }
            let cells: Vec<String> = row
                .iter()
                .map(|cell| cell.replace(['\t', '\r', '\n'], " "))
                .collect();
            out.push_str(&cells.join("\t"));
        }
    }
    out
}

/// One table as CSV (UTF-8 with BOM so Excel opens it cleanly).
pub fn table_to_csv(table: &Table) -> Vec<u8> {
    let field = |text: &str| format!("\"{}\"", text.replace('"', "\"\""));
    let mut out = String::from("\u{feff}");
    for row in &table.rows {
        out.push_str(&row.iter().map(|c| field(c)).collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
    }
    out.into_bytes()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut crc = i as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
        *slot = crc;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc = table[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// A stored (uncompressed) zip, enough for OOXML packages. (The mail
/// export has its own copy for its register; this one serves the
/// general table writer.)
pub(crate) fn zip_store(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let offset = out.len() as u32;
        let crc = crc32(data);
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
        out.extend_from_slice(&0u16.to_le_bytes()); // stored
        out.extend_from_slice(&[0; 4]); // time/date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&[0; 4]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 10]); // extra/comment/disk/attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let central_at = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_at.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn xml_escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => String::new(),
            c => c.to_string(),
        })
        .collect()
}

fn column_name(mut index: usize) -> String {
    let mut name = Vec::new();
    loop {
        name.push((b'A' + (index % 26) as u8) as char);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    name.iter().rev().collect()
}

/// An Excel sheet name Excel accepts: no `[]:*?/\`, at most 31 chars,
/// not blank, unique among `used` (a number is appended when needed).
fn sheet_name(name: &str, used: &mut Vec<String>) -> String {
    let mut cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\') {
                ' '
            } else {
                c
            }
        })
        .collect();
    cleaned = cleaned.trim().chars().take(31).collect();
    if cleaned.is_empty() {
        cleaned = "Table".to_string();
    }
    let mut candidate = cleaned.clone();
    let mut n = 2;
    while used.iter().any(|u| u.eq_ignore_ascii_case(&candidate)) {
        let suffix = format!(" ({n})");
        let keep = 31usize.saturating_sub(suffix.len());
        candidate = format!("{}{suffix}", cleaned.chars().take(keep).collect::<String>());
        n += 1;
    }
    used.push(candidate.clone());
    candidate
}

/// Tables as a real `.xlsx` workbook, one sheet per table. Numeric-looking
/// cells stay text (extracted values are display text; turning `00123`
/// or `1,234` into numbers would change them).
pub fn tables_to_xlsx(tables: &[Table]) -> Vec<u8> {
    let tables: &[Table] = if tables.is_empty() {
        &[Table {
            name: "Table".to_string(),
            rows: Vec::new(),
        }]
    } else {
        tables
    };
    let mut used = Vec::new();
    let names: Vec<String> = tables
        .iter()
        .map(|t| sheet_name(&t.name, &mut used))
        .collect();
    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    let mut overrides = String::new();
    let mut sheets = String::new();
    let mut rels = String::new();
    for (index, table) in tables.iter().enumerate() {
        let number = index + 1;
        overrides.push_str(&format!(
            "<Override PartName=\"/xl/worksheets/sheet{number}.xml\" \
             ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        ));
        sheets.push_str(&format!(
            "<sheet name=\"{}\" sheetId=\"{number}\" r:id=\"rId{number}\"/>",
            xml_escape(&names[index])
        ));
        rels.push_str(&format!(
            "<Relationship Id=\"rId{number}\" \
             Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" \
             Target=\"worksheets/sheet{number}.xml\"/>"
        ));
        let mut sheet = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
             <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
             <sheetData>",
        );
        for (row_index, row) in table.rows.iter().enumerate() {
            let row_number = row_index + 1;
            sheet.push_str(&format!("<row r=\"{row_number}\">"));
            for (col_index, cell) in row.iter().enumerate() {
                if cell.is_empty() {
                    continue;
                }
                let reference = format!("{}{row_number}", column_name(col_index));
                sheet.push_str(&format!(
                    "<c r=\"{reference}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                    xml_escape(cell)
                ));
            }
            sheet.push_str("</row>");
        }
        sheet.push_str("</sheetData></worksheet>");
        parts.push((
            format!("xl/worksheets/sheet{number}.xml"),
            sheet.into_bytes(),
        ));
    }
    let content_types = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
         {overrides}</Types>"
    );
    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
        </Relationships>";
    let workbook = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
         <sheets>{sheets}</sheets></workbook>"
    );
    let workbook_rels = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{rels}</Relationships>"
    );
    let mut files: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", root_rels.as_bytes()),
        ("xl/workbook.xml", workbook.as_bytes()),
        ("xl/_rels/workbook.xml.rels", workbook_rels.as_bytes()),
    ];
    for (name, data) in &parts {
        files.push((name.as_str(), data.as_slice()));
    }
    zip_store(&files)
}

// ── Text PDF writer ──────────────────────────────────────────────────────

fn pdf_escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if (' '..='~').contains(&c) => out.push(c),
            c if ('\u{a0}'..='\u{ff}').contains(&c) => {
                out.push_str(&format!("\\{:03o}", c as u32));
            }
            _ => out.push('?'),
        }
    }
    out
}

fn wrap_line(line: &str, width: usize) -> Vec<String> {
    if line.chars().count() <= width {
        return vec![line.to_string()];
    }
    let mut out = Vec::new();
    let mut current = String::new();
    for word in line.split_whitespace() {
        if current.chars().count() + word.chars().count() + 1 > width && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    out.push(current);
    out
}

/// Lines of text as a simple A4 PDF (Helvetica, WinAnsi; characters
/// outside WinAnsi become `?`). A line that is exactly `\f` starts a new
/// page. This is the DOCX/XLSX/TXT-to-PDF rendering: readable text, not
/// the original layout.
pub fn text_pdf(lines: &[String]) -> Vec<u8> {
    let mut pages: Vec<Vec<String>> = Vec::new();
    let mut page: Vec<String> = Vec::new();
    for line in lines {
        if line == "\u{c}" {
            pages.push(std::mem::take(&mut page));
            continue;
        }
        for wrapped in wrap_line(line, 92) {
            if page.len() >= 52 {
                pages.push(std::mem::take(&mut page));
            }
            page.push(wrapped);
        }
    }
    if !page.is_empty() || pages.is_empty() {
        pages.push(page);
    }
    // Objects: 1 catalog, 2 pages, 3 font, then per page: page + content.
    let mut objects: Vec<Vec<u8>> = Vec::new();
    let page_ids: Vec<usize> = (0..pages.len()).map(|i| 4 + i * 2).collect();
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let kids: Vec<String> = page_ids.iter().map(|id| format!("{id} 0 R")).collect();
    objects.push(
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        )
        .into_bytes(),
    );
    objects.push(
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_vec(),
    );
    for (i, lines) in pages.iter().enumerate() {
        let content_id = page_ids[i] + 1;
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
                 /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
            )
            .into_bytes(),
        );
        let mut stream = String::from("BT /F1 10 Tf 14 TL 42 800 Td\n");
        for line in lines {
            stream.push_str(&format!("({}) Tj T*\n", pdf_escape(line)));
        }
        stream.push_str("ET");
        objects.push(
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            )
            .into_bytes(),
        );
    }
    assemble_pdf(&objects)
}

/// Assembles numbered objects (1-based, in order) into a PDF file.
pub(crate) fn assemble_pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::from(&b"%PDF-1.4\n"[..]);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsv_csv_and_sheet_names() {
        let tables = vec![
            Table {
                name: "Sales/Q1".to_string(),
                rows: vec![
                    vec!["Item".into(), "Qty".into()],
                    vec!["A\tB".into(), "2".into()],
                ],
            },
            Table {
                name: "Sales/Q1".to_string(),
                rows: vec![vec!["x".into()]],
            },
        ];
        let tsv = tables_to_tsv(&tables);
        assert!(tsv.contains("Item\tQty\nA B\t2"), "{tsv}");
        assert!(tsv.contains("\n\nSales/Q1\nx"), "{tsv}");
        let csv = String::from_utf8(table_to_csv(&tables[0])).unwrap();
        assert!(csv.starts_with("\u{feff}\"Item\",\"Qty\"\r\n"), "{csv:?}");
        let xlsx = tables_to_xlsx(&tables);
        assert_eq!(&xlsx[..2], b"PK");
        // Both sheets present, names made unique and legal.
        let text = String::from_utf8_lossy(&xlsx);
        assert!(text.contains("Sales Q1"), "sheet name cleaned");
        assert!(text.contains("Sales Q1 (2)"), "sheet name uniquified");
    }

    #[test]
    fn text_pdf_is_a_pdf_with_pages() {
        let lines: Vec<String> = (0..60).map(|i| format!("Line {i} (test)")).collect();
        let pdf = text_pdf(&lines);
        assert!(pdf.starts_with(b"%PDF-1.4"));
        assert_eq!(crate::doctools::convert::pdf_page_count(&pdf).unwrap(), 2);
        let pdf = text_pdf(&["one".into(), "\u{c}".into(), "two".into()]);
        assert_eq!(crate::doctools::convert::pdf_page_count(&pdf).unwrap(), 2);
    }
}
