// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! NAVIX's mark (blue folder + compass) and the user's app-icon choice:
//! built-in variants of that mark or their own .ico/.png. Applying writes
//! `%APPDATA%\Arke\navix-app-icon.ico` and, on Windows, sets it on NAVIX
//! windows (taskbar/Alt-Tab), tray and NAVIX shortcuts. The .exe file's
//! embedded icon cannot change without reinstalling (stated in Settings).
use crate::theme;
use gpui::{AnyElement, Image, ImageFormat, IntoElement, ParentElement, Styled, div, img};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

pub(crate) const VARIANTS: &[(&str, &str, &[u8])] = &[
    (
        "default",
        "NAVIX (default)",
        include_bytes!("../assets/brand/navix-variant-default.png"),
    ),
    (
        "teal",
        "NAVIX Teal",
        include_bytes!("../assets/brand/navix-variant-teal.png"),
    ),
    (
        "purple",
        "NAVIX Purple",
        include_bytes!("../assets/brand/navix-variant-purple.png"),
    ),
    (
        "mono",
        "NAVIX Mono",
        include_bytes!("../assets/brand/navix-variant-mono.png"),
    ),
];
static CHOICE: RwLock<String> = RwLock::new(String::new());
fn png(bytes: &[u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()))
}
fn current_image() -> Arc<Image> {
    let choice = CHOICE.read().map(|c| c.clone()).unwrap_or_default();
    if let Some((_, _, bytes)) = VARIANTS.iter().find(|(id, _, _)| *id == choice) {
        return png(bytes);
    }
    if !choice.is_empty()
        && let Ok(bytes) = std::fs::read(&choice)
    {
        let format = if choice.to_lowercase().ends_with(".ico") {
            ImageFormat::Ico
        } else {
            ImageFormat::Png
        };
        return Arc::new(Image::from_bytes(format, bytes));
    }
    png(VARIANTS[0].2)
}
pub(crate) fn sidebar_mark() -> impl IntoElement {
    div()
        .flex_none()
        .ml(theme::s_4())
        .mr(theme::s_8())
        .child(img(current_image()).size(theme::icon()))
}

/// The NAVIX mark in a drawn window, `size` wide (the welcome page's pictures).
pub(crate) fn drawn_mark(size: gpui::Pixels) -> impl IntoElement {
    img(current_image()).size(size).flex_none()
}

/// About page mark, shown next to the app name and version. 62 px: the drawing sits within its
/// canvas with more room around it since it was centered for the taskbar (#1012), and at 56 px it
/// looked smaller than before; 62 gives it the area it had (its box 88×73 of 96 against 93×84).
pub(crate) fn about_mark() -> AnyElement {
    img(current_image())
        .size(crate::theme::scaled_px(62.))
        .flex_none()
        .into_any_element()
}
pub(crate) fn applied_icon_path() -> Option<PathBuf> {
    crate::paths::roaming_file("navix-app-icon.ico")
}
fn ico_from_png(png_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(22 + png_bytes.len());
    out.extend_from_slice(&[0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 32, 0]);
    out.extend_from_slice(&(png_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes());
    out.extend_from_slice(png_bytes);
    out
}
pub(crate) fn apply_app_icon(choice: &str) -> Option<PathBuf> {
    if let Ok(mut slot) = CHOICE.write() {
        *slot = choice.to_owned();
    }
    let ico_bytes: Vec<u8> =
        if let Some((_, _, bytes)) = VARIANTS.iter().find(|(id, _, _)| *id == choice) {
            ico_from_png(bytes)
        } else if choice.is_empty() {
            ico_from_png(VARIANTS[0].2)
        } else {
            let bytes = std::fs::read(choice).ok()?;
            if choice.to_lowercase().ends_with(".ico") {
                bytes
            } else {
                ico_from_png(&bytes)
            }
        };
    let path = applied_icon_path()?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(&path, ico_bytes).ok()?;
    #[cfg(windows)]
    windows_apply(&path);
    Some(path)
}
#[cfg(windows)]
fn windows_apply(icon: &std::path::Path) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_LOADFROMFILE,
        LoadImageW, SendMessageW, WM_SETICON,
    };
    use windows::core::PCWSTR;
    let wide: Vec<u16> = icon
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain([0])
        .collect();
    let big = unsafe {
        LoadImageW(
            None,
            PCWSTR(wide.as_ptr()),
            IMAGE_ICON,
            32,
            32,
            LR_LOADFROMFILE,
        )
    };
    let small = unsafe {
        LoadImageW(
            None,
            PCWSTR(wide.as_ptr()),
            IMAGE_ICON,
            16,
            16,
            LR_LOADFROMFILE,
        )
    };
    let (Ok(big), Ok(small)) = (big, small) else {
        return;
    };
    unsafe extern "system" fn visit(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == unsafe { GetCurrentProcessId() } {
            let (big, small) = unsafe { *(lparam.0 as *const (isize, isize)) };
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_BIG as usize)),
                    Some(LPARAM(big)),
                );
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(ICON_SMALL as usize)),
                    Some(LPARAM(small)),
                );
            }
        }
        true.into()
    }
    let pair = (big.0 as isize, small.0 as isize);
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&pair as *const _ as isize)) };
    crate::platform::tray::set_icon_file(icon);
    update_shortcut_icons(icon);
}
#[cfg(windows)]
fn update_shortcut_icons(icon: &std::path::Path) {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        IPersistFile, STGM_READWRITE,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{Interface as _, PCWSTR};
    let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) else {
        return;
    };
    let mut candidates = vec![
        home.join("Desktop").join("NAVIX.lnk"),
        home.join("OneDrive").join("Desktop").join("NAVIX.lnk"),
    ];
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        candidates.push(appdata.join(r"Microsoft\Windows\Start Menu\Programs\NAVIX.lnk"));
        candidates.push(appdata.join(r"Microsoft\Windows\Start Menu\Programs\NAVIX\NAVIX.lnk"));
        candidates.push(
            appdata.join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar\NAVIX.lnk"),
        );
    }
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let icon_wide: Vec<u16> = icon
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain([0])
        .collect();
    for link_path in candidates {
        if !link_path.exists() {
            continue;
        }
        let Ok(link) =
            (unsafe { CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) })
        else {
            continue;
        };
        let Ok(file) = link.cast::<IPersistFile>() else {
            continue;
        };
        let wide: Vec<u16> = link_path
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain([0])
            .collect();
        unsafe {
            if file.Load(PCWSTR(wide.as_ptr()), STGM_READWRITE).is_ok()
                && link.SetIconLocation(PCWSTR(icon_wide.as_ptr()), 0).is_ok()
            {
                let _ = file.Save(PCWSTR(wide.as_ptr()), true);
            }
        }
    }
}
