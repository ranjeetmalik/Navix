//! NAVIX productivity data: saved searches, folder templates, clipboard
//! file history, tab groups and macros. Stored in settings (small, local);
//! nothing here scans or watches anything — lists are read when the user
//! opens them and file work runs only on the user's pick.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A saved search / smart filter: a query with operators, run on open in
/// the current folder (and subfolders when `subfolders`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SavedSearch {
    pub(crate) name: String,
    pub(crate) query: String,
    pub(crate) subfolders: bool,
    /// The collection (Feature 6) this search belongs to, by name; empty is
    /// ungrouped. Files from before collections load ungrouped.
    pub(crate) collection: String,
}

/// A named collection of saved searches, shown in the sidebar as live
/// folders: clicking a search runs it in the active pane, nothing is stored
/// but the query.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SearchCollection {
    pub(crate) name: String,
    pub(crate) collapsed: bool,
}

/// Built-in smart filters, always offered above the user's own.
pub(crate) fn builtin_searches() -> Vec<SavedSearch> {
    let mk = |name: &str, query: &str| SavedSearch {
        name: name.into(),
        query: query.into(),
        subfolders: true,
        collection: "Built-in".into(),
    };
    vec![
        mk(
            "PDFs modified this week, over 10 MB",
            "ext:pdf size:>10mb date:week",
        ),
        mk("Large files over 100 MB", "size:>100mb"),
        mk("Images modified this month", "type:image date:month"),
        mk("Documents modified this week", "type:document date:week"),
        mk("Videos over 500 MB", "type:video size:>500mb"),
    ]
}

/// A folder template: relative folder paths created in one click.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct FolderTemplate {
    pub(crate) name: String,
    /// Relative paths like `src`, `docs/contracts` (never absolute, no `..`).
    pub(crate) folders: Vec<String>,
}

/// Built-in templates, always offered above the user's own.
pub(crate) fn builtin_templates() -> Vec<FolderTemplate> {
    let mk = |name: &str, folders: &[&str]| FolderTemplate {
        name: name.into(),
        folders: folders.iter().map(|f| f.to_string()).collect(),
    };
    vec![
        mk("Project", &["src", "docs", "tests", "assets"]),
        mk(
            "Client job",
            &[
                "01-brief",
                "02-documents",
                "03-drawings",
                "04-photos",
                "05-bills",
                "06-delivery",
            ],
        ),
        mk(
            "Tender",
            &[
                "01-tender-documents",
                "02-corrigenda",
                "03-pre-bid",
                "04-boq",
                "05-eligibility",
                "06-submission",
            ],
        ),
        mk(
            "Photos by month",
            &[
                "01-Jan", "02-Feb", "03-Mar", "04-Apr", "05-May", "06-Jun", "07-Jul", "08-Aug",
                "09-Sep", "10-Oct", "11-Nov", "12-Dec",
            ],
        ),
    ]
}

/// Whether a template folder path is safe to create under a chosen folder.
pub(crate) fn safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with(['\\', '/'])
        && !path.contains(':')
        && path
            .split(['\\', '/'])
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Creates a template's folders under `base` (user click only). Returns
/// (created, already there). Existing folders are left untouched.
pub(crate) fn apply_template(base: &std::path::Path, template: &FolderTemplate) -> (usize, usize) {
    let (mut created, mut existing) = (0, 0);
    for folder in template.folders.iter().take(200) {
        if !safe_relative(folder) {
            continue;
        }
        let dest = base.join(folder.replace('/', "\\"));
        if dest.is_dir() {
            existing += 1;
        } else if std::fs::create_dir_all(&dest).is_ok() {
            created += 1;
        }
    }
    (created, existing)
}

/// The subfolder structure of `base` as a template (user click only):
/// depth at most 3, at most 200 folders, at most 2000 entries looked at,
/// so a huge tree cannot stall the click.
pub(crate) fn capture_template(base: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut looked = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(base.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if depth >= 3 || out.len() >= 200 || looked >= 2000 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut subs: Vec<PathBuf> = Vec::new();
        for entry in entries.flatten() {
            looked += 1;
            if looked >= 2000 {
                break;
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                subs.push(entry.path());
            }
        }
        subs.sort();
        for sub in subs {
            if out.len() >= 200 {
                break;
            }
            if let Ok(rel) = sub.strip_prefix(base) {
                out.push(rel.display().to_string());
            }
            stack.push((sub, depth + 1));
        }
    }
    out.sort();
    out
}

