// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX tags, colour labels and notes for files and folders.
//!
//! Stored in NAVIX's own file, `%APPDATA%\Arke\navix-tags.json`, next to the
//! settings (like `workspaces.json`): one entry per path, keyed by the
//! normalized path key (`arke_core::path::key`, so case and separator
//! spellings of the same Windows path are one entry). The files themselves
//! are never modified — no NTFS alternate data streams, no extended
//! attributes.
//!
//! Nothing is scanned, indexed or watched in the background. The file is
//! read once at startup on a background thread; after that, lookups are
//! plain hash-map reads for the items of the folder being drawn, and the
//! only file-system checks ever made are the stale-entry cleanup the user
//! starts in Settings (background thread, progress and Cancel, and it only
//! ever looks at paths already in this file). Renaming or moving an item
//! inside NAVIX moves its entry to the new path ([`NavixTagStore::rebase`],
//! called from the one place renames end and from finished moves); an item
//! renamed by another program keeps its old entry until the cleanup removes
//! it as stale.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{App, AppContext, Context, Entity, Global, Task};
use serde::{Deserialize, Serialize};

/// A burst of changes (tagging several items) becomes one write.
const SAVE_DELAY: Duration = Duration::from_millis(300);
/// Written into the file so a later format can tell old files apart.
const FILE_VERSION: u32 = 1;

/// A user-created colour label definition (unlimited).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CustomLabel {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) rgb: u32,
}

/// Parse "#RRGGBB", "RRGGBB" or "R,G,B" into 0xRRGGBB.
pub(crate) fn parse_colour(text: &str) -> Option<u32> {
    let t = text.trim().trim_start_matches('#');
    if t.contains(',') {
        let parts: Vec<&str> = t.split(',').map(str::trim).collect();
        if parts.len() != 3 {
            return None;
        }
        let mut rgb = 0u32;
        for part in parts {
            rgb = (rgb << 8) | part.parse::<u32>().ok().filter(|v| *v <= 255)?;
        }
        return Some(rgb);
    }
    (t.len() == 6)
        .then(|| u32::from_str_radix(t, 16).ok())
        .flatten()
}

/// A colour label, like Finder's. `None` in an entry means no label.
/// Built-ins serialize as before ("red"); custom as {"custom":{...}} so
/// old tags files keep reading and existing labels are preserved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Label {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Grey,
    Custom(CustomLabel),
}
impl Serialize for Label {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        match self {
            Self::Custom(c) => {
                let mut m = ser.serialize_map(Some(1))?;
                m.serialize_entry("custom", c)?;
                m.end()
            }
            other => ser.serialize_str(match other {
                Self::Red => "red",
                Self::Orange => "orange",
                Self::Yellow => "yellow",
                Self::Green => "green",
                Self::Blue => "blue",
                Self::Purple => "purple",
                _ => "grey",
            }),
        }
    }
}
impl<'de> Deserialize<'de> for Label {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Name(String),
            Custom { custom: CustomLabel },
        }
        Ok(match Repr::deserialize(de)? {
            Repr::Custom { custom } => Self::Custom(custom),
            Repr::Name(n) => match n.as_str() {
                "red" => Self::Red,
                "orange" => Self::Orange,
                "yellow" => Self::Yellow,
                "green" => Self::Green,
                "blue" => Self::Blue,
                "purple" => Self::Purple,
                "grey" | "gray" => Self::Grey,
                _ => return Err(serde::de::Error::unknown_variant(&n, &["red", "custom"])),
            },
        })
    }
}

