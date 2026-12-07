// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Pinned channels (harmony-chat §5.2, v0.2): the channels a user keeps at the top of a
//! community's channel list, in their own order. Pure functions on the list of one community.

use crate::backend::ChannelId;
use crate::chanlayout::Step;

/// The most channels a user can pin in one community.
pub const MAX_PINS: usize = 100;

/// Pins a channel at the end of the list. `false` if it is pinned already or the list is full.
pub fn pin(pins: &mut Vec<ChannelId>, id: &ChannelId) -> bool {
    if pins.contains(id) || pins.len() >= MAX_PINS {
        return false;
    }
    pins.push(id.clone());
    true
}

/// Unpins a channel. `false` if it was not pinned.
pub fn unpin(pins: &mut Vec<ChannelId>, id: &ChannelId) -> bool {
    let before = pins.len();
    pins.retain(|p| p != id);
    pins.len() != before
}

/// Moves a pinned channel one place up or down. `false` at the edge or if not pinned.
pub fn move_pin(pins: &mut [ChannelId], id: &ChannelId, step: Step) -> bool {
    let Some(i) = pins.iter().position(|p| p == id) else {
        return false;
    };
    let j = match step {
        Step::Up => i.checked_sub(1),
        Step::Down => (i + 1 < pins.len()).then_some(i + 1),
    };
    let Some(j) = j else {
        return false;
    };
    pins.swap(i, j);
    true
}

/// The pins that still name a channel the user sees (`visible`), in the user's order and
/// without repeats. Channels that were deleted or are no longer visible drop out.
pub fn existing(pins: &[ChannelId], visible: impl Fn(&ChannelId) -> bool) -> Vec<ChannelId> {
    let mut out: Vec<ChannelId> = vec![];
    for p in pins {
        if visible(p) && !out.contains(p) {
            out.push(p.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> ChannelId {
        ChannelId::new(s)
    }

    #[test]
    fn pins_go_to_the_end_once() {
        let mut p = vec![id("a")];
        assert!(pin(&mut p, &id("b")));
        assert!(!pin(&mut p, &id("a")));
        assert_eq!(p, [id("a"), id("b")]);
    }

    #[test]
    fn the_list_has_a_limit() {
        let mut p: Vec<ChannelId> = (0..MAX_PINS).map(|i| id(&i.to_string())).collect();
        assert!(!pin(&mut p, &id("x")));
        assert_eq!(p.len(), MAX_PINS);
    }

    #[test]
    fn unpin_removes_only_that_one() {
        let mut p = vec![id("a"), id("b"), id("c")];
        assert!(unpin(&mut p, &id("b")));
        assert!(!unpin(&mut p, &id("b")));
        assert_eq!(p, [id("a"), id("c")]);
    }

    #[test]
    fn pins_move_and_stop_at_the_edges() {
        let mut p = vec![id("a"), id("b"), id("c")];
        assert!(move_pin(&mut p, &id("c"), Step::Up));
        assert_eq!(p, [id("a"), id("c"), id("b")]);
        assert!(!move_pin(&mut p, &id("a"), Step::Up));
        assert!(!move_pin(&mut p, &id("b"), Step::Down));
        assert!(!move_pin(&mut p, &id("zz"), Step::Down));
        assert!(move_pin(&mut p, &id("a"), Step::Down));
        assert_eq!(p, [id("c"), id("a"), id("b")]);
    }

    #[test]
    fn gone_channels_drop_out_silently() {
        let p = [id("c"), id("gone"), id("a"), id("c")];
        assert_eq!(existing(&p, |c| c.0 != "gone"), [id("c"), id("a")]);
    }
}
