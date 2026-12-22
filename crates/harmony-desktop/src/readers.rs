// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! "Who can read this channel": the people in a private channel's encryption group, as the
//! library says (web `readers.svelte.ts`).

use iced::Point;

use crate::backend::{ChannelId, UserId};
use crate::state::Nav;

/// Who is in the list.
#[derive(Debug, Clone, PartialEq)]
pub enum People {
    Asking,
    Unknown,
    Known(Vec<UserId>),
}

/// The open list.
#[derive(Debug)]
pub struct Open {
    pub channel: ChannelId,
    /// Where the app was when it opened; elsewhere it is not shown.
    pub nav: Nav,
    /// Whether it is in the header of the call view.
    pub voice: bool,
    /// Where the pointer was.
    pub at: Point,
    pub people: People,
}

#[derive(Debug, Default)]
pub struct Readers {
    pub open: Option<Open>,
    asked: u64,
}

impl Readers {
    /// Opens the list; returns the number of the question to ask.
    pub fn show(&mut self, channel: ChannelId, nav: Nav, voice: bool, at: Point) -> u64 {
        self.asked += 1;
        self.open = Some(Open {
            channel,
            nav,
            voice,
            at,
            people: People::Asking,
        });
        self.asked
    }

    /// The question to ask again, while the list is open. What is shown stays meanwhile.
    pub fn again(&mut self) -> Option<(u64, ChannelId)> {
        let channel = self.open.as_ref()?.channel.clone();
        self.asked += 1;
        Some((self.asked, channel))
    }

    /// The answer to question `n`; an older one is dropped.
    pub fn loaded(&mut self, n: u64, people: Option<Vec<UserId>>) {
        if n == self.asked
            && let Some(open) = &mut self.open
        {
            open.people = people.map_or(People::Unknown, People::Known);
        }
    }

    pub fn close(&mut self) {
        self.open = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn people(ids: &[&str]) -> Vec<UserId> {
        ids.iter().map(|i| UserId::new(*i)).collect()
    }

    fn shown(r: &Readers) -> People {
        r.open.as_ref().unwrap().people.clone()
    }

    fn known(ids: &[&str]) -> People {
        People::Known(people(ids))
    }

    #[test]
    fn the_list_takes_the_latest_answer_and_stays_while_asking_again() {
        let mut r = Readers::default();
        assert_eq!(r.again(), None);
        let first = r.show(ChannelId::new("c"), Nav::Home, false, Point::ORIGIN);
        assert!(r.open.is_some());
        assert_eq!(shown(&r), People::Asking);
        let (second, channel) = r.again().unwrap();
        assert_eq!(channel, ChannelId::new("c"));
        r.loaded(second, Some(people(&["a"])));
        r.loaded(first, Some(people(&["a", "gone"])));
        assert_eq!(shown(&r), known(&["a"]));
        let (third, _) = r.again().unwrap();
        assert_eq!(shown(&r), known(&["a"]));
        r.loaded(third, None);
        assert_eq!(shown(&r), People::Unknown);
        r.close();
        // An answer for a closed list opens nothing.
        r.loaded(third, Some(people(&["a"])));
        assert!(r.open.is_none());
        let next = r.show(ChannelId::new("d"), Nav::Home, false, Point::ORIGIN);
        assert!(next > third);
    }
}
