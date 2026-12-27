// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX 1.1.6 preview handlers: what Space hands the selected item to.
//!
//! Three handlers, chosen in Settings (`Settings::preview_handler`, with
//! `Settings::preview_spacebar` as the master switch):
//!
//! - [`PreviewHandler::Builtin`]: NAVIX's own Quick Look card. A generic
//!   external preview program from before 1.1.6 (`external_preview`) still
//!   wins over this one while it is set, so an existing command line keeps
//!   working exactly as it did; choosing QuickLook or Seer takes over from it.
//! - [`PreviewHandler::QuickLook`]: QL-Win QuickLook (GPL-3.0) over its named
//!   pipe `\\.\pipe\QuickLook.App.Pipe.<user SID>` — `Toggle|<path>` on Space,
//!   `Switch|<path>` when the selection moves while its preview is open —
//!   starting `QuickLook.exe "<path>"` when the pipe isn't there. The same
//!   hand-off the old `space_quicklook` switch and the pipe form of
//!   `external_preview` already made (`external.rs`, `legacy_tools.rs`).
//! - [`PreviewHandler::Seer`]: Seer (proprietary, licence-gated) over its
//!   named-pipe JSON-RPC 2.0 IPC, as its official SDK documents it
//!   (ccseer/Seer-sdk `IPC_PROMPT.md`): `seer.getInfo` is probed first and its
//!   `methods` checked, then `seer.preview.open` with
//!   `{"mode":"main","ifAlreadyOpen":"toggle"}` on Space (its reply says
//!   whether that closed the preview), `ifAlreadyOpen:"noop"` to follow the
//!   selection, and `seer.preview.close` on Esc. The transport itself
//!   (pipe name, access mask, SQOS flags, server verification) is
//!   `arke_platform::windows::external_pipe::seer_rpc`, reached through
//!   [`Shell::seer_rpc`]. Seer's licence gates come back as JSON-RPC errors
//!   and are reported as themselves ([`PreviewError::LicenceExpired`] `-32009`,
//!   [`PreviewError::NotActive`] `-32001`), never swallowed.
//!
//! Nothing here runs in the background: detection ([`status`]) and the
//! hand-offs happen only when Settings asks or Space/Esc/the selection asks,
//! on a background thread. The Settings section that draws the choice is
//! separate; it greys out with the existing `preview_tools` feature
//! ([`PREVIEW_FEATURE_ID`], `Settings::space_preview_on`), like the other
//! preview rows already do.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::shell::{Shell, ShellError};

/// The Settings > Features switch every preview control depends on: rows for
/// the handler choice carry `.depends_on(&[PREVIEW_FEATURE_ID])` so they grey
/// out (value kept) while it is off, and Space does nothing then.
pub(crate) const PREVIEW_FEATURE_ID: &str = "preview_tools";

/// QuickLook's official download page (its GitHub releases).
pub(crate) const QUICKLOOK_DOWNLOAD_URL: &str = "https://github.com/QL-Win/QuickLook/releases";
/// QuickLook's project page.
pub(crate) const QUICKLOOK_URL: &str = "https://github.com/QL-Win/QuickLook";
/// Seer's official site.
pub(crate) const SEER_URL: &str = "https://1218.io/";
/// Seer's official product/download page.
pub(crate) const SEER_DOWNLOAD_URL: &str = "https://1218.io/seer/";

/// What Space previews the selected item with (`Settings::preview_handler`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PreviewHandler {
    /// NAVIX's own Quick Look (or a pre-1.1.6 generic external program).
    #[default]
    Builtin,
    /// QL-Win QuickLook, over its named pipe.
    #[serde(rename = "quicklook")]
    QuickLook,
    /// Seer, over its JSON-RPC named pipe.
    Seer,
}

impl PreviewHandler {
    /// Every handler, in the order Settings lists them.
    pub(crate) const ALL: [Self; 3] = [Self::Builtin, Self::QuickLook, Self::Seer];

