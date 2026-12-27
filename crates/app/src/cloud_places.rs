// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Which cloud folders This PC lists (#93): the ones File Explorer's navigation pane shows.
//! Which cloud folders NAVIX lists, in the sidebar's Cloud section and under This PC.
//!
//! Detection is registration-only and happens where the places are loaded (a background
//! thread, on startup and when the user asks to refresh): no network, no probing a sync
//! client, no scanning, no polling. The sources, merged and de-duplicated by folder in
//! [`merge`], are:
//! - every Cloud Files sync root (`StorageProviderSyncRootManager`), so all OneDrive
//!   accounts (personal and business) and every other registered provider show, even
//!   one that pinned nothing to Explorer's navigation pane;
//! - every folder a provider pinned to the navigation pane (`Desktop\NameSpace` with
//!   `System.IsPinnedToNameSpaceTree`): Dropbox, Google Drive, Box, iCloud and friends
//!   register there whether or not they also register a sync root;
//! - the provider account registrations read in `platform/windows.rs`: OneDrive's
//!   `HKCU\Software\Microsoft\OneDrive\Accounts` (one entry per account, with its
//!   folder and e-mail), Google DriveFS's registry keys and mounted drive, and
//!   Dropbox's `info.json` (personal and business folders);
//! - the well-known local folders (`%USERPROFILE%\Dropbox`, `\Box`, `\iCloudDrive`,
//!   `\Google Drive`, `\My Drive`) when they exist, as a last resort.
//!
//! A sync root inside a pinned folder is shown through that pinned folder once, as
//! before (#93): some providers register one root per synced library (Nutstore), and
//! listing each would flood the section. A root inside no pinned folder is listed as
//! itself, which is the NAVIX difference from upstream: every account is reachable.

use std::path::PathBuf;

use arke_core::path::{key, key_within};

use crate::assets::Icon;

/// A Cloud Files sync root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SyncRoot {
    /// Provider part of the sync root id (`OneDrive` in `OneDrive!S-1-5-...!Personal`).
    pub(crate) provider: String,
    pub(crate) label: String,
    pub(crate) path: PathBuf,
}

/// The sync roots as they were read one by one, each path once. One that couldn't be read costs
/// the list only itself.
pub(crate) fn gather<E: std::fmt::Debug>(
    read: impl IntoIterator<Item = Result<SyncRoot, E>>,
) -> Vec<SyncRoot> {
    let mut out: Vec<SyncRoot> = Vec::new();
    for root in read {
        let root = match root {
            Ok(root) => root,
            Err(e) => {
                log::warn!("a sync root could not be read: {e:?}");
                continue;
            }
        };
        if !out.iter().any(|r| r.path == root.path) {
            out.push(root);
        }
    }
    out
}

/// A folder pinned to the navigation pane: its name there and its target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pinned {
    pub(crate) label: String,
    pub(crate) path: PathBuf,
}

/// One cloud folder from one detection source, before merging.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    /// The provider as its source named it (`OneDrive`, `GoogleDriveFS`, a pinned
    /// label, ...); [`provider_name`] makes the display name of it.
    pub(crate) provider: String,
    /// The folder's own name from the source (`OneDrive - Contoso`, `Dropbox`, ...).
    pub(crate) label: String,
    pub(crate) path: PathBuf,
    /// The account, where the source knows it: an e-mail, an organisation, or
    /// `Personal` / `Business`.
    pub(crate) account: Option<String>,
}

impl Entry {
    pub(crate) fn new(
        provider: impl Into<String>,
        label: impl Into<String>,
        path: PathBuf,
        account: Option<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            label: label.into(),
            path,
            account: account.filter(|a| !a.trim().is_empty()),
        }
    }
}

