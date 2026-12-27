# NAVIX 1.0.0 — GitHub Publish Guide (Windows)

## Before you start
- Files you need: `NAVIX-source-GitHub-ready.zip`, `NAVIX-Setup-x64.exe`,
  `NAVIX.exe` (portable), `NAVIX-README.md`.
- A GitHub account. Sign in at https://github.com

## 1. Create the repository
1. Top-right **+** → **New repository**.
2. Repository name: `NAVIX`
3. Description: `NAVIX - Navigate everything. A fast Windows file explorer based on Arke.`
4. Public.
5. Do **NOT** tick "Add a README", ".gitignore" or "Choose a licence" —
   the zip already contains README.md and the AGPL LICENSE.
6. **Create repository**. Leave the empty-repo page open.

## 2. Upload the source
Option A — GitHub Desktop (easiest, recommended):
1. Install GitHub Desktop from https://desktop.github.com and sign in.
2. Extract `NAVIX-source-GitHub-ready.zip` — you get a `NAVIX` folder.
3. In GitHub Desktop: **File > Add local repository** → choose that
   `NAVIX` folder. If it says "not a Git repository", click
   **create a repository** there, name `NAVIX`, Create.
4. Bottom-left: summary `NAVIX 1.0.0`, **Commit to main**.
5. Top bar: **Publish repository** → name `NAVIX`, untick
   "Keep this code private", **Publish**.

Option B — Web upload (no install):
1. Extract the zip, open the `NAVIX` folder.
2. On the empty repo page click **uploading an existing file**.
3. Select **all files and folders inside** `NAVIX` (not the folder
   itself) and drag them in. Wait for upload, then **Commit changes**.
   Note: web upload limits (100 MB/file, large batches can fail) —
   GitHub Desktop is more reliable for ~1,600 files.

Option C — Git command line:
```
cd NAVIX
git init -b main
git add .
git commit -m "NAVIX 1.0.0"
git remote add origin https://github.com/<your-username>/NAVIX.git
git push -u origin main
```

## 3. Check README and screenshots
1. Open your repo page — README renders below the file list with the
   NAVIX logo, feature list and screenshots.
2. Screenshots are in `docs/screenshots/` and are labelled in the
   README as mock UI illustrations, not live captures.
3. If an image is broken, check the path in README.md matches
   `docs/screenshots/<name>.png` exactly (case-sensitive).

## 4. AGPL / credit check (do not skip)
- `LICENSE` present (AGPL-3.0) — GitHub should show "AGPL-3.0" on the
  repo sidebar. If not, the LICENSE file was not uploaded.
- README credits Arke and its developer Koimsurai with a link to
  https://github.com/Koimsurai/Arke — keep this section.
- Original Arke copyright notices in source files stay untouched.
- About section (gear icon next to About): set description and
  website if any.

## 5. Create the 1.0.0 Release with installer + portable
1. Repo page → **Releases** (right sidebar) → **Create a new release**
   (or **Draft a new release**).
2. **Choose a tag** → type `v1.0.0` → **Create new tag: v1.0.0 on publish**.
3. Release title: `NAVIX 1.0.0`
4. Notes: paste the feature summary from the README, plus:
   "Feature complete. Version increases only when a new upstream
   Arke update is merged. Based on Arke by Koimsurai, AGPL-3.0.
   Installer is unsigned — Windows SmartScreen may warn; choose
   More info > Run anyway."
5. Drag in `NAVIX-Setup-x64.exe` and `NAVIX.exe` (portable).
6. **Publish release**.

## 6. Verify like a visitor
1. Open the repo in a private/incognito window.
2. README, screenshots, licence badge all visible.
3. Download the installer from the Release and install on a test
   folder/PC if possible; confirm NAVIX opens, dual pane works,
   Cloud sidebar shows only connected services, custom labels and
   app-icon choice work.

## 7. Future Arke updates
- Weekly check: if Arke publishes a new release, NAVIX is rebased,
  version increases (1.1.0, 1.2.0, ...), and you repeat steps 2
  (commit + push) and 5 (new tag/release) with the new build.
- Never force-push over published history unless you must.

## Troubleshooting
- **Upload too large / failed:** use GitHub Desktop or Git CLI.
- **README images broken:** paths are relative; keep `docs/screenshots/`.
- **SmartScreen warning:** expected for unsigned builds; note it in
  release notes. Code signing is optional and paid.
- **Wrong files committed:** fix in a new commit; do not delete the repo.