/// A Markdown link for a file/folder path: `[name](<path>)`.
pub(crate) fn markdown_link(path: &std::path::Path) -> String {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    format!("[{}](<{}>)", name.replace(['[', ']'], ""), path.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_paths_must_stay_relative() {
        assert!(safe_relative("docs/contracts"));
        assert!(safe_relative(r"docs\contracts"));
        assert!(!safe_relative("../outside"));
        assert!(!safe_relative(r"C:\Windows"));
        assert!(!safe_relative("/etc"));
        assert!(!safe_relative(""));
    }

    #[test]
    fn markdown_link_names_the_file() {
        assert_eq!(
            markdown_link(std::path::Path::new(r"C:\Work\report [final].pdf")),
            r"[report final.pdf](<C:\Work\report [final].pdf>)"
        );
    }
}

/// One copied/cut file set, for clipboard file history.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ClipboardSet {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) cut: bool,
}

/// Most clipboard sets remembered.
pub(crate) const CLIPBOARD_MAX: usize = 20;

/// Records a copied/cut set at the front of the history (settings).
pub(crate) fn record_clipboard(paths: &[PathBuf], cut: bool, cx: &mut gpui::App) {
    if paths.is_empty()
        || !crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .feature("clipboard_history")
    {
        return;
    }
    let set = ClipboardSet {
        paths: paths.to_vec(),
        cut,
    };
    crate::settings::SettingsStore::global(cx).update(cx, |store, cx| {
        store.update(
            |s| {
                s.navix_clipboard_history.retain(|x| *x != set);
                s.navix_clipboard_history.insert(0, set.clone());
                s.navix_clipboard_history.truncate(CLIPBOARD_MAX);
            },
            cx,
        );
    });
}

/// A running LAN share: stop it with [`LanShare::stop`]. The server thread
/// exists only while sharing (started on the user's click, LAN address
/// only, token in the URL).
pub(crate) struct LanShare {
    pub(crate) url: String,
    pub(crate) label: String,
    /// Unix seconds when the share expires (Feature 17), if set.
    pub(crate) expires_at: Option<u64>,
    /// Whether a password guards the share (Feature 17).
    pub(crate) password_set: bool,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    addr: std::net::SocketAddr,
}

impl LanShare {
    /// Whether the expiry has passed (the server already refuses).
    pub(crate) fn expired(&self) -> bool {
        self.expires_at.is_some_and(|at| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
                >= at
        })
    }
}

impl LanShare {
    pub(crate) fn stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        // Wake the accept loop so it sees the flag and exits.
        let _ =
            std::net::TcpStream::connect_timeout(&self.addr, std::time::Duration::from_millis(200));
    }
}

/// This machine's LAN address (the interface that would reach the internet;
/// the UDP "connect" sends nothing).
fn lan_ip() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    socket.local_addr().ok().map(|a| a.ip())
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Starts sharing `paths` (files; a folder shares its top-level files) on
/// the LAN, optionally expiring after `expiry_minutes` (0 = until
/// stopped) and/or guarded by `password` (HTTP Basic; the phone's
/// browser asks for it, any user name). Returns the share or why not.
pub(crate) fn start_lan_share_with(
    paths: &[PathBuf],
    expiry_minutes: u64,
    password: Option<&str>,
) -> Result<LanShare, String> {
    let mut files: Vec<PathBuf> = Vec::new();
    for path in paths {
        if path.is_dir() {
            if let Ok(entries) = std::fs::read_dir(path) {
                let mut inner: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file())
                    .collect();
                inner.sort();
                files.extend(inner.into_iter().take(200));
            }
        } else if path.is_file() {
            files.push(path.clone());
        }
    }
    if files.is_empty() {
        return Err(
            "Nothing to share: select a file (a folder shares its top-level files).".into(),
        );
    }
    let ip = lan_ip().ok_or("No LAN address found on this PC.")?;
    let listener = std::net::TcpListener::bind((ip, 0))
        .map_err(|e| format!("Could not start the share server: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let token = format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
            ^ u128::from(std::process::id()) << 64
    );
    let url = format!("http://{addr}/s/{token}/");
    let label = if files.len() == 1 {
        files[0].file_name().map_or_else(
            || files[0].display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    } else {
        format!("{} files", files.len())
    };
    let expires_at = (expiry_minutes > 0).then(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            + expiry_minutes * 60
    });
    let password_owned: Option<String> = password
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned);
    let password_set = password_owned.is_some();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_thread = std::sync::Arc::clone(&stop);
    let token_thread = token.clone();
    std::thread::Builder::new()
        .name("navix-lan-share".into())
        .spawn(move || {
            for stream in listener.incoming() {
                if stop_thread.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                let files = files.clone();
                let token = token_thread.clone();
                let password = password_owned.clone();
                std::thread::spawn(move || {
                    serve_share(&mut stream, &files, &token, expires_at, password.as_deref())
                });
            }
        })
        .map_err(|e| format!("Could not start the share server: {e}"))?;
    Ok(LanShare {
        url,
        label,
        expires_at,
        password_set,
        stop,
        addr,
    })
}