    /// Its name in `settings.json` and in element ids.
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::QuickLook => "quicklook",
            Self::Seer => "seer",
        }
    }

    /// The handler `id` names, when it is one.
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|handler| handler.id() == id)
    }

    /// Its name as Settings shows it.
    pub(crate) const fn title(self) -> &'static str {
        match self {
            Self::Builtin => "Built-in preview",
            Self::QuickLook => "QuickLook",
            Self::Seer => "Seer",
        }
    }

    /// Whether Space leaves NAVIX for another program with this handler.
    pub(crate) const fn is_external(self) -> bool {
        !matches!(self, Self::Builtin)
    }

    /// Where to get it, for the handlers that are separate programs.
    pub(crate) const fn download_url(self) -> Option<&'static str> {
        match self {
            Self::Builtin => None,
            Self::QuickLook => Some(QUICKLOOK_DOWNLOAD_URL),
            Self::Seer => Some(SEER_DOWNLOAD_URL),
        }
    }

    /// Its licence, in one line for Settings.
    pub(crate) const fn licence_note(self) -> &'static str {
        match self {
            Self::Builtin => "Part of NAVIX; nothing to install.",
            Self::QuickLook => "Free and open source (GPL-3.0).",
            Self::Seer => {
                "Proprietary, paid licence (trial available); its preview \
                 stops when the licence expires."
            }
        }
    }
}

/// What was found of one handler on this PC ([`status`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PreviewHandlerStatus {
    pub(crate) handler: PreviewHandler,
    /// Its exe was found (always true for the built-in preview; also true
    /// while it runs from somewhere detection didn't look).
    pub(crate) installed: bool,
    /// It is running now (its process or pipe was seen).
    pub(crate) running: bool,
    /// Where its exe is, when found.
    pub(crate) exe: Option<PathBuf>,
    /// Seer's version, when it answered `seer.getInfo`.
    pub(crate) version: Option<String>,
    /// Seer's licence state, when it answered (`seer.getInfo`/`getState`).
    pub(crate) licensed: Option<bool>,
    /// Seer's preview service is active, when it answered `seer.app.getState`.
    pub(crate) active: Option<bool>,
    /// One line for Settings, e.g. "Installed · running".
    pub(crate) detail: String,
}

impl PreviewHandlerStatus {
    /// Whether Space can use this handler now (starting it counts).
    pub(crate) fn can_use(&self) -> bool {
        self.installed || self.running
    }

    /// The short state, for a status dot or a row's right-hand side.
    pub(crate) fn label(&self) -> &'static str {
        match (self.handler, self.installed, self.running) {
            (PreviewHandler::Builtin, ..) => "Built in",
            (_, _, true) => "Running",
            (_, true, false) => "Installed",
            (_, false, false) => "Not installed",
        }
    }
}

/// What a Space press did to an external preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreviewOutcome {
    /// The preview is open on the item now.
    Opened,
    /// The preview was open and is closed now (Seer says so in its reply).
    Closed,
    /// A toggle was sent; the program decides open-or-close itself
    /// (QuickLook, and the generic external program before it).
    Toggled,
}