/// What a sync root is called: its folder's own name (#801), so a folder named `工作專案` synced
/// by Synology Drive isn't shown as "Synology Drive" and OneDrive's "OneDrive - Contoso" stays.
/// The provider's display name stands in for a root whose folder name says nothing: none at all (a
/// drive root), or one without a letter, like Nutstore's `Nutstore\1` (#1228), which Explorer
/// shows as "坚果云".
pub(crate) fn root_label(display_name: &str, folder: String) -> String {
    if folder.is_empty() || (!folder.chars().any(char::is_alphabetic) && !display_name.is_empty()) {
        display_name.to_owned()
    } else {
        folder
    }
}

/// The display name of a provider, from whatever a source called it: a sync root id's
/// provider part (`GoogleDriveFS`), a pinned label (`Google Drive`), or a folder name
/// (`OneDrive - Contoso`). `None` when nothing known matches; the label then stands.
pub(crate) fn provider_name(hint: &str) -> Option<&'static str> {
    let text: String = hint
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    // Order matters: "creativecloud" contains neither "box" nor "icloud" once squashed
    // this way, but "boxsync" must not be read as a plain folder named "box...".
    const KNOWN: &[(&str, &str)] = &[
        ("onedrive", "OneDrive"),
        ("googledrive", "Google Drive"),
        ("drivefs", "Google Drive"),
        ("dropbox", "Dropbox"),
        ("sugarsync", "SugarSync"),
        ("icloud", "iCloud Drive"),
        ("creativecloud", "Creative Cloud"),
        ("synologydrive", "Synology Drive"),
        ("nutstore", "Nutstore"),
        ("protondrive", "Proton Drive"),
        ("pcloud", "pCloud"),
        ("nextcloud", "Nextcloud"),
        ("owncloud", "ownCloud"),
        ("seafile", "Seafile"),
        ("tresorit", "Tresorit"),
        ("megasync", "MEGA"),
        ("mega", "MEGA"),
        ("yandexdisk", "Yandex Disk"),
        ("baidunetdisk", "Baidu Netdisk"),
        ("boxsync", "Box"),
        ("boxdrive", "Box"),
    ];
    if let Some((_, name)) = KNOWN.iter().find(|(needle, _)| text.contains(needle)) {
        return Some(name);
    }
    // Box alone: the whole hint, or its first word ("Box", "Box - Contoso").
    let first = hint
        .split(|c: char| !c.is_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or_default();
    if first.eq_ignore_ascii_case("box") {
        return Some("Box");
    }
    None
}

/// The provider's own icon for a cloud row labelled `label` (the real label,
/// not a user alias): OneDrive's blue cloud, Google Drive's coloured triangle,
/// and so on. The generic cloud only for a provider with no picture here.
/// From the label's text alone; touches neither disk nor network.
pub(crate) fn provider_icon(label: &str) -> Icon {
    match provider_name(label) {
        Some("OneDrive") => Icon::CloudOneDrive,
        Some("Google Drive") => Icon::CloudGoogleDrive,
        Some("Dropbox") => Icon::CloudDropbox,
        Some("Box") => Icon::CloudBox,
        Some("iCloud Drive") => Icon::CloudICloud,
        Some("pCloud") => Icon::CloudPCloud,
        Some("MEGA") => Icon::CloudMega,
        Some("Proton Drive") => Icon::CloudProton,
        Some("Nextcloud") => Icon::CloudNextcloud,
        Some("Creative Cloud") => Icon::CloudCreative,
        _ => Icon::Cloud,
    }
}

/// Providers the Cloud section's "+" picker offers, by [`provider_key`] key
/// and display name. Every one is detected the same way when its client is
/// installed and signed in: a Cloud Files sync root or a navigation-pane pin
/// (OneDrive, Google Drive and Dropbox also have account registrations read
/// directly, and Dropbox/Box/iCloud/Google Drive well-known folders). Adding
/// one that isn't detected yet only records the user's choice; it shows as a
/// "not connected" row until the client registers a folder and places reload.
pub(crate) const SUPPORTED_PROVIDERS: &[(&str, &str)] = &[
    ("onedrive", "OneDrive"),
    ("googledrive", "Google Drive"),
    ("dropbox", "Dropbox"),
    ("sugarsync", "SugarSync"),
    ("box", "Box"),
    ("iclouddrive", "iCloud Drive"),
    ("pcloud", "pCloud"),
    ("mega", "MEGA"),
    ("protondrive", "Proton Drive"),
    ("nextcloud", "Nextcloud"),
    ("owncloud", "ownCloud"),
    ("creativecloud", "Creative Cloud"),
    ("synologydrive", "Synology Drive"),
    ("nutstore", "Nutstore"),
    ("seafile", "Seafile"),
    ("tresorit", "Tresorit"),
    ("yandexdisk", "Yandex Disk"),
    ("baidunetdisk", "Baidu Netdisk"),
];

