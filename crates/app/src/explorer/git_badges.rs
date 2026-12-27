//! NAVIX Git status badges: the current folder's branch and change counts in
//! the status row, and a coloured dot beside each changed item's name.
//!
//! Speed rules, by design:
//! - Read on folder open and on Refresh only. No filesystem watcher, no
//!   polling, no indexing, nothing runs for folders merely passed over in
//!   another pane, and nothing at all while the setting is off.
//! - The read runs on a background thread: it first walks up from the folder
//!   looking for a `.git` entry (a few metadata checks), and only inside a
//!   repository does it run `git status`. Outside a repository the cost is
//!   those checks, once per folder opened.
//! - `git --no-optional-locks status --porcelain=v1 -b -z
//!   --untracked-files=normal -- .` with a hard timeout; a hung or missing
//!   `git` simply leaves no badge. The `-- .` keeps the counts to the folder
//!   being shown (the repository root therefore shows the whole repository).
//! - Results are cached per folder (last [`CACHED_FOLDERS`]) so going back
//!   shows the last known badge at once while a fresh read runs; navigation
//!   and Refresh both invalidate and re-read.

use std::collections::{HashMap, VecDeque};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::Context;

use super::{AppEvent, Explorer, spawn_thread};

/// Folders whose last badge is kept for going back.
const CACHED_FOLDERS: usize = 32;
/// A `git status` that takes longer than this is abandoned (badge stays off).
const TIMEOUT: Duration = Duration::from_secs(3);

/// One item's Git state, for its dot. A folder holding changes takes the
/// strongest state below it (conflicted > deleted > modified > staged >
/// untracked).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GitFileState {
    Modified,
    Staged,
    Untracked,
    Deleted,
    Conflicted,
}

impl GitFileState {
    const fn rank(self) -> u8 {
        match self {
            Self::Untracked => 1,
            Self::Staged => 2,
            Self::Modified => 3,
            Self::Deleted => 4,
            Self::Conflicted => 5,
        }
    }

    /// The dot's colour (0xRRGGBB), readable on light and dark paper.
    pub(crate) const fn rgb(self) -> u32 {
        match self {
            Self::Modified => 0xe8_9c_2a,   // amber
            Self::Staged => 0x3f_b9_50,     // green
            Self::Untracked => 0x8b_94_9e,  // grey
            Self::Deleted => 0xf8_51_49,    // red
            Self::Conflicted => 0xbc_8c_ff, // purple
        }
    }
}

/// What one `git status` read found for the folder shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GitInfo {
    pub(crate) branch: String,
    pub(crate) modified: usize,
    pub(crate) staged: usize,
    pub(crate) untracked: usize,
    pub(crate) deleted: usize,
    pub(crate) conflicted: usize,
    /// State by item name in the folder shown (a folder's state is the
    /// strongest state of anything changed below it).
    pub(crate) files: HashMap<String, GitFileState>,
}

impl GitInfo {
    /// The status-row text: `Git: main · 3 modified · 1 staged · 2 untracked`,
    /// or `Git: main · clean`.
    pub(crate) fn summary(&self) -> String {
        let mut parts = vec![format!("Git: {}", self.branch)];
        let counts = [
            (self.conflicted, "conflicted"),
            (self.modified, "modified"),
            (self.staged, "staged"),
            (self.deleted, "deleted"),
            (self.untracked, "untracked"),
        ];
        let mut any = false;
        for (count, word) in counts {
            if count > 0 {
                any = true;
                parts.push(format!("{count} {word}"));
            }
        }
        if !any {
            parts.push("clean".to_owned());
        }
        parts.join(" · ")
    }
}

/// This pane's Git badge state.
#[derive(Default)]
pub(crate) struct GitBadges {
    /// Folder the badge belongs to (or is being read for).
    dir: Option<PathBuf>,
    info: Option<Arc<GitInfo>>,
    /// Read in flight for `dir`, by generation; a late answer for an older
    /// generation is dropped.
    inflight: Option<u64>,
    generation: u64,
    /// Refresh asked for a re-read of the folder already shown.
    force: bool,
    cache: VecDeque<(PathBuf, Option<Arc<GitInfo>>)>,
}

impl GitBadges {
    /// Refresh: forget the shown folder's cached badge and read it again.
    pub(crate) fn invalidate(&mut self) {
        if let Some(dir) = &self.dir {
            self.cache.retain(|(d, _)| d != dir);
        }
        self.force = true;
    }