/// Why an external preview hand-off didn't happen. The caller falls back to
/// the built-in preview and shows [`PreviewError::user_message`] when there
/// is one worth showing (a licence gate, a missing program); a plain
/// transport failure stays in the log, as the generic program's did.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PreviewError {
    /// The chosen program isn't installed where detection looks, and isn't
    /// running either.
    #[error("{0} isn't installed")]
    NotInstalled(&'static str),
    /// It is installed but couldn't be started, or didn't come up.
    #[error("{0} didn't start: {1}")]
    DidNotStart(&'static str, String),
    /// Seer `-32009 LICENSE_EXPIRED`: trial/licence over. Checked by Seer
    /// before `-32001`, and only its gate-exempt methods still answer.
    #[error("Seer's licence has expired")]
    LicenceExpired,
    /// Seer `-32001 NOT_ACTIVE`: its keyboard hook / preview service is
    /// paused or inactive.
    #[error("Seer is paused (its preview service is not active)")]
    NotActive,
    /// Seer `-32003 SESSION_PINNED`: the preview is pinned and won't close
    /// this way.
    #[error("Seer's preview is pinned")]
    Pinned,
    /// Seer answered, but this version doesn't offer the method (an old
    /// Seer, from before the JSON-RPC IPC).
    #[error("this Seer version doesn't offer {0}")]
    UnsupportedVersion(&'static str),
    /// Any other Seer JSON-RPC error, with its code.
    #[error("Seer error {code}: {message}")]
    Rpc { code: i64, message: String },
    /// The hand-off itself failed (pipe, process start, a path that can't be
    /// written as text).
    #[error("{0}")]
    Failed(String),
}

impl PreviewError {
    /// What to tell the user, when falling back silently would hide the one
    /// thing they can fix. `None`: log only, as before.
    pub(crate) fn user_message(&self) -> Option<String> {
        Some(match self {
            Self::NotInstalled(name) => {
                format!("{name} isn't installed, so Space can't use it. Download it from Settings > Integration > Preview, or choose another handler.")
            }
            Self::LicenceExpired => {
                "Seer's licence has expired, so it can't preview. Renew it in Seer, or choose another preview handler in Settings.".to_owned()
            }
            Self::NotActive => {
                "Seer is paused (its preview service is not active). Resume it in Seer, or choose another preview handler in Settings.".to_owned()
            }
            Self::Pinned => {
                "Seer's preview is pinned, so it stays open. Unpin it in Seer to close it.".to_owned()
            }
            Self::UnsupportedVersion(method) => {
                format!("This Seer version is too old for NAVIX's preview hand-off ({method} is missing). Update Seer from {SEER_DOWNLOAD_URL}")
            }
            Self::DidNotStart(..) | Self::Rpc { .. } | Self::Failed(_) => return None,
        })
    }
}

impl From<ShellError> for PreviewError {
    fn from(err: ShellError) -> Self {
        Self::Failed(err.to_string())
    }
}

/// The handler a pre-1.1.6 external preview setting was plainly aimed at:
/// QuickLook's pipe or exe, or Seer's pipe or exe, in the preview field
/// first and then the selection-change field. `None` for a generic program,
/// which keeps working as the generic program.
pub(crate) fn infer_handler(external_preview: &str, switch: &str) -> Option<PreviewHandler> {
    let aimed = |text: &str| {
        let text = text.to_ascii_lowercase();
        if text.contains("quicklook.app.pipe") || text.contains("quicklook.exe") {
            Some(PreviewHandler::QuickLook)
        } else if text.contains("seer.ipc") || text.contains("seer.exe") {
            Some(PreviewHandler::Seer)
        } else {
            None
        }
    };
    aimed(external_preview).or_else(|| aimed(switch))
}

// ─── QuickLook ───────────────────────────────────────────────────────────────

/// What QuickLook is sent for a preview: its pipe, then the line it reads
/// (`external.rs`). The same form the old `space_quicklook` switch was
/// converted to (`legacy_tools.rs`).
pub(crate) const QUICKLOOK_PIPE: &str =
    r"pipe:\\.\pipe\QuickLook.App.Pipe.{sid} QuickLook.App.PipeMessages.Toggle|{file}";
/// QuickLook's selection-change message, for the same pipe.
pub(crate) const QUICKLOOK_SWITCH: &str = "QuickLook.App.PipeMessages.Switch|{file}";

/// The external preview setting that hands Space to QuickLook: the pipe,
/// then QuickLook's exe as the fallback that starts it when it isn't
/// running. Without the exe the pipe stands alone.
pub(crate) fn quicklook_setting(exe: Option<&Path>) -> String {
    match exe {
        Some(exe) => format!(
            "{QUICKLOOK_PIPE} || {}",
            crate::external::command_line(exe, "{file}")
        ),
        None => QUICKLOOK_PIPE.to_owned(),
    }
}

/// QuickLook's pipe for this user, when their SID can be read.
fn quicklook_pipe_name() -> Option<String> {
    crate::platform::sys::current_user_sid()
        .map(|sid| format!(r"\\.\pipe\QuickLook.App.Pipe.{sid}"))
}

fn quicklook_program() -> Result<crate::external::Preview, PreviewError> {
    let setting = quicklook_setting(find_exe(PreviewHandler::QuickLook).as_deref());
    crate::external::Preview::parse(&setting)
        .ok_or_else(|| PreviewError::Failed("the QuickLook hand-off is empty".into()))?
        .map_err(|err| PreviewError::Failed(err.to_string()))
}

fn quicklook_toggle(shell: &dyn Shell, item: &Path) -> Result<PreviewOutcome, PreviewError> {
    // Pipe first, exe fallback: `external::Preview::open`. A missing pipe
    // with no exe anywhere is QuickLook not installed, said as such.
    match quicklook_program()?.open(shell, item) {
        Ok(()) => Ok(PreviewOutcome::Toggled),
        Err(err) if is_not_found(&err) => Err(PreviewError::NotInstalled("QuickLook")),
        Err(err) => Err(err.into()),
    }
}

fn quicklook_close(shell: &dyn Shell, item: &Path) -> Result<(), PreviewError> {
    // Toggle on the item it shows closes it. Written straight to the pipe:
    // closing must never start QuickLook, and a missing pipe means it is
    // already closed.
    let Some(pipe) = quicklook_pipe_name() else {
        return Ok(());
    };
    let Some(path) = item.to_str() else {
        return Ok(());
    };
    match shell.write_pipe(
        &pipe,
        &format!("QuickLook.App.PipeMessages.Toggle|{path}\r\n"),
    ) {
        Ok(()) => Ok(()),
        Err(err) if is_not_found(&err) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn quicklook_switch(shell: &dyn Shell, item: &Path) -> Result<(), PreviewError> {
    // Never starts QuickLook: a missing pipe means its preview is gone.
    match quicklook_program()?.switch(shell, QUICKLOOK_SWITCH, item) {
        Ok(()) => Ok(()),
        Err(err) if is_not_found(&err) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn is_not_found(err: &ShellError) -> bool {
    matches!(err, ShellError::Io(err) if err.kind() == std::io::ErrorKind::NotFound)
}

// ─── Seer ────────────────────────────────────────────────────────────────────

/// JSON-RPC ids, one per request on its own connection.
static SEER_ID: AtomicU64 = AtomicU64::new(1);

/// One Seer JSON-RPC call: the result object, or the error it answered with.
/// `launch`: start Seer first when its pipe isn't there (Space opening a
/// preview only — never on a selection change or a close).
fn seer_call(
    shell: &dyn Shell,
    method: &'static str,
    params: serde_json::Value,
    launch: bool,
) -> Result<serde_json::Value, PreviewError> {
    // Probe first, as the SDK says: an older Seer without the method answers
    // -32601, and the licence/active gates are only on the preview methods,
    // so getInfo tells "too old" apart from "licence expired".
    let info = seer_rpc(shell, "seer.getInfo", serde_json::json!({}), launch)?;
    let offered = info
        .get("methods")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|methods| methods.iter().any(|m| m.as_str() == Some(method)));
    if !offered {
        return Err(PreviewError::UnsupportedVersion(method));
    }
    seer_rpc(shell, method, params, false)
}

/// One raw Seer JSON-RPC request/reply over [`Shell::seer_rpc`].
fn seer_rpc(
    shell: &dyn Shell,
    method: &str,
    params: serde_json::Value,
    launch: bool,
) -> Result<serde_json::Value, PreviewError> {
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": SEER_ID.fetch_add(1, Ordering::Relaxed),
        "method": method,
        "params": params,
    })
    .to_string();
    let reply = match shell.seer_rpc(&request) {
        Ok(reply) => reply,
        Err(err) if launch && is_not_found(&err) => {
            // Not running: start it, then wait for its pipe. Only a connect
            // that found no pipe is retried, so a request is never sent twice.
            let Some(exe) = find_exe(PreviewHandler::Seer) else {
                return Err(PreviewError::NotInstalled("Seer"));
            };
            shell
                .run_program(&exe, &OsString::new())
                .map_err(|err| PreviewError::DidNotStart("Seer", err.to_string()))?;
            let mut last = err;
            let mut reply = None;
            for _ in 0..30 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                match shell.seer_rpc(&request) {
                    Ok(got) => {
                        reply = Some(got);
                        break;
                    }
                    Err(err) if is_not_found(&err) => last = err,
                    Err(err) => return Err(err.into()),
                }
            }
            match reply {
                Some(reply) => reply,
                None => {
                    return Err(PreviewError::DidNotStart(
                        "Seer",
                        format!(
                            "its IPC pipe didn't come up ({last}); update Seer or turn its \
                             named-pipe IPC on in its settings"
                        ),
                    ));
                }
            }
        }
        Err(err) if is_not_found(&err) => {
            return Err(if find_exe(PreviewHandler::Seer).is_some() {
                PreviewError::Failed("Seer isn't running".into())
            } else {
                PreviewError::NotInstalled("Seer")
            });
        }
        Err(err) => return Err(err.into()),
    };
    let value: serde_json::Value = serde_json::from_str(&reply)
        .map_err(|err| PreviewError::Failed(format!("Seer's reply can't be read: {err}")))?;
    if let Some(error) = value.get("error") {
        let code = error
            .get("code")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        let message = error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        return Err(match code {
            -32009 => PreviewError::LicenceExpired,
            -32001 => PreviewError::NotActive,
            -32003 => PreviewError::Pinned,
            -32601 => PreviewError::UnsupportedVersion("seer.preview.open"),
            _ => PreviewError::Rpc { code, message },
        });
    }
    Ok(value
        .get("result")
        .cloned()
        .unwrap_or(serde_json::Value::Object(serde_json::Map::new())))
}

fn seer_path(item: &Path) -> Result<String, PreviewError> {
    item.to_str().map(str::to_owned).ok_or_else(|| {
        PreviewError::Failed(format!("the path isn't valid Unicode: {}", item.display()))
    })
}

fn seer_toggle(shell: &dyn Shell, item: &Path) -> Result<PreviewOutcome, PreviewError> {
    let result = seer_call(
        shell,
        "seer.preview.open",
        serde_json::json!({
            "path": seer_path(item)?,
            "mode": "main",
            "ifAlreadyOpen": "toggle",
        }),
        true,
    )?;
    // `{closed: true}` when the toggle closed it; `{sessionId}` when it opened.
    Ok(
        if result
            .get("closed")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            PreviewOutcome::Closed
        } else {
            PreviewOutcome::Opened
        },
    )
}

fn seer_switch(shell: &dyn Shell, item: &Path) -> Result<(), PreviewError> {
    // Only follow the selection while Seer's preview is actually up: a
    // selection move must not reopen one the user closed in Seer itself.
    let state = match seer_call(shell, "seer.preview.getState", serde_json::json!({}), false) {
        Ok(state) => state,
        // No main session: nothing is open to follow with.
        Err(PreviewError::Rpc { code: -32002, .. }) => return Ok(()),
        Err(err) => return Err(err),
    };
    if !state
        .get("visible")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(());
    }
    seer_call(
        shell,
        "seer.preview.open",
        serde_json::json!({
            "path": seer_path(item)?,
            "mode": "main",
            "ifAlreadyOpen": "noop",
        }),
        false,
    )?;
    Ok(())
}

