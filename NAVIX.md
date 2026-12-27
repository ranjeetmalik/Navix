# NAVIX - Navigate everything

<p align="center"><img src="crates/app/assets/brand/navix.png" width="128" alt="NAVIX logo"></p>

**Version 1.0.0 Stable** — based on Arke 0.15.0 (upstream commit `b5cf70eb`, tag `v0.15.0`), modified 27 December 2026. Feature complete and PC-confirmed. This stable release is the former 1.1.7 build re-versioned under the versioning policy below; no features were added or changed.

1.1.7 replaces the messy Settings > Integration > Other programs
command fields with two simple cards — **Preview window** (Spacebar
toggle; Built-in / QuickLook / Seer dropdown with detected status
and a Download from source link) and **File operations handler**
(Default NAVIX / Default Windows / TeraCopy / Ultracopier / FastCopy
/ Custom, with status and download links) — and moves the old
command fields into a collapsed "Advanced: custom commands"
section. It also fixes rename aliases on Home and every sidebar
item, plain Sidebar/Home section names with detected-only Cloud
toggles, per-pane Home section folds, a rename box that never stays
stuck across views, and Expand folders vs Arrow-key navigation
mutual exclusion with a full clash audit. Details under "What is
new in 1.1.7" below. **PC-confirmed 27 December 2026; shipped as 1.0.0 Stable.**

1.1.6 separates Settings > Sidebar and Home into two independent
sections with scope-labelled toggles (including the missing Search
collections sidebar switch and a switch per custom group), greys out
dependent settings while their feature is off, replaces the sidebar
hover 1/2 pane buttons with one split icon and a left/right pane
menu, prepares Updates for a future GitHub Releases source while
keeping them manual with no background checks until that repository
exists, adds worked examples with links under Settings > Integration >
Other programs, and updates the About credit line. Details under "What is
new in 1.1.6" below. **Candidate — needs PC confirmation.**

1.1.5 fixes six reported issues: Home Recent files (a fallback that
reads the Windows Recent shortcuts directly and merges files NAVIX
tracked opening, with the reason shown when the list is truly empty
and one diagnostic line per read in `navix.log`), Built-in/Saved
search collections collapsing, the search popup on Home (scope,
filters and Contents, This PC by default), Settings > Features
highlighting only the changed row, the sidebar Network label opening
a Network view, and Features switches grouped under heads. Details
under "What is new in 1.1.5" below. **Candidate — needs PC
confirmation.**

1.1.4 adds eighteen features (listed below), each behind its own
switch in **Settings > Features**, plus a toggle audit of every
earlier NAVIX-added feature, a Home recent-files fix, QR/LAN share
opening its dialog directly, and About contact details for CreativeX.
Heavy features default off and run only on click with progress and
Cancel; the only background activity is a watch rule or backup
schedule you explicitly enable. **Candidate — needs PC confirmation.**
1.1.3 gave cloud rows their provider icons and a Cloud "+" picker;
1.1.2 hid Extension/Attributes by default; 1.1.1 restored the sidebar
Cloud section after the 0.15.0 layout refactor.