impl Label {
    /// Every label, in the order the pickers show them.
    pub(crate) const ALL: [Self; 7] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Blue,
        Self::Purple,
        Self::Grey,
    ];

    /// The dot's colour, readable on light and dark rows alike.
    pub(crate) fn rgb(&self) -> u32 {
        match self {
            Self::Red => 0xE0_3A_3A,
            Self::Orange => 0xE8_7A_1E,
            Self::Yellow => 0xD9_A4_04,
            Self::Green => 0x2E_9E_4F,
            Self::Blue => 0x2B_6C_D9,
            Self::Purple => 0x7C_3A_ED,
            Self::Grey => 0x8A_8A_8A,
            Self::Custom(c) => c.rgb,
        }
    }
    pub(crate) fn is_custom(&self, id: &str) -> bool {
        matches!(self, Self::Custom(c) if c.id == id)
    }

    /// The name the type-to-filter matches and the pickers announce.
    pub(crate) fn name(&self) -> std::borrow::Cow<'static, str> {
        use rust_i18n::t;
        match self {
            Self::Red => t!("tags.label_red"),
            Self::Orange => t!("tags.label_orange"),
            Self::Yellow => t!("tags.label_yellow"),
            Self::Green => t!("tags.label_green"),
            Self::Blue => t!("tags.label_blue"),
            Self::Purple => t!("tags.label_purple"),
            Self::Grey => t!("tags.label_grey"),
            Self::Custom(c) => std::borrow::Cow::Owned(c.name.clone()),
        }
    }
}

/// A folder's own icon (NAVIX custom folder icons, cosmetic only): one of
/// the built-in glyphs in a colour, or an image file the user picked
/// (`.ico` / `.png`). Stored here, keyed by the folder's path like the
/// tags, so renaming or moving the folder in NAVIX rebases it the same
/// way and the stale-entry cleanup covers it. Nothing is scanned: the
/// image is read by GPUI only when a row showing that folder is drawn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum FolderIcon {
    /// A built-in glyph (`crate::folder_icon::BUILTINS` key) in a colour;
    /// `None` colour is the theme's folder colour.
    Glyph {
        glyph: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<Label>,
    },
    /// An image file picked by the user.
    File { path: PathBuf },
}

/// What NAVIX remembers about one file or folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TagEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) label: Option<Label>,
    /// The folder's custom icon, if the user gave it one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) icon: Option<FolderIcon>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) note: String,
}

impl TagEntry {
    /// Nothing set: the entry is dropped rather than stored.
    pub(crate) fn is_empty(&self) -> bool {
        self.label.is_none()
            && self.icon.is_none()
            && self.tags.is_empty()
            && self.note.trim().is_empty()
    }

    /// The tags as one line, for the Tags column and the edit field.
    pub(crate) fn tags_text(&self) -> String {
        self.tags.join(", ")
    }

    /// Whether the type-to-filter's `needle` (already lowercase) matches
    /// this entry: a tag, the note, or the label's name containing it.
    pub(crate) fn matches(&self, needle: &str) -> bool {
        self.tags
            .iter()
            .any(|tag| tag.to_lowercase().contains(needle))
            || self.note.to_lowercase().contains(needle)
            || self
                .label
                .as_ref()
                .is_some_and(|label| label.name().to_lowercase().contains(needle))
    }
}

/// The tags as typed (comma-separated) cleaned up: trimmed, empties and
/// case-insensitive repeats dropped, order kept.
pub(crate) fn parse_tags(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split(',') {
        let tag = part.trim();
        if !tag.is_empty() && !out.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
            out.push(tag.to_owned());
        }
    }
    out
}

/// One stored entry: the path as last known (for the cleanup and for
/// rebasing what is under a renamed folder) and what is remembered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stored {
    path: PathBuf,
    #[serde(flatten)]
    entry: TagEntry,
}

/// Every entry, by path key. Cloned cheaply behind an `Arc` for the panes:
/// a pane keeps the snapshot it draws from and swaps it when the store
/// notifies, so drawing a row is one hash lookup and never needs `cx`.
pub(crate) type Snapshot = Arc<HashMap<String, TagEntry>>;

