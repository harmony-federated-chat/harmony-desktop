// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! What is loaded again after a break: how a newer page joins what is shown, and what is tried
//! again when it could not be loaded.

use std::collections::{HashMap, HashSet};

use crate::backend::{
    ChannelId, CommunityId, Delivery, DeviceMark, Message, MessageId, MessagePage, Millis, ThreadId,
};

/// A conversation that is being listed again after a break, or is waiting to be: what was
/// shown when the break was noticed, and what happened to it since.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refresh {
    /// The host's messages shown before. A page that holds none of them leaves a gap.
    known: HashSet<MessageId>,
    /// The host's messages shown before the latest break, if more broke since the first.
    earlier: HashSet<MessageId>,
    /// Changed since the page was asked for: what is shown is newer than the page.
    touched: HashSet<MessageId>,
    /// Changed only in one part since then: the text of the page may be the newer one.
    marked: HashSet<MessageId>,
    reacted: HashSet<MessageId>,
    deleted: HashSet<MessageId>,
    /// The page is under way.
    pub in_flight: bool,
    /// Something happened that the page under way may not show: list once more.
    pub again: bool,
}

impl Refresh {
    pub fn of(shown: &[Message]) -> Self {
        Self {
            known: shown
                .iter()
                .filter(|m| !matches!(m.delivery, Delivery::Sending | Delivery::Failed(_)))
                .map(|m| m.id.clone())
                .collect(),
            in_flight: true,
            ..Self::default()
        }
    }

    /// The connection broke again before the page came: `shown` arrived before this break,
    /// and changes seen until now are older than the page to come.
    pub fn broke_again(&mut self, shown: &[Message]) {
        self.touched.clear();
        self.marked.clear();
        self.reacted.clear();
        self.earlier = Self::of(shown).known;
    }

    /// Whether nothing from the host was shown before the first break.
    pub fn knew_nothing(&self) -> bool {
        self.known.is_empty()
    }

    /// Message `id` was edited or replaced; `shown` says whether it is loaded.
    pub fn changed(&mut self, id: &MessageId, shown: bool) {
        if shown {
            self.touched.insert(id.clone());
        } else if self.in_flight {
            self.again = true;
        }
    }

    /// Somebody reacted to message `id`, or took it back.
    pub fn reacted(&mut self, id: &MessageId, shown: bool) {
        if shown {
            self.reacted.insert(id.clone());
        } else if self.in_flight {
            self.again = true;
        }
    }

    /// The mark for the device of message `id` changed.
    pub fn marked(&mut self, id: &MessageId) {
        self.marked.insert(id.clone());
    }

    /// Message `p` of the page, with what happened to the copy `shown` since.
    fn newest(&self, mut p: Message, shown: &Message) -> Message {
        // One that was read late may be shown without an edit made during the break. An edit is
        // never undone, so then the page is the newer one.
        let missed_edit = p.edited && !shown.edited;
        if self.touched.contains(&p.id) && !missed_edit {
            return shown.clone();
        }
        if self.reacted.contains(&p.id) {
            p.reactions.clone_from(&shown.reactions);
        }
        if self.marked.contains(&p.id) {
            // The mark was for the text shown here. If the page has another one, neither mark is
            // lost: the graver counts.
            let either = |mark| p.device == Some(mark) || shown.device == Some(mark);
            p.device = if p.content == shown.content {
                shown.device
            } else if either(DeviceMark::Unapproved) {
                Some(DeviceMark::Unapproved)
            } else {
                p.device
            };
        }
        p
    }

    pub fn removed(&mut self, id: &MessageId) {
        self.deleted.insert(id.clone());
    }

    /// Whether messages are missing between what was shown and the newest page.
    pub fn is_gap(&self, page: &MessagePage) -> bool {
        let before = if self.known.is_empty() {
            &self.earlier
        } else {
            &self.known
        };
        page.has_more && !before.is_empty() && !page.messages.iter().any(|m| before.contains(&m.id))
    }