NAVIX 1.0.0 Stable is a modified version of [Arke](https://github.com/Koimsurai/Arke) 0.15.0,
a fast GPU-rendered file explorer for Windows written in Rust. It keeps
Arke's speed and UI and adds the productivity features below, in the
spirit of OneCommander and the Windows Files app — with one rule:
**nothing scans, hashes, indexes or watches in the background.** Heavy
work runs only when you click it, with progress and Cancel.

## Screenshots

> The images below are **mock UI illustrations** generated from the
> feature set, not live screenshots. They show layout and features
> faithfully but are not captures of a running build.

![Dual pane](docs/screenshots/dual-pane.png)
![Sidebar and Cloud](docs/screenshots/sidebar-cloud.png)
![Custom colour labels](docs/screenshots/custom-labels.png)
![App icon settings](docs/screenshots/app-icon.png)
![Basket and preview](docs/screenshots/basket-preview.png)
![Dual pane (generic illustration)](docs/screenshots/01-dual-pane.png)
![PST/OST mail search (generic illustration)](docs/screenshots/02-pst-mail-search.png)
![Unified search (generic illustration)](docs/screenshots/03-unified-search.png)
![Basket and tags (generic illustration)](docs/screenshots/04-basket-tags.png)
![Preview and copy handlers (generic illustration)](docs/screenshots/05-preview-copy-handlers.png)
![Settings toggles (generic illustration)](docs/screenshots/06-settings-toggles.png)

## What NAVIX adds

## What is new in 1.1.7

- **Preview window card** — Settings > Integration > Preview and
  file operations: a **Spacebar** toggle and a **Preview with**
  dropdown (**Built-in**, **QuickLook**, **Seer**). QuickLook and
  Seer must be installed and running (Space starts them if they are
  installed but not running); a status line says what was detected
  (installed / running / not installed, Seer's version and licence
  state) with a **Download from source** link to the program's own
  page and **Check again** after installing. Esc or Space again
  closes the preview. Detection runs in the background only when
  the page is shown or Check again is clicked. Turning the Preview
  and image tools feature off greys the whole card out. An old
  QuickLook/Seer command line migrates to the matching handler; a
  generic preview command still works under Advanced below.
- **File operations handler** — one dropdown for copies and moves:
  **Default NAVIX**, **Default Windows** (the Windows copy engine
  as File Explorer runs it), **TeraCopy**, **Ultracopier**,
  **FastCopy**, or **Custom (advanced)**. A status line shows
  whether the chosen program was detected, with a Download from
  source link; a chosen program that is not installed copies
  nothing and says so, never silently falling back. FastCopy
  copies with `/cmd=diff` (only new or changed files; a same-size,
  same-date file is not overwritten) and moves with `/cmd=move`,
  as its status note says. Copies to or from a server or archive
  stay in NAVIX, as another program cannot be given those paths.
- **Advanced: custom commands, collapsed** — the old external
  preview/copy command fields (with the selection-change message)
  are still there for your own program, folded away; the worked
  examples that cluttered the page are gone. Choosing Custom opens
  the section. An old external copy line loads as Custom.
- **Rename alias everywhere** — the rename-alias box works on Home
  and for every sidebar item, and it now ends when the view
  changes instead of staying stuck open across views.
- **Plain Sidebar/Home names** — Settings > Sidebar and Home uses
  plain section names with matching Sections cards, and Cloud
  toggles are shown only for services detected on this PC.
- **Home folds per pane** — Home section folds are remembered per
  pane, not shared across panes.
- **Clashing Left/Right features are now mutually exclusive** —
  "Expand folders in the list" (Right expands a folder in Details,
  Left collapses) and "Arrow-key folder navigation" (Right enters
  the folder, Left goes to the parent) both want Left/Right in
  Details view; before, Expand silently shadowed arrow navigation.
  Now they work in tandem: switching either one on — in
  Settings > Browsing, Settings > Features, or the view options —
  switches the other off and shows a note saying what was turned
  off and why; both Settings cards also say which one currently
  holds the keys. A settings file that already had both on keeps
  Expand (what the keys already did) and turns arrow navigation
  off. Column view always uses Left/Right to enter/leave folders,
  and Icons/List/Photos keep Left/Right for moving between items —
  the arrow-navigation description now says so (it claimed List
  view too, where Left/Right move between columns).
- **Clash audit** — every other pair wanting the same key or
  surface was checked (the list lives in `features::CLASH_PAIRS`).
  Already one choice by construction: Type-to-filter vs
  type-to-select (one switch; off is the File Explorer jump — the
  feature description now says so), the Space preview handler
  (built-in/QuickLook/Seer, generic external program wins), and
  the copy handler engines. Decided by view/context: Left/Right
  outside Details, and Backspace/Esc/Space/F/K while filtering or
  in Quick Look. Dependencies that grey out, not exclusions:
  QR expiry/password under LAN QR share, OCR/PST attachment
  search/password report under Content search, mail vault/export
  under PST/OST mail search. Coexisting by design, descriptions
  naming each other: Compare vs Compare-and-sync, basic vs
  advanced Duplicate finder, clipboard history vs snippets,
  age colours/recent bar/label dots, Basket/Shelf and
  Workspaces/Tab groups. No other pair needed mutual exclusion.

## What is new in 1.1.6

- **Sidebar and Home are two Settings sections** — Settings >
  Sidebar and Home now has a **Sidebar** section (Home, Favorites,
  This PC/My Computer, Network, Cloud with per-provider switches,
  Search collections, and one switch per custom group, each labelled
  "… in the sidebar") and a **Home** section (Favorites, Drives,
  Network locations and Recent files, each labelled "… on Home").
  The two are independent: hiding Favorites or Network in the sidebar
  no longer hides it on Home, and showing it on Home no longer shows
  it in the sidebar. The Search collections sidebar switch is new —
  off hides that sidebar section completely, collections kept. A
  custom group switched off is not drawn, its folders kept. Existing
  settings migrate with Home looking as it did; new switches default
  on. (Hiding Home itself still turns Home off everywhere, as its
  switch says.)
- **Dependent settings grey out with their feature** — turning a
  feature off in Settings > Features now greys out its dependent
  controls on other Settings pages with an "Enable … in Settings >
  Features" note (for example File-age colours and Mark recent files
  in Browsing > Details view, the Cloud/custom-group/Search
  collections sidebar switches, dual-pane starts, theme/accent/
  material/tint, and sub-features such as OCR under Content search).
  Values are kept and come back when the feature is re-enabled.