    pub(crate) fn summary(&self) -> Option<String> {
        self.info.as_ref().map(|info| info.summary())
    }

    pub(crate) fn state_of(&self, name: &str) -> Option<GitFileState> {
        self.info.as_ref()?.files.get(name).copied()
    }

    fn remember(&mut self, dir: &Path, info: &Option<Arc<GitInfo>>) {
        self.cache.retain(|(d, _)| d != dir);
        self.cache.push_back((dir.to_path_buf(), info.clone()));
        while self.cache.len() > CACHED_FOLDERS {
            self.cache.pop_front();
        }
    }
}

impl Explorer {
    /// Before each render: read the shown folder's Git badge when the folder
    /// changed or Refresh asked. The usual frame (same folder, badge read or
    /// reading) costs one path comparison.
    pub(super) fn sync_git_badges(&mut self) {
        if !self.display.git_badges {
            if self.git.dir.is_some() {
                self.git.dir = None;
                self.git.info = None;
                self.git.inflight = None;
                self.git.force = false;
            }
            return;
        }
        let Some(model) = self.model.as_ref() else {
            return;
        };
        let changed = self.git.dir.as_deref() != Some(model.path.as_path());
        if !changed && !self.git.force {
            return;
        }
        if self.git.inflight.is_some() && !changed && !self.git.force {
            return;
        }
        let path = model.path.clone();
        if changed {
            // Show the last known badge for this folder at once, if any,
            // while the fresh read runs.
            self.git.info = self
                .git
                .cache
                .iter()
                .find(|(d, _)| *d == path)
                .and_then(|(_, info)| info.clone());
            self.git.dir = Some(path.clone());
        }
        self.git.force = false;
        self.git.generation += 1;
        let generation = self.git.generation;
        self.git.inflight = Some(generation);
        let tx = self.events_tx.clone();
        spawn_thread("git-status", move || {
            let info = read_git_status(&path);
            let _ = tx.send(AppEvent::GitStatus {
                dir: path,
                generation,
                info,
            });
        });
    }

    pub(super) fn handle_git_status(
        &mut self,
        dir: PathBuf,
        generation: u64,
        info: Option<GitInfo>,
        cx: &mut Context<Self>,
    ) {
        let info = info.map(Arc::new);
        self.git.remember(&dir, &info);
        if self.git.dir.as_deref() != Some(dir.as_path()) || self.git.inflight != Some(generation) {
            return;
        }
        self.git.inflight = None;
        if self.git.info != info {
            self.git.info = info;
            cx.notify();
        }
    }
}

/// Whether `dir` is inside a Git working tree: a `.git` file or folder in
/// `dir` or an ancestor. Metadata checks only; no `git` process outside a
/// repository.
fn in_repository(dir: &Path) -> bool {
    dir.ancestors().any(|a| a.join(".git").exists())
}

/// One read for `dir`; `None` outside a repository, without `git` on PATH,
/// on timeout, or on any failure — the badge simply stays off.
fn read_git_status(dir: &Path) -> Option<GitInfo> {
    if !in_repository(dir) {
        return None;
    }
    let mut command = Command::new("git");
    command
        .arg("--no-optional-locks")
        .args([
            "status",
            "--porcelain=v1",
            "-b",
            "-z",
            "--untracked-files=normal",
            "--",
            ".",
        ])
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // No console window flashing on Windows.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().ok()?;
    // Drain stdout on its own thread so a large status cannot fill the pipe
    // and stall the child while we wait for it.
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let bytes = rx.recv_timeout(Duration::from_millis(200)).ok()?;
                return parse_porcelain(&bytes);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return None,
        }
    }
}

