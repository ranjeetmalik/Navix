// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The file-operations handler: which engine copies and moves go to
//! (Settings › File operations). One choice, [`CopyHandler`]:
//!
//! - [`CopyHandler::NavixDefault`]: NAVIX itself — its conflict settling,
//!   queue, verify-after-copy and fast paths, over the Windows copy engine
//!   (`IFileOperation`) for the rest. The default.
//! - [`CopyHandler::WindowsExplorer`]: the Windows copy engine alone, as
//!   File Explorer runs it (`IFileOperation` with its own progress window
//!   and conflict questions; `Shell::file_op_explorer`). No NAVIX settling,
//!   queue, verify or fast paths.
//! - [`CopyHandler::TeraCopy`], [`CopyHandler::Ultracopier`],
//!   [`CopyHandler::FastCopy`]: that program, started with its own
//!   documented command line (below) once it is found installed
//!   ([`detect`]). Not found is an error the user is shown, with the
//!   program's official download page — never a silent copy by another
//!   engine, since the user chose this one on purpose.
//! - [`CopyHandler::Custom`] (advanced): the user's own command line, the
//!   old "External copy program" setting (`external_copy`, `external.rs`),
//!   kept exactly as it was. A settings file from before the handler
//!   existed that has that line set loads as Custom (see
//!   `settings/read.rs`), so nothing changes for its user.
//!
//! The command lines, each program's own syntax (checked against its
//! official documentation; `{list}`/`{sources}`/`{dest}` are the
//! placeholders of `external.rs`, so quoting and the list file are the
//! same tested code as the custom line):
//!
//! - TeraCopy: `TeraCopy.exe Copy|Move *<filelist> <target>` — the `*`
//!   marks a text file listing the sources, one absolute path per line.
//!   `{op}` is exactly its `Copy`/`Move` word, so one template serves
//!   both.
//! - Ultracopier: `ultracopier.exe cp|mv <sources...> <destination>` —
//!   no placeholder spells `cp`/`mv`, so copy and move get a template
//!   each and the right one is picked per operation.
//! - FastCopy: `FastCopy.exe /cmd=diff|move /auto_close
//!   /srcfile=<list> /to=<destination>` — `/to=` must be the last
//!   argument. `diff` copies new or changed files only (it does not
//!   overwrite a same-size, same-date file); `move` overwrites and then
//!   deletes the sources, as FastCopy's move does.
//!
//! Routing: every copy or move the user starts — paste, drag and drop,
//! the basket's Copy All / Move All, copy/move to the other pane — goes
//! through `JobEnv::run_job` (`explorer/ops.rs`), which asks
//! [`route`] here. Undo/redo never re-route (they put things back
//! themselves), and neither do copies to or from a server (SFTP/WebDAV)
//! or an archive: those paths mean nothing to another program, so NAVIX
//! does them itself whatever the handler says.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::external::{Command, Use};
use crate::shell::{FileOp, Shell, ShellError};

/// Which engine copies and moves go to. Stored as `copy_handler`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CopyHandler {
    /// NAVIX itself (the default).
    #[default]
    NavixDefault,
    /// The Windows copy engine as File Explorer runs it.
    WindowsExplorer,
    /// TeraCopy (Code Sector).
    TeraCopy,
    /// Ultracopier / SuperCopier.
    Ultracopier,
    /// FastCopy.
    FastCopy,
    /// The user's own command line (`external_copy`), advanced.
    Custom,
}

impl CopyHandler {
    /// Every handler, in the order Settings offers them.
    #[allow(dead_code, reason = "the Settings rows read it; backend landed first")]
    pub(crate) const ALL: [Self; 6] = [
        Self::NavixDefault,
        Self::WindowsExplorer,
        Self::TeraCopy,
        Self::Ultracopier,
        Self::FastCopy,
        Self::Custom,
    ];