- **One hover split icon in the sidebar** — hovering a sidebar row
  shows a single split icon at the right instead of 1/2 buttons
  drawn over a drive's free-space text (the size hides on hover);
  clicking it offers **Open in left pane** / **Open in right pane**.
  Applies to tree rows, favorite tiles, Cloud rows and custom group
  items; a plain click still opens in the active pane.
- **Updates prepared, still manual** — Settings > About and updates
  > Updates no longer shows dead Arke toggles: with no NAVIX update
  source configured it says so, Check now answers in place beside
  What's new, nothing is checked in the background, and no update is
  offered that does not exist. The source is ready to configure for
  GitHub Releases later (Stable only, automatic checks off by
  default); switch-on steps are under "Updates — switching them on
  later" below. No repository was created for this release.
- **Preview handler choice (backend)** — Space preview now has a master
  switch (`preview_spacebar`, on by default) and a handler
  (`preview_handler`): NAVIX's built-in Quick Look, QuickLook, or Seer.
  QuickLook is handed the item over its named pipe (Toggle on Space,
  Switch as the selection moves, Toggle again on Esc/Space to close),
  starting `QuickLook.exe` when it isn't running. Seer is handed the item
  over its official JSON-RPC named pipe (`seer.preview.open` toggle/noop,
  `seer.preview.close` on Esc, `seer.getInfo` probed first), starting
  `Seer.exe` when needed; its licence gates (expired `-32009`, paused
  `-32001`) are shown in a notice with the built-in preview opened
  instead, never swallowed. Installed/running detection (exe paths,
  registry, process, pipe, Seer version/licence/active) is exposed for
  the Settings section, with the official download links (QuickLook:
  github.com/QL-Win/QuickLook/releases; Seer: 1218.io/seer). An old
  external-preview line naming QuickLook or Seer migrates to that handler
  (settings version 7); a generic program line stays generic and keeps
  winning over the built-in handler. The choice greys out with the
  existing "Preview and image tools" feature, and Space opens nothing
  while that feature or the master switch is off.