fn seer_close(shell: &dyn Shell) -> Result<(), PreviewError> {
    match seer_call(shell, "seer.preview.close", serde_json::json!({}), false) {
        Ok(_) => Ok(()),
        // Already closed (in Seer itself, or it restarted): closed is closed.
        // Not running / not installed / too old to ask: likewise nothing of
        // NAVIX's to close, and Esc must not turn into an error.
        Err(PreviewError::Rpc { code: -32002, .. })
        | Err(PreviewError::Failed(_))
        | Err(PreviewError::NotInstalled(_))
        | Err(PreviewError::UnsupportedVersion(_)) => Ok(()),
        Err(err) => Err(err),
    }
}

// ─── The hand-offs ───────────────────────────────────────────────────────────

/// Space on `item` with an external `handler`: opens its preview, or closes
/// the one it shows. Background thread. [`PreviewHandler::Builtin`] is the
/// caller's own Quick Look and is never handed here.
pub(crate) fn toggle(
    handler: PreviewHandler,
    shell: &dyn Shell,
    item: &Path,
) -> Result<PreviewOutcome, PreviewError> {
    match handler {
        PreviewHandler::QuickLook => quicklook_toggle(shell, item),
        PreviewHandler::Seer => seer_toggle(shell, item),
        PreviewHandler::Builtin => Err(PreviewError::Failed(
            "the built-in preview is not an external handler".into(),
        )),
    }
}

