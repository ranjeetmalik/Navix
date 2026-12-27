//! NAVIX feature toggles (Settings > Features).
//!
//! Every NAVIX-added feature has an individual switch here, plus the eighteen
//! features planned for the 1.1.4 stages. The switches persist in settings
//! (`navix_features`); a settings file from before they existed, or one
//! holding only some of them, loads with the defaults below (existing
//! features on, so nothing changes for an upgraded install; heavy or
//! not-yet-built features off). Unknown keys are ignored, so a file written
//! by a later version still loads here.
//!
//! Disabled means the feature's UI is hidden and it does no background work,
//! wherever that can be done safely. Where a surface cannot be gated without
//! risking the pane/tab model or another feature's data, the definition says
//! so in its `exception` note and the Features page shows it; the switch then
//! still stops the feature's commands and entry points.
//!
//! Speed rule: nothing here turns on background scanning, hashing, indexing,
//! watching or thumbnailing by itself. The heavy planned features default
//! off and, when built, must run only on the user's click with progress and
//! cancel.

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

/// One feature's switch, as the Features page lists it.
pub(crate) struct FeatureDef {
    pub(crate) id: &'static str,
    /// The Settings switch's element id (`feature-<id>`).
    pub(crate) switch_id: &'static str,
    pub(crate) title: &'static str,
    pub(crate) desc: &'static str,
    pub(crate) group: &'static str,
    pub(crate) default_on: bool,
    /// Heavy work (scanning/hashing/indexing/downloading): defaults off.
    pub(crate) heavy: bool,
    /// Number among the eighteen 1.1.4 features, when it is one of them.
    pub(crate) new_no: Option<u8>,
    /// Why disabling cannot hide every surface, when that is the case.
    pub(crate) exception: Option<&'static str>,
}

macro_rules! features {
    ($(($field:ident, $title:literal, $desc:literal, $group:literal, $on:literal, $heavy:literal, $new:expr, $exception:expr)),+ $(,)?) => {
        /// The persisted switches, one bool per feature.
        #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
        #[expect(
            clippy::struct_excessive_bools,
            reason = "one bool per feature switch in settings.json"
        )]
        pub(crate) struct FeatureToggles {
            $(pub(crate) $field: bool,)+
        }

        impl Default for FeatureToggles {
            fn default() -> Self {
                Self { $($field: $on,)+ }
            }
        }

        impl FeatureToggles {
            /// Whether feature `id` is on; unknown ids are on (never hide a
            /// surface this version does not know about).
            pub(crate) fn is_on(&self, id: &str) -> bool {
                match id {
                    $(stringify!($field) => self.$field,)+
                    _ => true,
                }
            }

            /// Sets feature `id`; unknown ids are ignored.
            pub(crate) fn set(&mut self, id: &str, on: bool) {
                match id {
                    $(stringify!($field) => self.$field = on,)+
                    _ => {}
                }
            }
        }

        /// Every feature, in the order the Features page shows them.
        pub(crate) static FEATURES: &[FeatureDef] = &[
            $(FeatureDef {
                id: stringify!($field),
                switch_id: concat!("feature-", stringify!($field)),
                title: $title,
                desc: $desc,
                group: $group,
                default_on: $on,
                heavy: $heavy,
                new_no: $new,
                exception: $exception,
            },)+
        ];
    };
}