/// Stable key + display name for a cloud row's provider, for the Settings
/// show/hide toggles: known providers by name, others by the label's first
/// segment (`Synology Drive — work` -> `Synology Drive`).
pub(crate) fn provider_key(label: &str) -> (String, String) {
    let display = provider_name(label).map(str::to_owned).unwrap_or_else(|| {
        label
            .split(['\u{2014}', '-'])
            .next()
            .unwrap_or(label)
            .trim()
            .to_owned()
    });
    let key: String = display
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    (key, display)
}

/// Where a provider sits in the Cloud section: the everyday ones first, in this order,
/// everything else after them by name.
fn provider_rank(provider: &str) -> usize {
    const ORDER: &[&str] = &[
        "OneDrive",
        "Google Drive",
        "Dropbox",
        "Box",
        "iCloud Drive",
        "Creative Cloud",
    ];
    ORDER
        .iter()
        .position(|name| *name == provider)
        .unwrap_or(ORDER.len())
}

/// The label an entry is shown under: provider and account where they are known
/// (`OneDrive — me@example.com`, `Dropbox — Business`), keeping a label that already
/// says it (`OneDrive - Contoso`), and naming the provider before a folder of its own
/// (`Synology Drive — 工作專案`).
fn shown_label(entry: &Entry, provider: &str) -> String {
    let label = entry.label.trim();
    if label.is_empty() {
        return match &entry.account {
            Some(account) => format!("{provider} — {account}"),
            None => provider.to_owned(),
        };
    }
    let lower = label.to_lowercase();
    let provider_lower = provider.to_lowercase();
    if lower.starts_with(&provider_lower) {
        // Already provider-first. Add the account only when the label is the bare
        // provider name, so "OneDrive - Contoso" is not followed by an e-mail too.
        if lower == provider_lower
            && let Some(account) = &entry.account
        {
            return format!("{provider} — {account}");
        }
        return label.to_owned();
    }
    match &entry.account {
        Some(account) if !lower.contains(&account.to_lowercase()) => {
            format!("{provider} — {account}")
        }
        _ if provider != label => format!("{provider} — {label}"),
        _ => label.to_owned(),
    }
}

/// How much an entry says about its folder, for choosing between sources that found
/// the same one: an account beats none, a provider-first label beats a bare folder
/// name, and the longer label wins the rest.
fn richness(entry: &Entry, provider: &str) -> (bool, bool, usize) {
    (
        entry.account.is_some(),
        entry
            .label
            .to_lowercase()
            .starts_with(&provider.to_lowercase()),
        entry.label.len(),
    )
}

