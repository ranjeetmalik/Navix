// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX Feature 7: compare files and folders.
//!
//! - Files: their extracted text (PDF/DOCX/XLSX/PPTX/CSV/plain text via
//!   [`super::extract`]) diffed line by line, with a summary (added /
//!   removed / changed / same) and side-by-side rows for the dialog.
//!   Binary files that extract to nothing compare by size and a hash of
//!   their bytes, said plainly.
//! - Folders: a recursive walk of both sides (on click, with progress
//!   and cancel) comparing relative paths, sizes and modified times
//!   (2-second tolerance, as the pane compare). Contents are not hashed
//!   here — that is the advanced duplicate finder's job — so two files
//!   with the same size and time count as same even if their bytes
//!   differ; the dialog says so.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

/// Most lines diffed exactly (LCS table); beyond it the common head and
/// tail are trimmed and the middle is summarised by line counts.
pub const MAX_DIFF_LINES: usize = 4_000;
/// Most side-by-side rows returned (the summary counts stay exact).
pub const MAX_DIFF_ROWS: usize = 2_000;
/// Most entries walked per folder side.
pub const MAX_FOLDER_ENTRIES: usize = 50_000;

/// What one side-by-side row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Same,
    /// Only on the right.
    Added,
    /// Only on the left.
    Removed,
    /// A removed line paired with an added one.
    Changed,
}

/// One row of the side-by-side view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRow {
    pub kind: DiffKind,
    pub left: Option<String>,
    pub right: Option<String>,
}

/// A line diff with its summary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextDiff {
    pub rows: Vec<DiffRow>,
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
    pub same: usize,
    /// Rows were cut at [`MAX_DIFF_ROWS`] or the middle was summarised
    /// (counts are still exact for the summarised middle as
    /// removed/added, without pairing).
    pub truncated: bool,
}

impl TextDiff {
    /// Nothing differs.
    pub const fn is_same(&self) -> bool {
        self.added == 0 && self.removed == 0 && self.changed == 0
    }

    /// One-line summary for the dialog header.
    pub fn summary(&self) -> String {
        if self.is_same() {
            return format!("Identical text ({} lines)", self.same);
        }
        format!(
            "{} added · {} removed · {} changed · {} same",
            self.added, self.removed, self.changed, self.same
        )
    }
}