features! {
    // Settings > Features lists these under the heads below, in this
    // order (registry.rs mirrors it row by row). The eighteen 1.1.4
    // features keep their numbers; heavy features default off and run
    // only on the user's click with progress and cancel, never in the
    // background (watch rules and a backup schedule run only while the
    // user has explicitly enabled that rule/pair).
    // Layout and browsing.
    (dual_pane, "Dual pane", "Two panes side by side, each with its own tabs. Off: new windows open with one pane; a window already split keeps both panes until it closes, so no tab is lost.", "Layout and browsing", true, false, None, Some("Existing split windows are not collapsed live; the switch applies to new windows and the split commands.")),
    (miller_columns, "Miller columns", "Column view: parent, current folder and preview in columns.", "Layout and browsing", true, false, None, Some("A tab already in column view stays in it until its view is changed; the view menu stops offering it.")),
    (arrow_folder_nav, "Arrow-key folder navigation", "In Details view, Right enters the selected folder and Left goes to the parent folder. It shares Left/Right with \"Expand folders in the list\" (Settings > Browsing), so the two are mutually exclusive: turning this on turns that off, and turning that on turns this off — whichever you switch on last wins, and a note says what was turned off. Column view always uses Left/Right this way; in Icons, List and Photos views Left/Right move between items instead.", "Layout and browsing", true, false, None, None),
    (type_to_filter, "Type-to-filter", "Typing letters in the file list narrows it live to matching names. This is the same typing that would otherwise jump to the first matching name (type-to-select, as in File Explorer): one switch chooses, so the two never fight — turn this off for the jump.", "Layout and browsing", true, false, None, None),
    (drive_title_format, "Drive title formats", "How a drive's name and letter are written in pane titles.", "Layout and browsing", true, false, None, None),
    // Sidebar and places.
    (sidebar_custom_groups, "Custom sidebar groups", "Your own groups of folders in the sidebar.", "Sidebar and places", true, false, None, None),
    (cloud_section, "Cloud section", "Connected cloud services (OneDrive, Google Drive, Dropbox and others) in the sidebar, with per-service show/hide.", "Sidebar and places", true, false, None, None),
    (workspaces, "Workspaces", "Saved sets of tabs and pane layout, restored in one click.", "Sidebar and places", true, false, None, Some("A workspace already open stays open; its sidebar icons and commands are hidden.")),
    (shelf, "Shelf", "Long-term staging area for files you keep coming back to.", "Sidebar and places", true, false, None, Some("Items on the Shelf are kept; the Shelf row and its commands are hidden.")),
    (basket, "Basket", "Collect files from many folders, then Copy All or Move All once.", "Sidebar and places", true, false, None, None),
    (tab_groups, "Tab groups", "Save, open and close a named set of folder tabs together.", "Sidebar and places", true, false, None, None),
    (remote_tabs, "FTP / cloud tabs", "FTP, FTPS, SFTP, WebDAV and SMB locations opened as tabs, on click only.", "Sidebar and places", true, false, None, Some("A remote tab already open stays connected until closed; no new remote tab can be opened.")),
    (home_recent_fallback, "Home recent files fallback", "Home's Recent files read the Windows Recent folder shortcuts directly and merge the files NAVIX itself tracked you opening, newest first, even when Windows' \"Show recently used files\" is off. Off: Home follows the Windows switch and shows only the Windows list. Read only when Home opens or is shown again — nothing is scanned in the background.", "Sidebar and places", true, false, None, None),
    (archive_as_folder, "Archives as folders", "Open an archive and browse it like a folder, without unpacking it.", "Sidebar and places", true, false, None, Some("An archive already open as a folder stays open until its tab closes.")),
    (root_aliases, "Root folder names", "Your own display names for Home, This PC, Shelf and other root places.", "Sidebar and places", true, false, None, Some("Names already given stay stored; they stop being shown while this is off.")),
    // Search.
    (saved_searches, "Saved searches", "Smart filters with search operators, run on open.", "Search", true, false, None, None),
    (search_operators, "Search operators", "ext:, size:, date:, type: and the other operators in the search box.", "Search", true, false, None, Some("Operators already typed in a search box keep working until that search is cleared.")),
    (frecency_jump, "Frecency jump", "Jump to a folder by how often and how recently you use it.", "Search", true, false, None, None),
    (content_search, "Content search", "Feature 1: search inside files (PDF, Office, text, archives). Off here disables it permanently: the search panel's Contents switch is disabled and no file contents are read, whatever a query says.", "Search", true, false, Some(1), None),
    (password_skipped_report, "Password-skipped report", "Feature 2: after a content search, report how many password-protected PDFs, Office files, archive entries and mail archives were skipped; click to list them and re-search just those with a password. Never prompts mid-scan.", "Search", true, false, Some(2), None),
    (ocr, "OCR", "Feature 4: recognise text in scanned PDFs and images during a content search, using the Windows OCR engine and the recogniser languages installed on this PC (nothing is downloaded or bundled). The search panel gains an OCR switch; OCR runs only inside a search you started, only while Content search (Feature 1) and that switch are on, with the search's progress and cancel. Scanned PDFs are read from their embedded page images (JPEG and plain raster pages; JPEG 2000/CCITT/JBIG2 pages are reported unsupported, and pages with no embedded image cannot be OCRed). If no OCR language is installed the panel says so and the switch stays disabled.", "Search", false, true, Some(4), None),
    (unified_search, "Unified search", "Feature 5: one search across files, archive contents and indexed mail, grouped by kind with snippets. The search panel's Include mail switch adds mail from PST/OST indexes you built in the mail view; nothing is indexed in the background.", "Search", true, false, Some(5), None),
    (saved_search_collections, "Saved search collections", "Feature 6: group saved searches into collections in the sidebar; each one is a live folder that runs its search when clicked.", "Search", true, false, Some(6), None),
    // Mail and PST.
    (pst_ost_mail_search, "PST/OST mail search", "Feature 3: double-click an Outlook .pst or .ost to open it read-only as a mail archive in the pane (folders, mail list, reading pane) and search its mail with from:/to:/subject:/has:attachment/ext:/before:/after: operators. Attachment contents are searched only while Content search (Feature 1) is on. Nothing is scanned in the background; indexing for global search happens only when you click Index in the mail view.", "Mail and PST", false, true, Some(3), None),
    (attachment_vault, "Attachment vault", "Feature 14: in the mail view, every attachment of the open PST/OST grouped by type, sender or year; extract the ones you select. Grouping runs on click, with progress and cancel.", "Mail and PST", false, true, Some(14), None),
    (mail_export, "Mail export", "Feature 15: export mail from the mail view as .eml files, a PDF bundle, or an Excel register (.xlsx). .msg export is partial (headers and body; see the mail view).", "Mail and PST", true, false, Some(15), None),
    // Documents.
    (compare, "Compare", "Feature 7: right-click two files or folders (or use the command palette) to compare them side by side: PDF/Office/text files by their extracted text with added/removed/changed lines, other files by size and bytes, folders recursively by path, size and modified time (contents are not hashed). The dual-pane folder compare under File tools is separate.", "Documents", false, false, Some(7), None),
    (batch_convert, "Batch convert", "Feature 8: right-click or command palette: DOCX/XLSX/PPTX/text/CSV and images to PDF, merge/split/rotate PDFs, resize and compress images. On click only, with progress and cancel and a choice of output folder. Originals are never overwritten: existing outputs get a new name unless you tick overwrite (which keeps a .bak), and writing over a source file is refused. Document-to-PDF keeps the text, not the exact layout; merged/split PDFs keep page content but not outlines or form fields.", "Documents", false, true, Some(8), None),
    (extract_text_tables, "Extract text/tables", "Feature 9: right-click or command palette: PDF/Office/text to a .txt file, tables to Excel (.xlsx) or CSV, or copy tables to the clipboard (also from the preview pane). On click only, with progress and cancel. PDF tables are guessed from column spacing, and very large documents/sheets are capped (the dialog says when). With OCR (Feature 4) on, images and scanned PDFs extract their recognised text.", "Documents", false, true, Some(9), None),
    (smart_rename, "Smart rename", "Feature 12: rename PDF/DOCX/XLSX files from their contents — date, party and title heuristics propose 'YYYY-MM-DD Party - Title' names in an editable preview table. Apply is undoable and never overwrites an existing name.", "Documents", false, false, Some(12), None),
    // File operations.
    (tags_labels_notes, "Tags, colour labels and notes", "Your own tags and unlimited colour labels on files and folders.", "File operations", true, false, None, Some("Tags and labels already given stay stored and searchable by tag:; their dots, column and dialogs are hidden.")),
    (preview_tools, "Preview and image tools", "Space preview (built-in, QuickLook or Seer handler), the preview pane tools and right-click image tools. Off: Space opens no preview and the preview settings grey out.", "File operations", true, false, None, None),
    (bulk_rename, "Bulk rename", "Rename many files at once, with regex and a live preview.", "File operations", true, false, None, None),
    (compare_sync, "Compare and sync folders", "Compare the two panes' folders and sync them.", "File operations", true, false, None, None),
    (duplicate_finder, "Duplicate finder", "Find duplicate files in a folder, on click only.", "File operations", true, false, None, None),
    (duplicate_finder_advanced, "Duplicate finder (advanced)", "Feature 10: hash file contents to prove duplicates identical, across folders you choose, with preview groups and keep rules (first/newest/oldest/keep-in-folder). Hashing only from Scan, with progress and cancel; deletion to the Recycle Bin needs the confirm step and one copy always stays. (The basic folder duplicate finder under File tools is separate.)", "File operations", false, true, Some(10), None),
    (disk_space_view, "Disk-space view", "See what is taking the space in a folder, on click only.", "File operations", true, false, None, None),
    (treemap, "Treemap", "Feature 11: a folder treemap of what takes the space — visual rectangles sized by folder/file, click to drill down, largest-files list beside it. Scan only on click, with progress and cancel.", "File operations", false, true, Some(11), None),
    (checksums_attributes, "Checksums and attributes", "File checksums and attribute editing in Properties.", "File operations", true, false, None, None),
    (ops_queue, "Operations queue", "File operations queue with progress, pause and cancel.", "File operations", true, false, None, Some("Operations already running finish; new ones run without the queue card.")),
    (git_badges, "Git badges", "Branch and change counts in a repository, read on folder open only.", "File operations", true, false, None, None),
    (undo_history, "Undo history", "Every undoable file operation, newest first; undo any one of them.", "File operations", true, false, None, Some("Undo itself (Ctrl+Z) always works; this switch hides the history list.")),
    (copy_path_shortcuts, "Copy-path shortcuts", "Copy a path as text, as a Markdown link, or with forward slashes.", "File operations", true, false, None, None),
    // Sharing.
    (quick_actions_qr, "Quick actions and LAN QR share", "Markdown link, open in VS Code, rename with date, select by extension, and share files on your LAN with a QR code.", "Sharing", true, false, None, Some("A LAN share already running keeps running until you stop it.")),
    (qr_lan_share_options, "QR/LAN expiry/password", "Feature 17: expiry times and a password for LAN QR shares. Sharing always opens the QR dialog directly (QR, link, expiry/password, copy, stop), from the menu and the palette; closing it keeps the share behind a status indicator that reopens it.", "Sharing", false, false, Some(17), None),
    // Automation.
    (command_palette, "Command palette", "Run any command by typing its name.", "Automation", true, false, None, None),
    (macros, "Keyboard macros", "Record a sequence of commands and replay it.", "Automation", true, false, None, None),
    (folder_templates, "Folder templates", "Create a whole folder structure in one click, or capture one from a folder.", "Automation", true, false, None, None),
    (watch_rules, "Watch rules", "Feature 13: rules that move files arriving in folders you explicitly enable, matched by type, name and age, to a destination you choose. OFF by default: nothing watches anything while this or a rule is off. Every move is logged and undoable.", "Automation", false, true, Some(13), None),
    (backup_sync, "Backup/sync", "Feature 18: one-way mirror backup/sync pairs with a preview diff before anything runs, progress and cancel, and an optional schedule per pair that runs only while this is on. Extras are never deleted without a preview you confirmed; scheduled runs never delete.", "Automation", false, true, Some(18), None),
    (clipboard_history, "Clipboard file history", "The last copied or cut file sets, ready to paste again.", "Automation", true, false, None, Some("Sets already remembered stay stored; nothing new is recorded while this is off.")),
    (clipboard_snippets, "Clipboard/snippets", "Feature 16: pinned snippets beside the clipboard file history — pin text or file sets, search them, paste them (file sets paste here; text copies ready for Ctrl+V).", "Automation", false, false, Some(16), None),
    // Appearance.
    (age_colours, "File-age colours", "The Age column badge and its colour gradient.", "Appearance", true, false, None, None),
    (mark_recent_files, "Mark recent files", "A colour bar beside files modified in the last 14 days.", "Appearance", true, false, None, None),
    (animated_focus, "Animated dotted focus", "The marching-ants outline on the keyboard-focused item.", "Appearance", true, false, None, None),
    (custom_app_icon, "Changeable app icon", "Your choice of NAVIX icon in the sidebar, window, tray and shortcuts.", "Appearance", true, false, None, Some("The icon already applied stays until the next start; the switch stops it being changed or re-applied.")),
    (folder_icons, "Custom folder icons", "Icons you chose for individual folders.", "Appearance", true, false, None, None),
    (themes_mica, "Themes and Mica", "Theme, accent, tint and window material choices.", "Appearance", true, false, None, Some("The current theme stays applied; turning this off only hides the choices, it does not restyle open windows.")),
}

