// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Back and forward through where the user has been, like a browser. Pure state: [`Chat`]
//! owns one, because `Chat` owns the [`Nav`] it records.
//!
//! [`Chat`]: crate::state::Chat

use crate::state::Nav;

/// The most places remembered behind the current one.
const CAP: usize = 50;

#[derive(Debug, Clone)]
pub struct NavHistory<T = Nav> {
    back: Vec<T>,
    forward: Vec<T>,
}

impl<T> Default for NavHistory<T> {
    fn default() -> Self {
        Self {
            back: Vec::new(),
            forward: Vec::new(),
        }
    }
}

impl<T: Clone + PartialEq> NavHistory<T> {
    /// The user left `prev` for somewhere new: remember it, and forget what was ahead.
    pub fn push(&mut self, prev: T) {
        self.forward.clear();
        if self.back.last() == Some(&prev) {
            return;
        }
        self.back.push(prev);
        if self.back.len() > CAP {
            self.back.remove(0);
        }
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Step back from `current` to the nearest place that `exists`; places that are gone are
    /// dropped. `None` (and nothing changes but the dropped places) when there is none.
    pub fn back(&mut self, current: &T, exists: impl Fn(&T) -> bool) -> Option<T> {
        let target = loop {
            let t = self.back.pop()?;
            if exists(&t) && &t != current {
                break t;
            }
        };
        self.forward.push(current.clone());
        Some(target)
    }

    /// Step forward from `current`, like [`back`](Self::back).
    pub fn forward(&mut self, current: &T, exists: impl Fn(&T) -> bool) -> Option<T> {
        let target = loop {
            let t = self.forward.pop()?;
            if exists(&t) && &t != current {
                break t;
            }
        };
        self.back.push(current.clone());
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{ChannelId, CommunityId};

    fn ch(n: &str) -> Nav {
        Nav::Channel(CommunityId::new("g"), ChannelId::new(n))
    }
    fn any(_: &Nav) -> bool {
        true
    }

    #[test]
    fn empty_has_nowhere_to_go() {
        let mut h = NavHistory::default();
        assert!(!h.can_back() && !h.can_forward());
        assert_eq!(h.back(&ch("a"), any), None);
        assert_eq!(h.forward(&ch("a"), any), None);
    }

    #[test]
    fn back_then_forward() {
        let mut h = NavHistory::default();
        h.push(ch("a")); // a -> b
        h.push(ch("b")); // b -> c
        assert_eq!(h.back(&ch("c"), any), Some(ch("b")));
        assert_eq!(h.back(&ch("b"), any), Some(ch("a")));
        assert!(!h.can_back() && h.can_forward());
        assert_eq!(h.forward(&ch("a"), any), Some(ch("b")));
        assert_eq!(h.forward(&ch("b"), any), Some(ch("c")));
        assert!(!h.can_forward());
    }

    #[test]
    fn new_navigation_clears_forward() {
        let mut h = NavHistory::default();
        h.push(ch("a"));
        assert_eq!(h.back(&ch("b"), any), Some(ch("a")));
        assert!(h.can_forward());
        h.push(ch("a")); // a -> x
        assert!(!h.can_forward());
    }

    #[test]
    fn consecutive_duplicates_are_not_pushed() {
        let mut h = NavHistory::default();
        h.push(Nav::Home);
        h.push(Nav::Home);
        assert_eq!(h.back(&ch("a"), any), Some(Nav::Home));
        assert!(!h.can_back());
    }

    #[test]
    fn capped_at_fifty_dropping_the_oldest() {
        let mut h = NavHistory::default();
        for i in 0..60 {
            h.push(ch(&i.to_string()));
        }
        let mut n = 0;
        let mut last = None;
        while let Some(t) = h.back(&ch("now"), any) {
            n += 1;
            last = Some(t);
        }
        assert_eq!(n, 50);
        assert_eq!(last, Some(ch("10")));
    }

    #[test]
    fn gone_places_are_skipped() {
        let mut h = NavHistory::default();
        h.push(ch("a"));
        h.push(ch("gone"));
        let exists = |n: &Nav| n != &ch("gone");
        assert_eq!(h.back(&ch("c"), exists), Some(ch("a")));
        assert!(!h.can_back());
        assert_eq!(h.back(&ch("a"), exists), None);
    }
}