/// The custom folder icons alone, mirrored process-wide so surfaces that
/// draw a place without a `cx` in hand (sidebar, breadcrumb, tab, tree —
/// all through `assets::place_visual`) can look one up by path. Replaced
/// whenever the store's snapshot is; empty (the common case) costs one
/// atomic read per lookup.
static ICONS: std::sync::RwLock<Option<Arc<HashMap<String, FolderIcon>>>> =
    std::sync::RwLock::new(None);

/// The custom icon of the folder at `path`, if the user gave it one.
pub(crate) fn icon_for(path: &Path) -> Option<FolderIcon> {
    let icons = ICONS.read().ok()?;
    icons.as_ref()?.get(&arke_core::path::key(path)).cloned()
}

fn publish_icons(entries: &HashMap<String, Stored>) {
    let icons: HashMap<String, FolderIcon> = entries
        .iter()
        .filter_map(|(key, stored)| stored.entry.icon.clone().map(|icon| (key.clone(), icon)))
        .collect();
    if let Ok(mut slot) = ICONS.write() {
        *slot = (!icons.is_empty()).then(|| Arc::new(icons));
    }
}

/// The snapshot's entry for `path`, if it has one.
pub(crate) fn entry_of<'a>(snapshot: &'a Snapshot, path: &Path) -> Option<&'a TagEntry> {
    if snapshot.is_empty() {
        return None;
    }
    snapshot.get(&arke_core::path::key(path))
}

/// The file as written.
#[derive(Serialize)]
struct StoredFile<'a> {
    version: u32,
    #[serde(default, skip_serializing_if = "<[CustomLabel]>::is_empty")]
    labels: &'a [CustomLabel],
    entries: &'a [Stored],
}
type Loaded = (HashMap<String, Stored>, Vec<CustomLabel>);

/// Parse the file. Entries that can't be read (a mangled hand edit) and
/// empty ones are skipped; a path listed twice keeps its first entry.
fn parse(bytes: &[u8]) -> Result<Loaded, serde_json::Error> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    let mut out: HashMap<String, Stored> = HashMap::new();
    for item in value
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let Ok(stored) = serde_json::from_value::<Stored>(item.clone()) else {
            continue;
        };
        if stored.entry.is_empty() {
            continue;
        }
        out.entry(arke_core::path::key(&stored.path))
            .or_insert(stored);
    }
    let labels: Vec<CustomLabel> = value
        .get("labels")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    Ok((out, labels))
}