/// Parses `git status --porcelain=v1 -b -z` output. Paths are relative to
/// the folder shown (`-- .` plus git's relative-paths default), so the
/// first component is the item in this folder.
fn parse_porcelain(bytes: &[u8]) -> Option<GitInfo> {
    let mut info = GitInfo::default();
    let mut fields = bytes.split(|b| *b == 0).peekable();
    let mut branch_seen = false;
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(field).into_owned();
        if let Some(rest) = line.strip_prefix("## ") {
            branch_seen = true;
            info.branch = parse_branch(rest);
            continue;
        }
        // `XY path`; a rename/copy (`R`/`C` in either column) is followed by
        // one extra NUL field holding the original path.
        let bytes_line = line.as_bytes();
        if bytes_line.len() < 4 {
            continue;
        }
        let (x, y) = (bytes_line[0] as char, bytes_line[1] as char);
        let path = &line[3..];
        if x == 'R' || x == 'C' || y == 'R' || y == 'C' {
            let _ = fields.next();
        }
        let state = classify(x, y);
        match state {
            GitFileState::Modified => info.modified += 1,
            GitFileState::Staged => info.staged += 1,
            GitFileState::Untracked => info.untracked += 1,
            GitFileState::Deleted => info.deleted += 1,
            GitFileState::Conflicted => info.conflicted += 1,
        }
        if let Some(item) = path.split(['/', '\\']).next().filter(|s| !s.is_empty()) {
            let entry = info.files.entry(item.to_owned()).or_insert(state);
            if state.rank() > entry.rank() {
                *entry = state;
            }
        }
    }
    branch_seen.then_some(info)
}

/// `main...origin/main [ahead 1]`, `HEAD (no branch)`, or
/// `No commits yet on main` -> the branch name shown.
fn parse_branch(rest: &str) -> String {
    if let Some(name) = rest.strip_prefix("No commits yet on ") {
        return name.trim().to_owned();
    }
    if rest.starts_with("HEAD") {
        return "detached HEAD".to_owned();
    }
    rest.split("...")
        .next()
        .unwrap_or(rest)
        .split_whitespace()
        .next()
        .unwrap_or(rest)
        .to_owned()
}

fn classify(x: char, y: char) -> GitFileState {
    if x == '?' && y == '?' {
        return GitFileState::Untracked;
    }
    // Unmerged: both changed, or either side unmerged/deleted-by-other.
    if x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D') {
        return GitFileState::Conflicted;
    }
    if x == 'D' || y == 'D' {
        return GitFileState::Deleted;
    }
    // Worktree change wins over the staged column for the dot: it is the
    // part not yet in the index. A purely staged change is Staged.
    if y != ' ' && y != '?' {
        return GitFileState::Modified;
    }
    GitFileState::Staged
}

#[cfg(test)]
mod tests {
    use super::{GitFileState, parse_porcelain};

    #[test]
    fn parses_branch_counts_and_dots() {
        let out = b"## main...origin/main [ahead 1]\0 M src/main.rs\0M  staged.txt\0?? new.txt\0?? newdir/\0 D gone.txt\0UU clash.txt\0R  renamed.txt\0old.txt\0";
        let info = parse_porcelain(out).unwrap();
        assert_eq!(info.branch, "main");
        assert_eq!(info.modified, 1);
        assert_eq!(info.staged, 2); // staged.txt + the rename
        assert_eq!(info.untracked, 2);
        assert_eq!(info.deleted, 1);
        assert_eq!(info.conflicted, 1);
        // The folder holding a modified file takes its state.
        assert_eq!(info.files["src"], GitFileState::Modified);
        assert_eq!(info.files["newdir"], GitFileState::Untracked);
        assert_eq!(info.files["renamed.txt"], GitFileState::Staged);
        assert!(!info.files.contains_key("old.txt"));
        assert_eq!(
            info.summary(),
            "Git: main · 1 conflicted · 1 modified · 2 staged · 1 deleted · 2 untracked"
        );
    }

    #[test]
    fn clean_and_detached_and_unborn() {
        let clean = parse_porcelain(b"## feature/x\0").unwrap();
        assert_eq!(clean.summary(), "Git: feature/x · clean");
        let detached = parse_porcelain(b"## HEAD (no branch)\0").unwrap();
        assert_eq!(detached.branch, "detached HEAD");
        let unborn = parse_porcelain(b"## No commits yet on trunk\0?? a.txt\0").unwrap();
        assert_eq!(unborn.branch, "trunk");
        assert_eq!(unborn.untracked, 1);
        // No branch header: not a status we trust.
        assert!(parse_porcelain(b" M a.txt\0").is_none());
    }

    #[test]
    fn strongest_state_wins_for_a_folder() {
        let out = b"## main\0?? dir/new.txt\0 M dir/changed.txt\0";
        let info = parse_porcelain(out).unwrap();
        assert_eq!(info.files["dir"], GitFileState::Modified);
    }
}