- **Other programs examples** — Settings > Integration > Other
  programs now shows examples under each field, with the program name
  linking to its own page and a "Use example" button that only fills
  the field in (nothing is installed or downloaded; edit the program
  path to match your PC). Preview: QuickLook (open source, GPL-3.0) is
  supported over its named pipe, with its Switch message for
  "Message on selection change"; Seer is labelled proprietary and not
  compatible with this field (its pipe is JSON-RPC / WM_COPYDATA
  behind its licence), so it has no example to fill. External copy:
  Ultracopier/SuperCopier (GPL-3.0) and FastCopy (current versions not
  open source; free for personal/home use, Pro for work) are copy-only
  example patterns, untested — neither accepts the `{op}` words
  Copy/Move, so copies go to them and moves stay in NAVIX.
- **About credit** — About now reads "Navix by Ranjeet Malik -
  suggestion and bug reports: rm@creativex.in" (clickable), in
  addition to the Arke/Koimsurai main developer credit.

## What is new in 1.1.5

- **Home Recent files fallback** — Home reads
  `%APPDATA%\Microsoft\Windows\Recent` shortcuts directly (shell
  target first, then the `.lnk` data itself), dedupes, sorts by last
  use and merges files NAVIX tracked you opening. It works even when
  Windows' "Show recently used files" is off; turn it off in
  Settings > Features > Sidebar and places > "Home recent files
  fallback" to follow the Windows switch only. Read only when Home
  opens or is shown again (either pane) — no background scan. An
  empty list now says why, and `navix.log` gets one `home recent:`
  line per read with the counts.
- **Search collections collapse** — Built-in and Saved searches
  headings collapse/expand on arrow or label click, remembered
  across restarts, like your own collections.
- **Search popup on Home** — clicking Home's search box (or Ctrl+F)
  shows the folder panel: scope (This PC by default), Type/Size/Date
  filters, the Contents switch (disabled at This PC, whose index has
  names only, with the reason shown), and Include mail / OCR while
  those features are on. Typing starts the search with your choices.
  The folder panel's Alt+Down keyboard walk is not repeated on Home
  yet; mouse and screen-reader switches work.
- **Features highlight** — changing one switch marks only that row.
- **Network label** — clicking "Network" in the sidebar opens a
  Network view (mapped drives, opened shares, saved remote
  locations; no LAN discovery scan); its arrow still
  collapses/expands the section.
- **Features grouped** — switches sit under Layout and browsing,
  Sidebar and places, Search, Mail and PST, Documents, File
  operations, Sharing, Automation and Appearance. Settings search
  finds each by name, description or head.

## What is new in 1.1.4

Every feature below has its own switch in **Settings > Features**
(heavy ones default off). A toggle audit gave every earlier
NAVIX-added feature a switch there too (dual pane, Miller columns,
sidebar groups, Cloud section, Basket, Shelf, command palette,
tags/labels/notes, preview/image tools, bulk rename, compare/sync,
duplicate finder, disk view, checksums, operations queue, Git
badges, themes/Mica, remote/archive tabs and more; existing features
default on so an upgraded install is unchanged). Honest limits,
shown on the Features page: some switches cannot collapse live
state safely — an already-split window, a tab already in Miller or
archive view, an open remote tab/workspace, the applied theme/icon
and already-stored tags/labels/Shelf/clipboard sets stay until closed
or changed; the switch stops new entry points and commands.

The eighteen new features:

1. **Content search** — search inside PDF/Office/text/archives, with
   a master on/off switch (off disables it permanently).
2. **Password-skipped report** — after a content search, lists
   password-protected files/archives/mail skipped, to re-search just
   those with a password; never prompts mid-scan.
3. **PST/OST mail view + search** — read-only mail archive in the pane
   (folders, list, reading pane, `from:`/`to:`/`subject:`/
   `has:attachment`/`ext:`/`before:`/`after:` search, attachments).
   Indexing only on click. Attachment contents searched only while
   Feature 1 is on.
4. **OCR** — Windows OCR engine (no bundled model/download) in
   content search, only with Feature 1 and the per-search OCR switch
   on. Scanned PDFs via embedded page images; JPEG 2000/CCITT/JBIG2
   and vector-only pages are reported unsupported (no PDF renderer
   bundled). No OCR language installed: switch disabled with reason.
5. **Unified search** — files, archive contents and indexed mail in
   one grouped result with snippets (Include mail switch).