    /// The name Settings and error messages show.
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::NavixDefault => "NAVIX default",
            Self::WindowsExplorer => "Windows Explorer",
            Self::TeraCopy => "TeraCopy",
            Self::Ultracopier => "Ultracopier",
            Self::FastCopy => "FastCopy",
            Self::Custom => "Custom (advanced)",
        }
    }

    /// The program's official download page, for the handlers that are a
    /// separate program. Verified against the vendor/project pages:
    /// Code Sector's own downloads page, Ultracopier's project repository,
    /// FastCopy's own site.
    pub(crate) const fn download_url(self) -> Option<&'static str> {
        match self {
            Self::TeraCopy => Some("https://codesector.com/downloads"),
            Self::Ultracopier => Some("https://github.com/alphaonex86/Ultracopier"),
            Self::FastCopy => Some("https://fastcopy.jp/en/"),
            Self::NavixDefault | Self::WindowsExplorer | Self::Custom => None,
        }
    }

    /// Whether this handler is a separate program that has to be found
    /// installed before it can take a copy.
    #[allow(dead_code, reason = "the Settings rows read it; backend landed first")]
    pub(crate) const fn is_program(self) -> bool {
        matches!(self, Self::TeraCopy | Self::Ultracopier | Self::FastCopy)
    }

    /// The exe file name detection looks for.
    const fn exe_name(self) -> Option<&'static str> {
        match self {
            Self::TeraCopy => Some("TeraCopy.exe"),
            Self::Ultracopier => Some("ultracopier.exe"),
            Self::FastCopy => Some("FastCopy.exe"),
            Self::NavixDefault | Self::WindowsExplorer | Self::Custom => None,
        }
    }

    /// The folder an installer puts the program in, under Program Files
    /// or the per-user program folders.
    const fn folder_name(self) -> Option<&'static str> {
        match self {
            Self::TeraCopy => Some("TeraCopy"),
            Self::Ultracopier => Some("Ultracopier"),
            Self::FastCopy => Some("FastCopy"),
            Self::NavixDefault | Self::WindowsExplorer | Self::Custom => None,
        }
    }

    /// The argument template for `op` with the program at `exe`, in the
    /// placeholder syntax of `external.rs` (see the module notes for each
    /// program's own syntax). `None` for the handlers that are not a
    /// named program, and for an operation that is no copy or move.
    fn command(self, exe: &Path, op: &FileOp) -> Option<Command> {
        let args = match (self, op) {
            (Self::TeraCopy, FileOp::Copy { .. } | FileOp::Move { .. }) => "{op} *{list} {dest}",
            (Self::Ultracopier, FileOp::Copy { .. }) => "cp {sources} {dest}",
            (Self::Ultracopier, FileOp::Move { .. }) => "mv {sources} {dest}",
            // `/to=` last, as FastCopy requires.
            (Self::FastCopy, FileOp::Copy { .. }) => {
                "/cmd=diff /auto_close /srcfile={list} /to={dest}"
            }
            (Self::FastCopy, FileOp::Move { .. }) => {
                "/cmd=move /auto_close /srcfile={list} /to={dest}"
            }
            _ => return None,
        };
        let line = crate::external::command_line(exe, args);
        Command::parse(&line, Use::Copy)?.ok()
    }
}

/// Whether a handler can take work right now, for Settings to show beside
/// the choice. Reading it touches the disk and (on Windows) the registry,
/// so it belongs on a background thread, once per Settings visit — never
/// per copy (a copy re-detects, so installing the program meanwhile
/// counts at once).
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code, reason = "the Settings rows read it; backend landed first")]
pub(crate) enum HandlerStatus {
    /// Always there: NAVIX itself, or Windows Explorer's engine.
    BuiltIn,
    /// The program was found, at this exe.
    Installed(PathBuf),
    /// The program was not found where detection looks.
    NotInstalled,
    /// Custom with a command line that reads back; the program it names.
    CustomReady(PathBuf),
    /// Custom with no command line yet, or one that can't be used (the
    /// reason, as `external.rs` words it).
    CustomUnusable(String),
}