/// Esc (or Space again) with `handler`'s preview believed open on `item`:
/// closes it, starting nothing. Background thread.
pub(crate) fn close(
    handler: PreviewHandler,
    shell: &dyn Shell,
    item: &Path,
) -> Result<(), PreviewError> {
    match handler {
        PreviewHandler::QuickLook => quicklook_close(shell, item),
        PreviewHandler::Seer => seer_close(shell),
        PreviewHandler::Builtin => Ok(()),
    }
}

/// The selection moved to `item` while `handler`'s preview is believed open:
/// show `item` instead, starting nothing and reopening nothing the user
/// closed in the program itself. Background thread.
pub(crate) fn switch(
    handler: PreviewHandler,
    shell: &dyn Shell,
    item: &Path,
) -> Result<(), PreviewError> {
    match handler {
        PreviewHandler::QuickLook => quicklook_switch(shell, item),
        PreviewHandler::Seer => seer_switch(shell, item),
        PreviewHandler::Builtin => Ok(()),
    }
}

// ─── Detection ───────────────────────────────────────────────────────────────

/// Where `handler`'s exe is, when it can be found: its install folders, its
/// uninstall entry and App Paths (registry, read only), and its shortcuts
/// (QuickLook). Background thread; `None` off Windows.
pub(crate) fn find_exe(handler: PreviewHandler) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        win::find_exe(handler)
    }
    #[cfg(not(windows))]
    {
        let _ = handler;
        None
    }
}