/// Diffs two texts line by line. Trailing whitespace is ignored per line
/// (documents reflow it); case is not.
pub fn diff_lines(left: &[String], right: &[String]) -> TextDiff {
    fn norm<'a>(lines: &'a [String]) -> Vec<&'a str> {
        lines.iter().map(|l| l.trim_end()).collect()
    }
    let (left, right) = (norm(left), norm(right));
    // Trim the common head and tail first: most edits are local, and it
    // keeps the LCS table small.
    let mut head = 0;
    while head < left.len() && head < right.len() && left[head] == right[head] {
        head += 1;
    }
    let mut tail = 0;
    while tail < left.len() - head
        && tail < right.len() - head
        && left[left.len() - 1 - tail] == right[right.len() - 1 - tail]
    {
        tail += 1;
    }
    let mid_left = &left[head..left.len() - tail];
    let mid_right = &right[head..right.len() - tail];

    let mut ops: Vec<(DiffKind, Option<String>, Option<String>)> = Vec::new();
    for line in &left[..head] {
        ops.push((
            DiffKind::Same,
            Some(line.to_string()),
            Some(line.to_string()),
        ));
    }
    let mut truncated = false;
    if mid_left.len() * mid_right.len() <= MAX_DIFF_LINES * MAX_DIFF_LINES / 4
        && mid_left.len() <= MAX_DIFF_LINES
        && mid_right.len() <= MAX_DIFF_LINES
    {
        ops.extend(lcs_ops(mid_left, mid_right));
    } else {
        // Too big to diff exactly: report the middle as removed/added
        // (counts exact, pairing unknown) and say so.
        truncated = true;
        for line in mid_left {
            ops.push((DiffKind::Removed, Some(line.to_string()), None));
        }
        for line in mid_right {
            ops.push((DiffKind::Added, None, Some(line.to_string())));
        }
    }
    for line in &left[left.len() - tail..] {
        ops.push((
            DiffKind::Same,
            Some(line.to_string()),
            Some(line.to_string()),
        ));
    }

    // Pair each run of removals with the additions after it into
    // Changed rows (the way side-by-side viewers read).
    let mut rows: Vec<DiffRow> = Vec::new();
    let mut i = 0;
    while i < ops.len() {
        if ops[i].0 == DiffKind::Removed {
            let start = i;
            while i < ops.len() && ops[i].0 == DiffKind::Removed {
                i += 1;
            }
            let removed: Vec<_> = ops[start..i].to_vec();
            let add_start = i;
            while i < ops.len() && ops[i].0 == DiffKind::Added {
                i += 1;
            }
            let added: Vec<_> = ops[add_start..i].to_vec();
            let pairs = removed.len().min(added.len());
            for k in 0..pairs {
                rows.push(DiffRow {
                    kind: DiffKind::Changed,
                    left: removed[k].1.clone(),
                    right: added[k].2.clone(),
                });
            }
            for item in &removed[pairs..] {
                rows.push(DiffRow {
                    kind: DiffKind::Removed,
                    left: item.1.clone(),
                    right: None,
                });
            }
            for item in &added[pairs..] {
                rows.push(DiffRow {
                    kind: DiffKind::Added,
                    left: None,
                    right: item.2.clone(),
                });
            }
        } else {
            let (kind, l, r) = &ops[i];
            rows.push(DiffRow {
                kind: *kind,
                left: l.clone(),
                right: r.clone(),
            });
            i += 1;
        }
    }

    let mut diff = TextDiff {
        truncated,
        ..TextDiff::default()
    };
    for row in &rows {
        match row.kind {
            DiffKind::Same => diff.same += 1,
            DiffKind::Added => diff.added += 1,
            DiffKind::Removed => diff.removed += 1,
            DiffKind::Changed => diff.changed += 1,
        }
    }
    if rows.len() > MAX_DIFF_ROWS {
        // Keep every differing row plus context, cut the long same runs.
        diff.truncated = true;
        rows = cut_same_runs(rows);
    }
    diff.rows = rows;
    diff
}

/// Keeps differing rows with 3 same lines of context around each group;
/// longer same runs collapse to one `…` row.
fn cut_same_runs(rows: Vec<DiffRow>) -> Vec<DiffRow> {
    let mut keep = vec![false; rows.len()];
    for (i, row) in rows.iter().enumerate() {
        if row.kind != DiffKind::Same {
            for j in i.saturating_sub(3)..=(i + 3).min(rows.len() - 1) {
                keep[j] = true;
            }
        }
    }
    let mut out = Vec::new();
    let mut skipped = 0usize;
    for (row, keep) in rows.into_iter().zip(keep) {
        if keep {
            if skipped > 0 {
                out.push(DiffRow {
                    kind: DiffKind::Same,
                    left: Some(format!("… {skipped} unchanged lines …")),
                    right: Some(format!("… {skipped} unchanged lines …")),
                });
                skipped = 0;
            }
            out.push(row);
        } else {
            skipped += 1;
        }
    }
    if skipped > 0 {
        out.push(DiffRow {
            kind: DiffKind::Same,
            left: Some(format!("… {skipped} unchanged lines …")),
            right: Some(format!("… {skipped} unchanged lines …")),
        });
    }
    out.truncate(MAX_DIFF_ROWS + 64);
    out
}

/// LCS diff of the (already head/tail-trimmed) middles.
fn lcs_ops(left: &[&str], right: &[&str]) -> Vec<(DiffKind, Option<String>, Option<String>)> {
    let (n, m) = (left.len(), right.len());
    // lengths[i][j] = LCS of left[i..], right[j..], as u32 rows.
    let mut lengths = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lengths[i][j] = if left[i] == right[j] {
                lengths[i + 1][j + 1] + 1
            } else {
                lengths[i + 1][j].max(lengths[i][j + 1])
            };
        }
    }
    let mut ops = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if left[i] == right[j] {
            ops.push((
                DiffKind::Same,
                Some(left[i].to_string()),
                Some(right[j].to_string()),
            ));
            i += 1;
            j += 1;
        } else if lengths[i + 1][j] >= lengths[i][j + 1] {
            ops.push((DiffKind::Removed, Some(left[i].to_string()), None));
            i += 1;
        } else {
            ops.push((DiffKind::Added, None, Some(right[j].to_string())));
            j += 1;
        }
    }
    while i < n {
        ops.push((DiffKind::Removed, Some(left[i].to_string()), None));
        i += 1;
    }
    while j < m {
        ops.push((DiffKind::Added, None, Some(right[j].to_string())));
        j += 1;
    }
    ops
}