impl HandlerStatus {
    /// The short line Settings shows: where the program is, or that it
    /// isn't installed (with where to get it).
    #[allow(dead_code, reason = "the Settings rows read it; backend landed first")]
    pub(crate) fn describe(&self, handler: CopyHandler) -> String {
        match self {
            Self::BuiltIn => "Built in — always available.".to_owned(),
            Self::Installed(exe) => format!("Installed: {}", exe.display()),
            Self::NotInstalled => match handler.download_url() {
                Some(url) => format!(
                    "{} is not installed (not found in Program Files, AppData or the registry). \
                     Download it from {url}",
                    handler.label()
                ),
                None => format!("{} is not installed.", handler.label()),
            },
            Self::CustomReady(program) => {
                format!("Custom command: {}", program.display())
            }
            Self::CustomUnusable(why) => format!("Custom command can't be used: {why}"),
        }
    }
}

/// [`HandlerStatus`] for one handler. `custom` is the `external_copy`
/// line, read only for [`CopyHandler::Custom`]. Background thread.
#[allow(dead_code, reason = "the Settings rows read it; backend landed first")]
pub(crate) fn status(handler: CopyHandler, custom: &str) -> HandlerStatus {
    match handler {
        CopyHandler::NavixDefault | CopyHandler::WindowsExplorer => HandlerStatus::BuiltIn,
        CopyHandler::TeraCopy | CopyHandler::Ultracopier | CopyHandler::FastCopy => {
            match detect(handler) {
                Some(exe) => HandlerStatus::Installed(exe),
                None => HandlerStatus::NotInstalled,
            }
        }
        CopyHandler::Custom => match Command::parse(custom, Use::Copy) {
            None => HandlerStatus::CustomUnusable(
                "no command line is set; copies stay in NAVIX until one is".to_owned(),
            ),
            Some(Err(err)) => HandlerStatus::CustomUnusable(err.to_string()),
            Some(Ok(command)) => HandlerStatus::CustomReady(command.program),
        },
    }
}

/// [`status`] for every handler, in [`CopyHandler::ALL`] order.
/// Background thread.
#[allow(dead_code, reason = "the Settings rows read it; backend landed first")]
pub(crate) fn all_statuses(custom: &str) -> Vec<(CopyHandler, HandlerStatus)> {
    CopyHandler::ALL
        .into_iter()
        .map(|handler| (handler, status(handler, custom)))
        .collect()
}

/// Where `handler`'s program is installed, if it is found: the usual
/// install folders (Program Files, the per-user `AppData` program
/// folders, Scoop), then the registry (the `App Paths` entry, then the
/// uninstall entries matched by display name). `None` for the handlers
/// that are not a separate program, and off Windows, where none of
/// these programs is looked for. Background thread.
pub(crate) fn detect(handler: CopyHandler) -> Option<PathBuf> {
    let exe = handler.exe_name()?;
    candidates(handler, |name| std::env::var_os(name))
        .into_iter()
        .find(|path| path.is_file())
        .or_else(|| registry_exe(handler, exe))
}

/// The install folders detection looks in, most likely first, from the
/// environment variables Windows sets for them.
fn candidates(handler: CopyHandler, env: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let (Some(folder), Some(exe)) = (handler.folder_name(), handler.exe_name()) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if !out.contains(&path) {
            out.push(path);
        }
    };
    for var in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(dir) = env(var) {
            push(PathBuf::from(dir).join(folder).join(exe));
        }
    }
    if let Some(local) = env("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        push(local.join("Programs").join(folder).join(exe));
        push(local.join(folder).join(exe));
    }
    if let Some(roaming) = env("APPDATA") {
        push(PathBuf::from(roaming).join(folder).join(exe));
    }
    let scoop = env("SCOOP")
        .map(PathBuf::from)
        .or_else(|| env("USERPROFILE").map(|home| PathBuf::from(home).join("scoop")));
    if let Some(scoop) = scoop {
        push(
            scoop
                .join("apps")
                .join(folder.to_ascii_lowercase())
                .join("current")
                .join(exe),
        );
    }
    out
}