/// What is installed and running of `handler`, for Settings. Touches the
/// disk, the registry, the process list and (Seer, while it runs) its IPC
/// pipe: background thread, on demand only.
pub(crate) fn status(handler: PreviewHandler) -> PreviewHandlerStatus {
    #[cfg(windows)]
    {
        win::status(handler)
    }
    #[cfg(not(windows))]
    {
        let (installed, running, detail) = match handler {
            PreviewHandler::Builtin => (true, true, "Built into NAVIX.".to_owned()),
            _ => (
                false,
                false,
                format!("{} is a Windows program.", handler.title()),
            ),
        };
        PreviewHandlerStatus {
            handler,
            installed,
            running,
            exe: None,
            version: None,
            licensed: None,
            active: None,
            detail,
        }
    }
}

/// Every handler's [`status`], in Settings order. Background thread.
pub(crate) fn statuses() -> [PreviewHandlerStatus; 3] {
    PreviewHandler::ALL.map(status)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsString;

    use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    pub(super) fn find_exe(handler: PreviewHandler) -> Option<PathBuf> {
        match handler {
            PreviewHandler::Builtin => None,
            // Its install folders, uninstall entry and shortcuts.
            PreviewHandler::QuickLook => {
                crate::legacy_tools::find_quicklook().or_else(|| app_paths("QuickLook.exe"))
            }
            PreviewHandler::Seer => seer_candidates(|name| std::env::var_os(name))
                .into_iter()
                .find(|exe| exe.is_file())
                .or_else(|| uninstall_exe("Seer", "Seer.exe"))
                .or_else(|| app_paths("Seer.exe")),
        }
    }

    /// Where an installed Seer would be, from environment variables, most
    /// likely first: per-user and per-machine installs, then Scoop.
    fn seer_candidates(env: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
        let exe = |dir: PathBuf| dir.join("Seer.exe");
        let mut out: Vec<PathBuf> = Vec::new();
        let mut push = |path: PathBuf| {
            if !out.contains(&path) {
                out.push(path);
            }
        };
        if let Some(local) = env("LOCALAPPDATA") {
            push(exe(PathBuf::from(&local).join("Programs").join("Seer")));
            push(exe(PathBuf::from(local).join("Seer")));
        }
        for var in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(dir) = env(var) {
                push(exe(PathBuf::from(dir).join("Seer")));
            }
        }
        let scoop = env("SCOOP")
            .map(PathBuf::from)
            .or_else(|| env("USERPROFILE").map(|home| PathBuf::from(home).join("scoop")));
        if let Some(scoop) = scoop {
            push(exe(scoop.join("apps").join("seer").join("current")));
        }
        out
    }

    /// `exe` through a program's uninstall entry (`InstallLocation`, then
    /// `DisplayIcon`), per user then per machine, 64-bit then WOW6432.
    fn uninstall_exe(key_name: &str, exe: &str) -> Option<PathBuf> {
        let keys = [
            format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{key_name}"),
            format!(r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\{key_name}"),
        ];
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            for key in &keys {
                if let Some(dir) = reg_string(root, key, "InstallLocation") {
                    let dir = PathBuf::from(dir.trim().trim_matches('"'));
                    let found = if dir
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                    {
                        dir
                    } else {
                        dir.join(exe)
                    };
                    if found.is_file() {
                        return Some(found);
                    }
                }
                if let Some(icon) = reg_string(root, key, "DisplayIcon") {
                    // `"C:\...\Seer.exe",0`
                    let icon = icon.trim().trim_matches('"');
                    let icon = match icon.rsplit_once(',') {
                        Some((path, index))
                            if index
                                .trim()
                                .trim_start_matches('-')
                                .bytes()
                                .all(|b| b.is_ascii_digit()) =>
                        {
                            path.trim().trim_matches('"')
                        }
                        _ => icon,
                    };
                    let found = PathBuf::from(icon);
                    if found
                        .file_name()
                        .is_some_and(|name| name.eq_ignore_ascii_case(exe))
                        && found.is_file()
                    {
                        return Some(found);
                    }
                }
            }
        }
        None
    }

    /// `exe` through `App Paths`, per user then per machine.
    fn app_paths(exe: &str) -> Option<PathBuf> {
        let key = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe}");
        [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
            .into_iter()
            .filter_map(|root| reg_string(root, &key, ""))
            .map(|path| PathBuf::from(path.trim().trim_matches('"')))
            .find(|path| path.is_file())
    }

    fn reg_string(root: HKEY, key: &str, value: &str) -> Option<String> {
        crate::platform::windows::read_reg_string(root, key, value)
            .filter(|text| !text.trim().is_empty())
    }

    pub(super) fn status(handler: PreviewHandler) -> PreviewHandlerStatus {
        use arke_platform::windows::{external_pipe, process};
        if handler == PreviewHandler::Builtin {
            return PreviewHandlerStatus {
                handler,
                installed: true,
                running: true,
                exe: None,
                version: None,
                licensed: None,
                active: None,
                detail: "Built into NAVIX; nothing to install.".to_owned(),
            };
        }
        let exe = find_exe(handler);
        let (process_name, pipe) = match handler {
            PreviewHandler::QuickLook => ("QuickLook.exe", quicklook_pipe_name()),
            PreviewHandler::Seer => ("Seer.exe", external_pipe::seer_pipe_name()),
            PreviewHandler::Builtin => unreachable!("returned above"),
        };
        let running = process::process_named_running(process_name)
            || pipe.as_deref().is_some_and(external_pipe::pipe_exists);
        // Running from somewhere detection didn't look still counts as
        // installed: Space can use it.
        let installed = exe.is_some() || running;
        let mut version = None;
        let mut licensed = None;
        let mut active = None;
        if handler == PreviewHandler::Seer && running {
            // Gate-exempt, so these answer even with the licence expired:
            // Settings can say so before Space finds out.
            let ask = |method: &str| -> Option<serde_json::Value> {
                let request = serde_json::json!({
                    "jsonrpc": "2.0", "id": 1, "method": method, "params": {},
                })
                .to_string();
                let reply = external_pipe::seer_rpc(&request, external_pipe::BUSY_WAIT).ok()?;
                serde_json::from_str::<serde_json::Value>(&reply)
                    .ok()?
                    .get("result")
                    .cloned()
            };
            if let Some(info) = ask("seer.getInfo") {
                version = info
                    .get("appVersion")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                licensed = info.get("licensed").and_then(serde_json::Value::as_bool);
            }
            if let Some(state) = ask("seer.app.getState") {
                active = state.get("active").and_then(serde_json::Value::as_bool);
                licensed =
                    licensed.or_else(|| state.get("licensed").and_then(serde_json::Value::as_bool));
            }
        }
        let mut detail = match (installed, running) {
            (_, true) => "Installed · running".to_owned(),
            (true, false) => "Installed · not running (Space starts it)".to_owned(),
            (false, false) => "Not installed".to_owned(),
        };
        if let Some(version) = &version {
            detail.push_str(&format!(" · version {version}"));
        }
        if licensed == Some(false) {
            detail.push_str(" · licence not active (trial or expired)");
        }
        if active == Some(false) {
            detail.push_str(" · preview service paused");
        }
        PreviewHandlerStatus {
            handler,
            installed,
            running,
            exe,
            version,
            licensed,
            active,
            detail,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn seer_is_looked_for_in_its_install_folders_and_scoop() {
            let env = |name: &str| {
                Some(OsString::from(match name {
                    "LOCALAPPDATA" => r"C:\Users\u\AppData\Local",
                    "ProgramW6432" | "ProgramFiles" => r"C:\Program Files",
                    "ProgramFiles(x86)" => r"C:\Program Files (x86)",
                    "USERPROFILE" => r"C:\Users\u",
                    _ => return None,
                }))
            };
            assert_eq!(
                seer_candidates(env),
                [
                    PathBuf::from(r"C:\Users\u\AppData\Local\Programs\Seer\Seer.exe"),
                    PathBuf::from(r"C:\Users\u\AppData\Local\Seer\Seer.exe"),
                    PathBuf::from(r"C:\Program Files\Seer\Seer.exe"),
                    PathBuf::from(r"C:\Program Files (x86)\Seer\Seer.exe"),
                    PathBuf::from(r"C:\Users\u\scoop\apps\seer\current\Seer.exe"),
                ]
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handler_ids_round_trip_through_settings_json() {
        for handler in PreviewHandler::ALL {
            assert_eq!(PreviewHandler::from_id(handler.id()), Some(handler));
            let json = serde_json::to_string(&handler).unwrap();
            assert_eq!(json, format!("\"{}\"", handler.id()));
            assert_eq!(
                serde_json::from_str::<PreviewHandler>(&json).unwrap(),
                handler
            );
        }
        assert_eq!(PreviewHandler::default(), PreviewHandler::Builtin);
        assert!(PreviewHandler::QuickLook.download_url().is_some());
        assert_eq!(PreviewHandler::Seer.download_url(), Some(SEER_DOWNLOAD_URL));
    }

    #[test]
    fn an_old_preview_setting_names_its_handler() {
        // The pipe form the old QuickLook switch and the 1.1.6 example fill.
        assert_eq!(
            infer_handler(QUICKLOOK_PIPE, QUICKLOOK_SWITCH),
            Some(PreviewHandler::QuickLook)
        );
        assert_eq!(
            infer_handler(r#""C:\Program Files\QuickLook\QuickLook.exe" {file}"#, ""),
            Some(PreviewHandler::QuickLook)
        );
        assert_eq!(
            infer_handler(r#""C:\Program Files\Seer\Seer.exe" {file}"#, ""),
            Some(PreviewHandler::Seer)
        );
        assert_eq!(
            infer_handler(r"pipe:\\.\pipe\Seer.IPC.v2.1 {}", ""),
            Some(PreviewHandler::Seer)
        );
        // A generic program stays generic; nothing set stays nothing.
        assert_eq!(infer_handler(r"C:\Tools\viewer.exe {file}", ""), None);
        assert_eq!(infer_handler("", ""), None);
        // The preview field wins over the switch field.
        assert_eq!(
            infer_handler(r"C:\Seer\Seer.exe {file}", QUICKLOOK_SWITCH),
            Some(PreviewHandler::Seer)
        );
    }

    #[test]
    fn seer_gate_errors_say_what_to_fix() {
        assert!(
            PreviewError::LicenceExpired
                .user_message()
                .unwrap()
                .contains("licence has expired")
        );
        assert!(
            PreviewError::NotActive
                .user_message()
                .unwrap()
                .contains("paused")
        );
        assert!(
            PreviewError::NotInstalled("Seer")
                .user_message()
                .unwrap()
                .contains("isn't installed")
        );
        // A plain transport failure is log-only, as the generic program's was.
        assert!(PreviewError::Failed("pipe".into()).user_message().is_none());
    }
}