    /// Joins the newest page to what is shown. Across a gap, what was known is dropped (it
    /// loads again on scrolling up); inside the range of the page, what the host no longer
    /// lists is gone. Messages still being sent stay at the end, and across a gap so do those
    /// that failed.
    pub fn merge(&self, shown: Vec<Message>, page: MessagePage) -> Vec<Message> {
        let gap = self.is_gap(&page);
        let first = page.messages.first().map(|m| m.timestamp);
        let has_more = page.has_more;
        let (pending, shown): (Vec<Message>, Vec<Message>) =
            shown.into_iter().partition(|m| match m.delivery {
                Delivery::Sending => true,
                Delivery::Failed(_) => gap,
                _ => false,
            });
        let listed: HashSet<MessageId> = page.messages.iter().map(|m| m.id.clone()).collect();
        let mut merged: Vec<Message> = page
            .messages
            .into_iter()
            .filter(|m| !self.deleted.contains(&m.id))
            .map(|p| {
                let copy = shown.iter().find(|m| m.id == p.id);
                match copy {
                    Some(m) => self.newest(p, m),
                    None => p,
                }
            })
            .collect();
        merged.extend(shown.into_iter().filter(|m| {
            let covered = !has_more || first.is_some_and(|at| m.timestamp > at);
            let seen = self.known.contains(&m.id) || self.earlier.contains(&m.id);
            !listed.contains(&m.id) && !(seen && (gap || covered))
        }));
        // A stable sort keeps the server's order for messages of the same millisecond.
        merged.sort_by_key(|m| m.timestamp);
        merged.extend(pending);
        merged
    }
}

/// Something that could not be loaded and is tried again.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Part {
    /// The newest messages of a conversation.
    CatchUp(ChannelId),
    /// The messages of the open thread.
    Thread(ChannelId, ThreadId),
    /// The list of a channel's threads.
    Threads(ChannelId),
    Community(CommunityId),
    Communities,
    Dms,
    /// The list of blocked people.
    Blocks,
    Rail,
    Pins,
    /// The first page of a conversation.
    Page(ChannelId),
}

/// The first pause before trying again; it doubles up to [`RETRY_MAX`].
pub const RETRY_FIRST: Millis = 1_000;
const RETRY_MAX: Millis = 60_000;

/// The parts that failed.
#[derive(Debug, Default)]
pub struct Retries(HashMap<Part, (Option<Millis>, Millis)>);

impl Retries {
    /// `part` could not be loaded at `now`. Says whether this is its first failure.
    pub fn failed(&mut self, part: Part, now: Millis) -> bool {
        let first = !self.0.contains_key(&part);
        let entry = self.0.entry(part).or_insert((None, 0));
        entry.1 = (entry.1 * 2).clamp(RETRY_FIRST, RETRY_MAX);
        entry.0 = Some(now + entry.1);
        first
    }

    pub fn ok(&mut self, part: &Part) {
        self.0.remove(part);
    }

    /// The parts whose pause is over; they count as being loaded until they fail or work.
    pub fn due(&mut self, now: Millis) -> Vec<Part> {
        let mut out = Vec::new();
        for (part, (at, _)) in &mut self.0 {
            if at.is_some_and(|at| at <= now) {
                *at = None;
                out.push(part.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_is_tried_again_with_growing_pauses_until_it_works() {
        let mut r = Retries::default();
        assert!(r.failed(Part::Dms, 0));
        assert!(r.due(999).is_empty());
        assert_eq!(r.due(1_000), [Part::Dms]);
        assert!(r.due(5_000).is_empty(), "under way");
        assert!(!r.failed(Part::Dms, 1_000));
        assert!(r.due(2_999).is_empty());
        assert_eq!(r.due(3_000), [Part::Dms]);
        for _ in 0..10 {
            r.failed(Part::Dms, 3_000);
        }
        assert_eq!(r.due(63_000), [Part::Dms]);
        r.ok(&Part::Dms);
        assert!(r.failed(Part::Dms, 0), "it starts over");
    }
}