/// Read the file; a missing file is simply no tags yet.
fn load(path: &Path) -> Loaded {
    match std::fs::read(path) {
        Ok(bytes) => parse(&bytes).unwrap_or_else(|err| {
            // Keep the broken file for the user to look at; it is replaced
            // on the next save.
            log::warn!("{} is not a tags file: {err}", path.display());
            (HashMap::new(), Vec::new())
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (HashMap::new(), Vec::new()),
        Err(err) => {
            log::warn!("could not read {}: {err}", path.display());
            (HashMap::new(), Vec::new())
        }
    }
}

/// Write through a temporary file and a rename, so a crash halfway never
/// leaves a broken file. Entries are sorted by path so the file is stable
/// to look at and diff.
fn save(path: &Path, entries: &HashMap<String, Stored>, labels: &[CustomLabel]) {
    let mut list: Vec<Stored> = entries.values().cloned().collect();
    list.sort_by(|a, b| a.path.cmp(&b.path));
    let json = match serde_json::to_vec_pretty(&StoredFile {
        version: FILE_VERSION,
        labels,
        entries: &list,
    }) {
        Ok(json) => json,
        Err(err) => {
            log::warn!("could not encode the tags: {err}");
            return;
        }
    };
    if let Some(dir) = path.parent()
        && let Err(err) = std::fs::create_dir_all(dir)
    {
        log::warn!("could not write {}: {err}", path.display());
        return;
    }
    let tmp = path.with_extension("json.tmp");
    if let Err(err) = arke_core::fs::replace_file(path, &tmp, json) {
        log::warn!("could not write {}: {err}", path.display());
    }
}

/// `%APPDATA%\Arke\navix-tags.json`, next to the settings (string work only).
pub(crate) fn default_path() -> Option<PathBuf> {
    crate::paths::roaming_file("navix-tags.json")
}

/// The stale-entry cleanup, while it runs or as it last ended (Settings
/// shows it; nothing else reads it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Cleanup {
    Running { done: usize, total: usize },
    Done { removed: usize, kept: usize },
    Cancelled { removed: usize },
}

/// The app-wide tags. Panes draw from a [`Snapshot`] of it and follow it
/// (`redraw::Stores::TAGS`); edits go through [`NavixTagStore::set`].
pub(crate) struct NavixTagStore {
    entries: HashMap<String, Stored>,
    labels: Vec<CustomLabel>,
    snapshot: Snapshot,
    /// Bumped on every change; the type-to-filter's cache key carries it,
    /// so tagging an item re-runs an active filter.
    revision: u64,
    /// Changed before the file finished loading (kept over what was on disk).
    dirty: bool,
    path: Option<PathBuf>,
    writer: Option<flume::Sender<Loaded>>,
    save_task: Option<Task<()>>,
    cleanup: Option<Cleanup>,
    cleanup_cancel: Option<Arc<AtomicBool>>,
}

struct GlobalNavixTags(Entity<NavixTagStore>);

impl Global for GlobalNavixTags {}

impl NavixTagStore {
    /// Create the app-wide tags and read the file in the background. `path`
    /// is `None` to keep them in memory only (tests, benchmarks).
    pub(crate) fn init(path: Option<PathBuf>, cx: &mut App) -> Entity<Self> {
        let store = cx.new(|_| Self {
            entries: HashMap::new(),
            labels: Vec::new(),
            snapshot: Arc::default(),
            revision: 0,
            dirty: false,
            path: path.clone(),
            writer: None,
            save_task: None,
            cleanup: None,
            cleanup_cancel: None,
        });
        cx.set_global(GlobalNavixTags(store.clone()));
        let Some(path) = path else {
            return store;
        };
        let (tx, rx) = flume::bounded::<Loaded>(1);
        crate::explorer::spawn_thread("tags-load", move || {
            let _ = tx.send(load(&path));
        });
        let weak = store.downgrade();
        cx.spawn(async move |cx| {
            let Ok(loaded) = rx.recv_async().await else {
                return;
            };
            let _ = weak.update(cx, |store, cx| {
                if !store.dirty {
                    (store.entries, store.labels) = loaded;
                    store.refresh_snapshot();
                }
                cx.notify();
            });
        })
        .detach();
        store
    }

    /// The app-wide tags; created in memory only if nothing set them up
    /// (GPUI tests).
    pub(crate) fn global(cx: &mut App) -> Entity<Self> {
        match cx.try_global::<GlobalNavixTags>() {
            Some(g) => g.0.clone(),
            None => Self::init(None, cx),
        }
    }

    /// The snapshot panes draw from.
    pub(crate) fn snapshot(&self) -> Snapshot {
        Arc::clone(&self.snapshot)
    }

    pub(crate) const fn revision(&self) -> u64 {
        self.revision
    }

    /// How many paths have an entry.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn labels(&self) -> &[CustomLabel] {
        &self.labels
    }
    /// Create or edit a custom label; editing updates every item using it.
    pub(crate) fn upsert_label(&mut self, mut label: CustomLabel, cx: &mut Context<Self>) {
        label.name = label.name.trim().to_owned();
        if label.name.is_empty() {
            return;
        }
        if label.id.is_empty() {
            label.id = format!(
                "custom-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            );
        }
        match self.labels.iter_mut().find(|l| l.id == label.id) {
            Some(old) => *old = label.clone(),
            None => self.labels.push(label.clone()),
        }
        for stored in self.entries.values_mut() {
            if stored
                .entry
                .label
                .as_ref()
                .is_some_and(|l| l.is_custom(&label.id))
            {
                stored.entry.label = Some(Label::Custom(label.clone()));
            }
            if let Some(FolderIcon::Glyph { color: Some(c), .. }) = &mut stored.entry.icon
                && c.is_custom(&label.id)
            {
                *c = Label::Custom(label.clone());
            }
        }
        self.changed(cx);
    }
    /// Delete a custom label definition and clear it from items using it.
    pub(crate) fn delete_label(&mut self, id: &str, cx: &mut Context<Self>) {
        self.labels.retain(|l| l.id != id);
        self.entries.retain(|_, stored| {
            if stored.entry.label.as_ref().is_some_and(|l| l.is_custom(id)) {
                stored.entry.label = None;
            }
            if let Some(FolderIcon::Glyph { color, .. }) = &mut stored.entry.icon
                && color.as_ref().is_some_and(|c| c.is_custom(id))
            {
                *color = None;
            }
            !stored.entry.is_empty()
        });
        self.changed(cx);
    }
    pub(crate) const fn cleanup(&self) -> Option<&Cleanup> {
        self.cleanup.as_ref()
    }

    /// What is remembered about `path`, if anything.
    pub(crate) fn entry(&self, path: &Path) -> Option<&TagEntry> {
        entry_of(&self.snapshot, path)
    }

    fn refresh_snapshot(&mut self) {
        self.snapshot = Arc::new(
            self.entries
                .iter()
                .map(|(key, stored)| (key.clone(), stored.entry.clone()))
                .collect(),
        );
        self.revision = self.revision.wrapping_add(1);
        publish_icons(&self.entries);
    }

    /// Sets `entry` on every path in `paths` (an empty entry clears them),
    /// and saves soon. The one edit path: the context-menu dialog and
    /// Properties both end here.
    pub(crate) fn set(&mut self, paths: &[PathBuf], entry: &TagEntry, cx: &mut Context<Self>) {
        let mut changed = false;
        for path in paths {
            let key = arke_core::path::key(path);
            if entry.is_empty() {
                changed |= self.entries.remove(&key).is_some();
            } else {
                let stored = Stored {
                    path: path.clone(),
                    entry: entry.clone(),
                };
                if self.entries.get(&key) != Some(&stored) {
                    self.entries.insert(key, stored);
                    changed = true;
                }
            }
        }
        if changed {
            self.changed(cx);
        }
    }

    /// Items renamed or moved inside NAVIX (`pairs`: old path, new path):
    /// their entries — and the entries of everything under a renamed
    /// folder — follow to the new path. A batch where one item takes the
    /// name another gave up is settled by taking every entry out first, so
    /// each lands on its own new path. An entry already on a destination
    /// path (a stale one, say) is replaced by the moved item's.
    pub(crate) fn rebase(&mut self, pairs: &[(PathBuf, PathBuf)], cx: &mut Context<Self>) {
        if self.entries.is_empty() || pairs.is_empty() {
            return;
        }
        // Where each stored path goes: itself or a folder above it renamed.
        // Longest old path first, so a nested rename wins over its parent's.
        let mut moves: Vec<(&Path, &Path)> =
            pairs.iter().map(|(from, to)| (&**from, &**to)).collect();
        moves.sort_by_key(|(from, _)| std::cmp::Reverse(from.components().count()));
        let rebased = |path: &Path| -> Option<PathBuf> {
            // By path key, so another spelling (case, separators) of the
            // same folder still matches; the rest is taken by components.
            let key = arke_core::path::key(path);
            let (from, to) = moves.iter().find(|(from, _)| {
                let from_key = arke_core::path::key(from);
                key == from_key
                    || key
                        .strip_prefix(&from_key)
                        .is_some_and(|rest| rest.starts_with(['\\', '/']))
            })?;
            let rest: PathBuf = path.components().skip(from.components().count()).collect();
            Some(if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            })
        };
        let mut taken: Vec<(String, Stored)> = Vec::new();
        let keys: Vec<String> = self.entries.keys().cloned().collect();
        for key in keys {
            let Some(stored) = self.entries.get(&key) else {
                continue;
            };
            if let Some(new_path) = rebased(&stored.path)
                && new_path != stored.path
                && let Some(stored) = self.entries.remove(&key)
            {
                taken.push((
                    arke_core::path::key(&new_path),
                    Stored {
                        path: new_path,
                        entry: stored.entry,
                    },
                ));
            }
        }
        if taken.is_empty() {
            return;
        }
        for (key, stored) in taken {
            self.entries.insert(key, stored);
        }
        self.changed(cx);
    }

    /// Settings › Tags: check every stored path still exists and drop the
    /// ones that don't. Only ever started by that button; runs on one
    /// background thread over the stored paths only (never a folder scan),
    /// reporting progress, and can be cancelled — what it already found
    /// stale is still removed, since those paths are gone either way.
    pub(crate) fn start_cleanup(&mut self, cx: &mut Context<Self>) {
        if matches!(self.cleanup, Some(Cleanup::Running { .. })) {
            return;
        }
        let paths: Vec<PathBuf> = self
            .entries
            .values()
            .map(|stored| stored.path.clone())
            .collect();
        let total = paths.len();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cleanup_cancel = Some(Arc::clone(&cancel));
        self.cleanup = Some(Cleanup::Running { done: 0, total });
        cx.notify();
        let (tx, rx) = flume::unbounded::<CleanupMsg>();
        crate::explorer::spawn_thread("tags-cleanup", move || {
            let mut stale: Vec<PathBuf> = Vec::new();
            let mut cancelled = false;
            for (ix, path) in paths.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    cancelled = true;
                    break;
                }
                // Only plain local paths are checked: a server or archive
                // path is kept, since asking could hang or need a login.
                if is_local(path) && !path.exists() {
                    stale.push(path.clone());
                }
                if ix % 64 == 63 {
                    let _ = tx.send(CleanupMsg::Progress(ix + 1));
                }
            }
            let _ = tx.send(CleanupMsg::Finished { stale, cancelled });
        });
        cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv_async().await {
                let live = this
                    .update(cx, |store, cx| {
                        match msg {
                            CleanupMsg::Progress(done) => {
                                if let Some(Cleanup::Running { total, .. }) = store.cleanup {
                                    store.cleanup = Some(Cleanup::Running { done, total });
                                }
                            }
                            CleanupMsg::Finished { stale, cancelled } => {
                                let mut removed = 0;
                                for path in &stale {
                                    // Only if it is still the entry that was
                                    // checked: one re-tagged meanwhile at a
                                    // path that exists again stays.
                                    let key = arke_core::path::key(path);
                                    if store.entries.get(&key).is_some_and(|s| &s.path == path)
                                        && store.entries.remove(&key).is_some()
                                    {
                                        removed += 1;
                                    }
                                }
                                store.cleanup_cancel = None;
                                store.cleanup = Some(if cancelled {
                                    Cleanup::Cancelled { removed }
                                } else {
                                    Cleanup::Done {
                                        removed,
                                        kept: store.entries.len(),
                                    }
                                });
                                if removed > 0 {
                                    store.changed(cx);
                                    return true;
                                }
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
    }

    /// Cancels the running cleanup (Settings' Cancel button).
    pub(crate) fn cancel_cleanup(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = &self.cleanup_cancel {
            cancel.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.refresh_snapshot();
        self.schedule_save(cx);
        cx.notify();
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |store, _| store.send_to_writer());
        }));
    }

    fn send_to_writer(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let entries = (self.entries.clone(), self.labels.clone());
        let writer = self.writer.get_or_insert_with(|| {
            let (tx, rx) = flume::unbounded::<Loaded>();
            // One thread writes in order, so an older set can never land
            // after a newer one.
            crate::explorer::spawn_thread("tags-save", move || {
                while let Ok(mut entries) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        entries = newer;
                    }
                    save(&path, &entries.0, &entries.1);
                }
            });
            tx
        });
        if writer.send(entries).is_err() {
            self.writer = None;
        }
    }
}