/// One feature's definition by id.
pub(crate) fn def(id: &str) -> Option<&'static FeatureDef> {
    FEATURES.iter().find(|d| d.id == id)
}

/// How a pair of features that want the same key or surface is resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClashResolution {
    /// Mutually exclusive in tandem: switching one on switches the other
    /// off, with a note (`Settings::resolve_clashes`).
    Tandem,
    /// Already one choice by construction (a single switch or enum), so
    /// both can never be on at once.
    OneChoice,
    /// The view or context decides which one the key means; neither
    /// switch is touched.
    Precedence,
    /// One extends or needs the other: the dependent row greys out while
    /// its feature is off (`depends_on` in the Settings registry).
    Dependency,
    /// Same surface, different slot or scope: they coexist, and each
    /// description says how it differs from the other.
    Coexist,
}

/// A pair audited for wanting the same key or surface (NAVIX 1.1.7).
pub(crate) struct ClashPair {
    pub(crate) a: &'static str,
    pub(crate) b: &'static str,
    /// The key or surface both want.
    pub(crate) shared: &'static str,
    pub(crate) resolution: ClashResolution,
}

/// The 1.1.7 clash audit: every pair of NAVIX features/settings found
/// wanting the same key or surface, and how each is resolved. Only the
/// first pair needed new code — the rest were already exclusive by
/// construction, decided by view/context, a dependency, or genuinely
/// complementary; their Settings descriptions say so where a user could
/// wonder. Add a row here when a new feature takes a key or surface
/// another feature already uses.
pub(crate) static CLASH_PAIRS: &[ClashPair] = &[
    // Left/Right in Details: expand/collapse in place vs enter/parent.
    // Before 1.1.7 the tree silently shadowed arrow navigation.
    ClashPair {
        a: "Expand folders in the list (details_tree)",
        b: "Arrow-key folder navigation",
        shared: "Left/Right in Details view",
        resolution: ClashResolution::Tandem,
    },
    // Typed letters: narrow the list vs jump to a name. One switch.
    ClashPair {
        a: "Type-to-filter",
        b: "Type-to-select (File Explorer jump)",
        shared: "typing letters in the file list",
        resolution: ClashResolution::OneChoice,
    },
    // Space preview: one handler enum; a generic external program line
    // still wins over the built-in handler (1.1.6).
    ClashPair {
        a: "Space preview handler (built-in / QuickLook / Seer)",
        b: "External preview program",
        shared: "Space on the selected item",
        resolution: ClashResolution::OneChoice,
    },
    // Copy/move engine: one handler enum (1.1.7, copy_handler.rs).
    ClashPair {
        a: "Copy handler (NAVIX / Explorer / TeraCopy / Ultracopier / FastCopy)",
        b: "External copy program (Custom)",
        shared: "Ctrl+C/Ctrl+X then Ctrl+V, drag-and-drop copies and moves",
        resolution: ClashResolution::OneChoice,
    },
    // Left/Right outside Details belongs to the view: item movement in
    // Icons/List/Photos, enter/parent in Columns (always, switch or
    // not). Expand-folders and Miller columns are different view modes.
    ClashPair {
        a: "Arrow-key folder navigation / Expand folders in the list",
        b: "Miller columns; Icons/List/Photos item movement",
        shared: "Left/Right outside Details view",
        resolution: ClashResolution::Precedence,
    },
    // Modal keys: while a filter is being typed Backspace/Esc edit it,
    // in Quick Look Space/Esc/F/K belong to the preview; otherwise they
    // are Go up / Escape / preview / type-to-filter letters.
    ClashPair {
        a: "Type-to-filter editing; Quick Look keys",
        b: "Go up (Backspace), Escape, Space preview, typing letters",
        shared: "Backspace, Esc, Space, F/K while filtering or previewing",
        resolution: ClashResolution::Precedence,
    },
    // Extensions of a base feature: greyed out while the base is off.
    ClashPair {
        a: "QR/LAN expiry/password",
        b: "Quick actions and LAN QR share",
        shared: "the LAN QR share dialog",
        resolution: ClashResolution::Dependency,
    },
    ClashPair {
        a: "OCR; PST/OST attachment search; password-skipped report",
        b: "Content search",
        shared: "reading file contents during a search",
        resolution: ClashResolution::Dependency,
    },
    ClashPair {
        a: "Attachment vault; Mail export; Unified search mail",
        b: "PST/OST mail search",
        shared: "the mail view",
        resolution: ClashResolution::Dependency,
    },
    ClashPair {
        a: "Clipboard/snippets",
        b: "Clipboard file history",
        shared: "the clipboard panel",
        resolution: ClashResolution::Coexist,
    },
    // Same menu/name, different scope; each description names the other.
    ClashPair {
        a: "Compare (two files or folders)",
        b: "Compare and sync folders (the two panes)",
        shared: "the Compare name and menu surface",
        resolution: ClashResolution::Coexist,
    },
    ClashPair {
        a: "Duplicate finder (advanced, hashes)",
        b: "Duplicate finder (basic, one folder)",
        shared: "the Duplicate finder name and menu surface",
        resolution: ClashResolution::Coexist,
    },
    // Same row, different slots: Age badge, recent bar, label dots.
    ClashPair {
        a: "File-age colours; Mark recent files",
        b: "Tags, colour labels and notes",
        shared: "colour decoration of a file row",
        resolution: ClashResolution::Coexist,
    },
    // Overlapping saved sets, different persistence; no shared key.
    ClashPair {
        a: "Basket; Workspaces",
        b: "Shelf; Tab groups",
        shared: "staging/saved-set surface in the sidebar",
        resolution: ClashResolution::Coexist,
    },
];

