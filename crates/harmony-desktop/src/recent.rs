// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! The channels and DMs this user opened last, for the empty quick search. Kept per profile on
//! this device in `recent_channels.json` (see `prefs`). Pure list handling; [`Chat`] owns one.
//!
//! [`Chat`]: crate::state::Chat

use serde::{Deserialize, Serialize};

use crate::backend::{ChannelId, CommunityId};
use crate::state::Nav;

/// How many places are remembered.
pub const KEEP: usize = 10;

/// One remembered place: a channel of a community, or (no community) a DM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub community: Option<String>,
    pub channel: String,
}

impl Entry {
    /// `None` for places that are not a channel or a DM (home, a community without a channel).
    pub fn of(nav: &Nav) -> Option<Self> {
        match nav {
            Nav::Channel(g, c) if !c.0.is_empty() => Some(Self {
                community: Some(g.0.clone()),
                channel: c.0.clone(),
            }),
            Nav::Dm(c) => Some(Self {
                community: None,
                channel: c.0.clone(),
            }),
            _ => None,
        }
    }

    pub fn nav(&self) -> Nav {
        let c = ChannelId::new(self.channel.clone());
        match &self.community {
            Some(g) => Nav::Channel(CommunityId::new(g.clone()), c),
            None => Nav::Dm(c),
        }
    }
}

/// Newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Recent(pub Vec<Entry>);

impl Recent {
    /// Puts a visit first, drops its older copy, keeps the newest [`KEEP`].
    pub fn push(&mut self, nav: &Nav) {
        let Some(e) = Entry::of(nav) else { return };
        self.0.retain(|x| *x != e);
        self.0.insert(0, e);
        self.0.truncate(KEEP);
    }

    /// The places that still pass `exists`, newest first.
    pub fn shown(&self, exists: impl Fn(&Nav) -> bool) -> Vec<Nav> {
        self.0
            .iter()
            .map(Entry::nav)
            .filter(|n| exists(n))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(g: &str, c: &str) -> Nav {
        Nav::Channel(CommunityId::new(g), ChannelId::new(c))
    }

    #[test]
    fn newest_first_without_duplicates() {
        let mut r = Recent::default();
        r.push(&ch("g", "a"));
        r.push(&Nav::Dm(ChannelId::new("d")));
        r.push(&ch("g", "b"));
        r.push(&ch("g", "a"));
        assert_eq!(
            r.shown(|_| true),
            vec![ch("g", "a"), ch("g", "b"), Nav::Dm(ChannelId::new("d"))]
        );
    }

    #[test]
    fn capped_and_ignores_home() {
        let mut r = Recent::default();
        for i in 0..15 {
            r.push(&ch("g", &format!("c{i}")));
        }
        r.push(&Nav::Home);
        r.push(&ch("g", ""));
        let v = r.shown(|_| true);
        assert_eq!(v.len(), KEEP);
        assert_eq!(v[0], ch("g", "c14"));
    }

    #[test]
    fn gone_entries_are_skipped() {
        let mut r = Recent::default();
        r.push(&ch("g", "a"));
        r.push(&ch("g", "b"));
        assert_eq!(r.shown(|n| *n != ch("g", "b")), vec![ch("g", "a")]);
    }

    #[test]
    fn survives_json() {
        let mut r = Recent::default();
        r.push(&ch("g", "a"));
        r.push(&Nav::Dm(ChannelId::new("d")));
        let back: Recent = serde_json::from_slice(&serde_json::to_vec(&r).unwrap()).unwrap();
        assert_eq!(back, r);
    }
}