/// Whether `path` is a WSL share, which pins itself to the navigation pane as "Linux"
/// but is no cloud folder (it is listed with the drives).
fn is_wsl(path: &std::path::Path) -> bool {
    let text = path.to_string_lossy().to_lowercase();
    text.starts_with(r"\\wsl.localhost\") || text.starts_with(r"\\wsl$\")
}

/// Every cloud folder from every source, as (label, path): de-duplicated by folder
/// (the richest source wins, and an account from any source is kept), a sync root
/// inside a pinned folder shown through that folder, sorted by provider then label.
/// `pinned` is taken apart from `entries` because only a pinned folder swallows the
/// roots inside it; the pinned folders themselves are entries like the rest.
pub(crate) fn merge(entries: Vec<Entry>, pinned: &[Pinned]) -> Vec<(String, PathBuf)> {
    let pinned_keys: Vec<String> = pinned
        .iter()
        .filter(|p| !is_wsl(&p.path))
        .map(|p| key(&p.path))
        .collect();
    let mut kept: Vec<(String, Entry)> = Vec::new();
    for entry in entries {
        if entry.path.as_os_str().is_empty() || is_wsl(&entry.path) {
            continue;
        }
        let path_key = key(&entry.path);
        // Inside a pinned folder (but not that folder itself): shown through it.
        if pinned_keys
            .iter()
            .any(|pin| pin != &path_key && key_within(&path_key, pin))
        {
            continue;
        }
        let provider = provider_name(&entry.provider)
            .or_else(|| provider_name(&entry.label))
            .map_or_else(
                || {
                    if entry.provider.trim().is_empty() {
                        entry.label.trim().to_owned()
                    } else {
                        entry.provider.trim().to_owned()
                    }
                },
                str::to_owned,
            );
        if provider.is_empty() {
            continue;
        }
        match kept.iter_mut().find(|(_, e)| key(&e.path) == path_key) {
            Some((kept_provider, kept_entry)) => {
                if richness(&entry, &provider) > richness(kept_entry, kept_provider) {
                    let account = entry.account.clone().or_else(|| kept_entry.account.clone());
                    *kept_provider = provider;
                    *kept_entry = Entry { account, ..entry };
                } else if kept_entry.account.is_none() {
                    kept_entry.account = entry.account.clone();
                }
            }
            None => kept.push((provider, entry)),
        }
    }
    let mut out: Vec<(String, PathBuf)> = kept
        .iter()
        .map(|(provider, entry)| (shown_label(entry, provider), entry.path.clone()))
        .collect();
    out.sort_by(|a, b| {
        let rank = |label: &str| provider_name(label).map_or(usize::MAX, provider_rank);
        rank(&a.0)
            .cmp(&rank(&b.0))
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
            .then_with(|| a.1.cmp(&b.1))
    });
    out
}

/// The folders in Dropbox's `info.json` (`{"personal": {"path": ...}, "business":
/// {...}}`), as entries labelled by account kind. Anything unreadable in it costs
/// only itself.
pub(crate) fn dropbox_info(text: &str) -> Vec<Entry> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let Some(accounts) = value.as_object() else {
        return Vec::new();
    };
    accounts
        .iter()
        .filter_map(|(kind, account)| {
            let path = account.get("path")?.as_str()?;
            if path.trim().is_empty() {
                return None;
            }
            let mut name = kind.clone();
            if let Some(first) = name.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            Some(Entry::new(
                "Dropbox",
                "Dropbox",
                PathBuf::from(path),
                Some(name),
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(provider: &str, label: &str, path: &str, account: Option<&str>) -> Entry {
        Entry::new(
            provider,
            label,
            PathBuf::from(path),
            account.map(str::to_owned),
        )
    }

    fn pin(label: &str, path: &str) -> Pinned {
        Pinned {
            label: label.into(),
            path: path.into(),
        }
    }

    fn labels(list: &[(String, PathBuf)]) -> Vec<&str> {
        list.iter().map(|(l, _)| l.as_str()).collect()
    }

    #[test]
    fn a_root_is_named_after_its_folder_not_the_provider() {
        assert_eq!(root_label("Synology Drive", "工作專案".into()), "工作專案");
        assert_eq!(
            root_label("OneDrive", "OneDrive - Contoso".into()),
            "OneDrive - Contoso"
        );
        assert_eq!(root_label("OneDrive", "OneDrive".into()), "OneDrive");
        assert_eq!(
            root_label("Synology Drive", String::new()),
            "Synology Drive"
        );
        assert_eq!(root_label("坚果云", "1".into()), "坚果云");
        assert_eq!(root_label("", "1".into()), "1");
    }

    #[test]
    fn providers_are_named_from_any_source() {
        assert_eq!(provider_name("OneDrive"), Some("OneDrive"));
        assert_eq!(provider_name("OneDrive - Contoso"), Some("OneDrive"));
        assert_eq!(provider_name("GoogleDriveFS"), Some("Google Drive"));
        assert_eq!(provider_name("Google Drive"), Some("Google Drive"));
        assert_eq!(provider_name("Dropbox"), Some("Dropbox"));
        assert_eq!(provider_name("SugarSync"), Some("SugarSync"));
        assert_eq!(provider_name("Box"), Some("Box"));
        assert_eq!(provider_name("Box - Contoso"), Some("Box"));
        assert_eq!(provider_name("iCloudDrive"), Some("iCloud Drive"));
        assert_eq!(
            provider_name("Creative Cloud Files"),
            Some("Creative Cloud")
        );
        assert_eq!(provider_name("工作專案"), None);
        assert_eq!(provider_name("Mailbox"), None);
    }

    #[test]
    fn providers_have_their_own_icons() {
        assert_eq!(provider_icon("OneDrive - Hackattack"), Icon::CloudOneDrive);
        assert_eq!(provider_icon("OneDrive - Personal"), Icon::CloudOneDrive);
        assert_eq!(provider_icon("Google Drive (G:)"), Icon::CloudGoogleDrive);
        assert_eq!(provider_icon("Dropbox — Personal"), Icon::CloudDropbox);
        assert_eq!(provider_icon("Box"), Icon::CloudBox);
        assert_eq!(provider_icon("iCloud Drive"), Icon::CloudICloud);
        assert_eq!(provider_icon("pCloud"), Icon::CloudPCloud);
        assert_eq!(provider_icon("MEGA"), Icon::CloudMega);
        assert_eq!(provider_icon("Proton Drive"), Icon::CloudProton);
        assert_eq!(provider_icon("Nextcloud"), Icon::CloudNextcloud);
        // Every picker provider's key round-trips through provider_key.
        for (key, display) in SUPPORTED_PROVIDERS {
            assert_eq!(provider_key(display).0, *key, "{display}");
        }
        // Unknown providers keep the generic cloud, never another provider's.
        assert_eq!(provider_icon("Synology Drive"), Icon::Cloud);
        assert_eq!(provider_icon("工作專案"), Icon::Cloud);
    }

    /// Every OneDrive account shows, personal and business, labelled by account,
    /// and the same folder found by three sources is listed once.
    #[test]
    #[cfg_attr(not(windows), ignore = "written with Windows paths")]
    fn all_onedrive_accounts_show_once_each() {
        let entries = vec![
            // Sync roots.
            entry("OneDrive", "OneDrive", r"C:\Users\me\OneDrive", None),
            entry(
                "OneDrive",
                "OneDrive - Contoso",
                r"C:\Users\me\OneDrive - Contoso",
                None,
            ),
            // The pinned folder (personal only, as Explorer shows it).
            entry("OneDrive", "OneDrive", r"C:\Users\me\OneDrive", None),
            // The Accounts registry, with e-mails.
            entry(
                "OneDrive",
                "OneDrive",
                r"C:\Users\me\OneDrive",
                Some("me@example.com"),
            ),
            entry(
                "OneDrive",
                "OneDrive - Contoso",
                r"C:\Users\me\OneDrive - Contoso",
                Some("me@contoso.example"),
            ),
        ];
        let pinned = [pin("OneDrive", r"C:\Users\me\OneDrive")];
        assert_eq!(
            labels(&merge(entries, &pinned)),
            ["OneDrive — me@example.com", "OneDrive - Contoso"]
        );
    }

    /// Providers that pin a folder but register no sync root (Dropbox, Box, iCloud)
    /// and a mounted Google Drive all show, in provider order.
    #[test]
    #[cfg_attr(not(windows), ignore = "written with Windows paths")]
    fn pinned_and_mounted_providers_show() {
        let entries = vec![
            entry(
                "iCloud Drive",
                "iCloud Drive",
                r"C:\Users\me\iCloudDrive",
                None,
            ),
            entry(
                "Dropbox",
                "Dropbox",
                r"C:\Users\me\Dropbox",
                Some("Personal"),
            ),
            entry("Google Drive", "Google Drive (G:)", r"G:\", None),
            entry("Box", "Box", r"C:\Users\me\Box", None),
            entry("OneDrive", "OneDrive", r"C:\Users\me\OneDrive", None),
        ];
        assert_eq!(
            labels(&merge(entries, &[])),
            [
                "OneDrive",
                "Google Drive (G:)",
                "Dropbox — Personal",
                "Box",
                "iCloud Drive"
            ]
        );
    }

    /// A provider with a root per library shows the pinned folder once; a provider
    /// that pinned nothing still shows its root (every account reachable).
    #[test]
    #[cfg_attr(not(windows), ignore = "written with Windows paths")]
    fn roots_inside_a_pin_show_through_it_others_show_themselves() {
        let entries = vec![
            entry(
                "Nutstore",
                "Nutstore",
                r"C:\Users\me\Nutstore\Nutstore",
                None,
            ),
            entry(
                "Nutstore",
                "Nutstore-work",
                r"C:\Users\me\Nutstore\work",
                None,
            ),
            entry(
                "SomeProvider",
                "Cloud",
                r"C:\Users\me\CloudDrive\1\Cloud",
                None,
            ),
        ];
        let pinned = [pin("Nutstore", r"C:\Users\me\Nutstore")];
        // The pinned folder itself is an entry too, as the caller passes it.
        let mut entries = entries;
        entries.push(entry("Nutstore", "Nutstore", r"C:\Users\me\Nutstore", None));
        assert_eq!(
            labels(&merge(entries, &pinned)),
            ["Nutstore", "SomeProvider — Cloud"]
        );
    }

    #[test]
    #[cfg_attr(not(windows), ignore = "written with Windows paths")]
    fn wsl_and_empty_entries_are_left_out() {
        let entries = vec![
            entry("Linux", "Linux", r"\\wsl.localhost\Ubuntu", None),
            entry("OneDrive", "OneDrive", "", None),
            entry("OneDrive", "OneDrive", r"C:\Users\me\OneDrive", None),
        ];
        assert_eq!(labels(&merge(entries, &[])), ["OneDrive"]);
    }

    #[test]
    fn dropbox_info_gives_each_account() {
        let text = r#"{"personal":{"path":"C:\\Users\\me\\Dropbox","host":1},
                       "business":{"path":"C:\\Users\\me\\Dropbox (Contoso)"},
                       "broken":{"host":2}}"#;
        let entries = dropbox_info(text);
        assert_eq!(entries.len(), 2);
        assert!(
            entries
                .iter()
                .any(|e| e.account.as_deref() == Some("Personal"))
        );
        assert!(
            entries
                .iter()
                .any(|e| e.account.as_deref() == Some("Business"))
        );
        assert!(dropbox_info("not json").is_empty());
        assert!(dropbox_info("{}").is_empty());
    }

    /// One sync program whose registration can't be read leaves the others in the list.
    #[test]
    fn a_root_that_fails_to_read_is_skipped_alone() {
        let read: Vec<Result<SyncRoot, &str>> = vec![
            Ok(SyncRoot {
                provider: "OneDrive".into(),
                label: "OneDrive".into(),
                path: "/a/OneDrive".into(),
            }),
            Err("access denied"),
            Ok(SyncRoot {
                provider: "OneDrive".into(),
                label: "OneDrive again".into(),
                path: "/a/OneDrive".into(),
            }),
            Ok(SyncRoot {
                provider: "Other".into(),
                label: "Other".into(),
                path: "/a/Other".into(),
            }),
        ];
        let kept: Vec<String> = gather(read).into_iter().map(|r| r.label).collect();
        assert_eq!(kept, ["OneDrive", "Other"]);
    }
}