/// Migration-safe reading: start from the defaults, apply the booleans the
/// file holds, ignore anything else (unknown features, wrong types).
impl<'de> Deserialize<'de> for FeatureToggles {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Toggles;
        impl<'de> Visitor<'de> for Toggles {
            type Value = FeatureToggles;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a map of feature switches")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut toggles = FeatureToggles::default();
                while let Some(key) = map.next_key::<String>()? {
                    if let Ok(on) = map.next_value::<bool>() {
                        // Stage A invented names for Features 3-18. Only
                        // `pst_mail_search` meant what Feature 3 now means,
                        // so only it migrates; the rest named different
                        // features than the user's list and are dropped, so
                        // a stored value never lands on a different feature.
                        let key = match key.as_str() {
                            "pst_mail_search" => "pst_ost_mail_search",
                            other => other,
                        };
                        toggles.set(key, on);
                    }
                }
                Ok(toggles)
            }
        }
        deserializer.deserialize_map(Toggles)
    }
}

/// The feature a palette/shortcut command belongs to, when it is a NAVIX
/// feature's command. Disabled features' commands leave the palette and
/// their handlers refuse to run.
pub(crate) fn command_feature(id: &str) -> Option<&'static str> {
    Some(match id {
        "command_palette" => "command_palette",
        "frecency_jump" => "frecency_jump",
        "undo_history" => "undo_history",
        "saved_searches" | "save_current_search" | "delete_saved_search" => "saved_searches",
        "organize_saved_searches" | "new_search_collection" => "saved_search_collections",
        "folder_templates" | "template_from_current_folder" | "delete_folder_template" => {
            "folder_templates"
        }
        "copy_markdown_link"
        | "open_in_vscode"
        | "share_lan_qr"
        | "select_by_extension"
        | "rename_with_date" => "quick_actions_qr",
        "copy_as_path" => "copy_path_shortcuts",
        "clipboard_history" => "clipboard_history",
        "save_tab_group" | "tab_groups" | "close_tab_group" | "delete_tab_group" => "tab_groups",
        "macro_record_start" | "macro_record_stop" | "macros" | "delete_macro" => "macros",
        "add_to_basket" | "basket" | "basket_persist_toggle" => "basket",
        "toggle_split"
        | "swap_panes"
        | "same_folder_in_other_pane"
        | "toggle_sync_browsing"
        | "focus_other_pane"
        | "copy_to_peer"
        | "move_to_peer" => "dual_pane",
        "compare_folders" => "compare_sync",
        "compare_selection" => "compare",
        "batch_convert" => "batch_convert",
        "extract_text_tables" => "extract_text_tables",
        "duplicate_finder_advanced" => "duplicate_finder_advanced",
        "folder_treemap" => "treemap",
        "smart_rename" => "smart_rename",
        "watch_rules" => "watch_rules",
        "clipboard_snippets" => "clipboard_snippets",
        "backup_sync" => "backup_sync",
        "open_workspaces" => "workspaces",
        "show_shelf" | "shelf_copy_here" | "shelf_move_here" | "clear_shelf" => "shelf",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_keep_existing_features_on_and_heavy_new_off() {
        let toggles = FeatureToggles::default();
        for def in FEATURES {
            assert_eq!(toggles.is_on(def.id), def.default_on, "{}", def.id);
            if def.heavy {
                assert!(!def.default_on, "heavy {} defaults on", def.id);
            }
        }
        // The eighteen 1.1.4 features are all present, numbered 1..=18.
        let mut numbers: Vec<u8> = FEATURES.iter().filter_map(|d| d.new_no).collect();
        numbers.sort_unstable();
        assert_eq!(numbers, (1..=18).collect::<Vec<_>>());
        // Features 3-18 are the user's list, in number order (the page
        // groups them under heads, so table order differs).
        let mut numbered: Vec<&FeatureDef> = FEATURES
            .iter()
            .filter(|d| d.new_no.is_some_and(|n| n >= 3))
            .collect();
        numbered.sort_by_key(|d| d.new_no);
        let titles: Vec<&str> = numbered.iter().map(|d| d.title).collect();
        assert_eq!(
            titles,
            [
                "PST/OST mail search",
                "OCR",
                "Unified search",
                "Saved search collections",
                "Compare",
                "Batch convert",
                "Extract text/tables",
                "Duplicate finder (advanced)",
                "Treemap",
                "Smart rename",
                "Watch rules",
                "Attachment vault",
                "Mail export",
                "Clipboard/snippets",
                "QR/LAN expiry/password",
                "Backup/sync",
            ]
        );
    }

    #[test]
    fn features_are_grouped_contiguously_under_their_heads() {
        let mut heads: Vec<&str> = Vec::new();
        for def in FEATURES {
            if heads.last() != Some(&def.group) {
                assert!(!heads.contains(&def.group), "{} split", def.group);
                heads.push(def.group);
            }
        }
        assert_eq!(
            heads,
            [
                "Layout and browsing",
                "Sidebar and places",
                "Search",
                "Mail and PST",
                "Documents",
                "File operations",
                "Sharing",
                "Automation",
                "Appearance",
            ]
        );
    }

    #[test]
    fn clash_audit_covers_the_tandem_pair_once() {
        // Exactly one pair is resolved by switching the other off; the
        // rest must say how they are already kept apart.
        let tandem: Vec<&ClashPair> = CLASH_PAIRS
            .iter()
            .filter(|p| p.resolution == ClashResolution::Tandem)
            .collect();
        assert_eq!(tandem.len(), 1);
        assert!(tandem[0].a.contains("details_tree"));
        assert_eq!(tandem[0].b, "Arrow-key folder navigation");
        for pair in CLASH_PAIRS {
            assert!(!pair.a.is_empty() && !pair.b.is_empty() && !pair.shared.is_empty());
            assert_ne!(pair.a, pair.b);
        }
    }

    #[test]
    fn old_and_partial_settings_load_with_defaults() {
        // A file from before the switches: nothing stored at all.
        let toggles: FeatureToggles = serde_json::from_str("{}").unwrap();
        assert_eq!(toggles, FeatureToggles::default());
        // Some switches stored, one unknown, one of the wrong type.
        let toggles: FeatureToggles = serde_json::from_str(
            r#"{"basket":false,"content_search":false,"later_feature":true,"shelf":"yes"}"#,
        )
        .unwrap();
        assert!(!toggles.basket);
        assert!(!toggles.content_search);
        assert!(toggles.shelf, "wrong type keeps the default");
        assert!(toggles.dual_pane);
        // Stage A's invented Feature 3 id migrates; its other invented
        // ids named different features and must not carry over.
        let toggles: FeatureToggles = serde_json::from_str(
            r#"{"pst_mail_search":true,"pst_attachment_content":true,"ocr_scanned_documents":true,"pst_mail_index":true,"scheduled_automation":true}"#,
        )
        .unwrap();
        assert!(toggles.pst_ost_mail_search, "same feature, renamed id");
        assert!(
            !toggles.ocr,
            "old Feature 5 was OCR; new Feature 4 starts off"
        );
        assert!(!toggles.attachment_vault, "old Feature 14 was an index");
        assert!(!toggles.backup_sync, "old Feature 18 was automation");
        // Round trip.
        let text = serde_json::to_string(&toggles).unwrap();
        let back: FeatureToggles = serde_json::from_str(&text).unwrap();
        assert_eq!(back, toggles);
    }
}