fn serve_share(
    stream: &mut std::net::TcpStream,
    files: &[PathBuf],
    token: &str,
    expires_at: Option<u64>,
    password: Option<&str>,
) {
    use std::io::{Read as _, Write as _};
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let mut buf = [0u8; 4096];
    let Ok(n) = stream.read(&mut buf) else { return };
    let request = String::from_utf8_lossy(&buf[..n]);
    let path = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_owned();
    let prefix = format!("/s/{token}");
    let reply = |stream: &mut std::net::TcpStream, status: &str, kind: &str, body: &[u8]| {
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
    };
    // Feature 17: expiry first, then the password (HTTP Basic).
    let presented = request.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("authorization")
            .then(|| arke_core::stage_d::basic_password(value.trim()))
            .flatten()
    });
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    match arke_core::stage_d::share_access(expires_at, password, presented.as_deref(), now) {
        arke_core::stage_d::ShareAccess::Expired => {
            reply(
                stream,
                "410 Gone",
                "text/plain",
                b"This NAVIX share has expired.",
            );
            return;
        }
        arke_core::stage_d::ShareAccess::NeedsPassword => {
            let body = b"Password required.";
            let head = format!(
                "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"NAVIX share\"\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
            return;
        }
        arke_core::stage_d::ShareAccess::Allowed => {}
    }
    if path == prefix || path == format!("{prefix}/") {
        let mut html = String::from(
            "<!doctype html><meta name=viewport content='width=device-width,initial-scale=1'>             <title>NAVIX share</title><h2>NAVIX share</h2><ul>",
        );
        for (ix, file) in files.iter().enumerate() {
            let name = file.file_name().map_or_else(
                || file.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let size = std::fs::metadata(file).map_or(0, |m| m.len());
            html.push_str(&format!(
                "<li><a href='{prefix}/f/{ix}'>{}</a> ({:.1} MB)</li>",
                html_escape(&name),
                size as f64 / 1_048_576.0
            ));
        }
        html.push_str("</ul>");
        reply(
            stream,
            "200 OK",
            "text/html; charset=utf-8",
            html.as_bytes(),
        );
        return;
    }
    if let Some(ix) = path
        .strip_prefix(&format!("{prefix}/f/"))
        .and_then(|s| s.parse::<usize>().ok())
        && let Some(file) = files.get(ix)
        && let Ok(mut opened) = std::fs::File::open(file)
    {
        let name = file
            .file_name()
            .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
        let size = opened.metadata().map_or(0, |m| m.len());
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n             Content-Disposition: attachment; filename=\"{}\"\r\n             Content-Length: {size}\r\nConnection: close\r\n\r\n",
            name.replace('"', "")
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = std::io::copy(&mut opened, stream);
        return;
    }
    reply(stream, "404 Not Found", "text/plain", b"Not found");
}

/// The share URL as a QR code PNG (quiet zone included), for the dialog.
pub(crate) fn qr_png(url: &str) -> Option<Vec<u8>> {
    let code = qrcode::QrCode::new(url.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    let scale = 8usize;
    let quiet = 4usize;
    let side = (width + quiet * 2) * scale;
    let mut img = image::GrayImage::from_pixel(side as u32, side as u32, image::Luma([255u8]));
    for y in 0..width {
        for x in 0..width {
            if colors[y * width + x] == qrcode::Color::Dark {
                for dy in 0..scale {
                    for dx in 0..scale {
                        img.put_pixel(
                            ((x + quiet) * scale + dx) as u32,
                            ((y + quiet) * scale + dy) as u32,
                            image::Luma([0u8]),
                        );
                    }
                }
            }
        }
    }
    let mut png = Vec::new();
    image::DynamicImage::ImageLuma8(img)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

/// Opens `folder` in VS Code (`code` on PATH, else the usual install
/// paths). Returns why not, when it cannot.
pub(crate) fn open_in_vscode(folder: &std::path::Path) -> Result<(), String> {
    let mut candidates: Vec<PathBuf> = vec![PathBuf::from("code")];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join(r"Programs\Microsoft VS Code\Code.exe"));
    }
    candidates.push(PathBuf::from(
        r"C:\Program Files\Microsoft VS Code\Code.exe",
    ));
    for candidate in candidates {
        if std::process::Command::new(&candidate)
            .arg(folder)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
    }
    Err("VS Code not found (looked for `code` on PATH and the usual install folders).".into())
}

/// A named tab group: folders opened together as tabs. (Duplicate tab and
/// reopen-closed-tab Ctrl+Shift+T already exist; groups add save/open/close
/// of a whole set.)
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TabGroup {
    pub(crate) name: String,
    pub(crate) folders: Vec<PathBuf>,
}

/// A keyboard macro: recorded steps, replayed in order. A step is a command
/// id from the palette (`move_to_peer`, `copy`, ...) or a NAVIX step
/// (`select_ext:pdf`, `rename_date`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Macro {
    pub(crate) name: String,
    pub(crate) steps: Vec<String>,
}