6. **Saved search collections** — saved searches grouped in the
   sidebar as live folders.
7. **Compare** — two files/folders side by side: PDF/Office/text by
   extracted-text diff, other files by size/bytes, folders by
   path/size/mtime (contents not hashed, stated in dialog). Images
   by OCR text when Feature 4 is on.
8. **Batch convert** — DOCX/XLSX/PPTX/text/CSV/images to PDF (text
   rendering, not exact layout), PDF merge/split/rotate, image
   resize/compress. Never overwrites a source; merged/split PDFs
   keep page content/annotations, not outlines/form fields;
   encrypted PDFs refused.
9. **Extract text/tables** — to .txt, tables to .xlsx/CSV or TSV
   clipboard. PDF tables are a column-spacing heuristic; very large
   documents/sheets are capped (200x40 per sheet) and stated.
10. **Duplicate finder (advanced)** — preview groups, hashing on
    Scan only, keep rules first/newest/oldest/keep-in-folder, delete
    to Recycle Bin with confirm, one copy always kept.
11. **Folder treemap** — scan on click, squarified rectangles, drill
    down, largest-files list.
12. **Smart rename by content** — date/party/title from PDF/DOCX/XLSX
    text, editable preview, undoable, never overwrites.
13. **Watch folder rules** — only explicitly enabled folders (new
    rules and feature default off), type/name/age rules, polled top
    level after files settle, every move logged and undoable.
14. **Attachment vault** — PST/OST attachments grouped by
    type/sender/year, extract selected.
15. **Mail export** — .eml, PDF bundle, Excel/CSV register; .msg
    export is partial (headers and body).
16. **Clipboard snippets** — pin text/file sets, search, paste.
17. **QR/LAN share expiry + password** — sharing opens the QR dialog
    directly (setup, then QR + link + expiry/password + copy + stop)
    from menu and palette; closing leaves a status indicator that
    reopens it. Expiry refuses with 410; password is HTTP Basic.
18. **Backup/sync pairs** — one-way mirror preview diff
    (size+mtime, contents not hashed), confirm, progress/cancel,
    optional schedule only if enabled; extras deleted to Recycle Bin
    only from a confirmed preview, scheduled runs never delete.

Also: **Home recent files** no longer stays blank after a stale
first read (re-reads on switch change / window activation when
empty); **About** shows CreativeX suggestions/bug reports —
[rm@creativex.in](mailto:rm@creativex.in) (clickable) — beside the
Koimsurai/Arke credit.

Known partials: .msg export partial (15); OCR limits (4);
document-to-PDF is text layout, PDF merge/split drops outlines/form
fields (8); PDF table heuristic and caps (9); folder compare and
backup diff do not hash contents (7, 18); new Stage C menu rows have
no Settings > Context menu pref key yet (feature switch still hides
them) and doc-tools batches show dialog progress/cancel but do not
join the operations queue; toggle exceptions above. Candidate until
confirmed on a PC, OCR especially (languages are per-PC).

## What is new in 1.1.0 (Arke 0.15.0)

Arke 0.15.0 brings its own tags (drag to tag, `tag:` search),
workspaces in the sidebar bottom row (icons, colours,
remember-tabs-automatically), favourite groups, Shelf collect
copy/move, custom context-menu commands, folder/favourite icons,
a chosen-folder start location, archive/file-icon and appearance
options, and many sidebar, tab, search, preview and settings
improvements. Where those overlapped NAVIX features, NAVIX
behaviour was kept and Arke's added beside it:

- **Tags:** NAVIX tags/colour labels/custom labels/notes/folder
  icons keep their own store and dialogs; Arke tags work in
  addition (menu, drag, `tag:` search).
- **Dual pane:** NAVIX persistent dual pane (one strip per pane,
  independent tab sets) wins while it is on; Arke's two-sides
  split works while it is off.
- **Workspaces:** Arke's bottom-row workspace icons/card, with
  NAVIX's dual-pane layout still saved and restored per workspace.