enum CleanupMsg {
    Progress(usize),
    Finished {
        stale: Vec<PathBuf>,
        cancelled: bool,
    },
}

/// A plain local path (`C:\...`, or absolute off Windows): the only kind
/// the cleanup checks, as checking a network path could hang.
fn is_local(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let drive =
        text.len() >= 3 && text.as_bytes()[1] == b':' && matches!(text.as_bytes()[2], b'\\' | b'/');
    drive || (cfg!(not(windows)) && path.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(label: Option<Label>, tags: &[&str], note: &str) -> TagEntry {
        TagEntry {
            label,
            icon: None,
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
            note: note.to_owned(),
        }
    }

    #[test]
    fn tags_are_cleaned_and_matched() {
        assert_eq!(parse_tags(" work, Urgent ,, work ,"), ["work", "Urgent"]);
        let e = entry(Some(Label::Red), &["Invoice"], "paid in March");
        assert!(e.matches("invoice"));
        assert!(e.matches("march"));
        assert!(e.matches("red"));
        assert!(!e.matches("blue"));
        assert!(entry(None, &[], "  ").is_empty());
    }

    #[test]
    fn a_folder_icon_round_trips_and_keeps_the_entry() {
        // An icon alone is an entry (not empty), for both kinds.
        for icon in [
            FolderIcon::Glyph {
                glyph: "music".to_owned(),
                color: Some(Label::Purple),
            },
            FolderIcon::File {
                path: PathBuf::from(r"C:\icons\mine.ico"),
            },
        ] {
            let e = TagEntry {
                icon: Some(icon),
                ..TagEntry::default()
            };
            assert!(!e.is_empty());
            let json = serde_json::to_string(&e).unwrap();
            assert_eq!(serde_json::from_str::<TagEntry>(&json).unwrap(), e);
        }
        // An entry written before folder icons existed still reads.
        let old: TagEntry = serde_json::from_str(r#"{"label":"red","tags":["x"]}"#).unwrap();
        assert_eq!(old.icon, None);
        assert_eq!(old.label, Some(Label::Red));
    }

    #[test]
    fn custom_labels_parse_and_round_trip() {
        assert_eq!(parse_colour("#12Ab34"), Some(0x12AB34));
        assert_eq!(parse_colour("18,171,52"), Some(0x12AB34));
        assert_eq!(parse_colour("nope"), None);
        let label = Label::Custom(CustomLabel {
            id: "c1".into(),
            name: "Tender".into(),
            rgb: 0x123456,
        });
        let json = serde_json::to_string(&label).unwrap();
        assert_eq!(serde_json::from_str::<Label>(&json).unwrap(), label);
        assert_eq!(serde_json::to_string(&Label::Red).unwrap(), "\"red\"");
        assert!(entry(Some(label), &[], "").matches("tender"));
    }

    #[test]
    fn file_round_trips_and_skips_mangled_entries() {
        let mut entries = HashMap::new();
        let path = PathBuf::from(r"C:\docs\a.txt");
        entries.insert(
            arke_core::path::key(&path),
            Stored {
                path,
                entry: entry(Some(Label::Blue), &["x"], "n"),
            },
        );
        let dir = std::env::temp_dir().join(format!("navix-tags-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("navix-tags.json");
        save(&file, &entries, &[]);
        assert_eq!(load(&file).0, entries);
        // A mangled entry and an empty one are skipped, the rest kept.
        let bytes = br#"{"version":1,"entries":[{"path":"C:\\a.txt","label":"red"},{"nope":1},{"path":"C:\\b.txt"}]}"#;
        let parsed = parse(bytes).unwrap();
        assert_eq!(parsed.0.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