/// Steps that change files: replaying a macro with any of these asks first.
pub(crate) fn macro_is_destructive(steps: &[String]) -> bool {
    steps.iter().any(|step| {
        matches!(
            step.as_str(),
            "delete"
                | "delete_permanently"
                | "move_to_peer"
                | "paste"
                | "cut"
                | "rename"
                | "rename_date"
                | "new_folder"
                | "undo"
                | "redo"
        )
    })
}

/// Macro recording in progress (steps so far), if any.
static RECORDING: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

pub(crate) fn macro_record_start() {
    if let Ok(mut slot) = RECORDING.lock() {
        *slot = Some(Vec::new());
    }
}

/// Records one step while recording (called for palette commands and NAVIX
/// steps). Macro-management commands themselves are never recorded.
pub(crate) fn macro_record_step(step: &str) {
    if matches!(
        step,
        "macro_record_start" | "macro_record_stop" | "macros" | "delete_macro"
    ) {
        return;
    }
    if let Ok(mut slot) = RECORDING.lock()
        && let Some(steps) = slot.as_mut()
        && steps.len() < 50
    {
        steps.push(step.to_owned());
    }
}

pub(crate) fn macro_recording() -> bool {
    RECORDING.lock().is_ok_and(|slot| slot.is_some())
}

pub(crate) fn macro_record_stop() -> Vec<String> {
    RECORDING
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .unwrap_or_default()
}

/// One basket item: a file/folder collected for one Copy All / Move All.
/// Basket vs Shelf: the Shelf is long-term staging (copies stay, items
/// linger); the Basket is a copy/move queue — collect from many folders,
/// then Copy All / Move All once, and moved items leave the basket.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct BasketItem {
    pub(crate) path: PathBuf,
    pub(crate) is_dir: bool,
    /// File size from metadata at add time (folders: none — no recursive
    /// sizing in the background).
    pub(crate) size: Option<u64>,
}

pub(crate) fn basket_item(path: PathBuf) -> BasketItem {
    let meta = std::fs::metadata(&path).ok();
    BasketItem {
        is_dir: meta.as_ref().is_some_and(|m| m.is_dir()),
        size: meta.filter(|m| m.is_file()).map(|m| m.len()),
        path,
    }
}

pub(crate) fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