- **Groups:** Arke favourite groups and NAVIX custom sidebar
  groups both exist; NAVIX rename alias and connected-only Cloud
  sidebar are unchanged.
- **Shelf vs Basket:** both kept — Shelf stages, Basket queues
  Copy/Move All.
- **Commands:** Arke custom menu commands beside NAVIX command
  palette, macros and quick actions.
- **Icons/preview/search:** NAVIX custom folder/app icons,
  preview auto-hide and type-to-filter/saved searches kept;
  Arke folder icons, QuickLook keys and kept search added.


### Custom colour labels + app icon choice (1.0.0)
- Create unlimited own labels (name + `#RRGGBB` or `R,G,B` colour,
  preset dots) in the Tags dialog or Settings > Browsing > Custom
  colour labels; edit/delete there (editing updates items using it,
  deleting clears it). Custom labels sit beside the built-ins in
  Tags/Properties, existing labels are preserved, and typing a label
  name in a folder filters by it.
- Settings > Appearance > App icon changes the NAVIX mark (blue folder
  + compass): built-in variants (default/teal/purple/mono), your own
  `.ico`/`.png`, or reset to default. Applies to NAVIX windows,
  taskbar, tray, sidebar/About mark and NAVIX shortcuts. Honest limit:
  the `NAVIX.exe` file's embedded icon needs a reinstall to change.

### Cloud sidebar: connected only, your control
Only cloud services actually connected on this PC are shown (no
"connect" rows). Settings > Sidebar and Home has a master switch and
a show/hide toggle per connected provider (OneDrive, Google Drive,
Dropbox, others detected); hiding hides the sidebar row only. Cloud
accounts are read from Windows registrations per PC — nothing is
hard-coded. Sidebar groups with add/rename/reorder, hover **1 / 2**
buttons to open in pane 1 or 2, and display-only **rename alias** for
every sidebar item (right-click / F2, real path in tooltip, reset).

### Dual pane, OneCommander-style
One tab strip per pane, independent tabs per pane, persistent dual
pane and restore-session as separate toggles, per-pane "opens to"
choice, last-tab-close honouring your setting, title bar following
the active pane, inset rounded fading accent line, root-folder name
aliases, drive title formats, arrow-key folder navigation,
**type-to-filter** (typing narrows the list live), file-age colour
gradient with draggable S/L sliders, mark recent files, >1 GB size
highlight, folder sizes on demand, date/time/size formats, item
appearance states, scrollbar styles, animated dotted keyboard focus.

### Productivity
Command palette (Ctrl+Shift+P), frecency jump (Ctrl+J), undo history
(Ctrl+Alt+Z), saved searches/smart filters, folder templates, quick
actions (Markdown link, VS Code here, LAN QR share, compress, terminal),
tab groups, duplicate/reopen closed tab, clipboard file history,
search operators (`ext:pdf size:>10mb date:week`), keyboard macros,
copy-path variants, checksums/attributes, saved workspaces.

### Basket + Shelf
**Basket** (Ctrl+Alt+B add, Ctrl+Alt+Shift+B open): collect files from
different folders, then Copy All / Move All to one destination as one
queued operation. **Shelf** is long-term staging; Basket is a
copy/move queue — moved items leave it.

### Preview, images, tags
Spacebar quick preview (no video autoplay), redesigned preview pane
(narrow, resize grip, close, auto-hide when nothing selected), batch
image tools (resize/convert/rotate/strip metadata), bulk rename with
live preview + undo, tags/colour labels/notes, custom folder icons.

### Compare, duplicates, disk, operations
Folder compare/sync between panes, duplicate finder, disk-space view,
file operations queue (pause/resume, speed, conflicts) — all on demand.

### Git, breadcrumb, themes, Miller, archives, remote
Git status/branch badges (read on open, repo folders only), Ctrl+L
breadcrumb path editing, Open with, themes/Mica, Miller column view,
archive-as-folder (browse/search inside, extract selected),
FTP/FTPS (explicit TLS)/SFTP/WebDAV/SMB tabs — connect on click only,
passwords in Windows Credential Manager or asked each time.

