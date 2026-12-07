// SPDX-FileCopyrightText: 2026 Harmony contributors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Read receipts (harmony-chat §2.10.1): where the other people stopped reading, and which
//! avatars go under which message. Pure state; the drawing is in `view.rs`.

use std::collections::HashMap;

use crate::backend::{ChannelId, Message, MessageId, Millis, ThreadId, UserId};
use crate::backend::{ReadReceipt, ReceiptSettings};

/// A community channel shows this many avatars under a message, then "+N".
pub const CHANNEL_CAP: usize = 5;

/// Someone whose last-read message is the one the avatars hang under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reader {
    pub user: UserId,
    /// When they read it, if the host said.
    pub at: Option<Millis>,
}

#[derive(Debug, Default)]
pub struct Receipts {
    positions: HashMap<ChannelId, HashMap<UserId, (MessageId, Option<Millis>)>>,
    /// The positions in threads (§2.18.7); the same settings and display as channels.
    threads: HashMap<ThreadId, HashMap<UserId, (MessageId, Option<Millis>)>>,
    pub send: bool,
    overrides: std::collections::BTreeMap<ChannelId, bool>,
}

impl Receipts {
    pub fn new() -> Self {
        Self {
            send: true,
            ..Self::default()
        }
    }

    /// Replaces what is known of `channel` (the answer of the host on open).
    pub fn set(&mut self, channel: &ChannelId, list: Vec<ReadReceipt>) {
        let map = self.positions.entry(channel.clone()).or_default();
        map.clear();
        for r in list {
            map.insert(r.user, (r.up_to, r.at));
        }
    }

    /// One `read.update`; `up_to: None` retracts.
    pub fn apply(
        &mut self,
        channel: &ChannelId,
        user: UserId,
        up_to: Option<MessageId>,
        at: Option<Millis>,
    ) {
        move_to(
            self.positions.entry(channel.clone()).or_default(),
            user,
            up_to,
            at,
        );
    }

    /// Replaces what is known of `thread` (the answer of the host on open).
    pub fn set_thread(&mut self, thread: &ThreadId, list: Vec<ReadReceipt>) {
        let map = self.threads.entry(thread.clone()).or_default();
        map.clear();
        for r in list {
            map.insert(r.user, (r.up_to, r.at));
        }
    }

    /// One `thread.read.update`; `up_to: None` retracts.
    pub fn apply_thread(&mut self, thread: &ThreadId, user: UserId, up_to: Option<MessageId>) {
        move_to(
            self.threads.entry(thread.clone()).or_default(),
            user,
            up_to,
            None,
        );
    }

    pub fn set_settings(&mut self, s: ReceiptSettings) {
        self.send = s.send;
        self.overrides = s.overrides;
    }

    /// The DM's own choice, if it has one.
    pub fn choice(&self, channel: &ChannelId) -> Option<bool> {
        self.overrides.get(channel).copied()
    }

    pub fn set_choice(&mut self, channel: &ChannelId, choice: Option<bool>) {
        match choice {
            Some(v) => {
                self.overrides.insert(channel.clone(), v);
            }
            None => {
                self.overrides.remove(channel);
            }
        }
    }

    /// Whether the user's own reading is shared in `channel`.
    pub fn sends_in(&self, channel: &ChannelId) -> bool {
        self.choice(channel).unwrap_or(self.send)
    }

    /// The readers to draw under each message of `messages` (oldest first), keyed by message.
    /// A position on a message that is gone goes to the latest older one that is shown; one
    /// older than everything loaded is not shown. Never `me`, and never someone under their own
    /// message. Readers under a message are ordered by read time, earliest first.
    pub fn under(
        &self,
        channel: &ChannelId,
        messages: &[Message],
        me: &UserId,
    ) -> HashMap<MessageId, Vec<Reader>> {
        match self.positions.get(channel) {
            Some(map) => spread(map, messages, me),
            None => HashMap::new(),
        }
    }

    /// The same for the messages of a thread.
    pub fn under_thread(
        &self,
        thread: &ThreadId,
        messages: &[Message],
        me: &UserId,
    ) -> HashMap<MessageId, Vec<Reader>> {
        match self.threads.get(thread) {
            Some(map) => spread(map, messages, me),
            None => HashMap::new(),
        }
    }
}

type Positions = HashMap<UserId, (MessageId, Option<Millis>)>;

fn move_to(map: &mut Positions, user: UserId, up_to: Option<MessageId>, at: Option<Millis>) {
    match up_to {
        Some(id) => {
            // Positions only move forward.
            if map.get(&user).is_none_or(|(old, _)| *old <= id) {
                map.insert(user, (id, at));
            }
        }
        None => {
            map.remove(&user);
        }
    }
}

fn spread(map: &Positions, messages: &[Message], me: &UserId) -> HashMap<MessageId, Vec<Reader>> {
    let mut out: HashMap<MessageId, Vec<Reader>> = HashMap::new();
    for (user, (up_to, at)) in map {
        if user == me {
            continue;
        }
        // Messages still being sent have no host id yet and are not read by anyone.
        let shown = |m: &&Message| m.delivery != crate::backend::Delivery::Sending;
        // The message itself if it is loaded, else the latest older one (ids sort by time).
        let spot = messages
            .iter()
            .filter(shown)
            .find(|m| m.id == *up_to)
            .or_else(|| messages.iter().rev().filter(shown).find(|m| m.id < *up_to));
        let Some(m) = spot else { continue };
        if m.author == *user {
            continue;
        }
        out.entry(m.id.clone()).or_default().push(Reader {
            user: user.clone(),
            at: *at,
        });
    }
    for readers in out.values_mut() {
        readers.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.user.cmp(&b.user)));
    }
    out
}

/// The avatars to draw and how many more are hidden: community channels cap at
/// [`CHANNEL_CAP`], DMs and group DMs show everyone.
pub fn split(readers: &[Reader], community: bool) -> (&[Reader], usize) {
    if community && readers.len() > CHANNEL_CAP {
        (&readers[..CHANNEL_CAP], readers.len() - CHANNEL_CAP)
    } else {
        (readers, 0)
    }
}
