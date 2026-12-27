// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Settings > Features: one switch per NAVIX-added feature, plus the
//! eighteen 1.1.4 features (`crate::features`), grouped under heads in
//! the registry (`registry.rs` declares one row per feature, so the
//! modified bar and reset mark only the row changed). Off hides the
//! feature's UI and stops its background work wherever that is safe;
//! where a surface cannot be gated safely the row says so. Heavy
//! features (scanning, hashing, indexing, downloading) default off and
//! never run in the background: on click only, with progress and cancel.

use std::borrow::Cow;

use gpui::{AnyElement, Context, div, prelude::*};

use super::rows::{card, switch};
use super::{Page, SettingsPanel};
use crate::assets::Icon;
use crate::theme;

/// The page's opening note (its own bare row, holding no setting).
pub(super) fn features_note(_: &Page<'_>, _: &mut Context<SettingsPanel>) -> AnyElement {
    // Mutually exclusive pairs (NAVIX 1.1.7 clash audit): named here so
    // a switch turning another off never comes as a surprise.
    let mut note = "Every NAVIX feature has its own switch, grouped below. Turning one off \
                    hides its interface and stops its background work; your data for it is \
                    kept. Heavy features default off and only ever run when you click, with \
                    progress and cancel — never in the background."
        .to_owned();
    for pair in crate::features::CLASH_PAIRS
        .iter()
        .filter(|p| p.resolution == crate::features::ClashResolution::Tandem)
    {
        note.push_str(&format!(
            " {} and {} share {}, so they cannot both be on: switching one on switches \
             the other off and a note says so.",
            pair.b, pair.a, pair.shared
        ));
    }
    div()
        .px(theme::s_4())
        .text_size(theme::fs_12())
        .text_color(theme::text_subtle())
        .child(note)
        .into_any_element()
}

/// One feature's switch row.
pub(super) fn feature_row(id: &'static str, p: &Page<'_>) -> AnyElement {
    let Some(def) = crate::features::def(id) else {
        return div().into_any_element();
    };
    let mut desc = def.desc.to_owned();
    if def.heavy {
        desc.push_str(" Heavy: defaults off.");
    }
    if let Some(exception) = def.exception {
        desc.push_str(" Note: ");
        desc.push_str(exception);
    }
    card(
        Icon::Bolt,
        def.title,
        Some(Cow::Owned(desc)),
        switch(def.switch_id, p.s.feature(id), move |st| {
            let on = st.feature(id);
            st.navix_features.set(id, !on);
        }),
    )
}