/// The exe the registry names for `handler`: its `App Paths` entry (the
/// default value is the exe's full path), else an uninstall entry whose
/// display name is the program's, by its install folder or its icon.
/// Read-only. Windows only; elsewhere there is no registry to ask.
#[cfg(windows)]
fn registry_exe(handler: CopyHandler, exe: &str) -> Option<PathBuf> {
    use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    use crate::platform::windows::{read_reg_string, reg_subkeys};

    const APP_PATHS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths";
    const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
    const UNINSTALL_WOW: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
    let roots: [HKEY; 2] = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE];
    let usable = |path: PathBuf| {
        path.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(exe))
            && path.is_file()
    };
    for root in roots {
        if let Some(path) = read_reg_string(root, &format!(r"{APP_PATHS}\{exe}"), "") {
            let path = PathBuf::from(path.trim().trim_matches('"'));
            if usable(path.clone()) {
                return Some(path);
            }
        }
    }
    let label = handler.label();
    for root in roots {
        for key in [UNINSTALL, UNINSTALL_WOW] {
            for entry in reg_subkeys(root, key) {
                let entry_key = format!(r"{key}\{entry}");
                let named = read_reg_string(root, &entry_key, "DisplayName")
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(label));
                if !named {
                    continue;
                }
                if let Some(dir) = read_reg_string(root, &entry_key, "InstallLocation") {
                    let path = PathBuf::from(dir.trim().trim_matches('"')).join(exe);
                    if usable(path.clone()) {
                        return Some(path);
                    }
                }
                if let Some(icon) = read_reg_string(root, &entry_key, "DisplayIcon") {
                    // `C:\...\FastCopy.exe,0` — the path, then an icon index.
                    let icon = icon.trim().trim_matches('"');
                    let path = PathBuf::from(icon.rsplit_once(',').map_or(icon, |(path, _)| path));
                    if usable(path.clone()) {
                        return Some(path);
                    }
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn registry_exe(_handler: CopyHandler, _exe: &str) -> Option<PathBuf> {
    None
}

/// What [`route`] decided for one copy or move.
pub(crate) enum Route {
    /// NAVIX does it itself (its settling, queue and engine), as before.
    Navix,
    /// The Windows copy engine alone, as File Explorer runs it.
    WindowsExplorer,
    /// The named program (or the custom command) has been started with
    /// the operation; NAVIX does not also copy.
    HandedOff,
    /// The chosen handler can't take it and nothing was copied: the
    /// message to show the user. Never a silent fallback to NAVIX.
    Refused(ShellError),
}

/// Routes one user-started copy or move to `handler`. `custom` is the
/// `external_copy` line, read only for [`CopyHandler::Custom`].
/// `remote` says a path is on a server or in an archive: another
/// program can't be given those, so NAVIX keeps the operation whatever
/// the handler (the caller has already refused what can't be done at
/// all). Background thread: detection touches the disk and registry,
/// and starting the program is the shell's launcher.
pub(crate) fn route(
    handler: CopyHandler,
    custom: &str,
    shell: &dyn Shell,
    op: &FileOp,
    remote: bool,
) -> Route {
    if remote || !matches!(op, FileOp::Copy { .. } | FileOp::Move { .. }) {
        return Route::Navix;
    }
    match handler {
        CopyHandler::NavixDefault => Route::Navix,
        CopyHandler::WindowsExplorer => Route::WindowsExplorer,
        CopyHandler::TeraCopy | CopyHandler::Ultracopier | CopyHandler::FastCopy => {
            let Some(exe) = detect(handler) else {
                return Route::Refused(not_installed(handler));
            };
            let Some(command) = handler.command(&exe, op) else {
                return Route::Navix;
            };
            hand_off(handler, &command, shell, op)
        }
        CopyHandler::Custom => match Command::parse(custom, Use::Copy) {
            // No line set: Custom was chosen but never filled in. The old
            // behaviour of an empty external copy program was "off", and
            // NAVIX copied; keep it, the status line says so in Settings.
            None => Route::Navix,
            Some(Err(err)) => Route::Refused(ShellError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "The custom copy command can't be used ({err}). Nothing was copied; \
                     fix it in Settings › File operations, or choose another handler."
                ),
            ))),
            Some(Ok(command)) => {
                // A template without `{op}` can't tell a move from a
                // copy, so moves stay in NAVIX, as the old setting did.
                if !command.takes(op) {
                    return Route::Navix;
                }
                hand_off(handler, &command, shell, op)
            }
        },
    }
}