### Identity
NAVIX has its own exe/process/window identity, shortcuts, log and
config paths, and shell integration (Home/This PC takeover, Win+E),
so it coexists with Arke installed on the same machine.

## Updates — switching them on later

NAVIX has **no update source yet**: there is no NAVIX GitHub
repository, so Settings > About and updates > Updates says so, Check
now answers "No update source is configured for NAVIX yet" in place
(with What's new for this version's changelog), updates are manual —
install a newer NAVIX build over the old one — and nothing is checked
in the background. No network request is made for updates, and no
update is ever offered that does not exist. When a source exists,
NAVIX will publish **Stable releases only** (no RC/Nightly channel),
and automatic checking stays **off by default**: only a user who turns
on "Update automatically" gets the roughly hourly background check.

To switch updates on once the repository exists:

1. Create the GitHub repository (for example `owner/NAVIX`) and
   publish the NAVIX source there, keeping the AGPL-3.0 licence and
   the original Arke copyright/attribution notices.
2. Generate a minisign key pair for NAVIX releases. Put the **public**
   key in `KEYS` in `crates/app/src/update_sig.rs`, replacing Arke's
   key (until then NAVIX rightly rejects downloads signed by anyone
   else, including Arke's key), and keep the private key secret,
   outside the repository.
3. Build with the source baked in:
   `NAVIX_RELEASES_REPO=owner/NAVIX` (with `ARKE_VERSION=<version>`
   and `ARKE_CHANNEL=stable`). A malformed value is treated as no
   source, never guessed at. Builds without it stay manual, exactly
   as now.
4. Publish each release with tag `v<version>` (not a pre-release) and
   these assets, named exactly so:
   - `navix-<version>-setup.exe` — the installer, for copies the
     installer put in place; and/or `navix-<version>.exe` — the
     single exe, for portable copies;
   - `<asset>.sha256` and `<asset>.minisig` beside each, the
     signature's trusted comment naming the file and version
     (`file:navix-<version>-setup.exe version:<version>`);
   - `navix-<version>-notes.md` plus its `.minisig` — the What's new
     notes shown for the update (unsigned notes are not shown);
   - optionally `navix-<version>-changelog.<lang>.md` plus its
     `.minisig` for localised notes.
5. Test Check now, the download and the restart-to-update on a spare
   copy before announcing it. Users who never turn automatic updates
   on keep updating by hand, with Check now only when they press it.

## Versioning policy

NAVIX version numbers are **major.minor.patch**:

- **1.0.0 Stable** is the first stable public release (the
  PC-confirmed 1.1.7 development build, re-versioned with no feature
  changes).
- When a new upstream **Arke** version arrives and NAVIX is rebased
  onto it, the **minor** number increases: 1.1.0, 1.2.0, 1.3.0, and
  so on up to 1.99.0.
- **Bug-fix** releases increase only the **patch** (last) number:
  1.0.1, 1.0.2, and likewise 1.1.1, 1.1.2 on the 1.1.x base. Bug-fix
  releases contain fixes only, no new features, unless explicitly
  approved.
- After 1.99.0, the next base cycle starts at 2.0.0.

## Speed rule
No background scanning, hashing, indexing, watching or
thumbnailing-every-folder. Heavy work only on click/keypress, on
background threads, with progress and Cancel.

## Credit and licence

NAVIX 1.0.0 Stable is a modified version of Arke 0.15.0 (modified
27 December 2026), based on **Arke**, created by **Koimsurai**
(<https://github.com/Koimsurai/Arke>). All credit for the original
application — its engine, speed and UI — belongs to the Arke
developer and contributors. NAVIX adds the features listed above on
top of that work.

NAVIX is free software under the **AGPL-3.0**, the same licence as
Arke; see `LICENSE`. The original Arke copyright and attribution
notices are preserved throughout the source, as the licence requires.

Navix by Ranjeet Malik - suggestion and bug reports: [rm@creativex.in](mailto:rm@creativex.in).