/// Comparing two files: text diff when both extract, else a byte
/// comparison summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileCompare {
    /// Both sides extracted to text.
    Text {
        diff: TextDiff,
        left_lines: usize,
        right_lines: usize,
        /// Either side's extraction was cut by a reader cap.
        truncated: bool,
    },
    /// At least one side has no extractable text: sizes and whether the
    /// bytes are identical.
    Binary {
        identical: bool,
        left_size: u64,
        right_size: u64,
    },
}

/// Compares two files by name + bytes.
pub fn compare_files(
    left_name: &str,
    left: &[u8],
    right_name: &str,
    right: &[u8],
    cancel: &AtomicBool,
) -> FileCompare {
    let left_text = super::extract::extract(left_name, left, cancel).ok();
    let right_text = super::extract::extract(right_name, right, cancel).ok();
    match (left_text, right_text) {
        (Some(l), Some(r)) if !l.text.is_empty() || !r.text.is_empty() => {
            let left_lines = l.lines();
            let right_lines = r.lines();
            FileCompare::Text {
                diff: diff_lines(&left_lines, &right_lines),
                left_lines: left_lines.len(),
                right_lines: right_lines.len(),
                truncated: l.truncated || r.truncated,
            }
        }
        _ => FileCompare::Binary {
            identical: left == right,
            left_size: left.len() as u64,
            right_size: right.len() as u64,
        },
    }
}

/// A recursive folder comparison.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderDiff {
    /// Relative paths only in the left folder.
    pub only_left: Vec<String>,
    /// Relative paths only in the right folder.
    pub only_right: Vec<String>,
    /// Relative paths in both, differing in size or modified time
    /// (or file-vs-folder).
    pub differ: Vec<String>,
    /// Files in both with the same size and (nearly) same time.
    pub same: usize,
    /// A side hit [`MAX_FOLDER_ENTRIES`]; lists may be incomplete.
    pub truncated: bool,
    /// Entries that could not be read.
    pub errors: usize,
}

impl FolderDiff {
    /// One-line summary for the dialog header.
    pub fn summary(&self) -> String {
        format!(
            "{} only in left · {} only in right · {} differ · {} same{}",
            self.only_left.len(),
            self.only_right.len(),
            self.differ.len(),
            self.same,
            if self.truncated { " (truncated)" } else { "" }
        )
    }
}

struct Walked {
    /// Lowercased relative path -> (display path, is_dir, size, mtime secs).
    entries: HashMap<String, (String, bool, u64, i64)>,
    truncated: bool,
    errors: usize,
}

fn walk(
    root: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize),
) -> Result<Walked, String> {
    let mut walked = Walked {
        entries: HashMap::new(),
        truncated: false,
        errors: 0,
    };
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled".to_string());
        }
        let Ok(read) = std::fs::read_dir(&dir) else {
            walked.errors += 1;
            continue;
        };
        for entry in read {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".to_string());
            }
            let Ok(entry) = entry else {
                walked.errors += 1;
                continue;
            };
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                walked.errors += 1;
                continue;
            };
            if meta.file_type().is_symlink() {
                continue; // Never follow links (cycles).
            }
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            seen += 1;
            if seen % 500 == 0 {
                progress(seen);
            }
            if walked.entries.len() >= MAX_FOLDER_ENTRIES {
                walked.truncated = true;
                continue;
            }
            let is_dir = meta.is_dir();
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            walked.entries.insert(
                rel.to_lowercase(),
                (rel, is_dir, if is_dir { 0 } else { meta.len() }, mtime),
            );
            if is_dir {
                stack.push(path);
            }
        }
    }
    progress(seen);
    Ok(walked)
}