/// Starts `command` for `op`; a program that won't start is refused with
/// the reason, not silently replaced by a NAVIX copy.
fn hand_off(handler: CopyHandler, command: &Command, shell: &dyn Shell, op: &FileOp) -> Route {
    match command.hand_off(shell, op) {
        Ok(()) => Route::HandedOff,
        Err(err) => Route::Refused(ShellError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "{} could not be started ({}): {err}. Nothing was copied; \
                 check it is installed, or choose another handler in \
                 Settings › File operations.",
                handler.label(),
                command.program.display()
            ),
        ))),
    }
}

/// The clear message for a chosen program that isn't installed.
fn not_installed(handler: CopyHandler) -> ShellError {
    let download = handler
        .download_url()
        .map(|url| format!(" Download it from {url},"))
        .unwrap_or_default();
    ShellError::Io(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!(
            "{} is not installed, so nothing was copied.{download} \
             or choose another handler in Settings › File operations.",
            handler.label()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy_op() -> FileOp {
        FileOp::Copy {
            sources: vec![
                PathBuf::from(r"C:\a\1.txt"),
                PathBuf::from(r"C:\a\two words"),
            ],
            dest: PathBuf::from(r"E:\backup"),
        }
    }

    fn move_op() -> FileOp {
        FileOp::Move {
            sources: vec![PathBuf::from(r"C:\a\1.txt")],
            dest: PathBuf::from(r"E:\backup"),
        }
    }

    /// The filled-in arguments `handler` would start with for `op`.
    fn args(handler: CopyHandler, exe: &str, op: &FileOp) -> String {
        let command = handler
            .command(Path::new(exe), op)
            .expect("a named program takes copies and moves");
        command
            .copy_args(op, Some(Path::new(r"C:\Temp\list.txt")))
            .expect("takes it")
            .expect("expands")
            .to_string_lossy()
            .into_owned()
    }

    /// Each program's own documented syntax, filled in: TeraCopy's
    /// `Copy|Move *filelist target`, Ultracopier's `cp|mv sources dest`,
    /// FastCopy's `/cmd=diff|move /auto_close /srcfile=list /to=dest`
    /// with `/to=` last.
    #[test]
    fn each_program_gets_its_own_command_line() {
        let tera = r"C:\Program Files\TeraCopy\TeraCopy.exe";
        assert_eq!(
            args(CopyHandler::TeraCopy, tera, &copy_op()),
            r#"Copy *"C:\Temp\list.txt" "E:\backup""#
        );
        assert_eq!(
            args(CopyHandler::TeraCopy, tera, &move_op()),
            r#"Move *"C:\Temp\list.txt" "E:\backup""#
        );
        let ultra = r"C:\Program Files\Ultracopier\ultracopier.exe";
        assert_eq!(
            args(CopyHandler::Ultracopier, ultra, &copy_op()),
            r#"cp "C:\a\1.txt" "C:\a\two words" "E:\backup""#
        );
        assert_eq!(
            args(CopyHandler::Ultracopier, ultra, &move_op()),
            r#"mv "C:\a\1.txt" "E:\backup""#
        );
        let fast = r"C:\Program Files\FastCopy\FastCopy.exe";
        assert_eq!(
            args(CopyHandler::FastCopy, fast, &copy_op()),
            r#"/cmd=diff /auto_close /srcfile="C:\Temp\list.txt" /to="E:\backup""#
        );
        assert_eq!(
            args(CopyHandler::FastCopy, fast, &move_op()),
            r#"/cmd=move /auto_close /srcfile="C:\Temp\list.txt" /to="E:\backup""#
        );
    }

    #[test]
    fn every_handler_has_a_label_and_programs_a_download_page() {
        for handler in CopyHandler::ALL {
            assert!(!handler.label().is_empty());
            assert_eq!(handler.is_program(), handler.download_url().is_some());
            assert_eq!(handler.is_program(), handler.exe_name().is_some());
        }
        assert_eq!(CopyHandler::default(), CopyHandler::NavixDefault);
        // Stored names are stable: a settings file keeps its handler.
        for (handler, stored) in [
            (CopyHandler::NavixDefault, "\"navix_default\""),
            (CopyHandler::WindowsExplorer, "\"windows_explorer\""),
            (CopyHandler::TeraCopy, "\"tera_copy\""),
            (CopyHandler::Ultracopier, "\"ultracopier\""),
            (CopyHandler::FastCopy, "\"fast_copy\""),
            (CopyHandler::Custom, "\"custom\""),
        ] {
            assert_eq!(serde_json::to_string(&handler).unwrap(), stored);
            assert_eq!(
                serde_json::from_str::<CopyHandler>(stored).unwrap(),
                handler
            );
        }
    }

    #[test]
    fn named_programs_take_copies_and_moves_built_ins_take_neither() {
        for handler in [
            CopyHandler::TeraCopy,
            CopyHandler::Ultracopier,
            CopyHandler::FastCopy,
        ] {
            let exe = PathBuf::from(r"C:\Tools").join(handler.exe_name().unwrap());
            for op in [copy_op(), move_op()] {
                let command = handler.command(&exe, &op).expect("a command");
                assert_eq!(command.program, exe);
                assert!(command.takes(&op), "{handler:?} takes {op:?}");
            }
        }
        for handler in [
            CopyHandler::NavixDefault,
            CopyHandler::WindowsExplorer,
            CopyHandler::Custom,
        ] {
            assert!(
                handler
                    .command(Path::new(r"C:\x.exe"), &copy_op())
                    .is_none()
            );
        }
    }

    #[test]
    fn detection_looks_in_program_files_and_appdata_once_each() {
        let env = |name: &str| match name {
            "ProgramW6432" | "ProgramFiles" => Some(OsString::from(r"C:\Program Files")),
            "ProgramFiles(x86)" => Some(OsString::from(r"C:\Program Files (x86)")),
            "LOCALAPPDATA" => Some(OsString::from(r"C:\Users\u\AppData\Local")),
            "APPDATA" => Some(OsString::from(r"C:\Users\u\AppData\Roaming")),
            "USERPROFILE" => Some(OsString::from(r"C:\Users\u")),
            _ => None,
        };
        assert_eq!(
            candidates(CopyHandler::TeraCopy, env),
            [
                PathBuf::from(r"C:\Program Files\TeraCopy\TeraCopy.exe"),
                PathBuf::from(r"C:\Program Files (x86)\TeraCopy\TeraCopy.exe"),
                PathBuf::from(r"C:\Users\u\AppData\Local\Programs\TeraCopy\TeraCopy.exe"),
                PathBuf::from(r"C:\Users\u\AppData\Local\TeraCopy\TeraCopy.exe"),
                PathBuf::from(r"C:\Users\u\AppData\Roaming\TeraCopy\TeraCopy.exe"),
                PathBuf::from(r"C:\Users\u\scoop\apps\teracopy\current\TeraCopy.exe"),
            ]
        );
        assert!(
            candidates(CopyHandler::NavixDefault, env).is_empty(),
            "built-ins are not looked for"
        );
        assert_eq!(detect(CopyHandler::WindowsExplorer), None);
    }

    #[test]
    fn status_says_installed_not_installed_or_built_in() {
        assert_eq!(
            status(CopyHandler::NavixDefault, ""),
            HandlerStatus::BuiltIn
        );
        assert_eq!(
            status(CopyHandler::WindowsExplorer, ""),
            HandlerStatus::BuiltIn
        );
        // This machine (a test runner) has none of the three where
        // detection looks, or it does: either way the line names the
        // program, and not-installed names the official page.
        for handler in [
            CopyHandler::TeraCopy,
            CopyHandler::Ultracopier,
            CopyHandler::FastCopy,
        ] {
            let line = status(handler, "").describe(handler);
            assert!(
                line.contains(handler.label()) || line.contains("Installed"),
                "{line}"
            );
            if status(handler, "") == HandlerStatus::NotInstalled {
                assert!(line.contains("not installed"), "{line}");
                assert!(line.contains(handler.download_url().unwrap()), "{line}");
            }
        }
        assert!(matches!(
            status(CopyHandler::Custom, ""),
            HandlerStatus::CustomUnusable(_)
        ));
        assert_eq!(
            status(
                CopyHandler::Custom,
                r"C:\Tools\copier.exe {op} {sources} {dest}"
            ),
            HandlerStatus::CustomReady(PathBuf::from(r"C:\Tools\copier.exe"))
        );
        assert!(matches!(
            status(CopyHandler::Custom, r"C:\Tools\copier.exe {bogus}"),
            HandlerStatus::CustomUnusable(_)
        ));
        assert_eq!(all_statuses("").len(), CopyHandler::ALL.len());
    }

    /// A settings file from before the handler existed: an external
    /// copy line loads as Custom with the line kept, no line (or an
    /// empty one) as the NAVIX default, and a file that names a
    /// handler keeps it even with a custom line beside it.
    #[test]
    fn an_old_external_copy_line_loads_as_custom() {
        use crate::settings::Settings;
        let load = |json: &[u8]| serde_json::from_slice::<Settings>(json).unwrap();
        let old = load(br#"{"external_copy": "C:\\Tools\\copier.exe {op} {sources} {dest}"}"#);
        assert_eq!(old.copy_handler, CopyHandler::Custom);
        assert_eq!(
            old.external_copy,
            r"C:\Tools\copier.exe {op} {sources} {dest}"
        );
        assert_eq!(load(br#"{}"#).copy_handler, CopyHandler::NavixDefault);
        assert_eq!(
            load(br#"{"external_copy": "  "}"#).copy_handler,
            CopyHandler::NavixDefault
        );
        let named = load(
            br#"{"copy_handler": "tera_copy", "external_copy": "C:\\Tools\\copier.exe {sources}"}"#,
        );
        assert_eq!(named.copy_handler, CopyHandler::TeraCopy);
        assert_eq!(named.external_copy, r"C:\Tools\copier.exe {sources}");
        // And it writes back under its own key.
        let saved = serde_json::to_string(&named).unwrap();
        assert!(saved.contains(r#""copy_handler":"tera_copy""#), "{saved}");
    }

    #[test]
    fn not_installed_is_a_clear_refusal_naming_the_download_page() {
        let err = not_installed(CopyHandler::TeraCopy).to_string();
        assert!(err.contains("TeraCopy is not installed"), "{err}");
        assert!(err.contains("nothing was copied"), "{err}");
        assert!(err.contains("https://codesector.com/downloads"), "{err}");
    }
}