/// Compares two folders recursively by relative path, size and modified
/// time. `progress` receives entries walked so far (both sides).
pub fn compare_folders(
    left: &Path,
    right: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(usize),
) -> Result<FolderDiff, String> {
    let mut total = 0usize;
    let left_walk = walk(left, cancel, &mut |n| {
        total = n;
        progress(n);
    })?;
    let right_walk = walk(right, cancel, &mut |n| progress(total + n))?;
    let mut diff = FolderDiff {
        truncated: left_walk.truncated || right_walk.truncated,
        errors: left_walk.errors + right_walk.errors,
        ..FolderDiff::default()
    };
    for (key, (rel, is_dir, size, mtime)) in &left_walk.entries {
        match right_walk.entries.get(key) {
            None => diff.only_left.push(rel.clone()),
            Some((_, other_dir, other_size, other_mtime)) => {
                if is_dir != other_dir {
                    diff.differ.push(rel.clone());
                } else if *is_dir {
                    // Folders match by presence; their contents are
                    // compared as their own entries.
                } else if size != other_size || (mtime - other_mtime).abs() > 2 {
                    diff.differ.push(rel.clone());
                } else {
                    diff.same += 1;
                }
            }
        }
    }
    for (key, (rel, ..)) in &right_walk.entries {
        if !left_walk.entries.contains_key(key) {
            diff.only_right.push(rel.clone());
        }
    }
    diff.only_left.sort();
    diff.only_right.sort();
    diff.differ.sort();
    Ok(diff)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_string).collect()
    }

    #[test]
    fn line_diff_counts_and_pairs_changes() {
        let diff = diff_lines(
            &lines("one\ntwo\nthree\nfour"),
            &lines("one\nTWO\nthree\nfive\nfour"),
        );
        assert_eq!(diff.same, 3);
        assert_eq!(diff.changed, 1, "{diff:?}");
        assert_eq!(diff.added, 1);
        assert_eq!(diff.removed, 0);
        let changed = diff
            .rows
            .iter()
            .find(|r| r.kind == DiffKind::Changed)
            .unwrap();
        assert_eq!(changed.left.as_deref(), Some("two"));
        assert_eq!(changed.right.as_deref(), Some("TWO"));
        assert!(diff_lines(&lines("a\nb"), &lines("a\nb")).is_same());
    }

    #[test]
    fn docx_compare_uses_extracted_text() {
        let a = crate::office::fixtures::docx(
            "<w:p><w:r><w:t>Alpha</w:t></w:r></w:p><w:p><w:r><w:t>Beta</w:t></w:r></w:p>",
        );
        let b = crate::office::fixtures::docx(
            "<w:p><w:r><w:t>Alpha</w:t></w:r></w:p><w:p><w:r><w:t>Gamma</w:t></w:r></w:p>",
        );
        let cancel = AtomicBool::new(false);
        match compare_files("a.docx", &a, "b.docx", &b, &cancel) {
            FileCompare::Text { diff, .. } => {
                assert_eq!(diff.same, 1);
                assert_eq!(diff.changed, 1);
            }
            other => panic!("expected text compare, got {other:?}"),
        }
        match compare_files("a.bin", &[1, 2, 3], "b.bin", &[1, 2, 4], &cancel) {
            FileCompare::Binary { identical, .. } => assert!(!identical),
            other => panic!("expected binary compare, got {other:?}"),
        }
    }

    #[test]
    fn folder_diff_walks_both_sides() {
        let base = std::env::temp_dir().join(format!("navix-folder-diff-{}", std::process::id()));
        let (left, right) = (base.join("left"), base.join("right"));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(left.join("sub")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("same.txt"), b"same").unwrap();
        std::fs::write(right.join("same.txt"), b"same").unwrap();
        std::fs::write(left.join("only-left.txt"), b"x").unwrap();
        std::fs::write(right.join("only-right.txt"), b"y").unwrap();
        std::fs::write(left.join("sub/changed.txt"), b"12345").unwrap();
        std::fs::create_dir_all(right.join("sub")).unwrap();
        std::fs::write(right.join("sub/changed.txt"), b"12").unwrap();
        let cancel = AtomicBool::new(false);
        let diff = compare_folders(&left, &right, &cancel, &mut |_| {}).unwrap();
        assert_eq!(diff.only_left, ["only-left.txt"]);
        assert_eq!(diff.only_right, ["only-right.txt"]);
        assert_eq!(diff.differ, ["sub/changed.txt"]);
        assert_eq!(diff.same, 1);
        let _ = std::fs::remove_dir_all(&base);
    }
}
